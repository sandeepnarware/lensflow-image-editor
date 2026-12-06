//! Cloud AI on the studio's AI credits: the tools the server offers (`GET ai/tools`), a
//! price before every run (`POST ai/quote`), jobs (`POST ai/jobs`, multipart), their status
//! (`GET ai/jobs/{id}`) and the result's download (a signed link, no sign-in header).
//!
//! Credits are counted in paise: 1 credit is ₹1, 100 paise. [`credits`] writes an amount the
//! way the app shows it ("12.5 credits"). The server holds credits when a job is accepted,
//! charges them when it is done and lets them go when it fails, so a failed job costs
//! nothing. An `idempotency_key` ([`idempotency_key`]) makes a retry after a lost answer
//! return the first job instead of charging twice.
//!
//! Errors are typed ([`AccountError::AiCredits`], `AiDailyCap`, `AiUnavailable`,
//! `AiDisabled`, `AiRejected`) with ready-to-show messages; [`buy_credits_url`] is where
//! "Buy credits" sends the browser (the app never takes payment itself).

use crate::{AccountError, Client};
use reqwest::blocking::multipart::{Form, Part};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::io::Read;
use url::Url;

/// The answers' own fallbacks, when the server sends no message.
pub const NO_CREDITS: &str =
    "Your studio does not have enough AI credits for this. Buy credits to continue.";
pub const DAILY_CAP: &str = "Your studio has reached today's cloud AI limit. Try again tomorrow.";
pub const TOOL_UNAVAILABLE: &str =
    "This cloud AI tool is not available right now. Try again later.";
pub const AI_UNAVAILABLE: &str = "Cloud AI is not available right now. Try again later.";
pub const AI_DISABLED: &str = "Cloud AI is switched off for your studio.";
pub const REJECTED: &str =
    "The AI service refused this request. Change the prompt or the picture and try again.";

/// The largest uploads the server takes.
pub const MAX_IMAGE_BYTES: usize = 30 * 1024 * 1024;
pub const MAX_VIDEO_BYTES: usize = 100 * 1024 * 1024;
pub const MAX_AUDIO_BYTES: usize = 25 * 1024 * 1024;
/// The longest idempotency key the server keeps.
pub const MAX_KEY_CHARS: usize = 80;
/// A quote above this many paise (100 credits) is confirmed before it runs.
pub const CONFIRM_ABOVE_PAISE: i64 = 100 * 100;

/// `paise` as credits with up to two decimals: 1250 → "12.5", 100 → "1", 1 → "0.01".
pub fn credits_number(paise: i64) -> String {
    let sign = if paise < 0 { "-" } else { "" };
    let p = paise.unsigned_abs();
    let (whole, cents) = (p / 100, p % 100);
    let whole = group_thousands(whole);
    if cents == 0 {
        format!("{sign}{whole}")
    } else if cents % 10 == 0 {
        format!("{sign}{whole}.{}", cents / 10)
    } else {
        format!("{sign}{whole}.{cents:02}")
    }
}

/// "12.5 credits", "1 credit".
pub fn credits(paise: i64) -> String {
    let n = credits_number(paise);
    if paise == 100 {
        format!("{n} credit")
    } else {
        format!("{n} credits")
    }
}

/// 1234567 → "12,34,567" (Indian grouping, as the studio's invoices show amounts).
fn group_thousands(n: u64) -> String {
    let s = n.to_string();
    if s.len() <= 3 {
        return s;
    }
    let (head, tail) = s.split_at(s.len() - 3);
    let mut parts: Vec<&str> = Vec::new();
    let mut rest = head;
    while rest.len() > 2 {
        let (a, b) = rest.split_at(rest.len() - 2);
        parts.push(b);
        rest = a;
    }
    if !rest.is_empty() {
        parts.push(rest);
    }
    parts.reverse();
    format!("{},{tail}", parts.join(","))
}

