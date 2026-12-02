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
    #[error("vault returned {status}: {message}")]
    Other { status: u16, message: String },
    /// Refused by vlt itself, before any request: the path is outside `--path`.
    #[error("outside --path {0}")]
    OutOfScope(String),
    /// Refused by vlt itself, before any request: a segment is `.` or `..` or holds
    /// a control character, which would make the request go to another path.
    #[error("invalid path {0:?}: `.`, `..` and control characters are not allowed")]
    InvalidPath(String),
}

impl VaultError {
    /// Errors that make any further request pointless (bad token, server down,
    /// every request redirected).
    pub fn is_fatal(&self) -> bool {
        matches!(
            self,
            Self::Unauthenticated | Self::Unreachable(_) | Self::Redirected(_)
        )
    }
}
