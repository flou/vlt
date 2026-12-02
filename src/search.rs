//! Local fuzzy matching over full secret paths (fzf-style syntax via nucleo).

use nucleo_matcher::pattern::{Atom, AtomKind, CaseMatching, Normalization, Pattern};
use nucleo_matcher::{Config, Matcher, Utf32Str};

/// A matching path. Highlight positions are not stored: only a screenful of
/// hits is ever drawn, so the UI asks a [`Highlighter`] for those rows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Hit {
    /// Index into the haystack slice.
    pub idx: usize,
    pub score: u32,
}

pub struct Searcher {
    matcher: Matcher,
    buf: Vec<char>,
}

impl Default for Searcher {
    fn default() -> Self {
        Self {
            matcher: new_matcher(),
            buf: Vec::new(),
        }
    }
}

fn new_matcher() -> Matcher {
    Matcher::new(Config::DEFAULT.match_paths())
}

fn parse(query: &str) -> Pattern {
    Pattern::parse(query, CaseMatching::Smart, Normalization::Smart)
}

/// What the previous search found, so a query that only adds to it can start
/// from those paths instead of from every path.
#[derive(Default)]
pub struct Narrowing {
    atoms: Vec<Atom>,
    /// Paths every atom matched at all, before the fuzzy score threshold. The
    /// threshold is not monotonic (a longer needle can score high enough to
    /// pass where a shorter one did not), but whether a match exists is, so the
    /// previous hits alone could miss paths the longer query accepts.
    candidates: Vec<usize>,
    /// Haystack length the candidates index into.
    len: usize,
    valid: bool,
}

/// Scan order key, computed once per hit so the sort does not chase strings.
struct Ranked {
    score: u32,
    len: usize,
    idx: usize,
}

impl Searcher {
    /// Matches `query` against every haystack. Best score first, then shorter
    /// and alphabetical paths. An empty query returns everything in order.
    pub fn search<S: AsRef<str>>(&mut self, query: &str, haystacks: &[S]) -> Vec<Hit> {
        self.search_narrowing(query, haystacks, &mut Narrowing::default())
    }

    /// Like [`search`](Self::search), but when `query` only adds to the one
    /// `memo` last saw (longer words, extra words) it looks at that search's
    /// candidates only. Gives the same hits in the same order. `memo` belongs
    /// to one haystack list; reset it when the list changes.
    pub fn search_narrowing<S: AsRef<str>>(
        &mut self,
        query: &str,
        haystacks: &[S],
        memo: &mut Narrowing,
    ) -> Vec<Hit> {
        let query = query.trim();
        if query.is_empty() {
            *memo = Narrowing::default();
            return (0..haystacks.len())
                .map(|idx| Hit { idx, score: 0 })
                .collect();
        }
        let pattern = parse(query);
        let thresholds: Vec<Option<u16>> = pattern.atoms.iter().map(min_fuzzy_score).collect();
        let reuse =
            memo.valid && memo.len == haystacks.len() && narrows(&memo.atoms, &pattern.atoms);
        let previous = std::mem::take(&mut memo.candidates);

        let mut candidates = Vec::new();
        let mut ranked = Vec::new();
        let mut visit = |this: &mut Self, idx: usize| {
            let utf32 = Utf32Str::new(haystacks[idx].as_ref(), &mut this.buf);
            let mut score = 0u32;
            let mut passes = true;
            for (atom, min) in pattern.atoms.iter().zip(&thresholds) {
                let Some(s) = atom.score(utf32, &mut this.matcher) else {
                    return;
                };
                passes &= min.is_none_or(|min| s >= min);
                score += u32::from(s);
            }
            candidates.push(idx);
            if passes {
                ranked.push(Ranked {
                    score,
                    len: haystacks[idx].as_ref().len(),
                    idx,
                });
            }
        };
        if reuse {
            for &idx in &previous {
                visit(self, idx);
            }
        } else {
            for idx in 0..haystacks.len() {
                visit(self, idx);
            }
        }

        *memo = Narrowing {
            atoms: pattern.atoms,
            candidates,
            len: haystacks.len(),
            valid: true,
        };
        // Equal score and length fall back to the path text, then scan order.
        ranked.sort_unstable_by(|a, b| {
            b.score
                .cmp(&a.score)
                .then(a.len.cmp(&b.len))
                .then_with(|| haystacks[a.idx].as_ref().cmp(haystacks[b.idx].as_ref()))
                .then(a.idx.cmp(&b.idx))
        });
        ranked
            .into_iter()
            .map(|r| Hit {
                idx: r.idx,
                score: r.score,
            })
            .collect()
    }
}