/// Where "Buy credits" opens: the studio's subscription page on the same server.
pub fn buy_credits_url(api_base: &Url) -> String {
    let mut site = api_base.clone();
    let path = site.path().trim_end_matches('/');
    let path = path.strip_suffix("/api").unwrap_or(path).to_owned();
    site.set_path(&format!("{path}/settings/subscription"));
    site.set_query(None);
    site.set_fragment(Some("ai-credits"));
    site.to_string()
}

/// What a tool makes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize, Hash)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    Image,
    Video,
    Audio,
    #[serde(other)]
    Other,
}

/// Whether a tool takes a prompt.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum PromptNeed {
    Required,
    Optional,
    #[default]
    #[serde(other)]
    None,
}

/// A model a tool can run on, with what one run typically costs.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
pub struct ModelInfo {
    pub model: String,
    #[serde(default)]
    pub label: String,
    #[serde(default)]
    pub typical_paise: i64,
}

/// One cloud tool as the server describes it.
#[derive(Debug, Clone, PartialEq, Deserialize, Serialize)]
pub struct ToolInfo {
    pub tool: String,
    #[serde(default)]
    pub label: String,
    pub kind: Kind,
    /// `image`, `mask`, `refs`, `video`, `audio`; a `?` suffix means optional.
    #[serde(default)]
    pub inputs: Vec<String>,
    #[serde(default)]
    pub prompt: PromptNeed,
    /// The server blends a masked result back into what it was sent.
    #[serde(default)]
    pub composite: bool,
    #[serde(default)]
    pub max_refs: Option<u32>,
    #[serde(default)]
    pub seconds: Option<Value>,
    #[serde(default)]
    pub available: bool,
    #[serde(default)]
    pub models: Vec<ModelInfo>,
}

impl ToolInfo {
    /// Whether the tool takes `input`: `Some(true)` required, `Some(false)` optional.
    pub fn input(&self, input: &str) -> Option<bool> {
        self.inputs.iter().find_map(|i| match i.strip_suffix('?') {
            Some(name) if name == input => Some(false),
            None if i == input => Some(true),
            _ => None,
        })
    }

    pub fn takes(&self, input: &str) -> bool {
        self.input(input).is_some()
    }

    /// The clip lengths it offers (seconds), from `seconds` (a number or a list).
    pub fn seconds_choices(&self) -> Vec<u32> {
        match &self.seconds {
            Some(Value::Number(n)) => n.as_u64().map(|n| vec![n as u32]).unwrap_or_default(),
            Some(Value::Array(a)) => a
                .iter()
                .filter_map(Value::as_u64)
                .map(|n| n as u32)
                .collect(),
            _ => Vec::new(),
        }
    }

    /// The model's typical price, or the first model's when `model` is not one of them.
    pub fn typical_paise(&self, model: Option<&str>) -> Option<i64> {
        self.models
            .iter()
            .find(|m| Some(m.model.as_str()) == model)
            .or_else(|| self.models.first())
            .map(|m| m.typical_paise)
    }
}

/// `GET ai/tools`.
#[derive(Debug, Clone, PartialEq, Deserialize, Serialize, Default)]
pub struct Tools {
    #[serde(default)]
    pub configured: bool,
    #[serde(default)]
    pub tools: Vec<ToolInfo>,
}

impl Tools {
    pub fn get(&self, tool: &str) -> Option<&ToolInfo> {
        self.tools.iter().find(|t| t.tool == tool)
    }
}

fn data(reply: Value) -> Value {
    match reply {
        Value::Object(mut m) if m.contains_key("data") => m.remove("data").unwrap_or(Value::Null),
        other => other,
    }
}

fn read<T: serde::de::DeserializeOwned>(reply: Value, what: &str) -> Result<T, AccountError> {
    serde_json::from_value(data(reply)).map_err(|e| {
        log::warn!("the {what} reply could not be read: {e}");
        AccountError::BadReply(format!("unexpected {what} reply: {e}"))
    })
}

/// The cloud tools this studio sees (`GET ai/tools`).
pub fn tools(client: &Client) -> Result<Tools, AccountError> {
    read(client.get_json("ai/tools")?, "tools")
}

