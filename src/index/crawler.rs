//! Recursive, bounded-concurrency crawl of KV v2 metadata (paths only).

use std::collections::{BTreeSet, HashSet, VecDeque};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime};

use serde_json::Value;
use tokio::sync::Mutex;
use tokio::task::JoinSet;
use tokio::time::{Interval, MissedTickBehavior};

use super::{DirRef, Index, SecretEntry};
use crate::vault::{VaultClient, VaultError};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Progress {
    pub dirs: usize,
    pub secrets: usize,
}

/// How hard a crawl may push on Vault.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limits {
    /// Requests in flight at once.
    pub concurrency: usize,
    /// Requests started per second; `None` for no limit.
    pub per_sec: Option<u32>,
}

impl Limits {
    /// No rate limit, only a bound on requests in flight.
    pub fn concurrency(concurrency: usize) -> Self {
        Self {
            concurrency,
            per_sec: None,
        }
    }

    fn pacer(&self) -> Pacer {
        Pacer(self.per_sec.filter(|&n| n > 0).map(|per_sec| {
            let mut interval = tokio::time::interval(Duration::from_secs(1) / per_sec);
            interval.set_missed_tick_behavior(MissedTickBehavior::Delay);
            Arc::new(Mutex::new(interval))
        }))
    }
}

/// Spaces request starts `1/per_sec` apart, shared by every task of a crawl so
/// that retries count against the same rate. A late tick does not cause a
/// burst to catch up: the rate is a ceiling, not a target.
#[derive(Clone, Default)]
struct Pacer(Option<Arc<Mutex<Interval>>>);

impl Pacer {
    async fn wait(&self) {
        if let Some(interval) = &self.0 {
            interval.lock().await.tick().await;
        }
    }
}

/// Retries after a transient error (429 or 5xx), before giving up.
const RETRIES: u32 = 3;
/// Pause before the first retry, doubled for each one after.
const BACKOFF: Duration = Duration::from_millis(250);
/// Longest `Retry-After` vlt will wait for.
const MAX_RETRY_AFTER: Duration = Duration::from_secs(30);

/// Run `op`, retrying transient errors with exponential backoff, or after the
/// server's `Retry-After` when that is longer. Every attempt waits its turn on
/// `pacer`.
async fn with_retry<T, F, Fut>(pacer: &Pacer, mut op: F) -> Result<T, VaultError>
where
    F: FnMut() -> Fut,
    Fut: Future<Output = Result<T, VaultError>>,
{
    let mut attempt = 0;
    loop {
        pacer.wait().await;
        match op().await {
            Err(VaultError::Transient { retry_after, .. }) if attempt < RETRIES => {
                let backoff = BACKOFF * 2u32.pow(attempt);
                let pause = retry_after.map_or(backoff, |r| r.min(MAX_RETRY_AFTER).max(backoff));
                attempt += 1;
                tracing::debug!("transient error, retry {attempt}/{RETRIES} in {pause:?}");
                tokio::time::sleep(pause).await;
            }
            result => return result,
        }
    }
}

/// The shortest gap between two progress reports. A crawl lists far more
/// directories per second than anyone can read, and every report wakes the UI.
const PROGRESS_EVERY: Duration = Duration::from_millis(100);

/// The shortest gap between two batches of newly found secrets. Each batch makes
/// the app re-sort its paths and re-run the search, so it is rarer than progress.
const BATCH_EVERY: Duration = Duration::from_millis(500);

/// Lets a progress report through at most once per interval.
struct ProgressThrottle {
    every: Duration,
    last: Option<Instant>,
}

impl ProgressThrottle {
    fn new(every: Duration) -> Self {
        Self { every, last: None }
    }

    /// Whether a report made at `now` should go out; the first one always does.
    fn due(&mut self, now: Instant) -> bool {
        let due = self
            .last
            .is_none_or(|last| now.saturating_duration_since(last) >= self.every);
        if due {
            self.last = Some(now);
        }
        due
    }
}

/// Where to start crawling.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Plan {
    pub mounts: Vec<String>,
    pub seeds: Vec<DirRef>,
}

