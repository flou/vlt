use std::time::Duration;

use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;
use unicode_width::UnicodeWidthChar;

use super::{DIM, match_style};
use crate::input::Input;

/// `$HOME/x` as `~/x`, so the path fits.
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
    path_line_in(path, matched, width, false)
}

/// The colours of a path's parts. The mount, the same on nearly every row, is dimmed a
/// step further than the directories. The selected row has a lighter background, on
/// which the usual dark grey is hard to read, so its dimmed parts are lighter too.
#[derive(Clone, Copy)]
struct Tones {
    parent: Style,
    mount: Style,
}

fn tones(selected: bool) -> Tones {
    if selected {
        Tones {
            parent: Style::new().fg(Color::Gray),
            mount: Style::new().fg(Color::Gray).add_modifier(Modifier::DIM),
        }
    } else {
        Tones {
            parent: DIM,
            mount: DIM.add_modifier(Modifier::DIM),
        }
    }
}

/// Where the mount segment (`secrets/`) ends in `chars`, when something follows it
/// other than the leaf.
fn mount_end(chars: &[char], leaf_start: usize) -> usize {
    chars
        .iter()
        .position(|&c| c == '/')
        .map(|i| i + 1)
        .filter(|&end| end < leaf_start)
        .unwrap_or(0)
}

/// `path_line` for a row that is `selected` or not.
pub fn path_line_in(path: &str, matched: &[u32], width: usize, selected: bool) -> Line<'static> {
    let chars: Vec<char> = path.chars().collect();
    let leaf_start = chars.iter().rposition(|&c| c == '/').map_or(0, |i| i + 1);
    let mount_end = mount_end(&chars, leaf_start);
    let tones = tones(selected);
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
        } else if i < mount_end {
            tones.mount
        } else {
            tones.parent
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

/// The columns the leaf of `path` takes.
pub fn leaf_width(path: &str) -> usize {
    width(path.rsplit('/').next().unwrap_or(path))
}

/// A path as the leaf first, in a column `leaf_col` wide, then the directories dimmed
/// after it: `database   secrets/apps/prod/payments`. The leaf is what tells rows
/// apart, and here it is never the part that is cut off. Matches are `path` indices.
pub fn leaf_first_line(
    path: &str,
    matched: &[u32],
    width: usize,
    leaf_col: usize,
    selected: bool,
) -> Line<'static> {
    const GAP: usize = 2;
    let chars: Vec<char> = path.chars().collect();
    let leaf_start = chars.iter().rposition(|&c| c == '/').map_or(0, |i| i + 1);
    let mount_end = mount_end(&chars, leaf_start);
    let tones = tones(selected);
    let is_match = |i: usize| matched.binary_search(&(i as u32)).is_ok();
    let leaf_col = leaf_col.min(width);

    let mut cells: Vec<(char, Style)> = Vec::new();
    // The leaf, cut on the right with `…` if it is wider than its column.
    let mut used = 0;
    let leaf_cols: usize = chars[leaf_start..].iter().map(|&c| char_width(c)).sum();
    for (i, &c) in chars.iter().enumerate().skip(leaf_start) {
        let room = if leaf_cols > leaf_col {
            leaf_col.saturating_sub(1)
        } else {
            leaf_col
        };
        if used + char_width(c) > room {
            cells.push(('…', DIM));
            used += 1;
            break;
        }
        let style = if is_match(i) {
            match_style()
        } else {
            Style::new().add_modifier(Modifier::BOLD)
        };
        cells.push((c, style));
        used += char_width(c);
    }
    // Pad to the column, then the gap.
    let padded = (leaf_col + GAP).min(width).max(used);
    cells.extend((used..padded).map(|_| (' ', Style::new())));
    used = padded;
    // The directories (without the trailing slash), cut on the left to fit.
    let dir_end = leaf_start.saturating_sub(1);
    let room = width.saturating_sub(used);
    if dir_end > 0 && room >= 4 {
        let total: usize = chars[..dir_end].iter().map(|&c| char_width(c)).sum();
        let mut skip = 0;
        if total > room {
            let mut remaining = total + 1; // the `…`
            while remaining > room && skip < dir_end {
                remaining -= char_width(chars[skip]);
                skip += 1;
            }
            cells.push(('…', DIM));
        }
        for (i, &c) in chars.iter().enumerate().take(dir_end).skip(skip) {
            let style = if is_match(i) {
                match_style()
            } else if i < mount_end {
                tones.mount
            } else {
                tones.parent
            };
            cells.push((c, style));
        }
    }
    let mut spans = Vec::new();
    let mut run = String::new();
    let mut run_style = None;
    for (c, style) in cells {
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

    fn plain(line: &Line) -> String {
        line.spans.iter().map(|s| s.content.as_ref()).collect()
    }

    #[test]
    fn leaf_first_puts_the_leaf_in_its_column_and_the_directories_after_it() {
        let line = leaf_first_line("secrets/apps/prod/db", &[], 40, 8, false);
        assert_eq!(plain(&line), "db        secrets/apps/prod");
    }

    #[test]
    fn leaf_first_cuts_directories_from_the_left_and_a_long_leaf_on_the_right() {
        let line = leaf_first_line("secrets/apps/prod/payments/db", &[], 20, 4, false);
        let text = plain(&line);
        assert!(text.starts_with("db    …"), "{text}");
        assert!(text.ends_with("payments"), "{text}");
        assert!(line.width() <= 20, "{text}");
        let line = leaf_first_line("a/very-long-leaf-name", &[], 30, 6, false);
        assert!(plain(&line).starts_with("very-…"), "{}", plain(&line));
    }

    #[test]
    fn leaf_first_matches_follow_their_characters() {
        // `b` of the leaf (index 7) and `s` of the mount (index 0).
        let line = leaf_first_line("secrets/b", &[0, 8], 30, 3, false);
        let matches: Vec<&str> = line
            .spans
            .iter()
            .filter(|s| s.style == match_style())
            .map(|s| s.content.as_ref())
            .collect();
        assert_eq!(matches, ["b", "s"]);
    }

    #[test]
    fn the_mount_is_dimmer_than_the_directories_and_the_selected_row_is_lighter() {
        let line = leaf_first_line("secrets/apps/db", &[], 40, 2, false);
        let mount = line
            .spans
            .iter()
            .find(|s| s.content.starts_with("secrets"))
            .unwrap();
        assert!(mount.style.add_modifier.contains(Modifier::DIM));
        let selected = leaf_first_line("secrets/apps/db", &[], 40, 2, true);
        let apps = selected
            .spans
            .iter()
            .find(|s| s.content.contains("apps"))
            .unwrap();
        assert_eq!(apps.style.fg, Some(Color::Gray));
    }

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
