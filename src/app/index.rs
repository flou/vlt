//! Keeping the index, the search hits and the browse listing in step: crawls, index
//! swaps and single-secret edits.

use std::sync::Arc;
use std::time::{Duration, Instant};

use super::{App, Effect};
use crate::index::crawler::Progress;
use crate::index::{Index, SecretEntry, diff_counts};
use crate::search::{Hit, Narrowing};
use crate::worker::Command;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CrawlState {
    Idle,
    Running(Progress),
}

/// How the last finished crawl went.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CrawlSummary {
    pub took: Duration,
    pub dirs: usize,
    pub ok: bool,
}

/// A search selection remembered across an edit of `paths`.
struct Kept {
    idx: usize,
    path: String,
}

impl App {
    pub(super) fn start_crawl(&mut self, manual: bool) -> Vec<Effect> {
        if let CrawlState::Running(_) = self.crawl {
            if manual {
                self.flash("Already indexing…", false);
            }
            return Vec::new();
        }
        self.crawl = CrawlState::Running(Progress::default());
        self.last_crawl = Some(Instant::now());
        let mut effects = Vec::new();
        if manual {
            self.metadata.clear();
            effects.push(Effect::Send(Command::ReloadToken));
            effects.push(Effect::Send(Command::CheckToken));
        }
        effects.push(Effect::Send(Command::Crawl));
        effects
    }

    /// Add secrets a running first crawl has found so far, so they are
    /// searchable now. Ignored once a finished index exists (a saved one, or an
    /// earlier crawl), which stays in place until `CrawlDone` replaces it: the
    /// final result is authoritative either way. A partial index keeps
    /// `indexed_at` unset, so it never counts as a finished one.
    pub(super) fn merge_crawl_batch(&mut self, entries: Vec<SecretEntry>) {
        if !matches!(self.crawl, CrawlState::Running(_)) || self.index.indexed_at.is_some() {
            return;
        }
        let index = Arc::make_mut(&mut self.index);
        index.entries.extend(entries);
        index.entries.sort_unstable();
        index.entries.dedup();
        // A cursor still on the first row has not been moved by the user. Following
        // its secret would carry it down the list as entries that sort earlier
        // arrive, so keep it on the top row instead.
        let at_top = matches!(self.search_state.selected(), None | Some(0));
        self.reindex_paths();
        if at_top && !self.hits.is_empty() {
            self.search_state.select(Some(0));
        }
    }

    pub(super) fn finish_crawl(&mut self, ok: bool) {
        if let (CrawlState::Running(p), Some(started)) = (self.crawl, self.last_crawl) {
            self.last_crawl_summary = Some(CrawlSummary {
                took: started.elapsed(),
                dirs: p.dirs,
                ok,
            });
        }
        self.crawl = CrawlState::Idle;
    }

    pub(super) fn install_index(&mut self, index: Index) {
        self.index = Arc::new(index);
        self.reindex_paths();
    }

    /// Swap in a fresh index, keeping the user's place and reporting changes.
    pub(super) fn replace_index(&mut self, index: Index) {
        let had_index = self.index.indexed_at.is_some();
        let (added, removed) = diff_counts(&self.index.entries, &index.entries);
        if had_index && (added > 0 || removed > 0) {
            self.flash(format!("Index updated: +{added} −{removed}"), false);
        }
        if added == 0 && removed == 0 {
            // Same secrets (both lists are sorted and unique), so `paths`, the hits
            // and the search selection stay valid; only the browser can differ,
            // through the unlisted directories.
            self.index = Arc::new(index);
            let keep_node = self.selected_node().cloned();
            self.refresh_browse(keep_node.as_ref());
        } else {
            self.install_index(index);
        }
    }

