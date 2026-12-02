//! The command palette: its items, its filter and the commands it runs.

use crossterm::event::KeyEvent;

use super::{App, Cursor, DetailState, Effect, Mode};
use crate::input::{self, Edit, Input};
use crate::keymap::{Action as KeyAction, Context};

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

impl PaletteCmd {
    /// The key binding that does the same, for the palette to show beside the label.
    /// `None` when no key does exactly this on the current screen.
    pub fn binding(self, mode: Mode) -> Option<(Context, KeyAction)> {
        Some(match self {
            Self::Open => (Context::List, KeyAction::Open),
            Self::BrowseHere if mode == Mode::Detail => (Context::Detail, KeyAction::BrowseHere),
            Self::BrowseHere => return None,
            Self::CopyPath => (Context::Global, KeyAction::CopyPath),
            Self::Refresh => (Context::Global, KeyAction::Refresh),
            Self::Go => (Context::Global, KeyAction::Go),
            Self::Help => (Context::Global, KeyAction::Help),
            Self::Quit => (Context::Global, KeyAction::Quit),
            Self::SwitchProfile(_) => return None,
            Self::Key(action) => {
                let context = match action {
                    KeyAction::ShowJson | KeyAction::ShowYaml | KeyAction::CopyEnv => {
                        Context::Detail
                    }
                    _ => Context::Global,
                };
                (context, action)
            }
        })
    }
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

impl App {
    pub(super) fn open_palette(&mut self) {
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

    pub(super) fn filter_palette(&mut self, palette: &mut Palette) {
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
    pub(super) fn on_palette_key(&mut self, key: KeyEvent) -> Vec<Effect> {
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::test_support::*;
    use crate::worker::Command;
    use crossterm::event::KeyCode;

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
}
