//! Background work: one serial worker thread per [`Lane`], answering through one channel
//! of [`Msg`] values that the UI drains every frame.

use crate::account::{Generation, Token};
use crate::catalog_ext::{Imported, Opened, Pool};
use crate::develop::open::OpenedPhoto;
use crate::device_reset;
use crate::dialogs::batch::BatchProgress;
use crate::dialogs::match_reference::MatchStep;
use crate::export_job::ExportOutcome;
use crate::library::import_ui::{Chosen, Purpose};
use crate::presets_sync::{SyncError, SyncReport};
use crate::update::DownloadProgress;
use eframe::egui;
use lf_account::AccountError;
use lf_account::auth::{SignedIn, User};
use lf_account::entitlement::Decision;
use lf_catalog::import::{Progress, Scan};
use lf_catalog::{Folder, PhotoRow};
use std::any::Any;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

/// A worker thread; jobs on one lane run one at a time, in the order spawned.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Lane {
    /// Sign-in and entitlement calls.
    Account,
    /// Opening and decoding photos.
    Open,
    /// Short disk work: sidecar writes, opening the catalogue, removing a folder, marking
    /// photos missing, rebuilding the thumbnail pool.
    Io,
    /// Quick catalogue reads (folders, a folder's photos), so they never wait behind an
    /// import or an export.
    Query,
    /// Long jobs that may run for minutes: scans and imports, exports, "Apply to N photos",
    /// "Match a reference" (its fit and apply) and the installer download. They never hold
    /// up a sidecar write or the opening of a photo.
    Long,
}

impl Lane {
    /// Every lane, in the order they are started (and waited for at shutdown).
    pub const ALL: [Lane; 5] = [Lane::Account, Lane::Open, Lane::Io, Lane::Query, Lane::Long];

    /// The worker thread's name: `lf-account`, `lf-open`, `lf-io`, `lf-query`, `lf-long`.
    pub fn thread_name(self) -> &'static str {
        match self {
            Lane::Account => "lf-account",
            Lane::Open => "lf-open",
            Lane::Io => "lf-io",
            Lane::Query => "lf-query",
            Lane::Long => "lf-long",
        }
    }
}

