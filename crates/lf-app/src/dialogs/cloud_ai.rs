//! Cloud AI's dialog: the tool (from the server's list; one it does not offer yet shows
//! greyed, "Not available yet"), its prompt, the area it may change (painted, or found by the
//! local subject, sky or people models), its own choices (upscale factor, the new canvas's
//! shape, a clip's length, a video file, the reel's music), then **the price before anything
//! runs** (the server's quote, with the balance after), a confirmation above 100 credits, and
//! the progress: photos done, credits spent and held, Pause and Stop, and "Retry failed".
//!
//! The first cloud use shows a one-time notice: only the rendered part being changed (never
//! the RAW file) leaves the computer. The work is [`crate::cloud_job::run`] on the `Long`
//! lane; prices and the tool list come on the `Account` lane.

use crate::catalog_ext::count;
use crate::cloud_job::{MaskSource, Progress, Report, Request};
use crate::theme;
use eframe::egui::{self, Key, RichText};
use lf_account::ai_cloud::{self, Kind, PromptNeed, Quote, QuoteRequest, ToolInfo, Tools};
use lf_catalog::cloud_jobs::BatchTotals;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

pub const TITLE: &str = "Cloud AI";
pub const TOOL: &str = "Tool";
pub const PROMPT: &str = "Describe the change";
pub const PROMPT_OPTIONAL: &str = "Describe the change (optional)";
pub const PROMPT_HINT: &str = "e.g. make the sky golden hour";
pub const MODEL: &str = "Model";
pub const AREA: &str = "Area to change";
pub const AREA_WHOLE: &str = "Whole photo";
pub const AREA_PAINTED: &str = "Painted";
pub const AREA_SUBJECT: &str = "Subject";
pub const AREA_SKY: &str = "Sky";
pub const AREA_PEOPLE: &str = "People";
pub const AREA_BACKGROUND: &str = "Background";
pub const PAINT: &str = "Paint or select…";
pub const PAINTED_ONE: &str = "Painting works on one photo at a time.";
pub const SCALE: &str = "Enlarge";
pub const SHAPE: &str = "New shape";
pub const FROM_CROP: &str = "As drawn in Crop";
pub const SIZE: &str = "Picture size";
pub const SECONDS: &str = "Clip length";
pub const FILE: &str = "Video or audio file";
pub const CHOOSE_FILE: &str = "Choose file…";
pub const NO_FILE: &str = "No file chosen yet.";
pub const MUSIC: &str = "Music";
pub const CHOOSE_MUSIC: &str = "Choose music…";
pub const NO_MUSIC: &str = "No music chosen yet.";
pub const SUBTITLES: &str = "Burn in subtitles of the lyrics";
pub const NOT_YET: &str = "Not available yet";
pub const LOADING: &str = "Asking LensFlow for the cloud tools…";
pub const PRICING: &str = "Asking for the price…";
pub const START: &str = "Run";
pub const CANCEL: &str = "Cancel";
pub const CLOSE: &str = "Close";
pub const PAUSE: &str = "Pause";
pub const CONTINUE: &str = "Continue";
pub const STOP: &str = "Stop";
pub const RETRY_FAILED: &str = "Retry failed";
pub const BUY: &str = "Buy credits";
pub const RESUME: &str = "Resume";
pub const LATER: &str = "Later";
pub const FORGET: &str = "Forget it";
pub const PRIVACY_TITLE: &str = "Before you use cloud AI";
pub const PRIVACY: &str = "Cloud AI runs on LensFlow's servers, not on this computer. Only the rendered part of the photo being changed (a JPEG or PNG, never the RAW file) is sent to LensFlow and processed by Cloudflare and the model's maker. It is not kept after the result is delivered: inputs are deleted within 24 hours. Each run uses your studio's AI credits and shows its price first. Cloud AI can be turned off in Preferences.";
pub const AGREE: &str = "I understand, continue";
pub const CONFIRM_TITLE: &str = "Confirm the price";
pub const STOP_NOTE: &str = "Stop sends nothing more. Jobs the server has already started are not cancelled and are charged; their results are collected the next time this batch resumes.";
pub const OFF: &str = "Cloud AI needs your studio in good standing and a recent check with LensFlow. Local AI keeps working.";
pub const SENT_NOTE: &str = "Only the rendered part being changed is sent, never the RAW file.";
pub const INTERRUPTED: &str = "A cloud AI batch did not finish";

/// The highlight reel (photos to AI clips, cut on the music's beats): not a server tool, but
/// offered beside them.
pub const REEL: &str = "highlight_reel";
pub const REEL_LABEL: &str = "Highlight reel";

/// Shapes offered for a generative expand: name and width over height.
pub const ASPECTS: &[(&str, f64)] = &[
    ("16:9", 16.0 / 9.0),
    ("3:2", 1.5),
    ("2:1 album spread", 2.0),
    ("4:5", 0.8),
    ("1:1", 1.0),
    ("9:16", 9.0 / 16.0),
];

/// Sizes offered for a creative picture.
pub const SIZES: &[(&str, u32, u32)] = &[
    ("Square 2048", 2048, 2048),
    ("Landscape 2048 x 1365", 2048, 1365),
    ("Portrait 1365 x 2048", 1365, 2048),
];

/// The tools' names when the server sends none.
pub fn tool_name(tool: &str) -> &str {
    match tool {
        "image_edit" => "Prompt edit",
        "image_erase" => "Generative fill",
        "image_background" => "Replace background",
        "image_cutout" => "Cut out (cloud quality)",
        "image_expand" => "Generative expand",
        "image_upscale" => "Cloud upscale",
        "image_retouch" => "Retouch (cloud quality)",
        "image_creative" => "Creative from references",
        "video_motion" => "Photo to clip",
        "video_save_the_date" => "Save-the-date clip",
        "video_upscale" => "Upscale a video",
        "video_edit" => "Edit a video",
        "video_subtitles" => "Subtitles",
        REEL => REEL_LABEL,
        other => other,
    }
}

