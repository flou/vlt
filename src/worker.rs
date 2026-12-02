//! Background worker: owns the Vault client and runs requests off the UI task.

use std::sync::Arc;

use tokio::sync::mpsc::{UnboundedSender, unbounded_channel};
use tokio::task::JoinSet;

use crate::config::{self, Profile};
use crate::index::crawler::{self, Progress};
use crate::index::{Index, SecretEntry};
use crate::share::WebUi;
use crate::vault::{
    Endpoint, RequestStats, SecretData, SecretMeta, TokenInfo, VaultClient, VaultError,
};

#[derive(Debug)]
pub enum Command {
    /// Re-read the token from disk, env or token helper (after `vault login`).
    ReloadToken,
    CheckToken,
    /// Find which web UI the server has, for the links vlt builds.
    DetectWebUi,
    Crawl,
    ReadSecret {
        generation: u64,
        entry: SecretEntry,
        /// An older version to read; `None` is the current one.
        version: Option<u64>,
    },
    /// Versions and custom metadata only, for the preview pane.
    ReadMetadata(SecretEntry),
}

#[derive(Debug)]
pub enum AppEvent {
    Token(Result<TokenInfo, VaultError>),
    WebUi(WebUi),
    CrawlProgress(Progress),
    /// Secrets found since the last batch, while a crawl runs.
    CrawlBatch(Vec<SecretEntry>),
    CrawlDone(Result<Index, VaultError>),
    Secret {
        generation: u64,
        entry: SecretEntry,
        result: Result<SecretData, VaultError>,
    },
    Metadata {
        entry: SecretEntry,
        result: Result<SecretMeta, VaultError>,
    },
}

pub fn build_client(profile: &Profile) -> Result<VaultClient, VaultError> {
    client_with(profile, Some(config::load_token(profile)?))
}

/// Without a token the client still works: the first request reports it.
fn client_with(
    profile: &Profile,
    token: Option<secrecy::SecretString>,
) -> Result<VaultClient, VaultError> {
    let token = token.unwrap_or_else(|| secrecy::SecretString::from(String::new()));
    VaultClient::new(&profile.addr, token, profile.namespace.clone())
}

/// The web UI links for `profile`: its `web_ui` setting, else what the server says it
/// is. When the server does not say, the links are those of the current Vault.
pub async fn web_ui(profile: &Profile, client: &VaultClient) -> WebUi {
    match profile.web_ui {
        Some(ui) => ui,
        None => detect_web_ui(client).await,
    }
}

async fn detect_web_ui(client: &VaultClient) -> WebUi {
    match client.server_info().await {
        Ok(server) => {
            let ui = WebUi::for_server(&server);
            tracing::info!("server is {server}: {} web UI links", ui.name());
            ui
        }
        Err(e) => {
            tracing::warn!("could not tell Vault from OpenBao ({e}): kv web UI links");
            WebUi::Kv
        }
    }
}

