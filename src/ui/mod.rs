mod browse;
mod detail;
mod log;
mod overlay;
mod preview;
mod search;
pub mod text;

use std::cell::Cell;
use std::ops::Range;
use std::time::{Instant, SystemTime};

use ratatui::Frame;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{ListState, Paragraph};

use crate::app::{App, CrawlState, Cursor, Focus, Mode, TokenState, Viewport};
use crate::input::Input;
use crate::keymap::{Action, Context};
use crate::share::Format;

/// Vault's brand yellow (#FFD814), unless the profile sets its own colour.
const VAULT_YELLOW: Color = Color::Rgb(255, 216, 20);
pub(crate) const DIM: Style = Style::new().fg(Color::DarkGray);

thread_local! {
    /// The frame's accent colour. Set by `draw` from the app, so that the many small
    /// helpers that style a heading or a key don't all need the app passed in.
    static ACCENT: Cell<Color> = const { Cell::new(VAULT_YELLOW) };
}

pub(crate) fn accent() -> Color {
    ACCENT.with(Cell::get)
}

/// The characters a search matched.
pub(crate) fn match_style() -> Style {
    Style::new().fg(accent()).add_modifier(Modifier::BOLD)
}
/// A revealed secret value: the terminal's own colour, apart from the yellow keys and
/// the dimmed masks.
pub(crate) const VALUE: Style = Style::new();
pub(crate) const SELECTED: Style = Style::new()
    .bg(Color::Rgb(45, 50, 60))
    .add_modifier(Modifier::BOLD);

/// The rows a `height`-row list over `len` rows shows, and the state to draw just
/// those rows with. Lists build items for this window only: styling every row of a
/// large index on each frame costs tens of milliseconds for rows nobody sees.
pub(crate) fn window(cursor: &Cursor, len: usize, height: usize) -> (Range<usize>, ListState) {
    let offset = cursor.offset(len, height);
    let rows = offset..(offset + height).min(len);
    // The cursor is always inside the window; clamping only guards the arithmetic.
    let selected = cursor
        .selected()
        .map(|s| s.saturating_sub(offset).min(rows.len().saturating_sub(1)));
    (rows, ListState::default().with_selected(selected))
}

/// Draws a frame. Rendering only reads the app; it returns what it measured, for the
/// next key press to page and scroll by.
pub fn draw(f: &mut Frame, app: &App) -> Viewport {
    ACCENT.with(|a| a.set(app.accent.unwrap_or(VAULT_YELLOW)));
    let mut viewport = app.viewport;
    let area = f.area();
    let [header, body, footer] = Layout::vertical([
        Constraint::Length(1),
        Constraint::Min(1),
        Constraint::Length(1),
    ])
    .areas(area);
    draw_header(f, header, app);
    match app.mode {
        Mode::Search => viewport.list_height = search::draw(f, body, app),
        Mode::Browse => viewport.list_height = browse::draw(f, body, app),
        Mode::Detail => viewport.detail_height = detail::draw(f, body, app),
    }
    draw_footer(f, footer, app);
    if app.palette.is_some() {
        viewport.picker_height = overlay::palette(f, area, app);
    }
    if let Some(scroll) = app.help {
        (viewport.help_height, viewport.help_lines) = overlay::help(f, area, app, scroll);
    }
    if let Some(panel) = app.log_panel {
        (viewport.log_height, viewport.log_lines) = log::draw(f, area, app, panel);
    }
    viewport
}

/// Left and right aligned lines on one row; the right part is dropped if it
/// does not fit.
fn split_row(f: &mut Frame, area: Rect, left: Line, right: Line) {
    let right_width = right.width() as u16;
    if right_width + left.width() as u16 + 2 <= area.width {
        let [l, r] =
            Layout::horizontal([Constraint::Min(0), Constraint::Length(right_width)]).areas(area);
        f.render_widget(Paragraph::new(left), l);
        f.render_widget(Paragraph::new(right), r);
    } else {
        f.render_widget(Paragraph::new(left), area);
    }
}

