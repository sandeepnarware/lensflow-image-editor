//! Cloud AI batches, on the `Long` lane: each photo's job is recorded in the catalogue
//! ([`lf_catalog::cloud_jobs`]) before anything is sent, then 2–4 run at a time: the photo is
//! rendered with its edits on this computer, the part the tool needs is sent (a crop around
//! the mask plus 15 % margin, at most 2048 pixels on its long side; never the RAW file), the
//! job is polled (every 3 s for pictures, 15 s for video) until the server finishes it, and
//! the result is put back into the full-resolution render through the feathered mask
//! ([`lf_ai::composite`]) and written beside the photo as a new file:
//! `<name>_ai-<tool>.tif` (or `.png`, `.mp4`, `.srt`). The library then catalogues it, as the
//! local AI tools' files are. The source photo is never touched.
//!
//! **Batches survive.** A job the server already has (its id is recorded) is polled after a
//! restart, never sent again; one not known to have arrived is sent again with the same
//! idempotency key, which the server answers with the first job, so nothing is charged twice.
//! **Pause** sends nothing new while the jobs already sent finish; **Stop** sends nothing new
//! and stops waiting, but a job the server has started is not cancelled (it is charged): its
//! result is collected the next time the batch resumes. **Retry failed** queues the failed
//! photos again with the next attempt's key.
//!
//! The network and the renderer come in as traits ([`Cloud`], [`Source`]) so the tests run
//! the whole batch against fakes.

use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use image::ImageEncoder as _;
use lf_account::ai_cloud::{self, Job, JobStatus, Kind, Submit, Upload};
use lf_account::{AccountError, Client};
use lf_ai::composite::{self, Rect};
use lf_ai::segment::Target;
use lf_ai::{Gray, Rgb};
use lf_catalog::Catalog;
use lf_catalog::cloud_jobs::{CloudJob, CloudStatus, NewCloudJob};
use lf_settings::EditSettings;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

pub const STOPPED: &str = "Stopped. Jobs the server had already started are still charged; their results are collected the next time this batch resumes.";
pub const NO_MASK: &str = "Paint or choose the area to change first.";
pub const NOTHING_MASKED: &str = "The mask covers nothing in this photo.";
pub const NO_PROMPT: &str = "Describe what you want first.";
pub const NO_PHOTO: &str = "The photo is no longer in the catalogue.";
pub const NO_FILE: &str = "Choose a file first.";
pub const BAD_RESULT: &str = "The result could not be read.";

/// How many jobs run at once (the server allows a few per studio).
pub const IN_FLIGHT: usize = 3;
/// How often a sent job is asked about.
pub const POLL_IMAGE: Duration = Duration::from_secs(3);
pub const POLL_VIDEO: Duration = Duration::from_secs(15);
/// Tiles for a cloud upscale: as large as is sent.
pub const UPSCALE_TILE: usize = composite::SEND_EDGE;
/// A reference picture's long side, for creative tools.
pub const REF_EDGE: u32 = 1024;
/// How many times an unanswered send is tried (same key each time).
const SEND_TRIES: usize = 3;

/// Which area a tool may change.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MaskSource {
    /// The whole photo.
    #[default]
    None,
    /// Painted (or selected) in the mask dialog, for one photo.
    Painted,
    /// Found in each photo by the local models.
    Subject,
    Sky,
    People,
    /// Everything but the subject (background replacement).
    Background,
}

impl MaskSource {
    /// The local model's target and whether its mask is turned inside out.
    pub fn target(self) -> Option<(Target, bool)> {
        match self {
            MaskSource::Subject => Some((Target::Subject, false)),
            MaskSource::Sky => Some((Target::Sky, false)),
            MaskSource::People => Some((Target::People, false)),
            MaskSource::Background => Some((Target::Subject, true)),
            MaskSource::None | MaskSource::Painted => None,
        }
    }
}

/// What a cloud tool is asked to do (the dialog's choices), the same for every photo.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Request {
    pub tool: String,
    pub kind: Option<Kind>,
    /// The tool blends a masked result (so a mask is worth sending).
    pub composite: bool,
    /// The tool needs a mask.
    pub mask_required: bool,
    pub prompt: Option<String>,
    pub model: Option<String>,
    pub mask: MaskSource,
    /// Upscale: 2, 4 or 6.
    pub scale: Option<u32>,
    /// Expand: the new canvas's shape (width over height).
    pub aspect: Option<f64>,
    /// Expand: the canvas drawn in the crop tool, as margins (left, top, right, bottom, each a
    /// share of the photo's width or height); taken before `aspect`.
    pub canvas: Option<[f64; 4]>,
    /// Creative: the picture asked for.
    pub width: Option<u32>,
    pub height: Option<u32>,
    pub seconds: Option<u32>,
    pub minutes: Option<f32>,
    /// Creative: catalogue photos to work from.
    pub refs: Vec<i64>,
    /// Video and audio tools: the file worked on.
    pub file: Option<PathBuf>,
}

impl Request {
    pub fn is_video(&self) -> bool {
        self.kind == Some(Kind::Video) || self.tool.starts_with("video_")
    }

    fn tiled(&self) -> bool {
        self.tool == "image_upscale"
    }
}

/// A row's `params`: the request and the photo's edits when it was queued (so a resumed job
/// renders the same picture, and its key stays true).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Params {
    pub request: Request,
    #[serde(default)]
    pub settings: Option<serde_json::Value>,
}

/// The network side (the account client in the app; a fake in tests).
pub trait Cloud: Sync {
    fn submit(&self, job: &Submit) -> Result<Job, AccountError>;
    fn job(&self, id: &str) -> Result<Job, AccountError>;
    fn download(&self, url: &str) -> Result<Vec<u8>, AccountError>;
}

impl Cloud for Client {
    fn submit(&self, job: &Submit) -> Result<Job, AccountError> {
        ai_cloud::submit(self, job)
    }
    fn job(&self, id: &str) -> Result<Job, AccountError> {
        ai_cloud::job(self, id)
    }
    fn download(&self, url: &str) -> Result<Vec<u8>, AccountError> {
        ai_cloud::download(self, url)
    }
}

/// The pictures side: renders and local masks (the GPU and the local models in the app).
pub trait Source: Sync {
    /// The photo at `path` with `settings`, `max_edge` at most on its long side.
    fn render(&self, path: &Path, settings: &EditSettings, max_edge: u32) -> Result<Rgb, String>;
    /// A local AI mask of `target` in `img` (its size).
    fn mask(&self, target: Target, img: &Rgb) -> Result<Gray, String>;
    /// The largest render the device makes.
    fn max_edge(&self) -> u32;
    /// Runs `f` with the means to make audio from a video (ffmpeg); `None` when unavailable.
    fn extract_audio(&self, _video: &Path, _out: &Path) -> Result<(), String> {
        Err(crate::reel::NO_FFMPEG.to_owned())
    }
}

/// How a run behaves.
pub struct Options {
    pub in_flight: usize,
    pub poll_image: Duration,
    pub poll_video: Duration,
    /// Between unanswered sends.
    pub backoff: Duration,
}

impl Default for Options {
    fn default() -> Options {
        Options {
            in_flight: IN_FLIGHT,
            poll_image: POLL_IMAGE,
            poll_video: POLL_VIDEO,
            backoff: Duration::from_secs(2),
        }
    }
}

/// Where a batch is.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Progress {
    pub batch: String,
    pub total: usize,
    pub written: usize,
    pub failed: usize,
    pub held_paise: i64,
    pub charged_paise: i64,
    /// The studio's balance after the last answer.
    pub balance_paise: Option<i64>,
    /// Jobs being worked on now.
    pub running: usize,
}

impl Progress {
    pub fn finished(&self) -> usize {
        self.written + self.failed
    }
}

