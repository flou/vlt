use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::Context;
use clap::{CommandFactory, Parser};
use crossterm::event::{
    DisableBracketedPaste, EnableBracketedPaste, Event, EventStream, KeyEventKind,
};
use crossterm::terminal::{BeginSynchronizedUpdate, EndSynchronizedUpdate};
use crossterm::{execute, queue};
use futures::StreamExt;
use ratatui::DefaultTerminal;
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};

use secrecy::SecretString;
use vlt::app::{Action, App, Effect, Viewport};
use vlt::cli::{Cli, Command as Cmd};
use vlt::clipboard::{Clipboard, ExitGuard};
use vlt::config::{self, Config};
use vlt::index::{Index, crawler};
use vlt::logging::{self, LogHandle};
use vlt::vault::{CLEARTEXT_WARNING, RequestStats, VaultClient, is_cleartext_remote};
use vlt::worker::{self, AppEvent, Command};
use vlt::{cache, check, escape, share, ui};

#[tokio::main]
async fn main() -> std::process::ExitCode {
    match cli_main().await {
        Ok(()) => std::process::ExitCode::SUCCESS,
        Err(e) => {
            // Errors can carry server text, so they get the same escaping as the output.
            eprintln!("Error: {}", escape::control_chars(&format!("{e:#}")));
            std::process::ExitCode::FAILURE
        }
    }
}

async fn cli_main() -> anyhow::Result<()> {
    let cli = Cli::parse();
    // Commands that need no Vault address run before the config is resolved.
    match cli.action() {
        Cmd::InitConfig { force } => {
            let path = Config::write_example(cli.config.as_deref(), *force)?;
            println!("wrote {}", path.display());
            return Ok(());
        }
        Cmd::Keys => {
            print!("{}", config::load_keymap(cli.config.as_deref())?.listing());
            return Ok(());
        }
        Cmd::Completions { shell } => {
            clap_complete::generate(*shell, &mut Cli::command(), "vlt", &mut std::io::stdout());
            return Ok(());
        }
        Cmd::Run | Cmd::Ls | Cmd::Check | Cmd::Open { .. } => {}
    }
    let log = logging::init(cache::default_dir().as_deref());
    let loaded = Config::load(
        cli.config.as_deref(),
        cli.profile.as_deref(),
        cli.addr.as_deref(),
    )
    .and_then(|mut config| config.confine(&cli.path).map(|()| config));
    let config = match loaded {
        Ok(config) => config,
        // `check` gives a broken config the same status as a missing token.
        Err(e) if matches!(cli.action(), Cmd::Check) => {
            eprintln!("Error: {}", escape::control_chars(&format!("{e:#}")));
            std::process::exit(check::Verdict::Unusable.exit_code());
        }
        Err(e) => return Err(e),
    };
    match cli.action() {
        Cmd::Ls if cli.offline => print_cached_index(&config),
        Cmd::Ls => print_index(&config).await,
        Cmd::Open { target } => open(&config, target).await,
        Cmd::Check => {
            let found = config::find_token(config.profile());
            let verdict = check::run(
                &config,
                found,
                cache::default_dir().as_deref(),
                &mut std::io::stdout(),
            )
            .await?;
            std::process::exit(verdict.exit_code());
        }
        Cmd::Run => {
            let cache = CacheUse {
                read: !cli.no_cache,
                offline: cli.offline,
            };
            tui(config, cache, &log).await
        }
        Cmd::InitConfig { .. } | Cmd::Keys | Cmd::Completions { .. } => Ok(()),
    }
}

/// How the TUI uses the saved index, from `--no-cache` and `--offline`.
#[derive(Clone, Copy)]
struct CacheUse {
    read: bool,
    offline: bool,
}

async fn tui(config: Config, cache: CacheUse, log: &LogHandle) -> anyhow::Result<()> {
    let mut terminal = ratatui::init();
    // Bracketed paste: a paste arrives whole, so it can't trigger single-key commands.
    let _ = crossterm::execute!(std::io::stdout(), EnableBracketedPaste);
    // ratatui's panic hook restores raw mode and the screen, but not this mode.
    // Wrap it rather than replace it, so its restore still runs.
    let previous = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let _ = crossterm::execute!(std::io::stdout(), DisableBracketedPaste);
        previous(info);
    }));
    let result = run(&mut terminal, config, cache, log).await;
    let _ = crossterm::execute!(std::io::stdout(), DisableBracketedPaste);
    ratatui::restore();
    result
}

