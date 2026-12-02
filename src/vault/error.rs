use std::time::Duration;

use thiserror::Error;

/// Errors returned by the Vault API, classified so the UI can tell
/// "you may not see this" apart from "this does not exist".
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum VaultError {
    #[error("permission denied")]
    Forbidden,
    #[error("not found")]
    NotFound,
    #[error("token invalid or expired, run `vault login`")]
    Unauthenticated,
    #[error("vault unreachable: {0}")]
    Unreachable(String),
    /// Vault, or something in front of it, answered with a redirect. vlt doesn't
    /// follow redirects so the token only ever goes to the configured address.
    /// Holds the target's origin (scheme, host, port), never its path.
    #[error(
        "vault redirected to {0}; vlt does not follow redirects, set the address to the server that answers"
    )]
    Redirected(String),
    /// A status that may clear up on its own: 429 (rate limit quota) or a
    /// 5xx from a sealed, standby or overloaded node.
    #[error("vault returned {status}: {message}")]
    Transient {
        status: u16,
        message: String,
        /// The server's `Retry-After`, in whole seconds.
        retry_after: Option<Duration>,
    },
    #[error("vault returned {status}: {message}")]
    Other { status: u16, message: String },
    /// A response body passed the size cap, so vlt stopped reading it: a hostile or
    /// broken server (or proxy) could otherwise make vlt buffer without end.
    #[error("vault response larger than {} MiB; vlt stopped reading it", limit / (1024 * 1024))]
    ResponseTooLarge { limit: usize },
    /// The crawl passed its depth or size cap, as a looping or endless key tree
    /// would make it. Holds why. The previous index is kept.
    #[error("crawl stopped: {0}; the previous index is kept")]
    CrawlTooLarge(String),
    /// Refused by vlt itself, before any request: the path is outside `--path`.
    #[error("outside --path {0}")]
    OutOfScope(String),
    /// Refused by vlt itself, before any request: a segment is `.` or `..` or holds
    /// a control character, which would make the request go to another path.
    #[error("invalid path {0:?}: `.`, `..` and control characters are not allowed")]
    InvalidPath(String),
    /// Refused by vlt itself, before any request: no token for this server.
    /// Holds why, and what to configure.
    #[error("no token: {0}")]
    NoToken(String),
}

impl VaultError {
    /// Errors that make any further request pointless (bad token, server down,
    /// every request redirected).
    pub fn is_fatal(&self) -> bool {
        matches!(
            self,
            Self::Unauthenticated | Self::Unreachable(_) | Self::Redirected(_) | Self::NoToken(_)
        )
    }

    /// Errors worth retrying after a pause.
    pub fn is_transient(&self) -> bool {
        matches!(self, Self::Transient { .. })
    }
}