/// What a run made and what it could not.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Report {
    pub batch: String,
    pub written: Vec<PathBuf>,
    /// The photo's (or file's) name and why.
    pub failed: Vec<(String, String)>,
    pub charged_paise: i64,
    pub balance_paise: Option<i64>,
    /// Stop was pressed: what the server already has is collected next time.
    pub stopped: bool,
    /// Why the whole batch stopped (no credits, cloud AI off, signed out), if it did.
    pub fatal: Option<String>,
    /// The batch stopped for want of credits: offer "Buy credits".
    pub needs_credits: bool,
    /// Signed out: the session should go back to sign-in.
    pub signed_out: bool,
    /// Things worth saying once the run is over (shown as notices).
    pub notes: Vec<String>,
}

/// Why one job did not finish.
#[derive(Debug)]
enum JobError {
    /// This photo failed; the others go on.
    Failed(String),
    /// Nothing else can go on (the row stays queued, to resume).
    Fatal(AccountError),
    Stopped,
}

impl From<String> for JobError {
    fn from(s: String) -> JobError {
        JobError::Failed(s)
    }
}

/// Records a batch: one queued job per photo of `photos` (`(id, its edits)`), or one job for
/// `request.file` (a video or audio tool) or for its references (creative). `painted` is the
/// mask for [`MaskSource::Painted`]. Returns the batch's id.
pub fn enqueue(
    catalog: &Catalog,
    request: &Request,
    photos: &[(i64, Option<EditSettings>)],
    painted: Option<&Gray>,
) -> Result<String, String> {
    let batch = new_batch_id();
    let mask = match (request.mask, painted) {
        (MaskSource::Painted, Some(m)) => Some(png_gray(m)?),
        (MaskSource::Painted, None) => return Err(NO_MASK.to_owned()),
        _ => None,
    };
    let mut jobs: Vec<(Option<i64>, Option<serde_json::Value>)> = photos
        .iter()
        .map(|(id, s)| (Some(*id), s.as_ref().map(EditSettings::to_value)))
        .collect();
    if request.tool == "image_creative" {
        // One picture from all the references, beside the first.
        jobs = vec![(request.refs.first().copied(), None)];
    } else if request.file.is_some() {
        jobs = vec![(None, None)];
    }
    for (photo, settings) in jobs {
        let params = Params {
            request: request.clone(),
            settings,
        };
        let params = serde_json::to_string(&params).map_err(|e| e.to_string())?;
        let params_hash = hash(&params, mask.as_deref());
        let subject = subject_of(photo, request);
        catalog
            .add_cloud_job(&NewCloudJob {
                batch: batch.clone(),
                photo_id: photo,
                tool: request.tool.clone(),
                idempotency_key: ai_cloud::idempotency_key(
                    &subject,
                    &request.tool,
                    &params_hash,
                    "1",
                ),
                params,
                params_hash,
                mask: mask.clone(),
            })
            .map_err(|e| e.to_string())?;
    }
    Ok(batch)
}

/// "Retry failed": the batch's failed jobs queued again, each with its next attempt's key.
/// Returns how many.
pub fn retry_failed(catalog: &Catalog, batch: &str) -> Result<usize, String> {
    let jobs = catalog.cloud_jobs(batch).map_err(|e| e.to_string())?;
    let mut n = 0;
    for j in jobs.iter().filter(|j| j.status == CloudStatus::Failed) {
        let params: Params = serde_json::from_str(&j.params).map_err(|e| e.to_string())?;
        let key = ai_cloud::idempotency_key(
            &subject_of(j.photo_id, &params.request),
            &j.tool,
            &j.params_hash,
            &(j.attempt + 1).to_string(),
        );
        catalog
            .retry_cloud_job(j.id, &key)
            .map_err(|e| e.to_string())?;
        n += 1;
    }
    Ok(n)
}

/// What a job's key names besides its tool: the photo, else the file worked on.
fn subject_of(photo: Option<i64>, request: &Request) -> String {
    match (photo, &request.file) {
        (Some(id), _) => format!("photo:{id}"),
        (None, Some(f)) => format!("file:{}", f.display()),
        (None, None) => "none".to_owned(),
    }
}

fn hash(params: &str, mask: Option<&[u8]>) -> String {
    let mut h = Sha256::new();
    h.update(params.as_bytes());
    if let Some(m) = mask {
        h.update(m);
    }
    hex::encode(h.finalize())
}

fn new_batch_id() -> String {
    use std::time::{SystemTime, UNIX_EPOCH};
    static N: AtomicUsize = AtomicUsize::new(0);
    let t = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis());
    format!(
        "{t:x}-{}-{:x}",
        std::process::id(),
        N.fetch_add(1, Ordering::Relaxed)
    )
}

/// The run's shared state.
struct Shared<'a> {
    root: &'a Path,
    batch: &'a str,
    cloud: &'a dyn Cloud,
    source: &'a dyn Source,
    options: &'a Options,
    stop: &'a AtomicBool,
    pause: &'a AtomicBool,
    progress: &'a (dyn Fn(Progress) + Sync),
    report: Mutex<Report>,
    balance: Mutex<Option<i64>>,
    running: AtomicUsize,
    /// A fatal answer: every worker stops taking jobs.
    fatal: AtomicBool,
}

impl Shared<'_> {
    fn tell(&self, catalog: &Catalog) {
        if let Ok(t) = catalog.cloud_batch_totals(self.batch) {
            (self.progress)(Progress {
                batch: self.batch.to_owned(),
                total: t.total,
                written: t.written,
                failed: t.failed,
                held_paise: t.held_paise,
                charged_paise: t.charged_paise,
                balance_paise: *self.balance.lock().expect("balance"),
                running: self.running.load(Ordering::SeqCst),
            });
        }
    }

    fn saw(&self, job: &Job) {
        if let Some(b) = job.balance_paise {
            *self.balance.lock().expect("balance") = Some(b);
        }
    }

    fn stopped(&self) -> bool {
        self.stop.load(Ordering::SeqCst) || self.fatal.load(Ordering::SeqCst)
    }

    /// Waits `d`, waking early on Stop.
    fn wait(&self, d: Duration) -> bool {
        let step = Duration::from_millis(50);
        let mut left = d;
        while !left.is_zero() {
            if self.stopped() {
                return false;
            }
            let now = left.min(step);
            std::thread::sleep(now);
            left -= now;
        }
        !self.stopped()
    }
}

/// Runs the batch's unfinished jobs (a new batch, or one resumed after a restart).
#[allow(clippy::too_many_arguments)]
pub fn run(
    root: &Path,
    batch: &str,
    cloud: &dyn Cloud,
    source: &dyn Source,
    options: &Options,
    stop: &AtomicBool,
    pause: &AtomicBool,
    progress: &(dyn Fn(Progress) + Sync),
) -> Result<Report, String> {
    let catalog = Catalog::open(root).map_err(|e| e.to_string())?;
    let todo: VecDeque<CloudJob> = catalog
        .cloud_jobs(batch)
        .map_err(|e| e.to_string())?
        .into_iter()
        .filter(|j| j.status.unfinished())
        .collect();
    let shared = Shared {
        root,
        batch,
        cloud,
        source,
        options,
        stop,
        pause,
        progress,
        report: Mutex::new(Report {
            batch: batch.to_owned(),
            ..Report::default()
        }),
        balance: Mutex::new(None),
        running: AtomicUsize::new(0),
        fatal: AtomicBool::new(false),
    };
    shared.tell(&catalog);
    let workers = options.in_flight.clamp(1, 4).min(todo.len().max(1));
    let queue = Mutex::new(todo);
    std::thread::scope(|scope| {
        for _ in 0..workers {
            scope.spawn(|| worker(&shared, &queue));
        }
    });
    if stop.load(Ordering::SeqCst) {
        // What was never sent is forgotten; what the server has stays, to collect.
        let _ = catalog.drop_queued_cloud_jobs(batch);
    }
    let totals = catalog
        .cloud_batch_totals(batch)
        .map_err(|e| e.to_string())?;
    shared.tell(&catalog);
    let mut report = shared.report.into_inner().expect("report");
    report.charged_paise = totals.charged_paise;
    report.balance_paise = *shared.balance.lock().expect("balance");
    report.stopped = stop.load(Ordering::SeqCst);
    Ok(report)
}