    /// Rebuild the search and browse listings after the index changed, keeping
    /// the selected secret (or node) rather than the selected row.
    fn reindex_paths(&mut self) {
        // The hits index into `paths`, not into the (already changed) index,
        // so read the selection from `paths` before replacing it.
        let keep_hit = self
            .search_state
            .selected()
            .and_then(|i| self.hits.get(i))
            .and_then(|h| self.paths.get(h.idx))
            .cloned();
        let keep_node = self.selected_node().cloned();
        self.paths = self.index.full_paths();
        self.search_memo = Narrowing::default();
        self.run_search(keep_hit.as_deref());
        self.refresh_browse(keep_node.as_ref());
    }

    /// The index gained the entry at `at`: add its path at the same position
    /// instead of rebuilding every path, and keep the selection on its secret.
    pub(super) fn paths_inserted(&mut self, at: usize) {
        let keep = self.selection_before_edit();
        let path = self.index.entries[at].full_path();
        self.paths.insert(at, path);
        self.after_paths_edit(
            keep,
            |old| Some(old + usize::from(old >= at)),
            |hits| {
                hits.insert(at, Hit { idx: at, score: 0 });
                for h in &mut hits[at + 1..] {
                    h.idx += 1;
                }
            },
        );
    }

    /// The index lost the entry that was at `at`: the mirror of `paths_inserted`.
    pub(super) fn paths_removed(&mut self, at: usize) {
        let keep = self.selection_before_edit();
        self.paths.remove(at);
        self.after_paths_edit(
            keep,
            |old| (old != at).then(|| old - usize::from(old > at)),
            |hits| {
                hits.remove(at);
                for h in &mut hits[at..] {
                    h.idx -= 1;
                }
            },
        );
    }

    /// The selected hit (its index into `paths` and its path) and the selected
    /// browse node, read before `paths` changes.
    fn selection_before_edit(&self) -> Option<Kept> {
        let idx = self
            .search_state
            .selected()
            .and_then(|i| self.hits.get(i))?
            .idx;
        Some(Kept {
            idx,
            path: self.paths[idx].clone(),
        })
    }

    /// Bring hits and listings in line with an edited `paths`. With an empty
    /// query the hits are every path in order, so they are patched by `patch`
    /// and the selection follows its secret to `moved(old idx)`, or stays on its
    /// row when that is `None` (the secret is gone); otherwise the
    /// query is searched again, as a changed haystack can change any score.
    fn after_paths_edit(
        &mut self,
        keep: Option<Kept>,
        moved: impl Fn(usize) -> Option<usize>,
        patch: impl FnOnce(&mut Vec<Hit>),
    ) {
        let keep_node = self.selected_node().cloned();
        self.search_memo = Narrowing::default();
        if self.query.value().trim().is_empty() {
            let row = self.search_state.selected().unwrap_or(0);
            patch(&mut self.hits);
            let pos = keep.and_then(|k| moved(k.idx)).unwrap_or(row);
            let len = self.hits.len();
            self.search_state
                .select((len > 0).then(|| pos.min(len - 1)));
        } else {
            self.run_search(keep.as_ref().map(|k| k.path.as_str()));
        }
        self.refresh_browse(keep_node.as_ref());
    }

