//! The log panel: what vlt has asked Vault for, then its recent log lines.

use std::time::{Instant, SystemTime};

use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Clear, Paragraph};

use super::{DIM, accent, text};
use crate::app::{App, CrawlState, LogPanel, TokenState};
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
    let lines = body(app, width);
    let total = lines.len();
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
    let visible: Vec<Line> = lines.into_iter().skip(scroll).take(height).collect();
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

/// The whole body; log lines wrap at `width`.
pub fn body(app: &App, width: usize) -> Vec<Line<'static>> {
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
        },
    ));
    lines.push(kv(
        "log file",
        app.log_path
            .as_deref()
            .map_or_else(|| "(none)".to_owned(), tilde),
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
    let log = app.log.lines();
    if log.is_empty() {
        lines.push(Line::styled("nothing logged yet", DIM));
    }
    for line in log {
        let style = log_style(&line);
        lines.extend(wrap(&line, width).map(|l| Line::styled(l, style)));
    }
    lines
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

/// `$HOME/x` as `~/x`, so the path fits.
fn tilde(path: &std::path::Path) -> String {
    std::env::var_os("HOME")
        .and_then(|home| path.strip_prefix(home).ok())
        .map_or_else(
            || path.display().to_string(),
            |rest| format!("~/{}", rest.display()),
        )
}

/// A ring line is `   1.234s LEVEL message`; colour it by its level.
fn log_style(line: &str) -> Style {
    match line.get(10..15).unwrap_or("").trim() {
        "ERROR" => Style::new().fg(Color::Red),
        "WARN" => Style::new().fg(Color::Yellow),
        "DEBUG" | "TRACE" => DIM,
        _ => Style::new(),
    }
}

/// Hard-wraps `line` at `width` characters, continuation lines indented past the
/// timestamp and level.
fn wrap(line: &str, width: usize) -> impl Iterator<Item = String> {
    const INDENT: usize = 16;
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

    #[test]
    fn levels_are_coloured() {
        assert_eq!(log_style("   0.001s ERROR boom").fg, Some(Color::Red));
        assert_eq!(log_style("   0.001s  WARN hm").fg, Some(Color::Yellow));
        assert_eq!(log_style("   0.001s DEBUG GET x"), DIM);
        assert_eq!(log_style("   0.001s  INFO ok").fg, None);
    }
}
