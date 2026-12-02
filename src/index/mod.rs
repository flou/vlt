//! In-memory index of secret *paths* (never values).

pub mod crawler;

use std::collections::BTreeSet;
use std::time::SystemTime;

use serde::{Deserialize, Serialize};

/// A secret location: `mount` (e.g. `secrets`) and `path` inside it
/// (e.g. `apps/prod/payments`).
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct SecretEntry {
    pub mount: String,
    pub path: String,
}

impl SecretEntry {
    pub fn full_path(&self) -> String {
        format!("{}/{}", self.mount, self.path)
    }

    pub fn name(&self) -> &str {
        self.path.rsplit('/').next().unwrap_or(&self.path)
    }

    /// Directory containing the secret, `""` or ending with `/`.
    pub fn parent_dir(&self) -> &str {
        self.path.rfind('/').map_or("", |i| &self.path[..=i])
    }
}

/// A directory inside a mount; `dir` is `""` (mount root) or ends with `/`.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct DirRef {
    pub mount: String,
    pub dir: String,
}

impl DirRef {
    pub fn full_path(&self) -> String {
        format!("{}/{}", self.mount, self.dir)
    }
}

/// The subtrees a `--path` session is confined to: it neither crawls, reads nor
/// browses anything outside them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Scope {
    roots: Vec<DirRef>,
}

impl Scope {
    /// `None` without roots: an empty scope would allow nothing at all.
    pub fn new(roots: Vec<DirRef>) -> Option<Self> {
        (!roots.is_empty()).then_some(Self { roots })
    }

    pub fn roots(&self) -> &[DirRef] {
        &self.roots
    }

    /// Whether `path` (a secret, or a directory ending with `/`) in `mount` lies
    /// inside a root. A path with a `.` or `..` segment or a control character is
    /// refused outright: a prefix check cannot tell where it really leads (the url
    /// crate drops tabs and newlines, then reads `.\t.` as `..`). The HTTP client
    /// refuses such paths too; this keeps the scope check honest on its own.
    pub fn contains(&self, mount: &str, path: &str) -> bool {
        if !crate::vault::valid_segment(mount) || !crate::vault::valid_path(path) {
            return false;
        }
        self.roots
            .iter()
            .any(|r| r.mount == mount && path.starts_with(&r.dir))
    }

    pub fn is_root(&self, mount: &str, dir: &str) -> bool {
        self.roots.iter().any(|r| r.mount == mount && r.dir == dir)
    }

