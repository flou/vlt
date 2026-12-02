use ratatui::Frame;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Clear, List, ListItem, ListState, Paragraph};

use super::{DIM, SELECTED, accent};
use crate::app::App;
use crate::keymap::{Context, Keymap};

fn centered(area: Rect, width: u16, height: u16) -> Rect {
    let width = width.min(area.width.saturating_sub(2));
    let height = height.min(area.height.saturating_sub(2));
    Rect {
        x: area.x + (area.width - width) / 2,
        y: area.y + (area.height - height) / 3,
        width,
        height,
    }
}

/// Draws the command palette; returns the rows its list has.
pub fn palette(f: &mut Frame, area: Rect, app: &App) -> usize {
    let Some(palette) = app.palette.as_ref() else {
        return 0;
    };
    let popup = centered(area, 60, palette.filtered.len() as u16 + 5);
    f.render_widget(Clear, popup);
    let block = Block::bordered()
        .title(" Commands ")
        .border_style(Style::new().fg(accent()));
    let inner = block.inner(popup);
    f.render_widget(block, popup);
    let [input, list] = Layout::vertical([Constraint::Length(2), Constraint::Min(0)]).areas(inner);
    f.render_widget(
        Block::new().borders(Borders::BOTTOM).border_style(DIM),
        input,
    );
    let [marker, field] = Layout::horizontal([Constraint::Length(2), Constraint::Fill(1)])
        .areas(Rect { height: 1, ..input });
    f.render_widget(Span::styled("› ", Style::new().fg(accent())), marker);
    let caret = super::text::field(f, field, &palette.query);
    f.set_cursor_position(caret);
    let items: Vec<ListItem> = palette
        .filtered
        .iter()
        .map(|&i| {
            let item = &palette.items[i];
            let key = item
                .cmd
                .binding(app.mode)
                .and_then(|(context, action)| app.keymap.first_key(context, action))
                .unwrap_or_default();
            // The key sits at the right edge, after the two columns of the cursor.
            let room = (list.width as usize).saturating_sub(2);
            let pad = room.saturating_sub(item.label.chars().count() + key.chars().count());
            ListItem::new(Line::from(vec![
                Span::raw(item.label.clone()),
                Span::raw(" ".repeat(pad)),
                Span::styled(key, DIM),
            ]))
        })
        .collect();
    f.render_stateful_widget(
        List::new(items)
            .highlight_style(SELECTED)
            .highlight_symbol("▌ "),
        list,
        &mut ListState::default()
            .with_offset(
                palette
                    .state
                    .offset(palette.filtered.len(), list.height as usize),
            )
            .with_selected(palette.state.selected()),
    );
    list.height as usize
}

/// The search query's keys: text entry, so not remappable.
const QUERY_KEYS: &[(&str, &str)] = &[
    (
        "type",
        "fuzzy filter; fzf syntax: 'exact ^prefix suffix$ !not",
    ),
    ("← → ^B ^F", "move the caret; with alt or ctrl, by word"),
    ("^A ^E home end", "caret to the start / end"),
    (
        "⌫ del ^W ^U",
        "delete before / after the caret, a word, all",
    ),
    (
        "esc",
        "leave the query: keys act on the results, / comes back",
    ),
    (
        "",
        "the results' keys that are not letters work while typing",
    ),
];

fn key_row(keys: &str, what: &str) -> Line<'static> {
    Line::from(vec![
        Span::styled(
            format!("  {keys:<18}"),
            Style::new().add_modifier(Modifier::BOLD),
        ),
        Span::raw(what.to_owned()),
    ])
}

fn section(title: &str) -> Line<'static> {
    Line::styled(
        title.to_owned(),
        Style::new().fg(accent()).add_modifier(Modifier::BOLD),
    )
}

/// The help body, generated from the keymap in effect.
pub fn help_lines(keymap: &Keymap) -> Vec<Line<'static>> {
    let mut lines = vec![section("Search query")];
    lines.extend(QUERY_KEYS.iter().map(|(k, w)| key_row(k, w)));
    for context in Context::ALL {
        lines.push(Line::raw(""));
        lines.push(section(context.title()));
        for (action, keys) in keymap.bindings(context) {
            let keys: Vec<String> = keys.iter().map(|k| k.short()).collect();
            lines.push(key_row(&keys.join(" "), action.description_in(context)));
        }
    }
    lines.push(Line::raw(""));
    lines.push(Line::styled(
        "Remap keys in ~/.config/vlt/config.toml, see docs/keys.md. vlt never writes to Vault.",
        DIM,
    ));
    lines
}

/// Draws the help scrolled by `scroll` lines; returns its body height and line count.
pub fn help(f: &mut Frame, area: Rect, app: &App, scroll: usize) -> (usize, usize) {
    let lines = help_lines(&app.keymap);
    let count = lines.len();
    let popup = centered(area, 84, count as u16 + 2);
    let height = popup.height.saturating_sub(2) as usize;
    f.render_widget(Clear, popup);
    let title = if count > height {
        " Keys · j/k scroll · any other key closes "
    } else {
        " Keys · any key closes "
    };
    let block = Block::bordered()
        .title(title)
        .border_style(Style::new().fg(accent()));
    let scroll = scroll.min(count.saturating_sub(height)) as u16;
    f.render_widget(
        Paragraph::new(lines).block(block).scroll((scroll, 0)),
        popup,
    );
    (height, count)
}