/// What a job sends back to the UI. Later screens add their own variants.
#[derive(Debug)]
#[cfg_attr(
    test,
    derive(strum_macros::EnumDiscriminants),
    strum_discriminants(derive(strum_macros::EnumIter, Hash))
)]
pub enum Msg {
    /// The job named `name` panicked; `message` is the panic's text.
    JobFailed { name: String, message: String },
    /// At launch: the stored token, if there is one. Account answers carry the
    /// [`Generation`] they were asked in; the app drops answers from an older one.
    Resumed(Generation, Option<Token>),
    /// `auth/login` answered (`TwoFactorRequired` means ask for the code); a token that
    /// came back is already stored.
    SignedIn(Generation, Result<SignedIn, AccountError>),
    /// `auth/me` answered (at launch, with the stored token).
    Me(Generation, Result<User, AccountError>),
    /// The entitlement gate decided.
    Gate(Generation, Decision),
    /// The account lane cleared stored credentials (sign-out, studio switch, a 401).
    Cleared,
    /// The installer download moved on or finished.
    Download(DownloadProgress),
    /// A folder was chosen (picker or typed path) for `purpose`: the folder, `None` when the
    /// picker was cancelled, or why a typed path cannot be used. Answers whose `ticket` is
    /// not the latest are ignored.
    FolderChosen {
        purpose: Purpose,
        ticket: u64,
        result: Result<Option<Chosen>, String>,
    },
    /// The catalogue at `root` was opened, with its thumbnail pool and frame cache.
    CatalogueOpened {
        root: PathBuf,
        result: Result<Box<Opened>, String>,
    },
    /// A thumbnail pool built again after a device error.
    PoolReady(Result<Pool, String>),
    /// A folder's photos were marked missing after the user confirmed it.
    MarkedMissing {
        folder_id: i64,
        result: Result<usize, String>,
    },
    /// A folder was scanned for photos (picked, or rescanned).
    Scanned { folder: PathBuf, scan: Scan },
    /// An import moved on.
    ImportProgress(Progress),
    /// An import finished.
    ImportDone(Result<Imported, String>),
    /// The catalogue's folders, with their photo counts (`root`: the catalogue asked).
    Folders {
        root: PathBuf,
        result: Result<Vec<Folder>, String>,
    },
    /// A folder's photos, in capture order.
    Photos {
        /// The catalogue asked (a list for one left behind is dropped).
        root: PathBuf,
        folder_id: i64,
        result: Result<Vec<PhotoRow>, String>,
    },
    /// A folder was removed from the catalogue.
    FolderRemoved {
        folder_id: i64,
        result: Result<(), String>,
    },
    /// Flags, stars or a colour label were saved in the catalogue at `root` (the grid already
    /// shows them); an error reloads the folder's rows.
    Marked {
        root: PathBuf,
        result: Result<usize, String>,
    },
    /// A title, caption, creator, copyright or keyword change was saved in the catalogue at
    /// `root` (the library already shows it); an error reloads the folder's rows.
    MetaSaved {
        root: PathBuf,
        result: Result<usize, String>,
    },
    /// A photo opened for Develop (or why it cannot be), for the request of `generation`;
    /// answers from an older request are dropped.
    Opened {
        photo_id: i64,
        generation: u64,
        result: Result<Box<OpenedPhoto>, String>,
    },
    /// A neighbour was decoded into the frame cache (`Ok(false)`: skipped).
    Preopened {
        photo_id: i64,
        result: Result<bool, String>,
    },
    /// The answer to the device-reset message box.
    DeviceReset(device_reset::Choice),
    /// The `Io` lane wrote the waiting sidecars (the first error, if any).
    SidecarWritten(Result<(), String>),
    /// A studio preset sync ended (asked in `Generation`; older answers are dropped by the
    /// session, the library re-reads its preset list either way).
    PresetsSynced(Generation, Result<SyncReport, SyncError>),
    /// "Apply to N photos" moved on (or ended: `finished`).
    BatchProgress(BatchProgress),
    /// "Match a reference…": the picker, the fit's progress and answer, the apply's. A
    /// sign-out found during a fit (`MatchStep::SignedOut`) goes on to the session.
    Match(MatchStep),
    /// An export to disk moved on: `done` photos handled of `total`.
    ExportProgress { done: usize, total: usize },
    /// An export to disk ended (finished or stopped), or why it was refused (the sentence to
    /// show).
    ExportDone(Result<ExportOutcome, String>),
    /// The studio's galleries, for the gallery dialog's list of `ticket`.
    Galleries {
        ticket: u64,
        result: Result<Vec<lf_account::galleries::Gallery>, String>,
    },
    /// A gallery's sections.
    GallerySections {
        gallery: i64,
        result: Result<Vec<lf_account::galleries::Section>, String>,
    },
    /// An upload to a gallery moved on.
    GalleryProgress { done: usize, total: usize },
    /// An upload to a gallery finished (or could not start).
    GalleryDone(Result<crate::gallery_job::GalleryOutcome, String>),
    /// A card was scanned and its photos judged (capture dates, suspected duplicates).
    IngestPlanned(Result<Vec<lf_catalog::ingest::Planned>, String>),
    /// Copying from a card moved on.
    IngestProgress { done: usize, total: usize },
    /// Copying from a card ended: the folder the copies are in, and what was done.
    IngestDone(Result<(PathBuf, lf_catalog::ingest::IngestOutcome), String>),
    /// A `.cube` LUT was copied into the catalogue and loaded (its name), or why not.
    LutImported(Result<String, String>),
    /// A `.dcp` camera profile was copied into the catalogue and loaded (its name), or why not.
    DcpImported(Result<String, String>),
    /// "Import Lightroom presets…"'s picker for the dialog `dialog` answered (empty: cancelled).
    LrPicked { dialog: u64, paths: Vec<PathBuf> },
    /// Lightroom presets were imported into the catalogue at `root`: what was done.
    LrImported {
        root: PathBuf,
        report: crate::lightroom::import::ImportReport,
    },
    /// "Match a Lightroom example…"'s picker for the dialog `dialog` answered (none: cancelled).
    LrExamplePicked {
        dialog: u64,
        pick: crate::dialogs::lr_example::Pick,
        path: Option<PathBuf>,
    },
    /// "Match a Lightroom example…" for the dialog `dialog` ended: the match, or why not.
    LrExampleFitted {
        dialog: u64,
        result: Result<Box<crate::dialogs::lr_example::Matched>, String>,
    },
    /// "Rename…" renamed photos (`root`: the catalogue): how many, or why none.
    Renamed {
        root: PathBuf,
        result: Result<usize, String>,
    },
    /// The reference view's photo was rendered (`generation`: the request that asked).
    ReferenceRendered {
        generation: u64,
        id: i64,
        result: Result<Box<crate::library::compare::Pixels>, String>,
    },
    /// The second window's photo was rendered (`generation`: the request that asked).
    SecondWindowRendered {
        generation: u64,
        id: i64,
        result: Result<Box<crate::library::compare::Pixels>, String>,
    },
    /// A slideshow's photo was rendered (`generation`: the show that asked).
    SlideRendered {
        generation: u64,
        id: i64,
        result: Result<Box<crate::library::compare::Pixels>, String>,
    },
    /// Remove objects' "Select wires": the wires found in photo `id` (the mask's size).
    WiresSelected {
        id: i64,
        result: Result<lf_ai::Gray, String>,
    },
    /// Remove objects' "Select people": the people found in photo `id` (the mask's size).
    PeopleSelected {
        id: i64,
        result: Result<lf_ai::Gray, String>,
    },
    /// The painting dialog's "Click an object": the object found in photo `id` (the mask's
    /// size) with the picture's encoding for the next click; `erase` takes it away.
    ObjectSelected {
        id: i64,
        erase: bool,
        result: Result<(std::sync::Arc<lf_ai::objects::Embedding>, lf_ai::Gray), String>,
    },
    /// Auto-sync made a change on other photos (`root`: the catalogue): which, and which failed.
    Synced {
        root: PathBuf,
        ids: Vec<i64>,
        failed: Vec<(i64, String)>,
    },
    /// The Library's Rotate left or right was saved for `ids` (but `failed`).
    Turned {
        root: PathBuf,
        ids: Vec<i64>,
        failed: Vec<(i64, String)>,
    },
    /// "Edit in external editor" made its copy and opened it: the copy and why the editor did not start (if it did not), or why no copy was made.
    EditInDone(Result<(PathBuf, Option<String>), String>),
    /// Printing moved on.
    PrintProgress { done: usize, total: usize },
    /// The PDF was written (its path, and whether it was opened to print), or why not.
    PrintDone(Result<(PathBuf, bool), String>),
    /// Merge to HDR moved on.
    MergeProgress { done: usize, total: usize },
    /// Merge to HDR wrote the merged photo, or why not.
    MergeDone(Result<PathBuf, String>),
    /// A lens profile for the open photo (its lensfun name and sliders), or why not.
    LensProfile {
        photo_id: i64,
        result: Result<(String, lf_settings::lens::Lens), String>,
    },
    /// A map tile arrived (or could not be had).
    Tile {
        key: crate::library::map::TileKey,
        result: Result<crate::library::map::TileBytes, String>,
    },
    /// Photos were read for their place (how many gained one).
    PlacesRead {
        root: PathBuf,
        result: Result<usize, String>,
    },
    /// Remove objects' picture of the photo to paint on.
    RemoveRendered {
        id: i64,
        result: Result<Box<crate::library::compare::Pixels>, String>,
    },
    /// A stack change was saved (with a message to show), or why not; auto-stacking ends
    /// with one too.
    Stacked {
        root: PathBuf,
        /// From auto-stacking (its dialog closes).
        auto: bool,
        result: Result<Option<String>, String>,
    },
    /// "Find similar": the photos like `of`, nearest first.
    Similar {
        root: PathBuf,
        of: i64,
        result: Result<Vec<i64>, String>,
    },
    /// Smart previews made, and photos that could not be read.
    SmartPreviews(Result<(usize, usize), String>),
    /// Web gallery: the site's page, or why it could not be made.
    WebGalleryDone(Result<PathBuf, String>),
    /// "Tag from GPX track": how many photos were placed, of how many.
    Geotagged {
        root: PathBuf,
        result: Result<(usize, usize), String>,
    },
    /// Auto import looked at its watched folder: how many photos it moved into `folder`.
    AutoImported {
        root: PathBuf,
        folder: PathBuf,
        result: Result<usize, String>,
    },
    /// Auto-stacking read `done` of `total` photos.
    StackProgress { done: usize, total: usize },
    /// An AI tool moved on.
    AiProgress(crate::ai_job::Step),
    /// An AI tool finished: what it made, or why it stopped.
    AiDone(Result<crate::ai_job::Report, String>),
    /// Cloud AI's tools, for the dialog `dialog`.
    CloudTools {
        dialog: u64,
        result: Result<lf_account::ai_cloud::Tools, String>,
    },
    /// A cloud AI price, for the dialog `dialog`.
    CloudQuoted {
        dialog: u64,
        result: Result<lf_account::ai_cloud::Quote, lf_account::AccountError>,
    },
    /// A cloud AI batch moved on.
    CloudProgress(crate::cloud_job::Progress),
    /// A cloud AI batch finished or stopped.
    CloudDone(Result<crate::cloud_job::Report, String>),
    /// Cloud AI batches a quit or crash left unfinished in the catalogue at `root`.
    CloudUnfinished {
        root: PathBuf,
        result: Result<Vec<(String, lf_catalog::cloud_jobs::BatchTotals)>, String>,
    },
    /// A photo for Compare was rendered (or not), for the comparison `generation`.
    CompareRendered {
        generation: u64,
        id: i64,
        result: Result<Box<crate::library::compare::Pixels>, String>,
    },
    /// The catalogue's albums (`root`: the catalogue asked).
    Albums {
        root: PathBuf,
        result: Result<Vec<lf_catalog::albums::Album>, String>,
    },
    /// An album's photos (a smart album's as its rule picks them now).
    AlbumPhotos {
        root: PathBuf,
        album_id: i64,
        result: Result<Vec<PhotoRow>, String>,
    },
    /// The People list, face pictures decoded (`root`: the catalogue asked).
    People {
        root: PathBuf,
        result: Result<Vec<crate::library::people_ui::Listed>, String>,
    },
    /// A person's (or a suggested group's) photos.
    PersonPhotos {
        root: PathBuf,
        group: lf_catalog::people::Group,
        result: Result<Vec<PhotoRow>, String>,
    },
    /// A person was named, renamed, merged, forgotten or had photos taken out: what to say,
    /// and the person to show, or why not.
    PeopleChanged {
        root: PathBuf,
        result: Result<(String, Option<lf_catalog::people::Group>), String>,
    },
    /// An album was made, changed, filled or emptied: what to say, and the album to show
    /// (a new one), or why not.
    AlbumChanged {
        root: PathBuf,
        result: Result<(String, Option<i64>), String>,
    },

