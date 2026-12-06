//! The library's side of cloud AI ([`crate::cloud_job`], [`crate::dialogs::cloud_ai`]): the
//! dialog for the selection (the open photo in Develop), the tools and prices asked on the
//! `Account` lane, the batch run on the `Long` lane, and the new files catalogued by
//! rescanning the folders they lie in. A batch a quit or crash interrupted is offered again
//! once the catalogue is open; resuming asks the server for jobs it already has, so nothing is
//! sent or charged twice.
//!
//! Cloud AI needs a studio in good standing checked in the last few hours
//! ([`lf_account::entitlement::Decision::cloud_ai_allowed`]) and the preference left on; the
//! app passes the client each frame (`None` otherwise).

use super::{Env, Library, Mode};
use crate::cloud_job::{self, GpuSource, Options, Progress, Report, Request};
use crate::dialogs::cloud_ai::{self, CloudAction, CloudDialog, REEL, Stage};
use crate::jobs::{Lane, Msg};
use crate::library::import_ui::{Chosen, Purpose, on_own_thread};
use crate::toast::Level;
use eframe::egui;
use lf_account::ai_cloud::{self, Quote, QuoteRequest, Tools};
use lf_account::{AccountError, Client};
use lf_catalog::Catalog;
use lf_catalog::cloud_jobs::BatchTotals;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

pub const REEL_FAILED: &str = "The reel could not be made.";
pub const NO_CLIPS: &str = "No clips were made, so there is no reel.";
pub const BUSY: &str = "Cloud AI is running";

/// What the cloud's Long-lane job needs besides the batch.
struct Run {
    root: PathBuf,
    client: Client,
    gpu: Arc<lf_pipeline::Gpu>,
    ai_dir: PathBuf,
    stop: Arc<AtomicBool>,
    pause: Arc<AtomicBool>,
    reporter: crate::jobs::Reporter,
}

impl Run {
    fn batch(&self, batch: &str, ffmpeg: Option<PathBuf>) -> Result<Report, String> {
        let source = GpuSource {
            gpu: self.gpu.clone(),
            engine: lf_ai::Engine::new(self.ai_dir.clone()),
            lock: Mutex::new(()),
            ffmpeg,
        };
        let reporter = self.reporter.clone();
        cloud_job::run(
            &self.root,
            batch,
            &self.client,
            &source,
            &Options::default(),
            &self.stop,
            &self.pause,
            &move |p| reporter.send(Msg::CloudProgress(p)),
        )
    }
}

/// What a reel needs on top of its clips' batch.
struct ReelPlan {
    music: PathBuf,
    subtitles: bool,
    out: PathBuf,
}

impl Library {
    /// The app passes the cloud client (`None`: signed out, not in good standing, not checked
    /// lately, or turned off) and the studio's credits each frame.
    pub fn set_cloud(&mut self, client: Option<Client>, balance: Option<i64>) {
        self.develop.set_cloud_ai(client.is_some());
        self.cloud_client = client;
        // A newer figure from a price or a run stands until the next check reports one.
        if balance != self.cloud_gate_balance {
            self.cloud_gate_balance = balance;
            self.cloud_balance = balance;
        }
    }

    /// The studio's credits, for the status bar.
    pub fn cloud_balance(&self) -> Option<i64> {
        self.cloud_client.as_ref().and(self.cloud_balance)
    }

    /// A run ended or the balance changed: the app checks the entitlement again.
    pub fn take_cloud_refresh(&mut self) -> bool {
        std::mem::take(&mut self.cloud_refresh)
    }

    pub fn cloud(&self) -> Option<&CloudDialog> {
        self.cloud.as_ref()
    }

    /// Whether a cloud tool may open now.
    pub(super) fn cloud_ready(&self, action: crate::shortcuts::Action) -> bool {
        use crate::shortcuts::Action;
        let develop = matches!(self.mode, Mode::Develop(_));
        let ok = self.cloud_client.is_some()
            && self.cloud.is_none()
            && self.remove.is_none()
            && self.can_add();
        match action {
            // A video file needs no photo.
            Action::CloudVideo => ok,
            Action::CloudCreative | Action::HighlightReel => {
                ok && !develop && !self.selection.current.is_empty()
            }
            _ => ok && (develop || !self.selection.current.is_empty()),
        }
    }