/// Spawns the worker for `profile`, counting its requests into `stats`.
///
/// Dropping the returned sender stops the worker and aborts every command still
/// running: a crawl, its pending LISTs and any request in flight. A profile switch
/// relies on this, so the old server sees no more requests and its crawl no longer
/// counts against the rate limit of a later crawl.
pub fn spawn(
    profile: Profile,
    limits: crawler::Limits,
    stats: Arc<RequestStats>,
    events: UnboundedSender<AppEvent>,
) -> UnboundedSender<Command> {
    let (tx, mut rx) = unbounded_channel::<Command>();
    tokio::spawn(async move {
        // Loading the token may run an external token helper (a keychain
        // lookup that can take a while), so it runs on the blocking pool.
        let connect = || {
            let profile = profile.clone();
            let stats = Arc::clone(&stats);
            async move {
                let blocking = profile.clone();
                let token = tokio::task::spawn_blocking(move || config::load_token(&blocking))
                    .await
                    .unwrap_or_else(|e| Err(VaultError::NoToken(e.to_string())));
                // Without a token the client is still built, for the one request
                // that needs none (web UI detection); `missing` refuses the rest.
                let (token, missing) = match token {
                    Ok(token) => (Some(token), None),
                    Err(e) => {
                        tracing::warn!("{e}");
                        (None, Some(e))
                    }
                };
                let client = client_with(&profile, token).map(|c| Arc::new(c.with_stats(stats)));
                (client, missing)
            }
        };
        let (mut client, mut missing) = connect().await;
        // Every command runs in this set, so that ending the loop aborts them all:
        // a detached task would outlive the worker and keep talking to its server.
        let mut tasks = JoinSet::new();
        while let Some(cmd) = rx.recv().await {
            while tasks.try_join_next().is_some() {}
            if let Command::ReloadToken = cmd {
                tracing::info!("token reloaded");
                (client, missing) = connect().await;
                continue;
            }
            // A configured web UI needs no client, not even a valid one.
            if let (Command::DetectWebUi, Some(ui)) = (&cmd, profile.web_ui) {
                let _ = events.send(AppEvent::WebUi(ui));
                continue;
            }
            // No token for this server: nothing that needs one is sent.
            if let (Some(e), false) = (&missing, matches!(cmd, Command::DetectWebUi)) {
                let _ = events.send(failure(cmd, e.clone()));
                continue;
            }
            let client = match &client {
                Ok(c) => Arc::clone(c),
                Err(e) => {
                    let _ = events.send(failure(cmd, e.clone()));
                    continue;
                }
            };
            let events = events.clone();
            let roots = profile.roots.clone();
            // The last line of defence for `--path`: whatever the UI asks for, no
            // read leaves the scope.
            let refused = |entry: &SecretEntry| {
                profile
                    .scope
                    .as_ref()
                    .filter(|s| !s.contains(&entry.mount, &entry.path))
                    .map(|s| VaultError::OutOfScope(s.label()))
            };
            let refusal = match &cmd {
                Command::ReadSecret { entry, .. } | Command::ReadMetadata(entry) => refused(entry),
                _ => None,
            };
            if let Some(err) = refusal {
                tracing::warn!("refused a read outside --path");
                let _ = events.send(failure(cmd, err));
                continue;
            }
            tasks.spawn(async move {
                let event = match cmd {
                    Command::CheckToken => AppEvent::Token(client.lookup_self().await),
                    Command::DetectWebUi => AppEvent::WebUi(detect_web_ui(&client).await),
                    Command::Crawl => {
                        let started = std::time::Instant::now();
                        // Only the crawl sends LIST, and one crawl runs at a time, so the
                        // difference is this crawl's directories.
                        let listed = client.stats().sent(Endpoint::List);
                        let result = crawl(&client, roots.as_deref(), limits, &events).await;
                        let dirs = client.stats().sent(Endpoint::List) - listed;
                        let secs = started.elapsed().as_secs_f64();
                        match &result {
                            Ok(index) => tracing::info!(
                                "crawl done in {secs:.2}s: {dirs} directories listed, {} secrets, {} not listable",
                                index.entries.len(),
                                index.unlisted.len()
                            ),
                            Err(e) => tracing::warn!(
                                "crawl failed after {secs:.2}s and {dirs} directories: {e}"
                            ),
                        }
                        AppEvent::CrawlDone(result)
                    }
                    Command::ReadSecret {
                        generation,
                        entry,
                        version,
                    } => {
                        let result = client.read_version(&entry.mount, &entry.path, version).await;
                        AppEvent::Secret {
                            generation,
                            entry,
                            result,
                        }
                    }
                    Command::ReadMetadata(entry) => {
                        let result = client.metadata(&entry.mount, &entry.path).await;
                        AppEvent::Metadata { entry, result }
                    }
                    Command::ReloadToken => unreachable!("handled above"),
                };
                let _ = events.send(event);
            });
        }
        // The sender is gone: dropping `tasks` aborts whatever is still running.
    });
    tx
}

async fn crawl(
    client: &Arc<VaultClient>,
    roots: Option<&[String]>,
    limits: crawler::Limits,
    events: &UnboundedSender<AppEvent>,
) -> Result<Index, VaultError> {
    let plan = match roots {
        Some(roots) => crawler::plan_from_roots(roots),
        None => crawler::discover(client).await?,
    };
    crawler::crawl_streaming(
        Arc::clone(client),
        plan,
        limits,
        |p| {
            let _ = events.send(AppEvent::CrawlProgress(p));
        },
        |batch| {
            let _ = events.send(AppEvent::CrawlBatch(batch));
        },
    )
    .await
}