/// What a price is asked for.
#[derive(Debug, Clone, PartialEq, Serialize, Default)]
pub struct QuoteRequest {
    pub tool: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub width: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub height: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub seconds: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub minutes: Option<f32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub scale: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub count: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
}

/// The server's price for a run (`POST ai/quote`).
#[derive(Debug, Clone, PartialEq, Deserialize, Serialize)]
pub struct Quote {
    pub tool: String,
    #[serde(default)]
    pub model: Option<String>,
    pub each_paise: i64,
    pub total_paise: i64,
    #[serde(default = "one")]
    pub count: u32,
    pub balance_paise: i64,
    /// Above 100 credits: ask before running.
    #[serde(default)]
    pub confirm: bool,
}

fn one() -> u32 {
    1
}

impl Quote {
    /// The balance once the run is charged in full.
    pub fn balance_after(&self) -> i64 {
        self.balance_paise - self.total_paise
    }

    pub fn affordable(&self) -> bool {
        self.total_paise <= self.balance_paise
    }

    /// Whether to ask before running: the server says so, or the total is above 100 credits.
    pub fn needs_confirm(&self) -> bool {
        self.confirm || self.total_paise > CONFIRM_ABOVE_PAISE
    }
}

/// The price of `req` (`POST ai/quote`).
pub fn quote(client: &Client, req: &QuoteRequest) -> Result<Quote, AccountError> {
    let body = serde_json::to_value(req).map_err(|e| AccountError::BadReply(e.to_string()))?;
    read(client.post_json("ai/quote", &body)?, "quote")
}

/// A file sent with a job.
#[derive(Debug, Clone, PartialEq)]
pub struct Upload {
    pub bytes: Vec<u8>,
    pub file_name: String,
    pub mime: String,
}

impl Upload {
    pub fn new(bytes: Vec<u8>, file_name: &str, mime: &str) -> Upload {
        Upload {
            bytes,
            file_name: file_name.to_owned(),
            mime: mime.to_owned(),
        }
    }

    fn part(&self) -> Result<Part, AccountError> {
        Part::bytes(self.bytes.clone())
            .file_name(self.file_name.clone())
            .mime_str(&self.mime)
            .map_err(|e| AccountError::BadReply(e.to_string()))
    }
}

/// A job to start (`POST ai/jobs`).
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Submit {
    pub tool: String,
    pub prompt: Option<String>,
    pub model: Option<String>,
    /// JPEG or PNG, at most 30 MB.
    pub image: Option<Upload>,
    /// PNG, white where the picture may change, the image's shape.
    pub mask: Option<Upload>,
    pub refs: Vec<Upload>,
    /// MP4, MOV or WebM, at most 100 MB.
    pub video: Option<Upload>,
    /// MP3, WAV or M4A, at most 25 MB.
    pub audio: Option<Upload>,
    pub width: Option<u32>,
    pub height: Option<u32>,
    pub seconds: Option<u32>,
    pub minutes: Option<f32>,
    pub scale: Option<u32>,
    pub idempotency_key: Option<String>,
}

fn invalid<T>(field: &str, message: &str) -> Result<T, AccountError> {
    Err(AccountError::Validation(
        [(field.to_string(), message.to_string())].into(),
    ))
}

impl Submit {
    /// The server's limits, checked before anything is sent.
    pub fn check(&self) -> Result<(), AccountError> {
        if let Some(i) = &self.image
            && i.bytes.len() > MAX_IMAGE_BYTES
        {
            return invalid("image", "The picture is larger than 30 MB.");
        }
        for r in &self.refs {
            if r.bytes.len() > MAX_IMAGE_BYTES {
                return invalid("refs", "A reference picture is larger than 30 MB.");
            }
        }
        if let Some(v) = &self.video
            && v.bytes.len() > MAX_VIDEO_BYTES
        {
            return invalid("video", "The video is larger than 100 MB.");
        }
        if let Some(a) = &self.audio
            && a.bytes.len() > MAX_AUDIO_BYTES
        {
            return invalid("audio", "The audio is larger than 25 MB.");
        }
        if let Some(k) = &self.idempotency_key
            && k.chars().count() > MAX_KEY_CHARS
        {
            return invalid("idempotency_key", "The job key is too long.");
        }
        Ok(())
    }

