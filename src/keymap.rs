//! Remappable key bindings, grouped by context (modelled on tkt).
//!
//! Every action the user can trigger from the keyboard is an [`Action`], bound in one
//! [`Context`]. A key is looked up in the active context first and then in
//! [`Context::Global`], so a context can reuse a global key for its own purpose (`q`
//! quits from a list, goes back from a secret and cancels a popup).
//!
//! Text entry (the search query, the palette filter, the `:` prompt) is not remappable:
//! printable keys there are text, and only bindings on non-printable keys (arrows,
//! `enter`, `ctrl-…`, `f1`…) apply.
//!
//! The same table drives dispatch, the help popup, the footer hints and
//! `docs/keys.md`, so none of them can drift from the others.
//!
//! The key grammar is `[modifier-]*key`, e.g. `j`, `shift-G`, `ctrl-d`, `f1`, `space`,
//! `ctrl--` (ctrl and minus). Modifiers: ctrl/control, alt/option/meta, shift,
//! super/cmd/command.

use std::collections::{BTreeMap, HashMap};
use std::fmt::{self, Write as _};

use anyhow::{Context as _, bail};
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

/// The user's `[keys.<context>]` tables: action name to key specs.
pub type UserKeys = BTreeMap<String, BTreeMap<String, Vec<String>>>;

/// Where a binding applies.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Context {
    Global,
    /// The search results and the directory browser.
    List,
    /// An open secret.
    Detail,
    /// The command palette and the help popup.
    Picker,
}

impl Context {
    pub const ALL: [Self; 4] = [Self::Global, Self::List, Self::Detail, Self::Picker];

    /// The `[keys.<name>]` table name.
    pub const fn name(self) -> &'static str {
        match self {
            Self::Global => "global",
            Self::List => "list",
            Self::Detail => "detail",
            Self::Picker => "picker",
        }
    }

    /// Where the context applies, for the help popup and the docs.
    pub const fn description(self) -> &'static str {
        match self {
            Self::Global => "everywhere, unless the current context binds the same key",
            Self::List => "the search results and the directory browser",
            Self::Detail => "an open secret",
            Self::Picker => "the command palette (^P) and the help popup (?)",
        }
    }

    pub const fn title(self) -> &'static str {
        match self {
            Self::Global => "Anywhere",
            Self::List => "Results and browser",
            Self::Detail => "Secret",
            Self::Picker => "Palette and help",
        }
    }

    const fn index(self) -> usize {
        self as usize
    }
}

/// Everything a key can do.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Action {
    // global
    Quit,
    Help,
    Log,
    Palette,
    Refresh,
    CopyPath,
    Go,
    CopyCommand,
    CopyUrl,
    OpenBrowser,
    // movement (list, detail, picker)
    Up,
    Down,
    Top,
    Bottom,
    PageUp,
    PageDown,
    // list
    Open,
    Parent,
    Search,
    ToggleBrowse,
    TogglePreview,
    Back,
    // detail
    Reveal,
    RevealAll,
    CopyValue,
    ShowJson,
    ShowYaml,
    CopyEnv,
    BrowseHere,
    PrevVersion,
    NextVersion,
    // picker
    Select,
    Cancel,
}