    /// Opens the dialog on `tool` for the photos it would take, and asks for the tools.
    pub(super) fn open_cloud(&mut self, tool: &str, env: &mut Env) {
        let Some(client) = self.cloud_client.clone() else {
            return;
        };
        if self.cloud.is_some() {
            return;
        }
        let mut ids = self.ai_targets();
        if tool == "image_creative" {
            ids.truncate(10);
        }
        let sizes = ids
            .iter()
            .filter_map(|id| self.photo(*id))
            .map(|p| (p.width.unwrap_or(0), p.height.unwrap_or(0)))
            .filter(|(w, h)| *w > 0 && *h > 0)
            .collect();
        // The open photo's gesture is recorded first, so the render shows it.
        self.develop.finish_edit(env.toasts);
        self.cloud_seq += 1;
        let id = self.cloud_seq;
        let mut dialog = CloudDialog::new(id, ids, sizes, tool, env.prefs.cloud_privacy_seen);
        if tool == REEL {
            dialog.download = crate::reel::to_download(&crate::ai_job::ai_dir(&self.frames_dir));
        }
        self.cloud = Some(dialog);
        env.jobs
            .spawn(Lane::Account, "cloud tools", move || Msg::CloudTools {
                dialog: id,
                result: ai_cloud::tools(&client).map_err(|e| cloud_job::error_text(&e)),
            });
    }

    /// The crop tool's "Fill with AI": Generative expand on the open photo, with the canvas
    /// drawn there (`margins`) chosen.
    pub(super) fn open_cloud_expand(&mut self, margins: [f64; 4], env: &mut Env) {
        self.open_cloud("image_expand", env);
        if let Some(d) = self.cloud.as_mut().filter(|d| d.tool == "image_expand") {
            d.drawn_canvas(margins);
        }
    }

    pub(super) fn cloud_tools(&mut self, dialog: u64, result: Result<Tools, String>) {
        if let Some(d) = self.cloud.as_mut().filter(|d| d.id == dialog) {
            d.tools_arrived(result);
        }
    }

    pub(super) fn cloud_quoted(&mut self, dialog: u64, result: Result<Quote, AccountError>) {
        if let Some(d) = self.cloud.as_mut().filter(|d| d.id == dialog) {
            if let Ok(q) = &result {
                self.cloud_balance = Some(q.balance_paise);
            }
            d.quoted(result);
        }
    }

    pub(super) fn cloud_progress(&mut self, p: Progress) {
        if let Some(b) = p.balance_paise {
            self.cloud_balance = Some(b);
        }
        if let Some(d) = &mut self.cloud {
            d.progress(p);
        }
    }

    pub(super) fn cloud_done(&mut self, result: Result<Report, String>, env: &mut Env) {
        self.cloud_refresh = true;
        if let Ok(report) = &result {
            if let Some(b) = report.balance_paise {
                self.cloud_balance = Some(b);
            }
            for note in &report.notes {
                env.toasts.push(Level::Info, note.clone());
            }
            if report.signed_out {
                env.toasts.push(
                    Level::Warning,
                    crate::cloud_job::error_text(&AccountError::Unauthorized),
                );
            }
            let mut folders: Vec<_> = report
                .written
                .iter()
                .filter_map(|p| {
                    self.folders
                        .iter()
                        .find(|f| p.starts_with(&f.path))
                        .cloned()
                })
                .collect();
            folders.sort_by_key(|f| f.id);
            folders.dedup_by_key(|f| f.id);
            for folder in folders {
                self.rescan(&folder, env);
            }
        }
        match &mut self.cloud {
            Some(d) => d.stage = Stage::Done(result),
            None => {
                if let Err(e) = result {
                    env.toasts.push(Level::Warning, e);
                }
            }
        }
    }

    pub(super) fn cloud_unfinished(
        &mut self,
        root: PathBuf,
        result: Result<Vec<(String, BatchTotals)>, String>,
        env: &mut Env,
    ) {
        if self.root.as_deref() != Some(root.as_path()) {
            return;
        }
        match result {
            Ok(batches) if batches.is_empty() => {
                if let Some(d) = &self.cloud
                    && matches!(d.stage, Stage::Interrupted(_))
                {
                    self.cloud = None;
                }
            }
            Ok(batches) => {
                match &mut self.cloud {
                    Some(d) if matches!(d.stage, Stage::Interrupted(_)) => {
                        d.stage = Stage::Interrupted(batches)
                    }
                    Some(_) => {} // another run is open: asked again next time
                    None => {
                        self.cloud_seq += 1;
                        self.cloud = Some(CloudDialog::interrupted(
                            self.cloud_seq,
                            batches,
                            env.prefs.cloud_privacy_seen,
                        ));
                    }
                }
            }
            Err(e) => log::warn!("could not read unfinished cloud jobs: {e}"),
        }
    }

