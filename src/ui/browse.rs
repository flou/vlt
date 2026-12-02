use ratatui::Frame;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, List, ListItem, Paragraph};

use super::{DIM, SELECTED, accent};
use crate::app::App;
use crate::index::NodeKind;

/// Index of the first segment to show so the breadcrumb fits `width` columns.
/// Widths are display columns: CJK and emoji segments take two per char.
fn first_visible(segments: &[&str], width: usize) -> usize {
    let len_from = |start: usize| -> usize {
        segments[start..]
            .iter()
            .map(|s| super::text::width(s) + 3)
            .sum::<usize>()
            + 3
            + if start > 0 { 4 } else { 0 }
    };
    (0..segments.len())
        .find(|&i| len_from(i) <= width)
        .unwrap_or(segments.len() - 1)
}

/// `◆ mount / a / b /`, dropping leading segments (shown as `…`) so the
/// current directory always stays visible.
fn breadcrumb(app: &App, width: usize) -> Vec<Span<'static>> {
    let bold = Style::new().add_modifier(Modifier::BOLD);
    let mut spans = vec![Span::styled(" ◆ ", Style::new().fg(accent()))];
    let Some(mount) = &app.browse.mount else {
        spans.push(Span::styled("mounts", bold));
        return spans;
    };
    let segments: Vec<&str> = std::iter::once(mount.as_str())
        .chain(app.browse.dir.split('/').filter(|s| !s.is_empty()))
        .collect();
    let start = first_visible(&segments, width);
    if start > 0 {
        spans.push(Span::styled("… / ", DIM));
    }
    for (i, segment) in segments.iter().enumerate().skip(start) {
        if i > start {
            spans.push(Span::styled(" / ", DIM));
        }
        let style = if i == segments.len() - 1 {
            bold
        } else {
            Style::new()
        };
        spans.push(Span::styled((*segment).to_owned(), style));
    }
    spans.push(Span::styled(" /", DIM));
    spans
}

/// How many secrets are under the directory (or mount) `name` of the listing shown.
fn below(app: &App, name: &str) -> usize {
    match &app.browse.mount {
        None => app.index.below(name, "").len(),
        Some(mount) => app
            .index
            .below(mount, &format!("{}{name}/", app.browse.dir))
            .len(),
    }
}

/// Draws the breadcrumb and the listing; returns the rows the listing has.
pub fn draw(f: &mut Frame, area: Rect, app: &App) -> usize {
    let [crumb, list] = Layout::vertical([Constraint::Length(2), Constraint::Min(0)]).areas(area);

    let spans = breadcrumb(app, crumb.width as usize);
    let block = Block::new().borders(Borders::BOTTOM).border_style(DIM);
    f.render_widget(Paragraph::new(Line::from(spans)).block(block), crumb);

    let list = super::preview::split(f, list, app);
    if app.browse.nodes.is_empty() {
        f.render_widget(
            Paragraph::new(vec![
                Line::raw(""),
                Line::styled("  Nothing indexed in this directory", DIM),
                Line::styled(
                    "  It may be empty, or this token may not be allowed to list it:",
                    DIM,
                ),
                Line::styled("  open a secret here with : and its full path.", DIM),
            ]),
            list,
        );
        return list.height as usize;
    }
    let dir_style = Style::new().fg(Color::Blue).add_modifier(Modifier::BOLD);
    let height = list.height as usize;
    let (rows, mut state) = super::window(&app.browse.state, app.browse.nodes.len(), height);
    let items: Vec<ListItem> = app.browse.nodes[rows]
        .iter()
        .map(|node| {
            let line = match node.kind {
                NodeKind::Dir => {
                    // The secrets below, dimmed at the right edge (past the 2-column cursor).
                    let count = below(app, &node.name).to_string();
                    let name = format!("{}/", node.name);
                    let pad = (list.width as usize)
                        .saturating_sub(2 + 2 + name.chars().count() + count.chars().count() + 1);
                    Line::from(vec![
                        Span::styled("▸ ", dir_style),
                        Span::styled(name, dir_style),
                        Span::raw(" ".repeat(pad)),
                        Span::styled(count, DIM),
                    ])
                }
                NodeKind::Unlisted => Line::from(vec![
                    Span::styled("⊘ ", Style::new().fg(Color::Red)),
                    Span::styled(format!("{}/", node.name), DIM),
                    Span::styled(
                        "  no list permission",
                        Style::new().fg(Color::Red).add_modifier(Modifier::DIM),
                    ),
                ]),
                NodeKind::Secret => Line::from(vec![Span::raw("  "), Span::raw(node.name.clone())]),
            };
            ListItem::new(line)
        })
        .collect();
    let widget = List::new(items)
        .highlight_style(SELECTED)
        .highlight_symbol(Line::styled("▌ ", Style::new().fg(accent())));
    f.render_stateful_widget(widget, list, &mut state);
    height
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn breadcrumb_counts_columns_not_chars() {
        // Three 2-char CJK segments: 4 columns each, 7 with separator, so 24 in all
        // and 21 once the first is dropped for the `… / ` marker.
        let segments = ["秘密", "設定", "本番"];
        // Counted as chars they would fit in 18 (3 * 5 + 3); as columns they need 24.
        assert_eq!(first_visible(&segments, 18), 2);
        assert_eq!(first_visible(&segments, 21), 1);
        assert_eq!(first_visible(&segments, 24), 0);
        assert_eq!(first_visible(&["ab", "cd", "ef"], 18), 0);
    }
}