/// The saved index of the active profile, if there is one.
fn load_cached_index(config: &Config) -> Option<Index> {
    let profile = config.profile();
    cache::default_dir().and_then(|dir| cache::load(&dir, &profile.cache_name(), &profile.addr))
}

/// The secrets, one path per line on stdout, then the directories that could not be
/// listed on stderr. Paths are escaped: a name can hold control characters.
fn print_entries(index: &Index) {
    for entry in &index.entries {
        println!("{}", escape::control_chars(&entry.full_path()));
    }
    for dir in &index.unlisted {
        eprintln!("not listable: {}", escape::control_chars(&dir.full_path()));
    }
}

/// `vlt open`: the saved index, when there is one, tells secrets from directories.
/// The only request is `sys/seal-status`, sent without a token, to learn whether the
/// server is Vault or OpenBao, unless the profile sets `web_ui`.
async fn open(config: &Config, input: &str) -> anyhow::Result<()> {
    let profile = config.profile();
    let index = load_cached_index(config).unwrap_or_default();
    let client = VaultClient::new(
        &profile.addr,
        SecretString::from(String::new()),
        profile.namespace.clone(),
    )?;
    // A server slow to answer should not hold up the browser for long.
    let ui = tokio::time::timeout(Duration::from_secs(3), worker::web_ui(profile, &client))
        .await
        .unwrap_or_default();
    let url = share::ui_url_for(input, profile, &index, ui).map_err(anyhow::Error::msg)?;
    println!("{}", escape::control_chars(&url));
    open_url(&url).with_context(|| format!("opening {url}"))
}

/// `vlt ls --offline`: the saved index, without asking Vault anything.
fn print_cached_index(config: &Config) -> anyhow::Result<()> {
    let profile = config.profile();
    let index = load_cached_index(config).with_context(|| {
        format!(
            "no saved index for profile {}: run vlt without --offline once",
            profile.name
        )
    })?;
    print_entries(&index);
    let age = index
        .indexed_at
        .and_then(|t| std::time::SystemTime::now().duration_since(t).ok())
        .unwrap_or_default();
    eprintln!(
        "{} secrets, {} unlisted dirs, from the saved index built {}",
        index.entries.len(),
        index.unlisted.len(),
        ui::text::ago(age)
    );
    Ok(())
}

async fn print_index(config: &Config) -> anyhow::Result<()> {
    let profile = config.profile();
    let client = Arc::new(worker::build_client(profile)?);
    let started = Instant::now();
    let plan = match &profile.roots {
        Some(roots) => crawler::plan_from_roots(roots),
        None => crawler::discover(&client)
            .await
            .context("discovering mounts")?,
    };
    eprintln!(
        "crawling {} seed(s) in {} mount(s)…",
        plan.seeds.len(),
        plan.mounts.len()
    );
    let index = crawler::crawl(Arc::clone(&client), plan, config.crawl_limits(), |_| {}).await?;
    print_entries(&index);
    eprintln!(
        "{} secrets, {} unlisted dirs, {} requests in {:.2?}",
        index.entries.len(),
        index.unlisted.len(),
        client.request_count(),
        started.elapsed()
    );
    Ok(())
}

struct Runtime<'a> {
    config: Config,
    commands: UnboundedSender<Command>,
    events: UnboundedReceiver<AppEvent>,
    /// This profile's request counters, shown in the log panel.
    stats: Arc<RequestStats>,
    log: &'a LogHandle,
    clipboard: Clipboard,
    cache_dir: Option<PathBuf>,
    cache: CacheUse,
    /// The latest cache write, so the next one and the exit can wait for it.
    pending_save: Option<tokio::task::JoinHandle<()>>,
}

type Worker = (
    UnboundedSender<Command>,
    UnboundedReceiver<AppEvent>,
    Arc<RequestStats>,
);