fn worker(shared: &Shared, queue: &Mutex<VecDeque<CloudJob>>) {
    let catalog = match Catalog::open(shared.root) {
        Ok(c) => c,
        Err(e) => {
            log::error!("cloud AI: the catalogue could not be opened: {e}");
            return;
        }
    };
    loop {
        while shared.pause.load(Ordering::SeqCst) && !shared.stopped() {
            std::thread::sleep(Duration::from_millis(100));
        }
        if shared.stopped() {
            return;
        }
        let Some(job) = queue.lock().expect("queue").pop_front() else {
            return;
        };
        shared.running.fetch_add(1, Ordering::SeqCst);
        shared.tell(&catalog);
        let name = job_name(&catalog, &job);
        let result = one(shared, &catalog, &job);
        shared.running.fetch_sub(1, Ordering::SeqCst);
        match result {
            Ok(path) => {
                log::info!("cloud AI {} wrote {}", job.tool, path.display());
                shared.report.lock().expect("report").written.push(path);
            }
            Err(JobError::Stopped) => {}
            Err(JobError::Failed(why)) => {
                log::warn!("cloud AI {} failed on {name}: {why}", job.tool);
                let charged = catalog
                    .cloud_job(job.id)
                    .ok()
                    .flatten()
                    .map_or(0, |j| j.charged_paise);
                let _ = catalog.set_cloud_failed(job.id, &why, charged);
                shared
                    .report
                    .lock()
                    .expect("report")
                    .failed
                    .push((name, why));
            }
            Err(JobError::Fatal(e)) => {
                log::warn!("cloud AI batch stopped: {e}");
                let mut r = shared.report.lock().expect("report");
                if r.fatal.is_none() {
                    r.needs_credits = matches!(e, AccountError::AiCredits { .. });
                    r.signed_out = matches!(e, AccountError::Unauthorized);
                    r.fatal = Some(crate::cloud_job::error_text(&e));
                }
                shared.fatal.store(true, Ordering::SeqCst);
            }
        }
        shared.tell(&catalog);
    }
}

/// What the dialog says for an account error.
pub fn error_text(e: &AccountError) -> String {
    match e {
        AccountError::Network(_) => {
            "Could not reach LensFlow. Check the internet connection and try again.".to_owned()
        }
        AccountError::Unauthorized => {
            "You were signed out. Sign in again to use cloud AI.".to_owned()
        }
        AccountError::Validation(fields) => fields.values().cloned().collect::<Vec<_>>().join(" "),
        AccountError::RateLimited => "Too many requests at once. Try again in a minute.".to_owned(),
        AccountError::Server(_, m) => m.clone(),
        other => other.to_string(),
    }
}

/// Whether `e` ends the whole batch (no point sending the rest).
fn fatal(e: &AccountError) -> bool {
    matches!(
        e,
        AccountError::AiCredits { .. }
            | AccountError::AiDailyCap(_)
            | AccountError::AiDisabled(_)
            | AccountError::AiUnavailable { tool: false, .. }
            | AccountError::Unauthorized
            | AccountError::Locked(..)
            | AccountError::ReadOnly(_)
    )
}

fn job_name(catalog: &Catalog, job: &CloudJob) -> String {
    if let Some(row) = job.photo_id.and_then(|id| catalog.photo(id).ok().flatten()) {
        return crate::develop::open::file_name(&row.path);
    }
    serde_json::from_str::<Params>(&job.params)
        .ok()
        .and_then(|p| p.request.file)
        .map_or_else(|| job.tool.clone(), |f| crate::develop::open::file_name(&f))
}

/// What one job sends and how its answer is put back.
struct Prepared {
    submit: Submit,
    /// Where the new file goes: its folder and the name it starts from.
    dir: PathBuf,
    stem: String,
    back: Back,
}

/// How the answer becomes the new file.
enum Back {
    /// Blended into the full render inside the feathered mask.
    Masked { full: Rgb, rect: Rect, mask: Gray },
    /// Replaces the whole photo, at the render's size.
    Whole { full: Rgb },
    /// The expanded canvas, the photo put back exactly.
    Expand {
        full: Rgb,
        canvas: (usize, usize, usize, usize),
    },
    /// Kept as it comes (a new picture, a video, subtitles).
    AsIs,
}

fn one(shared: &Shared, catalog: &Catalog, job: &CloudJob) -> Result<PathBuf, JobError> {
    let params: Params =
        serde_json::from_str(&job.params).map_err(|e| JobError::Failed(e.to_string()))?;
    let request = &params.request;
    if request.tiled() {
        return upscale(shared, catalog, job, &params);
    }
    let prepared = prepare(shared, catalog, job, &params)?;
    let interval = if request.is_video() {
        shared.options.poll_video
    } else {
        shared.options.poll_image
    };
    let mut submit = prepared.submit;
    submit.idempotency_key = Some(job.idempotency_key.clone());
    let sent = match (&job.server_id, job.status) {
        // The server has it: ask, never send again.
        (Some(id), CloudStatus::Submitted | CloudStatus::Done) => ask(shared, id)?,
        _ => {
            let sent = send(shared, &submit)?;
            catalog
                .set_cloud_submitted(job.id, &sent.id, sent.held_paise)
                .map_err(|e| JobError::Failed(e.to_string()))?;
            sent
        }
    };
    let done = finish(shared, catalog, job.id, sent, interval)?;
    let bytes = fetch(shared, &done)?;
    let path = write(
        &prepared.dir,
        &prepared.stem,
        &job.tool,
        prepared.back,
        &bytes,
        &done,
    )?;
    catalog
        .set_cloud_written(job.id, &path)
        .map_err(|e| JobError::Failed(e.to_string()))?;
    Ok(path)
}

/// Sends `submit` (the same key each time an answer is lost).
fn send(shared: &Shared, submit: &Submit) -> Result<Job, JobError> {
    let mut last = None;
    for attempt in 0..SEND_TRIES {
        if attempt > 0 && !shared.wait(shared.options.backoff * attempt as u32) {
            return Err(JobError::Stopped);
        }
        match shared.cloud.submit(submit) {
            Ok(job) => {
                shared.saw(&job);
                return Ok(job);
            }
            Err(e) if ai_cloud::retryable(&e) => last = Some(e),
            Err(e) => return Err(account(e)),
        }
    }
    Err(account(
        last.unwrap_or(AccountError::Network(String::new())),
    ))
}

/// The job `id` now (a hiccup is tried again).
fn ask(shared: &Shared, id: &str) -> Result<Job, JobError> {
    let mut last = None;
    for attempt in 0..SEND_TRIES {
        if attempt > 0 && !shared.wait(shared.options.backoff * attempt as u32) {
            return Err(JobError::Stopped);
        }
        match shared.cloud.job(id) {
            Ok(job) => {
                shared.saw(&job);
                return Ok(job);
            }
            Err(e) if ai_cloud::retryable(&e) => last = Some(e),
            Err(e) => return Err(account(e)),
        }
    }
    Err(account(
        last.unwrap_or(AccountError::Network(String::new())),
    ))
}

fn account(e: AccountError) -> JobError {
    if fatal(&e) {
        JobError::Fatal(e)
    } else {
        JobError::Failed(error_text(&e))
    }
}

/// Polls `job` until the server finishes it; records its credits as they change.
fn finish(
    shared: &Shared,
    catalog: &Catalog,
    row: i64,
    mut job: Job,
    interval: Duration,
) -> Result<Job, JobError> {
    loop {
        let _ = catalog.set_cloud_credits(row, job.held_paise, job.charged_paise);
        match job.status {
            JobStatus::Done => {
                let _ = catalog.set_cloud_done(row, job.charged_paise);
                return Ok(job);
            }
            JobStatus::Failed => {
                let why = job
                    .error
                    .clone()
                    .filter(|e| !e.trim().is_empty())
                    .unwrap_or_else(|| "The AI service could not finish this photo.".to_owned());
                let _ = catalog.set_cloud_failed(row, &why, job.charged_paise);
                return Err(JobError::Failed(why));
            }
            _ => {}
        }
        shared.tell(catalog);
        if !shared.wait(interval) {
            return Err(JobError::Stopped);
        }
        job = ask(shared, &job.id)?;
    }
}

