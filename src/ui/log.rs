//! The log panel: what vlt has asked Vault for, then its recent log lines.

use std::time::{Instant, SystemTime};

use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Clear, Paragraph};
use tracing::Level;

use super::{DIM, accent, text};
use crate::app::{App, CrawlState, LogPanel, TokenState};
use crate::logging::LogEntry;
use crate::vault::Endpoint;

/// Draws the panel; returns its body height and line count, for scrolling.
pub fn draw(f: &mut Frame, area: Rect, app: &App, panel: LogPanel) -> (usize, usize) {
    let rect = Rect {
        x: area.x + area.width / 20,
        y: area.y + 1,
        width: area.width - area.width / 10,
        height: area.height.saturating_sub(2),
    };
    let width = usize::from(rect.width.saturating_sub(2));
    let height = usize::from(rect.height.saturating_sub(2));
    let head = head(app);
    let entries = app.log.entries();
    let log_lines = log_len(&entries, width);
    let total = head.len() + log_lines;
    let max = total.saturating_sub(height);
    let scroll = if panel.follow {
        max
    } else {
        panel.scroll.min(max)
    };
    let title = if panel.follow {
        " Log & requests · following ".to_owned()
    } else {
        format!(" Log & requests · line {}/{total} ", scroll + 1)
    };
    let mut visible: Vec<Line> = head.into_iter().skip(scroll).take(height).collect();
    let log_skip = scroll.saturating_sub(total - log_lines);
    visible.extend(log_window(
        &entries,
        width,
        log_skip,
        height - visible.len(),
    ));
    f.render_widget(Clear, rect);
    f.render_widget(
        Paragraph::new(visible).block(
            Block::bordered()
                .title(title)
                .title_bottom(" j/k scroll · G follow · any other key closes ")
                .border_style(Style::new().fg(accent())),
        ),
        rect,
    );
    (height, total)
}

/// Everything above the log lines: status, request counts, the log heading. Small
/// and fixed, so it is rebuilt each frame.
fn head(app: &App) -> Vec<Line<'static>> {
    let mut lines = vec![section("Status")];
    lines.push(kv(
        "profile",
        format!("{} · {}", app.profile_name(), app.addr),
    ));
    lines.push(kv(
        "token",
        match &app.token {
            TokenState::Checking => "checking…".into(),
            TokenState::Valid { name, expires_at } => match expires_at {
                Some(at) => format!(
                    "{name}, expires in {}",
                    text::duration(at.saturating_duration_since(Instant::now()))
                ),
                None => format!("{name}, does not expire"),
            },
            TokenState::Invalid(e) => format!("invalid: {e}"),
            TokenState::Missing(why) => format!("none: {why}"),
        },
    ));
    lines.push(kv(
        "log file",
        app.log_path
            .as_deref()
            .map_or_else(|| "(none)".to_owned(), text::tilde),
    ));
    let index = &app.index;
    lines.push(kv(
        "index",
        match index.indexed_at {
            None => "none yet".into(),
            Some(at) => format!(
                "{} secrets in {} mount(s) · {} dir(s) not listable · indexed {}",
                index.entries.len(),
                index.mounts.len(),
                index.unlisted.len(),
                text::ago(SystemTime::now().duration_since(at).unwrap_or_default())
            ),
        },
    ));
    let crawl = match (app.crawl, app.last_crawl_summary) {
        (CrawlState::Running(p), _) => format!(
            "running: {} directories listed, {} secrets so far",
            p.dirs, p.secrets
        ),
        (CrawlState::Idle, Some(s)) => format!(
            "last {}: {} directories listed in {:.2}s",
            if s.ok { "finished" } else { "failed" },
            s.dirs,
            s.took.as_secs_f64()
        ),
        (CrawlState::Idle, None) => "not run yet".into(),
    };
    lines.push(kv("crawl", crawl));
    lines.push(Line::default());

    lines.extend(requests(app));
    lines.push(Line::default());

    lines.push(section("Log (newest last)"));
    lines
}

