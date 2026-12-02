//! Line editing shared by the text fields: the search query, the palette filter and
//! the `:` prompt.
//!
//! The keys are readline's, minus the ones the lists already use while typing
//! (`ctrl-k`, `ctrl-n`, `ctrl-p`, `ctrl-d`…), and are not remappable: a text field
//! must keep working whatever the keymap says.

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
pub use tui_input::Input;
use tui_input::InputRequest;

use crate::keymap::Key;

/// What a key did to a text field.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Edit {
    /// Not an editing key: the caller may give it to the keymap.
    Ignored,
    /// An editing key that left the text as it was (a caret move, or a delete with
    /// nothing to delete).
    Kept,
    /// The text changed.
    Changed,
}

/// Apply an editing key to `input`.
pub fn edit(input: &mut Input, key: KeyEvent) -> Edit {
    use InputRequest::*;
    let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
    let alt = key.modifiers.contains(KeyModifiers::ALT);
    let request = match key.code {
        KeyCode::Char(c) if Key::from_event(key).is_text() => InsertChar(c),
        KeyCode::Char('w') if ctrl => return delete_prev_segment(input),
        KeyCode::Backspace if alt || ctrl => return delete_prev_segment(input),
        KeyCode::Char('u') if ctrl => DeleteLine,
        KeyCode::Char('a') if ctrl => GoToStart,
        KeyCode::Char('e') if ctrl => GoToEnd,
        KeyCode::Char('b') if ctrl => GoToPrevChar,
        KeyCode::Char('f') if ctrl => GoToNextChar,
        KeyCode::Char('h') if ctrl => DeletePrevChar,
        KeyCode::Char('b') if alt => GoToPrevWord,
        KeyCode::Char('f') if alt => GoToNextWord,
        KeyCode::Char('d') if alt => DeleteNextWord,
        KeyCode::Left if ctrl || alt => GoToPrevWord,
        KeyCode::Right if ctrl || alt => GoToNextWord,
        KeyCode::Left => GoToPrevChar,
        KeyCode::Right => GoToNextChar,
        KeyCode::Home => GoToStart,
        KeyCode::End => GoToEnd,
        KeyCode::Backspace => DeletePrevChar,
        KeyCode::Delete => DeleteNextChar,
        _ => return Edit::Ignored,
    };
    match input.handle(request) {
        Some(changed) if changed.value => Edit::Changed,
        _ => Edit::Kept,
    }
}

/// Insert `text` at the caret, as a paste does.
pub fn insert(input: &mut Input, text: &str) {
    for c in text.chars() {
        input.handle(InputRequest::InsertChar(c));
    }
}