    #[cfg(test)]
    Probe(&'static str),
}

type Work = Box<dyn FnOnce() -> Msg + Send>;

struct Job {
    name: String,
    work: Work,
}

/// The lanes and the channel they answer on.
///
/// [`Jobs::shutdown`] (called from `App::on_exit`) stops every lane from accepting work; each
/// lane finishes the job it is running, and the jobs still queued are discarded without
/// running (each logged by name at warn). It waits for the lanes until one shared deadline
/// (`timeout` after the call, so each lane is bounded by it) and logs any lane that is still
/// busy, which is then abandoned. Results produced during shutdown are dropped silently.
/// Dropping `Jobs` without `shutdown` does the same without waiting.
pub struct Jobs {
    lanes: Vec<Worker>,
    stopping: Arc<AtomicBool>,
    results: Receiver<Msg>,
    reporter: Reporter,
}

/// Lets a running job send messages before it finishes (progress).
#[derive(Clone)]
pub struct Reporter {
    results: Sender<Msg>,
    ctx: egui::Context,
}

impl Reporter {
    /// Sends `msg` to the UI and wakes it; dropped silently once the app has gone.
    pub fn send(&self, msg: Msg) {
        if self.results.send(msg).is_ok() {
            self.ctx.request_repaint();
        }
    }
}

/// Lets a running job queue work on another lane (a match's AI step asks the account lane
/// for a fresh entitlement and waits for the answer). It holds the lanes' queues open, so a
/// job keeps it only while it runs; after shutdown it queues nothing.
#[derive(Clone)]
pub struct Spawner {
    queues: Vec<(Lane, Sender<Job>)>,
    stopping: Arc<AtomicBool>,
}

impl Spawner {
    /// Queues `f` on `lane`, as [`Jobs::spawn`].
    pub fn spawn(&self, lane: Lane, name: &str, f: impl FnOnce() -> Msg + Send + 'static) {
        let queue = self.queues.iter().find(|(l, _)| *l == lane).map(|(_, q)| q);
        let job = Job {
            name: name.to_owned(),
            work: Box::new(f),
        };
        if self.stopping.load(Ordering::SeqCst) || queue.is_none_or(|q| q.send(job).is_err()) {
            log::warn!(
                "the {} worker has stopped; job \"{name}\" was dropped",
                lane.thread_name()
            );
        }
    }
}

struct Worker {
    lane: Lane,
    /// `None` once the lane stops accepting work.
    queue: Option<Sender<Job>>,
    thread: Option<JoinHandle<()>>,
}

impl Jobs {
    /// Starts the lanes; each finished job wakes `ctx`.
    pub fn new(ctx: egui::Context) -> Jobs {
        let (results_tx, results) = mpsc::channel();
        let stopping = Arc::new(AtomicBool::new(false));
        let lanes = Lane::ALL
            .into_iter()
            .map(|lane| start_lane(lane, results_tx.clone(), ctx.clone(), stopping.clone()))
            .collect();
        Jobs {
            lanes,
            stopping,
            results,
            reporter: Reporter {
                results: results_tx.clone(),
                ctx: ctx.clone(),
            },
        }
    }