/// Rows the log takes at `width`: one placeholder row when empty.
fn log_len(entries: &[LogEntry], width: usize) -> usize {
    if entries.is_empty() {
        return 1;
    }
    entries.iter().map(|e| wrapped_len(e.chars, width)).sum()
}

/// The `take` log rows starting at row `skip`, wrapping only the entries the
/// window touches.
fn log_window(entries: &[LogEntry], width: usize, skip: usize, take: usize) -> Vec<Line<'static>> {
    if entries.is_empty() {
        return if skip == 0 && take > 0 {
            vec![Line::styled("nothing logged yet", DIM)]
        } else {
            Vec::new()
        };
    }
    let mut out = Vec::new();
    let mut row = 0;
    for entry in entries {
        if out.len() >= take {
            break;
        }
        let n = wrapped_len(entry.chars, width);
        if row + n > skip {
            let style = entry_style(entry);
            out.extend(
                wrap(&entry.text, width)
                    .skip(skip.saturating_sub(row))
                    .take(take - out.len())
                    .map(|l| Line::styled(l, style)),
            );
        }
        row += n;
    }
    out
}

/// The request counts by endpoint: the exact cost of what vlt has done so far.
fn requests(app: &App) -> Vec<Line<'static>> {
    let stats = &app.requests;
    let mut lines = vec![Line::from(vec![
        Span::styled("Vault requests", bold().fg(accent())),
        Span::styled("  this profile, since it was opened", DIM),
    ])];
    for endpoint in Endpoint::ALL {
        let (verb, path) = endpoint.label();
        let n = stats.sent(endpoint);
        lines.push(Line::from(vec![
            Span::raw(format!("  {verb:<5} {path:<32}")),
            Span::styled(format!("{n:>7}"), if n > 0 { bold() } else { DIM }),
            Span::styled(format!("  {}", endpoint.purpose()), DIM),
        ]));
    }
    let failed = stats.failed();
    lines.push(Line::from(vec![
        Span::raw(format!("  {:<38}", "total")),
        Span::styled(format!("{:>7}", stats.total()), bold()),
        Span::styled(format!("  {} in flight · ", stats.in_flight()), DIM),
        Span::styled(
            format!("{failed} not 2xx"),
            if failed > 0 {
                Style::new().fg(Color::Yellow)
            } else {
                DIM
            },
        ),
    ]));
    lines
}

fn bold() -> Style {
    Style::new().add_modifier(Modifier::BOLD)
}

fn section(title: &str) -> Line<'static> {
    Line::styled(title.to_owned(), bold().fg(accent()))
}

fn kv(key: &str, value: String) -> Line<'static> {
    Line::from(vec![
        Span::styled(format!("{key:<10}"), DIM),
        Span::raw(value),
    ])
}

/// Colours a ring line by the level stored with it.
fn entry_style(entry: &LogEntry) -> Style {
    if is_data_read(entry) {
        return Style::new().fg(accent());
    }
    match entry.level {
        Level::ERROR => Style::new().fg(Color::Red),
        Level::WARN => Style::new().fg(Color::Yellow),
        Level::DEBUG | Level::TRACE => DIM,
        Level::INFO => Style::new(),
    }
}

/// A read of secret values (`GET mount/data/path`), the lines an audit log would show
/// for this session, as opposed to the metadata and LIST requests around them.
fn is_data_read(entry: &LogEntry) -> bool {
    entry.text.contains(" GET ") && entry.text.contains("/data/")
}

/// How many rows a line of `chars` characters takes under `wrap`.
fn wrapped_len(chars: usize, width: usize) -> usize {
    let width = width.max(INDENT + 10);
    if chars <= width {
        1
    } else {
        1 + (chars - width).div_ceil(width - INDENT)
    }
}

/// Continuation lines of a wrapped log line are indented past the timestamp and level.
const INDENT: usize = 19;

