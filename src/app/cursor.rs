//! A list's cursor and scroll offset, and the movement keys that drive them.

use crate::keymap::Action as KeyAction;

/// Rows of context kept visible around the cursor while scrolling a list (as in tkt).
pub const SCROLL_MARGIN: usize = 2;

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

    pub(super) fn go(&mut self, target: Option<usize>, len: usize, viewport: usize) {
        let drawn = self.offset(len, viewport);
        self.selected = target;
        self.scroll = scroll_to_keep(drawn, target.unwrap_or(0), len, viewport);
    }

    /// Apply a movement action; `false` when `action` is not one.
    pub(super) fn movement(&mut self, action: KeyAction, len: usize, viewport: usize) -> bool {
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

/// The first visible line of a scrolled view after a movement `action`, or `None` when
/// `action` is not a movement. `at` is where the view starts now, `page` how many lines
/// it shows and `max` the last line it may start at; paging and stepping down stop there.
pub(super) fn scrolled(action: KeyAction, at: usize, page: usize, max: usize) -> Option<usize> {
    Some(match action {
        KeyAction::Up => at.saturating_sub(1),
        KeyAction::Down => (at + 1).min(max),
        KeyAction::PageUp => at.saturating_sub(page),
        KeyAction::PageDown => (at + page).min(max),
        KeyAction::Top => 0,
        KeyAction::Bottom => max,
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scrolled_clamps_to_the_ends_and_ignores_other_actions() {
        // Ten lines of which four show: the view may start at 0..=6.
        let (page, max) = (4, 6);
        assert_eq!(scrolled(KeyAction::Up, 0, page, max), Some(0));
        assert_eq!(scrolled(KeyAction::Down, 6, page, max), Some(6));
        assert_eq!(scrolled(KeyAction::Down, 2, page, max), Some(3));
        assert_eq!(scrolled(KeyAction::PageUp, 2, page, max), Some(0));
        assert_eq!(scrolled(KeyAction::PageDown, 5, page, max), Some(6));
        assert_eq!(scrolled(KeyAction::Top, 5, page, max), Some(0));
        assert_eq!(scrolled(KeyAction::Bottom, 1, page, max), Some(6));
        assert_eq!(scrolled(KeyAction::Quit, 3, page, max), None);
    }
}