/// `ctrl-w`: delete back to the previous space or `/`, so a path loses one segment at
/// a time (readline's word boundary would also stop at `-` and `_`).
fn delete_prev_segment(input: &mut Input) -> Edit {
    let value = input.value();
    let caret = value
        .char_indices()
        .nth(input.cursor())
        .map_or(value.len(), |(i, _)| i);
    let (before, after) = value.split_at(caret);
    // Skip separators right before the caret first, or `secret/app/` would never shrink.
    let cut = before
        .trim_end_matches([' ', '/'])
        .rfind([' ', '/'])
        .map_or(0, |i| i + 1);
    if cut == caret {
        return Edit::Kept;
    }
    let kept = &before[..cut];
    let cursor = kept.chars().count();
    *input = Input::new(format!("{kept}{after}")).with_cursor(cursor);
    Edit::Changed
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(code: KeyCode, mods: KeyModifiers) -> KeyEvent {
        KeyEvent::new(code, mods)
    }

    fn plain(code: KeyCode) -> KeyEvent {
        key(code, KeyModifiers::NONE)
    }

    fn ctrl(c: char) -> KeyEvent {
        key(KeyCode::Char(c), KeyModifiers::CONTROL)
    }

    fn alt(c: char) -> KeyEvent {
        key(KeyCode::Char(c), KeyModifiers::ALT)
    }

    /// The value with `|` at the caret.
    fn shown(input: &Input) -> String {
        let mut s: Vec<char> = input.value().chars().collect();
        s.insert(input.cursor(), '|');
        s.into_iter().collect()
    }

    #[test]
    fn typing_inserts_at_the_caret() {
        let mut input = Input::from("ac");
        assert_eq!(edit(&mut input, plain(KeyCode::Left)), Edit::Kept);
        assert_eq!(edit(&mut input, plain(KeyCode::Char('b'))), Edit::Changed);
        assert_eq!(shown(&input), "ab|c");
    }

    #[test]
    fn caret_moves_to_the_ends() {
        let mut input = Input::from("secret/app");
        edit(&mut input, ctrl('a'));
        assert_eq!(shown(&input), "|secret/app");
        edit(&mut input, ctrl('e'));
        assert_eq!(shown(&input), "secret/app|");
        edit(&mut input, plain(KeyCode::Home));
        assert_eq!(input.cursor(), 0);
        edit(&mut input, plain(KeyCode::End));
        assert_eq!(input.cursor(), 10);
    }

    #[test]
    fn caret_moves_by_character_and_word() {
        let mut input = Input::from("stripe api key");
        edit(&mut input, ctrl('b'));
        assert_eq!(shown(&input), "stripe api ke|y");
        edit(&mut input, ctrl('f'));
        assert_eq!(shown(&input), "stripe api key|");
        edit(&mut input, alt('b'));
        assert_eq!(shown(&input), "stripe api |key");
        edit(&mut input, key(KeyCode::Left, KeyModifiers::CONTROL));
        assert_eq!(shown(&input), "stripe |api key");
        edit(&mut input, alt('f'));
        assert!(input.cursor() > 7);
    }

    #[test]
    fn caret_stops_at_the_ends_without_falling_through() {
        let mut input = Input::from("ab");
        assert_eq!(edit(&mut input, plain(KeyCode::Right)), Edit::Kept);
        edit(&mut input, ctrl('a'));
        assert_eq!(
            edit(&mut input, plain(KeyCode::Left)),
            Edit::Kept,
            "left at the start must not reach the keymap's `parent`"
        );
        assert_eq!(edit(&mut input, plain(KeyCode::Backspace)), Edit::Kept);
    }

    #[test]
    fn deletes_on_either_side_of_the_caret() {
        let mut input = Input::from("abcd");
        edit(&mut input, plain(KeyCode::Left));
        edit(&mut input, plain(KeyCode::Left));
        edit(&mut input, plain(KeyCode::Backspace));
        assert_eq!(shown(&input), "a|cd");
        edit(&mut input, plain(KeyCode::Delete));
        assert_eq!(shown(&input), "a|d");
        edit(&mut input, ctrl('h'));
        assert_eq!(shown(&input), "|d");
    }

    #[test]
    fn alt_d_deletes_the_next_word() {
        let mut input = Input::from("stripe api");
        edit(&mut input, ctrl('a'));
        assert_eq!(edit(&mut input, alt('d')), Edit::Changed);
        assert!(!input.value().starts_with("stripe"));
    }

    #[test]
    fn ctrl_w_cuts_one_path_segment_before_the_caret() {
        let mut input = Input::from("secret/app/db-main");
        assert_eq!(edit(&mut input, ctrl('w')), Edit::Changed);
        assert_eq!(shown(&input), "secret/app/|");
        edit(&mut input, ctrl('w'));
        assert_eq!(shown(&input), "secret/|");
        edit(&mut input, ctrl('w'));
        assert_eq!(shown(&input), "|");
        assert_eq!(edit(&mut input, ctrl('w')), Edit::Kept);
    }

    #[test]
    fn ctrl_w_keeps_the_text_after_the_caret() {
        let mut input = Input::from("kv/stripe api");
        for _ in 0..4 {
            edit(&mut input, plain(KeyCode::Left));
        }
        edit(&mut input, key(KeyCode::Backspace, KeyModifiers::ALT));
        assert_eq!(shown(&input), "kv/| api");
    }

    #[test]
    fn ctrl_u_clears() {
        let mut input = Input::from("stripe");
        edit(&mut input, plain(KeyCode::Left));
        assert_eq!(edit(&mut input, ctrl('u')), Edit::Changed);
        assert_eq!(shown(&input), "|");
    }

    #[test]
    fn multibyte_text_edits_by_character() {
        let mut input = Input::from("clé/été");
        edit(&mut input, ctrl('w'));
        assert_eq!(shown(&input), "clé/|");
        edit(&mut input, plain(KeyCode::Left));
        edit(&mut input, plain(KeyCode::Backspace));
        assert_eq!(shown(&input), "cl|/");
    }

    #[test]
    fn paste_inserts_at_the_caret() {
        let mut input = Input::from("secret/db");
        for _ in 0..2 {
            edit(&mut input, plain(KeyCode::Left));
        }
        insert(&mut input, "app/");
        assert_eq!(shown(&input), "secret/app/|db");
    }

    #[test]
    fn other_keys_are_left_to_the_caller() {
        let mut input = Input::from("x");
        for event in [
            ctrl('k'),
            ctrl('n'),
            ctrl('p'),
            ctrl('d'),
            plain(KeyCode::Up),
            plain(KeyCode::Enter),
            plain(KeyCode::Esc),
            plain(KeyCode::Tab),
        ] {
            assert_eq!(edit(&mut input, event), Edit::Ignored, "{event:?}");
        }
        assert_eq!(input.value(), "x");
    }
}
