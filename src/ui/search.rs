use ratatui::Frame;
use ratatui::layout::{Alignment, Constraint, Layout, Rect};
use ratatui::style::Style;
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, List, ListItem, ListState, Paragraph};

use super::{DIM, SELECTED, accent, text};
use crate::app::{App, CrawlState, Focus};

/// Draws the query and the results; returns the rows the results have.
pub fn draw(f: &mut Frame, area: Rect, app: &App) -> usize {
    let [input, list] = Layout::vertical([Constraint::Length(2), Constraint::Min(0)]).areas(area);

    let editing = app.focus == Focus::Query;
    let prompt_style = if editing {
        Style::new().fg(accent())
    } else {
        DIM
    };
    let prompt = Line::from(vec![
        Span::styled(" › ", prompt_style),
        Span::raw(app.query.clone()),
    ]);
    let count = Line::from(Span::styled(
        format!("{}/{} ", app.hits.len(), app.paths.len()),
        DIM,
    ));
    let block = Block::new().borders(Borders::BOTTOM).border_style(DIM);
    f.render_widget(Paragraph::new(prompt).block(block), input);
    f.render_widget(Paragraph::new(count).alignment(Alignment::Right), input);
    if editing && app.palette.is_none() && app.help.is_none() && app.prompt.is_none() {
        let x = input.x + 3 + app.query.chars().count() as u16;
        f.set_cursor_position((x.min(input.right().saturating_sub(1)), input.y));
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
    let items: Vec<ListItem> = app
        .hits
        .iter()
        .map(|h| ListItem::new(text::path_line(&app.paths[h.idx], &h.indices, width)))
        .collect();
    let list_widget = List::new(items)
        .highlight_style(SELECTED)
        .highlight_symbol(Line::styled("▌ ", Style::new().fg(accent())));
    let height = list.height as usize;
    let cursor = &app.search_state;
    let mut state = ListState::default()
        .with_offset(cursor.offset(app.hits.len(), height))
        .with_selected(cursor.selected());
    f.render_stateful_widget(list_widget, list, &mut state);
    height
}