/// Whether every path matching `new` also matches `old`, so `new` can search
/// `old`'s candidates. Appending to a fuzzy, substring or prefix needle keeps
/// that true; exact, postfix and negated atoms must be unchanged. Extra atoms
/// after the old ones only filter further.
fn narrows(old: &[Atom], new: &[Atom]) -> bool {
    new.len() >= old.len()
        && old.iter().zip(new).all(|(o, n)| {
            if o.kind != n.kind || o.negative != n.negative {
                return false;
            }
            let (o_text, n_text) = (o.needle_text(), n.needle_text());
            let may_grow = !n.negative
                && matches!(
                    n.kind,
                    AtomKind::Fuzzy | AtomKind::Substring | AtomKind::Prefix
                );
            let len_ok = if may_grow {
                n_text.len() >= o_text.len()
            } else {
                n_text.len() == o_text.len()
            };
            len_ok && o_text.chars().zip(n_text.chars()).all(|(a, b)| a == b)
        })
}

/// Highlight positions for the rows that are drawn. Built from the query once
/// per frame; each call re-matches one path.
pub struct Highlighter {
    pattern: Pattern,
    matcher: Matcher,
    buf: Vec<char>,
}

impl Highlighter {
    pub fn new(query: &str) -> Self {
        Self {
            pattern: parse(query.trim()),
            matcher: new_matcher(),
            buf: Vec::new(),
        }
    }

    /// Sorted, unique char positions of `path` that the query matched.
    pub fn indices(&mut self, path: &str) -> Vec<u32> {
        let utf32 = Utf32Str::new(path, &mut self.buf);
        let mut indices = Vec::new();
        if self
            .pattern
            .indices(utf32, &mut self.matcher, &mut indices)
            .is_some()
        {
            indices.sort_unstable();
            indices.dedup();
        } else {
            indices.clear();
        }
        indices
    }
}

