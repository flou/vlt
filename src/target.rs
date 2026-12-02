//! Turn whatever someone pasted into a secret or a directory: a plain `mount/path`, a
//! `vault kv get …` command line, an API path (`/v1/mount/data/path`) or a Vault web UI
//! URL.

use crate::index::{Index, SecretEntry};

/// Where a pasted reference points.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Target {
    Secret(SecretEntry),
    /// A directory; `dir` is `""` (mount root) or ends with `/`.
    Dir {
        mount: String,
        dir: String,
    },
}

/// What the parser could not decide alone: is a path a secret or a directory? `None`
/// when the index does not know.
pub trait Known {
    fn mounts(&self) -> &[String];
    fn is_secret(&self, entry: &SecretEntry) -> bool;
    fn is_dir(&self, mount: &str, dir: &str) -> bool;
}

impl Known for Index {
    fn mounts(&self) -> &[String] {
        &self.mounts
    }

    fn is_secret(&self, entry: &SecretEntry) -> bool {
        self.entries.binary_search(entry).is_ok()
    }

    fn is_dir(&self, mount: &str, dir: &str) -> bool {
        self.entries
            .iter()
            .any(|e| e.mount == mount && e.path.starts_with(dir))
            || self
                .unlisted
                .iter()
                .any(|u| u.mount == mount && u.dir.starts_with(dir))
    }
}

/// Parse `input`; `None` when it does not look like a Vault path at all.
/// Paths with a `.` or `..` segment or a control character (a `%09` in a pasted
/// link, say) are not targets: the HTTP client would refuse them anyway.
pub fn parse(input: &str, known: &impl Known) -> Option<Target> {
    parse_any(input, known).filter(|t| {
        let (mount, path) = match t {
            Target::Secret(e) => (&e.mount, &e.path),
            Target::Dir { mount, dir } => (mount, dir),
        };
        crate::vault::valid_path(mount) && crate::vault::valid_path(path)
    })
}

fn parse_any(input: &str, known: &impl Known) -> Option<Target> {
    let input = input.trim();
    // A command keeps its own quotes; stripping them would unbalance the last word.
    let input = if input.starts_with("vault ") {
        input
    } else {
        input
            .trim_matches(|c| matches!(c, '"' | '\'' | '`'))
            .trim()
    };
    if input.is_empty() {
        return None;
    }
    if let Some((_, rest)) = input.split_once("/ui/vault/secrets/") {
        return from_ui_url(rest, known);
    }
    if input.starts_with("vault ") {
        return from_command(input, known);
    }
    if input.contains(char::is_whitespace) {
        return None;
    }
    from_path(input, None, known)
}

/// `https://vault/ui/vault/secrets/<mount>/kv/<path, %2F-encoded>/details?version=2`,
/// `…/kv/list/<dir>/`, and the older UI's `…/<mount>/show/<path>` and `…/list/<dir>/`.
fn from_ui_url(rest: &str, known: &impl Known) -> Option<Target> {
    let rest = rest.split(['?', '#']).next().unwrap_or_default();
    // Split on the raw `/` first: an encoded `%2F` belongs to a name, and only a real
    // `/` is structure. Each part is decoded after it has been told apart.
    let mut segments = rest.split('/');
    let mount = decode(segments.next().unwrap_or_default());
    let segments: Vec<&str> = segments.collect();
    let join = |parts: &[&str]| {
        parts
            .iter()
            .map(|p| decode(p))
            .collect::<Vec<_>>()
            .join("/")
    };
    let path = match segments.as_slice() {
        [] | [""] | ["kv"] | ["kv", "list"] | ["list"] => {
            return Some(Target::Dir {
                mount,
                dir: String::new(),
            });
        }
        ["kv", "list", dir @ ..] | ["list", dir @ ..] => {
            return Some(dir_target(mount, &join(dir)));
        }
        // The older UI's pages have no suffix, so `show/app/edit` is the secret `app/edit`.
        ["show", path @ ..] | ["edit", path @ ..] => join(path),
        ["kv", path @ ..] | path => join(strip_page_suffix(path)),
    };
    Some(classify(mount, &path, known))
}