/// The finished job's result; an expired link is asked for again.
fn fetch(shared: &Shared, done: &Job) -> Result<Vec<u8>, JobError> {
    let mut job = done.clone();
    for _ in 0..3 {
        let Some(url) = job.result_url.clone() else {
            job = ask(shared, &job.id)?;
            continue;
        };
        match shared.cloud.download(&url) {
            Ok(bytes) => return Ok(bytes),
            Err(AccountError::ResultExpired) => job = ask(shared, &job.id)?,
            Err(e) if ai_cloud::retryable(&e) => {
                if !shared.wait(shared.options.backoff) {
                    return Err(JobError::Stopped);
                }
            }
            Err(e) => return Err(account(e)),
        }
    }
    Err(JobError::Failed(
        "The result could not be downloaded. Retry to collect it (it is not charged again)."
            .to_owned(),
    ))
}

/// The photo `id`'s path and the edits to render it with (the ones recorded with the job).
fn photo(
    catalog: &Catalog,
    id: Option<i64>,
    settings: &Option<serde_json::Value>,
) -> Result<(PathBuf, EditSettings), JobError> {
    let id = id.ok_or_else(|| JobError::Failed(NO_PHOTO.to_owned()))?;
    let row = catalog
        .photo(id)
        .map_err(|e| JobError::Failed(e.to_string()))?
        .ok_or_else(|| JobError::Failed(NO_PHOTO.to_owned()))?;
    let settings = match settings {
        Some(v) => lf_settings::normalise(v),
        None => lf_catalog::edits::get_settings(catalog, id)
            .map_err(|e| JobError::Failed(e.to_string()))?
            .unwrap_or_else(EditSettings::default_settings),
    };
    Ok((row.path, settings))
}

fn folder_and_stem(path: &Path) -> Result<(PathBuf, String), JobError> {
    let dir = path
        .parent()
        .ok_or_else(|| JobError::Failed("The photo's folder could not be found.".to_owned()))?
        .to_path_buf();
    let stem = path
        .file_stem()
        .map_or_else(|| "photo".to_owned(), |s| s.to_string_lossy().into_owned());
    Ok((dir, stem))
}

fn base_submit(request: &Request) -> Submit {
    Submit {
        tool: request.tool.clone(),
        prompt: request.prompt.clone().filter(|p| !p.trim().is_empty()),
        model: request.model.clone(),
        seconds: request.seconds,
        minutes: request.minutes,
        scale: request.scale,
        ..Submit::default()
    }
}

/// The area `request` may change in `full`: painted (recorded with the job), found by a local
/// model, or none.
fn mask_for(
    shared: &Shared,
    job: &CloudJob,
    request: &Request,
    full: &Rgb,
) -> Result<Option<Gray>, JobError> {
    match request.mask {
        MaskSource::None => Ok(None),
        MaskSource::Painted => {
            let png = job
                .mask
                .as_deref()
                .ok_or_else(|| JobError::Failed(NO_MASK.to_owned()))?;
            let img = image::load_from_memory(png)
                .map_err(|e| JobError::Failed(format!("{NO_MASK} ({e})")))?;
            Ok(Some(Gray::from_luma8(&img.to_luma8())))
        }
        source => {
            let (target, invert) = source.target().expect("a model's mask");
            let k = (1024.0 / full.w.max(full.h) as f64).min(1.0);
            let small = full.resized(
                ((full.w as f64 * k) as usize).max(1),
                ((full.h as f64 * k) as usize).max(1),
            );
            let mut m = shared.source.mask(target, &small)?;
            if invert {
                for v in &mut m.data {
                    *v = 1.0 - v.clamp(0.0, 1.0);
                }
            }
            // A soft model edge: anything faint is left alone.
            for v in &mut m.data {
                if *v < 0.05 {
                    *v = 0.0;
                }
            }
            Ok(Some(m))
        }
    }
}

fn prepare(
    shared: &Shared,
    catalog: &Catalog,
    job: &CloudJob,
    params: &Params,
) -> Result<Prepared, JobError> {
    let request = &params.request;
    let mut submit = base_submit(request);
    // Video and audio tools work on a file.
    if let Some(file) = &request.file {
        let (dir, stem) = folder_and_stem(file)?;
        if request.tool == "video_subtitles" {
            submit.audio = Some(audio_upload(shared, file)?);
        } else {
            submit.video = Some(file_upload(file, ai_cloud::MAX_VIDEO_BYTES)?);
        }
        return Ok(Prepared {
            submit,
            dir,
            stem,
            back: Back::AsIs,
        });
    }
    if request.tool == "image_creative" {
        let mut refs = Vec::new();
        for (i, id) in request.refs.iter().take(10).enumerate() {
            let (path, settings) = photo(catalog, Some(*id), &None)?;
            let img = shared.source.render(&path, &settings, REF_EDGE)?;
            refs.push(Upload::new(
                jpeg(&img)?,
                &format!("ref-{}.jpg", i + 1),
                "image/jpeg",
            ));
        }
        if refs.is_empty() {
            return Err(JobError::Failed(
                "Choose at least one photo to work from.".to_owned(),
            ));
        }
        let (path, _) = photo(catalog, job.photo_id, &None)?;
        let (dir, stem) = folder_and_stem(&path)?;
        submit.refs = refs;
        submit.width = request.width;
        submit.height = request.height;
        return Ok(Prepared {
            submit,
            dir,
            stem,
            back: Back::AsIs,
        });
    }
    let (path, settings) = photo(catalog, job.photo_id, &params.settings)?;
    let (dir, stem) = folder_and_stem(&path)?;
    let full = shared
        .source
        .render(&path, &settings, shared.source.max_edge())?;
    let canvas = match (request.canvas, request.aspect) {
        (Some(margins), _) => Some(composite::expand_canvas_by(full.w, full.h, margins)),
        (None, Some(aspect)) => Some(composite::expand_canvas(full.w, full.h, aspect)),
        (None, None) => None,
    };
    if let Some(canvas) = canvas {
        let (cw, ch, _, _) = canvas;
        let (sw, sh) = composite::send_size(cw, ch, composite::SEND_EDGE);
        let k = sw as f64 / cw as f64;
        let img = full.resized(
            ((full.w as f64 * k).round() as usize).max(1),
            ((full.h as f64 * k).round() as usize).max(1),
        );
        submit.image = Some(Upload::new(jpeg(&img)?, "photo.jpg", "image/jpeg"));
        submit.width = Some(sw as u32);
        submit.height = Some(sh as u32);
        return Ok(Prepared {
            submit,
            dir,
            stem,
            back: Back::Expand { full, canvas },
        });
    }
    let mask = mask_for(shared, job, request, &full)?;
    if request.mask_required && mask.is_none() {
        return Err(JobError::Failed(NO_MASK.to_owned()));
    }
    let back = match mask {
        Some(mask) => {
            let rect = composite::crop_box(&mask, full.w, full.h, composite::MARGIN)
                .ok_or_else(|| JobError::Failed(NOTHING_MASKED.to_owned()))?;
            let (sw, sh) = composite::send_size(rect.w, rect.h, composite::SEND_EDGE);
            let crop = full.crop(rect.x, rect.y, rect.w, rect.h).resized(sw, sh);
            let sent = composite::mask_for(&mask, full.w, full.h, rect, sw, sh);
            submit.image = Some(Upload::new(jpeg(&crop)?, "photo.jpg", "image/jpeg"));
            submit.mask = Some(Upload::new(png_gray(&sent)?, "mask.png", "image/png"));
            let soft = composite::feathered(&mask, composite::feather_radius(mask.w, mask.h));
            Back::Masked {
                full,
                rect,
                mask: soft,
            }
        }
        None => {
            let (sw, sh) = composite::send_size(full.w, full.h, composite::SEND_EDGE);
            submit.image = Some(Upload::new(
                jpeg(&full.resized(sw, sh))?,
                "photo.jpg",
                "image/jpeg",
            ));
            if request.is_video() {
                Back::AsIs
            } else {
                Back::Whole { full }
            }
        }
    };
    Ok(Prepared {
        submit,
        dir,
        stem,
        back,
    })
}