fn draw_header(f: &mut Frame, area: Rect, app: &App) {
    let mut left = Line::from(vec![
        Span::styled(
            " vlt ",
            Style::new()
                .fg(Color::Black)
                .bg(accent())
                .add_modifier(Modifier::BOLD),
        ),
        Span::raw(" "),
        Span::styled(
            app.profile_name().to_owned(),
            Style::new().add_modifier(Modifier::BOLD),
        ),
        Span::styled(format!("  {}", app.addr), DIM),
    ]);
    if let Some(scope) = &app.scope {
        left.push_span(Span::styled(
            format!("  path: {}", scope.label()),
            Style::new().fg(accent()),
        ));
    }
    let token = match &app.token {
        TokenState::Checking => Span::styled("○ checking token… ", DIM),
        TokenState::Valid {
            expires_at: Some(at),
            ..
        } if *at <= Instant::now() => Span::styled(
            "● token expired, run vault login then ^R ",
            Style::new().fg(Color::Red),
        ),
        TokenState::Valid { name, expires_at } => {
            let ttl = expires_at
                .map(|at| format!(" · {}", text::duration(at - Instant::now())))
                .unwrap_or_default();
            Span::styled(format!("● {name}{ttl} "), Style::new().fg(Color::Green))
        }
        TokenState::Invalid(_) => Span::styled(
            "● no valid token, run vault login then ^R ",
            Style::new().fg(Color::Red),
        ),
        TokenState::Missing(_) => Span::styled(
            "● no token for this server, see L ",
            Style::new().fg(Color::Red),
        ),
    };
    split_row(f, area, left, Line::from(token));
}

fn index_status(app: &App) -> Vec<Span<'static>> {
    let mut spans = Vec::new();
    if let CrawlState::Running(p) = app.crawl {
        spans.push(Span::styled(
            format!("⟳ indexing… {} dirs · {} secrets", p.dirs, p.secrets),
            Style::new().fg(Color::Yellow),
        ));
        if app.index.indexed_at.is_none() {
            return spans;
        }
        spans.push(Span::styled(" │ ", DIM));
    }
    match app.index.indexed_at {
        None if app.crawl_error.is_some() => spans.push(Span::styled(
            "no index, see error above (^R to retry)",
            Style::new().fg(Color::Red),
        )),
        None => spans.push(Span::styled("no index yet", DIM)),
        Some(at) => {
            let age = SystemTime::now().duration_since(at).unwrap_or_default();
            spans.push(Span::raw(format!("{} secrets", app.index.entries.len())));
            spans.push(Span::styled(format!(" · indexed {}", text::ago(age)), DIM));
            if app.crawl_error.is_some() {
                spans.push(Span::styled(
                    " · refresh failed",
                    Style::new().fg(Color::Red),
                ));
            } else if app.offline && app.crawl == CrawlState::Idle {
                spans.push(Span::styled(
                    " · offline (^R)",
                    Style::new().fg(Color::Yellow),
                ));
            } else if app.is_stale() && app.crawl == CrawlState::Idle {
                spans.push(Span::styled(
                    " · stale (^R)",
                    Style::new().fg(Color::Yellow),
                ));
            }
            let n = app.index.unlisted_below_roots();
            if n > 0 {
                spans.push(Span::styled(
                    format!(" · {n} dir{} not listable", if n == 1 { "" } else { "s" }),
                    DIM,
                ));
            }
        }
    }
    spans
}

fn draw_footer(f: &mut Frame, area: Rect, app: &App) {
    if let Some(prompt) = &app.prompt {
        draw_prompt(f, area, prompt);
        return;
    }
    let left = match &app.flash {
        Some(flash) => {
            let color = if flash.error {
                Color::Red
            } else {
                Color::Green
            };
            Line::from(Span::styled(
                format!(" {}", flash.text),
                Style::new().fg(color),
            ))
        }
        None => {
            let mut spans = vec![Span::raw(" ")];
            spans.extend(index_status(app));
            Line::from(spans)
        }
    };
    let room = (area.width as usize).saturating_sub(left.width() + 2);
    let hint = fit_hints(&hints(app), room);
    split_row(f, area, left, Line::from(Span::styled(hint, DIM)));
}