impl Action {
    /// The snake_case name used in the config file.
    pub const fn name(self) -> &'static str {
        match self {
            Self::Quit => "quit",
            Self::Help => "help",
            Self::Log => "log",
            Self::Palette => "palette",
            Self::Refresh => "refresh",
            Self::CopyPath => "copy_path",
            Self::Go => "go",
            Self::CopyCommand => "copy_command",
            Self::CopyUrl => "copy_url",
            Self::OpenBrowser => "open_browser",
            Self::Up => "up",
            Self::Down => "down",
            Self::Top => "top",
            Self::Bottom => "bottom",
            Self::PageUp => "page_up",
            Self::PageDown => "page_down",
            Self::Open => "open",
            Self::Parent => "parent",
            Self::Search => "search",
            Self::ToggleBrowse => "toggle_browse",
            Self::TogglePreview => "toggle_preview",
            Self::Back => "back",
            Self::Reveal => "reveal",
            Self::RevealAll => "reveal_all",
            Self::CopyValue => "copy_value",
            Self::ShowJson => "show_json",
            Self::ShowYaml => "show_yaml",
            Self::CopyEnv => "copy_env",
            Self::BrowseHere => "browse_here",
            Self::PrevVersion => "prev_version",
            Self::NextVersion => "next_version",
            Self::Select => "select",
            Self::Cancel => "cancel",
        }
    }

    /// What the action does, for the help popup and the docs.
    pub const fn description(self) -> &'static str {
        match self {
            Self::Quit => "quit",
            Self::Help => "show the keys",
            Self::Log => "show the log and the requests sent to Vault",
            Self::Palette => "command palette",
            Self::Refresh => "re-index (and re-read the token from disk)",
            Self::CopyPath => "copy the selected path",
            Self::Go => "go to a pasted path, `vault kv` command or web UI URL",
            Self::CopyCommand => "copy the `vault kv get` (or `list`) command",
            Self::CopyUrl => "copy the Vault web UI URL",
            Self::OpenBrowser => "open in the Vault web UI",
            Self::Up => "move up",
            Self::Down => "move down",
            Self::Top => "go to the top",
            Self::Bottom => "go to the bottom",
            Self::PageUp => "page up",
            Self::PageDown => "page down",
            Self::Open => "open the secret or directory",
            Self::Parent => "parent directory (browser)",
            Self::Search => "edit the search query",
            Self::ToggleBrowse => "switch between search and the browser",
            Self::TogglePreview => "show or hide the preview (versions and metadata, no values)",
            Self::Back => "clear the query (results), back to search (browser)",
            Self::Reveal => "reveal or hide the field",
            Self::RevealAll => "reveal or hide every field",
            Self::CopyValue => {
                "copy the field's value, or the whole JSON/YAML document (the clipboard auto-clears)"
            }
            Self::ShowJson => "show as JSON (again: back to the fields)",
            Self::ShowYaml => "show as YAML (again: back to the fields)",
            Self::CopyEnv => "copy every field as KEY=value lines",
            Self::BrowseHere => "browse the secret's directory",
            Self::PrevVersion => "read the previous version",
            Self::NextVersion => "read the next version",
            Self::Select => "run the command",
            Self::Cancel => "close",
        }
    }

    /// What the action does in `context`, where that differs from the general
    /// [`Self::description`].
    pub const fn description_in(self, context: Context) -> &'static str {
        match (self, context) {
            (Self::Back, Context::Detail) => "back to the fields from JSON/YAML, else to the list",
            _ => self.description(),
        }
    }

    /// Short label for the footer hints.
    pub const fn hint(self) -> &'static str {
        match self {
            Self::Quit => "quit",
            Self::Help => "help",
            Self::Log => "log",
            Self::Palette => "cmds",
            Self::Refresh => "refresh",
            Self::CopyPath => "copy path",
            Self::Go => "go to",
            Self::CopyCommand => "copy cmd",
            Self::CopyUrl => "copy url",
            Self::OpenBrowser => "web ui",
            Self::Up | Self::Down => "move",
            Self::Top => "top",
            Self::Bottom => "bottom",
            Self::PageUp | Self::PageDown => "page",
            Self::Open => "open",
            Self::Parent => "up",
            Self::Search => "search",
            Self::ToggleBrowse => "browse",
            Self::TogglePreview => "preview",
            Self::Back => "back",
            Self::Reveal => "reveal",
            Self::RevealAll => "all",
            Self::CopyValue => "copy",
            Self::ShowJson => "json",
            Self::ShowYaml => "yaml",
            Self::CopyEnv => "env",
            Self::BrowseHere => "browse",
            Self::PrevVersion => "older",
            Self::NextVersion => "newer",
            Self::Select => "run",
            Self::Cancel => "close",
        }
    }
}