/// Deep Vault paths are long, so a plain fuzzy word like `stripe` matches
/// letters scattered over the whole path. nucleo gives 16 points per matched
/// char, plus bonuses for consecutive/boundary chars and minus gap penalties:
/// measured on real paths, intended matches (including abbreviations like
/// `ordsvc`) score >= 1.4x the base, scattered noise <= 0.95x. Require 1.2x.
fn min_fuzzy_score(atom: &Atom) -> Option<u16> {
    (atom.kind == AtomKind::Fuzzy && !atom.negative).then(|| {
        let chars = atom.needle_text().len() as u32;
        (chars * 16 * 6 / 5).min(u16::MAX as u32) as u16
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const PATHS: &[&str] = &[
        "secrets/company/production/europe/services/payments/stripe/webhook",
        "secrets/company/production/europe/services/identity/keycloak/database",
        "secrets/company/staging/europe/services/payments/stripe/api-key",
        "secrets/company/production/europe/services/payments/stripe/api",
        "secrets/company/production/europe/services/identity/keycloak/admin",
    ];

    fn top(query: &str) -> Vec<&'static str> {
        Searcher::default()
            .search(query, PATHS)
            .iter()
            .map(|h| PATHS[h.idx])
            .collect()
    }

    #[test]
    fn empty_query_returns_all_in_order() {
        assert_eq!(top(""), PATHS);
    }

    #[test]
    fn multi_word_query_matches_across_path_segments() {
        let results = top("keycloak database");
        assert_eq!(
            results[0],
            "secrets/company/production/europe/services/identity/keycloak/database"
        );
    }

    #[test]
    fn stripe_api_prefers_the_exact_leaf() {
        let results = top("stripe api");
        assert_eq!(
            results[0],
            "secrets/company/production/europe/services/payments/stripe/api"
        );
        assert!(
            !results
                .contains(&"secrets/company/production/europe/services/identity/keycloak/admin")
        );
    }

    #[test]
    fn fzf_syntax_exclusion_works() {
        let results = top("stripe !staging");
        assert_eq!(results.len(), 2);
        assert!(results.iter().all(|p| !p.contains("staging")));
    }

    #[test]
    fn indices_point_at_matched_chars() {
        let hits = Searcher::default().search("webhook", PATHS);
        let indices = Highlighter::new("webhook").indices(PATHS[hits[0].idx]);
        let path: Vec<char> = PATHS[hits[0].idx].chars().collect();
        let matched: String = indices.iter().map(|&i| path[i as usize]).collect();
        assert_eq!(matched, "webhook");
    }

    /// The pre-incremental algorithm, kept verbatim as the oracle: scan every
    /// path, re-match with `Pattern::indices`, sort by score, length, path.
    fn reference(query: &str, haystacks: &[String]) -> Vec<(usize, u32, Vec<u32>)> {
        let query = query.trim();
        if query.is_empty() {
            return (0..haystacks.len()).map(|i| (i, 0, Vec::new())).collect();
        }
        let mut matcher = Matcher::new(Config::DEFAULT.match_paths());
        let mut buf = Vec::new();
        let pattern = Pattern::parse(query, CaseMatching::Smart, Normalization::Smart);
        let thresholds: Vec<Option<u16>> = pattern.atoms.iter().map(min_fuzzy_score).collect();
        let mut hits = Vec::new();
        'haystacks: for (idx, haystack) in haystacks.iter().enumerate() {
            let utf32 = Utf32Str::new(haystack, &mut buf);
            for (atom, min) in pattern.atoms.iter().zip(&thresholds) {
                if let Some(min) = min
                    && atom.score(utf32, &mut matcher).is_none_or(|s| s < *min)
                {
                    continue 'haystacks;
                }
            }
            let mut indices = Vec::new();
            if let Some(score) = pattern.indices(utf32, &mut matcher, &mut indices) {
                indices.sort_unstable();
                indices.dedup();
                hits.push((idx, score, indices));
            }
        }
        hits.sort_by(|a, b| {
            let (pa, pb) = (&haystacks[a.0], &haystacks[b.0]);
            b.1.cmp(&a.1).then(pa.len().cmp(&pb.len())).then(pa.cmp(pb))
        });
        hits
    }

    /// Deterministic paths with mixed case, separators, accents and depths,
    /// sorted by (mount, rest) like `Index::full_paths`, so ties are realistic.
    fn corpus() -> Vec<String> {
        const MOUNTS: &[&str] = &["secrets", "secrets-b", "kv", "apps"];
        const WORDS: &[&str] = &[
            "company",
            "production",
            "staging",
            "europe",
            "services",
            "payments",
            "stripe",
            "Stripe",
            "keycloak",
            "database",
            "admin",
            "api-key",
            "api",
            "webhook",
            "hook",
            "order-service",
            "billing_scheduler",
            "GITHUB_TOKEN",
            "café",
            "app-secrets",
            "identity",
            "prod",
        ];
        let mut state = 0x2545_F491_4F6C_DD1Du64;
        let mut next = move |n: usize| {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            (state % n as u64) as usize
        };
        let mut paths: Vec<(&str, String)> = (0..2000)
            .map(|_| {
                let rest: Vec<&str> = (0..2 + next(5)).map(|_| WORDS[next(WORDS.len())]).collect();
                (MOUNTS[next(MOUNTS.len())], rest.join("/"))
            })
            .collect();
        paths.sort();
        paths.into_iter().map(|(m, r)| format!("{m}/{r}")).collect()
    }

    fn prefixes(s: &str) -> impl Iterator<Item = &str> {
        s.char_indices().map(|(i, c)| &s[..i + c.len_utf8()])
    }

    #[test]
    fn incremental_matches_from_scratch() {
        let paths = corpus();
        let targets = [
            "stripe api",
            "^secrets/co",
            "'pay !stag",
            "hook$",
            "StrIpe",
            "ordsvc",
            "a b c",
            "café",
            "cafe",
            "^kv/ api$",
            "!staging prod",
            "pay   stripe ",
            "^",
            "!",
            "'",
            "stripe !prod !staging",
            "keyc adm",
        ];
        // Type each target forwards (appends), backwards (backspaces), then
        // jump to the next: one memo and searcher carried through every step.
        let mut sequence: Vec<&str> = Vec::new();
        for t in targets {
            sequence.extend(prefixes(t));
            let mut back: Vec<&str> = prefixes(t).collect();
            back.reverse();
            sequence.extend(back);
        }
        sequence.push("");
        sequence.extend(prefixes("stripe"));

        let mut searcher = Searcher::default();
        let mut scratch = Searcher::default();
        let mut memo = Narrowing::default();
        for query in sequence {
            let want = reference(query, &paths);
            for (name, got) in [
                (
                    "narrowing",
                    searcher.search_narrowing(query, &paths, &mut memo),
                ),
                ("from scratch", scratch.search(query, &paths)),
            ] {
                let order: Vec<(usize, u32)> = got.iter().map(|h| (h.idx, h.score)).collect();
                let expected: Vec<(usize, u32)> = want.iter().map(|w| (w.0, w.1)).collect();
                assert_eq!(order, expected, "{name}: query {query:?}");
                let mut hl = Highlighter::new(query);
                for (hit, w) in got.iter().zip(&want).take(25) {
                    assert_eq!(
                        hl.indices(&paths[hit.idx]),
                        w.2,
                        "{name}: indices for {query:?} on {}",
                        paths[hit.idx]
                    );
                }
            }
        }
    }

    #[test]
    fn a_grown_fuzzy_needle_can_accept_a_path_the_shorter_one_rejected() {
        // The score threshold is not monotonic, so narrowing must keep every
        // path that matches at all, not only the previous hits.
        let paths = corpus();
        let mut s = Searcher::default();
        let mut memo = Narrowing::default();
        for q in prefixes("production") {
            let got: Vec<usize> = s
                .search_narrowing(q, &paths, &mut memo)
                .iter()
                .map(|h| h.idx)
                .collect();
            let want: Vec<usize> = reference(q, &paths).iter().map(|w| w.0).collect();
            assert_eq!(got, want, "query {q:?}");
        }
    }

    #[test]
    fn narrowing_resets_when_the_haystack_changes_length() {
        let mut paths = corpus();
        let mut s = Searcher::default();
        let mut memo = Narrowing::default();
        s.search_narrowing("pay", &paths, &mut memo);
        paths.push("secrets/payments/new/entry".into());
        let got: Vec<usize> = s
            .search_narrowing("paym", &paths, &mut memo)
            .iter()
            .map(|h| h.idx)
            .collect();
        let want: Vec<usize> = reference("paym", &paths).iter().map(|w| w.0).collect();
        assert_eq!(got, want);
        assert!(got.contains(&(paths.len() - 1)));
    }

    fn atoms(q: &str) -> Vec<Atom> {
        Pattern::parse(q, CaseMatching::Smart, Normalization::Smart).atoms
    }

    #[test]
    fn narrows_only_when_the_new_query_can_only_remove_hits() {
        let yes = [
            ("str", "stri"),
            ("str", "str x"),
            ("^se", "^sec"),
            ("'pa", "'pay"),
            ("ab$", "ab$"),
            ("!st", "!st"),
            ("str", "str"),
            ("str !x", "str !x y"),
        ];
        let no = [
            ("!st", "!sta"),
            ("ab$", "abc$"),
            ("str x", "str"),
            ("str", "str$"),
            ("str", "^str"),
            ("str", "!str"),
            ("str", "sta"),
        ];
        for (old, new) in yes {
            assert!(narrows(&atoms(old), &atoms(new)), "{old:?} -> {new:?}");
        }
        for (old, new) in no {
            assert!(!narrows(&atoms(old), &atoms(new)), "{old:?} -> {new:?}");
        }
    }

    #[test]
    fn scattered_letters_do_not_match_but_abbreviations_do() {
        let paths = [
            "secrets/apps/prod/order-service/app-secrets",
            "secrets/apps/staging/billing-scheduler/GITHUB_TOKEN",
        ];
        let mut s = Searcher::default();
        assert!(s.search("stripe", &paths).is_empty());
        assert_eq!(s.search("ordsvc", &paths).len(), 1);
        assert_eq!(
            s.search("bilsch", &paths)
                .iter()
                .map(|h| h.idx)
                .collect::<Vec<_>>(),
            [1]
        );
        assert_eq!(
            s.search("app prod", &paths)
                .iter()
                .map(|h| h.idx)
                .collect::<Vec<_>>(),
            [0]
        );
    }
}
