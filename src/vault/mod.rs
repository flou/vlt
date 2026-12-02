mod client;
mod error;
mod stats;

pub use client::{
    CLEARTEXT_WARNING, Flavor, SecretData, SecretMeta, ServerInfo, TokenInfo, VaultClient,
    VersionMeta, is_cleartext_remote,
};
pub use error::VaultError;
pub use stats::{Endpoint, RequestStats};

/// Whether `segment` is safe to put in a request URL: not `.` or `..`, and free
/// of control characters. The url crate strips tab, CR and LF from a segment and
/// then reads a leftover `..` as dot-dot, so `.\t.` would climb out of the
/// path that was checked; vlt refuses such segments instead of sending them.
pub fn valid_segment(segment: &str) -> bool {
    segment != "." && segment != ".." && !segment.contains(char::is_control)
}

/// Whether every segment of `path` passes [`valid_segment`]. Empty segments
/// (`a//b`, a trailing `/`) are allowed: the client drops them.
pub fn valid_path(path: &str) -> bool {
    path.split('/').all(|s| s.is_empty() || valid_segment(s))
}
