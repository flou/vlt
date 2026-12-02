//! Ways to hand a secret to something else: a `vault` command line, a web UI URL, the
//! fields as JSON or as `KEY=value` lines.

use secrecy::{ExposeSecret, SecretString};

use crate::config::Profile;
use crate::target::{self, Known, Target};

/// The `vault kv` command that shows `target`: `get` for a secret, `list` for a
/// directory.
pub fn command(target: &Target, namespace: Option<&str>) -> String {
    let ns = namespace
        .map(|ns| format!(" -namespace={}", shell_quote(ns)))
        .unwrap_or_default();
    match target {
        Target::Secret(e) => format!(
            "vault kv get{ns} -mount={} {}",
            shell_quote(&e.mount),
            shell_quote(&e.path)
        ),
        Target::Dir { mount, dir } if dir.is_empty() => {
            format!("vault kv list{ns} {}", shell_quote(&format!("{mount}/")))
        }
        Target::Dir { mount, dir } => format!(
            "vault kv list{ns} -mount={} {}",
            shell_quote(mount),
            shell_quote(dir)
        ),
    }
}

/// The Vault web UI page for `target` (the KV v2 UI of Vault 1.15 and later).
pub fn ui_url(addr: &str, target: &Target, namespace: Option<&str>) -> String {
    let base = addr.trim_end_matches('/');
    let page = match target {
        Target::Secret(e) => format!("{}/kv/{}/details", encode(&e.mount), encode(&e.path)),
        Target::Dir { mount, dir } if dir.is_empty() => format!("{}/kv/list", encode(mount)),
        Target::Dir { mount, dir } => format!("{}/kv/list/{}", encode(mount), dir),
    };
    let query = namespace
        .map(|ns| format!("?namespace={}", encode(ns)))
        .unwrap_or_default();
    format!("{base}/ui/vault/secrets/{page}{query}")
}

/// The web UI page of whatever `input` names (a path, an API path, a `vault kv`
/// command or a UI URL), for `vlt open`. `known` tells secrets from directories
/// when the input does not; a `--path` scope refuses anything outside it, as the
/// `:` prompt does.
pub fn ui_url_for(input: &str, profile: &Profile, known: &impl Known) -> Result<String, String> {
    let target = target::parse(input, known).ok_or_else(|| {
        format!("`{input}` is not a Vault path, `vault kv` command or web UI URL")
    })?;
    if let Some(scope) = &profile.scope {
        let (mount, path) = match &target {
            Target::Secret(e) => (&e.mount, &e.path),
            Target::Dir { mount, dir } => (mount, dir),
        };
        if !scope.contains(mount, path) {
            return Err(format!(
                "{mount}/{path} is outside --path {}",
                scope.label()
            ));
        }
    }
    Ok(ui_url(&profile.addr, &target, profile.namespace.as_deref()))
}

/// What stands in for a value that is not revealed.
pub const MASK: &str = "••••••••••••";

/// A document format for a secret's fields.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Format {
    Json,
    Yaml,
}

impl Format {
    pub const fn name(self) -> &'static str {
        match self {
            Self::Json => "JSON",
            Self::Yaml => "YAML",
        }
    }
}

/// The fields as a document; a field whose index `shown` rejects gets [`MASK`] in
/// place of its value.
pub fn document(
    fields: &[(String, SecretString)],
    format: Format,
    shown: impl Fn(usize) -> bool,
) -> SecretString {
    let pairs: Vec<(&str, &str)> = fields
        .iter()
        .enumerate()
        .map(|(i, (k, v))| {
            let value = if shown(i) { v.expose_secret() } else { MASK };
            (k.as_str(), value)
        })
        .collect();
    SecretString::from(match format {
        Format::Json => json_text(&pairs),
        Format::Yaml => yaml_text(&pairs),
    })
}

fn json_text(pairs: &[(&str, &str)]) -> String {
    let map: serde_json::Map<String, serde_json::Value> = pairs
        .iter()
        .map(|(k, v)| ((*k).to_owned(), (*v).into()))
        .collect();
    serde_json::to_string_pretty(&map).unwrap_or_default()
}