impl Runtime<'_> {
    fn start_worker(config: &Config) -> Worker {
        let (tx, rx) = unbounded_channel();
        let stats = Arc::<RequestStats>::default();
        let profile = config.profile();
        tracing::info!(
            "vlt {} · profile {} at {}",
            env!("CARGO_PKG_VERSION"),
            profile.name,
            profile.addr
        );
        if is_cleartext_remote(&profile.addr) {
            tracing::warn!("{} ({})", CLEARTEXT_WARNING, profile.addr);
        }
        let commands = worker::spawn(
            profile.clone(),
            config.crawl_limits(),
            Arc::clone(&stats),
            tx,
        );
        (commands, rx, stats)
    }

    fn new_app(&self) -> (App, Vec<Effect>) {
        let profile = self.config.profile();
        let cached = self
            .cache_dir
            .as_deref()
            .filter(|_| self.cache.read)
            .and_then(|dir| cache::load(dir, &profile.cache_name(), &profile.addr));
        let cached_secrets = cached.as_ref().map(|index| index.entries.len());
        let (mut app, effects) = App::new(
            self.config
                .profiles
                .iter()
                .map(|p| p.name.clone())
                .collect(),
            self.config.active,
            profile.addr.clone(),
            self.config.refresh(),
            cached,
            self.cache.offline,
        );
        app.preview = self.config.preview();
        app.leaf_first = self.config.leaf_first();
        let crawling = effects
            .iter()
            .any(|e| matches!(e, Effect::Send(Command::Crawl)));
        match cached_secrets {
            Some(n) if self.cache.offline => {
                tracing::info!("index cache: {n} secrets, used as is (--offline)");
            }
            Some(n) if crawling => {
                tracing::info!("index cache: {n} secrets, stale: shown until the crawl finishes");
            }
            Some(n) => tracing::info!(
                "index cache: {n} secrets, younger than refresh_secs: no crawl until it goes stale"
            ),
            None if self.cache.offline => {
                tracing::info!("index cache: none for this profile, crawling despite --offline");
            }
            None if self.cache.read => tracing::info!("index cache: none for this profile"),
            None => tracing::info!("index cache: ignored (--no-cache)"),
        }
        app.keymap = self.config.keymap.clone();
        app.namespace = profile.namespace.clone();
        app.accent = profile.color;
        if let Some(scope) = &profile.scope {
            tracing::info!("confined to --path {}", scope.label());
            app.set_scope(scope.clone());
        }
        app.log = self.log.buffer.clone();
        app.log_path = self.log.path.clone();
        app.requests = Arc::clone(&self.stats);
        (app, effects)
    }

    fn apply(&mut self, app: &mut App, effects: Vec<Effect>) {
        let mut queue = VecDeque::from(effects);
        while let Some(effect) = queue.pop_front() {
            match effect {
                Effect::Send(cmd) => {
                    let _ = self.commands.send(cmd);
                }
                Effect::Copy {
                    value,
                    what,
                    sensitive,
                } => match self.clipboard.copy(value, sensitive) {
                    Ok(()) if sensitive && !self.clipboard.clear_after().is_zero() => app.flash(
                        format!(
                            "Copied {what}, clipboard clears in {}s",
                            self.clipboard.clear_after().as_secs()
                        ),
                        false,
                    ),
                    Ok(()) => app.flash(format!("Copied {what}"), false),
                    Err(e) => app.flash(format!("Clipboard error: {e}"), true),
                },
                Effect::SaveCache => {
                    let profile = self.config.profile();
                    if let Some(dir) = &self.cache_dir {
                        self.pending_save = Some(spawn_save(
                            self.pending_save.take(),
                            dir.clone(),
                            profile.cache_name(),
                            profile.addr.clone(),
                            Arc::clone(&app.index),
                        ));
                    }
                }
                Effect::OpenUrl(url) => match open_url(&url) {
                    Ok(()) => app.flash("Opened in the browser", false),
                    Err(e) => app.flash(format!("Could not open the browser: {e}"), true),
                },
                Effect::SwitchProfile(i) => {
                    self.config.active = i;
                    // The new profile's delay applies to later copies; one already on
                    // the clipboard clears on its own schedule.
                    self.clipboard
                        .set_clear_after(self.config.clipboard_clear());
                    (self.commands, self.events, self.stats) = Self::start_worker(&self.config);
                    let (new_app, effects) = self.new_app();
                    *app = new_app;
                    app.flash(format!("Switched to {}", app.profile_name()), false);
                    queue.extend(effects);
                }
            }
        }
    }
}

/// Writes the index cache off the UI task: serializing megabytes of JSON and
/// fsyncing would otherwise stall input. Each save waits for the one before it,
/// so the newest index is always the last one written and two writers never
/// share the temporary file. A failure is logged, as it always was.
fn spawn_save(
    previous: Option<tokio::task::JoinHandle<()>>,
    dir: PathBuf,
    name: String,
    addr: String,
    index: Arc<vlt::index::Index>,
) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        if let Some(previous) = previous {
            let _ = previous.await;
        }
        let saved = tokio::task::spawn_blocking(move || cache::save(&dir, &name, &addr, &index));
        match saved.await {
            Ok(Ok(())) => {}
            Ok(Err(e)) => tracing::warn!("saving index cache: {e}"),
            Err(e) => tracing::warn!("saving index cache: {e}"),
        }
    })
}