/// Drop the page name the KV UI appends to a secret's path (`…/details`), keeping at
/// least one segment so a secret that is itself called `details` survives.
fn strip_page_suffix<'a>(segments: &'a [&'a str]) -> &'a [&'a str] {
    let n = match segments {
        [.., _, "metadata", "edit"] => 2,
        [.., _, "details" | "metadata" | "paths" | "edit"] => 1,
        _ => 0,
    };
    &segments[..segments.len() - n]
}

/// `vault kv get [-flags] [-mount=m] path`, `vault kv list …`, `vault kv metadata get …`,
/// and `vault read mount/data/path`.
fn from_command(input: &str, known: &impl Known) -> Option<Target> {
    // Flags that take their value as the next word.
    const VALUED: &[&str] = &[
        "mount",
        "field",
        "version",
        "format",
        "address",
        "namespace",
        "ns",
        "ca-cert",
        "ca-path",
        "client-cert",
        "client-key",
        "tls-server-name",
        "wrap-ttl",
        "mfa",
        "header",
        "agent-address",
        "log-level",
        "log-format",
    ];
    let words = shell_words(input)?;
    let mut words = words.iter().map(String::as_str).skip(1);
    let mut list = false;
    let mut mount = None;
    let mut path = None;
    while let Some(word) = words.next() {
        if let Some(flag) = word.strip_prefix('-') {
            let flag = flag.trim_start_matches('-');
            match flag.split_once('=') {
                Some(("mount", value)) => mount = Some(value.to_owned()),
                Some(_) => {}
                None if VALUED.contains(&flag) => {
                    let value = words.next();
                    if flag == "mount" {
                        mount = value.map(str::to_owned);
                    }
                }
                None => {}
            }
            continue;
        }
        match word {
            "kv" | "get" | "read" | "metadata" | "undelete" => {}
            "list" | "ls" => list = true,
            other => {
                path = Some(other);
                break;
            }
        }
    }
    let path = path?;
    match mount {
        Some(mount) if list => Some(dir_target(mount, path)),
        Some(mount) => Some(classify(mount, path.trim_matches('/'), known)),
        None if list => from_path(path, Some(true), known),
        None => from_path(path, None, known),
    }
}

/// Split a command line the way a POSIX shell would: whitespace separates words,
/// single quotes keep everything, double quotes keep everything but `\"` and `\\`,
/// and a backslash escapes the next character. `None` for an unterminated quote.
/// Needed because a path copied with `shell_quote` may hold spaces.
fn shell_words(input: &str) -> Option<Vec<String>> {
    let mut words = Vec::new();
    let mut word = String::new();
    let mut started = false;
    let mut chars = input.chars();
    while let Some(c) = chars.next() {
        match c {
            c if c.is_whitespace() => {
                if started {
                    words.push(std::mem::take(&mut word));
                    started = false;
                }
            }
            '\'' => {
                started = true;
                loop {
                    match chars.next()? {
                        '\'' => break,
                        c => word.push(c),
                    }
                }
            }
            '"' => {
                started = true;
                loop {
                    match chars.next()? {
                        '"' => break,
                        '\\' => match chars.next()? {
                            c @ ('"' | '\\') => word.push(c),
                            c => {
                                word.push('\\');
                                word.push(c);
                            }
                        },
                        c => word.push(c),
                    }
                }
            }
            '\\' => {
                started = true;
                word.push(chars.next()?);
            }
            c => {
                started = true;
                word.push(c);
            }
        }
    }
    if started {
        words.push(word);
    }
    Some(words)
}

/// `mount/path`, `/v1/mount/data/path`, `mount/metadata/dir/`. `dir` forces a directory.
fn from_path(input: &str, dir: Option<bool>, known: &impl Known) -> Option<Target> {
    let api = input.trim_start_matches('/').starts_with("v1/");
    let path = input.trim_start_matches('/');
    let path = path.strip_prefix("v1/").unwrap_or(path);
    let mount = known
        .mounts()
        .iter()
        .filter(|m| path == m.as_str() || path.starts_with(&format!("{m}/")))
        .max_by_key(|m| m.len())
        .cloned()
        .or_else(|| path.split('/').next().map(str::to_owned))
        .filter(|m| !m.is_empty())?;
    let rest = path[mount.len()..].trim_start_matches('/');
    // `data/` and `metadata/` are the KV v2 API's, unless the index knows a secret
    // that really starts with them.
    let stripped = rest
        .strip_prefix("data/")
        .or_else(|| rest.strip_prefix("metadata/"));
    let rest = match stripped {
        Some(s) if api || !exists(&mount, rest, known) => s,
        _ => rest,
    };
    if dir == Some(true) || rest.is_empty() || rest.ends_with('/') {
        return Some(dir_target(mount, rest));
    }
    Some(classify(mount, rest, known))
}

fn exists(mount: &str, path: &str, known: &impl Known) -> bool {
    let entry = SecretEntry {
        mount: mount.to_owned(),
        path: path.trim_end_matches('/').to_owned(),
    };
    known.is_secret(&entry) || known.is_dir(mount, &format!("{}/", entry.path))
}

/// A secret, unless the index knows `path` only as a directory.
fn classify(mount: String, path: &str, known: &impl Known) -> Target {
    let path = path.trim_matches('/');
    let entry = SecretEntry {
        mount,
        path: path.to_owned(),
    };
    if path.is_empty()
        || (!known.is_secret(&entry) && known.is_dir(&entry.mount, &format!("{path}/")))
    {
        return dir_target(entry.mount, path);
    }
    Target::Secret(entry)
}

fn dir_target(mount: String, dir: &str) -> Target {
    let dir = dir.trim_matches('/');
    Target::Dir {
        mount,
        dir: if dir.is_empty() {
            String::new()
        } else {
            format!("{dir}/")
        },
    }
}

/// Percent-decoding, enough for the paths the Vault UI encodes (`%2F` and friends).
fn decode(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && let Some(hex) = s.get(i + 1..i + 3)
            && let Ok(byte) = u8::from_str_radix(hex, 16)
        {
            out.push(byte);
            i += 3;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Idx {
        mounts: Vec<String>,
        secrets: Vec<SecretEntry>,
    }

    impl Known for Idx {
        fn mounts(&self) -> &[String] {
            &self.mounts
        }
        fn is_secret(&self, entry: &SecretEntry) -> bool {
            self.secrets.contains(entry)
        }
        fn is_dir(&self, mount: &str, dir: &str) -> bool {
            self.secrets
                .iter()
                .any(|e| e.mount == mount && e.path.starts_with(dir))
        }
    }

    fn idx() -> Idx {
        Idx {
            mounts: vec!["secrets".into(), "team/kv".into()],
            secrets: vec![
                entry("secrets", "app/prd/db"),
                entry("team/kv", "x/y"),
                entry("secrets", "data/real"),
            ],
        }
    }

    fn entry(mount: &str, path: &str) -> SecretEntry {
        SecretEntry {
            mount: mount.into(),
            path: path.into(),
        }
    }

    fn secret(mount: &str, path: &str) -> Option<Target> {
        Some(Target::Secret(entry(mount, path)))
    }

    fn dir(mount: &str, dir: &str) -> Option<Target> {
        Some(Target::Dir {
            mount: mount.into(),
            dir: dir.into(),
        })
    }

    #[test]
    fn plain_and_api_paths() {
        let k = idx();
        assert_eq!(
            parse("secrets/app/prd/db", &k),
            secret("secrets", "app/prd/db")
        );
        assert_eq!(
            parse(" 'secrets/app/prd/db' ", &k),
            secret("secrets", "app/prd/db")
        );
        assert_eq!(
            parse("/v1/secrets/data/app/prd/db", &k),
            secret("secrets", "app/prd/db")
        );
        assert_eq!(
            parse("secrets/metadata/app/prd/db", &k),
            secret("secrets", "app/prd/db")
        );
        assert_eq!(
            parse("secrets/data/real", &k),
            secret("secrets", "data/real")
        );
        assert_eq!(parse("team/kv/x/y", &k), secret("team/kv", "x/y"));
        assert_eq!(parse("secrets/app/prd", &k), dir("secrets", "app/prd/"));
        assert_eq!(parse("secrets/app/", &k), dir("secrets", "app/"));
        assert_eq!(parse("secrets", &k), dir("secrets", ""));
        assert_eq!(parse("other/new/thing", &k), secret("other", "new/thing"));
        assert_eq!(parse("", &k), None);
        assert_eq!(parse("not a path", &k), None);
    }

    #[test]
    fn cli_commands() {
        let k = idx();
        assert_eq!(
            parse("vault kv get -mount=secrets app/prd/db", &k),
            secret("secrets", "app/prd/db")
        );
        assert_eq!(
            parse("vault kv get -field=password -mount secrets app/prd/db", &k),
            secret("secrets", "app/prd/db")
        );
        assert_eq!(
            parse("vault kv get secrets/app/prd/db", &k),
            secret("secrets", "app/prd/db")
        );
        assert_eq!(
            parse("vault kv metadata get -mount=secrets app/prd/db", &k),
            secret("secrets", "app/prd/db")
        );
        assert_eq!(
            parse("vault kv list secrets/app", &k),
            dir("secrets", "app/")
        );
        assert_eq!(
            parse("vault kv list -mount=secrets app", &k),
            dir("secrets", "app/")
        );
        assert_eq!(
            parse("vault read secrets/data/app/prd/db", &k),
            secret("secrets", "app/prd/db")
        );
    }

    #[test]
    fn cli_valued_flags_do_not_leak_into_the_path() {
        let k = idx();
        for flags in [
            "-ca-cert /etc/ca.pem",
            "-ca-path /etc/ca",
            "-client-cert /etc/c.pem -client-key /etc/c.key",
            "-wrap-ttl 5m",
            "-wrap-ttl=5m",
            "-tls-server-name vault.internal",
            "-mfa totp:123456",
            "-header X-Foo=bar",
            "--ca-cert /etc/ca.pem",
        ] {
            assert_eq!(
                parse(&format!("vault kv get {flags} secrets/app/prd/db"), &k),
                secret("secrets", "app/prd/db"),
                "{flags}"
            );
            assert_eq!(
                parse(
                    &format!("vault kv get {flags} -mount=secrets app/prd/db"),
                    &k
                ),
                secret("secrets", "app/prd/db"),
                "{flags}"
            );
        }
    }

    #[test]
    fn cli_quoted_words() {
        let k = idx();
        assert_eq!(
            parse("vault kv get -mount=secrets 'team #1/a b'", &k),
            secret("secrets", "team #1/a b")
        );
        assert_eq!(
            parse("vault kv get -mount=secrets \"a b/it's\"", &k),
            secret("secrets", "a b/it's")
        );
        assert_eq!(
            parse("vault kv get -mount=secrets 'it'\\''s'", &k),
            secret("secrets", "it's")
        );
        assert_eq!(parse("vault kv get -mount=secrets 'oops", &k), None);
    }

    #[test]
    fn ui_urls() {
        let k = idx();
        assert_eq!(
            parse(
                "https://v.example/ui/vault/secrets/secrets/kv/app%2Fprd%2Fdb/details?version=3",
                &k
            ),
            secret("secrets", "app/prd/db")
        );
        assert_eq!(
            parse(
                "https://v.example/ui/vault/secrets/secrets/kv/app%2Fprd%2Fdb",
                &k
            ),
            secret("secrets", "app/prd/db")
        );
        assert_eq!(
            parse(
                "https://v.example/ui/vault/secrets/secrets/kv/list/app/prd/",
                &k
            ),
            dir("secrets", "app/prd/")
        );
        assert_eq!(
            parse(
                "https://v.example/ui/vault/secrets/secrets/show/app/prd/db",
                &k
            ),
            secret("secrets", "app/prd/db")
        );
        assert_eq!(
            parse(
                "https://v.example/ui/vault/secrets/team%2Fkv/kv/x%2Fy/details",
                &k
            ),
            secret("team/kv", "x/y")
        );
        assert_eq!(
            parse("https://v.example/ui/vault/secrets/secrets/kv/list", &k),
            dir("secrets", "")
        );
    }

    #[test]
    fn ui_urls_keep_names_that_look_like_markers() {
        let k = idx();
        let ui = "https://v.example/ui/vault/secrets";
        // An encoded `/` is part of the name, not a structural separator.
        assert_eq!(
            parse(&format!("{ui}/secrets/kv/list%2Fx/details"), &k),
            secret("secrets", "list/x")
        );
        assert_eq!(
            parse(&format!("{ui}/secrets/kv/show%2Fx"), &k),
            secret("secrets", "show/x")
        );
        // Names that end like a page suffix.
        for name in ["app/edit", "app/details", "app/metadata", "app/paths"] {
            let enc = name.replace('/', "%2F");
            assert_eq!(
                parse(&format!("{ui}/secrets/kv/{enc}/details"), &k),
                secret("secrets", name),
                "{name}"
            );
            assert_eq!(
                parse(&format!("{ui}/secrets/kv/{enc}"), &k),
                secret("secrets", name),
                "{name}"
            );
            assert_eq!(
                parse(&format!("{ui}/secrets/show/{name}"), &k),
                secret("secrets", name),
                "{name}"
            );
        }
        assert_eq!(
            parse(&format!("{ui}/secrets/kv/app%2Fother/metadata/edit"), &k),
            secret("secrets", "app/other")
        );
        assert_eq!(
            parse(&format!("{ui}/secrets/kv/list/a%20b/"), &k),
            dir("secrets", "a b/")
        );
    }

    #[test]
    fn control_chars_and_dot_segments_are_not_targets() {
        let k = idx();
        let ui = "https://vault.example.com/ui/vault/secrets";
        assert_eq!(
            parse(&format!("{ui}/secrets/kv/app%2F.%09.%2Fx/details"), &k),
            None
        );
        assert_eq!(
            parse(&format!("{ui}/secrets/kv/app%2F%09x/details"), &k),
            None
        );
        assert_eq!(
            parse(&format!("{ui}/secrets/kv/app%2F..%2Fx/details"), &k),
            None
        );
        assert_eq!(parse(&format!("{ui}/sec%0Arets/kv/x/details"), &k), None);
        assert_eq!(parse(&format!("{ui}/secrets/kv/list/a%09/"), &k), None);
        assert_eq!(parse("secrets/app/../x", &k), None);
        assert_eq!(parse("secrets/app/\u{7f}x", &k), None);
    }
}