/// YAML for a flat map of strings: plain scalars when unambiguous, block scalars for
/// multi-line values, JSON-style double quotes (valid YAML) otherwise.
fn yaml_text(pairs: &[(&str, &str)]) -> String {
    if pairs.is_empty() {
        return "{}".to_owned();
    }
    let mut out = Vec::new();
    for (key, value) in pairs {
        let key = yaml_scalar(key);
        match block_scalar(value) {
            Some(block) => out.push(format!("{key}: {block}")),
            None => out.push(format!("{key}: {}", yaml_scalar(value))),
        }
    }
    out.join("\n")
}

/// `|` / `|-` and the indented lines, when a block scalar renders `value` exactly.
fn block_scalar(value: &str) -> Option<String> {
    let (body, chomp) = match value.strip_suffix('\n') {
        Some(rest) if !rest.ends_with('\n') => (rest, ""),
        Some(_) => return None,
        None => (value, "-"),
    };
    let simple = body.contains('\n')
        && !body.starts_with(' ')
        && !body.contains('\r')
        && body.lines().all(|l| l.trim_end() == l);
    if !simple {
        return None;
    }
    let lines: Vec<String> = body
        .split('\n')
        .map(|l| {
            if l.is_empty() {
                String::new()
            } else {
                format!("  {l}")
            }
        })
        .collect();
    Some(format!("|{chomp}\n{}", lines.join("\n")))
}

/// `s` as a YAML scalar that reads back as the same string.
fn yaml_scalar(s: &str) -> String {
    const RESERVED: &[&str] = &[
        "true", "false", "yes", "no", "on", "off", "y", "n", "null", "~", ".inf", "-.inf", ".nan",
    ];
    let first = s.chars().next();
    let plain = first
        .is_some_and(|c| !"-?:,[]{}#&*!|>'\"%@`.+ ".contains(c) && !c.is_ascii_digit())
        && s.trim() == s
        && !s.ends_with(':')
        && !s.contains(": ")
        && !s.contains(" #")
        && !s.chars().any(char::is_control)
        && !RESERVED.contains(&s.to_ascii_lowercase().as_str());
    if plain {
        s.to_owned()
    } else {
        serde_json::to_string(s).unwrap_or_default()
    }
}

/// The fields as `KEY=value` lines, values shell-quoted when they need it.
pub fn env(fields: &[(String, SecretString)]) -> SecretString {
    let lines: Vec<String> = fields
        .iter()
        .map(|(k, v)| format!("{k}={}", shell_quote(v.expose_secret())))
        .collect();
    SecretString::from(lines.join("\n"))
}

/// `s` as one shell word: as is when safe, else in single quotes.
pub fn shell_quote(s: &str) -> String {
    let safe = |c: char| c.is_ascii_alphanumeric() || "_-./:@%+=,".contains(c);
    if !s.is_empty() && s.chars().all(safe) {
        s.to_owned()
    } else {
        format!("'{}'", s.replace('\'', r"'\''"))
    }
}