/// A video file as an upload (within `limit`).
fn file_upload(path: &Path, limit: usize) -> Result<Upload, JobError> {
    let bytes = std::fs::read(path)
        .map_err(|e| JobError::Failed(format!("{} could not be read ({e}).", path.display())))?;
    if bytes.len() > limit {
        return Err(JobError::Failed(format!(
            "{} is larger than {} MB.",
            crate::develop::open::file_name(path),
            limit / (1024 * 1024)
        )));
    }
    let name = crate::develop::open::file_name(path);
    Ok(Upload::new(bytes, &name, &mime_for(path)))
}

/// The audio a subtitles job sends: an audio file as it is, a video's sound taken out first.
fn audio_upload(shared: &Shared, path: &Path) -> Result<Upload, JobError> {
    let ext = extension(path);
    if matches!(ext.as_str(), "mp3" | "wav" | "m4a") {
        return file_upload(path, ai_cloud::MAX_AUDIO_BYTES);
    }
    let tmp = std::env::temp_dir().join(format!("lf-audio-{}.m4a", new_batch_id()));
    shared.source.extract_audio(path, &tmp)?;
    let up = file_upload(&tmp, ai_cloud::MAX_AUDIO_BYTES);
    let _ = std::fs::remove_file(&tmp);
    up
}

fn extension(path: &Path) -> String {
    path.extension()
        .map(|e| e.to_string_lossy().to_ascii_lowercase())
        .unwrap_or_default()
}

/// The upload type for a file, by its extension.
pub fn mime_for(path: &Path) -> String {
    match extension(path).as_str() {
        "mp4" | "m4v" => "video/mp4",
        "mov" => "video/quicktime",
        "webm" => "video/webm",
        "mp3" => "audio/mpeg",
        "wav" => "audio/wav",
        "m4a" => "audio/mp4",
        "png" => "image/png",
        _ => "image/jpeg",
    }
    .to_owned()
}

/// A cloud upscale: the photo in overlapping tiles, each its own job (keyed by the row's key
/// and the tile's number, so resending a tile after a restart returns the first job).
fn upscale(
    shared: &Shared,
    catalog: &Catalog,
    job: &CloudJob,
    params: &Params,
) -> Result<PathBuf, JobError> {
    let request = &params.request;
    let scale = request.scale.unwrap_or(2).clamp(2, 6) as usize;
    let (path, settings) = photo(catalog, job.photo_id, &params.settings)?;
    let (dir, stem) = folder_and_stem(&path)?;
    let mut img = shared
        .source
        .render(&path, &settings, shared.source.max_edge())?;
    let mp = (img.w * scale) as f64 * (img.h * scale) as f64 / 1e6;
    if mp > lf_ai::restore::MAX_UPSCALED_MP {
        let k = (lf_ai::restore::MAX_UPSCALED_MP / mp).sqrt();
        img = img.resized(
            ((img.w as f64 * k) as usize).max(1),
            ((img.h as f64 * k) as usize).max(1),
        );
    }
    let mut tile = 0usize;
    let mut charged = 0i64;
    let mut failure: Option<JobError> = None;
    let stop = AtomicBool::new(false);
    let result = composite::upscale_in_tiles(
        &img,
        scale,
        UPSCALE_TILE,
        &mut |_, _| {},
        &stop,
        &mut |part| {
            tile += 1;
            let mut submit = base_submit(request);
            submit.image = Some(Upload::new(
                png_rgb(part).map_err(|e| lf_ai::AiError::Model(e.to_string()))?,
                "tile.png",
                "image/png",
            ));
            submit.idempotency_key = Some(format!("{}-t{tile}", job.idempotency_key));
            let r = send(shared, &submit)
                .and_then(|sent| finish_tile(shared, catalog, job.id, sent, charged))
                .and_then(|done| {
                    charged += done.charged_paise;
                    let _ = catalog.set_cloud_credits(job.id, 0, charged);
                    fetch(shared, &done)
                })
                .and_then(|bytes| {
                    image::load_from_memory(&bytes)
                        .map(|i| Rgb::from_rgba8(&i.to_rgba8()))
                        .map_err(|e| JobError::Failed(format!("{BAD_RESULT} ({e})")))
                });
            r.map_err(|e| {
                let text = match &e {
                    JobError::Failed(s) => s.clone(),
                    _ => String::new(),
                };
                failure = Some(e);
                stop.store(true, Ordering::SeqCst);
                lf_ai::AiError::Model(text)
            })
        },
    );
    if let Some(e) = failure {
        return Err(e);
    }
    let up = result.map_err(|e| JobError::Failed(e.to_string()))?;
    let _ = catalog.set_cloud_done(job.id, charged);
    let out = crate::ai_job::free_name(&dir, &format!("{stem}_ai"), &job.tool, "tif");
    crate::ai_job::write_tiff16(&out, &up)?;
    catalog
        .set_cloud_written(job.id, &out)
        .map_err(|e| JobError::Failed(e.to_string()))?;
    Ok(out)
}

/// [`finish`] for one tile of an upscale: its credits are added to what the photo's earlier
/// tiles were charged.
fn finish_tile(
    shared: &Shared,
    catalog: &Catalog,
    row: i64,
    mut job: Job,
    before: i64,
) -> Result<Job, JobError> {
    loop {
        let _ = catalog.set_cloud_credits(row, job.held_paise, before + job.charged_paise);
        match job.status {
            JobStatus::Done => return Ok(job),
            JobStatus::Failed => {
                return Err(JobError::Failed(job.error.clone().unwrap_or_else(|| {
                    "The AI service could not finish this photo.".to_owned()
                })));
            }
            _ => {}
        }
        shared.tell(catalog);
        if !shared.wait(shared.options.poll_image) {
            return Err(JobError::Stopped);
        }
        job = ask(shared, &job.id)?;
    }
}

/// Writes the answer as the new file beside the photo (or the file worked on).
fn write(
    dir: &Path,
    stem: &str,
    tool: &str,
    back: Back,
    bytes: &[u8],
    done: &Job,
) -> Result<PathBuf, JobError> {
    let mime = done.result_mime.clone().unwrap_or_default();
    let base = format!("{stem}_ai");
    // Video, audio and text come as they are.
    if !mime.starts_with("image/") && !mime.is_empty()
        || matches!(back, Back::AsIs) && !is_image(bytes)
    {
        let ext = extension_for(&mime, bytes);
        let out = crate::ai_job::free_name(dir, &base, tool, ext);
        write_atomic(&out, bytes)?;
        return Ok(out);
    }
    let decoded = image::load_from_memory(bytes)
        .map_err(|e| JobError::Failed(format!("{BAD_RESULT} ({e})")))?;
    let has_alpha = decoded.color().has_alpha() && tool == "image_cutout";
    let result = Rgb::from_rgba8(&decoded.to_rgba8());
    let picture = match back {
        Back::Masked { full, rect, mask } => composite::composite(&full, &result, rect, &mask),
        Back::Whole { full } if has_alpha => {
            let rgba = image::imageops::resize(
                &decoded.to_rgba8(),
                full.w as u32,
                full.h as u32,
                image::imageops::FilterType::Triangle,
            );
            let out = crate::ai_job::free_name(dir, &base, tool, "png");
            let mut png = Vec::new();
            image::codecs::png::PngEncoder::new(&mut png)
                .write_image(
                    rgba.as_raw(),
                    rgba.width(),
                    rgba.height(),
                    image::ExtendedColorType::Rgba8,
                )
                .map_err(|e| JobError::Failed(e.to_string()))?;
            write_atomic(&out, &png)?;
            return Ok(out);
        }
        Back::Whole { full } => composite::replace(&full, &result),
        Back::Expand { full, canvas } => {
            let (cw, ch, ox, oy) = canvas;
            composite::expand_back(&full, &result, cw, ch, ox, oy)
        }
        Back::AsIs => result,
    };
    let out = crate::ai_job::free_name(dir, &base, tool, "tif");
    crate::ai_job::write_tiff16(&out, &picture)?;
    Ok(out)
}

