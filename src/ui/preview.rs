//! The preview pane beside the results and the browser: a secret's versions and custom
//! metadata (never its values), or what a directory holds.

use ratatui::Frame;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Paragraph, Wrap};

use super::{DIM, accent};
use crate::app::{App, Mode};
use crate::index::NodeKind;
use crate::vault::{SecretMeta, VaultError};

/// Panes narrower than this go below the list instead of beside it.
const SIDE_BY_SIDE: u16 = 90;
const VERSIONS_SHOWN: usize = 8;
const CHILDREN_SHOWN: usize = 12;

/// Draws the preview in part of `area` when it is on; returns what is left for the list.
pub fn split(f: &mut Frame, area: Rect, app: &App) -> Rect {
    if !app.preview {
        return area;
    }
    let (list, pane, borders) = if area.width >= SIDE_BY_SIDE {
        let [list, pane] =
            Layout::horizontal([Constraint::Percentage(60), Constraint::Percentage(40)])
                .areas(area);
        (list, pane, Borders::LEFT)
    } else {
        let [list, pane] =
            Layout::vertical([Constraint::Min(3), Constraint::Length(10)]).areas(area);
        (list, pane, Borders::TOP)
    };
    let block = Block::new()
        .borders(borders)
        .border_style(DIM)
        .title(Span::styled(" preview ", DIM));
    f.render_widget(
        Paragraph::new(content(app))
            .block(block)
            .wrap(Wrap { trim: false }),
        pane,
    );
    list
}

fn heading(text: &str) -> Line<'static> {
    Line::styled(
        text.to_owned(),
        Style::new().fg(accent()).add_modifier(Modifier::BOLD),
    )
}

fn content(app: &App) -> Vec<Line<'static>> {
    let bold = Style::new().add_modifier(Modifier::BOLD);
    if let Some(entry) = app.preview_entry() {
        let mut lines = vec![
            Line::styled(format!(" {}", entry.name()), bold),
            Line::styled(format!(" {}/{}", entry.mount, entry.parent_dir()), DIM),
            Line::raw(""),
        ];
        match app.metadata.get(&entry) {
            None => lines.push(Line::styled(" Loading metadata…", DIM)),
            Some(Ok(meta)) => lines.extend(meta_lines(meta)),
            Some(Err(e)) => {
                let msg = match e {
                    VaultError::Forbidden => "No access to this secret's metadata.".to_owned(),
                    VaultError::NotFound => "Not found: deleted since the last index?".to_owned(),
                    other => other.to_string(),
                };
                lines.push(Line::styled(format!(" {msg}"), Style::new().fg(Color::Red)));
            }
        }
        return lines;
    }
    if app.mode != Mode::Browse {
        return vec![Line::styled(" No secret selected", DIM)];
    }
    let Some(node) = app
        .browse
        .state
        .selected()
        .and_then(|i| app.browse.nodes.get(i))
    else {
        return vec![Line::styled(" Empty directory", DIM)];
    };
    let (mount, dir) = match &app.browse.mount {
        None => (node.name.clone(), String::new()),
        Some(m) => (m.clone(), format!("{}{}/", app.browse.dir, node.name)),
    };
    let mut lines = vec![Line::styled(format!(" {}/", node.name), bold)];
    // A mount's full path is its name: don't say it twice.
    if !dir.is_empty() {
        lines.push(Line::styled(format!(" {mount}/{dir}"), DIM));
    }
    lines.push(Line::raw(""));
    if node.kind == NodeKind::Unlisted {
        lines.push(Line::styled(
            " No list permission: its secrets are not indexed.",
            Style::new().fg(Color::Red),
        ));
        return lines;
    }
    let below = app.index.below(&mount, &dir).len();
    let kind = if app.browse.mount.is_none() {
        "mount"
    } else {
        "directory"
    };
    lines.push(Line::raw(format!(
        " {kind} · {below} secret{} below",
        if below == 1 { "" } else { "s" }
    )));
    // What is directly inside, from the index: no request, so scrolling stays free.
    let children = app.index.children(Some(&mount), &dir);
    if !children.is_empty() {
        lines.push(Line::raw(""));
    }
    for child in children.iter().take(CHILDREN_SHOWN) {
        let line = match child.kind {
            NodeKind::Secret => Line::raw(format!("   {}", child.name)),
            NodeKind::Dir => {
                Line::styled(format!(" ▸ {}/", child.name), Style::new().fg(Color::Blue))
            }
            NodeKind::Unlisted => Line::styled(format!(" ▸ {}/ (not listable)", child.name), DIM),
        };
        lines.push(line);
    }
    let more = children.len().saturating_sub(CHILDREN_SHOWN);
    if more > 0 {
        lines.push(Line::styled(format!("   … {more} more"), DIM));
    }
    lines
}

pub(super) fn meta_lines(meta: &SecretMeta) -> Vec<Line<'static>> {
    let mut lines = Vec::new();
    let mut version = String::from(" ");
    if let Some(v) = meta.current_version {
        version.push_str(&format!("version {v}"));
    }
    if let Some(max) = meta.max_versions {
        version.push_str(&format!(" · keeps {max}"));
    }
    lines.push(Line::raw(version));
    if let Some(t) = &meta.updated_time {
        lines.push(Line::styled(format!(" updated {} UTC", timestamp(t)), DIM));
    }
    if let Some(t) = &meta.created_time {
        lines.push(Line::styled(format!(" created {} UTC", timestamp(t)), DIM));
    }
    if !meta.custom.is_empty() {
        lines.push(Line::raw(""));
        lines.push(heading(" custom metadata"));
        for (k, v) in &meta.custom {
            lines.push(Line::from(vec![
                Span::styled(format!("  {k}: "), Style::new().fg(accent())),
                Span::raw(v.clone()),
            ]));
        }
    }
    if !meta.versions.is_empty() {
        lines.push(Line::raw(""));
        lines.push(heading(" versions"));
        for v in meta.versions.iter().take(VERSIONS_SHOWN) {
            let (state, style) = if v.destroyed {
                ("destroyed", Style::new().fg(Color::Red))
            } else if v.deleted {
                ("deleted", Style::new().fg(Color::Yellow))
            } else if Some(v.version) == meta.current_version {
                ("current", Style::new().fg(Color::Green))
            } else {
                ("", DIM)
            };
            let when = v.created_time.as_deref().map(timestamp).unwrap_or_default();
            lines.push(Line::from(vec![
                Span::raw(format!("  v{:<4}", v.version)),
                Span::styled(format!("{when}  "), DIM),
                Span::styled(state, style),
            ]));
        }
        let more = meta.versions.len().saturating_sub(VERSIONS_SHOWN);
        if more > 0 {
            lines.push(Line::styled(format!("  … {more} older"), DIM));
        }
    }
    lines
}

/// `2026-11-20T10:21:58.123Z` as `2026-11-20 10:21`.
fn timestamp(t: &str) -> String {
    t.chars()
        .take(16)
        .map(|c| if c == 'T' { ' ' } else { c })
        .collect()
}