    /// A file picked for the dialog (a video or audio file, or the reel's music).
    pub(super) fn cloud_file_chosen(&mut self, purpose: Purpose, path: PathBuf) {
        if let Some(d) = &mut self.cloud {
            match purpose {
                Purpose::ReelMusic => d.music = Some(path),
                _ => d.file = Some(path),
            }
        }
    }

    /// Once per catalogue (with cloud AI on): batches a quit or crash left are looked for.
    fn look_for_unfinished(&mut self, env: &mut Env) {
        let Some(root) = self.root.clone() else {
            return;
        };
        if self.stage != super::Stage::Ready
            || self.cloud_client.is_none()
            || self.cloud_checked.as_deref() == Some(root.as_path())
        {
            return;
        }
        self.cloud_checked = Some(root.clone());
        env.jobs
            .spawn(Lane::Query, "unfinished cloud jobs", move || {
                let result = unfinished(&root);
                Msg::CloudUnfinished { root, result }
            });
    }

    pub(super) fn cloud_dialog(&mut self, ctx: &egui::Context, env: &mut Env) {
        self.look_for_unfinished(env);
        let balance = self.cloud_balance();
        let Some(dialog) = &mut self.cloud else {
            return;
        };
        // The painting dialog is over this one while open.
        if self.remove.as_ref().is_some_and(|r| r.cloud) {
            return;
        }
        match dialog.show(ctx, balance) {
            CloudAction::None => {}
            CloudAction::Close => {
                if !dialog.running() {
                    self.cloud = None;
                }
            }
            CloudAction::Quote(reqs) => {
                let Some(client) = self.cloud_client.clone() else {
                    return;
                };
                let id = dialog.id;
                env.jobs
                    .spawn(Lane::Account, "cloud price", move || Msg::CloudQuoted {
                        dialog: id,
                        result: quote_all(&client, &reqs),
                    });
            }
            CloudAction::AcceptPrivacy => {
                env.prefs.cloud_privacy_seen = true;
                env.save_prefs();
                if dialog.privacy_accepted() == CloudAction::Start {
                    self.start_cloud(env);
                }
            }
            CloudAction::Start => self.start_cloud(env),
            CloudAction::PaintMask => self.open_painting(true, env),
            CloudAction::ChooseFile => pick(
                env,
                Purpose::CloudFile,
                cloud_ai::CHOOSE_FILE,
                &[
                    "mp4", "mov", "m4v", "mkv", "webm", "mp3", "m4a", "wav", "aac", "ogg", "flac",
                ],
            ),
            CloudAction::ChooseMusic => pick(
                env,
                Purpose::ReelMusic,
                cloud_ai::CHOOSE_MUSIC,
                &["mp3", "m4a", "wav", "aac", "ogg", "flac"],
            ),
            CloudAction::BuyCredits => {
                if let Some(client) = &self.cloud_client {
                    ctx.open_url(egui::OpenUrl::new_tab(ai_cloud::buy_credits_url(
                        client.base_url(),
                    )));
                }
            }
            CloudAction::RetryFailed(batch) => self.run_batch(batch, true, env),
            CloudAction::Resume(batch) => self.run_batch(batch, false, env),
            CloudAction::Forget(batch) => {
                let Some(root) = self.root.clone() else {
                    return;
                };
                env.jobs.spawn(Lane::Io, "forget cloud batch", move || {
                    let result = Catalog::open(&root)
                        .and_then(|c| c.forget_cloud_batch(&batch).map(|_| ()))
                        .map_err(|e| e.to_string())
                        .and_then(|()| unfinished(&root));
                    Msg::CloudUnfinished { root, result }
                });
            }
        }
    }

