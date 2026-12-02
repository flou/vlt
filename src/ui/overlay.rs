use ratatui::Frame;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Clear, List, ListItem, ListState, Paragraph};

use super::{DIM, SELECTED, accent};
use crate::app::{App, Mode};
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
            // The key sits at the right edge, after the two columns of the cursor and
            // with one column of air before the border.
            let room = (list.width as usize).saturating_sub(2 + 1);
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

/// The key column of the help: two columns of indent and room for the longest default
/// binding (`esc q backspace h left`).
const KEY_COL: usize = 24;

/// `text` broken at word boundaries into lines of at most `room` columns (a longer word
/// keeps its own line).
fn wrap_words(text: &str, room: usize) -> Vec<String> {
    let mut chunks: Vec<String> = vec![String::new()];
    for word in text.split_whitespace() {
        let last = chunks.last_mut().expect("starts with one chunk");
        if !last.is_empty() && last.chars().count() + 1 + word.chars().count() > room {
            chunks.push(word.to_owned());
        } else {
            if !last.is_empty() {
                last.push(' ');
            }
            last.push_str(word);
        }
    }
    chunks
}

/// A key row, its description wrapped at word boundaries to the `inner` columns the popup
/// has, continuation lines indented under the first word of the description.
fn key_row(keys: &str, what: &str, inner: usize) -> Vec<Line<'static>> {
    let keys_cols = format!("  {keys}").chars().count();
    let indent = KEY_COL.max(keys_cols + 1);
    let room = inner.saturating_sub(indent).max(10);
    let chunks = wrap_words(what, room);
    chunks
        .into_iter()
        .enumerate()
        .map(|(i, chunk)| {
            let lead = if i == 0 {
                Span::styled(
                    format!("  {keys:<width$}", width = indent - 2),
                    Style::new().add_modifier(Modifier::BOLD),
                )
            } else {
                Span::raw(" ".repeat(indent))
            };
            Line::from(vec![lead, Span::raw(chunk)])
        })
        .collect()
}

fn section(title: &str) -> Line<'static> {
    Line::styled(
        title.to_owned(),
        Style::new().fg(accent()).add_modifier(Modifier::BOLD),
    )
}

/// The help body, generated from the keymap in effect. The keys of the screen the user
/// came from come first, so the popup answers "what can I do here" without scrolling.
pub fn help_lines(keymap: &Keymap, mode: Mode, inner: usize) -> Vec<Line<'static>> {
    let here = match mode {
        Mode::Detail => Context::Detail,
        Mode::Search | Mode::Browse => Context::List,
    };
    let mut lines = Vec::new();
    let query = |lines: &mut Vec<Line<'static>>| {
        if !lines.is_empty() {
            lines.push(Line::raw(""));
        }
        lines.push(section("Search query"));
        lines.extend(QUERY_KEYS.iter().flat_map(|(k, w)| key_row(k, w, inner)));
    };
    let context = |lines: &mut Vec<Line<'static>>, context: Context| {
        if !lines.is_empty() {
            lines.push(Line::raw(""));
        }
        lines.push(section(context.title()));
        for (action, keys) in keymap.bindings(context) {
            let keys: Vec<String> = keys.iter().map(|k| k.short()).collect();
            lines.extend(key_row(
                &keys.join(" "),
                action.description_in(context),
                inner,
            ));
        }
    };
    if mode == Mode::Search {
        query(&mut lines);
    }
    context(&mut lines, here);
    for other in Context::ALL.into_iter().filter(|c| *c != here) {
        context(&mut lines, other);
    }
    if mode != Mode::Search {
        query(&mut lines);
    }
    lines.push(Line::raw(""));
    lines.extend(
        wrap_words(
            "Remap keys in ~/.config/vlt/config.toml, see docs/keys.md. vlt never writes to Vault.",
            inner,
        )
        .into_iter()
        .map(|line| Line::styled(line, DIM)),
    );
    lines
}

/// Draws the help scrolled by `scroll` lines; returns its body height and line count.
pub fn help(f: &mut Frame, area: Rect, app: &App, scroll: usize) -> (usize, usize) {
    // The popup is at most 84 columns wide, less its border; wrap to what it really has.
    let inner = usize::from(84.min(area.width.saturating_sub(2))).saturating_sub(2);
    let lines = help_lines(&app.keymap, app.mode, inner);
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

#[cfg(test)]
mod tests {
    use super::*;

    fn first_section(mode: Mode) -> String {
        help_lines(&Keymap::default(), mode, 82)[0].to_string()
    }

    #[test]
    fn help_starts_with_the_keys_of_the_screen_it_was_opened_from() {
        assert_eq!(first_section(Mode::Search), "Search query");
        assert_eq!(first_section(Mode::Browse), "Results and browser");
        assert_eq!(first_section(Mode::Detail), "Secret");
    }

    #[test]
    fn no_help_line_is_wider_than_the_popup_and_no_word_is_lost() {
        for inner in [82, 60, 44] {
            let lines = help_lines(&Keymap::default(), Mode::Detail, inner);
            for line in &lines {
                assert!(
                    line.width() <= inner,
                    "{} columns in {inner}: {line}",
                    line.width()
                );
            }
            let text: String = lines
                .iter()
                .map(|l| l.to_string())
                .collect::<Vec<_>>()
                .join(" ");
            let words: Vec<&str> = text.split_whitespace().collect();
            // A description that was wrapped keeps its words, in order.
            for phrase in ["clipboard auto-clears)", "back to the fields)"] {
                let want: Vec<&str> = phrase.split_whitespace().collect();
                assert!(
                    words.windows(want.len()).any(|w| w == want.as_slice()),
                    "{phrase:?} lost at width {inner}"
                );
            }
        }
    }
}