/// Default bindings, in the order the help popup and the docs list them.
pub const DEFAULT_BINDINGS: &[(Context, Action, &[&str])] = &[
    (Context::Global, Action::Quit, &["q"]),
    (Context::Global, Action::Help, &["?", "f1"]),
    (Context::Global, Action::Log, &["shift-L"]),
    (Context::Global, Action::Palette, &["ctrl-p"]),
    (Context::Global, Action::Refresh, &["ctrl-r"]),
    (Context::Global, Action::CopyPath, &["y", "ctrl-y"]),
    (Context::Global, Action::Go, &[":"]),
    (Context::Global, Action::CopyCommand, &["shift-C"]),
    (Context::Global, Action::CopyUrl, &["shift-U"]),
    (Context::Global, Action::OpenBrowser, &["o"]),
    (Context::List, Action::Up, &["k", "up", "ctrl-k"]),
    (
        Context::List,
        Action::Down,
        &["j", "down", "ctrl-j", "ctrl-n"],
    ),
    (Context::List, Action::Top, &["g", "home"]),
    (Context::List, Action::Bottom, &["shift-G", "end"]),
    (Context::List, Action::PageUp, &["ctrl-u", "pageup"]),
    (Context::List, Action::PageDown, &["ctrl-d", "pagedown"]),
    (Context::List, Action::Open, &["enter", "l", "right"]),
    (Context::List, Action::Parent, &["backspace", "h", "left"]),
    (Context::List, Action::Search, &["/"]),
    (Context::List, Action::ToggleBrowse, &["tab"]),
    (Context::List, Action::TogglePreview, &["v"]),
    (Context::List, Action::Back, &["esc"]),
    (Context::Detail, Action::Up, &["k", "up"]),
    (Context::Detail, Action::Down, &["j", "down"]),
    (Context::Detail, Action::Top, &["g", "home"]),
    (Context::Detail, Action::Bottom, &["shift-G", "end"]),
    (Context::Detail, Action::PageUp, &["ctrl-u", "pageup"]),
    (Context::Detail, Action::PageDown, &["ctrl-d", "pagedown"]),
    (Context::Detail, Action::Reveal, &["r", "enter", "space"]),
    (Context::Detail, Action::RevealAll, &["a"]),
    (Context::Detail, Action::CopyValue, &["c"]),
    (Context::Detail, Action::ShowJson, &["shift-J"]),
    (Context::Detail, Action::ShowYaml, &["shift-Y"]),
    (Context::Detail, Action::CopyEnv, &["shift-E"]),
    (Context::Detail, Action::BrowseHere, &["b"]),
    (Context::Detail, Action::PrevVersion, &["["]),
    (Context::Detail, Action::NextVersion, &["]"]),
    (
        Context::Detail,
        Action::Back,
        &["esc", "q", "backspace", "h", "left"],
    ),
    (
        Context::Picker,
        Action::Up,
        &["k", "up", "ctrl-k", "ctrl-p"],
    ),
    (
        Context::Picker,
        Action::Down,
        &["j", "down", "ctrl-j", "ctrl-n"],
    ),
    (Context::Picker, Action::Top, &["g", "home"]),
    (Context::Picker, Action::Bottom, &["shift-G", "end"]),
    (Context::Picker, Action::PageUp, &["ctrl-u", "pageup"]),
    (Context::Picker, Action::PageDown, &["ctrl-d", "pagedown"]),
    (Context::Picker, Action::Select, &["enter"]),
    (Context::Picker, Action::Cancel, &["esc", "q"]),
];

/// A normalised key: a crossterm code plus the modifiers that survive normalisation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Key {
    code: KeyCode,
    mods: KeyModifiers,
}

impl Key {
    /// Fold `SHIFT` into the character for character keys, and `BackTab` into
    /// `shift-tab`: whether a terminal reports the shift separately depends on the kitty
    /// keyboard protocol, and a binding must not.
    const fn normalise(code: KeyCode, mods: KeyModifiers) -> Self {
        match code {
            KeyCode::Char(c) if mods.contains(KeyModifiers::SHIFT) => Self {
                code: KeyCode::Char(c.to_ascii_uppercase()),
                mods: mods.difference(KeyModifiers::SHIFT),
            },
            KeyCode::BackTab => Self {
                code: KeyCode::Tab,
                mods: mods.union(KeyModifiers::SHIFT),
            },
            _ => Self { code, mods },
        }
    }

    pub const fn from_event(event: KeyEvent) -> Self {
        Self::normalise(event.code, event.modifiers)
    }