    /// Roots as typed on the command line, for display and the cache file name.
    pub fn label(&self) -> String {
        let paths: Vec<String> = self.roots.iter().map(DirRef::full_path).collect();
        paths.join(", ")
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Index {
    pub mounts: Vec<String>,
    /// Sorted, unique.
    pub entries: Vec<SecretEntry>,
    /// Directories that could not be listed (permission denied or error).
    pub unlisted: Vec<DirRef>,
    pub indexed_at: Option<SystemTime>,
}

impl Index {
    /// How many unlisted directories are worth telling the user about: a mount root
    /// the token cannot list is the normal state of a token scoped to a subtree.
    pub fn unlisted_below_roots(&self) -> usize {
        self.unlisted.iter().filter(|d| !d.dir.is_empty()).count()
    }
}

/// How many entries `new` has that `old` lacks, and how many `old` has that
/// `new` lacks. Both lists must be sorted and unique, as `Index::entries` is:
/// one merge walk replaces two hash sets of every entry.
pub fn diff_counts(old: &[SecretEntry], new: &[SecretEntry]) -> (usize, usize) {
    use std::cmp::Ordering;
    let (mut i, mut j) = (0, 0);
    let (mut added, mut removed) = (0, 0);
    while i < old.len() && j < new.len() {
        match old[i].cmp(&new[j]) {
            Ordering::Equal => {
                i += 1;
                j += 1;
            }
            Ordering::Less => {
                removed += 1;
                i += 1;
            }
            Ordering::Greater => {
                added += 1;
                j += 1;
            }
        }
    }
    (added + (new.len() - j), removed + (old.len() - i))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum NodeKind {
    Dir,
    Unlisted,
    Secret,
}

/// One row in the directory browser. Ordering puts directories first.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct Node {
    pub kind: NodeKind,
    pub name: String,
}

impl Index {
    pub fn full_paths(&self) -> Vec<String> {
        self.entries
            .iter()
            .map(|e| {
                let mut s = String::with_capacity(e.mount.len() + 1 + e.path.len());
                s.push_str(&e.mount);
                s.push('/');
                s.push_str(&e.path);
                s
            })
            .collect()
    }

    /// Add a secret found outside the crawl; its position, or `None` if it was
    /// already there.
    pub fn insert(&mut self, entry: SecretEntry) -> Option<usize> {
        match self.entries.binary_search(&entry) {
            Ok(_) => None,
            Err(at) => {
                self.entries.insert(at, entry);
                Some(at)
            }
        }
    }

    /// Drop a secret; the position it had, or `None` if it was not there.
    pub fn remove(&mut self, entry: &SecretEntry) -> Option<usize> {
        let at = self.entries.binary_search(entry).ok()?;
        self.entries.remove(at);
        Some(at)
    }

    /// The entries of `mount` whose path starts with `prefix`. Entries are sorted
    /// by (mount, path) and the paths sharing a prefix are contiguous, so two
    /// binary searches find the range instead of scanning every entry.
    pub fn below(&self, mount: &str, prefix: &str) -> &[SecretEntry] {
        let lo = self
            .entries
            .partition_point(|e| (e.mount.as_str(), e.path.as_str()) < (mount, prefix));
        let len =
            self.entries[lo..].partition_point(|e| e.mount == mount && e.path.starts_with(prefix));
        &self.entries[lo..lo + len]
    }

    /// Immediate children of `dir` in `mount`; with `mount == None`, the mounts.
    pub fn children(&self, mount: Option<&str>, dir: &str) -> Vec<Node> {
        let Some(mount) = mount else {
            return self
                .mounts
                .iter()
                .map(|m| Node {
                    kind: NodeKind::Dir,
                    name: m.clone(),
                })
                .collect();
        };
        let mut nodes = BTreeSet::new();
        for entry in self.below(mount, dir) {
            if let Some(rest) = entry.path.strip_prefix(dir) {
                match rest.split_once('/') {
                    Some((d, _)) => nodes.insert(Node {
                        kind: NodeKind::Dir,
                        name: d.to_owned(),
                    }),
                    None => nodes.insert(Node {
                        kind: NodeKind::Secret,
                        name: rest.to_owned(),
                    }),
                };
            }
        }
        for unlisted in self.unlisted.iter().filter(|u| u.mount == mount) {
            let Some(name) = unlisted
                .dir
                .strip_prefix(dir)
                .and_then(|r| r.strip_suffix('/'))
            else {
                continue;
            };
            let is_dir = nodes.contains(&Node {
                kind: NodeKind::Dir,
                name: name.to_owned(),
            });
            if !name.is_empty() && !name.contains('/') && !is_dir {
                nodes.insert(Node {
                    kind: NodeKind::Unlisted,
                    name: name.to_owned(),
                });
            }
        }
        nodes.into_iter().collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scope_contains_only_its_subtrees() {
        let scope = Scope::new(vec![DirRef {
            mount: "secrets".into(),
            dir: "apps/dev/".into(),
        }])
        .unwrap();
        assert!(scope.contains("secrets", "apps/dev/app"));
        assert!(scope.contains("secrets", "apps/dev/deep/"));
        assert!(!scope.contains("secrets", "apps/dev"));
        assert!(!scope.contains("secrets", "apps/devx/app"));
        assert!(!scope.contains("secrets", "apps/prod/app"));
        assert!(!scope.contains("kv", "apps/dev/app"));
        assert!(!scope.contains("secrets", "apps/dev/../prod/app"));
        assert!(!scope.contains("secrets", "apps/dev/./app"));
        assert!(!scope.contains("secrets", "apps/dev/.\t./x"));
        assert!(!scope.contains("secrets", "apps/dev/.\r\n./x"));
        assert!(!scope.contains("secrets", "apps/dev/a\nb"));
        assert!(scope.is_root("secrets", "apps/dev/"));
        assert!(!scope.is_root("secrets", "apps/dev/deep/"));
        assert_eq!(scope.label(), "secrets/apps/dev/");
        assert_eq!(Scope::new(Vec::new()), None);
    }

    fn entry(mount: &str, path: &str) -> SecretEntry {
        SecretEntry {
            mount: mount.into(),
            path: path.into(),
        }
    }

    #[test]
    fn a_locked_mount_root_is_not_counted_as_worth_reporting() {
        let mut index = index();
        let below = index.unlisted_below_roots();
        index.unlisted.push(DirRef {
            mount: "secrets".into(),
            dir: String::new(),
        });
        assert_eq!(index.unlisted.len(), below + 1);
        assert_eq!(index.unlisted_below_roots(), below);
    }

    fn index() -> Index {
        Index {
            mounts: vec!["kv".into(), "secrets".into()],
            entries: vec![
                entry("secrets", "a/b/one"),
                entry("secrets", "a/b/two"),
                entry("secrets", "a/top"),
                entry("secrets", "root-secret"),
            ],
            unlisted: vec![
                DirRef {
                    mount: "secrets".into(),
                    dir: "a/locked/".into(),
                },
                DirRef {
                    mount: "secrets".into(),
                    dir: "a/b/".into(),
                },
            ],
            indexed_at: None,
        }
    }

    fn hash_set_counts(old: &[SecretEntry], new: &[SecretEntry]) -> (usize, usize) {
        use std::collections::HashSet;
        let o: HashSet<&SecretEntry> = old.iter().collect();
        let n: HashSet<&SecretEntry> = new.iter().collect();
        (n.difference(&o).count(), o.difference(&n).count())
    }

    #[test]
    fn diff_counts_matches_the_set_difference() {
        let e = |p: &str| entry("m", p);
        let cases: Vec<(Vec<SecretEntry>, Vec<SecretEntry>)> = vec![
            (vec![], vec![]),
            (vec![], vec![e("a"), e("b")]),
            (vec![e("a"), e("b")], vec![]),
            (vec![e("a"), e("b")], vec![e("a"), e("b")]),
            (vec![e("a"), e("c"), e("e")], vec![e("b"), e("c"), e("d")]),
            (vec![e("a"), e("b")], vec![e("c"), e("d")]),
            (vec![entry("a", "z")], vec![entry("b", "a")]),
        ];
        for (old, new) in &cases {
            assert_eq!(diff_counts(old, new), hash_set_counts(old, new));
        }
        let old: Vec<_> = (0..1000)
            .filter(|i| i % 3 != 0)
            .map(|i| e(&format!("{i:05}")))
            .collect();
        let new: Vec<_> = (0..1000)
            .filter(|i| i % 5 != 0)
            .map(|i| e(&format!("{i:05}")))
            .collect();
        assert_eq!(diff_counts(&old, &new), hash_set_counts(&old, &new));
    }

    #[test]
    fn entry_helpers() {
        let e = entry("secrets", "a/b/one");
        assert_eq!(e.full_path(), "secrets/a/b/one");
        assert_eq!(e.name(), "one");
        assert_eq!(e.parent_dir(), "a/b/");
        assert_eq!(entry("secrets", "top").parent_dir(), "");
    }

    #[test]
    fn children_at_root_lists_mounts() {
        let names: Vec<_> = index()
            .children(None, "")
            .into_iter()
            .map(|n| n.name)
            .collect();
        assert_eq!(names, ["kv", "secrets"]);
    }

    #[test]
    fn children_dirs_first_and_unlisted_marked() {
        let nodes = index().children(Some("secrets"), "a/");
        assert_eq!(
            nodes,
            vec![
                Node {
                    kind: NodeKind::Dir,
                    name: "b".into()
                },
                Node {
                    kind: NodeKind::Unlisted,
                    name: "locked".into()
                },
                Node {
                    kind: NodeKind::Secret,
                    name: "top".into()
                },
            ]
        );
    }

    #[test]
    fn children_of_mount_root() {
        let nodes = index().children(Some("secrets"), "");
        assert_eq!(nodes.len(), 2);
        assert_eq!(nodes[0].name, "a");
        assert_eq!(
            nodes[1],
            Node {
                kind: NodeKind::Secret,
                name: "root-secret".into()
            }
        );
    }

    /// The linear scans the range lookups replace, kept as the reference.
    fn below_linear(index: &Index, mount: &str, prefix: &str) -> Vec<SecretEntry> {
        index
            .entries
            .iter()
            .filter(|e| e.mount == mount && e.path.starts_with(prefix))
            .cloned()
            .collect()
    }

    fn children_linear(index: &Index, mount: &str, dir: &str) -> Vec<Node> {
        let mut nodes = BTreeSet::new();
        for entry in index.entries.iter().filter(|e| e.mount == mount) {
            if let Some(rest) = entry.path.strip_prefix(dir) {
                match rest.split_once('/') {
                    Some((d, _)) => nodes.insert(Node {
                        kind: NodeKind::Dir,
                        name: d.to_owned(),
                    }),
                    None => nodes.insert(Node {
                        kind: NodeKind::Secret,
                        name: rest.to_owned(),
                    }),
                };
            }
        }
        for unlisted in index.unlisted.iter().filter(|u| u.mount == mount) {
            let Some(name) = unlisted
                .dir
                .strip_prefix(dir)
                .and_then(|r| r.strip_suffix('/'))
            else {
                continue;
            };
            let is_dir = nodes.contains(&Node {
                kind: NodeKind::Dir,
                name: name.to_owned(),
            });
            if !name.is_empty() && !name.contains('/') && !is_dir {
                nodes.insert(Node {
                    kind: NodeKind::Unlisted,
                    name: name.to_owned(),
                });
            }
        }
        nodes.into_iter().collect()
    }

    fn varied_index() -> Index {
        let mut entries = Vec::new();
        for mount in ["kv", "kv2", "secrets", "secrets-old"] {
            for path in [
                "a",
                "a/b/one",
                "a/b/two",
                "a/bb/x",
                "a/top",
                "ab/y",
                "b/c/d/e",
                "z",
                "app",
                "app/dev/x",
                "app/prod/x",
                "app-old/x",
            ] {
                entries.push(entry(mount, path));
            }
        }
        entries.sort();
        Index {
            mounts: vec![
                "kv".into(),
                "kv2".into(),
                "secrets".into(),
                "secrets-old".into(),
            ],
            entries,
            unlisted: vec![
                DirRef {
                    mount: "kv".into(),
                    dir: "locked/".into(),
                },
                DirRef {
                    mount: "kv".into(),
                    dir: "a/locked/".into(),
                },
                DirRef {
                    mount: "secrets".into(),
                    dir: "a/b/".into(),
                },
            ],
            indexed_at: None,
        }
    }

    const MOUNTS: [&str; 6] = ["kv", "kv2", "secrets", "secrets-old", "nope", ""];
    const PREFIXES: [&str; 15] = [
        "", "a", "a/", "a/b/", "a/bb/", "a/b", "ab/", "app", "app/", "app/dev/", "b/c/", "z", "z/",
        "zz", "locked/",
    ];

    #[test]
    fn below_matches_the_linear_scan() {
        let index = varied_index();
        for mount in MOUNTS {
            for prefix in PREFIXES {
                assert_eq!(
                    index.below(mount, prefix),
                    below_linear(&index, mount, prefix),
                    "{mount} {prefix:?}"
                );
            }
        }
        assert!(Index::default().below("kv", "").is_empty());
    }

    #[test]
    fn children_match_the_linear_scan() {
        let index = varied_index();
        for mount in MOUNTS {
            for prefix in PREFIXES {
                assert_eq!(
                    index.children(Some(mount), prefix),
                    children_linear(&index, mount, prefix),
                    "{mount} {prefix:?}"
                );
            }
        }
    }

    #[test]
    fn insert_reports_the_position_it_took() {
        let mut index = index();
        assert_eq!(index.insert(entry("secrets", "a/b/zero")), Some(2));
        assert_eq!(index.insert(entry("secrets", "a/b/zero")), None);
        assert_eq!(index.insert(entry("kv", "first")), Some(0));
        assert_eq!(
            index.insert(entry("secrets", "zzz")),
            Some(index.entries.len() - 1)
        );
        assert!(index.entries.windows(2).all(|w| w[0] < w[1]));
    }

    #[test]
    fn remove_drops_only_the_entry_and_keeps_order() {
        let mut index = index();
        assert_eq!(index.remove(&entry("secrets", "missing")), None);
        assert_eq!(index.remove(&entry("secrets", "a/b/two")), Some(1));
        assert_eq!(index.remove(&entry("secrets", "a/b/two")), None);
        let paths: Vec<_> = index.entries.iter().map(|e| e.path.as_str()).collect();
        assert_eq!(paths, ["a/b/one", "a/top", "root-secret"]);
    }
}