    /// Queues `f` on `lane`. The closure gets nothing but what it captures.
    pub fn spawn(&self, lane: Lane, name: &str, f: impl FnOnce() -> Msg + Send + 'static) {
        let job = Job {
            name: name.to_owned(),
            work: Box::new(f),
        };
        let queue = self
            .lanes
            .iter()
            .find(|w| w.lane == lane)
            .and_then(|w| w.queue.as_ref());
        if queue.is_none_or(|queue| queue.send(job).is_err()) {
            log::warn!(
                "the {} worker has stopped; job \"{name}\" was dropped",
                lane.thread_name()
            );
        }
    }

    /// A handle a job can capture to report progress while it runs.
    pub fn reporter(&self) -> Reporter {
        self.reporter.clone()
    }

    /// A handle a job can capture to queue work on another lane.
    pub fn spawner(&self) -> Spawner {
        Spawner {
            queues: self
                .lanes
                .iter()
                .filter_map(|w| w.queue.clone().map(|q| (w.lane, q)))
                .collect(),
            stopping: self.stopping.clone(),
        }
    }

    /// Every message sent since the last call, without waiting.
    pub fn drain(&self) -> Vec<Msg> {
        self.results.try_iter().collect()
    }

    /// Stops the lanes as described on [`Jobs`] and waits up to `timeout` for their running
    /// jobs. Returns the lanes still busy at the deadline (abandoned, not joined).
    pub fn shutdown(&mut self, timeout: Duration) -> Vec<Lane> {
        self.stop();
        let deadline = Instant::now() + timeout;
        let mut abandoned = Vec::new();
        for worker in &mut self.lanes {
            let Some(thread) = worker.thread.take() else {
                continue;
            };
            while !thread.is_finished() && Instant::now() < deadline {
                std::thread::sleep(Duration::from_millis(5));
            }
            if thread.is_finished() {
                let _ = thread.join();
            } else {
                log::warn!(
                    "the {} worker did not finish its job within {timeout:?}; abandoning it",
                    worker.lane.thread_name()
                );
                abandoned.push(worker.lane);
            }
        }
        abandoned
    }