/// Hard-wraps `line` at `width` characters.
fn wrap(line: &str, width: usize) -> impl Iterator<Item = String> {
    let chars: Vec<char> = line.chars().collect();
    let width = width.max(INDENT + 10);
    let mut out = Vec::new();
    let mut start = 0;
    while start < chars.len() || out.is_empty() {
        let room = if out.is_empty() {
            width
        } else {
            width - INDENT
        };
        let end = (start + room).min(chars.len());
        let chunk: String = chars[start..end].iter().collect();
        out.push(if out.is_empty() {
            chunk
        } else {
            format!("{:INDENT$}{chunk}", "")
        });
        start = end;
    }
    out.into_iter()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn long_lines_wrap_under_the_message() {
        let line = format!("   0.123s DEBUG {}", "x".repeat(50));
        let wrapped: Vec<String> = wrap(&line, 40).collect();
        assert_eq!(wrapped.len(), 3);
        assert_eq!(wrapped[0].chars().count(), 40);
        assert!(wrapped[1].starts_with(&" ".repeat(16)));
        assert!(wrap("", 40).eq([String::new()]));
    }
}

#[cfg(test)]
mod window_tests {
    use super::*;
    use crate::logging::LogEntry;
    use tracing::Level;

    fn entry(level: Level, text: &str) -> LogEntry {
        LogEntry::new(level, text.into())
    }

    #[test]
    fn colour_comes_from_the_stored_level() {
        let e = entry(Level::ERROR, "14:32:07.123 ERROR boom");
        assert_eq!(entry_style(&e).fg, Some(Color::Red));
        let e = entry(Level::WARN, "14:32:07.123  WARN hm");
        assert_eq!(entry_style(&e).fg, Some(Color::Yellow));
        assert_eq!(
            entry_style(&entry(Level::DEBUG, "14:32:07.123 DEBUG x")),
            DIM
        );
    }

    #[test]
    fn wrapped_len_agrees_with_wrap() {
        for width in [1, 20, 26, 40, 80] {
            for n in [0, 1, 25, 26, 27, 39, 40, 41, 50, 100, 300] {
                let line = "x".repeat(n);
                assert_eq!(
                    wrapped_len(n, width),
                    wrap(&line, width).count(),
                    "n={n} width={width}"
                );
            }
        }
    }

    #[test]
    fn a_window_is_the_same_slice_of_the_fully_wrapped_log() {
        let entries: Vec<LogEntry> = (0..30)
            .map(|i| {
                let level = if i % 7 == 0 {
                    Level::ERROR
                } else {
                    Level::INFO
                };
                entry(
                    level,
                    &format!("{i:>8}.000s {level:>5} {}", "y".repeat(i * 9)),
                )
            })
            .collect();
        let width = 40;
        let full: Vec<Line> = entries
            .iter()
            .flat_map(|e| wrap(&e.text, width).map(|l| Line::styled(l, entry_style(e))))
            .collect();
        assert_eq!(
            entries
                .iter()
                .map(|e| wrapped_len(e.chars, width))
                .sum::<usize>(),
            full.len()
        );
        for (skip, take) in [
            (0, 5),
            (3, 12),
            (full.len() - 4, 10),
            (full.len(), 3),
            (7, 0),
        ] {
            let got = log_window(&entries, width, skip, take);
            let want: Vec<Line> = full.iter().skip(skip).take(take).cloned().collect();
            assert_eq!(got, want, "skip={skip} take={take}");
        }
    }

    #[test]
    fn reads_of_secret_values_stand_out_from_other_requests() {
        let read = entry(
            Level::DEBUG,
            "  1.0s DEBUG GET secrets/data/apps/prod/db ok, 3ms",
        );
        assert_eq!(entry_style(&read).fg, Some(accent()));
        for other in [
            "  1.0s DEBUG GET secrets/metadata/apps/prod/db ok, 3ms",
            "  1.0s DEBUG LIST secrets/metadata/apps/ ok, 3ms",
        ] {
            assert_eq!(entry_style(&entry(Level::DEBUG, other)), DIM, "{other}");
        }
    }
}