    /// A key that types a character in a text field: a character without ctrl, alt or
    /// super. Text entry keeps these for itself.
    pub fn is_text(self) -> bool {
        matches!(self.code, KeyCode::Char(_))
            && !self
                .mods
                .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT | KeyModifiers::SUPER)
    }

    /// Render back to the config grammar.
    pub fn to_spec(self) -> String {
        let mut out = String::new();
        for (flag, name) in [
            (KeyModifiers::CONTROL, "ctrl"),
            (KeyModifiers::ALT, "alt"),
            (KeyModifiers::SUPER, "super"),
            (KeyModifiers::SHIFT, "shift"),
        ] {
            if self.mods.contains(flag) {
                out.push_str(name);
                out.push('-');
            }
        }
        match self.code {
            KeyCode::Char(' ') => out.push_str("space"),
            KeyCode::Char(c) => out.push(c),
            KeyCode::F(n) => _ = write!(out, "f{n}"),
            other => out.push_str(named_key_name(other).unwrap_or("?")),
        }
        out
    }

    /// Compact form for the footer and the help popup: `^U`, `⏎`, `⇥`, `PgDn`.
    pub fn short(self) -> String {
        let mut out = String::new();
        if self.mods.contains(KeyModifiers::CONTROL) {
            out.push('^');
        }
        if self.mods.contains(KeyModifiers::ALT) {
            out.push('⌥');
        }
        if self.mods.contains(KeyModifiers::SUPER) {
            out.push('⌘');
        }
        if self.mods.contains(KeyModifiers::SHIFT) {
            out.push('⇧');
        }
        match self.code {
            KeyCode::Char(' ') => out.push_str("space"),
            KeyCode::Char(c) if self.mods.contains(KeyModifiers::CONTROL) => {
                out.push(c.to_ascii_uppercase());
            }
            KeyCode::Char(c) => out.push(c),
            KeyCode::F(n) => _ = write!(out, "F{n}"),
            KeyCode::Enter => out.push('⏎'),
            KeyCode::Tab | KeyCode::BackTab => out.push('⇥'),
            KeyCode::Backspace => out.push('⌫'),
            KeyCode::Up => out.push('↑'),
            KeyCode::Down => out.push('↓'),
            KeyCode::Left => out.push('←'),
            KeyCode::Right => out.push('→'),
            KeyCode::PageUp => out.push_str("PgUp"),
            KeyCode::PageDown => out.push_str("PgDn"),
            KeyCode::Home => out.push_str("Home"),
            KeyCode::End => out.push_str("End"),
            other => out.push_str(named_key_name(other).unwrap_or("?")),
        }
        out
    }
}

impl fmt::Display for Key {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.to_spec())
    }
}

fn named_key(name: &str) -> Option<KeyCode> {
    Some(match name {
        "enter" => KeyCode::Enter,
        "esc" => KeyCode::Esc,
        "tab" => KeyCode::Tab,
        "backspace" => KeyCode::Backspace,
        "space" => KeyCode::Char(' '),
        "up" => KeyCode::Up,
        "down" => KeyCode::Down,
        "left" => KeyCode::Left,
        "right" => KeyCode::Right,
        "home" => KeyCode::Home,
        "end" => KeyCode::End,
        "pagedown" => KeyCode::PageDown,
        "pageup" => KeyCode::PageUp,
        "insert" => KeyCode::Insert,
        "delete" => KeyCode::Delete,
        _ => return None,
    })
}

const fn named_key_name(code: KeyCode) -> Option<&'static str> {
    Some(match code {
        KeyCode::Enter => "enter",
        KeyCode::Esc => "esc",
        KeyCode::Tab | KeyCode::BackTab => "tab",
        KeyCode::Backspace => "backspace",
        KeyCode::Up => "up",
        KeyCode::Down => "down",
        KeyCode::Left => "left",
        KeyCode::Right => "right",
        KeyCode::Home => "home",
        KeyCode::End => "end",
        KeyCode::PageDown => "pagedown",
        KeyCode::PageUp => "pageup",
        KeyCode::Insert => "insert",
        KeyCode::Delete => "delete",
        _ => return None,
    })
}

