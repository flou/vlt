//! Fixtures shared by the tests of the `app` submodules.

use std::time::{Duration, SystemTime};

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use secrecy::SecretString;

use super::*;
use crate::index::DirRef;
use crate::index::crawler::Progress;
use crate::vault::{SecretData, VaultError};

pub(super) fn entry(path: &str) -> SecretEntry {
    SecretEntry {
        mount: "secrets".into(),
        path: path.into(),
    }
}

pub(super) fn sample_index() -> Index {
    Index {
        mounts: vec!["secrets".into()],
        entries: vec![
            entry("prd/payments/stripe/api"),
            entry("prd/payments/stripe/webhook"),
            entry("stg/payments/stripe/api"),
        ],
        unlisted: vec![DirRef {
            mount: "secrets".into(),
            dir: "locked/".into(),
        }],
        indexed_at: Some(SystemTime::now()),
    }
}

pub(super) fn app() -> App {
    let (mut app, _) = App::new(
        vec!["staging".into(), "playground".into()],
        0,
        "https://v".into(),
        Duration::from_secs(1800),
        Some(sample_index()),
        false,
    );
    app.crawl = CrawlState::Idle;
    app
}

pub(super) fn app_at(addr: &str) -> App {
    App::new(
        vec!["p".into()],
        0,
        addr.into(),
        Duration::from_secs(1800),
        Some(sample_index()),
        false,
    )
    .0
}

pub(super) fn key(code: KeyCode) -> Action {
    Action::Key(KeyEvent::from(code))
}

pub(super) fn ctrl(c: char) -> Action {
    Action::Key(KeyEvent::new(KeyCode::Char(c), KeyModifiers::CONTROL))
}

pub(super) fn type_str(app: &mut App, s: &str) {
    for c in s.chars() {
        app.update(key(KeyCode::Char(c)));
    }
}

pub(super) fn read_generation(effects: &[Effect]) -> u64 {
    match effects {
        [Effect::Send(Command::ReadSecret { generation, .. })] => *generation,
        other => panic!("expected a ReadSecret effect, got {other:?}"),
    }
}

pub(super) fn secret(fields: &[(&str, &str)]) -> SecretData {
    SecretData {
        fields: fields
            .iter()
            .map(|(k, v)| (k.to_string(), SecretString::from(v.to_string())))
            .collect(),
        version: Some(3),
        created_time: None,
    }
}

pub(super) fn hit_paths(app: &App) -> Vec<String> {
    app.hits.iter().map(|h| app.paths[h.idx].clone()).collect()
}

pub(super) fn starts_crawling(effects: &[Effect]) -> bool {
    effects
        .iter()
        .any(|e| matches!(e, Effect::Send(Command::Crawl)))
}

/// Opens the webhook secret with `fields` loaded, ready for detail keys.
pub(super) fn open_secret(fields: &[(&str, &str)]) -> App {
    let mut app = app();
    type_str(&mut app, "webhook");
    let generation = read_generation(&app.update(key(KeyCode::Enter)));
    app.update(Action::Event(AppEvent::Secret {
        generation,
        entry: entry("prd/payments/stripe/webhook"),
        result: Ok(secret(fields)),
    }));
    app
}

/// Opens `prd/payments/stripe/webhook` and delivers its (version 3) contents.
pub(super) fn app_with_open_secret() -> App {
    let mut app = app();
    type_str(&mut app, "webhook");
    let generation = read_generation(&app.update(key(KeyCode::Enter)));
    app.update(Action::Event(AppEvent::Secret {
        generation,
        entry: entry("prd/payments/stripe/webhook"),
        result: Ok(secret(&[("A", "1")])),
    }));
    app
}

pub(super) fn palette_labels(app: &App) -> Vec<String> {
    let palette = app.palette.as_ref().expect("palette is open");
    palette.items.iter().map(|i| i.label.clone()).collect()
}

pub(super) fn meta_at(version: u64) -> Result<SecretMeta, VaultError> {
    Ok(SecretMeta {
        current_version: Some(version),
        ..SecretMeta::default()
    })
}

/// Searches "api" and selects the second hit, `stg/payments/stripe/api`.
pub(super) fn app_with_stg_api_selected() -> App {
    let mut app = app();
    type_str(&mut app, "api");
    app.update(key(KeyCode::Down));
    assert_eq!(app.current_entry(), Some(entry("stg/payments/stripe/api")));
    app
}

pub(super) fn finish_crawl_with(app: &mut App, index: Index) {
    app.crawl = CrawlState::Running(Progress::default());
    app.update(Action::Event(AppEvent::CrawlDone(Ok(index))));
}

pub(super) fn assert_paths_in_sync(app: &App) {
    assert_eq!(app.paths, app.index.full_paths());
    let fresh = Searcher::default().search(app.query.value(), &app.paths);
    assert_eq!(app.hits, fresh);
}

pub(super) fn secret_event(app: &mut App, path: &str, result: Result<SecretData, VaultError>) {
    let generation = read_generation(&app.go(&format!("secrets/{path}")));
    app.update(Action::Event(AppEvent::Secret {
        generation,
        entry: entry(path),
        result,
    }));
}

pub(super) fn first_crawl_app() -> App {
    let (app, effects) = App::new(
        vec!["staging".into()],
        0,
        "https://v".into(),
        Duration::from_secs(1800),
        None,
        false,
    );
    assert!(starts_crawling(&effects));
    app
}

pub(super) fn batch(paths: &[&str]) -> Action {
    Action::Event(AppEvent::CrawlBatch(
        paths.iter().map(|p| entry(p)).collect(),
    ))
}

pub(super) fn selected_path(app: &App) -> Option<String> {
    let hit = app.hits.get(app.search_state.selected()?)?;
    app.paths.get(hit.idx).cloned()
}