/// Turn configured roots (`secrets/apps`) into seeds.
/// The first path segment is taken as the mount.
pub fn plan_from_roots(roots: &[String]) -> Plan {
    let mut seeds: Vec<DirRef> = roots
        .iter()
        .map(|r| r.trim_matches('/'))
        .filter(|r| !r.is_empty())
        .map(|r| match r.split_once('/') {
            Some((mount, dir)) => DirRef {
                mount: mount.into(),
                dir: format!("{dir}/"),
            },
            None => DirRef {
                mount: r.into(),
                dir: String::new(),
            },
        })
        .collect();
    seeds.sort();
    seeds.dedup();
    let mut mounts: Vec<String> = seeds.iter().map(|s| s.mount.clone()).collect();
    mounts.dedup();
    Plan { mounts, seeds }
}

/// Discover KV v2 mounts, plus listable subtrees from the token's ACL, so that
/// a token that cannot list `secrets/` but can list `secrets/team/x/` still
/// finds its secrets.
pub async fn discover(client: &VaultClient) -> Result<Plan, VaultError> {
    let no_pacing = Pacer::default();
    let mounts = with_retry(&no_pacing, || client.list_kv_mounts()).await?;
    let mut seeds: Vec<DirRef> = mounts
        .iter()
        .map(|m| DirRef {
            mount: m.clone(),
            dir: String::new(),
        })
        .collect();
    match with_retry(&no_pacing, || client.resultant_acl()).await {
        Ok(acl) => seeds.extend(seeds_from_acl(&acl, &mounts)),
        // Falling back to mount roots would lose the ACL's starting points
        // for a restricted token, and with them part of the index.
        Err(e) if e.is_fatal() || e.is_transient() => return Err(e),
        Err(e) => tracing::info!("resultant ACL unavailable ({e}); crawling mount roots only"),
    }
    seeds.sort();
    seeds.dedup();
    tracing::info!(
        "discovered {} KV v2 mount(s), {} starting point(s)",
        mounts.len(),
        seeds.len()
    );
    Ok(Plan { mounts, seeds })
}

/// Byte offset of the first path segment that is exactly `+`, Vault's
/// single-segment wildcard.
fn wildcard_segment_start(path: &str) -> Option<usize> {
    let mut start = 0;
    for segment in path.split('/') {
        if segment == "+" {
            return Some(start);
        }
        start += segment.len() + 1;
    }
    None
}

