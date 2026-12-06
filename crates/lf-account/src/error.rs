use std::collections::BTreeMap;

/// Why the app is locked.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LockReason {
    Suspended,
    Paused,
    NotEnabled,
    /// The server definitely said no (an unexpected refusal, not a hiccup).
    Refused,
    /// No fresh check and no usable cached one.
    Offline,
}

#[derive(Debug, thiserror::Error)]
pub enum AccountError {
    #[error("network error: {0}")]
    Network(String),
    #[error("signed out: the token is no longer valid")]
    Unauthorized,
    #[error("{1}")]
    Locked(LockReason, String),
    #[error("{0}")]
    ReadOnly(String),
    #[error("{0}")]
    PlanLimit(String),
    #[error("too many requests, slow down")]
    RateLimited,
    #[error("server error {0}: {1}")]
    Server(u16, String),
    /// A successful reply this version could not read (a changed payload): transient, so
    /// the entitlement gate leans on its cached answer instead of locking.
    #[error("the server sent a reply this version does not understand: {0}")]
    BadReply(String),
    #[error("the studio is not found")]
    StudioNotFound,
    #[error("a two-factor code is required")]
    TwoFactorRequired,
    #[error("validation failed: {0:?}")]
    Validation(BTreeMap<String, String>),
    /// Cloud AI: the studio's AI credits do not cover the job (402 `ai_credits`). The
    /// message is ready to show; the dialog offers "Buy credits".
    #[error("{message}")]
    AiCredits {
        message: String,
        needed_paise: i64,
        balance_paise: i64,
    },
    /// Cloud AI: the studio's daily cap is reached (429 `ai_daily_cap`).
    #[error("{0}")]
    AiDailyCap(String),
    /// Cloud AI: the tool (`tool: true`, `ai_tool_unavailable`) or cloud AI as a whole
    /// (`ai_unavailable`) is not available now (503).
    #[error("{message}")]
    AiUnavailable { message: String, tool: bool },
    /// Cloud AI is switched off for this studio (403 `ai_disabled`).
    #[error("{0}")]
    AiDisabled(String),
    /// The model refused the request (422 `ai_rejected`): often the prompt or the picture.
    #[error("{0}")]
    AiRejected(String),
    /// A cloud result's link has expired: fetch the job again for a fresh one.
    #[error("The result's download link has expired.")]
    ResultExpired,
}