/// What the tool does, in a sentence.
pub fn about(tool: &str) -> &'static str {
    match tool {
        "image_edit" => {
            "Changes the photo as you describe it. With an area chosen, only that area changes; the rest keeps the photo's own pixels."
        }
        "image_erase" => {
            "Fills the painted area with new content (removing what was there, or what you describe)."
        }
        "image_background" => {
            "Replaces everything but the subject with a new background from your description. The subject keeps the photo's own pixels."
        }
        "image_cutout" => "Cuts the subject out on a transparent background, saved as a PNG.",
        "image_expand" => {
            "Grows the canvas to a new shape and fills the new edges. The photo itself is kept exactly."
        }
        "image_upscale" => {
            "Enlarges each photo for big prints, in overlapping tiles blended without seams."
        }
        "image_retouch" => {
            "Retouches skin and faces with a cloud model, for when the local retouch is not enough."
        }
        "image_creative" => {
            "Makes a new picture (an album cover, a save-the-date, a poster) from up to 10 selected photos and your description."
        }
        "video_motion" => "Turns each photo into a short moving clip, saved beside it as an MP4.",
        "video_save_the_date" => {
            "Turns each photo into a short save-the-date clip, saved beside it as an MP4."
        }
        "video_upscale" => "Enlarges a video file, saved beside it.",
        "video_edit" => "Changes a video file as you describe it, saved beside it.",
        "video_subtitles" => {
            "Writes subtitles for a video or audio file (its sound is taken out on this computer), saved beside it."
        }
        REEL => {
            "Makes a clip from each selected photo, cuts them on the beats of your music, burns in the lyrics if you like, and saves an MP4 beside the first photo."
        }
        _ => "",
    }
}

/// "Prompt edit: 3 photos".
pub fn title(tool: &str, label: &str, n: usize) -> String {
    let name = if label.is_empty() {
        tool_name(tool)
    } else {
        label
    };
    match n {
        0 => name.to_owned(),
        1 => format!("{name}: 1 photo"),
        n => format!("{name}: {} photos", count(n)),
    }
}

/// The price line: "Price: 12 credits (3 photos at 4 credits). Balance after: 238 credits."
pub fn price_text(q: &Quote) -> String {
    let each = if q.count > 1 {
        format!(
            " ({} at {})",
            count(q.count as usize),
            ai_cloud::credits(q.each_paise)
        )
    } else {
        String::new()
    };
    format!(
        "Price: {}{each}. Balance after: {}.",
        ai_cloud::credits(q.total_paise),
        ai_cloud::credits(q.balance_after())
    )
}

/// The confirmation's question.
pub fn confirm_text(q: &Quote) -> String {
    format!(
        "This run uses {} of your {}. Run it?",
        ai_cloud::credits(q.total_paise),
        ai_cloud::credits(q.balance_paise)
    )
}

/// The balance line: "AI credits: 250".
pub fn balance_text(paise: i64) -> String {
    format!("AI credits: {}", ai_cloud::credits_number(paise))
}

/// What a running batch says.
pub fn progress_text(p: &Progress) -> String {
    let mut s = format!("{} of {} done", count(p.finished()), count(p.total));
    if p.failed > 0 {
        s.push_str(&format!(" ({} failed)", count(p.failed)));
    }
    s.push_str(&format!(
        ". Spent {}, held {}.",
        ai_cloud::credits(p.charged_paise),
        ai_cloud::credits(p.held_paise)
    ));
    s
}

/// What a finished batch says.
pub fn done_text(r: &Report) -> String {
    let made = match r.written.len() {
        0 => "Nothing new was made.".to_owned(),
        1 => format!(
            "Made {}.",
            r.written[0]
                .file_name()
                .map(|f| f.to_string_lossy().into_owned())
                .unwrap_or_default()
        ),
        n => format!("Made {} new files beside the originals.", count(n)),
    };
    format!("{made} Spent {}.", ai_cloud::credits(r.charged_paise))
}

/// An interrupted batch, in a sentence.
pub fn interrupted_text(t: &BatchTotals) -> String {
    format!(
        "{} of {} photos are still to finish ({} done). Resuming collects what the server already made without paying again.",
        count(t.unfinished()),
        count(t.total),
        count(t.written)
    )
}

/// Where the price stands.
#[derive(Debug, Clone, PartialEq)]
pub enum Quoting {
    None,
    Asking,
    Ready(Quote),
    Failed { message: String, credits: bool },
}

#[derive(Debug, Clone, PartialEq)]
pub enum Stage {
    Choose,
    /// The one-time privacy notice, before the first run.
    Privacy,
    Confirm(Quote),
    /// The batch is being recorded and started (its id comes next).
    Starting,
    Running(Progress),
    Done(Result<Report, String>),
    /// Batches left unfinished by a quit or a crash.
    Interrupted(Vec<(String, BatchTotals)>),
}

#[derive(Debug, Clone, PartialEq)]
pub enum CloudAction {
    None,
    Close,
    /// Ask for these prices (summed: a reel's clips and its subtitles).
    Quote(Vec<QuoteRequest>),
    Start,
    PaintMask,
    ChooseFile,
    ChooseMusic,
    BuyCredits,
    AcceptPrivacy,
    RetryFailed(String),
    Resume(String),
    Forget(String),
}

pub struct CloudDialog {
    /// Answers for an earlier dialog are dropped.
    pub id: u64,
    pub ids: Vec<i64>,
    /// Each photo's size, for the price.
    pub sizes: Vec<(u32, u32)>,
    pub tools: Option<Result<Tools, String>>,
    pub tool: String,
    pub prompt: String,
    pub model: Option<String>,
    pub mask: MaskSource,
    pub painted: Option<Arc<lf_ai::Gray>>,
    pub scale: u32,
    pub aspect: usize,
    /// Expand: the canvas drawn in the crop tool (margins: left, top, right, bottom, shares of
    /// the photo's width or height), used while `from_crop` is chosen over the shapes.
    pub canvas: Option<[f64; 4]>,
    pub from_crop: bool,
    pub size: usize,
    pub seconds: u32,
    pub file: Option<PathBuf>,
    pub music: Option<PathBuf>,
    pub subtitles: bool,
    pub clip_tool: String,
    pub quote: Quoting,
    /// The prices last asked for (asked again when they change).
    pub asked: Option<Vec<QuoteRequest>>,
    pub stage: Stage,
    pub batch: Option<String>,
    pub stop: Arc<AtomicBool>,
    pub pause: Arc<AtomicBool>,
    pub privacy_seen: bool,
    /// What the run still has to download first (FFmpeg for reels), bytes.
    pub download: u64,
}

