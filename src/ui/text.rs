use std::time::Duration;

use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;
use unicode_width::UnicodeWidthChar;

use super::{DIM, match_style};
use crate::input::Input;

/// `path` with the home directory written `~`.
pub fn tilde(path: &std::path::Path) -> String {
    std::env::var_os("HOME")
        .and_then(|home| path.strip_prefix(home).ok())
        .map_or_else(
            || path.display().to_string(),
            |rest| format!("~/{}", rest.display()),
        )
}

pub fn ago(d: Duration) -> String {
    match d.as_secs() {
        0..10 => "just now".into(),
        s @ 10..60 => format!("{s}s ago"),
        s @ 60..3600 => format!("{}m ago", s / 60),
        s @ 3600..86400 => format!("{}h ago", s / 3600),
        s => format!("{}d ago", s / 86400),
    }
}

/// Compact duration for token TTLs: `3d`, `11h`, `45m`, `30s`.
pub fn duration(d: Duration) -> String {
    match d.as_secs() {
        s @ 0..60 => format!("{s}s"),
        s @ 60..3600 => format!("{}m", s / 60),
        s @ 3600..86400 => format!("{}h{:02}m", s / 3600, (s % 3600) / 60),
        s => format!("{}d", s / 86400),
    }
}

/// Draws a one-line text field in `area`, scrolled sideways so the caret stays in
/// view; returns where the terminal cursor goes.
pub fn field(f: &mut Frame, area: Rect, input: &Input) -> (u16, u16) {
    // Keep a column free past the text so the caret fits at the end.
    let scroll = input.visual_scroll(usize::from(area.width.saturating_sub(1)));
    f.render_widget(
        Paragraph::new(input.value()).scroll((0, scroll as u16)),
        area,
    );
    let x = area.x + (input.visual_cursor() - scroll) as u16;
    (x.min(area.right().saturating_sub(1)), area.y)
}

/// Terminal columns taken by one char (control characters count as zero).
fn char_width(c: char) -> usize {
    UnicodeWidthChar::width(c).unwrap_or(0)
}

/// Terminal columns taken by `s`.
pub fn width(s: &str) -> usize {
    s.chars().map(char_width).sum()
}

/// A full path with the directory part dimmed, the leaf bold and matched
/// characters highlighted. Truncated from the left to fit `width`.
pub fn path_line(path: &str, matched: &[u32], width: usize) -> Line<'static> {
    let chars: Vec<char> = path.chars().collect();
    let leaf_start = chars.iter().rposition(|&c| c == '/').map_or(0, |i| i + 1);
    // Columns, not chars: CJK and emoji take two, and ratatui clips on the right,
    // so a miscount would hide the leaf instead of the prefix.
    let total: usize = chars.iter().map(|&c| char_width(c)).sum();
    let mut skip = 0;
    if total > width && width > 1 {
        let mut remaining = total;
        while remaining > width - 1 && skip < chars.len() {
            remaining -= char_width(chars[skip]);
            skip += 1;
        }
    }

    let style_at = |i: usize| {
        if matched.binary_search(&(i as u32)).is_ok() {
            match_style()
        } else if i >= leaf_start {
            Style::new().add_modifier(Modifier::BOLD)
        } else {
            DIM
        }
    };

    let mut spans = Vec::new();
    if skip > 0 {
        spans.push(Span::styled("…", DIM));
    }
    let mut run = String::new();
    let mut run_style = None;
    for (i, &c) in chars.iter().enumerate().skip(skip) {
        let style = style_at(i);
        if run_style.is_some_and(|s| s != style) {
            spans.push(Span::styled(std::mem::take(&mut run), run_style.unwrap()));
        }
        run_style = Some(style);
        run.push(c);
    }
    if let Some(style) = run_style {
        spans.push(Span::styled(run, style));
    }
    Line::from(spans)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ago_and_duration_buckets() {
        assert_eq!(ago(Duration::from_secs(3)), "just now");
        assert_eq!(ago(Duration::from_secs(150)), "2m ago");
        assert_eq!(ago(Duration::from_secs(7200)), "2h ago");
        assert_eq!(duration(Duration::from_secs(3 * 3600 + 5 * 60)), "3h05m");
    }

    #[test]
    fn path_line_truncates_from_the_left() {
        let line = path_line("secrets/a/b/leaf", &[], 8);
        let text: String = line.spans.iter().map(|s| s.content.as_ref()).collect();
        assert_eq!(text, "…/b/leaf");
        assert_eq!(line.width(), 8);
    }

    #[test]
    fn path_line_truncates_wide_chars_by_columns() {
        // 8 columns of text in 8 chars is fine; the same chars as CJK are 16.
        let line = path_line("秘密/設定/ab/leaf", &[], 10);
        let text: String = line.spans.iter().map(|s| s.content.as_ref()).collect();
        assert!(text.ends_with("/leaf"), "{text}");
        assert!(line.width() <= 10, "{} wide: {text}", line.width());
    }

    #[test]
    fn path_line_keeps_highlights_aligned_after_wide_skip() {
        // "日本/ab": skipping the wide prefix must not shift the match on `b` (index 4).
        let line = path_line("日本語/ab", &[5], 6);
        let styled: Vec<(&str, bool)> = line
            .spans
            .iter()
            .map(|s| (s.content.as_ref(), s.style == match_style()))
            .collect();
        assert_eq!(styled.last(), Some(&("b", true)));
        assert!(line.width() <= 6);
    }

    #[test]
    fn path_line_highlights_matches() {
        let line = path_line("ab/cd", &[0, 4], 80);
        let styled: Vec<(&str, bool)> = line
            .spans
            .iter()
            .map(|s| (s.content.as_ref(), s.style == match_style()))
            .collect();
        assert_eq!(
            styled,
            [("a", true), ("b/", false), ("c", false), ("d", true)]
        );
    }
}