/// Parse one key specification: `[modifier-]*key`.
pub fn parse_key(spec: &str) -> anyhow::Result<Key> {
    if spec.is_empty() {
        bail!("empty key specification");
    }
    // '-' is both the separator and a bindable key: a spec ending in '-' means the minus
    // key (`-`, `ctrl--`), which a naive split leaves as an empty last part.
    let parts: Vec<&str> = spec.split('-').collect();
    let (last, modifiers) = match parts.split_last() {
        Some((&"", rest)) => ("-", rest),
        Some((last, rest)) => (*last, rest),
        None => bail!("empty key specification"),
    };
    let mut mods = KeyModifiers::empty();
    for part in modifiers.iter().filter(|p| !p.is_empty()) {
        mods |= match part.to_ascii_lowercase().as_str() {
            "ctrl" | "control" => KeyModifiers::CONTROL,
            "alt" | "option" | "meta" => KeyModifiers::ALT,
            "shift" => KeyModifiers::SHIFT,
            "super" | "cmd" | "command" => KeyModifiers::SUPER,
            other => {
                bail!("`{spec}`: unknown modifier `{other}`; expected ctrl, alt, shift or super")
            }
        };
    }
    let lower = last.to_ascii_lowercase();
    let code = if let Some(code) = named_key(&lower) {
        code
    } else if let Some(rest) = lower.strip_prefix('f')
        && let Ok(n) = rest.parse::<u8>()
        && (1..=12).contains(&n)
    {
        KeyCode::F(n)
    } else {
        let mut chars = last.chars();
        match (chars.next(), chars.next()) {
            (Some(c), None) => KeyCode::Char(c),
            _ => bail!("`{spec}`: `{last}` is not a single character or a known key name"),
        }
    };
    Ok(Key::normalise(code, mods))
}

/// A resolved keymap, queryable in both directions so the help popup is generated from
/// the same data dispatch uses and cannot lie about a rebinding.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Keymap {
    by_key: [HashMap<Key, Action>; Context::ALL.len()],
    by_action: BTreeMap<(Context, Action), Vec<Key>>,
}

impl Keymap {
    /// The action for `key` in `context`, falling back to the global bindings.
    pub fn action_for(&self, context: Context, key: KeyEvent) -> Option<Action> {
        self.lookup(context, Key::from_event(key))
    }

    /// Like [`Self::action_for`], for a text field: printable keys are text, so only
    /// bindings on other keys apply.
    pub fn action_in_text(&self, context: Context, key: KeyEvent) -> Option<Action> {
        let key = Key::from_event(key);
        if key.is_text() {
            return None;
        }
        self.lookup(context, key)
    }

    fn lookup(&self, context: Context, key: Key) -> Option<Action> {
        self.by_key[context.index()]
            .get(&key)
            .or_else(|| self.by_key[Context::Global.index()].get(&key))
            .copied()
    }

    /// The keys bound to an action in a context (empty when unbound).
    pub fn keys_for(&self, context: Context, action: Action) -> &[Key] {
        self.by_action
            .get(&(context, action))
            .map_or(&[], Vec::as_slice)
    }

    /// The first key of an action, in the compact form, for the footer.
    pub fn first_key(&self, context: Context, action: Action) -> Option<String> {
        self.keys_for(context, action).first().map(|k| k.short())
    }

    /// Every bound `(action, keys)` of a context, in declaration order, for help.
    pub fn bindings(&self, context: Context) -> Vec<(Action, &[Key])> {
        DEFAULT_BINDINGS
            .iter()
            .filter(|(c, _, _)| *c == context)
            .map(|(_, a, _)| (*a, self.keys_for(context, *a)))
            .filter(|(_, keys)| !keys.is_empty())
            .collect()
    }

    /// Every action and its keys, unbound ones included, as `[keys.*]` tables to copy
    /// into the config.
    pub fn listing(&self) -> String {
        let mut out = String::new();
        for context in Context::ALL {
            if !out.is_empty() {
                out.push('\n');
            }
            let _ = writeln!(out, "[keys.{}]", context.name());
            for (_, action, _) in DEFAULT_BINDINGS.iter().filter(|(c, _, _)| *c == context) {
                let keys: Vec<String> = self
                    .keys_for(context, *action)
                    .iter()
                    // A JSON string is a valid TOML basic string.
                    .map(|k| serde_json::Value::String(k.to_spec()).to_string())
                    .collect();
                let _ = writeln!(
                    out,
                    "{} = [{}]  # {}",
                    action.name(),
                    keys.join(", "),
                    action.description_in(context)
                );
            }
        }
        out
    }
}