fn is_image(bytes: &[u8]) -> bool {
    image::guess_format(bytes).is_ok()
}

/// The new file's extension for a result of type `mime`.
pub fn extension_for(mime: &str, bytes: &[u8]) -> &'static str {
    match mime.split(';').next().unwrap_or("").trim() {
        "video/mp4" => "mp4",
        "video/webm" => "webm",
        "video/quicktime" => "mov",
        "audio/mpeg" => "mp3",
        "audio/wav" | "audio/x-wav" => "wav",
        "text/vtt" => "vtt",
        "application/x-subrip" | "text/srt" | "application/srt" => "srt",
        "application/json" => "json",
        "text/plain" => "txt",
        _ if bytes.starts_with(b"WEBVTT") => "vtt",
        _ if bytes.len() > 8 && &bytes[4..8] == b"ftyp" => "mp4",
        _ => "bin",
    }
}

fn write_atomic(out: &Path, bytes: &[u8]) -> Result<(), JobError> {
    let tmp = out.with_extension("lfai.tmp");
    std::fs::write(&tmp, bytes)
        .and_then(|()| std::fs::rename(&tmp, out))
        .map_err(|e| {
            let _ = std::fs::remove_file(&tmp);
            JobError::Failed(format!("The new file could not be written ({e})."))
        })
}

/// `img` as a JPEG (quality 95), what pictures are sent as.
pub fn jpeg(img: &Rgb) -> Result<Vec<u8>, String> {
    let rgb = image::DynamicImage::ImageRgba8(img.to_rgba8()).to_rgb8();
    let mut out = Vec::new();
    image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, 95)
        .write_image(
            rgb.as_raw(),
            rgb.width(),
            rgb.height(),
            image::ExtendedColorType::Rgb8,
        )
        .map_err(|e| e.to_string())?;
    Ok(out)
}

fn png_rgb(img: &Rgb) -> Result<Vec<u8>, String> {
    let rgb = image::DynamicImage::ImageRgba8(img.to_rgba8()).to_rgb8();
    let mut out = Vec::new();
    image::codecs::png::PngEncoder::new(&mut out)
        .write_image(
            rgb.as_raw(),
            rgb.width(),
            rgb.height(),
            image::ExtendedColorType::Rgb8,
        )
        .map_err(|e| e.to_string())?;
    Ok(out)
}

/// A mask as an 8-bit grey PNG (white: change).
pub fn png_gray(mask: &Gray) -> Result<Vec<u8>, String> {
    let g = mask.to_luma8();
    let mut out = Vec::new();
    image::codecs::png::PngEncoder::new(&mut out)
        .write_image(
            g.as_raw(),
            g.width(),
            g.height(),
            image::ExtendedColorType::L8,
        )
        .map_err(|e| e.to_string())?;
    Ok(out)
}

/// The app's [`Source`]: renders on the shared device (one at a time) and finds masks with
/// the local models.
pub struct GpuSource {
    pub gpu: Arc<lf_pipeline::Gpu>,
    pub engine: lf_ai::Engine,
    pub lock: Mutex<()>,
    pub ffmpeg: Option<PathBuf>,
}

impl Source for GpuSource {
    fn render(&self, path: &Path, settings: &EditSettings, max_edge: u32) -> Result<Rgb, String> {
        let _one = self.lock.lock().map_err(|e| e.to_string())?;
        crate::ai_job::render(&self.gpu, path, settings, max_edge)
    }

    fn mask(&self, target: Target, img: &Rgb) -> Result<Gray, String> {
        let stop = AtomicBool::new(false);
        self.engine
            .prepare(target.models(), &mut |_, _| {}, &stop)
            .and_then(|()| lf_ai::segment::mask(&self.engine, target, img, img.w, img.h))
            .map_err(|e| e.to_string())
    }

    fn max_edge(&self) -> u32 {
        self.gpu.max_edge()
    }

