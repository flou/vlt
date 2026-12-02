//! The help popup and the log panel: both scroll with movement keys and close on any other.

use crossterm::event::KeyEvent;

use super::App;
use crate::keymap::{Action as KeyAction, Context};

/// The log panel's scroll position.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LogPanel {
    pub scroll: usize,
    /// Stay on the newest line as lines arrive.
    pub follow: bool,
}

impl App {
    /// Movement scrolls the help; any other key closes it, and does nothing else.
    pub(super) fn on_help_key(&mut self, key: KeyEvent) {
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

    pub(super) fn open_log(&mut self) {
        self.log_panel = Some(LogPanel {
            scroll: 0,
            follow: true,
        });
    }

    /// Movement scrolls the log panel, the bottom follows new lines again; any other key
    /// closes it, and does nothing else.
    pub(super) fn on_log_key(&mut self, key: KeyEvent) {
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
}

#[cfg(test)]
mod tests {
    use crate::app::test_support::*;
    use crossterm::event::KeyCode;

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
}
