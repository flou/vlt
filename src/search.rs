//! Local fuzzy matching over full secret paths (fzf-style syntax via nucleo).

use nucleo_matcher::pattern::{Atom, AtomKind, CaseMatching, Normalization, Pattern};
use nucleo_matcher::{Config, Matcher, Utf32Str};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Hit {
    /// Index into the haystack slice.
    pub idx: usize,
    pub score: u32,
    /// Sorted char positions that matched, for highlighting.
    pub indices: Vec<u32>,
}

pub struct Searcher {
    matcher: Matcher,
    buf: Vec<char>,
}

impl Default for Searcher {
    fn default() -> Self {
        Self {
            matcher: Matcher::new(Config::DEFAULT.match_paths()),
            buf: Vec::new(),
        }
    }
}

impl Searcher {
    /// Matches `query` against every haystack. Best score first, then shorter
    /// and alphabetical paths. An empty query returns everything in order.
    pub fn search<S: AsRef<str>>(&mut self, query: &str, haystacks: &[S]) -> Vec<Hit> {
        let query = query.trim();
        if query.is_empty() {
            return (0..haystacks.len())
                .map(|idx| Hit {
                    idx,
                    score: 0,
                    indices: Vec::new(),
                })
                .collect();
        }
        let pattern = Pattern::parse(query, CaseMatching::Smart, Normalization::Smart);
        let thresholds: Vec<Option<u16>> = pattern.atoms.iter().map(min_fuzzy_score).collect();
        let mut hits = Vec::new();
        'haystacks: for (idx, haystack) in haystacks.iter().enumerate() {
            let utf32 = Utf32Str::new(haystack.as_ref(), &mut self.buf);
            for (atom, min) in pattern.atoms.iter().zip(&thresholds) {
                if let Some(min) = min
                    && atom
                        .score(utf32, &mut self.matcher)
                        .is_none_or(|s| s < *min)
                {
                    continue 'haystacks;
                }
            }
            let mut indices = Vec::new();
            if let Some(score) = pattern.indices(utf32, &mut self.matcher, &mut indices) {
                indices.sort_unstable();
                indices.dedup();
                hits.push(Hit {
                    idx,
                    score,
                    indices,
                });
            }
        }
        hits.sort_by(|a, b| {
            let (pa, pb) = (haystacks[a.idx].as_ref(), haystacks[b.idx].as_ref());
            b.score
                .cmp(&a.score)
                .then(pa.len().cmp(&pb.len()))
                .then(pa.cmp(pb))
        });
        hits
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
        let path: Vec<char> = PATHS[hits[0].idx].chars().collect();
        let matched: String = hits[0].indices.iter().map(|&i| path[i as usize]).collect();
        assert_eq!(matched, "webhook");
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