fn failure(cmd: Command, err: VaultError) -> AppEvent {
    match cmd {
        Command::CheckToken | Command::ReloadToken => AppEvent::Token(Err(err)),
        Command::DetectWebUi => AppEvent::WebUi(WebUi::default()),
        Command::Crawl => AppEvent::CrawlDone(Err(err)),
        Command::ReadSecret {
            generation, entry, ..
        } => AppEvent::Secret {
            generation,
            entry,
            result: Err(err),
        },
        Command::ReadMetadata(entry) => AppEvent::Metadata {
            entry,
            result: Err(err),
        },
    }
}

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};
    use std::time::Duration;

    use serde_json::json;
    use tokio::sync::mpsc::UnboundedReceiver;
    use wiremock::matchers::{header, method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    use super::*;
    use crate::index::{DirRef, Scope};
    use crate::vault::VaultClient;

    fn entry(mount: &str, path: &str) -> SecretEntry {
        SecretEntry {
            mount: mount.into(),
            path: path.into(),
        }
    }

    fn token_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("vlt-worker-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn profile(server: &MockServer, token_file: &Path) -> Profile {
        Profile {
            name: "test".into(),
            addr: server.uri(),
            namespace: None,
            roots: None,
            token_file: Some(token_file.to_path_buf()),
            color: None,
            refresh_secs: None,
            clipboard_clear_secs: None,
            concurrency: None,
            max_requests_per_sec: None,
            web_ui: None,
            scope: None,
        }
    }

    fn scoped(mut profile: Profile) -> Profile {
        profile.scope = Scope::new(vec![DirRef {
            mount: "secrets".into(),
            dir: "apps/".into(),
        }]);
        profile
    }

    fn start(profile: Profile) -> (UnboundedSender<Command>, UnboundedReceiver<AppEvent>) {
        let (events, rx) = unbounded_channel();
        let tx = spawn(
            profile,
            crawler::Limits::concurrency(2),
            Arc::default(),
            events,
        );
        (tx, rx)
    }

    async fn next(rx: &mut UnboundedReceiver<AppEvent>) -> AppEvent {
        tokio::time::timeout(Duration::from_secs(5), rx.recv())
            .await
            .expect("no event within 5s")
            .expect("worker stopped")
    }

    async fn requests(server: &MockServer) -> usize {
        server.received_requests().await.unwrap().len()
    }

    #[tokio::test]
    async fn reads_outside_the_scope_are_refused_without_a_request() {
        let server = MockServer::start().await;
        let dir = token_dir("scope");
        let file = dir.join("token");
        std::fs::write(&file, "t0ken").unwrap();
        let (tx, mut rx) = start(scoped(profile(&server, &file)));

        // The UI is not trusted to stay inside the scope: the worker refuses on its own.
        for outside in [entry("secrets", "other/db"), entry("elsewhere", "apps/db")] {
            tx.send(Command::ReadSecret {
                generation: 7,
                entry: outside.clone(),
                version: None,
            })
            .unwrap();
            match next(&mut rx).await {
                AppEvent::Secret {
                    generation,
                    entry,
                    result,
                } => {
                    assert_eq!(generation, 7);
                    assert_eq!(entry, outside);
                    assert_eq!(
                        result.unwrap_err(),
                        VaultError::OutOfScope("secrets/apps/".into())
                    );
                }
                other => panic!("unexpected {other:?}"),
            }
            tx.send(Command::ReadMetadata(outside.clone())).unwrap();
            match next(&mut rx).await {
                AppEvent::Metadata { entry, result } => {
                    assert_eq!(entry, outside);
                    assert!(matches!(result, Err(VaultError::OutOfScope(_))));
                }
                other => panic!("unexpected {other:?}"),
            }
        }
        assert_eq!(
            requests(&server).await,
            0,
            "a refused read reached the server"
        );
        let _ = std::fs::remove_dir_all(dir);
    }

    #[tokio::test]
    async fn reads_inside_the_scope_are_sent() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/v1/secrets/metadata/apps/db"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({"data": {
                "current_version": 1, "versions": {}
            }})))
            .mount(&server)
            .await;
        let dir = token_dir("inscope");
        let file = dir.join("token");
        std::fs::write(&file, "t0ken").unwrap();
        let (tx, mut rx) = start(scoped(profile(&server, &file)));

        tx.send(Command::ReadMetadata(entry("secrets", "apps/db")))
            .unwrap();
        match next(&mut rx).await {
            AppEvent::Metadata { result, .. } => assert!(result.is_ok(), "{result:?}"),
            other => panic!("unexpected {other:?}"),
        }
        assert_eq!(requests(&server).await, 1);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn failure_maps_each_command_to_its_own_event() {
        let err = VaultError::Forbidden;
        let e = || entry("secrets", "a/b");

        for cmd in [Command::CheckToken, Command::ReloadToken] {
            assert!(matches!(
                failure(cmd, err.clone()),
                AppEvent::Token(Err(VaultError::Forbidden))
            ));
        }
        assert!(matches!(
            failure(Command::Crawl, err.clone()),
            AppEvent::CrawlDone(Err(VaultError::Forbidden))
        ));
        // Detection never fails: the default links are used instead.
        assert!(matches!(
            failure(Command::DetectWebUi, err.clone()),
            AppEvent::WebUi(WebUi::Kv)
        ));
        match failure(
            Command::ReadSecret {
                generation: 3,
                entry: e(),
                version: None,
            },
            err.clone(),
        ) {
            AppEvent::Secret {
                generation,
                entry,
                result,
            } => {
                assert_eq!((generation, entry), (3, e()));
                assert_eq!(result.unwrap_err(), VaultError::Forbidden);
            }
            other => panic!("unexpected {other:?}"),
        }
        match failure(Command::ReadMetadata(e()), err) {
            AppEvent::Metadata { entry, result } => {
                assert_eq!(entry, e());
                assert_eq!(result.unwrap_err(), VaultError::Forbidden);
            }
            other => panic!("unexpected {other:?}"),
        }
    }

    #[tokio::test]
    async fn without_a_token_every_command_fails_in_its_own_shape_and_sends_nothing() {
        let server = MockServer::start().await;
        let dir = token_dir("notoken");
        let (tx, mut rx) = start(profile(&server, &dir.join("missing")));

        tx.send(Command::CheckToken).unwrap();
        assert!(matches!(
            next(&mut rx).await,
            AppEvent::Token(Err(VaultError::NoToken(_)))
        ));
        tx.send(Command::Crawl).unwrap();
        assert!(matches!(
            next(&mut rx).await,
            AppEvent::CrawlDone(Err(VaultError::NoToken(_)))
        ));
        tx.send(Command::ReadSecret {
            generation: 9,
            entry: entry("secrets", "a"),
            version: None,
        })
        .unwrap();
        assert!(matches!(
            next(&mut rx).await,
            AppEvent::Secret {
                generation: 9,
                result: Err(VaultError::NoToken(_)),
                ..
            }
        ));
        tx.send(Command::ReadMetadata(entry("secrets", "a")))
            .unwrap();
        assert!(matches!(
            next(&mut rx).await,
            AppEvent::Metadata {
                result: Err(VaultError::NoToken(_)),
                ..
            }
        ));
        assert_eq!(requests(&server).await, 0);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[tokio::test]
    async fn reload_token_takes_effect_before_the_commands_after_it() {
        let server = MockServer::start().await;
        // Only the new token is accepted.
        Mock::given(method("GET"))
            .and(path("/v1/auth/token/lookup-self"))
            .and(header("X-Vault-Token", "fresh"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({"data": {
                "display_name": "me", "ttl": 60
            }})))
            .mount(&server)
            .await;
        let dir = token_dir("reload");
        let file = dir.join("token");
        let (tx, mut rx) = start(profile(&server, &file));

        tx.send(Command::CheckToken).unwrap();
        assert!(matches!(
            next(&mut rx).await,
            AppEvent::Token(Err(VaultError::NoToken(_)))
        ));

        // `vault login` writes the token; the reload and the check are sent back to
        // back, and the check must already see the new token.
        std::fs::write(&file, "fresh\n").unwrap();
        tx.send(Command::ReloadToken).unwrap();
        tx.send(Command::CheckToken).unwrap();
        match next(&mut rx).await {
            AppEvent::Token(Ok(info)) => assert_eq!(info.display_name, "me"),
            other => panic!("unexpected {other:?}"),
        }
        let sent = server.received_requests().await.unwrap();
        assert_eq!(sent.len(), 1);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[tokio::test]
    async fn a_configured_web_ui_is_answered_without_asking_the_server() {
        let server = MockServer::start().await;
        let dir = token_dir("webui");
        // Not even a token: a configured web UI needs no client.
        let mut p = profile(&server, &dir.join("missing"));
        p.web_ui = Some(WebUi::Legacy);
        let (tx, mut rx) = start(p);

        tx.send(Command::DetectWebUi).unwrap();
        assert!(matches!(
            next(&mut rx).await,
            AppEvent::WebUi(WebUi::Legacy)
        ));
        assert_eq!(requests(&server).await, 0);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[tokio::test]
    async fn detection_asks_the_server_when_no_web_ui_is_configured() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/v1/sys/seal-status"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "version": "2.7.3", "commit_date": "2026-11-19T20:06:41Z"
            })))
            .mount(&server)
            .await;
        let dir = token_dir("detect");
        // No token needed either: seal-status is unauthenticated.
        let (tx, mut rx) = start(profile(&server, &dir.join("missing")));

        tx.send(Command::DetectWebUi).unwrap();
        assert!(matches!(
            next(&mut rx).await,
            AppEvent::WebUi(WebUi::Legacy)
        ));
        assert_eq!(requests(&server).await, 1);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[tokio::test]
    async fn web_ui_prefers_the_setting_over_the_server() {
        let server = MockServer::start().await;
        let client = VaultClient::new(
            &server.uri(),
            secrecy::SecretString::from("t".to_owned()),
            None,
        )
        .unwrap();
        let dir = token_dir("pref");
        let mut p = profile(&server, &dir.join("token"));
        p.web_ui = Some(WebUi::Legacy);
        assert_eq!(web_ui(&p, &client).await, WebUi::Legacy);
        assert_eq!(requests(&server).await, 0);
        let _ = std::fs::remove_dir_all(dir);
    }
}