/// Percent-encode everything but RFC 3986 unreserved characters (so `/` too).
fn encode(s: &str) -> String {
    let mut out = String::new();
    for byte in s.bytes() {
        if byte.is_ascii_alphanumeric() || b"-._~".contains(&byte) {
            out.push(byte as char);
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::index::SecretEntry;

    fn secret() -> Target {
        Target::Secret(SecretEntry {
            mount: "secrets".into(),
            path: "app/prd/db".into(),
        })
    }

    fn dir(dir: &str) -> Target {
        Target::Dir {
            mount: "secrets".into(),
            dir: dir.into(),
        }
    }

    #[test]
    fn commands() {
        assert_eq!(
            command(&secret(), None),
            "vault kv get -mount=secrets app/prd/db"
        );
        assert_eq!(
            command(&secret(), Some("team a")),
            "vault kv get -namespace='team a' -mount=secrets app/prd/db"
        );
        assert_eq!(
            command(&dir("app/"), None),
            "vault kv list -mount=secrets app/"
        );
        assert_eq!(command(&dir(""), None), "vault kv list secrets/");
    }

    #[test]
    fn urls() {
        assert_eq!(
            ui_url("https://v.example/", &secret(), None),
            "https://v.example/ui/vault/secrets/secrets/kv/app%2Fprd%2Fdb/details"
        );
        assert_eq!(
            ui_url("https://v.example", &dir("app/"), Some("team")),
            "https://v.example/ui/vault/secrets/secrets/kv/list/app/?namespace=team"
        );
    }

    #[test]
    fn url_for_any_input() {
        let mut config = crate::config::resolve(
            crate::config::FileConfig::default(),
            None,
            Some("https://v.example"),
            None,
        )
        .unwrap();
        let index = crate::index::Index::default();
        let url = |input: &str, profile: &Profile| ui_url_for(input, profile, &index);
        let details = "https://v.example/ui/vault/secrets/secrets/kv/app%2Fprd%2Fdb/details";
        assert_eq!(
            url("secrets/app/prd/db", config.profile()).unwrap(),
            details
        );
        assert_eq!(
            url("vault kv get -mount=secrets app/prd/db", config.profile()).unwrap(),
            details
        );
        assert_eq!(
            url("secrets/app/", config.profile()).unwrap(),
            "https://v.example/ui/vault/secrets/secrets/kv/list/app/"
        );
        assert!(url("", config.profile()).is_err());

        config.confine(&["secrets/other/".into()]).unwrap();
        let err = url("secrets/app/prd/db", config.profile()).unwrap_err();
        assert!(err.contains("outside --path secrets/other/"), "{err}");
        assert!(url("secrets/other/x", config.profile()).is_ok());
    }

    #[test]
    fn urls_and_commands_parse_back() {
        struct NoIndex;
        impl crate::target::Known for NoIndex {
            fn mounts(&self) -> &[String] {
                &[]
            }
            fn is_secret(&self, _: &SecretEntry) -> bool {
                false
            }
            fn is_dir(&self, _: &str, _: &str) -> bool {
                false
            }
        }
        for target in [secret(), dir("app/"), dir("")] {
            let url = ui_url("https://v.example", &target, None);
            assert_eq!(crate::target::parse(&url, &NoIndex), Some(target.clone()));
            let cmd = command(&target, None);
            assert_eq!(crate::target::parse(&cmd, &NoIndex), Some(target));
        }
    }

    fn yaml(pairs: &[(&str, &str)]) -> String {
        yaml_text(pairs)
    }

    #[test]
    fn yaml_scalars_read_back_as_strings() {
        assert_eq!(yaml(&[("USER", "app")]), "USER: app");
        assert_eq!(yaml(&[("PORT", "5432")]), "PORT: \"5432\"");
        assert_eq!(yaml(&[("ON", "yes")]), "\"ON\": \"yes\"");
        assert_eq!(yaml(&[("A", "")]), "A: \"\"");
        assert_eq!(yaml(&[("A", "x: y #z")]), "A: \"x: y #z\"");
        assert_eq!(yaml(&[("A", " padded")]), "A: \" padded\"");
        assert_eq!(yaml(&[("A", "-----BEGIN")]), "A: \"-----BEGIN\"");
        assert_eq!(yaml(&[]), "{}");
    }

    #[test]
    fn yaml_block_scalars_for_multiline_values() {
        assert_eq!(yaml(&[("K", "a\nb")]), "K: |-\n  a\n  b");
        assert_eq!(yaml(&[("K", "a\n\nb\n")]), "K: |\n  a\n\n  b");
        // Not exact as a block: quoted instead.
        assert_eq!(yaml(&[("K", "a\nb\n\n")]), "K: \"a\\nb\\n\\n\"");
        assert_eq!(yaml(&[("K", " a\nb")]), "K: \" a\\nb\"");
    }

    #[test]
    fn env_and_json() {
        let fields = vec![
            ("USER".to_owned(), SecretString::from("app".to_owned())),
            (
                "PASS".to_owned(),
                SecretString::from("it's a $ecret".to_owned()),
            ),
        ];
        assert_eq!(
            env(&fields).expose_secret(),
            "USER=app\nPASS='it'\\''s a $ecret'"
        );
        let doc = document(&fields, Format::Json, |_| true);
        let json: serde_json::Value = serde_json::from_str(doc.expose_secret()).unwrap();
        assert_eq!(json["PASS"], "it's a $ecret");
        let masked = document(&fields, Format::Json, |i| i == 0);
        assert!(!masked.expose_secret().contains("ecret"));
        assert!(masked.expose_secret().contains(MASK));
    }
}
