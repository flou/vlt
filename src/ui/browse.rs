use ratatui::Frame;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, List, ListItem, ListState, Paragraph};

use super::{DIM, SELECTED, accent};
use crate::app::App;
use crate::index::NodeKind;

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
    let len_from = |start: usize| -> usize {
        segments[start..]
            .iter()
            .map(|s| s.chars().count() + 3)
            .sum::<usize>()
            + 3
            + if start > 0 { 4 } else { 0 }
    };
    let start = (0..segments.len())
        .find(|&i| len_from(i) <= width)
        .unwrap_or(segments.len() - 1);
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

/// Draws the breadcrumb and the listing; returns the rows the listing has.
pub fn draw(f: &mut Frame, area: Rect, app: &App) -> usize {
    let [crumb, list] = Layout::vertical([Constraint::Length(2), Constraint::Min(0)]).areas(area);

    let spans = breadcrumb(app, crumb.width as usize);
    let block = Block::new().borders(Borders::BOTTOM).border_style(DIM);
    f.render_widget(Paragraph::new(Line::from(spans)).block(block), crumb);

    let list = super::preview::split(f, list, app);
    if app.browse.nodes.is_empty() {
        f.render_widget(
            Paragraph::new(vec![Line::raw(""), Line::styled("  Empty directory", DIM)]),
            list,
        );
        return list.height as usize;
    }
    let dir_style = Style::new().fg(Color::Blue).add_modifier(Modifier::BOLD);
    let items: Vec<ListItem> = app
        .browse
        .nodes
        .iter()
        .map(|node| {
            let line = match node.kind {
                NodeKind::Dir => Line::from(vec![
                    Span::styled("▸ ", dir_style),
                    Span::styled(format!("{}/", node.name), dir_style),
                ]),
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
    let height = list.height as usize;
    let cursor = &app.browse.state;
    let mut state = ListState::default()
        .with_offset(cursor.offset(app.browse.nodes.len(), height))
        .with_selected(cursor.selected());
    f.render_stateful_widget(widget, list, &mut state);
    height
}
