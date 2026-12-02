//! Counts of the requests sent to Vault, by endpoint, for the log panel.
//!
//! Shared between the client (which counts) and the UI (which reads): a token reload
//! builds a new client but keeps the same counters, so the totals cover the session.

use std::sync::atomic::{AtomicUsize, Ordering};

/// Every endpoint the client can call. `Verb` is the read-only guard; this is only a
/// label for counting.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Endpoint {
    LookupSelf,
    SealStatus,
    Mounts,
    Acl,
    List,
    Metadata,
    Read,
}

impl Endpoint {
    pub const ALL: [Self; 7] = [
        Self::LookupSelf,
        Self::SealStatus,
        Self::Mounts,
        Self::Acl,
        Self::List,
        Self::Metadata,
        Self::Read,
    ];

    /// The HTTP verb and the path pattern, as the log panel shows them.
    pub const fn label(self) -> (&'static str, &'static str) {
        match self {
            Self::LookupSelf => ("GET", "auth/token/lookup-self"),
            Self::SealStatus => ("GET", "sys/seal-status"),
            Self::Mounts => ("GET", "sys/internal/ui/mounts"),
            Self::Acl => ("GET", "sys/internal/ui/resultant-acl"),
            Self::List => ("LIST", "<mount>/metadata/<dir>/"),
            Self::Metadata => ("GET", "<mount>/metadata/<path>"),
            Self::Read => ("GET", "<mount>/data/<path>"),
        }
    }

    /// Why vlt sends it.
    pub const fn purpose(self) -> &'static str {
        match self {
            Self::LookupSelf => "token check",
            Self::SealStatus => "Vault or OpenBao, for web UI links",
            Self::Mounts => "find KV v2 mounts",
            Self::Acl => "find listable paths",
            Self::List => "index crawl, one per directory",
            Self::Metadata => "preview: versions, no values",
            Self::Read => "open a secret",
        }
    }

    const fn index(self) -> usize {
        self as usize
    }
}

#[derive(Debug, Default)]
pub struct RequestStats {
    sent: [AtomicUsize; Endpoint::ALL.len()],
    in_flight: AtomicUsize,
    failed: AtomicUsize,
}

impl RequestStats {
    /// Counts a request as sent and in flight until the guard drops, which also covers
    /// a request whose future is cancelled.
    pub(crate) fn start(&self, endpoint: Endpoint) -> InFlight<'_> {
        self.sent[endpoint.index()].fetch_add(1, Ordering::Relaxed);
        self.in_flight.fetch_add(1, Ordering::Relaxed);
        InFlight(&self.in_flight)
    }

    /// A request that got no answer, or an answer other than 2xx (a 404 on an empty
    /// directory and a 403 on an unlistable one included).
    pub(crate) fn fail(&self) {
        self.failed.fetch_add(1, Ordering::Relaxed);
    }

    pub fn sent(&self, endpoint: Endpoint) -> usize {
        self.sent[endpoint.index()].load(Ordering::Relaxed)
    }

    pub fn total(&self) -> usize {
        Endpoint::ALL.iter().map(|&e| self.sent(e)).sum()
    }

    pub fn in_flight(&self) -> usize {
        self.in_flight.load(Ordering::Relaxed)
    }

    pub fn failed(&self) -> usize {
        self.failed.load(Ordering::Relaxed)
    }
}

pub(crate) struct InFlight<'a>(&'a AtomicUsize);

impl Drop for InFlight<'_> {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::Relaxed);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn counts_by_endpoint_and_in_flight() {
        let stats = RequestStats::default();
        let a = stats.start(Endpoint::List);
        let b = stats.start(Endpoint::List);
        drop(stats.start(Endpoint::LookupSelf));
        assert_eq!(stats.in_flight(), 2);
        drop((a, b));
        stats.fail();
        assert_eq!(stats.sent(Endpoint::List), 2);
        assert_eq!(stats.sent(Endpoint::Read), 0);
        assert_eq!(stats.total(), 3);
        assert_eq!(stats.in_flight(), 0);
        assert_eq!(stats.failed(), 1);
    }
}