    /// Re-run the query. With `keep`, select that path's hit, or stay on the
    /// same row when it is gone; without it, select the top hit.
    pub(super) fn run_search(&mut self, keep: Option<&str>) {
        let row = self.search_state.selected().unwrap_or(0);
        self.hits =
            self.searcher
                .search_narrowing(self.query.value(), &self.paths, &mut self.search_memo);
        let pos = match keep {
            None => 0,
            Some(path) => self
                .hits
                .iter()
                .position(|h| self.paths[h.idx] == path)
                .unwrap_or(row),
        };
        let len = self.hits.len();
        self.search_state
            .select((len > 0).then(|| pos.min(len - 1)));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::Action;
    use crate::app::test_support::*;
    use crate::search::Searcher;
    use crate::vault::VaultError;
    use crate::worker::AppEvent;
    use crossterm::event::KeyCode;
    use std::time::SystemTime;

    #[test]
    fn typing_narrows_to_the_same_hits_as_a_fresh_search() {
        let mut app = app();
        let mut fresh = Searcher::default();
        for c in "stripe api".chars() {
            type_str(&mut app, &c.to_string());
            let want: Vec<String> = fresh
                .search(app.query.value(), &app.paths)
                .iter()
                .map(|h| app.paths[h.idx].clone())
                .collect();
            assert_eq!(hit_paths(&app), want, "query {:?}", app.query.value());
        }
        assert!(!app.hits.is_empty());
    }

    #[test]
    fn narrowing_sees_paths_added_by_an_index_update() {
        let mut app = app();
        type_str(&mut app, "pay");
        let mut index = sample_index();
        index.insert(entry("new/payments/entry"));
        app.install_index(index);
        type_str(&mut app, "m");
        assert!(
            hit_paths(&app).contains(&"secrets/new/payments/entry".to_string()),
            "{:?}",
            hit_paths(&app)
        );
    }

    #[test]
    fn refreshed_index_keeps_selection_and_reports_diff() {
        let mut app = app();
        type_str(&mut app, "api");
        app.update(key(KeyCode::Down));
        let selected = app.current_entry().unwrap();
        let mut index = sample_index();
        index.entries.insert(0, entry("aaa/new/api"));
        index
            .entries
            .retain(|e| e.path != "prd/payments/stripe/webhook");
        app.crawl = CrawlState::Running(Progress::default());
        let effects = app.update(Action::Event(AppEvent::CrawlDone(Ok(index))));
        assert!(matches!(effects.as_slice(), [Effect::SaveCache]));
        assert_eq!(app.current_entry().unwrap(), selected);
        assert_eq!(app.flash.as_ref().unwrap().text, "Index updated: +1 −1");
    }

    #[test]
    fn an_unchanged_recrawl_keeps_the_listings_and_says_nothing() {
        let mut app = app_with_stg_api_selected();
        let paths = app.paths.clone();
        let hits = app.hits.len();
        let mut index = sample_index();
        index.indexed_at = Some(SystemTime::now());
        finish_crawl_with(&mut app, index);
        assert_eq!(app.paths, paths);
        assert_eq!(app.hits.len(), hits);
        assert_eq!(app.current_entry(), Some(entry("stg/payments/stripe/api")));
        assert!(app.flash.is_none());
    }

    #[test]
    fn reindex_keeps_selection_when_an_entry_is_added_before_it() {
        let mut app = app_with_stg_api_selected();
        let mut index = sample_index();
        index.entries.insert(0, entry("aaa/new/api"));
        finish_crawl_with(&mut app, index);
        assert_eq!(app.current_entry(), Some(entry("stg/payments/stripe/api")));
    }

    #[test]
    fn reindex_keeps_selection_when_an_entry_is_removed_before_it() {
        let mut app = app();
        type_str(&mut app, "stripe");
        app.update(key(KeyCode::Down));
        app.update(key(KeyCode::Down));
        let selected = app.current_entry().unwrap();
        let mut index = sample_index();
        let first = app.index.entries[app.hits[0].idx].clone();
        index.entries.retain(|e| *e != first);
        finish_crawl_with(&mut app, index);
        assert_eq!(app.current_entry(), Some(selected));
    }

    #[test]
    fn reindex_stays_on_the_same_row_when_the_selected_secret_is_removed() {
        let mut app = app();
        type_str(&mut app, "stripe");
        app.update(key(KeyCode::Down));
        let mut index = sample_index();
        let selected = app.current_entry().unwrap();
        index.entries.retain(|e| *e != selected);
        finish_crawl_with(&mut app, index);
        assert_eq!(app.search_state.selected(), Some(1));
        let now = app.current_entry().unwrap();
        assert_ne!(now, selected);
        assert!(app.index.entries.contains(&now));
    }

    #[test]
    fn query_edits_still_reset_the_selection_to_the_top() {
        let mut app = app_with_stg_api_selected();
        type_str(&mut app, "x");
        app.update(key(KeyCode::Backspace));
        assert_eq!(app.search_state.selected(), Some(0));
    }

    #[test]
    fn adding_an_unindexed_secret_keeps_the_search_selection() {
        let mut app = app_with_stg_api_selected();
        let generation = read_generation(&app.go("secrets/aaa/new/api"));
        app.update(Action::Event(AppEvent::Secret {
            generation,
            entry: entry("aaa/new/api"),
            result: Ok(secret(&[("k", "v")])),
        }));
        assert!(app.index.entries.contains(&entry("aaa/new/api")));
        assert_eq!(
            app.selected_hit_entry(),
            Some(&entry("stg/payments/stripe/api"))
        );
    }

    #[test]
    fn removing_a_missing_secret_keeps_the_search_selection() {
        let mut app = app();
        type_str(&mut app, "stripe");
        // The webhook is entry 1; once entry 0 goes, entry 1 is another secret.
        let target = entry("prd/payments/stripe/webhook");
        while app.current_entry().as_ref() != Some(&target) {
            app.update(key(KeyCode::Down));
        }
        let generation = read_generation(&app.go("secrets/prd/payments/stripe/api"));
        app.update(Action::Event(AppEvent::Secret {
            generation,
            entry: entry("prd/payments/stripe/api"),
            result: Err(VaultError::NotFound),
        }));
        assert_eq!(app.index.entries.len(), 2);
        assert_eq!(app.selected_hit_entry(), Some(&target));
    }

    #[test]
    fn single_edits_keep_paths_and_hits_equal_to_a_rebuild() {
        for query in ["", "stripe"] {
            let mut app = app();
            type_str(&mut app, query);
            for path in ["aaa/new/api", "stg/payments/stripe/zzz", "zzz/last"] {
                secret_event(&mut app, path, Ok(secret(&[("k", "v")])));
                assert!(app.index.entries.contains(&entry(path)));
                assert_paths_in_sync(&app);
            }
            for path in ["aaa/new/api", "zzz/last", "prd/payments/stripe/api"] {
                secret_event(&mut app, path, Err(VaultError::NotFound));
                assert!(!app.index.entries.contains(&entry(path)));
                assert_paths_in_sync(&app);
            }
        }
    }

    #[test]
    fn empty_query_selection_follows_its_secret_through_single_edits() {
        let mut app = app();
        app.update(key(KeyCode::Down));
        app.update(key(KeyCode::Down));
        let selected = app.current_entry().unwrap();
        secret_event(&mut app, "aaa/new/api", Ok(secret(&[("k", "v")])));
        assert_eq!(app.selected_hit_entry(), Some(&selected));
        let first = app.index.entries[0].clone();
        secret_event(&mut app, &first.path, Err(VaultError::NotFound));
        assert_eq!(app.selected_hit_entry(), Some(&selected));
    }

    #[test]
    fn empty_query_removing_the_selected_secret_stays_on_the_row() {
        let mut app = app();
        app.update(key(KeyCode::Down));
        let row = app.search_state.selected();
        let selected = app.selected_hit_entry().cloned().unwrap();
        secret_event(&mut app, &selected.path, Err(VaultError::NotFound));
        assert_eq!(app.search_state.selected(), row);
        assert_ne!(app.selected_hit_entry(), Some(&selected));
        assert_paths_in_sync(&app);
    }

    #[test]
    fn failed_crawl_keeps_the_index_and_cache() {
        let mut app = app();
        let before = app.index.entries.len();
        app.crawl = CrawlState::Running(Progress::default());
        let effects = app.update(Action::Event(AppEvent::CrawlDone(Err(
            VaultError::Transient {
                status: 503,
                message: "Vault is sealed".into(),
                retry_after: None,
            },
        ))));
        assert!(effects.is_empty(), "nothing saved: {effects:?}");
        assert_eq!(app.index.entries.len(), before);
        assert_eq!(
            app.flash.as_ref().unwrap().text,
            "Indexing failed: vault returned 503: Vault is sealed"
        );
    }

    #[test]
    fn a_first_crawl_is_searchable_before_it_is_done() {
        let mut app = first_crawl_app();
        type_str(&mut app, "stripe");
        assert!(app.hits.is_empty());
        app.update(batch(&["prd/payments/stripe/api"]));
        assert_eq!(app.hits.len(), 1, "a batch must be searchable at once");
        assert_eq!(app.paths, ["secrets/prd/payments/stripe/api"]);
        app.update(batch(&[
            "prd/payments/stripe/webhook",
            "prd/payments/stripe/api",
        ]));
        assert_eq!(app.hits.len(), 2, "a repeated entry is not added twice");
        assert!(
            app.index.indexed_at.is_none(),
            "a partial index is not a finished one"
        );
    }

    #[test]
    fn the_final_result_replaces_the_streamed_entries() {
        let mut app = first_crawl_app();
        app.update(batch(&["gone/for/good"]));
        finish_crawl_with(&mut app, sample_index());
        assert_eq!(app.index.entries, sample_index().entries);
        assert_eq!(app.paths.len(), 3);
        assert!(app.index.indexed_at.is_some());
    }

    #[test]
    fn the_selection_stays_on_its_secret_as_batches_merge() {
        let mut app = first_crawl_app();
        type_str(&mut app, "api");
        app.update(batch(&["stg/payments/stripe/api", "stg/zzz/api"]));
        app.update(key(KeyCode::Down));
        let chosen = selected_path(&app).expect("a selected hit");
        // Entries that sort before and after the selected one arrive.
        app.update(batch(&["aaa/api", "prd/payments/stripe/api", "zzz/api"]));
        assert_eq!(selected_path(&app), Some(chosen));
    }

    #[test]
    fn a_cursor_on_the_top_row_stays_there_as_batches_merge() {
        let mut app = first_crawl_app();
        app.update(batch(&["stg/payments/stripe/api"]));
        assert_eq!(app.search_state.selected(), Some(0));
        // Entries that sort before the first one arrive: the cursor must not follow it.
        app.update(batch(&["aaa/api", "bbb/api"]));
        assert_eq!(app.search_state.selected(), Some(0));
        assert_eq!(selected_path(&app).as_deref(), Some("secrets/aaa/api"));
    }

    #[test]
    fn a_batch_is_ignored_when_a_cached_index_exists() {
        let mut app = app();
        app.crawl = CrawlState::Running(Progress::default());
        let before = app.paths.clone();
        app.update(batch(&["brand/new/secret"]));
        assert_eq!(app.paths, before);
        assert_eq!(app.index.entries, sample_index().entries);
        // The final result still replaces the index as before.
        let mut fresh = sample_index();
        fresh.entries.push(entry("brand/new/secret"));
        fresh.entries.sort();
        finish_crawl_with(&mut app, fresh);
        assert_eq!(app.paths.len(), 4);
    }

    #[test]
    fn a_batch_that_arrives_after_the_crawl_ended_is_ignored() {
        let mut app = first_crawl_app();
        app.update(Action::Event(AppEvent::CrawlDone(Err(
            VaultError::Unauthenticated,
        ))));
        app.update(batch(&["late/arrival"]));
        assert!(app.paths.is_empty());
    }

    #[test]
    fn any_successful_crawl_clears_cached_preview_metadata() {
        let mut app = app();
        app.metadata
            .insert(entry("prd/payments/stripe/api"), meta_at(1));
        finish_crawl_with(&mut app, sample_index());
        assert!(
            app.metadata.is_empty(),
            "a background crawl keeps stale versions"
        );
    }

    #[test]
    fn a_failed_crawl_keeps_cached_preview_metadata() {
        let mut app = app();
        app.metadata
            .insert(entry("prd/payments/stripe/api"), meta_at(1));
        app.crawl = CrawlState::Running(Progress::default());
        app.update(Action::Event(AppEvent::CrawlDone(Err(
            VaultError::Unauthenticated,
        ))));
        assert_eq!(app.metadata.len(), 1);
    }
}