/// Hands `url` to the desktop's opener, detached from the terminal.
fn open_url(url: &str) -> std::io::Result<()> {
    let opener = if cfg!(target_os = "macos") {
        "open"
    } else {
        "xdg-open"
    };
    std::process::Command::new(opener)
        .arg(url)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .map(drop)
}

/// Draws one frame inside a synchronized update (DEC mode 2026), so the terminal shows
/// it whole instead of half-painted. Terminals without the mode ignore the sequences.
fn draw(terminal: &mut DefaultTerminal, app: &App) -> std::io::Result<Viewport> {
    let mut viewport = app.viewport;
    queue!(terminal.backend_mut(), BeginSynchronizedUpdate)?;
    let drawn = terminal.draw(|f| viewport = ui::draw(f, app)).map(drop);
    // End the update even if drawing failed: a terminal left inside one stops showing
    // output until it times out.
    execute!(terminal.backend_mut(), EndSynchronizedUpdate)?;
    drawn?;
    Ok(viewport)
}

/// Signals that end the session the way `q` does, so the terminal is restored and a
/// pending secret is cleared from the clipboard. Closing the terminal window sends
/// SIGHUP; without a handler vlt would die on the spot and leave the secret behind.
/// In raw mode Ctrl-C is a key, so SIGINT only comes from `kill`.
#[cfg(unix)]
struct Signals {
    hangup: tokio::signal::unix::Signal,
    terminate: tokio::signal::unix::Signal,
    interrupt: tokio::signal::unix::Signal,
}

#[cfg(unix)]
impl Signals {
    fn new() -> std::io::Result<Self> {
        use tokio::signal::unix::{SignalKind, signal};
        Ok(Self {
            hangup: signal(SignalKind::hangup())?,
            terminate: signal(SignalKind::terminate())?,
            interrupt: signal(SignalKind::interrupt())?,
        })
    }

    async fn recv(&mut self) {
        tokio::select! {
            _ = self.hangup.recv() => {}
            _ = self.terminate.recv() => {}
            _ = self.interrupt.recv() => {}
        }
    }
}

#[cfg(not(unix))]
struct Signals;

#[cfg(not(unix))]
impl Signals {
    fn new() -> std::io::Result<Self> {
        Ok(Self)
    }

    async fn recv(&mut self) {
        // Console close and Ctrl-Break also arrive as Ctrl-C here.
        if tokio::signal::ctrl_c().await.is_err() {
            std::future::pending::<()>().await;
        }
    }
}

/// Clears a pending secret from the clipboard when anything panics, then runs the
/// hook already in place (ratatui's, which restores the terminal). An unwinding
/// panic on the UI task also drops the clipboard, but a panic elsewhere, or one that
/// aborts, would not.
fn clear_clipboard_on_panic(guard: ExitGuard) {
    let previous = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        guard.clear_now();
        previous(info);
    }));
}

/// How often to redraw when nothing happens, so time-based labels (token TTL,
/// "indexed 3m ago") stay current without a frame on every tick.
const CLOCK_EVERY: Duration = Duration::from_secs(1);
/// Worker events handled together before the next frame. Bounded so a flood of
/// events cannot starve the keyboard.
const MAX_BATCH: usize = 256;

/// Decides when the event loop draws: after anything that may have changed the
/// screen, and otherwise once every `CLOCK_EVERY`.
#[derive(Debug, Default)]
struct FrameGate {
    dirty: bool,
    last: Option<Instant>,
}

impl FrameGate {
    fn mark(&mut self) {
        self.dirty = true;
    }

    fn due(&self, now: Instant) -> bool {
        self.dirty
            || self
                .last
                .is_none_or(|last| now.saturating_duration_since(last) >= CLOCK_EVERY)
    }

    fn drawn(&mut self, now: Instant) {
        self.dirty = false;
        self.last = Some(now);
    }
}