    /// Records the batch as chosen in the dialog (the catalogue is written on the `Long` lane,
    /// in the job) and runs it.
    fn start_cloud(&mut self, env: &mut Env) {
        let Some(dialog) = &mut self.cloud else {
            return;
        };
        if dialog.missing().is_some() {
            return;
        }
        let request = dialog.request();
        let painted = dialog.painted.clone();
        let ids = dialog.ids.clone();
        let reel = (dialog.tool == REEL).then(|| ReelPlan {
            music: dialog.music.clone().unwrap_or_default(),
            subtitles: dialog.subtitles,
            out: PathBuf::new(),
        });
        let reel = reel.map(|mut r| {
            if let Some(first) = ids.first().and_then(|id| self.photo(*id)) {
                let dir = first.path.parent().unwrap_or(Path::new("."));
                let stem = first
                    .path
                    .file_stem()
                    .map(|s| s.to_string_lossy().into_owned())
                    .unwrap_or_else(|| "reel".into());
                r.out = crate::ai_job::free_name(dir, &format!("{stem}_ai"), "reel", "mp4");
            }
            r
        });
        let Some(dialog) = &mut self.cloud else {
            return;
        };
        dialog.started();
        let Some(run) = self.cloud_run(env) else {
            return;
        };
        log::info!("cloud AI {} on {} photos", request.tool, ids.len());
        env.jobs.spawn(Lane::Long, "cloud ai", move || {
            Msg::CloudDone(start_job(&run, &request, &ids, painted.as_deref(), reel))
        });
    }

    /// Runs `batch` again: its unfinished jobs (resume), or first its failed ones queued with
    /// new keys (`retry`).
    fn run_batch(&mut self, batch: String, retry: bool, env: &mut Env) {
        let Some(dialog) = &mut self.cloud else {
            return;
        };
        dialog.started();
        let Some(run) = self.cloud_run(env) else {
            return;
        };
        env.jobs.spawn(Lane::Long, "cloud ai", move || {
            let result = (|| {
                if retry {
                    let catalog = Catalog::open(&run.root).map_err(|e| e.to_string())?;
                    cloud_job::retry_failed(&catalog, &batch)?;
                }
                let ffmpeg = crate::reel::locate(&run.ai_dir);
                run.batch(&batch, ffmpeg)
            })();
            Msg::CloudDone(result)
        });
    }

    fn cloud_run(&mut self, env: &Env) -> Option<Run> {
        let dialog = self.cloud.as_ref()?;
        let (Some(root), Some(client)) = (self.root.clone(), self.cloud_client.clone()) else {
            if let Some(d) = &mut self.cloud {
                d.stage = Stage::Done(Err(lf_account::ai_cloud::AI_UNAVAILABLE.to_owned()));
            }
            return None;
        };
        Some(Run {
            root,
            client,
            gpu: self.gpu.clone(),
            ai_dir: crate::ai_job::ai_dir(&self.frames_dir),
            stop: dialog.stop.clone(),
            pause: dialog.pause.clone(),
            reporter: env.jobs.reporter(),
        })
    }

    /// The app is quitting or the catalogue changing: nothing more is sent.
    pub(super) fn stop_cloud(&self) {
        if let Some(d) = &self.cloud {
            d.stop.store(true, Ordering::SeqCst);
            d.pause.store(false, Ordering::SeqCst);
        }
    }

    pub(super) fn cloud_running(&self) -> bool {
        self.cloud.as_ref().is_some_and(CloudDialog::running)
    }

    /// The status bar's credits.
    pub(super) fn cloud_status_ui(&self, ui: &mut egui::Ui) {
        if let Some(b) = self.cloud_balance() {
            ui.separator();
            ui.label(cloud_ai::balance_text(b));
        }
        if let Some(Stage::Running(p)) = self.cloud.as_ref().map(|d| &d.stage) {
            ui.separator();
            ui.label(format!(
                "{BUSY}: {} of {}",
                crate::catalog_ext::count(p.finished()),
                crate::catalog_ext::count(p.total)
            ));
        }
    }
}