impl CloudDialog {
    pub fn new(
        id: u64,
        ids: Vec<i64>,
        sizes: Vec<(u32, u32)>,
        tool: &str,
        privacy_seen: bool,
    ) -> CloudDialog {
        CloudDialog {
            id,
            ids,
            sizes,
            tools: None,
            tool: tool.to_owned(),
            prompt: String::new(),
            model: None,
            mask: if tool == "image_background" {
                MaskSource::Background
            } else {
                MaskSource::None
            },
            painted: None,
            scale: 2,
            aspect: 0,
            canvas: None,
            from_crop: false,
            size: 0,
            seconds: 5,
            file: None,
            music: None,
            subtitles: false,
            clip_tool: "video_motion".to_owned(),
            quote: Quoting::None,
            asked: None,
            stage: Stage::Choose,
            batch: None,
            stop: Arc::new(AtomicBool::new(false)),
            pause: Arc::new(AtomicBool::new(false)),
            privacy_seen,
            download: 0,
        }
    }

    /// A dialog for batches a quit or crash left unfinished.
    pub fn interrupted(
        id: u64,
        batches: Vec<(String, BatchTotals)>,
        privacy_seen: bool,
    ) -> CloudDialog {
        let mut d = CloudDialog::new(id, Vec::new(), Vec::new(), "", privacy_seen);
        d.stage = Stage::Interrupted(batches);
        d
    }

    pub fn running(&self) -> bool {
        matches!(self.stage, Stage::Running(_) | Stage::Starting)
    }

    /// The server's description of the chosen tool (for a reel: its clip tool).
    pub fn info(&self) -> Option<&ToolInfo> {
        let tools = self.tools.as_ref()?.as_ref().ok()?;
        let key = if self.tool == REEL {
            &self.clip_tool
        } else {
            &self.tool
        };
        tools.get(key)
    }

    fn is_reel(&self) -> bool {
        self.tool == REEL
    }

    fn takes_file(&self) -> bool {
        matches!(
            self.tool.as_str(),
            "video_upscale" | "video_edit" | "video_subtitles"
        )
    }

    /// The tools' list arrived: a model is chosen, and a tool the server marks unavailable
    /// stays chosen (greyed) so the dialog says so.
    pub fn tools_arrived(&mut self, result: Result<Tools, String>) {
        self.tools = Some(result);
        if let Some(info) = self.info()
            && self.model.is_none()
        {
            self.model = info.models.first().map(|m| m.model.clone());
        }
    }

    /// A price arrived (or could not be had).
    pub fn quoted(&mut self, result: Result<Quote, lf_account::AccountError>) {
        self.quote = match result {
            Ok(q) => Quoting::Ready(q),
            Err(e) => Quoting::Failed {
                credits: matches!(e, lf_account::AccountError::AiCredits { .. }),
                message: crate::cloud_job::error_text(&e),
            },
        };
    }

    pub fn progress(&mut self, p: Progress) {
        if self.running() {
            self.batch = Some(p.batch.clone());
            self.stage = Stage::Running(p);
        }
    }

    pub fn started(&mut self) {
        self.stop.store(false, Ordering::SeqCst);
        self.pause.store(false, Ordering::SeqCst);
        self.stage = Stage::Starting;
    }

    /// The photo whose size prices the run (the first).
    fn first_size(&self) -> (u32, u32) {
        self.sizes.first().copied().unwrap_or((2048, 1365))
    }

    /// The prices to ask for the run as chosen now (`None` while something it needs is
    /// missing).
    pub fn quote_requests(&self) -> Option<Vec<QuoteRequest>> {
        let n = self.ids.len().max(1) as u32;
        let (w, h) = self.first_size();
        let (sw, sh) =
            lf_ai::composite::send_size(w as usize, h as usize, lf_ai::composite::SEND_EDGE);
        let mut q = QuoteRequest {
            tool: self.tool.clone(),
            model: self.model.clone(),
            count: Some(n),
            width: Some(sw as u32),
            height: Some(sh as u32),
            ..QuoteRequest::default()
        };
        match self.tool.as_str() {
            "" => return None,
            REEL => {
                self.music.as_ref()?;
                let clips = QuoteRequest {
                    tool: self.clip_tool.clone(),
                    seconds: Some(self.seconds),
                    ..q
                };
                let mut all = vec![clips];
                if self.subtitles {
                    all.push(QuoteRequest {
                        tool: "video_subtitles".into(),
                        minutes: Some((n * self.seconds) as f32 / 60.0),
                        count: Some(1),
                        ..QuoteRequest::default()
                    });
                }
                return Some(all);
            }
            "image_upscale" => {
                // Each tile is a job: the price is per tile.
                let tiles = lf_ai::composite::tile_count(
                    w as usize,
                    h as usize,
                    crate::cloud_job::UPSCALE_TILE,
                );
                let edge = crate::cloud_job::UPSCALE_TILE.min(w.max(h) as usize) as u32;
                q.scale = Some(self.scale);
                q.width = Some(edge.min(w));
                q.height = Some(edge.min(h));
                q.count = Some(n * tiles as u32);
            }
            "image_expand" => {
                let (cw, ch, _, _) = self.expanded(w as usize, h as usize);
                let (sw, sh) = lf_ai::composite::send_size(cw, ch, lf_ai::composite::SEND_EDGE);
                q.width = Some(sw as u32);
                q.height = Some(sh as u32);
            }
            "image_creative" => {
                let (_, sw, sh) = SIZES[self.size];
                q.width = Some(sw);
                q.height = Some(sh);
                q.count = Some(1);
            }
            "video_motion" | "video_save_the_date" => q.seconds = Some(self.seconds),
            "video_upscale" | "video_edit" | "video_subtitles" => {
                self.file.as_ref()?;
                q.count = Some(1);
                q.width = None;
                q.height = None;
                if self.tool == "video_upscale" {
                    q.scale = Some(self.scale.min(4));
                }
            }
            _ => {}
        }
        Some(vec![q])
    }