    fn extract_audio(&self, video: &Path, out: &Path) -> Result<(), String> {
        let ffmpeg = self
            .ffmpeg
            .as_deref()
            .ok_or_else(|| crate::reel::NO_FFMPEG.to_owned())?;
        crate::reel::extract_audio(ffmpeg, video, out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use lf_catalog::NewPhoto;
    use std::collections::HashMap;

    /// A server in memory: jobs finish after `polls` questions; every send and question is
    /// counted.
    #[derive(Default)]
    struct FakeCloud {
        jobs: Mutex<HashMap<String, (Job, usize)>>,
        by_key: Mutex<HashMap<String, String>>,
        sends: AtomicUsize,
        new_jobs: AtomicUsize,
        polls: usize,
        fail_tool: Option<&'static str>,
        no_credits: bool,
        /// The answer to a send is lost this many times (the job is made all the same).
        lose: AtomicUsize,
        balance: Mutex<i64>,
    }

    impl FakeCloud {
        fn new(polls: usize) -> FakeCloud {
            FakeCloud {
                polls,
                balance: Mutex::new(10_000),
                ..FakeCloud::default()
            }
        }
    }

    impl Cloud for FakeCloud {
        fn submit(&self, s: &Submit) -> Result<Job, AccountError> {
            self.sends.fetch_add(1, Ordering::SeqCst);
            if self.no_credits {
                return Err(AccountError::AiCredits {
                    message: "No credits.".into(),
                    needed_paise: 400,
                    balance_paise: 0,
                });
            }
            let key = s.idempotency_key.clone().expect("every job has a key");
            let mut by_key = self.by_key.lock().unwrap();
            let id = match by_key.get(&key) {
                Some(id) => id.clone(),
                None => {
                    let n = self.new_jobs.fetch_add(1, Ordering::SeqCst);
                    let id = format!("job-{n}");
                    let failed = Some(s.tool.as_str()) == self.fail_tool;
                    *self.balance.lock().unwrap() -= 400;
                    let job = Job {
                        id: id.clone(),
                        tool: s.tool.clone(),
                        model: None,
                        status: if failed {
                            JobStatus::Failed
                        } else {
                            JobStatus::Pending
                        },
                        held_paise: 400,
                        charged_paise: 0,
                        error: failed.then(|| "The model refused it.".to_owned()),
                        result_url: None,
                        result_mime: None,
                        width: None,
                        height: None,
                        balance_paise: Some(*self.balance.lock().unwrap()),
                    };
                    self.jobs.lock().unwrap().insert(id.clone(), (job, 0));
                    by_key.insert(key, id.clone());
                    id
                }
            };
            drop(by_key);
            if self
                .lose
                .try_update(Ordering::SeqCst, Ordering::SeqCst, |n| n.checked_sub(1))
                .is_ok()
            {
                return Err(AccountError::Network("lost".into()));
            }
            self.job(&id)
        }

        fn job(&self, id: &str) -> Result<Job, AccountError> {
            let mut jobs = self.jobs.lock().unwrap();
            let (job, asked) = jobs
                .get_mut(id)
                .ok_or(AccountError::Server(404, "no".into()))?;
            if job.status != JobStatus::Failed {
                *asked += 1;
                if *asked > self.polls {
                    job.status = JobStatus::Done;
                    job.held_paise = 0;
                    job.charged_paise = 400;
                    job.result_url = Some(format!("https://files/{id}"));
                    job.result_mime = Some("image/png".into());
                }
            }
            // Like the server: every answer carries the balance as it is now.
            job.balance_paise = Some(*self.balance.lock().unwrap());
            Ok(job.clone())
        }

        fn download(&self, _url: &str) -> Result<Vec<u8>, AccountError> {
            // The cloud's answer: a flat mid-grey picture.
            let img = Rgb {
                w: 16,
                h: 12,
                data: vec![0.5; 16 * 12 * 3],
            };
            Ok(png_rgb(&img).unwrap())
        }
    }

    /// Renders a dark picture of a fixed size; masks are the left half.
    struct FakeSource;

    impl Source for FakeSource {
        fn render(&self, _: &Path, _: &EditSettings, max_edge: u32) -> Result<Rgb, String> {
            let (w, h) = composite::send_size(120, 80, max_edge as usize);
            Ok(Rgb {
                w,
                h,
                data: (0..w * h * 3).map(|i| (i % 7) as f32 / 100.0).collect(),
            })
        }
        fn mask(&self, _: Target, img: &Rgb) -> Result<Gray, String> {
            let mut g = Gray {
                w: img.w,
                h: img.h,
                data: vec![0.0; img.w * img.h],
            };
            for y in 0..img.h {
                for x in 0..img.w / 2 {
                    g.data[y * img.w + x] = 1.0;
                }
            }
            Ok(g)
        }
        fn max_edge(&self) -> u32 {
            4096
        }
    }

    fn quick() -> Options {
        Options {
            in_flight: 3,
            poll_image: Duration::ZERO,
            poll_video: Duration::ZERO,
            backoff: Duration::ZERO,
        }
    }

    fn catalogue(n: usize) -> (tempfile::TempDir, Vec<i64>) {
        let dir = tempfile::tempdir().unwrap();
        let c = Catalog::open(dir.path()).unwrap();
        let folder = dir.path().join("shoot");
        std::fs::create_dir_all(&folder).unwrap();
        let f = c.add_folder(&folder.to_string_lossy()).unwrap();
        let ids = (0..n)
            .map(|i| {
                let path = folder.join(format!("DSC_{i}.nef"));
                std::fs::write(&path, b"raw").unwrap();
                c.add_photo(
                    f,
                    &NewPhoto {
                        path: path.to_string_lossy().into_owned(),
                        file_size: 3,
                        mtime: 1,
                        kind: "raw".into(),
                        orientation: 1,
                        ..Default::default()
                    },
                )
                .unwrap()
            })
            .collect();
        (dir, ids)
    }

    fn edit_request(mask: MaskSource) -> Request {
        Request {
            tool: "image_edit".into(),
            kind: Some(Kind::Image),
            composite: true,
            prompt: Some("golden hour".into()),
            mask,
            ..Request::default()
        }
    }

    fn run_all(
        root: &Path,
        batch: &str,
        cloud: &FakeCloud,
        stop: &AtomicBool,
        seen: &Mutex<Vec<Progress>>,
    ) -> Report {
        run(
            root,
            batch,
            cloud,
            &FakeSource,
            &quick(),
            stop,
            &AtomicBool::new(false),
            &|p| seen.lock().unwrap().push(p),
        )
        .unwrap()
    }

    #[test]
    fn a_batch_writes_new_files_beside_the_photos_and_counts_credits() {
        let (dir, ids) = catalogue(5);
        let c = Catalog::open(dir.path()).unwrap();
        let photos: Vec<_> = ids.iter().map(|&id| (id, None)).collect();
        let batch = enqueue(&c, &edit_request(MaskSource::Subject), &photos, None).unwrap();
        let cloud = FakeCloud::new(2);
        let seen = Mutex::new(Vec::new());
        let report = run_all(dir.path(), &batch, &cloud, &AtomicBool::new(false), &seen);
        assert_eq!(report.written.len(), 5, "{report:?}");
        assert!(report.failed.is_empty());
        assert_eq!(report.charged_paise, 5 * 400);
        assert_eq!(report.balance_paise, Some(10_000 - 5 * 400));
        assert_eq!(cloud.new_jobs.load(Ordering::SeqCst), 5);
        for p in &report.written {
            let name = p.file_name().unwrap().to_string_lossy().into_owned();
            assert!(name.ends_with("_ai-image_edit.tif"), "{name}");
            assert_eq!(p.parent().unwrap(), dir.path().join("shoot"));
        }
        // The sources are untouched.
        for i in 0..5 {
            assert_eq!(
                std::fs::read(dir.path().join(format!("shoot/DSC_{i}.nef"))).unwrap(),
                b"raw"
            );
        }
        let last = seen.lock().unwrap().last().cloned().unwrap();
        assert_eq!((last.total, last.written, last.held_paise), (5, 5, 0));
        assert!(c.unfinished_cloud_batches().unwrap().is_empty());
    }

    #[test]
    fn outside_the_mask_the_new_file_is_the_render() {
        let (dir, ids) = catalogue(1);
        let c = Catalog::open(dir.path()).unwrap();
        let batch = enqueue(
            &c,
            &edit_request(MaskSource::Subject),
            &[(ids[0], None)],
            None,
        )
        .unwrap();
        let report = run_all(
            dir.path(),
            &batch,
            &FakeCloud::new(0),
            &AtomicBool::new(false),
            &Mutex::new(Vec::new()),
        );
        let out = image::open(&report.written[0]).unwrap().to_rgb16();
        let full = FakeSource
            .render(Path::new("x"), &EditSettings::default_settings(), 4096)
            .unwrap();
        assert_eq!((out.width(), out.height()), (120, 80));
        // The right half (outside the mask) is the render's own 16-bit values.
        for y in 0..80u32 {
            for x in 70..120u32 {
                let want = full.at(x as usize, y as usize);
                let got = out.get_pixel(x, y).0;
                for ch in 0..3 {
                    assert_eq!(got[ch], (want[ch] * 65535.0).round() as u16, "({x}, {y})");
                }
            }
        }
        // Deep in the mask it is the cloud's grey.
        assert!((i32::from(out.get_pixel(10, 40).0[0]) - 32896).abs() < 300);
    }

    #[test]
    fn a_stopped_batch_resumes_without_sending_anything_twice() {
        let (dir, ids) = catalogue(6);
        let c = Catalog::open(dir.path()).unwrap();
        let photos: Vec<_> = ids.iter().map(|&id| (id, None)).collect();
        let batch = enqueue(&c, &edit_request(MaskSource::None), &photos, None).unwrap();
        // The jobs take long on the server; Stop comes once some are sent ("the app quits").
        let cloud = FakeCloud::new(1_000_000);
        let stop = AtomicBool::new(false);
        let seen = Mutex::new(Vec::new());
        std::thread::scope(|s| {
            s.spawn(|| {
                while cloud.new_jobs.load(Ordering::SeqCst) < 3 {
                    std::thread::sleep(Duration::from_millis(5));
                }
                stop.store(true, Ordering::SeqCst);
            });
            let r = run_all(dir.path(), &batch, &cloud, &stop, &seen);
            assert!(r.stopped);
            assert!(r.written.is_empty());
        });
        let sent_before = cloud.new_jobs.load(Ordering::SeqCst);
        assert!(sent_before >= 3);
        let rows = c.cloud_jobs(&batch).unwrap();
        // What the server has is kept (to collect); what was never sent is forgotten.
        assert_eq!(rows.len(), sent_before);
        assert!(
            rows.iter()
                .all(|r| r.status == CloudStatus::Submitted && r.server_id.is_some())
        );
        assert_eq!(c.unfinished_cloud_batches().unwrap(), vec![batch.clone()]);

        // "Restart": the server finishes them; the batch resumes from the catalogue.
        let sends_before = cloud.sends.load(Ordering::SeqCst);
        let resumed = FakeCloud {
            jobs: Mutex::new(std::mem::take(&mut *cloud.jobs.lock().unwrap())),
            by_key: Mutex::new(std::mem::take(&mut *cloud.by_key.lock().unwrap())),
            polls: 0,
            ..FakeCloud::new(0)
        };
        for (job, asked) in resumed.jobs.lock().unwrap().values_mut() {
            *asked = 0;
            job.status = JobStatus::Running;
        }
        let r = run_all(dir.path(), &batch, &resumed, &AtomicBool::new(false), &seen);
        assert_eq!(r.written.len(), sent_before);
        assert_eq!(
            resumed.sends.load(Ordering::SeqCst),
            0,
            "polled, never sent again"
        );
        assert_eq!(resumed.new_jobs.load(Ordering::SeqCst), 0);
        assert!(sends_before >= sent_before);
        assert!(c.unfinished_cloud_batches().unwrap().is_empty());
    }

    #[test]
    fn a_lost_answer_is_sent_again_with_the_same_key_and_charged_once() {
        let (dir, ids) = catalogue(1);
        let c = Catalog::open(dir.path()).unwrap();
        let batch = enqueue(&c, &edit_request(MaskSource::None), &[(ids[0], None)], None).unwrap();
        let cloud = FakeCloud::new(0);
        cloud.lose.store(2, Ordering::SeqCst);
        let r = run_all(
            dir.path(),
            &batch,
            &cloud,
            &AtomicBool::new(false),
            &Mutex::new(Vec::new()),
        );
        assert_eq!(r.written.len(), 1, "{r:?}");
        assert_eq!(cloud.sends.load(Ordering::SeqCst), 3);
        assert_eq!(
            cloud.new_jobs.load(Ordering::SeqCst),
            1,
            "one job, one charge"
        );
        assert_eq!(r.charged_paise, 400);
    }

    #[test]
    fn failed_photos_are_reported_and_retried_with_a_new_key() {
        let (dir, ids) = catalogue(2);
        let c = Catalog::open(dir.path()).unwrap();
        let photos: Vec<_> = ids.iter().map(|&id| (id, None)).collect();
        let batch = enqueue(&c, &edit_request(MaskSource::None), &photos, None).unwrap();
        let cloud = FakeCloud {
            fail_tool: Some("image_edit"),
            ..FakeCloud::new(0)
        };
        let r = run_all(
            dir.path(),
            &batch,
            &cloud,
            &AtomicBool::new(false),
            &Mutex::new(Vec::new()),
        );
        assert_eq!(r.failed.len(), 2);
        assert_eq!(r.failed[0].1, "The model refused it.");
        assert_eq!(r.charged_paise, 0, "failed jobs cost nothing");
        let keys: Vec<String> = c
            .cloud_jobs(&batch)
            .unwrap()
            .into_iter()
            .map(|j| j.idempotency_key)
            .collect();
        assert_eq!(retry_failed(&c, &batch).unwrap(), 2);
        let again = c.cloud_jobs(&batch).unwrap();
        for (j, old) in again.iter().zip(&keys) {
            assert_eq!(j.status, CloudStatus::Queued);
            assert_ne!(&j.idempotency_key, old, "a new attempt, a new key");
        }
        let ok = FakeCloud::new(0);
        let r = run_all(
            dir.path(),
            &batch,
            &ok,
            &AtomicBool::new(false),
            &Mutex::new(Vec::new()),
        );
        assert_eq!(r.written.len(), 2);
    }

    #[test]
    fn running_out_of_credits_stops_the_batch_and_keeps_it_to_resume() {
        let (dir, ids) = catalogue(3);
        let c = Catalog::open(dir.path()).unwrap();
        let photos: Vec<_> = ids.iter().map(|&id| (id, None)).collect();
        let batch = enqueue(&c, &edit_request(MaskSource::None), &photos, None).unwrap();
        let cloud = FakeCloud {
            no_credits: true,
            ..FakeCloud::new(0)
        };
        let r = run_all(
            dir.path(),
            &batch,
            &cloud,
            &AtomicBool::new(false),
            &Mutex::new(Vec::new()),
        );
        assert!(r.needs_credits);
        assert_eq!(r.fatal.as_deref(), Some("No credits."));
        assert!(r.failed.is_empty());
        // Nothing was marked failed: buying credits and resuming carries on.
        assert_eq!(c.unfinished_cloud_batches().unwrap(), vec![batch]);
    }

    #[test]
    fn a_painted_mask_is_needed_and_kept_with_the_job() {
        let (dir, ids) = catalogue(1);
        let c = Catalog::open(dir.path()).unwrap();
        let mut req = edit_request(MaskSource::Painted);
        req.tool = "image_erase".into();
        req.mask_required = true;
        assert_eq!(
            enqueue(&c, &req, &[(ids[0], None)], None),
            Err(NO_MASK.to_owned())
        );
        let mut painted = Gray {
            w: 60,
            h: 40,
            data: vec![0.0; 2400],
        };
        for y in 10..20 {
            for x in 10..20 {
                painted.data[y * 60 + x] = 1.0;
            }
        }
        let batch = enqueue(&c, &req, &[(ids[0], None)], Some(&painted)).unwrap();
        assert!(c.cloud_jobs(&batch).unwrap()[0].mask.is_some());
        let r = run_all(
            dir.path(),
            &batch,
            &FakeCloud::new(0),
            &AtomicBool::new(false),
            &Mutex::new(Vec::new()),
        );
        assert_eq!(r.written.len(), 1, "{r:?}");
        assert!(
            r.written[0]
                .to_string_lossy()
                .ends_with("_ai-image_erase.tif")
        );
    }

    #[test]
    fn an_upscale_goes_in_tiles_and_comes_back_bigger() {
        let (dir, ids) = catalogue(1);
        let c = Catalog::open(dir.path()).unwrap();
        let req = Request {
            tool: "image_upscale".into(),
            kind: Some(Kind::Image),
            scale: Some(2),
            ..Request::default()
        };
        let batch = enqueue(&c, &req, &[(ids[0], None)], None).unwrap();
        let cloud = FakeCloud::new(0);
        let r = run_all(
            dir.path(),
            &batch,
            &cloud,
            &AtomicBool::new(false),
            &Mutex::new(Vec::new()),
        );
        assert_eq!(r.written.len(), 1, "{r:?}");
        let out = image::open(&r.written[0]).unwrap();
        assert_eq!((out.width(), out.height()), (240, 160));
        assert_eq!(r.charged_paise, 400);
    }

    #[test]
    fn results_are_named_by_their_type() {
        assert_eq!(extension_for("video/mp4", b""), "mp4");
        assert_eq!(extension_for("", b"WEBVTT\n\n"), "vtt");
        assert_eq!(extension_for("application/x-subrip", b""), "srt");
        assert_eq!(mime_for(Path::new("a.MOV")), "video/quicktime");
        assert_eq!(mime_for(Path::new("a.m4a")), "audio/mp4");
    }

    #[test]
    fn video_from_a_photo_is_written_as_it_comes() {
        let (dir, ids) = catalogue(1);
        let c = Catalog::open(dir.path()).unwrap();
        let req = Request {
            tool: "video_motion".into(),
            kind: Some(Kind::Video),
            seconds: Some(5),
            ..Request::default()
        };
        let batch = enqueue(&c, &req, &[(ids[0], None)], None).unwrap();
        struct VideoCloud(FakeCloud);
        impl Cloud for VideoCloud {
            fn submit(&self, s: &Submit) -> Result<Job, AccountError> {
                assert!(s.image.is_some() && s.seconds == Some(5));
                self.0.submit(s).map(|mut j| {
                    j.result_mime = j.result_mime.map(|_| "video/mp4".into());
                    j
                })
            }
            fn job(&self, id: &str) -> Result<Job, AccountError> {
                self.0.job(id).map(|mut j| {
                    if j.result_mime.is_some() {
                        j.result_mime = Some("video/mp4".into());
                    }
                    j
                })
            }
            fn download(&self, _: &str) -> Result<Vec<u8>, AccountError> {
                Ok(b"\0\0\0\x18ftypmp42video".to_vec())
            }
        }
        let r = run(
            dir.path(),
            &batch,
            &VideoCloud(FakeCloud::new(0)),
            &FakeSource,
            &quick(),
            &AtomicBool::new(false),
            &AtomicBool::new(false),
            &|_| {},
        )
        .unwrap();
        assert_eq!(r.written.len(), 1, "{r:?}");
        assert!(
            r.written[0]
                .to_string_lossy()
                .ends_with("_ai-video_motion.mp4")
        );
    }
}