/// Extract `LIST`-able KV v2 metadata directories from a resultant ACL.
pub fn seeds_from_acl(acl: &Value, mounts: &[String]) -> Vec<DirRef> {
    if acl["root"] == true {
        return Vec::new();
    }
    let mut by_length: Vec<&String> = mounts.iter().collect();
    by_length.sort_by_key(|m| std::cmp::Reverse(m.len()));

    let mut seeds = Vec::new();
    for (key, is_glob) in [("exact_paths", false), ("glob_paths", true)] {
        let Some(rules) = acl[key].as_object() else {
            continue;
        };
        for (path, rule) in rules {
            let caps: Vec<&str> = rule["capabilities"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .collect();
            if !caps.contains(&"list") || caps.contains(&"deny") {
                continue;
            }
            let Some((mount, rest)) = by_length.iter().find_map(|m| {
                path.strip_prefix(&format!("{m}/metadata/"))
                    .map(|r| (*m, r))
            }) else {
                continue;
            };
            let rest = rest.trim_end_matches('*');
            // Cut at the first `+` wildcard segment; what precedes is a prefix.
            // `+` only matches a whole segment, so `a+b` is an ordinary name.
            let (rest, is_prefix) = match wildcard_segment_start(rest) {
                Some(pos) => (&rest[..pos], true),
                None => (rest, is_glob),
            };
            let dir = if is_prefix {
                rest.rfind('/')
                    .map_or(String::new(), |i| rest[..=i].to_owned())
            } else if rest.is_empty() || rest.ends_with('/') {
                rest.to_owned()
            } else {
                format!("{rest}/")
            };
            seeds.push(DirRef {
                mount: mount.clone(),
                dir,
            });
        }
    }
    seeds.sort();
    seeds.dedup();
    seeds
}

/// Deepest directory a crawl follows, in segments below the mount. Real trees
/// are a handful of levels deep; the cap stops a key that loops (`a/` holding
/// `a/`) or a server that invents levels.
const MAX_DEPTH: usize = 64;
/// Most directories and secrets a crawl holds at once. Far above any real KV
/// store, it bounds memory and requests against an endless or hostile tree.
const MAX_PATHS: usize = 5_000_000;

/// The crawl's size caps; a struct so tests can use tiny ones.
#[derive(Debug, Clone, Copy)]
struct Caps {
    max_depth: usize,
    max_paths: usize,
}

impl Caps {
    const DEFAULT: Self = Self {
        max_depth: MAX_DEPTH,
        max_paths: MAX_PATHS,
    };
}

/// Breadth-first crawl from `plan.seeds`, within `limits`, each directory
/// listed once. A directory the token may not list (403) is recorded in
/// `Index::unlisted`. Transient errors (429, 5xx) are retried; any error left
/// after that fails the whole crawl, so the caller keeps its previous index
/// rather than replacing it with one that silently lacks whole subtrees.
///
/// `on_progress` is called at most every 100 ms while the crawl runs, then once
/// more with the final count when it completes.
pub async fn crawl(
    client: Arc<VaultClient>,
    plan: Plan,
    limits: Limits,
    on_progress: impl FnMut(Progress),
) -> Result<Index, VaultError> {
    crawl_streaming(client, plan, limits, on_progress, |_| {}).await
}

/// Like [`crawl`], and also hands `on_batch` the secrets found since the last
/// batch, at most every 500 ms and once more at the end, so a caller with no
/// index yet can search while the crawl runs. Every secret is in exactly one
/// batch. The returned index stays authoritative: a failed crawl may have sent
/// batches, but returns no index.
pub async fn crawl_streaming(
    client: Arc<VaultClient>,
    plan: Plan,
    limits: Limits,
    on_progress: impl FnMut(Progress),
    on_batch: impl FnMut(Vec<SecretEntry>),
) -> Result<Index, VaultError> {
    crawl_capped(
        client,
        plan,
        limits,
        Caps::DEFAULT,
        BATCH_EVERY,
        on_progress,
        on_batch,
    )
    .await
}

async fn crawl_capped(
    client: Arc<VaultClient>,
    plan: Plan,
    limits: Limits,
    caps: Caps,
    batch_every: Duration,
    mut on_progress: impl FnMut(Progress),
    mut on_batch: impl FnMut(Vec<SecretEntry>),
) -> Result<Index, VaultError> {
    let mut pending: VecDeque<DirRef> = plan.seeds.into_iter().collect();
    let mut visited = HashSet::new();
    let mut entries = BTreeSet::new();
    let mut unlisted = Vec::new();
    let mut tasks = JoinSet::new();
    let mut progress = Progress::default();
    let pacer = limits.pacer();
    let mut throttle = ProgressThrottle::new(PROGRESS_EVERY);
    let mut batch_throttle = ProgressThrottle::new(batch_every);
    let mut batch: Vec<SecretEntry> = Vec::new();

    loop {
        while tasks.len() < limits.concurrency.max(1) {
            let Some(dir) = pending.pop_front() else {
                break;
            };
            if !visited.insert(dir.clone()) {
                continue;
            }
            let client = Arc::clone(&client);
            let pacer = pacer.clone();
            tasks.spawn(async move {
                let result = with_retry(&pacer, || client.list(&dir.mount, &dir.dir)).await;
                (dir, result)
            });
        }
        let Some(joined) = tasks.join_next().await else {
            break;
        };
        let (dir, result) = joined.map_err(|e| VaultError::Other {
            status: 0,
            message: format!("crawler task failed: {e}"),
        })?;
        progress.dirs += 1;
        match result {
            Ok(keys) => {
                for key in keys {
                    if !crate::vault::valid_segment(key.strip_suffix('/').unwrap_or(&key)) {
                        tracing::debug!(
                            dir = %dir.full_path(),
                            "skipped key {key:?}: `.`, `..` or control characters"
                        );
                        continue;
                    }
                    let path = format!("{}{}", dir.dir, key);
                    if key.ends_with('/') {
                        if path.matches('/').count() > caps.max_depth {
                            return Err(VaultError::CrawlTooLarge(format!(
                                "directories nested deeper than {} levels under {}{}",
                                caps.max_depth, dir.mount, dir.dir
                            )));
                        }
                        pending.push_back(DirRef {
                            mount: dir.mount.clone(),
                            dir: path,
                        });
                    } else {
                        let entry = SecretEntry {
                            mount: dir.mount.clone(),
                            path,
                        };
                        if entries.insert(entry.clone()) {
                            progress.secrets += 1;
                            batch.push(entry);
                        }
                    }
                }
            }
            Err(VaultError::Forbidden) => {
                tracing::debug!(dir = %dir.full_path(), "not listable: permission denied");
                unlisted.push(dir);
            }
            Err(e) => return Err(e),
        }
        if visited.len() + pending.len() + entries.len() > caps.max_paths {
            return Err(VaultError::CrawlTooLarge(format!(
                "more than {} directories and secrets",
                caps.max_paths
            )));
        }
        if throttle.due(Instant::now()) {
            on_progress(progress);
        }
        if !batch.is_empty() && batch_throttle.due(Instant::now()) {
            on_batch(std::mem::take(&mut batch));
        }
    }
    if !batch.is_empty() {
        on_batch(batch);
    }
    // The last report may have been throttled; the final count must arrive, since
    // the crawl summary is built from it.
    on_progress(progress);

    unlisted.sort();
    Ok(Index {
        mounts: plan.mounts,
        entries: entries.into_iter().collect(),
        unlisted,
        indexed_at: Some(SystemTime::now()),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn dir(mount: &str, dir: &str) -> DirRef {
        DirRef {
            mount: mount.into(),
            dir: dir.into(),
        }
    }

    #[test]
    fn progress_is_reported_at_most_once_per_interval() {
        let mut throttle = ProgressThrottle::new(PROGRESS_EVERY);
        let start = Instant::now();
        assert!(throttle.due(start), "the first report goes out at once");
        assert!(!throttle.due(start + PROGRESS_EVERY / 2));
        assert!(throttle.due(start + PROGRESS_EVERY));
        assert!(!throttle.due(start + PROGRESS_EVERY + PROGRESS_EVERY / 2));
        assert!(throttle.due(start + PROGRESS_EVERY * 3));
    }

    #[test]
    fn roots_are_split_into_mount_and_dir() {
        let plan = plan_from_roots(&["secrets/apps/".into(), "kv".into(), "/secrets/a".into()]);
        assert_eq!(plan.mounts, ["kv", "secrets"]);
        assert_eq!(
            plan.seeds,
            [dir("kv", ""), dir("secrets", "a/"), dir("secrets", "apps/")]
        );
    }

    #[test]
    fn acl_seeds_keep_only_listable_metadata_paths() {
        let acl = json!({
            "root": false,
            "exact_paths": {
                "secrets/metadata/team/app": {"capabilities": ["list", "read"]},
                "secrets/metadata/team/other/": {"capabilities": ["read"]},
                "secrets/data/team/app": {"capabilities": ["read"]},
                "sys/mounts": {"capabilities": ["list"]}
            },
            "glob_paths": {
                "secrets/metadata/apps/prod/": {"capabilities": ["list"]},
                "secrets/metadata/apps/pro": {"capabilities": ["list"]},
                "secrets/metadata/apps/+/payments/*": {"capabilities": ["list"]},
                "kv/team/metadata/x/*": {"capabilities": ["list"]},
                "secrets/metadata/denied/*": {"capabilities": ["list", "deny"]}
            }
        });
        let seeds = seeds_from_acl(&acl, &["secrets".into(), "kv/team".into()]);
        assert_eq!(
            seeds,
            [
                dir("kv/team", "x/"),
                dir("secrets", "apps/"),
                dir("secrets", "apps/prod/"),
                dir("secrets", "team/app/"),
            ]
        );
    }

    #[test]
    fn plus_inside_a_segment_is_not_a_wildcard() {
        let acl = json!({
            "root": false,
            "exact_paths": {
                "secrets/metadata/apps/a+b/": {"capabilities": ["list"]}
            },
            "glob_paths": {
                "secrets/metadata/apps/c+d/*": {"capabilities": ["list"]},
                "secrets/metadata/apps/e+f/+/x/*": {"capabilities": ["list"]}
            }
        });
        let seeds = seeds_from_acl(&acl, &["secrets".into()]);
        assert_eq!(
            seeds,
            [
                dir("secrets", "apps/a+b/"),
                dir("secrets", "apps/c+d/"),
                dir("secrets", "apps/e+f/"),
            ]
        );
    }

    #[test]
    fn root_token_needs_no_acl_seeds() {
        assert!(seeds_from_acl(&json!({"root": true}), &["secrets".into()]).is_empty());
    }

    async fn wide_tree() -> (wiremock::MockServer, Arc<VaultClient>) {
        use wiremock::matchers::{method, path};
        use wiremock::{Mock, MockServer, ResponseTemplate};
        let server = MockServer::start().await;
        Mock::given(method("LIST"))
            .and(path("/v1/secrets/metadata"))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_json(json!({"data": {"keys": ["a", "b", "c", "d", "e"]}})),
            )
            .mount(&server)
            .await;
        let client = VaultClient::new(
            &server.uri(),
            secrecy::SecretString::from("t".to_owned()),
            None,
        )
        .unwrap();
        (server, Arc::new(client))
    }

    fn root_plan() -> Plan {
        plan_from_roots(&["secrets".into()])
    }

    #[tokio::test]
    async fn crawl_stops_past_the_path_cap() {
        let (_server, client) = wide_tree().await;
        let caps = Caps {
            max_depth: 64,
            max_paths: 3,
        };
        let err = crawl_capped(
            client,
            root_plan(),
            Limits::concurrency(2),
            caps,
            Duration::ZERO,
            |_| {},
            |_| {},
        )
        .await
        .unwrap_err();
        assert!(matches!(err, VaultError::CrawlTooLarge(_)), "{err:?}");
    }

    #[tokio::test]
    async fn crawl_within_the_caps_succeeds() {
        let (_server, client) = wide_tree().await;
        let index = crawl_capped(
            client,
            root_plan(),
            Limits::concurrency(2),
            Caps::DEFAULT,
            Duration::ZERO,
            |_| {},
            |_| {},
        )
        .await
        .unwrap();
        assert_eq!(index.entries.len(), 5);
    }

    async fn two_level_tree() -> (wiremock::MockServer, Arc<VaultClient>) {
        use wiremock::matchers::{method, path};
        use wiremock::{Mock, MockServer, ResponseTemplate};
        let server = MockServer::start().await;
        for (at, keys) in [
            ("/v1/secrets/metadata", json!(["a/", "b/", "top"])),
            ("/v1/secrets/metadata/a", json!(["a1", "a2"])),
            ("/v1/secrets/metadata/b", json!(["b1"])),
        ] {
            Mock::given(method("LIST"))
                .and(path(at))
                .respond_with(
                    ResponseTemplate::new(200).set_body_json(json!({"data": {"keys": keys}})),
                )
                .mount(&server)
                .await;
        }
        let client = VaultClient::new(
            &server.uri(),
            secrecy::SecretString::from("t".to_owned()),
            None,
        )
        .unwrap();
        (server, Arc::new(client))
    }

    #[tokio::test]
    async fn batches_arrive_during_the_crawl_and_their_union_is_the_result() {
        let (_server, client) = two_level_tree().await;
        let mut batches: Vec<Vec<SecretEntry>> = Vec::new();
        let index = crawl_capped(
            client,
            root_plan(),
            Limits::concurrency(1),
            Caps::DEFAULT,
            Duration::ZERO,
            |_| {},
            |b| batches.push(b),
        )
        .await
        .unwrap();
        assert!(batches.len() >= 2, "one batch per listing: {batches:?}");
        assert!(batches.iter().all(|b| !b.is_empty()));
        let mut all: Vec<SecretEntry> = batches.into_iter().flatten().collect();
        all.sort();
        assert_eq!(all, index.entries, "each secret is sent exactly once");
        assert_eq!(index.entries.len(), 4);
    }

    #[tokio::test]
    async fn batches_are_throttled_and_the_last_one_is_flushed() {
        let (_server, client) = two_level_tree().await;
        let mut batches: Vec<Vec<SecretEntry>> = Vec::new();
        let index = crawl_capped(
            client,
            root_plan(),
            Limits::concurrency(1),
            Caps::DEFAULT,
            Duration::from_secs(3600),
            |_| {},
            |b| batches.push(b),
        )
        .await
        .unwrap();
        // The first batch goes out at once; the rest wait for the final flush.
        assert_eq!(batches.len(), 2, "{batches:?}");
        let mut all: Vec<SecretEntry> = batches.into_iter().flatten().collect();
        all.sort();
        assert_eq!(all, index.entries);
    }
}