fn pick(env: &mut Env, purpose: Purpose, title: &'static str, exts: &'static [&'static str]) {
    on_own_thread(env.jobs.reporter(), purpose, 0, move || {
        let picked = rfd::FileDialog::new()
            .set_title(title)
            .add_filter("Media", exts)
            .pick_file();
        Ok(picked.map(|path| Chosen {
            path,
            network: false,
        }))
    });
}

/// The batches left unfinished in the catalogue at `root`, with their counts.
fn unfinished(root: &Path) -> Result<Vec<(String, BatchTotals)>, String> {
    let catalog = Catalog::open(root).map_err(|e| e.to_string())?;
    let batches = catalog
        .unfinished_cloud_batches()
        .map_err(|e| e.to_string())?;
    batches
        .into_iter()
        .map(|b| {
            let t = catalog.cloud_batch_totals(&b).map_err(|e| e.to_string())?;
            Ok((b, t))
        })
        .collect()
}

/// Several prices as one (a reel's clips and its subtitles).
fn quote_all(client: &Client, reqs: &[QuoteRequest]) -> Result<Quote, AccountError> {
    let quotes = reqs
        .iter()
        .map(|r| ai_cloud::quote(client, r))
        .collect::<Result<Vec<_>, _>>()?;
    cloud_ai::sum_quotes(quotes).ok_or_else(|| AccountError::BadReply("no price".into()))
}

/// The Long-lane job: records the batch, runs it and, for a reel, cuts the clips to the music.
fn start_job(
    run: &Run,
    request: &Request,
    ids: &[i64],
    painted: Option<&lf_ai::Gray>,
    reel: Option<ReelPlan>,
) -> Result<Report, String> {
    let ffmpeg = match &reel {
        Some(_) => Some(crate::reel::ensure(&run.ai_dir, &mut |_, _| {}, &run.stop)?),
        None if request.tool == "video_subtitles" => crate::reel::locate(&run.ai_dir),
        None => None,
    };
    let catalog = Catalog::open(&run.root).map_err(|e| e.to_string())?;
    let photos: Vec<(i64, Option<lf_settings::EditSettings>)> =
        ids.iter().map(|id| (*id, None)).collect();
    let batch = cloud_job::enqueue(&catalog, request, &photos, painted)?;
    drop(catalog);
    let report = run.batch(&batch, ffmpeg.clone())?;
    let (Some(reel), Some(ffmpeg)) = (reel, ffmpeg) else {
        return Ok(report);
    };
    if report.fatal.is_some() || report.stopped {
        return Ok(report);
    }
    make_reel(run, &batch, &ffmpeg, &reel, report)
}

/// The clips of `batch` (in the photos' order) cut on the music's beats, the lyrics burned in
/// when asked (their subtitles a cloud job of their own on the reel's part of the music).
fn make_reel(
    run: &Run,
    batch: &str,
    ffmpeg: &Path,
    plan: &ReelPlan,
    mut report: Report,
) -> Result<Report, String> {
    let catalog = Catalog::open(&run.root).map_err(|e| e.to_string())?;
    let clips: Vec<PathBuf> = catalog
        .cloud_jobs(batch)
        .map_err(|e| e.to_string())?
        .into_iter()
        .filter_map(|j| j.output_path)
        .filter(|p| p.is_file())
        .collect();
    drop(catalog);
    if clips.is_empty() {
        report.fatal = Some(NO_CLIPS.to_owned());
        return Ok(report);
    }
    let mut reel = crate::reel::plan(ffmpeg, &clips, &plan.music, &plan.out)
        .map_err(|e| format!("{REEL_FAILED} {e}"))?;
    if plan.subtitles {
        let dir = run.ai_dir.join("reel");
        std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
        let audio = dir.join(format!("{batch}.m4a"));
        crate::reel::trim_audio(ffmpeg, &plan.music, reel.music_start, reel.total(), &audio)?;
        let catalog = Catalog::open(&run.root).map_err(|e| e.to_string())?;
        let words = Request {
            tool: "video_subtitles".into(),
            kind: Some(ai_cloud::Kind::Audio),
            minutes: Some((reel.total() / 60.0) as f32),
            file: Some(audio.clone()),
            ..Request::default()
        };
        let sub_batch = cloud_job::enqueue(&catalog, &words, &[], None)?;
        drop(catalog);
        let subs = run.batch(&sub_batch, Some(ffmpeg.to_path_buf()))?;
        report.charged_paise += subs.charged_paise;
        report.balance_paise = subs.balance_paise.or(report.balance_paise);
        report.failed.extend(subs.failed.clone());
        if subs.fatal.is_some() {
            report.fatal = subs.fatal;
            report.needs_credits |= subs.needs_credits;
            return Ok(report);
        }
        reel.subtitles = subs.written.into_iter().find(|p| {
            matches!(
                p.extension().and_then(|e| e.to_str()),
                Some("srt" | "vtt" | "ass")
            )
        });
        let _ = std::fs::remove_file(&audio);
        if reel.subtitles.is_some() && !reel.burn_subtitles {
            report.notes.push(crate::reel::SOFT_SUBTITLES.to_owned());
        }
    }
    let out = crate::reel::render(ffmpeg, &reel).map_err(|e| format!("{REEL_FAILED} {e}"))?;
    report.written.push(out);
    Ok(report)
}