/// The `:` prompt, in place of the footer; long input scrolls with the caret.
fn draw_prompt(f: &mut Frame, area: Rect, prompt: &Input) {
    let hint = Line::from(Span::styled("⏎ go · esc cancel ", DIM));
    let [marker, field, _, hint_area] = Layout::horizontal([
        Constraint::Length(3),
        Constraint::Fill(1),
        Constraint::Length(2),
        Constraint::Length(hint.width() as u16),
    ])
    .areas(Rect { height: 1, ..area });
    f.render_widget(Span::styled(" : ", Style::new().fg(accent())), marker);
    f.render_widget(hint, hint_area);
    let caret = text::field(f, field, prompt);
    f.set_cursor_position(caret);
}

/// `(key, label)` pairs for the footer, most useful first, from the keymap in effect.
fn hints(app: &App) -> Vec<(String, &'static str)> {
    let km = &app.keymap;
    let bound = |context: Context, action: Action| {
        km.first_key(context, action)
            .map(|key| (key, action.hint()))
    };
    // While typing, only keys that are not text reach the bindings.
    let typed = |context: Context, action: Action| {
        km.keys_for(context, action)
            .iter()
            .find(|k| !k.is_text())
            .map(|k| (k.short(), action.hint()))
    };
    let list = |a| bound(Context::List, a);
    let global = |a| bound(Context::Global, a);
    let detail = |a| bound(Context::Detail, a);
    let hints: Vec<Option<(String, &'static str)>> = match app.mode {
        Mode::Search if app.focus == Focus::Query => vec![
            typed(Context::List, Action::Open),
            Some(("esc".into(), "results")),
            typed(Context::List, Action::ToggleBrowse),
            typed(Context::Global, Action::Palette),
            typed(Context::Global, Action::Help),
        ],
        Mode::Search => vec![
            list(Action::Open),
            list(Action::Search),
            list(Action::ToggleBrowse),
            list(Action::TogglePreview),
            global(Action::CopyPath),
            global(Action::Go),
            global(Action::Palette),
            global(Action::Quit),
            global(Action::Help),
        ],
        Mode::Browse => vec![
            list(Action::Open),
            list(Action::Parent),
            list(Action::Search),
            list(Action::TogglePreview),
            global(Action::CopyPath),
            global(Action::Quit),
            global(Action::Help),
        ],
        Mode::Detail if app.detail.as_ref().is_some_and(|d| d.view.is_some()) => vec![
            detail(Action::RevealAll),
            detail(Action::CopyValue).map(|(k, _)| (k, "copy all")),
            if app.detail.as_ref().and_then(|d| d.view) == Some(Format::Json) {
                detail(Action::ShowYaml)
            } else {
                detail(Action::ShowJson)
            },
            detail(Action::Back).map(|(k, _)| (k, "fields")),
            global(Action::Help),
        ],
        Mode::Detail => vec![
            detail(Action::Reveal),
            detail(Action::RevealAll),
            detail(Action::CopyValue),
            detail(Action::Back),
            detail(Action::ShowJson),
            detail(Action::ShowYaml),
            global(Action::CopyPath),
            detail(Action::BrowseHere),
            global(Action::Help),
        ],
    };
    hints.into_iter().flatten().collect()
}