    fn form(&self) -> Result<Form, AccountError> {
        let mut form = Form::new().text("tool", self.tool.clone());
        let text = |form: Form, name: &'static str, v: Option<String>| match v {
            Some(v) => form.text(name, v),
            None => form,
        };
        form = text(
            form,
            "prompt",
            self.prompt.clone().filter(|p| !p.trim().is_empty()),
        );
        form = text(form, "model", self.model.clone());
        form = text(form, "width", self.width.map(|v| v.to_string()));
        form = text(form, "height", self.height.map(|v| v.to_string()));
        form = text(form, "seconds", self.seconds.map(|v| v.to_string()));
        form = text(form, "minutes", self.minutes.map(|v| v.to_string()));
        form = text(form, "scale", self.scale.map(|v| v.to_string()));
        form = text(form, "idempotency_key", self.idempotency_key.clone());
        if let Some(i) = &self.image {
            form = form.part("image", i.part()?);
        }
        if let Some(m) = &self.mask {
            form = form.part("mask", m.part()?);
        }
        for r in &self.refs {
            form = form.part("refs[]", r.part()?);
        }
        if let Some(v) = &self.video {
            form = form.part("video", v.part()?);
        }
        if let Some(a) = &self.audio {
            form = form.part("audio", a.part()?);
        }
        Ok(form)
    }
}

/// Where a job is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum JobStatus {
    Pending,
    Running,
    Done,
    Failed,
    /// A status this version does not know: polled again, like running.
    #[serde(other)]
    Unknown,
}

impl JobStatus {
    pub fn finished(self) -> bool {
        matches!(self, JobStatus::Done | JobStatus::Failed)
    }

    pub fn as_str(self) -> &'static str {
        match self {
            JobStatus::Pending => "pending",
            JobStatus::Running => "running",
            JobStatus::Done => "done",
            JobStatus::Failed => "failed",
            JobStatus::Unknown => "unknown",
        }
    }
}

/// A job as the server reports it.
#[derive(Debug, Clone, PartialEq, Deserialize, Serialize)]
pub struct Job {
    pub id: String,
    pub tool: String,
    #[serde(default)]
    pub model: Option<String>,
    pub status: JobStatus,
    #[serde(default)]
    pub held_paise: i64,
    #[serde(default)]
    pub charged_paise: i64,
    #[serde(default)]
    pub error: Option<String>,
    /// Signed for 30 minutes; only when done.
    #[serde(default)]
    pub result_url: Option<String>,
    #[serde(default)]
    pub result_mime: Option<String>,
    #[serde(default)]
    pub width: Option<u32>,
    #[serde(default)]
    pub height: Option<u32>,
    #[serde(default)]
    pub balance_paise: Option<i64>,
}

/// Starts `job` (`POST ai/jobs`). The same `idempotency_key` returns the first job (the
/// server answers 200 instead of 202) and never charges twice.
pub fn submit(client: &Client, job: &Submit) -> Result<Job, AccountError> {
    job.check()?;
    let long = client.long();
    let reply = long.send(
        long.request(reqwest::Method::POST, "ai/jobs")
            .multipart(job.form()?),
    )?;
    read(reply, "job")
}

/// The job's status now (`GET ai/jobs/{id}`).
pub fn job(client: &Client, id: &str) -> Result<Job, AccountError> {
    let id: String = id
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '-')
        .collect();
    read(client.get_json(&format!("ai/jobs/{id}"))?, "job")
}