    /// Stops accepting work and tells the workers to discard what is queued.
    fn stop(&mut self) {
        self.stopping.store(true, Ordering::SeqCst);
        for worker in &mut self.lanes {
            worker.queue = None;
        }
    }
}

impl Drop for Jobs {
    fn drop(&mut self) {
        self.stop();
    }
}

fn start_lane(
    lane: Lane,
    results: Sender<Msg>,
    ctx: egui::Context,
    stopping: Arc<AtomicBool>,
) -> Worker {
    let (queue, jobs) = mpsc::channel::<Job>();
    let thread = std::thread::Builder::new()
        .name(lane.thread_name().to_owned())
        .spawn(move || {
            for Job { name, work } in jobs {
                if stopping.load(Ordering::SeqCst) {
                    log::warn!("shutting down: job \"{name}\" was discarded without running");
                    continue;
                }
                let msg = catch_unwind(AssertUnwindSafe(work)).unwrap_or_else(|panic| {
                    let message = panic_message(panic.as_ref());
                    log::error!("job \"{name}\" panicked: {message}");
                    Msg::JobFailed { name, message }
                });
                // The receiver may be gone during shutdown; the result is then dropped.
                if results.send(msg).is_ok() {
                    ctx.request_repaint();
                }
            }
        })
        .expect("spawning a worker thread");
    Worker {
        lane,
        queue: Some(queue),
        thread: Some(thread),
    }
}

/// What the photographer reads when the job named `name` panicked: the plain action and a
/// pointer to the log (the panic's own text is logged by the lane, never shown).
pub fn failed_text(name: &str) -> String {
    let action = match name {
        "open photo" => "opening the photo",
        "pre-open photo" => "preparing the next photo",
        "match" => "matching the reference",
        "match apply" => "applying the match",
        "export" => "exporting",
        "batch" => "applying the edits",
        "import" => "importing the folder",
        "add folder" | "rescan" => "reading the folder",
        "open catalogue" => "opening the catalogue",
        "thumbnail pool" => "restarting the thumbnails",
        "photos" => "listing the photos",
        "folders" => "listing the folders",
        "remove folder" => "removing the folder",
        "mark missing" => "marking the photos missing",
        "write sidecar" => "saving an edit file",
        "update" => "downloading the update",
        "sign in" => "signing in",
        "sign out" | "forget" => "signing out",
        "resume" | "me" => "checking your account",
        "entitlement" | "forget entitlement" => "checking your studio",
        "sync presets" => "syncing the studio presets",
        _ => "working in the background",
    };
    format!("Something went wrong while {action}. Details are in the log.")
}

fn panic_message(panic: &(dyn Any + Send)) -> String {
    if let Some(text) = panic.downcast_ref::<&str>() {
        (*text).to_owned()
    } else if let Some(text) = panic.downcast_ref::<String>() {
        text.clone()
    } else {
        "the job stopped unexpectedly".to_owned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn label(msg: &Msg) -> String {
        match msg {
            Msg::Probe(text) => (*text).to_owned(),
            Msg::JobFailed { name, message } => format!("{name} failed: {message}"),
            other => format!("{other:?}"),
        }
    }

    fn drain_until(jobs: &Jobs, count: usize) -> Vec<String> {
        let deadline = Instant::now() + Duration::from_secs(10);
        let mut got = Vec::new();
        while got.len() < count && Instant::now() < deadline {
            got.extend(jobs.drain().iter().map(label));
            std::thread::sleep(Duration::from_millis(5));
        }
        got
    }

    #[test]
    fn a_failed_job_reads_as_a_plain_sentence() {
        assert_eq!(
            failed_text("export"),
            "Something went wrong while exporting. Details are in the log."
        );
        assert_eq!(
            failed_text("open photo"),
            "Something went wrong while opening the photo. Details are in the log."
        );
        assert_eq!(
            failed_text("something new"),
            "Something went wrong while working in the background. Details are in the log."
        );
    }

    #[test]
    fn jobs_delivers_results_in_order_per_lane_and_survives_a_panic() {
        let jobs = Jobs::new(egui::Context::default());
        assert!(jobs.drain().is_empty());
        jobs.spawn(Lane::Io, "first", || panic!("disk on fire"));
        jobs.spawn(Lane::Io, "second", || {
            assert_eq!(std::thread::current().name(), Some("lf-io"));
            Msg::Probe("second")
        });
        jobs.spawn(Lane::Io, "third", || Msg::Probe("third"));

        let got = drain_until(&jobs, 3);
        assert_eq!(got, ["first failed: disk on fire", "second", "third"]);
        assert!(jobs.drain().is_empty());

        jobs.spawn(Lane::Io, "progress", {
            let reporter = jobs.reporter();
            move || {
                reporter.send(Msg::Probe("halfway"));
                Msg::Probe("done")
            }
        });
        assert_eq!(drain_until(&jobs, 2), ["halfway", "done"]);
    }

    #[test]
    fn a_job_can_queue_work_on_another_lane_and_wait_for_it() {
        let jobs = Jobs::new(egui::Context::default());
        let spawner = jobs.spawner();
        jobs.spawn(Lane::Open, "asks", move || {
            let (tx, rx) = mpsc::channel();
            spawner.spawn(Lane::Account, "answers", move || {
                tx.send(std::thread::current().name().map(str::to_owned))
                    .unwrap();
                Msg::Probe("answered")
            });
            let from = rx.recv_timeout(Duration::from_secs(10)).unwrap();
            assert_eq!(from.as_deref(), Some("lf-account"));
            Msg::Probe("asked")
        });
        let mut got = drain_until(&jobs, 2);
        got.sort();
        assert_eq!(got, ["answered", "asked"]);
    }

    #[test]
    fn each_lane_runs_on_its_own_named_thread() {
        let jobs = Jobs::new(egui::Context::default());
        for lane in Lane::ALL {
            jobs.spawn(lane, lane.thread_name(), move || {
                assert_eq!(std::thread::current().name(), Some(lane.thread_name()));
                Msg::Probe(lane.thread_name())
            });
        }
        let mut got = drain_until(&jobs, 5);
        got.sort();
        assert_eq!(
            got,
            ["lf-account", "lf-io", "lf-long", "lf-open", "lf-query"]
        );
    }

    #[test]
    fn a_sidecar_write_finishes_while_a_long_job_runs() {
        use crate::develop::debounce::{PendingWrite, SidecarSaver};
        let dir = tempfile::tempdir().unwrap();
        let mut jobs = Jobs::new(egui::Context::default());
        // An export (or an import) that runs until it is told to stop.
        let release = Arc::new(AtomicBool::new(false));
        let (started_tx, started) = mpsc::channel();
        {
            let release = release.clone();
            jobs.spawn(Lane::Long, "export", move || {
                started_tx.send(()).unwrap();
                while !release.load(Ordering::SeqCst) {
                    std::thread::sleep(Duration::from_millis(10));
                }
                Msg::Probe("export")
            });
        }
        started.recv_timeout(Duration::from_secs(10)).unwrap();

        let photo = dir.path().join("a.jpg");
        let saver = SidecarSaver::new();
        let sidecar = crate::develop::debounce::tests::sidecar(0.5);
        saver.push(PendingWrite::new(1, &photo, sidecar), Instant::now());
        saver.pump(Instant::now() + Duration::from_secs(5), &jobs);
        let deadline = Instant::now() + Duration::from_secs(10);
        let mut written = false;
        while !written && Instant::now() < deadline {
            written = jobs
                .drain()
                .iter()
                .any(|m| matches!(m, Msg::SidecarWritten(Ok(()))));
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(written, "the sidecar was written while the long job ran");
        assert!(lf_catalog::sidecar::path_for(&photo).exists());
        release.store(true, Ordering::SeqCst);
        assert!(jobs.shutdown(Duration::from_secs(5)).is_empty());
    }

    #[test]
    fn shutdown_finishes_the_running_job_and_discards_the_queue() {
        let mut jobs = Jobs::new(egui::Context::default());
        let first_done = Arc::new(AtomicBool::new(false));
        let others_ran = Arc::new(AtomicBool::new(false));
        let (started_tx, started) = mpsc::channel();
        {
            let first_done = first_done.clone();
            jobs.spawn(Lane::Io, "slow", move || {
                started_tx.send(()).unwrap();
                std::thread::sleep(Duration::from_millis(200));
                first_done.store(true, Ordering::SeqCst);
                Msg::Probe("slow")
            });
        }
        for name in ["queued 1", "queued 2"] {
            let others_ran = others_ran.clone();
            jobs.spawn(Lane::Io, name, move || {
                others_ran.store(true, Ordering::SeqCst);
                Msg::Probe("queued")
            });
        }
        started.recv_timeout(Duration::from_secs(10)).unwrap();

        let begun = Instant::now();
        let abandoned = jobs.shutdown(Duration::from_secs(2));
        assert!(begun.elapsed() < Duration::from_secs(2));
        assert!(abandoned.is_empty());
        assert!(
            first_done.load(Ordering::SeqCst),
            "the running job finished"
        );
        assert!(!others_ran.load(Ordering::SeqCst), "queued jobs never ran");

        // Nothing is accepted after shutdown.
        jobs.spawn(Lane::Io, "late", || Msg::Probe("late"));
        std::thread::sleep(Duration::from_millis(50));
        assert!(!jobs.drain().iter().any(|m| matches!(m, Msg::Probe("late"))));
    }

    #[test]
    fn shutdown_abandons_a_job_that_never_ends_at_the_bound() {
        let mut jobs = Jobs::new(egui::Context::default());
        let release = Arc::new(AtomicBool::new(false));
        let (started_tx, started) = mpsc::channel();
        {
            let release = release.clone();
            jobs.spawn(Lane::Open, "endless", move || {
                started_tx.send(()).unwrap();
                while !release.load(Ordering::SeqCst) {
                    std::thread::sleep(Duration::from_millis(10));
                }
                Msg::Probe("endless")
            });
        }
        started.recv_timeout(Duration::from_secs(10)).unwrap();

        let begun = Instant::now();
        let abandoned = jobs.shutdown(Duration::from_millis(300));
        let took = begun.elapsed();
        assert_eq!(abandoned, vec![Lane::Open]);
        assert!(
            took >= Duration::from_millis(300),
            "waited for the bound ({took:?})"
        );
        assert!(
            took < Duration::from_secs(5),
            "returned at the bound ({took:?})"
        );
        release.store(true, Ordering::SeqCst);
    }
}

/// Who handles each message, and one of each, for the tests that check every message reaches
/// its owner (`session_flow`, `library`).
#[cfg(test)]
pub(crate) mod owners {
    use super::*;
    use crate::update::DownloadProgress;
    use std::collections::HashSet;
    use std::path::Path;

    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub enum Owner {
        Session,
        Library,
        /// `App::handle` itself, before the library and the session see it.
        App,
        /// Both look at it: the library resets its own waits and passes it on.
        Shared,
        Test,
    }

    /// Exhaustive on purpose: a new `Msg` variant does not compile until it is placed here.
    /// Then add one to [`every_message`] (`every_message_holds_each_variant_once` compares it
    /// with every variant strum lists, and fails until it is there); the owner's test then
    /// feeds it to the owner.
    pub fn owner(msg: &Msg) -> Owner {
        match msg {
            Msg::JobFailed { .. } | Msg::PresetsSynced(..) => Owner::Shared,
            Msg::Match(MatchStep::SignedOut(..)) => Owner::Session,
            Msg::Resumed(..)
            | Msg::SignedIn(..)
            | Msg::Me(..)
            | Msg::Gate(..)
            | Msg::Cleared
            | Msg::Download(..) => Owner::Session,
            Msg::FolderChosen { .. }
            | Msg::CatalogueOpened { .. }
            | Msg::PoolReady(..)
            | Msg::MarkedMissing { .. }
            | Msg::Scanned { .. }
            | Msg::ImportProgress(..)
            | Msg::ImportDone(..)
            | Msg::Folders { .. }
            | Msg::Photos { .. }
            | Msg::FolderRemoved { .. }
            | Msg::Marked { .. }
            | Msg::MetaSaved { .. }
            | Msg::Opened { .. }
            | Msg::Preopened { .. }
            | Msg::SidecarWritten(..)
            | Msg::BatchProgress(..)
            | Msg::Match(..)
            | Msg::ExportProgress { .. }
            | Msg::ExportDone(..)
            | Msg::Galleries { .. }
            | Msg::GallerySections { .. }
            | Msg::GalleryProgress { .. }
            | Msg::GalleryDone(..)
            | Msg::IngestPlanned(..)
            | Msg::IngestProgress { .. }
            | Msg::IngestDone(..)
            | Msg::LutImported(..)
            | Msg::DcpImported(..)
            | Msg::LrPicked { .. }
            | Msg::LrImported { .. }
            | Msg::LrExamplePicked { .. }
            | Msg::LrExampleFitted { .. }
            | Msg::Synced { .. }
            | Msg::PeopleSelected { .. }
            | Msg::ObjectSelected { .. }
            | Msg::WiresSelected { .. }
            | Msg::SlideRendered { .. }
            | Msg::ReferenceRendered { .. }
            | Msg::SecondWindowRendered { .. }
            | Msg::Turned { .. }
            | Msg::Renamed { .. }
            | Msg::EditInDone(..)
            | Msg::PrintProgress { .. }
            | Msg::PrintDone(..)
            | Msg::MergeProgress { .. }
            | Msg::MergeDone(..)
            | Msg::Albums { .. }
            | Msg::CompareRendered { .. }
            | Msg::AiProgress(..)
            | Msg::RemoveRendered { .. }
            | Msg::Tile { .. }
            | Msg::LensProfile { .. }
            | Msg::PlacesRead { .. }
            | Msg::AiDone(..)
            | Msg::CloudTools { .. }
            | Msg::CloudQuoted { .. }
            | Msg::CloudProgress(..)
            | Msg::CloudDone(..)
            | Msg::CloudUnfinished { .. }
            | Msg::Stacked { .. }
            | Msg::AutoImported { .. }
            | Msg::Geotagged { .. }
            | Msg::WebGalleryDone(..)
            | Msg::SmartPreviews(..)
            | Msg::Similar { .. }
            | Msg::StackProgress { .. }
            | Msg::AlbumPhotos { .. }
            | Msg::AlbumChanged { .. }
            | Msg::People { .. }
            | Msg::PersonPhotos { .. }
            | Msg::PeopleChanged { .. } => Owner::Library,
            Msg::DeviceReset(..) => Owner::App,
            Msg::Probe(..) => Owner::Test,
        }
    }

    /// One of every variant: account answers at `generation`; paths under `dir`. None of
    /// them reaches the network, the keychain or a real catalogue from a fresh session or
    /// library.
    pub fn every_message(generation: Generation, dir: &Path) -> Vec<Msg> {
        use crate::library::import_ui::Purpose;
        use lf_catalog::import::{Progress, Scan};
        vec![
            Msg::JobFailed {
                name: "test".into(),
                message: "boom".into(),
            },
            Msg::Resumed(generation, None),
            Msg::SignedIn(generation, Err(AccountError::Network("offline".into()))),
            Msg::Me(generation, Err(AccountError::Server(400, "no".into()))),
            Msg::Gate(generation, Decision::ChooseStudio),
            Msg::Cleared,
            Msg::Download(DownloadProgress::Progress { done: 1, total: 2 }),
            Msg::FolderChosen {
                purpose: Purpose::AddFolder,
                ticket: 99,
                result: Ok(None),
            },
            Msg::CatalogueOpened {
                root: dir.join("elsewhere"),
                result: Err("no".into()),
            },
            Msg::PoolReady(Err("no".into())),
            Msg::MarkedMissing {
                folder_id: 1,
                result: Err("no".into()),
            },
            Msg::Scanned {
                folder: dir.join("gone"),
                scan: Scan {
                    candidates: Vec::new(),
                    root_readable: false,
                },
            },
            Msg::ImportProgress(Progress { done: 0, total: 1 }),
            Msg::ImportDone(Err("no".into())),
            Msg::Folders {
                root: dir.to_path_buf(),
                result: Err("no".into()),
            },
            Msg::Photos {
                root: dir.to_path_buf(),
                folder_id: 1,
                result: Err("no".into()),
            },
            Msg::FolderRemoved {
                folder_id: 1,
                result: Err("no".into()),
            },
            Msg::Marked {
                root: dir.join("elsewhere"),
                result: Err("no".into()),
            },
            Msg::MetaSaved {
                root: dir.join("elsewhere"),
                result: Err("no".into()),
            },
            Msg::Opened {
                photo_id: 1,
                generation: 99,
                result: Err("stale".into()),
            },
            Msg::Preopened {
                photo_id: 1,
                result: Ok(false),
            },
            Msg::SidecarWritten(Err("disk full".into())),
            Msg::PresetsSynced(
                generation,
                Err(crate::presets_sync::SyncError::Catalog("no".into())),
            ),
            Msg::BatchProgress(BatchProgress {
                done: 1,
                total: 2,
                failed: Vec::new(),
                finished: true,
            }),
            Msg::Match(MatchStep::Progress {
                run: 99,
                text: "stale".into(),
            }),
            Msg::ExportProgress { done: 1, total: 2 },
            Msg::ExportDone(Err("no".into())),
            Msg::Galleries {
                ticket: 99,
                result: Err("no".into()),
            },
            Msg::GallerySections {
                gallery: 1,
                result: Err("no".into()),
            },
            Msg::GalleryProgress { done: 1, total: 2 },
            Msg::GalleryDone(Err("no".into())),
            Msg::IngestPlanned(Err("no".into())),
            Msg::IngestProgress { done: 1, total: 2 },
            Msg::IngestDone(Err("no".into())),
            Msg::LutImported(Err("no".into())),
            Msg::DcpImported(Err("no".into())),
            Msg::LrPicked {
                dialog: 0,
                paths: Vec::new(),
            },
            Msg::LrImported {
                root: dir.join("elsewhere"),
                report: Default::default(),
            },
            Msg::LrExamplePicked {
                dialog: 0,
                pick: crate::dialogs::lr_example::Pick::Export,
                path: None,
            },
            Msg::LrExampleFitted {
                dialog: 0,
                result: Err("no".into()),
            },
            Msg::Synced {
                root: dir.to_path_buf(),
                ids: Vec::new(),
                failed: Vec::new(),
            },
            Msg::Turned {
                root: dir.to_path_buf(),
                ids: Vec::new(),
                failed: Vec::new(),
            },
            Msg::Renamed {
                root: dir.to_path_buf(),
                result: Err("no".into()),
            },
            Msg::PeopleSelected {
                id: 1,
                result: Err("no".into()),
            },
            Msg::WiresSelected {
                id: 1,
                result: Err("no".into()),
            },
            Msg::ObjectSelected {
                id: 1,
                erase: false,
                result: Err("no".into()),
            },
            Msg::SlideRendered {
                generation: 1,
                id: 1,
                result: Err("no".into()),
            },
            Msg::ReferenceRendered {
                generation: 1,
                id: 1,
                result: Err("no".into()),
            },
            Msg::SecondWindowRendered {
                generation: 1,
                id: 1,
                result: Err("no".into()),
            },
            Msg::EditInDone(Err("no".into())),
            Msg::PrintProgress { done: 1, total: 2 },
            Msg::PrintDone(Err("no".into())),
            Msg::MergeProgress { done: 1, total: 2 },
            Msg::MergeDone(Err("no".into())),
            Msg::AiProgress(crate::ai_job::Step::Download { done: 1, total: 2 }),
            Msg::AiDone(Err("no".into())),
            Msg::CloudTools {
                dialog: 0,
                result: Err("no".into()),
            },
            Msg::CloudQuoted {
                dialog: 0,
                result: Err(lf_account::AccountError::AiDailyCap("no".into())),
            },
            Msg::CloudProgress(crate::cloud_job::Progress::default()),
            Msg::CloudDone(Err("no".into())),
            Msg::CloudUnfinished {
                root: dir.join("elsewhere"),
                result: Ok(Vec::new()),
            },
            Msg::Stacked {
                root: dir.join("elsewhere"),
                auto: true,
                result: Err("no".into()),
            },
            Msg::AutoImported {
                root: dir.join("elsewhere"),
                folder: dir.join("f"),
                result: Ok(0),
            },
            Msg::Geotagged {
                root: dir.join("elsewhere"),
                result: Ok((0, 0)),
            },
            Msg::WebGalleryDone(Err("no".into())),
            Msg::SmartPreviews(Ok((0, 0))),
            Msg::Similar {
                root: dir.join("elsewhere"),
                of: 1,
                result: Ok(Vec::new()),
            },
            Msg::StackProgress { done: 1, total: 2 },
            Msg::LensProfile {
                photo_id: 1,
                result: Err("no".into()),
            },
            Msg::Tile {
                key: (3, 1, 2),
                result: Err("no".into()),
            },
            Msg::PlacesRead {
                root: dir.to_path_buf(),
                result: Ok(0),
            },
            Msg::RemoveRendered {
                id: 1,
                result: Err("no".into()),
            },
            Msg::CompareRendered {
                generation: 1,
                id: 1,
                result: Err("no".into()),
            },
            Msg::Albums {
                root: dir.to_path_buf(),
                result: Ok(Vec::new()),
            },
            Msg::AlbumPhotos {
                root: dir.to_path_buf(),
                album_id: 1,
                result: Ok(Vec::new()),
            },
            Msg::AlbumChanged {
                root: dir.to_path_buf(),
                result: Err("no".into()),
            },
            Msg::People {
                root: dir.to_path_buf(),
                result: Ok(Vec::new()),
            },
            Msg::PersonPhotos {
                root: dir.to_path_buf(),
                group: lf_catalog::people::Group::Person(1),
                result: Ok(Vec::new()),
            },
            Msg::PeopleChanged {
                root: dir.to_path_buf(),
                result: Err("no".into()),
            },
            Msg::DeviceReset(device_reset::Choice::Quit),
            Msg::Probe("probe"),
        ]
    }

    /// `every_message` filtered to `owners`.
    pub fn messages_owned_by(owners: &[Owner], generation: Generation, dir: &Path) -> Vec<Msg> {
        every_message(generation, dir)
            .into_iter()
            .filter(|m| owners.contains(&owner(m)))
            .collect()
    }

    #[test]
    fn every_message_holds_each_variant_once() {
        use strum::IntoEnumIterator as _;
        let all = every_message(0, Path::new("."));
        let listed: HashSet<MsgDiscriminants> = all.iter().map(MsgDiscriminants::from).collect();
        assert_eq!(listed.len(), all.len(), "a variant is listed twice");
        let every: HashSet<MsgDiscriminants> = MsgDiscriminants::iter().collect();
        assert_eq!(
            listed, every,
            "every_message must hold one of each Msg variant (Probe included)"
        );
    }
}