impl Default for Keymap {
    fn default() -> Self {
        // The defaults are covered by a test, so this cannot fail at runtime.
        resolve(&UserKeys::new()).unwrap_or_else(|_| Self {
            by_key: Default::default(),
            by_action: BTreeMap::new(),
        })
    }
}

/// Merge the user's `[keys.*]` tables over the defaults and validate the result.
///
/// A user entry replaces every default key of that action in that context; `[]` unbinds
/// it. Unknown contexts or action names, bad key specs and a key bound to two actions in
/// one context are errors.
pub fn resolve(user: &UserKeys) -> anyhow::Result<Keymap> {
    let mut by_action: BTreeMap<(Context, Action), Vec<Key>> = BTreeMap::new();
    for (context, action, specs) in DEFAULT_BINDINGS {
        let keys = specs
            .iter()
            .map(|s| parse_key(s))
            .collect::<anyhow::Result<_>>()?;
        by_action.insert((*context, *action), keys);
    }

    for (table, entries) in user {
        let context = Context::ALL
            .into_iter()
            .find(|c| c.name() == table)
            .with_context(|| {
                let names: Vec<_> = Context::ALL.iter().map(|c| c.name()).collect();
                format!(
                    "unknown table [keys.{table}]; expected one of: {}",
                    names.join(", ")
                )
            })?;
        for (name, specs) in entries {
            let action = DEFAULT_BINDINGS
                .iter()
                .find(|(c, a, _)| *c == context && a.name() == name)
                .map(|(_, a, _)| *a)
                .with_context(|| {
                    let names: Vec<_> = DEFAULT_BINDINGS
                        .iter()
                        .filter(|(c, _, _)| *c == context)
                        .map(|(_, a, _)| a.name())
                        .collect();
                    format!(
                        "keys.{table}.{name}: unknown action; [keys.{table}] has: {}",
                        names.join(", ")
                    )
                })?;
            let keys = specs
                .iter()
                .map(|s| parse_key(s).with_context(|| format!("keys.{table}.{name}")))
                .collect::<anyhow::Result<_>>()?;
            by_action.insert((context, action), keys);
        }
    }

    let mut by_key: [HashMap<Key, Action>; Context::ALL.len()] = Default::default();
    for ((context, action), keys) in &by_action {
        for key in keys {
            if let Some(other) = by_key[context.index()].insert(*key, *action)
                && other != *action
            {
                bail!(
                    "`{key}` is bound to both {} and {} in [keys.{}]",
                    other.name(),
                    action.name(),
                    context.name()
                );
            }
        }
    }
    Ok(Keymap { by_key, by_action })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn press(code: KeyCode, mods: KeyModifiers) -> KeyEvent {
        KeyEvent::new(code, mods)
    }

    /// A key a screen binds that is also a global key is silently stolen from the
    /// global action there (`Y` once was both "copy the command" and "show as YAML").
    /// The overlaps below are deliberate; any other one fails, so a new default key
    /// cannot shadow a global one by accident.
    #[test]
    fn no_screen_key_shadows_a_global_key_by_accident() {
        const INTENDED: &[(Context, Action, Action)] = &[
            // `q` quits from a list but goes back from a secret and closes a popup.
            (Context::Detail, Action::Back, Action::Quit),
            (Context::Picker, Action::Cancel, Action::Quit),
            // `ctrl-p` is the palette, and moves up inside the palette itself.
            (Context::Picker, Action::Up, Action::Palette),
        ];
        let mut shadows = Vec::new();
        for (context, action, keys) in DEFAULT_BINDINGS {
            if *context == Context::Global {
                continue;
            }
            for key in keys.iter().map(|k| parse_key(k).unwrap()) {
                for (g_context, g_action, g_keys) in DEFAULT_BINDINGS {
                    let taken = *g_context == Context::Global
                        && g_keys.iter().any(|g| parse_key(g).unwrap() == key);
                    if taken && !INTENDED.contains(&(*context, *action, *g_action)) {
                        shadows.push(format!(
                            "{} in {:?} ({action:?}) shadows the global {g_action:?}",
                            key.short(),
                            context,
                        ));
                    }
                }
            }
        }
        assert!(
            shadows.is_empty(),
            "unintended shadowing:\n{}",
            shadows.join("\n")
        );
    }

    #[test]
    fn listing_round_trips() {
        let user: UserKeys = BTreeMap::from([(
            "list".to_owned(),
            BTreeMap::from([
                (
                    "down".to_owned(),
                    vec!["ctrl-e".to_owned(), "\"".to_owned()],
                ),
                ("top".to_owned(), vec![]),
            ]),
        )]);
        let keymap = resolve(&user).unwrap();
        let listing = keymap.listing();
        assert!(listing.contains("top = []"), "{listing}");
        let parsed: BTreeMap<String, UserKeys> = toml::from_str(&listing).unwrap();
        assert_eq!(resolve(&parsed["keys"]).unwrap(), keymap);
    }

    #[test]
    fn defaults_are_valid() {
        let user = UserKeys::new();
        resolve(&user).expect("default bindings must resolve");
    }

    #[test]
    fn context_first_then_global() {
        let km = Keymap::default();
        let q = press(KeyCode::Char('q'), KeyModifiers::NONE);
        assert_eq!(km.action_for(Context::List, q), Some(Action::Quit));
        assert_eq!(km.action_for(Context::Detail, q), Some(Action::Back));
        assert_eq!(km.action_for(Context::Picker, q), Some(Action::Cancel));
    }

    #[test]
    fn shift_is_folded_into_characters() {
        let km = Keymap::default();
        for mods in [KeyModifiers::NONE, KeyModifiers::SHIFT] {
            assert_eq!(
                km.action_for(Context::List, press(KeyCode::Char('G'), mods)),
                Some(Action::Bottom)
            );
        }
    }

    #[test]
    fn text_fields_keep_printable_keys() {
        let km = Keymap::default();
        let j = press(KeyCode::Char('j'), KeyModifiers::NONE);
        assert_eq!(km.action_in_text(Context::List, j), None);
        let ctrl_j = press(KeyCode::Char('j'), KeyModifiers::CONTROL);
        assert_eq!(km.action_in_text(Context::List, ctrl_j), Some(Action::Down));
    }

    #[test]
    fn user_entry_replaces_defaults() {
        let user = UserKeys::from([(
            "list".to_owned(),
            BTreeMap::from([("down".to_owned(), vec!["ctrl-e".to_owned()])]),
        )]);
        let km = resolve(&user).unwrap();
        let j = press(KeyCode::Char('j'), KeyModifiers::NONE);
        assert_eq!(km.action_for(Context::List, j), None);
        let e = press(KeyCode::Char('e'), KeyModifiers::CONTROL);
        assert_eq!(km.action_for(Context::List, e), Some(Action::Down));
    }

    #[test]
    fn errors_name_the_problem() {
        let bad = |table: &str, action: &str, key: &str| {
            let user = UserKeys::from([(
                table.to_owned(),
                BTreeMap::from([(action.to_owned(), vec![key.to_owned()])]),
            )]);
            resolve(&user).unwrap_err().to_string()
        };
        assert!(bad("nope", "up", "k").contains("unknown table"));
        assert!(bad("list", "reveal", "k").contains("unknown action"));
        assert!(bad("list", "up", "j").contains("bound to both"));
        let spec = format!("{:#}", {
            let user = UserKeys::from([(
                "list".to_owned(),
                BTreeMap::from([("up".to_owned(), vec!["hyper-k".to_owned()])]),
            )]);
            resolve(&user).unwrap_err()
        });
        assert!(spec.contains("unknown modifier"), "{spec}");
    }

    #[test]
    fn spec_round_trip_and_short_form() {
        for spec in [
            "j",
            "G",
            "ctrl-d",
            "f1",
            "space",
            "ctrl--",
            "shift-tab",
            "pagedown",
        ] {
            assert_eq!(parse_key(spec).unwrap().to_spec(), spec);
        }
        assert_eq!(parse_key("ctrl-u").unwrap().short(), "^U");
        assert_eq!(parse_key("enter").unwrap().short(), "⏎");
        assert_eq!(parse_key("shift-G").unwrap().short(), "G");
    }
}
