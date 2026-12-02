//! Making Vault-provided text safe to print on a terminal. The TUI drops control
//! characters when it draws, but `vlt ls`, `vlt open` and `vlt check` write plain
//! text, where a key name holding `ESC ] 52 ; c ; <base64> BEL` would set the
//! clipboard and other sequences would retitle or redraw the screen.

use std::borrow::Cow;

/// `s` with every control character (`char::is_control`: C0, DEL and the C1 range,
/// which includes the one-byte CSI) written as its Rust escape, such as `\u{1b}`
/// or `\n`. Text without one comes back borrowed and byte-identical.
pub fn control_chars(s: &str) -> Cow<'_, str> {
    if !s.contains(char::is_control) {
        return Cow::Borrowed(s);
    }
    let mut out = String::with_capacity(s.len() + 8);
    for c in s.chars() {
        if c.is_control() {
            out.extend(c.escape_debug());
        } else {
            out.push(c);
        }
    }
    Cow::Owned(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plain_text_is_borrowed_and_unchanged() {
        let out = control_chars("secret/apps/dev/db");
        assert!(matches!(out, Cow::Borrowed(_)));
        assert_eq!(out, "secret/apps/dev/db");
    }

    #[test]
    fn non_ascii_text_is_unchanged() {
        let path = "secret/café/日本語/🔑";
        let out = control_chars(path);
        assert!(matches!(out, Cow::Borrowed(_)));
        assert_eq!(out, path);
    }

    #[test]
    fn osc_52_clipboard_sequence_is_defanged() {
        let out = control_chars("secret/\u{1b}]52;c;Zm9v\u{7}x");
        assert_eq!(out, "secret/\\u{1b}]52;c;Zm9v\\u{7}x");
        assert!(!out.contains(char::is_control));
    }

    #[test]
    fn other_control_characters_are_escaped() {
        let out = control_chars("a\nb\tc\rd\u{7f}e\u{9b}f");
        assert_eq!(out, "a\\nb\\tc\\rd\\u{7f}e\\u{9b}f");
        assert!(!out.contains(char::is_control));
    }
}
