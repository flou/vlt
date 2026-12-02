use ratatui::Frame;
use ratatui::layout::{Alignment, Constraint, Layout, Rect};
use ratatui::style::Style;
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, List, ListItem, Paragraph};

use super::{DIM, SELECTED, accent, text};
use crate::app::{App, CrawlState, Focus};
use crate::search::Highlighter;

/// Draws the query and the results; returns the rows the results have.
pub fn draw(f: &mut Frame, area: Rect, app: &App) -> usize {
    let [input, list] = Layout::vertical([Constraint::Length(2), Constraint::Min(0)]).areas(area);

    let editing = app.focus == Focus::Query;
    let prompt_style = if editing {
        Style::new().fg(accent())
    } else {
        DIM
    };
    let count = Line::from(Span::styled(
        format!("{}/{} ", app.hits.len(), app.paths.len()),
        DIM,
    ));
    let block = Block::new().borders(Borders::BOTTOM).border_style(DIM);
    f.render_widget(block, input);
    let row = Rect { height: 1, ..input };
    f.render_widget(
        Paragraph::new(count.clone()).alignment(Alignment::Right),
        row,
    );
    let [marker, field] =
        Layout::horizontal([Constraint::Length(3), Constraint::Fill(1)]).areas(Rect {
            width: row.width.saturating_sub(count.width() as u16 + 1),
            ..row
        });
    f.render_widget(Span::styled(" › ", prompt_style), marker);
    let caret = text::field(f, field, &app.query);
    if editing && app.palette.is_none() && app.help.is_none() && app.prompt.is_none() {
        f.set_cursor_position(caret);
    }

    let list = super::preview::split(f, list, app);
    if app.hits.is_empty() {
        let msg = if app.paths.is_empty() {
            match app.crawl {
                CrawlState::Running(_) => "Indexing secret paths…",
                CrawlState::Idle if app.index.indexed_at.is_some() => {
                    "No secrets found. Check your policies, or set `roots` for this profile in ~/.config/vlt/config.toml"
                }
                CrawlState::Idle => "No index yet. Press ^R to index.",
            }
        } else {
            "No matches in the local index. ^R re-indexes if the secret is new."
        };
        f.render_widget(
            Paragraph::new(vec![Line::raw(""), Line::styled(format!("  {msg}"), DIM)]),
            list,
        );
        return list.height as usize;
    }

    let width = list.width.saturating_sub(3) as usize;
    let height = list.height as usize;
    let (rows, mut state) = super::window(&app.search_state, app.hits.len(), height);
    let mut highlighter = Highlighter::new(app.query.value());
    // One leaf column for the visible rows, so the directories line up beside it; at
    // most two thirds of the row, the rest being what tells the directories apart.
    let leaf_col = app.hits[rows.clone()]
        .iter()
        .map(|h| text::leaf_width(&app.paths[h.idx]))
        .max()
        .unwrap_or(0)
        .min(width * 2 / 3);
    let selected = state.selected().map(|s| rows.start + s);
    let items: Vec<ListItem> = app.hits[rows.clone()]
        .iter()
        .enumerate()
        .map(|(n, h)| {
            let path = &app.paths[h.idx];
            let matched = highlighter.indices(path);
            let on_cursor = selected == Some(rows.start + n);
            ListItem::new(if app.leaf_first {
                text::leaf_first_line(path, &matched, width, leaf_col, on_cursor)
            } else {
                text::path_line_in(path, &matched, width, on_cursor)
            })
        })
        .collect();
    let list_widget = List::new(items)
        .highlight_style(SELECTED)
        .highlight_symbol(Line::styled("▌ ", Style::new().fg(accent())));
    f.render_stateful_widget(list_widget, list, &mut state);
    height
}