    /// Opens on Generative expand with the canvas drawn in the crop tool chosen.
    pub fn drawn_canvas(&mut self, margins: [f64; 4]) {
        self.canvas = Some(margins);
        self.from_crop = true;
    }

    /// The crop tool's canvas, when it is the one chosen.
    fn drawn(&self) -> Option<[f64; 4]> {
        self.canvas.filter(|_| self.from_crop)
    }

    /// The expanded canvas for a `w × h` photo: the drawn one or the chosen shape.
    pub fn expanded(&self, w: usize, h: usize) -> (usize, usize, usize, usize) {
        match self.drawn() {
            Some(m) => lf_ai::composite::expand_canvas_by(w, h, m),
            None => lf_ai::composite::expand_canvas(w, h, ASPECTS[self.aspect].1),
        }
    }

    /// Why Run cannot be pressed yet, if it cannot.
    pub fn missing(&self) -> Option<&'static str> {
        let info = self.info()?;
        if !info.available {
            return Some(NOT_YET);
        }
        if info.prompt == PromptNeed::Required && self.prompt.trim().is_empty() && !self.is_reel() {
            return Some(crate::cloud_job::NO_PROMPT);
        }
        if info.input("mask") == Some(true) && self.mask == MaskSource::None {
            return Some(crate::cloud_job::NO_MASK);
        }
        if self.mask == MaskSource::Painted && self.painted.is_none() {
            return Some(crate::cloud_job::NO_MASK);
        }
        if self.takes_file() && self.file.is_none() {
            return Some(crate::cloud_job::NO_FILE);
        }
        if self.is_reel() && self.music.is_none() {
            return Some(NO_MUSIC);
        }
        if self.tool == "image_creative" && self.ids.is_empty() {
            return Some("Select the photos to work from first.");
        }
        None
    }

    /// The run as chosen, for [`crate::cloud_job`].
    pub fn request(&self) -> Request {
        let info = self.info();
        let tool = if self.is_reel() {
            self.clip_tool.clone()
        } else {
            self.tool.clone()
        };
        Request {
            tool: tool.clone(),
            kind: info.map(|i| i.kind),
            composite: info.is_some_and(|i| i.composite),
            mask_required: info.is_some_and(|i| i.input("mask") == Some(true)),
            prompt: Some(self.prompt.trim().to_owned()).filter(|p| !p.is_empty()),
            model: self.model.clone(),
            mask: self.mask,
            scale: matches!(tool.as_str(), "image_upscale" | "video_upscale").then_some(self.scale),
            aspect: (tool == "image_expand" && self.drawn().is_none())
                .then(|| ASPECTS[self.aspect].1),
            canvas: (tool == "image_expand").then(|| self.drawn()).flatten(),
            width: (tool == "image_creative").then(|| SIZES[self.size].1),
            height: (tool == "image_creative").then(|| SIZES[self.size].2),
            seconds: (info.is_some_and(|i| i.kind == Kind::Video) && self.file.is_none())
                .then_some(self.seconds),
            minutes: None,
            refs: if tool == "image_creative" {
                self.ids.iter().take(10).copied().collect()
            } else {
                Vec::new()
            },
            file: if self.takes_file() {
                self.file.clone()
            } else {
                None
            },
        }
    }

    pub fn show(&mut self, ctx: &egui::Context, balance: Option<i64>) -> CloudAction {
        let mut action = CloudAction::None;
        let _ = egui::Modal::new(egui::Id::unique(("cloud-ai", self.id))).show(ctx, |ui| {
            ui.set_width(520.0);
            match self.stage.clone() {
                Stage::Choose => action = self.choose_ui(ui, balance),
                Stage::Privacy => {
                    ui.heading(PRIVACY_TITLE);
                    ui.add_space(8.0);
                    ui.label(PRIVACY);
                    ui.add_space(12.0);
                    ui.horizontal(|ui| {
                        if ui.button(AGREE).clicked() {
                            action = CloudAction::AcceptPrivacy;
                        }
                        if ui.button(CANCEL).clicked() || ui.input(|i| i.key_pressed(Key::Escape)) {
                            self.stage = Stage::Choose;
                        }
                    });
                }
                Stage::Confirm(q) => {
                    ui.heading(CONFIRM_TITLE);
                    ui.add_space(8.0);
                    ui.label(RichText::new(confirm_text(&q)).strong());
                    ui.label(RichText::new(price_text(&q)).color(theme::MUTED));
                    ui.add_space(12.0);
                    ui.horizontal(|ui| {
                        if ui.button(START).clicked() {
                            action = CloudAction::Start;
                        }
                        if ui.button(CANCEL).clicked() || ui.input(|i| i.key_pressed(Key::Escape)) {
                            self.stage = Stage::Choose;
                        }
                    });
                }
                Stage::Starting => {
                    ui.heading(self.heading());
                    ui.horizontal(|ui| {
                        ui.spinner();
                        ui.label(PRICING.replace("price", "run").as_str());
                    });
                }
                Stage::Running(p) => {
                    ui.heading(self.heading());
                    ui.add_space(8.0);
                    let fraction = p.finished() as f32 / p.total.max(1) as f32;
                    ui.add(egui::ProgressBar::new(fraction).text(progress_text(&p)));
                    ui.add_space(6.0);
                    ui.label(RichText::new(STOP_NOTE).small().color(theme::MUTED));
                    ui.add_space(8.0);
                    ui.horizontal(|ui| {
                        let paused = self.pause.load(Ordering::SeqCst);
                        if ui.button(if paused { CONTINUE } else { PAUSE }).clicked() {
                            self.pause.store(!paused, Ordering::SeqCst);
                        }
                        let stopping = self.stop.load(Ordering::SeqCst);
                        if ui.add_enabled(!stopping, egui::Button::new(STOP)).clicked() {
                            self.stop.store(true, Ordering::SeqCst);
                        }
                    });
                }
                Stage::Done(result) => {
                    ui.heading(self.heading());
                    ui.add_space(8.0);
                    action = self.done_ui(ui, &result);
                }
                Stage::Interrupted(batches) => {
                    ui.heading(INTERRUPTED);
                    ui.add_space(8.0);
                    for (batch, totals) in &batches {
                        ui.label(interrupted_text(totals));
                        ui.horizontal(|ui| {
                            if ui.button(RESUME).clicked() {
                                action = CloudAction::Resume(batch.clone());
                            }
                            if ui.button(FORGET).clicked() {
                                action = CloudAction::Forget(batch.clone());
                            }
                        });
                        ui.add_space(6.0);
                    }
                    if ui.button(LATER).clicked() || ui.input(|i| i.key_pressed(Key::Escape)) {
                        action = CloudAction::Close;
                    }
                }
            }
        });
        action
    }

    fn heading(&self) -> String {
        let label = self.info().map(|i| i.label.clone()).unwrap_or_default();
        let label = if self.is_reel() { String::new() } else { label };
        title(&self.tool, &label, self.ids.len())
    }

    fn done_ui(&mut self, ui: &mut egui::Ui, result: &Result<Report, String>) -> CloudAction {
        let mut action = CloudAction::None;
        match result {
            Ok(r) => {
                ui.label(done_text(r));
                if r.stopped {
                    ui.label(RichText::new(crate::cloud_job::STOPPED).color(theme::MUTED));
                }
                if let Some(why) = &r.fatal {
                    ui.label(RichText::new(why).color(theme::WARNING));
                }
                for (name, why) in &r.failed {
                    ui.label(RichText::new(format!("{name}: {why}")).color(theme::WARNING));
                }
            }
            Err(e) => {
                ui.label(RichText::new(e).color(theme::WARNING));
            }
        }
        ui.add_space(12.0);
        ui.horizontal(|ui| {
            if let Ok(r) = result {
                if !r.failed.is_empty() && ui.button(RETRY_FAILED).clicked() {
                    action = CloudAction::RetryFailed(r.batch.clone());
                }
                if r.fatal.is_some() && !r.signed_out && ui.button(RESUME).clicked() {
                    action = CloudAction::Resume(r.batch.clone());
                }
                if r.needs_credits && ui.button(BUY).clicked() {
                    action = CloudAction::BuyCredits;
                }
            }
            if ui.button(CLOSE).clicked() || ui.input(|i| i.key_pressed(Key::Escape)) {
                action = CloudAction::Close;
            }
        });
        action
    }

    fn choose_ui(&mut self, ui: &mut egui::Ui, balance: Option<i64>) -> CloudAction {
        let mut action = CloudAction::None;
        ui.heading(self.heading());
        ui.add_space(6.0);
        let tools = match &self.tools {
            None => {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label(LOADING);
                });
                if ui.button(CANCEL).clicked() || ui.input(|i| i.key_pressed(Key::Escape)) {
                    action = CloudAction::Close;
                }
                return action;
            }
            Some(Err(e)) => {
                ui.label(RichText::new(e).color(theme::WARNING));
                if ui.button(CLOSE).clicked() || ui.input(|i| i.key_pressed(Key::Escape)) {
                    action = CloudAction::Close;
                }
                return action;
            }
            Some(Ok(t)) => t.clone(),
        };
        // The tool: the server's (unavailable ones greyed), and the reel.
        let before = self.tool.clone();
        ui.horizontal(|ui| {
            let label = ui.label(TOOL);
            let shown = match tools.get(&self.tool) {
                Some(t) if !t.label.is_empty() => t.label.clone(),
                _ => tool_name(&self.tool).to_owned(),
            };
            egui::ComboBox::from_id_salt(("cloud-tool", self.id))
                .selected_text(shown)
                .width(260.0)
                .show_ui(ui, |ui| {
                    for t in &tools.tools {
                        let name = if t.label.is_empty() {
                            tool_name(&t.tool).to_owned()
                        } else {
                            t.label.clone()
                        };
                        if t.available {
                            ui.selectable_value(&mut self.tool, t.tool.clone(), name);
                        } else {
                            ui.add_enabled(
                                false,
                                egui::Button::selectable(false, format!("{name} ({NOT_YET})")),
                            );
                        }
                    }
                    let reel_ok = tools
                        .tools
                        .iter()
                        .any(|t| t.available && t.kind == Kind::Video && t.takes("image"));
                    if reel_ok {
                        ui.selectable_value(&mut self.tool, REEL.to_owned(), REEL_LABEL);
                    } else {
                        ui.add_enabled(
                            false,
                            egui::Button::selectable(false, format!("{REEL_LABEL} ({NOT_YET})")),
                        );
                    }
                })
                .response
                .labelled_by(label.id);
        });
        if self.tool != before {
            self.model = self
                .info()
                .and_then(|i| i.models.first())
                .map(|m| m.model.clone());
            if self.tool == "image_background" {
                self.mask = MaskSource::Background;
            }
        }
        ui.label(RichText::new(about(&self.tool)).color(theme::MUTED));
        let info = self.info().cloned();
        if let Some(info) = &info
            && !info.available
        {
            ui.label(RichText::new(NOT_YET).color(theme::WARNING));
        }
        ui.add_space(6.0);
        if let Some(info) = &info {
            action = self.options_ui(ui, info);
        }
        // The price, always before running.
        ui.add_space(8.0);
        let wanted = self.quote_requests();
        if wanted != self.asked {
            self.asked = wanted.clone();
            match wanted {
                Some(reqs) if info.as_ref().is_some_and(|i| i.available) => {
                    self.quote = Quoting::Asking;
                    action = CloudAction::Quote(reqs);
                }
                _ => self.quote = Quoting::None,
            }
        }
        let mut buy = false;
        match &self.quote {
            Quoting::None => {}
            Quoting::Asking => {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label(PRICING);
                });
            }
            Quoting::Ready(q) => {
                ui.label(RichText::new(price_text(q)).strong());
                if !q.affordable() {
                    ui.label(RichText::new(ai_cloud::NO_CREDITS).color(theme::WARNING));
                    buy = true;
                }
            }
            Quoting::Failed { message, credits } => {
                ui.label(RichText::new(message).color(theme::WARNING));
                buy |= *credits;
            }
        }
        ui.horizontal(|ui| {
            if let Some(b) = balance {
                ui.label(RichText::new(balance_text(b)).color(theme::MUTED));
            }
            if (buy || balance.is_some()) && ui.button(BUY).clicked() {
                action = CloudAction::BuyCredits;
            }
        });
        if self.download > 0 {
            ui.label(
                RichText::new(format!(
                    "The first reel downloads FFmpeg ({} MB) and keeps it.",
                    self.download.div_ceil(1_000_000)
                ))
                .color(theme::WARNING),
            );
        }
        ui.label(RichText::new(SENT_NOTE).small().color(theme::MUTED));
        ui.add_space(10.0);
        let missing = self.missing();
        let priced = matches!(&self.quote, Quoting::Ready(q) if q.affordable());
        ui.horizontal(|ui| {
            let run = ui.add_enabled(missing.is_none() && priced, egui::Button::new(START));
            let run = match missing {
                Some(why) => run.on_disabled_hover_text(why),
                None => run,
            };
            if run.clicked() {
                let Quoting::Ready(q) = &self.quote else {
                    return;
                };
                if !self.privacy_seen {
                    self.stage = Stage::Privacy;
                } else if q.needs_confirm() {
                    self.stage = Stage::Confirm(q.clone());
                } else {
                    action = CloudAction::Start;
                }
            }
            if ui.button(CANCEL).clicked() || ui.input(|i| i.key_pressed(Key::Escape)) {
                action = CloudAction::Close;
            }
        });
        if let Some(why) = missing {
            ui.label(RichText::new(why).small().color(theme::MUTED));
        }
        action
    }

    /// The privacy notice was accepted: go on as Run would have.
    pub fn privacy_accepted(&mut self) -> CloudAction {
        self.privacy_seen = true;
        match &self.quote {
            Quoting::Ready(q) if q.needs_confirm() => {
                self.stage = Stage::Confirm(q.clone());
                CloudAction::None
            }
            Quoting::Ready(_) => CloudAction::Start,
            _ => {
                self.stage = Stage::Choose;
                CloudAction::None
            }
        }
    }

    fn options_ui(&mut self, ui: &mut egui::Ui, info: &ToolInfo) -> CloudAction {
        let mut action = CloudAction::None;
        if info.prompt != PromptNeed::None || self.is_reel() {
            let label = if info.prompt == PromptNeed::Required && !self.is_reel() {
                PROMPT
            } else {
                PROMPT_OPTIONAL
            };
            let l = ui.label(label);
            ui.add(
                egui::TextEdit::multiline(&mut self.prompt)
                    .hint_text(PROMPT_HINT)
                    .desired_rows(2)
                    .desired_width(f32::INFINITY),
            )
            .labelled_by(l.id);
        }
        if info.models.len() > 1 {
            ui.horizontal(|ui| {
                let l = ui.label(MODEL);
                let shown = info
                    .models
                    .iter()
                    .find(|m| Some(&m.model) == self.model.as_ref())
                    .map_or_else(String::new, |m| m.label.clone());
                egui::ComboBox::from_id_salt(("cloud-model", self.id))
                    .selected_text(shown)
                    .show_ui(ui, |ui| {
                        for m in &info.models {
                            let text = format!(
                                "{} (about {})",
                                m.label,
                                ai_cloud::credits(m.typical_paise)
                            );
                            ui.selectable_value(&mut self.model, Some(m.model.clone()), text);
                        }
                    })
                    .response
                    .labelled_by(l.id);
            });
        }
        if info.takes("mask") && !self.is_reel() {
            ui.label(AREA);
            ui.horizontal_wrapped(|ui| {
                if info.input("mask") != Some(true) {
                    ui.radio_value(&mut self.mask, MaskSource::None, AREA_WHOLE);
                }
                ui.radio_value(&mut self.mask, MaskSource::Subject, AREA_SUBJECT);
                ui.radio_value(&mut self.mask, MaskSource::Background, AREA_BACKGROUND);
                ui.radio_value(&mut self.mask, MaskSource::Sky, AREA_SKY);
                ui.radio_value(&mut self.mask, MaskSource::People, AREA_PEOPLE);
                let one = self.ids.len() == 1;
                ui.add_enabled_ui(one, |ui| {
                    ui.radio_value(&mut self.mask, MaskSource::Painted, AREA_PAINTED)
                        .on_disabled_hover_text(PAINTED_ONE);
                });
            });
            if self.mask == MaskSource::Painted && ui.button(PAINT).clicked() {
                action = CloudAction::PaintMask;
            }
        }
        match self.tool.as_str() {
            "image_upscale" | "video_upscale" => {
                ui.horizontal(|ui| {
                    ui.label(SCALE);
                    let most = if self.tool == "video_upscale" { 4 } else { 6 };
                    for s in [2, 4, 6].into_iter().filter(|s| *s <= most) {
                        ui.radio_value(&mut self.scale, s, format!("{s}x"));
                    }
                });
            }
            "image_expand" => {
                ui.horizontal_wrapped(|ui| {
                    ui.label(SHAPE);
                    if self.canvas.is_some() {
                        ui.radio_value(&mut self.from_crop, true, FROM_CROP);
                    }
                    for (i, (name, _)) in ASPECTS.iter().enumerate() {
                        if ui
                            .radio(!self.from_crop && self.aspect == i, *name)
                            .clicked()
                        {
                            self.aspect = i;
                            self.from_crop = false;
                        }
                    }
                });
            }
            "image_creative" => {
                ui.label(format!(
                    "Works from {} selected photo{} (at most 10).",
                    self.ids.len().min(10),
                    if self.ids.len() == 1 { "" } else { "s" }
                ));
                ui.horizontal_wrapped(|ui| {
                    ui.label(SIZE);
                    for (i, (name, _, _)) in SIZES.iter().enumerate() {
                        ui.radio_value(&mut self.size, i, *name);
                    }
                });
            }
            _ => {}
        }
        let choices = info.seconds_choices();
        if (info.kind == Kind::Video && !self.takes_file()) || self.is_reel() {
            let choices = if choices.is_empty() {
                vec![5, 10]
            } else {
                choices
            };
            if !choices.contains(&self.seconds) {
                self.seconds = choices[0];
            }
            ui.horizontal(|ui| {
                ui.label(SECONDS);
                for s in choices {
                    ui.radio_value(&mut self.seconds, s, format!("{s} s"));
                }
            });
        }
        if self.takes_file() {
            ui.horizontal(|ui| {
                ui.label(FILE);
                let name = self.file.as_ref().map_or_else(
                    || NO_FILE.to_owned(),
                    |p| crate::develop::open::file_name(p),
                );
                ui.label(RichText::new(name).color(theme::MUTED));
                if ui.button(CHOOSE_FILE).clicked() {
                    action = CloudAction::ChooseFile;
                }
            });
        }
        if self.is_reel() {
            ui.horizontal(|ui| {
                ui.label(MUSIC);
                let name = self.music.as_ref().map_or_else(
                    || NO_MUSIC.to_owned(),
                    |p| crate::develop::open::file_name(p),
                );
                ui.label(RichText::new(name).color(theme::MUTED));
                if ui.button(CHOOSE_MUSIC).clicked() {
                    action = CloudAction::ChooseMusic;
                }
            });
            ui.horizontal(|ui| {
                ui.label(TOOL);
                for t in ["video_motion", "video_save_the_date"] {
                    ui.radio_value(&mut self.clip_tool, t.to_owned(), tool_name(t));
                }
            });
            ui.checkbox(&mut self.subtitles, SUBTITLES);
        }
        action
    }
}