async fn run(
    terminal: &mut DefaultTerminal,
    config: Config,
    cache: CacheUse,
    log: &LogHandle,
) -> anyhow::Result<()> {
    let (commands, events, stats) = Runtime::start_worker(&config);
    let clipboard = Clipboard::new(config.clipboard_clear());
    clear_clipboard_on_panic(clipboard.exit_guard());
    let mut signals = Signals::new().context("listening for signals")?;
    let mut rt = Runtime {
        config,
        commands,
        events,
        stats,
        log,
        clipboard,
        cache_dir: cache::default_dir(),
        cache,
        pending_save: None,
    };
    let (mut app, effects) = rt.new_app();
    rt.apply(&mut app, effects);

    let mut input = EventStream::new();
    // Frequent enough for the preview's hover delay; a tick draws only when it
    // changed something (see `App::take_redraw`), so idle ticks cost no frame.
    let mut tick = tokio::time::interval(Duration::from_millis(100));
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let mut frames = FrameGate::default();

    while !app.should_quit {
        if frames.due(Instant::now()) {
            app.viewport = draw(terminal, &app)?;
            frames.drawn(Instant::now());
        }
        let action = tokio::select! {
            maybe = input.next() => match maybe {
                Some(Ok(Event::Key(key))) if key.kind != KeyEventKind::Release => Action::Key(key),
                Some(Ok(Event::Paste(text))) => Action::Paste(text),
                Some(Ok(_)) => {
                    // Resize & co: just redraw.
                    frames.mark();
                    continue;
                }
                Some(Err(e)) => return Err(e.into()),
                None => break,
            },
            Some(event) = rt.events.recv() => Action::Event(event),
            _ = tick.tick() => Action::Tick,
            () = signals.recv() => break,
        };
        let is_tick = matches!(action, Action::Tick);
        let is_event = matches!(action, Action::Event(_));
        let effects = app.update(action);
        rt.apply(&mut app, effects);
        if is_event {
            // Handle what else the worker has queued before drawing, so a burst of
            // replies costs one frame instead of one each.
            for _ in 0..MAX_BATCH {
                let Ok(event) = rt.events.try_recv() else {
                    break;
                };
                let effects = app.update(Action::Event(event));
                rt.apply(&mut app, effects);
            }
        }
        // Always take the flag, so a stale one does not cost a later frame.
        let tick_changed = app.take_redraw();
        if !is_tick || tick_changed {
            frames.mark();
        }
    }
    // Let a cache write still in flight finish; the rename is atomic, but a crawl
    // that just completed should not be lost to a quick quit.
    if let Some(save) = rt.pending_save.take() {
        let _ = save.await;
    }
    // Dropping `rt` clears the clipboard, on this path and on every early return.
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn chained_saves_leave_the_newest_index_on_disk() {
        use vlt::index::{Index, SecretEntry};
        let dir = std::env::temp_dir().join(format!("vlt-test-spawn-save-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let index = |path: &str| {
            Arc::new(Index {
                mounts: vec!["m".into()],
                entries: vec![SecretEntry {
                    mount: "m".into(),
                    path: path.into(),
                }],
                unlisted: vec![],
                indexed_at: None,
            })
        };
        let first = spawn_save(None, dir.clone(), "p".into(), "a".into(), index("one"));
        let second = spawn_save(
            Some(first),
            dir.clone(),
            "p".into(),
            "a".into(),
            index("two"),
        );
        second.await.unwrap();
        let saved = cache::load(&dir, "p", "a").unwrap();
        assert_eq!(saved.entries[0].path, "two");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn the_first_frame_is_always_drawn() {
        assert!(FrameGate::default().due(Instant::now()));
    }

    #[test]
    fn a_clean_screen_redraws_only_for_the_clock() {
        let mut frames = FrameGate::default();
        let now = Instant::now();
        frames.drawn(now);
        assert!(!frames.due(now + CLOCK_EVERY / 2));
        assert!(frames.due(now + CLOCK_EVERY));
    }

    #[test]
    fn a_change_redraws_at_once_and_drawing_clears_it() {
        let mut frames = FrameGate::default();
        let now = Instant::now();
        frames.drawn(now);
        frames.mark();
        assert!(frames.due(now));
        frames.drawn(now);
        assert!(!frames.due(now));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn hangup_and_terminate_signals_end_the_session() {
        let mut signals = Signals::new().unwrap();
        for signal in ["-HUP", "-TERM", "-INT"] {
            let status = std::process::Command::new("kill")
                .args([signal, &std::process::id().to_string()])
                .status()
                .unwrap();
            assert!(status.success());
            tokio::time::timeout(Duration::from_secs(5), signals.recv())
                .await
                .unwrap_or_else(|_| panic!("{signal} was not seen"));
        }
    }
}
