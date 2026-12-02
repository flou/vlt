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
    #[error("vault returned {status}: {message}")]
    Other { status: u16, message: String },
    /// Refused by vlt itself, before any request: the path is outside `--path`.
    #[error("outside --path {0}")]
    OutOfScope(String),
}

impl VaultError {
    /// Errors that make any further request pointless (bad token, server down).
    pub fn is_fatal(&self) -> bool {
        matches!(self, Self::Unauthenticated | Self::Unreachable(_))
    }
}