/// As many hints as fit in `room` columns. The last one (help) is kept; the ones just
/// before it, the least useful, go first.
fn fit_hints(hints: &[(String, &str)], room: usize) -> String {
    let mut parts: Vec<String> = hints.iter().map(|(k, l)| format!("{k} {l}")).collect();
    while !parts.is_empty() {
        let line = format!("{} ", parts.join(" · "));
        if line.chars().count() <= room {
            return line;
        }
        parts.remove(parts.len().saturating_sub(2));
    }
    String::new()
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use ratatui::Terminal;
    use ratatui::backend::TestBackend;
    use ratatui::buffer::Buffer;

    use super::*;
    use crate::app::{Cursor, Mode};
    use crate::index::{Index, Node, NodeKind};
    use crate::search::Hit;

    const ROWS: usize = 10_000;

    fn cursor_at(selected: Option<usize>) -> Cursor {
        let mut cursor = Cursor::default();
        cursor.select(selected);
        cursor
    }

    #[test]
    fn window_of_a_short_list_is_all_of_it() {
        let (rows, state) = window(&cursor_at(Some(3)), 5, 20);
        assert_eq!(rows, 0..5);
        assert_eq!(state.offset(), 0);
        assert_eq!(state.selected(), Some(3));
    }

    #[test]
    fn window_deep_in_a_long_list_holds_only_the_visible_rows() {
        let cursor = cursor_at(Some(90_000));
        let offset = cursor.offset(100_000, 40);
        let (rows, state) = window(&cursor, 100_000, 40);
        assert_eq!(rows, offset..offset + 40);
        assert_eq!(state.offset(), 0);
        assert_eq!(state.selected(), Some(90_000 - offset));
    }

    #[test]
    fn window_at_the_end_and_without_a_selection() {
        let (rows, state) = window(&cursor_at(Some(99)), 100, 10);
        assert_eq!(rows, 90..100);
        assert_eq!(state.selected(), Some(9));
        let (rows, state) = window(&cursor_at(None), 100, 10);
        assert_eq!(rows, 0..10);
        assert_eq!(state.selected(), None);
    }

    fn app() -> App {
        let (mut app, _) = App::new(
            vec!["dev".into()],
            0,
            "https://v".into(),
            Duration::from_secs(1800),
            Some(Index::default()),
            true,
        );
        app.crawl = CrawlState::Idle;
        app.preview = false;
        // The window tests below read whole paths.
        app.leaf_first = false;
        app
    }

    fn render(app: &App) -> Buffer {
        let mut terminal = Terminal::new(TestBackend::new(60, 20)).unwrap();
        terminal.draw(|f| _ = draw(f, app)).unwrap();
        terminal.backend().buffer().clone()
    }

    fn row(buf: &Buffer, y: u16) -> String {
        (0..buf.area.width)
            .map(|x| buf[(x, y)].symbol())
            .collect::<String>()
            .trim_end()
            .to_owned()
    }

    /// The list starts below the header (1 row) and the query (2 rows), and stops
    /// above the footer: 16 rows on a 20-row terminal.
    const LIST_TOP: u16 = 3;
    const LIST_HEIGHT: usize = 16;

    /// Checks the drawn list is rows `offset..` of `labels`, with the cursor's row
    /// marked and highlighted.
    fn assert_window(buf: &Buffer, cursor: &Cursor, label: impl Fn(usize) -> String) {
        let offset = cursor.offset(ROWS, LIST_HEIGHT);
        assert!(offset > 0, "the test must scroll");
        let selected = cursor.selected().unwrap();
        for i in 0..LIST_HEIGHT {
            let y = LIST_TOP + i as u16;
            let mark = if offset + i == selected { "▌ " } else { "  " };
            assert_eq!(row(buf, y), format!("{mark}{}", label(offset + i)));
            let bg = buf[(5, y)].bg;
            assert_eq!(
                bg == SELECTED.bg.unwrap(),
                offset + i == selected,
                "row {i}"
            );
        }
    }

    #[test]
    fn search_draws_the_right_window_deep_in_a_long_list() {
        let mut app = app();
        app.paths = (0..ROWS).map(|i| format!("secret/s{i:05}")).collect();
        app.hits = (0..ROWS).map(|idx| Hit { idx, score: 0 }).collect();
        app.search_state.select(Some(9_000));
        let buf = render(&app);
        assert_window(&buf, &app.search_state, |i| format!("secret/s{i:05}"));
    }

    #[test]
    fn the_palette_shows_each_commands_key_at_the_right_edge() {
        use crate::app::{Palette, PaletteCmd, PaletteItem};
        let mut app = app();
        app.palette = Some(Palette {
            items: vec![PaletteItem {
                label: "Quit".into(),
                cmd: PaletteCmd::Quit,
            }],
            filtered: vec![0],
            ..Palette::default()
        });
        // A selected row reserves the two columns of the cursor, as in real use.
        app.palette.as_mut().unwrap().state.select(Some(0));
        let buf = render(&app);
        let line = (0..20)
            .map(|y| row(&buf, y))
            .find(|r| r.contains("Quit"))
            .expect("the Quit row");
        assert!(line.contains("Quit"), "{line}");
        assert!(
            line.ends_with("q │"),
            "a column of air before the border: {line}"
        );
    }

    #[test]
    fn the_directory_preview_lists_what_is_inside() {
        use crate::index::SecretEntry;
        let mut app = app();
        app.preview = true;
        app.mode = Mode::Browse;
        app.index = std::sync::Arc::new(Index {
            mounts: vec!["secret".into()],
            entries: ["app/db", "app/sub/key", "app/token"]
                .map(|path| SecretEntry {
                    mount: "secret".into(),
                    path: path.into(),
                })
                .into(),
            ..Index::default()
        });
        app.browse.mount = Some("secret".into());
        app.browse.nodes = app.index.children(Some("secret"), "");
        app.browse.state.select(Some(0));
        let buf = render(&app);
        let text: Vec<String> = (0..20).map(|y| row(&buf, y)).collect();
        for want in ["directory · 3 secrets below", "▸ sub/", "db", "token"] {
            assert!(text.iter().any(|l| l.contains(want)), "{want}: {text:#?}");
        }
    }

    #[test]
    fn browser_directory_rows_show_how_many_secrets_are_below() {
        use crate::index::SecretEntry;
        let mut app = app();
        app.mode = Mode::Browse;
        app.index = std::sync::Arc::new(Index {
            mounts: vec!["secret".into()],
            entries: ["a/one", "a/two", "b/one"]
                .map(|path| SecretEntry {
                    mount: "secret".into(),
                    path: path.into(),
                })
                .into(),
            ..Index::default()
        });
        app.browse.mount = Some("secret".into());
        app.browse.nodes = app.index.children(Some("secret"), "");
        app.browse.state.select(Some(0));
        let buf = render(&app);
        let rows: Vec<String> = (0..20).map(|y| row(&buf, y)).collect();
        let find = |name: &str| rows.iter().find(|r| r.contains(name)).expect(name);
        assert!(find("▸ a/").ends_with('2'), "{rows:#?}");
        assert!(find("▸ b/").ends_with('1'), "{rows:#?}");
    }

    #[test]
    fn leaf_first_results_show_the_name_before_its_directories() {
        let mut app = app();
        app.leaf_first = true;
        app.paths = vec![
            "secret/apps/prod/db".into(),
            "secret/apps/prod/api-key".into(),
        ];
        app.hits = (0..2).map(|idx| Hit { idx, score: 0 }).collect();
        app.search_state.select(Some(0));
        let buf = render(&app);
        assert_eq!(row(&buf, LIST_TOP), "▌ db       secret/apps/prod");
        assert_eq!(row(&buf, LIST_TOP + 1), "  api-key  secret/apps/prod");
    }

    #[test]
    fn browse_draws_the_right_window_deep_in_a_long_list() {
        let mut app = app();
        app.mode = Mode::Browse;
        app.browse.mount = Some("secret".into());
        app.browse.nodes = (0..ROWS)
            .map(|i| Node {
                kind: NodeKind::Secret,
                name: format!("n{i:05}"),
            })
            .collect();
        app.browse.state.select(Some(7_000));
        let buf = render(&app);
        assert_window(&buf, &app.browse.state, |i| format!("  n{i:05}"));
    }
}
