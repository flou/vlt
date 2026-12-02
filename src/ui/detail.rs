use ratatui::Frame;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Color, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Cell, Paragraph, Row, Table, TableState};
use secrecy::ExposeSecret;

use super::{DIM, SELECTED, VALUE, accent, text};
use crate::app::{App, Detail, DetailState};
use crate::share::{Format, MASK};
use crate::vault::VaultError;

/// Draws an open secret; returns the rows its field table has.
pub fn draw(f: &mut Frame, area: Rect, app: &App) -> usize {
    let Some(detail) = app.detail.as_ref() else {
        return 0;
    };
    let mut title = text::path_line(
        &detail.entry.full_path(),
        &[],
        area.width.saturating_sub(4) as usize,
    );
    title.spans.insert(0, Span::raw(" "));
    title.spans.push(Span::raw(" "));
    let block = Block::bordered()
        .title(title)
        .border_style(Style::new().fg(accent()));
    let inner = block.inner(area);
    f.render_widget(block, area);
    let [meta, body] = Layout::vertical([Constraint::Length(2), Constraint::Min(0)]).areas(inner);

    let data = match &detail.state {
        DetailState::Loading => {
            f.render_widget(Paragraph::new(Line::styled(" Fetching secret…", DIM)), meta);
            return body.height as usize;
        }
        DetailState::Failed(e) => {
            let msg = match e {
                VaultError::Forbidden => "You don't have read access to this secret.".to_owned(),
                VaultError::NotFound => {
                    "This secret no longer exists (or its latest version is deleted).".to_owned()
                }
                VaultError::Unauthenticated => {
                    "Token invalid or expired. Run `vault login`, then ^R.".to_owned()
                }
                other => other.to_string(),
            };
            f.render_widget(
                Paragraph::new(Line::styled(format!(" {msg}"), Style::new().fg(Color::Red))),
                meta,
            );
            return body.height as usize;
        }
        DetailState::Loaded(data) => data,
    };

    let mut info = vec![Span::styled(" KV v2", DIM)];
    if let Some(v) = data.version {
        info.push(Span::styled(format!(" · version {v}"), DIM));
    }
    if let Some(t) = &data.created_time {
        let t: String = t
            .chars()
            .take(19)
            .map(|c| if c == 'T' { ' ' } else { c })
            .collect();
        info.push(Span::styled(format!(" · updated {t} UTC"), DIM));
    }
    info.push(Span::styled(format!(" · {} keys", data.fields.len()), DIM));
    if let Some(format) = detail.view {
        info.push(Span::styled(
            format!(" · {}", format.name()),
            Style::new().fg(accent()),
        ));
    }
    f.render_widget(Paragraph::new(Line::from(info)), meta);

    if let Some(format) = detail.view {
        return draw_document(f, body, detail, format);
    }

    if data.fields.is_empty() {
        f.render_widget(Paragraph::new(Line::styled(" (no fields)", DIM)), body);
        return body.height as usize;
    }
    let key_width = key_column_width(data.fields.iter().map(|(k, _)| k.as_str()));
    let rows: Vec<Row> = data
        .fields
        .iter()
        .enumerate()
        .map(|(i, (key, value))| {
            let value = if detail.revealed.contains(&i) {
                let text = value.expose_secret();
                let mut lines = text.lines();
                let first = lines.next().unwrap_or("").to_owned();
                let more = lines.count();
                let mut spans = vec![Span::styled(first, VALUE)];
                if more > 0 {
                    spans.push(Span::styled(
                        format!("  (+{more} lines, c to copy all)"),
                        DIM,
                    ));
                }
                Line::from(spans)
            } else {
                Line::styled(MASK, DIM)
            };
            Row::new([
                Cell::from(Span::styled(key.clone(), Style::new().fg(accent()))),
                Cell::from(value),
            ])
        })
        .collect();
    let table = Table::new(rows, [Constraint::Length(key_width), Constraint::Fill(1)])
        .row_highlight_style(SELECTED)
        .highlight_symbol(Line::styled("▌ ", Style::new().fg(accent())));
    let height = body.height as usize;
    let mut state = TableState::default()
        .with_offset(detail.table.offset(data.fields.len(), height))
        .with_selected(detail.table.selected());
    f.render_stateful_widget(table, body, &mut state);
    height
}

/// The secret as a JSON or YAML document, values masked until revealed; returns the
/// rows it has.
/// Width of the key column in display columns (wide chars take two), clamped,
/// plus two for the gutter.
fn key_column_width<'a>(keys: impl Iterator<Item = &'a str>) -> u16 {
    keys.map(text::width).max().unwrap_or(0).clamp(4, 40) as u16 + 2
}

fn draw_document(f: &mut Frame, body: Rect, detail: &Detail, format: Format) -> usize {
    let Some(doc) = detail.document(false) else {
        return body.height as usize;
    };
    let text = doc.expose_secret();
    let height = body.height as usize;
    let lines: Vec<Line> = text.lines().map(|l| document_line(l, format)).collect();
    let scroll = detail.doc_scroll.min(lines.len().saturating_sub(height)) as u16;
    let [_, inner] = Layout::horizontal([Constraint::Length(1), Constraint::Fill(1)]).areas(body);
    f.render_widget(Paragraph::new(lines).scroll((scroll, 0)), inner);
    height
}

/// Keys in the accent colour, revealed values plain, masks dimmed.
fn document_line(line: &str, format: Format) -> Line<'static> {
    let value_style = |v: &str| {
        if v.contains(MASK) { DIM } else { VALUE }
    };
    let split = match format {
        Format::Json => line.find("\": ").map(|i| i + 1),
        Format::Yaml if !line.starts_with(' ') => line.find(": "),
        Format::Yaml => None,
    };
    match split {
        Some(i) => {
            let (key, value) = line.split_at(i);
            Line::from(vec![
                Span::styled(key.to_owned(), Style::new().fg(accent())),
                Span::styled(value.to_owned(), value_style(value)),
            ])
        }
        None if format == Format::Yaml && line.starts_with(' ') => {
            Line::styled(line.to_owned(), value_style(line))
        }
        None => Line::raw(line.to_owned()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn key_column_counts_columns_not_chars() {
        assert_eq!(key_column_width(["ab", "abcdef"].into_iter()), 8);
        // Six CJK chars are twelve columns.
        assert_eq!(key_column_width(["秘密鍵名前値"].into_iter()), 14);
        assert_eq!(key_column_width(std::iter::empty()), 6);
    }
}
