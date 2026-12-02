//! The directory browser: its state and how it moves through the index.

use super::{App, Cursor, Effect, Mode};
use crate::index::{Node, NodeKind, SecretEntry};

#[derive(Debug, Default)]
pub struct Browse {
    pub mount: Option<String>,
    /// `""` or ending with `/`.
    pub dir: String,
    pub nodes: Vec<Node>,
    pub state: Cursor,
}

impl App {
    pub(super) fn refresh_browse(&mut self, select: Option<&Node>) {
        self.browse.nodes = self
            .index
            .children(self.browse.mount.as_deref(), &self.browse.dir);
        let pos = select.and_then(|node| self.browse.nodes.iter().position(|n| n == node));
        let pos = pos.unwrap_or_else(|| self.browse.state.selected().unwrap_or(0));
        let len = self.browse.nodes.len();
        self.browse
            .state
            .select((len > 0).then(|| pos.min(len - 1)));
    }

    pub(super) fn browse_to(&mut self, entry: &SecretEntry) {
        self.browse.mount = Some(entry.mount.clone());
        self.browse.dir = entry.parent_dir().to_owned();
        self.mode = Mode::Browse;
        self.refresh_browse(Some(&Node {
            kind: NodeKind::Secret,
            name: entry.name().to_owned(),
        }));
    }

    pub(super) fn browse_open(&mut self) -> Vec<Effect> {
        let Some(node) = self.selected_node().cloned() else {
            return Vec::new();
        };
        match node.kind {
            NodeKind::Dir => {
                match &self.browse.mount {
                    None => self.browse.mount = Some(node.name),
                    Some(_) => self.browse.dir = format!("{}{}/", self.browse.dir, node.name),
                }
                self.browse.state.select(Some(0));
                self.refresh_browse(None);
                Vec::new()
            }
            NodeKind::Unlisted => {
                self.flash("No list permission on this directory", true);
                Vec::new()
            }
            NodeKind::Secret => self
                .current_entry()
                .map(|e| self.open_entry(e))
                .unwrap_or_default(),
        }
    }

    pub(super) fn browse_up(&mut self) {
        let Some(mount) = self.browse.mount.clone() else {
            return;
        };
        if let Some(scope) = &self.scope
            && scope.is_root(&mount, &self.browse.dir)
        {
            let label = scope.label();
            self.flash(format!("Top of --path {label}"), false);
            return;
        }
        let came_from = if self.browse.dir.is_empty() {
            self.browse.mount = None;
            mount
        } else {
            let trimmed = self.browse.dir.trim_end_matches('/');
            let (parent, name) = trimmed
                .rsplit_once('/')
                .map_or(("", trimmed), |(p, n)| (p, n));
            let name = name.to_owned();
            self.browse.dir = if parent.is_empty() {
                String::new()
            } else {
                format!("{parent}/")
            };
            name
        };
        self.refresh_browse(Some(&Node {
            kind: NodeKind::Dir,
            name: came_from,
        }));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::test_support::*;
    use crossterm::event::KeyCode;

    #[test]
    fn browse_navigation_round_trip() {
        let mut app = app();
        type_str(&mut app, "stg api");
        app.update(key(KeyCode::Tab));
        assert_eq!(app.mode, Mode::Browse);
        assert_eq!(app.browse.dir, "stg/payments/stripe/");
        assert_eq!(app.current_entry(), Some(entry("stg/payments/stripe/api")));

        for _ in 0..3 {
            app.update(key(KeyCode::Backspace));
        }
        assert_eq!(app.browse.dir, "");
        assert_eq!(app.selected_node().unwrap().name, "stg");
        app.update(key(KeyCode::Backspace));
        assert_eq!(app.browse.mount, None);

        app.update(key(KeyCode::Enter)); // into `secrets`
        let names: Vec<_> = app
            .browse
            .nodes
            .iter()
            .map(|n| (n.kind, n.name.as_str()))
            .collect();
        assert_eq!(
            names,
            [
                (NodeKind::Dir, "prd"),
                (NodeKind::Dir, "stg"),
                (NodeKind::Unlisted, "locked")
            ]
        );
    }

    #[test]
    fn reindex_keeps_the_browse_selection() {
        let mut app = app();
        app.browse_to(&entry("stg/payments/stripe/api"));
        let mut index = sample_index();
        index.entries.push(entry("stg/payments/stripe/aaa"));
        index.entries.sort();
        finish_crawl_with(&mut app, index);
        assert_eq!(app.current_entry(), Some(entry("stg/payments/stripe/api")));
    }

    #[test]
    fn reindex_tells_a_directory_from_a_secret_of_the_same_name() {
        let mut app = app();
        let mut index = sample_index();
        index.entries.push(entry("stg/payments/stripe/api/old"));
        index.entries.sort();
        finish_crawl_with(&mut app, index);
        app.browse_to(&entry("stg/payments/stripe/api"));
        assert_eq!(app.current_entry(), Some(entry("stg/payments/stripe/api")));
        let mut index = (*app.index).clone();
        index.entries.push(entry("stg/payments/stripe/aaa"));
        index.entries.sort();
        finish_crawl_with(&mut app, index);
        assert_eq!(app.current_entry(), Some(entry("stg/payments/stripe/api")));
    }
}
