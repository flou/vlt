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
                    Command::ReadSecret { generation, entry } => {
                        let result = client.read(&entry.mount, &entry.path).await;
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
        Command::ReadSecret { generation, entry } => AppEvent::Secret {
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