/// The finished job's result from its signed link (no sign-in header: the link carries its
/// own permission). An expired link is [`AccountError::ResultExpired`]: fetch the job again.
pub fn download(client: &Client, url: &str) -> Result<Vec<u8>, AccountError> {
    let resp = client
        .long()
        .http()
        .get(url)
        .send()
        .map_err(|e| AccountError::Network(e.without_url().to_string()))?;
    let status = resp.status().as_u16();
    if matches!(status, 401 | 403 | 404 | 410) {
        return Err(AccountError::ResultExpired);
    }
    if !(200..300).contains(&status) {
        return Err(AccountError::Server(
            status,
            format!("The result could not be downloaded (the server answered {status})."),
        ));
    }
    let mut bytes = Vec::new();
    resp.take(512 * 1024 * 1024)
        .read_to_end(&mut bytes)
        .map_err(|e| AccountError::Network(e.to_string()))?;
    Ok(bytes)
}

/// The key that makes a job unique: the photo, the tool, its parameters and the photo's
/// edit settings, hashed (`lf-` and 64 hex digits, within the server's 80).
pub fn idempotency_key(photo: &str, tool: &str, params: &str, settings: &str) -> String {
    let mut h = Sha256::new();
    for part in [photo, tool, params, settings] {
        h.update((part.len() as u64).to_le_bytes());
        h.update(part.as_bytes());
    }
    format!("lf-{}", hex::encode(h.finalize()))
}

/// Whether an error is worth sending the same job again for (no answer, or the server's
/// trouble); the idempotency key keeps a resend from charging twice.
pub fn retryable(e: &AccountError) -> bool {
    matches!(
        e,
        AccountError::Network(_)
            | AccountError::RateLimited
            | AccountError::Server(500..=599, _)
            | AccountError::BadReply(_)
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn credits_read_well() {
        assert_eq!(credits(1250), "12.5 credits");
        assert_eq!(credits(100), "1 credit");
        assert_eq!(credits(1), "0.01 credits");
        assert_eq!(credits(0), "0 credits");
        assert_eq!(credits(123_456_789), "12,34,567.89 credits");
        assert_eq!(credits_number(-250), "-2.5");
    }

    #[test]
    fn buy_credits_goes_to_the_subscription_page() {
        let api = Url::parse("https://lensflow.in/api/").unwrap();
        assert_eq!(
            buy_credits_url(&api),
            "https://lensflow.in/settings/subscription#ai-credits"
        );
        let local = Url::parse("http://127.0.0.1:8000/api").unwrap();
        assert_eq!(
            buy_credits_url(&local),
            "http://127.0.0.1:8000/settings/subscription#ai-credits"
        );
    }

    #[test]
    fn keys_are_stable_short_and_tell_settings_apart() {
        let a = idempotency_key("7", "image_edit", "{}", "{\"exposure\":0}");
        let b = idempotency_key("7", "image_edit", "{}", "{\"exposure\":1}");
        assert_eq!(
            a,
            idempotency_key("7", "image_edit", "{}", "{\"exposure\":0}")
        );
        assert_ne!(a, b);
        assert!(a.len() <= MAX_KEY_CHARS);
        // Parts are length-prefixed: moving a character between them changes the key.
        assert_ne!(
            idempotency_key("1", "2", "", ""),
            idempotency_key("12", "", "", "")
        );
    }

    #[test]
    fn inputs_read_required_and_optional() {
        let t: ToolInfo = serde_json::from_value(serde_json::json!({
            "tool": "image_edit", "label": "Edit", "kind": "image",
            "inputs": ["image", "mask?"], "prompt": "required", "composite": true,
            "available": true, "seconds": [5, 10],
            "models": [{"model": "a", "label": "A", "typical_paise": 400}]
        }))
        .unwrap();
        assert_eq!(t.input("image"), Some(true));
        assert_eq!(t.input("mask"), Some(false));
        assert_eq!(t.input("refs"), None);
        assert_eq!(t.prompt, PromptNeed::Required);
        assert_eq!(t.seconds_choices(), vec![5, 10]);
        assert_eq!(t.typical_paise(Some("zzz")), Some(400));
    }
}