/// Several prices as one (a reel's clips and its subtitles).
pub fn sum_quotes(quotes: Vec<Quote>) -> Option<Quote> {
    let mut it = quotes.into_iter();
    let mut total = it.next()?;
    for q in it {
        total.total_paise += q.total_paise;
        total.count += q.count;
        total.balance_paise = q.balance_paise;
        total.confirm |= q.confirm;
    }
    Some(total)
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui_kittest::Harness;
    use egui_kittest::kittest::Queryable as _;

    fn tools() -> Tools {
        serde_json::from_value(serde_json::json!({
            "configured": true,
            "tools": [
                {"tool": "image_edit", "label": "Prompt edit", "kind": "image",
                 "inputs": ["image", "mask?"], "prompt": "required", "composite": true,
                 "available": true,
                 "models": [{"model": "klein", "label": "FLUX.2 klein", "typical_paise": 400},
                            {"model": "kontext", "label": "Kontext Pro", "typical_paise": 900}]},
                {"tool": "image_erase", "label": "Generative fill", "kind": "image",
                 "inputs": ["image", "mask"], "prompt": "optional", "composite": true,
                 "available": true, "models": [{"model": "fill", "label": "Fill", "typical_paise": 500}]},
                {"tool": "image_upscale", "label": "Cloud upscale", "kind": "image",
                 "inputs": ["image"], "prompt": "none", "available": true,
                 "models": [{"model": "topaz", "label": "Topaz", "typical_paise": 800}]},
                {"tool": "video_motion", "label": "Photo to clip", "kind": "video",
                 "inputs": ["image"], "prompt": "optional", "seconds": [5, 10],
                 "available": false, "models": []}
            ]
        }))
        .unwrap()
    }

    fn quote(total: i64, balance: i64) -> Quote {
        Quote {
            tool: "image_edit".into(),
            model: None,
            each_paise: total / 2,
            total_paise: total,
            count: 2,
            balance_paise: balance,
            confirm: total > 10_000,
        }
    }

    #[test]
    fn texts_read_well() {
        assert_eq!(title("image_edit", "", 3), "Prompt edit: 3 photos");
        assert_eq!(title(REEL, "", 1), "Highlight reel: 1 photo");
        assert_eq!(
            price_text(&quote(800, 25_000)),
            "Price: 8 credits (2 at 4 credits). Balance after: 242 credits."
        );
        assert_eq!(
            confirm_text(&quote(12_000, 25_000)),
            "This run uses 120 credits of your 250 credits. Run it?"
        );
        assert_eq!(balance_text(12_550), "AI credits: 125.5");
        let p = Progress {
            batch: "b".into(),
            total: 10,
            written: 3,
            failed: 1,
            held_paise: 800,
            charged_paise: 1200,
            balance_paise: None,
            running: 2,
        };
        assert_eq!(
            progress_text(&p),
            "4 of 10 done (1 failed). Spent 12 credits, held 8 credits."
        );
        let sum = sum_quotes(vec![quote(800, 25_000), quote(200, 24_000)]).unwrap();
        assert_eq!(
            (sum.total_paise, sum.count, sum.balance_paise),
            (1000, 4, 24_000)
        );
    }

    #[test]
    fn an_expand_takes_the_canvas_drawn_in_crop_until_a_shape_is_chosen() {
        let mut d = CloudDialog::new(1, vec![1], vec![(3000, 2000)], "image_expand", true);
        let r = d.request();
        assert_eq!((r.aspect, r.canvas), (Some(ASPECTS[0].1), None));
        d.drawn_canvas([0.5, 0.0, 0.5, 0.25]);
        let r = d.request();
        assert_eq!((r.aspect, r.canvas), (None, Some([0.5, 0.0, 0.5, 0.25])));
        assert_eq!(d.expanded(3000, 2000), (6000, 2500, 1500, 0));
        let q = d.quote_requests().unwrap();
        let (sw, sh) = lf_ai::composite::send_size(6000, 2500, lf_ai::composite::SEND_EDGE);
        assert_eq!(
            (q[0].width, q[0].height),
            (Some(sw as u32), Some(sh as u32))
        );
        // A shape chosen instead.
        d.from_crop = false;
        d.aspect = 4;
        let r = d.request();
        assert_eq!((r.aspect, r.canvas), (Some(1.0), None));
        assert_eq!(d.expanded(3000, 2000), (3000, 3000, 0, 500));
    }

    #[test]
    fn an_upscale_is_priced_per_tile_and_a_reel_with_its_subtitles() {
        let mut d = CloudDialog::new(1, vec![1, 2], vec![(6000, 4000)], "image_upscale", true);
        d.scale = 4;
        let q = d.quote_requests().unwrap();
        assert_eq!(q.len(), 1);
        // 6000 x 4000 in 2048 tiles overlapping 64: 3 x 2 tiles, for each of 2 photos.
        assert_eq!(q[0].count, Some(12));
        assert_eq!(q[0].scale, Some(4));
        assert_eq!((q[0].width, q[0].height), (Some(2048), Some(2048)));
        let mut r = CloudDialog::new(1, vec![1, 2, 3], vec![(6000, 4000)], REEL, true);
        assert_eq!(r.quote_requests(), None, "no music yet");
        r.music = Some("song.mp3".into());
        r.subtitles = true;
        r.seconds = 10;
        let q = r.quote_requests().unwrap();
        assert_eq!(q[0].tool, "video_motion");
        assert_eq!((q[0].count, q[0].seconds), (Some(3), Some(10)));
        assert_eq!(q[1].tool, "video_subtitles");
        assert_eq!(q[1].minutes, Some(0.5));
    }

    #[test]
    fn run_needs_what_the_tool_needs() {
        let mut d = CloudDialog::new(1, vec![7], vec![(3000, 2000)], "image_erase", true);
        d.tools_arrived(Ok(tools()));
        assert_eq!(d.model.as_deref(), Some("fill"));
        assert_eq!(d.missing(), Some(crate::cloud_job::NO_MASK));
        d.mask = MaskSource::Painted;
        assert_eq!(d.missing(), Some(crate::cloud_job::NO_MASK));
        d.painted = Some(Arc::new(lf_ai::Gray {
            w: 1,
            h: 1,
            data: vec![1.0],
        }));
        assert_eq!(d.missing(), None);
        let req = d.request();
        assert!(req.mask_required && req.composite);
        assert_eq!(req.mask, MaskSource::Painted);
        d.tool = "image_edit".into();
        assert_eq!(d.missing(), Some(crate::cloud_job::NO_PROMPT));
        d.prompt = "golden hour".into();
        assert_eq!(d.missing(), None);
        d.tool = "video_motion".into();
        assert_eq!(d.missing(), Some(NOT_YET));
    }

    fn harness(d: CloudDialog) -> Harness<'static, (CloudDialog, Vec<CloudAction>)> {
        Harness::builder().with_size([800.0, 800.0]).build_ui_state(
            |ui, (d, actions): &mut (CloudDialog, Vec<CloudAction>)| {
                let ctx = ui.ctx().clone();
                let a = d.show(&ctx, Some(25_000));
                if a != CloudAction::None {
                    actions.push(a);
                }
            },
            (d, Vec::new()),
        )
    }

    #[test]
    fn the_price_comes_before_run_and_a_big_one_is_confirmed() {
        let mut d = CloudDialog::new(1, vec![7, 8], vec![(3000, 2000)], "image_edit", false);
        d.tools_arrived(Ok(tools()));
        d.prompt = "golden hour".into();
        let mut h = harness(d);
        h.run_steps(3);
        // The price was asked for; Run waits for it.
        assert!(matches!(h.state().1.first(), Some(CloudAction::Quote(_))));
        assert!(h.query_by_label(START).is_some());
        h.get_by_label(START).click();
        h.run_steps(3);
        assert!(
            matches!(h.state().0.stage, Stage::Choose),
            "no price, no run"
        );
        h.state_mut().0.quote = Quoting::Ready(quote(12_000, 25_000));
        h.run_steps(3);
        h.get_by_label(START).click();
        h.run_steps(3);
        // First use: the privacy notice, then the confirmation above 100 credits.
        assert_eq!(h.state().0.stage, Stage::Privacy);
        h.get_by_label(AGREE).click();
        h.run_steps(3);
        assert_eq!(h.state().1.last(), Some(&CloudAction::AcceptPrivacy));
        let next = h.state_mut().0.privacy_accepted();
        assert_eq!(next, CloudAction::None);
        h.run_steps(3);
        assert!(matches!(h.state().0.stage, Stage::Confirm(_)));
        h.get_by_label(START).click();
        h.run_steps(3);
        assert_eq!(h.state().1.last(), Some(&CloudAction::Start));
    }

    #[test]
    fn an_unavailable_tool_is_greyed_and_no_credits_offers_buying() {
        let mut d = CloudDialog::new(1, vec![7], vec![(3000, 2000)], "video_motion", true);
        d.tools_arrived(Ok(tools()));
        let mut h = harness(d);
        h.run_steps(3);
        assert!(h.query_all_by_label(NOT_YET).next().is_some());
        h.state_mut().0.tool = "image_upscale".into();
        h.state_mut().0.quote = Quoting::Failed {
            message: "You need 4 more credits.".into(),
            credits: true,
        };
        h.state_mut().0.asked = h.state().0.quote_requests();
        h.run_steps(3);
        h.get_by_label("You need 4 more credits.");
        h.get_by_label(BUY).click();
        h.run_steps(3);
        assert_eq!(h.state().1.last(), Some(&CloudAction::BuyCredits));
    }
}
