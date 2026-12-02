use ratatui::Frame;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Color, Style};
use ratatui::text::{Line, Span, Text};
use ratatui::widgets::{Block, Borders, Cell, Paragraph, Row, Table, TableState};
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
                VaultError::NotFound if detail.version.is_some() => {
                    "This version is deleted or destroyed. [ and ] step through the others."
                        .to_owned()
                }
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
    if detail.version.is_some() {
        info.push(Span::styled(
            " (not the current one)",
            Style::new().fg(Color::Yellow),
        ));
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
    let mut table_rows = 0u16;
    let rows: Vec<Row> = data
        .fields
        .iter()
        .enumerate()
        .map(|(i, (key, value))| {
            let (value, height) = if detail.revealed.contains(&i) {
                revealed_value(value.expose_secret())
            } else {
                (Text::from(Line::styled(MASK, DIM)), 1)
            };
            table_rows = table_rows.saturating_add(height);
            Row::new([
                Cell::from(Span::styled(key.clone(), Style::new().fg(accent()))),
                Cell::from(value),
            ])
            .height(height)
        })
        .collect();
    let table = Table::new(rows, [Constraint::Length(key_width), Constraint::Fill(1)])
        .row_highlight_style(SELECTED)
        .highlight_symbol(Line::styled("▌ ", Style::new().fg(accent())));
    // The metadata (versions, custom metadata) goes under the fields when it has
    // loaded and there is room left below them.
    let meta_lines = match app.metadata.get(&detail.entry) {
        Some(Ok(meta)) => super::preview::meta_lines(meta),
        _ => Vec::new(),
    };
    let spare = body.height.saturating_sub(table_rows + 1);
    let meta_height = if spare >= 4 {
        (meta_lines.len() as u16).min(spare)
    } else {
        0
    };
    let [table_area, meta_area] =
        Layout::vertical([Constraint::Min(1), Constraint::Length(meta_height)]).areas(body);
    let height = table_area.height as usize;
    let mut state = TableState::default()
        .with_offset(detail.table.offset(data.fields.len(), height))
        .with_selected(detail.table.selected());
    f.render_stateful_widget(table, table_area, &mut state);
    if meta_height > 0 {
        f.render_widget(
            Paragraph::new(meta_lines).block(
                Block::new()
                    .borders(Borders::TOP)
                    .border_style(DIM)
                    .title(Span::styled(" metadata ", DIM)),
            ),
            meta_area,
        );
    }
    height
}

/// Most lines of one revealed value the field table shows; the rest is a count.
const VALUE_LINES: usize = 12;

/// A revealed value with all its lines (a certificate, a note), up to `VALUE_LINES`,
/// and the height of the row that holds it.
fn revealed_value(text: &str) -> (Text<'static>, u16) {
    let total = text.lines().count();
    let mut lines: Vec<Line> = text
        .lines()
        .take(VALUE_LINES)
        .map(|l| Line::styled(l.to_owned(), VALUE))
        .collect();
    if total > VALUE_LINES {
        lines.push(Line::styled(
            format!("… +{} more lines, c to copy all", total - VALUE_LINES),
            DIM,
        ));
    }
    if lines.is_empty() {
        lines.push(Line::raw(""));
    }
    let height = lines.len() as u16;
    (Text::from(lines), height)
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
    fn a_revealed_multiline_value_shows_every_line_up_to_a_cap() {
        let (text, height) = revealed_value("a\nb\nc");
        assert_eq!((text.lines.len(), height), (3, 3));
        let long = (0..VALUE_LINES + 5)
            .map(|i| i.to_string())
            .collect::<Vec<_>>()
            .join("\n");
        let (text, height) = revealed_value(&long);
        assert_eq!(height as usize, VALUE_LINES + 1);
        assert!(
            text.lines
                .last()
                .unwrap()
                .to_string()
                .contains("+5 more lines")
        );
        assert_eq!(revealed_value("").1, 1);
    }

    #[test]
    fn key_column_counts_columns_not_chars() {
        assert_eq!(key_column_width(["ab", "abcdef"].into_iter()), 8);
        // Six CJK chars are twelve columns.
        assert_eq!(key_column_width(["秘密鍵名前値"].into_iter()), 14);
        assert_eq!(key_column_width(std::iter::empty()), 6);
    }
}
