//! Profiles and settings: `~/.config/vlt/config.toml`, falling back to `VAULT_ADDR`.
//!
//! ```toml
//! refresh_secs = 14400         # re-crawl when the index is older than this
//! clipboard_clear_secs = 30    # 0 disables auto-clear
//! concurrency = 6              # LISTs in flight during a crawl (1-32)
//! max_requests_per_sec = 20    # crawl rate cap; 0 removes it
//! preview = true               # start with the preview pane open (v toggles it)
//! leaf_first = true            # results: the secret's name first, its directories after
//! default_profile = "staging"
//!
//! [[profile]]
//! name = "staging"
//! addr = "https://vault.staging.example"
//! # namespace = "team"
//! # roots = ["secrets/apps"]   # crawl only these subtrees
//! # token_file = "~/.vault-token-staging"
//! # color = "red"                  # accent colour: a name or "#rrggbb"
//! # web_ui = "legacy"              # web UI links; unset, asked of the server
//! # refresh_secs = 600             # the four top-level settings above can be
//! #                                # overridden per profile
//!
//! [keys.list]                  # remap keys, see docs/keys.md
//! down = ["j", "ctrl-e"]
//! ```

use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{Context, bail};
use ratatui::style::Color;
use secrecy::SecretString;
use serde::{Deserialize, Deserializer};

use crate::index::Scope;
use crate::index::crawler;
use crate::keymap::{self, Keymap, UserKeys};
use crate::share::WebUi;
use crate::vault::VaultError;

/// The commented config `vlt init-config` writes.
pub const EXAMPLE: &str = include_str!("config.example.toml");

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Profile {
    pub name: String,
    pub addr: String,
    #[serde(default)]
    pub namespace: Option<String>,
    /// Crawl only these `mount/dir` roots instead of auto-discovery.
    #[serde(default)]
    pub roots: Option<Vec<String>>,
    #[serde(default)]
    pub token_file: Option<PathBuf>,
    /// Accent colour, so that servers (prod, staging…) are told apart at a glance.
    #[serde(default, deserialize_with = "color")]
    pub color: Option<Color>,
    /// Overrides of the top-level settings, for this server only.
    #[serde(default)]
    pub refresh_secs: Option<u64>,
    #[serde(default)]
    pub clipboard_clear_secs: Option<u64>,
    #[serde(default)]
    pub concurrency: Option<usize>,
    #[serde(default)]
    pub max_requests_per_sec: Option<u32>,
    /// The web UI's URL shape; unset, vlt asks the server which one it has.
    #[serde(default)]
    pub web_ui: Option<WebUi>,
    /// Set by `--path`, never from the file: unlike `roots`, which only picks
    /// where the crawl starts, a scope also refuses reads outside it.
    #[serde(skip)]
    pub scope: Option<Scope>,
}

impl Profile {
    /// Name of this profile's index cache. A scoped session keeps its own, so
    /// that its narrow index never replaces the full one.
    pub fn cache_name(&self) -> String {
        match &self.scope {
            Some(scope) => format!("{}@{}", self.name, scope.label()),
            None => self.name.clone(),
        }
    }
}

fn color<'de, D: Deserializer<'de>>(d: D) -> Result<Option<Color>, D::Error> {
    let name = String::deserialize(d)?;
    name.parse().map(Some).map_err(|_| {
        serde::de::Error::custom(format!(
            "invalid colour `{name}`: use a name like \"red\" or a hex code like \"#d33682\""
        ))
    })
}

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FileConfig {
    default_profile: Option<String>,
    refresh_secs: Option<u64>,
    clipboard_clear_secs: Option<u64>,
    concurrency: Option<usize>,
    max_requests_per_sec: Option<u32>,
    preview: Option<bool>,
    leaf_first: Option<bool>,
    #[serde(default, rename = "profile")]
    profiles: Vec<Profile>,
    #[serde(default)]
    keys: UserKeys,
}

#[derive(Debug, Clone)]
pub struct Config {
    /// The file the settings came from; `None` when there was none.
    pub file: Option<PathBuf>,
    pub profiles: Vec<Profile>,
    pub active: usize,
    pub keymap: Keymap,
    // Top-level settings; the active profile's own values take precedence.
    refresh_secs: Option<u64>,
    clipboard_clear_secs: Option<u64>,
    concurrency: Option<usize>,
    max_requests_per_sec: Option<u32>,
    preview: Option<bool>,
    leaf_first: Option<bool>,
}

impl Config {
    /// Whether search results show the secret's name first, then its directories.
    pub fn leaf_first(&self) -> bool {
        self.leaf_first.unwrap_or(true)
    }

    /// Whether the results and the browser start with the preview pane open.
    pub fn preview(&self) -> bool {
        self.preview.unwrap_or(true)
    }

    pub fn profile(&self) -> &Profile {
        &self.profiles[self.active]
    }

    /// How old the index may get before a background re-crawl.
    pub fn refresh(&self) -> Duration {
        let secs = self.profile().refresh_secs.or(self.refresh_secs);
        Duration::from_secs(secs.unwrap_or(14400).max(30))
    }

    /// How long a copied secret stays on the clipboard; zero keeps it.
    pub fn clipboard_clear(&self) -> Duration {
        let secs = self
            .profile()
            .clipboard_clear_secs
            .or(self.clipboard_clear_secs);
        Duration::from_secs(secs.unwrap_or(30))
    }

    /// Requests in flight during a crawl.
    pub fn concurrency(&self) -> usize {
        let n = self.profile().concurrency.or(self.concurrency);
        n.unwrap_or(6).clamp(1, 32)
    }

    /// How hard a crawl may push on Vault: `concurrency`, and at most
    /// `max_requests_per_sec` requests started per second (default 20; 0: no cap).
    /// The default keeps a crawl of a large Vault from bursting at whatever
    /// rate the server can answer.
    pub fn crawl_limits(&self) -> crawler::Limits {
        let per_sec = self
            .profile()
            .max_requests_per_sec
            .or(self.max_requests_per_sec);
        crawler::Limits {
            concurrency: self.concurrency(),
            per_sec: Some(per_sec.unwrap_or(20)).filter(|&n| n > 0),
        }
    }

    /// Confines the active profile to `paths` (`--path`, each `mount/dir`): only
    /// they are crawled, read and browsed. Other profiles are left as they are.
    pub fn confine(&mut self, paths: &[String]) -> anyhow::Result<()> {
        if paths.is_empty() {
            return Ok(());
        }
        if let Some(bad) = paths.iter().find(|p| !crate::vault::valid_path(p)) {
            bail!("--path {bad:?}: `.` and `..` segments and control characters are not allowed");
        }
        let plan = crawler::plan_from_roots(paths);
        let scope = Scope::new(plan.seeds).context("--path needs a `mount/dir` path")?;
        let profile = &mut self.profiles[self.active];
        profile.roots = Some(paths.to_vec());
        profile.scope = Some(scope);
        Ok(())
    }

    pub fn default_path() -> Option<PathBuf> {
        let base = std::env::var_os("XDG_CONFIG_HOME")
            .map(PathBuf::from)
            .or_else(|| directories::BaseDirs::new().map(|d| d.home_dir().join(".config")))?;
        Some(base.join("vlt").join("config.toml"))
    }

    /// Writes the commented example config to `path` (else the default
    /// location) and returns where it went. An existing file is kept unless
    /// `force`.
    pub fn write_example(path: Option<&Path>, force: bool) -> anyhow::Result<PathBuf> {
        let path = path
            .map(Path::to_path_buf)
            .or_else(Self::default_path)
            .context("no home directory: pass --config")?;
        if path.exists() && !force {
            bail!(
                "{} already exists; pass --force to overwrite it",
                path.display()
            );
        }
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)
                .with_context(|| format!("creating {}", parent.display()))?;
        }
        std::fs::write(&path, EXAMPLE).with_context(|| format!("writing {}", path.display()))?;
        Ok(path)
    }

    pub fn load(
        path: Option<&Path>,
        cli_profile: Option<&str>,
        cli_addr: Option<&str>,
    ) -> anyhow::Result<Self> {
        let (file, used) = read_file(path)?;
        let mut config = resolve(
            file,
            cli_profile,
            cli_addr,
            std::env::var("VAULT_ADDR").ok(),
        )?;
        config.file = used;
        Ok(config)
    }
}

/// The key bindings from the config file's `[keys]` tables, for `vlt keys`; unlike
/// [`Config::load`], it needs no Vault address.
pub fn load_keymap(path: Option<&Path>) -> anyhow::Result<Keymap> {
    let (file, _) = read_file(path)?;
    keymap::resolve(&file.keys).context("in the [keys] tables")
}

/// Parses the config file at `path`, else at the default path; with no file
/// there, the defaults. Returns the file actually read.
fn read_file(path: Option<&Path>) -> anyhow::Result<(FileConfig, Option<PathBuf>)> {
    let explicit = path.is_some();
    match path.map(Path::to_path_buf).or_else(Config::default_path) {
        Some(p) if p.exists() => {
            let text =
                std::fs::read_to_string(&p).with_context(|| format!("reading {}", p.display()))?;
            let file = toml::from_str(&text).with_context(|| format!("parsing {}", p.display()))?;
            Ok((file, Some(p)))
        }
        Some(p) if explicit => bail!("config file {} does not exist", p.display()),
        _ => Ok((FileConfig::default(), None)),
    }
}

fn host_of(addr: &str) -> String {
    reqwest::Url::parse(addr)
        .ok()
        .and_then(|u| u.host_str().map(str::to_owned))
        .unwrap_or_else(|| addr.to_owned())
}

fn adhoc(addr: &str) -> Profile {
    Profile {
        name: host_of(addr),
        addr: addr.to_owned(),
        namespace: None,
        roots: None,
        token_file: None,
        color: None,
        refresh_secs: None,
        clipboard_clear_secs: None,
        concurrency: None,
        max_requests_per_sec: None,
        web_ui: None,
        scope: None,
    }
}

/// Picks the active profile: `--addr` (its profile if one has that address),
/// then `--profile`, then `default_profile`, then the profile matching
/// `VAULT_ADDR`, then the first one; without profiles, `VAULT_ADDR` alone.
pub fn resolve(
    file: FileConfig,
    cli_profile: Option<&str>,
    cli_addr: Option<&str>,
    env_addr: Option<String>,
) -> anyhow::Result<Config> {
    let mut profiles = file.profiles;
    // Names key the cache files and `--profile`, so two of the same would clash.
    for (i, p) in profiles.iter().enumerate() {
        if profiles[..i].iter().any(|q| q.name == p.name) {
            bail!("duplicate profile name `{}` in the config file", p.name);
        }
    }
    let by_addr =
        |profiles: &[Profile], addr: &str| profiles.iter().position(|p| same_addr(&p.addr, addr));
    let active = if let Some(addr) = cli_addr {
        // A known server keeps its settings and colour.
        by_addr(&profiles, addr).unwrap_or_else(|| {
            profiles.insert(0, adhoc(addr));
            0
        })
    } else if let Some(name) = cli_profile.or(file.default_profile.as_deref()) {
        profiles
            .iter()
            .position(|p| p.name == name)
            .with_context(|| {
                let known: Vec<_> = profiles.iter().map(|p| p.name.as_str()).collect();
                format!("unknown profile `{name}` (known: {})", known.join(", "))
            })?
    } else if let Some(i) = env_addr.as_deref().and_then(|a| by_addr(&profiles, a)) {
        i
    } else if !profiles.is_empty() {
        0
    } else if let Some(addr) = env_addr.as_deref() {
        profiles.push(adhoc(addr));
        0
    } else {
        bail!(
            "no Vault address: set VAULT_ADDR, pass --addr, or add a [[profile]] to ~/.config/vlt/config.toml (`vlt init-config` writes an example)"
        );
    };
    let keymap = keymap::resolve(&file.keys).context("in the [keys] tables")?;
    Ok(Config {
        file: None,
        keymap,
        profiles,
        active,
        refresh_secs: file.refresh_secs,
        clipboard_clear_secs: file.clipboard_clear_secs,
        concurrency: file.concurrency,
        max_requests_per_sec: file.max_requests_per_sec,
        preview: file.preview,
        leaf_first: file.leaf_first,
    })
}

/// Token lookup, following the Vault CLI so that several servers work side by
/// side:
///
/// 1. the profile's `token_file`;
/// 2. `VAULT_TOKEN`, only when `VAULT_ADDR` names this profile's server;
/// 3. the `token_helper` from the Vault CLI config (`$VAULT_CONFIG_PATH`, else
///    `~/.vault`), run as `<helper> get` with `VAULT_ADDR` set to the
///    profile's address (e.g. vault-token-helper, which stores one token per
///    server);
/// 4. without a helper, `~/.vault-token` (written by `vault login`), again only
///    when `VAULT_ADDR` names this profile's server.
///
/// `VAULT_TOKEN` and `~/.vault-token` hold one token for the server in
/// `VAULT_ADDR`: they say nothing about which server that is, so a profile for
/// any other server, or any server at all when `VAULT_ADDR` is unset, gets no
/// token rather than one meant for another Vault. Without a token, the error
/// says why and what to configure.
pub fn load_token(profile: &Profile) -> Result<SecretString, VaultError> {
    token_or_error(find_token(profile), profile)
}

fn token_or_error(found: FoundToken, profile: &Profile) -> Result<SecretString, VaultError> {
    match found.token {
        Some(token) => Ok(token),
        None => Err(VaultError::NoToken(found.why_none(profile))),
    }
}

/// Where a profile's token comes from, for `vlt check`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TokenSource {
    TokenFile(PathBuf),
    Env,
    Helper(PathBuf),
    VaultTokenFile(PathBuf),
    /// `VAULT_TOKEN` and `~/.vault-token` were left alone: they belong to the
    /// server in `VAULT_ADDR` (`None`: unset), not this profile's.
    OtherServer {
        vault_addr: Option<String>,
    },
    /// No home directory, so neither the Vault CLI config nor `~/.vault-token`.
    Nowhere,
}

impl std::fmt::Display for TokenSource {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::TokenFile(p) => write!(f, "token_file {}", p.display()),
            Self::Env => f.write_str("VAULT_TOKEN"),
            Self::Helper(p) => write!(f, "token helper {}", p.display()),
            Self::VaultTokenFile(p) => write!(f, "{}", p.display()),
            Self::OtherServer { .. } => {
                f.write_str("nowhere (VAULT_TOKEN and ~/.vault-token are for another server)")
            }
            Self::Nowhere => f.write_str("nowhere (no home directory)"),
        }
    }
}

/// The token lookup's outcome: the source that decided, and its token if it
/// had one. A source that is configured but empty (a `token_file` that does
/// not exist, a helper that fails) still decides: later sources are not tried.
#[derive(Debug)]
pub struct FoundToken {
    pub source: TokenSource,
    pub token: Option<SecretString>,
}

impl FoundToken {
    /// Why there is no token for `profile`, and how to get one.
    pub fn why_none(&self, profile: &Profile) -> String {
        match &self.source {
            TokenSource::OtherServer { vault_addr } => {
                let vault_addr = match vault_addr {
                    Some(addr) => format!("VAULT_ADDR is {addr}"),
                    None => "VAULT_ADDR is unset".to_owned(),
                };
                format!(
                    "VAULT_TOKEN and ~/.vault-token are used only for the server in VAULT_ADDR, \
                     and {vault_addr}. Set token_file in profile {}, configure a Vault \
                     token_helper, or run with VAULT_ADDR={}",
                    profile.name, profile.addr
                )
            }
            source => format!("none in {source}: log in with `vault login`"),
        }
    }
}

/// The environment's own credentials: `VAULT_TOKEN` and `VAULT_ADDR`.
#[derive(Debug, Default)]
pub struct Ambient {
    pub token: Option<String>,
    pub addr: Option<String>,
}

/// [`load_token`], telling where it looked.
pub fn find_token(profile: &Profile) -> FoundToken {
    let home = directories::BaseDirs::new().map(|d| d.home_dir().to_path_buf());
    let ambient = Ambient {
        token: std::env::var("VAULT_TOKEN").ok(),
        addr: std::env::var("VAULT_ADDR").ok(),
    };
    // A token_file needs no Vault CLI config.
    let helper = profile
        .token_file
        .is_none()
        .then(|| token_helper(home.as_deref()))
        .flatten();
    find_token_in(profile, ambient, home.as_deref(), helper)
}

/// [`find_token`] with the environment, home directory and token helper given.
fn find_token_in(
    profile: &Profile,
    ambient: Ambient,
    home: Option<&Path>,
    helper: Option<PathBuf>,
) -> FoundToken {
    let vault_addr = ambient.addr.filter(|a| !a.is_empty());
    let ours = vault_addr
        .as_deref()
        .is_some_and(|a| same_addr(a, &profile.addr));
    let env_token = ambient.token.filter(|t| !t.is_empty() && ours);
    let (source, token) = if let Some(file) = &profile.token_file {
        let path = expand_home(file, home);
        let token = read_token(&path);
        (TokenSource::TokenFile(path), token)
    } else if let Some(t) = env_token {
        (TokenSource::Env, Some(t))
    } else if let Some(helper) = helper {
        let token = run_helper(&helper, profile);
        (TokenSource::Helper(helper), token)
    } else if !ours {
        (TokenSource::OtherServer { vault_addr }, None)
    } else if let Some(home) = home {
        let path = home.join(".vault-token");
        let token = read_token(&path);
        (TokenSource::VaultTokenFile(path), token)
    } else {
        (TokenSource::Nowhere, None)
    };
    FoundToken {
        source,
        token: token.map(SecretString::from),
    }
}

fn read_token(path: &Path) -> Option<String> {
    std::fs::read_to_string(path)
        .ok()
        .map(|t| t.trim().to_owned())
        .filter(|t| !t.is_empty())
}

fn expand_home(path: &Path, home: Option<&Path>) -> PathBuf {
    match (path.strip_prefix("~"), home) {
        (Ok(rest), Some(home)) => home.join(rest),
        _ => path.to_path_buf(),
    }
}

fn same_addr(a: &str, b: &str) -> bool {
    a.trim_end_matches('/') == b.trim_end_matches('/')
}

/// The external token helper configured for the Vault CLI, if any.
fn token_helper(home: Option<&Path>) -> Option<PathBuf> {
    let config = std::env::var_os("VAULT_CONFIG_PATH")
        .map(PathBuf::from)
        .or_else(|| home.map(|h| h.join(".vault")))?;
    let text = std::fs::read_to_string(config).ok()?;
    parse_token_helper(&text).map(|p| expand_home(Path::new(&p), home))
}

/// Reads `token_helper = "…"` from a Vault CLI config, in HCL or JSON.
/// The file holds nothing else vlt needs, so a full HCL parser isn't worth it.
fn parse_token_helper(text: &str) -> Option<String> {
    text.lines().find_map(|line| {
        let line = line.trim();
        let rest = line
            .strip_prefix("token_helper")
            .or_else(|| line.strip_prefix("\"token_helper\""))?;
        let rest = rest.trim_start().strip_prefix(['=', ':'])?.trim();
        let value = rest.strip_prefix('"')?;
        let value = &value[..value.find('"')?];
        (!value.is_empty()).then(|| value.to_owned())
    })
}

/// Runs `<helper> get` for the profile's server, as the Vault CLI does.
/// stdin and stderr are detached so a helper can neither wait for input nor
/// draw over the TUI.
fn run_helper(helper: &Path, profile: &Profile) -> Option<String> {
    let mut cmd = std::process::Command::new(helper);
    cmd.arg("get")
        .env("VAULT_ADDR", &profile.addr)
        .stdin(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    match &profile.namespace {
        Some(ns) => cmd.env("VAULT_NAMESPACE", ns),
        None => cmd.env_remove("VAULT_NAMESPACE"),
    };
    match cmd.output() {
        Ok(out) if out.status.success() => {
            let token = String::from_utf8(out.stdout).ok()?.trim().to_owned();
            (!token.is_empty()).then_some(token)
        }
        Ok(out) => {
            tracing::warn!(helper = %helper.display(), status = %out.status, "token helper failed");
            None
        }
        Err(e) => {
            tracing::warn!(helper = %helper.display(), error = %e, "token helper did not run");
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn file(toml: &str) -> FileConfig {
        toml::from_str(toml).unwrap()
    }

    const TWO: &str = r#"
        refresh_secs = 600
        [[profile]]
        name = "staging"
        addr = "https://vault.staging.example"
        [[profile]]
        name = "playground"
        addr = "https://vault.playground.example"
        roots = ["secrets/apps"]
    "#;

    #[test]
    fn env_addr_only() {
        let c = resolve(
            FileConfig::default(),
            None,
            None,
            Some("https://vault.x.example:8200".into()),
        )
        .unwrap();
        assert_eq!(c.profile().name, "vault.x.example");
        assert_eq!(c.refresh(), Duration::from_secs(14400));
        assert_eq!(c.concurrency(), 6);
    }

    #[test]
    fn nothing_configured_is_an_error() {
        assert!(resolve(FileConfig::default(), None, None, None).is_err());
    }

    #[test]
    fn duplicate_profile_names_are_rejected() {
        let dup = r#"
            [[profile]]
            name = "prod"
            addr = "https://a.example"
            [[profile]]
            name = "prod"
            addr = "https://b.example"
        "#;
        let err = resolve(file(dup), None, None, None).unwrap_err();
        assert!(
            err.to_string().contains("duplicate profile name `prod`"),
            "{err}"
        );
    }

    #[test]
    fn profile_selection_order() {
        let env = Some("https://vault.playground.example".to_owned());
        assert_eq!(
            resolve(file(TWO), None, None, env.clone())
                .unwrap()
                .profile()
                .name,
            "playground"
        );
        assert_eq!(
            resolve(file(TWO), Some("staging"), None, env.clone())
                .unwrap()
                .profile()
                .name,
            "staging"
        );
        assert_eq!(
            resolve(file(TWO), None, None, None).unwrap().profile().name,
            "staging"
        );
        assert!(resolve(file(TWO), Some("nope"), None, None).is_err());
        let c = resolve(
            file(TWO),
            Some("staging"),
            Some("http://127.0.0.1:8200"),
            None,
        )
        .unwrap();
        assert_eq!(c.profile().addr, "http://127.0.0.1:8200");
        assert_eq!(c.profiles.len(), 3);
        assert_eq!(c.refresh(), Duration::from_secs(600));
    }

    #[test]
    fn addr_picks_the_matching_profile() {
        let c = resolve(
            file(TWO),
            None,
            Some("https://vault.playground.example/"),
            None,
        )
        .unwrap();
        assert_eq!(c.profile().name, "playground");
        assert_eq!(c.profiles.len(), 2);
        let env = Some("https://vault.playground.example/".to_owned());
        assert_eq!(
            resolve(file(TWO), None, None, env).unwrap().profile().name,
            "playground"
        );
    }

    #[test]
    fn path_confines_the_active_profile_only() {
        let mut c = resolve(file(TWO), Some("playground"), None, None).unwrap();
        c.confine(&[]).unwrap();
        assert_eq!(c.profile().scope, None);
        assert_eq!(c.profile().cache_name(), "playground");

        c.confine(&["secrets/apps/dev/".into()]).unwrap();
        let p = c.profile();
        assert_eq!(
            p.roots.as_deref(),
            Some(&["secrets/apps/dev/".to_owned()][..])
        );
        assert!(
            p.scope
                .as_ref()
                .unwrap()
                .contains("secrets", "apps/dev/payments")
        );
        assert_eq!(p.cache_name(), "playground@secrets/apps/dev/");
        assert_eq!(c.profiles[0].scope, None);

        assert!(c.confine(&["secrets/a/../b".into()]).is_err());
        assert!(c.confine(&["secrets/a/.\t./b".into()]).is_err());
        assert!(c.confine(&["secrets/a\nb/".into()]).is_err());
        assert!(c.confine(&["/".into()]).is_err());
    }

    #[test]
    fn results_put_the_leaf_first_unless_the_config_says_otherwise() {
        assert!(resolve(file(TWO), None, None, None).unwrap().leaf_first());
        let toml = format!("leaf_first = false\n{TWO}");
        assert!(!resolve(file(&toml), None, None, None).unwrap().leaf_first());
    }

    #[test]
    fn the_preview_starts_open_unless_the_config_says_otherwise() {
        let on = resolve(file(TWO), None, None, None).unwrap();
        assert!(on.preview());
        let off = resolve(file(&format!("preview = false\n{TWO}")), None, None, None).unwrap();
        assert!(!off.preview());
    }

    #[test]
    fn profile_settings_override_the_top_level() {
        let toml = r##"
            refresh_secs = 600
            clipboard_clear_secs = 20
            [[profile]]
            name = "prod"
            addr = "https://vault.prod.example"
            color = "#d33682"
            refresh_secs = 7200
            clipboard_clear_secs = 5
            concurrency = 2
            [[profile]]
            name = "dev"
            addr = "https://vault.dev.example"
            color = "light-green"
        "##;
        let mut c = resolve(file(toml), Some("prod"), None, None).unwrap();
        assert_eq!(c.profile().color, Some(Color::Rgb(0xd3, 0x36, 0x82)));
        assert_eq!(c.refresh(), Duration::from_secs(7200));
        assert_eq!(c.clipboard_clear(), Duration::from_secs(5));
        assert_eq!(c.concurrency(), 2);
        c.active = 1;
        assert_eq!(c.profile().color, Some(Color::LightGreen));
        assert_eq!(c.refresh(), Duration::from_secs(600));
        assert_eq!(c.clipboard_clear(), Duration::from_secs(20));
        assert_eq!(c.concurrency(), 6);
    }

    #[test]
    fn rate_limit_defaults_to_20_and_is_overridable() {
        let toml = r#"
            max_requests_per_sec = 50
            [[profile]]
            name = "prod"
            addr = "https://vault.prod.example"
            max_requests_per_sec = 10
            [[profile]]
            name = "dev"
            addr = "https://vault.dev.example"
            max_requests_per_sec = 0
            [[profile]]
            name = "staging"
            addr = "https://vault.staging.example"
        "#;
        let mut c = resolve(file(toml), Some("prod"), None, None).unwrap();
        assert_eq!(c.crawl_limits().per_sec, Some(10));
        c.active = 1;
        assert_eq!(c.crawl_limits().per_sec, None, "0 turns the limit off");
        c.active = 2;
        assert_eq!(c.crawl_limits().per_sec, Some(50));
        assert_eq!(c.crawl_limits().concurrency, 6);

        let c = resolve(file(""), None, Some("https://v"), None).unwrap();
        assert_eq!(c.crawl_limits().per_sec, Some(20));
    }

    #[test]
    fn web_ui_override() {
        let c = file("[[profile]]\nname = \"x\"\naddr = \"http://v\"\nweb_ui = \"legacy\"");
        assert_eq!(c.profiles[0].web_ui, Some(WebUi::Legacy));
        assert!(
            toml::from_str::<FileConfig>(
                "[[profile]]\nname = \"x\"\naddr = \"http://v\"\nweb_ui = \"bao\""
            )
            .is_err()
        );
    }

    #[test]
    fn bad_colour_is_rejected() {
        let err = toml::from_str::<FileConfig>(
            "[[profile]]\nname = \"x\"\naddr = \"http://v\"\ncolor = \"blurple\"",
        )
        .unwrap_err();
        assert!(err.to_string().contains("invalid colour `blurple`"));
    }

    #[test]
    fn key_tables_are_validated() {
        let ok = resolve(
            file("[keys.list]\ndown = [\"ctrl-e\"]"),
            None,
            None,
            Some("http://v".into()),
        );
        assert!(ok.is_ok());
        let err = resolve(
            file("[keys.list]\nfly = [\"x\"]"),
            None,
            None,
            Some("http://v".into()),
        );
        assert!(format!("{:#}", err.unwrap_err()).contains("unknown action"));
    }

    fn profile(addr: &str) -> Profile {
        adhoc(addr)
    }

    /// A home directory holding a `~/.vault-token`, removed on drop.
    struct Home(PathBuf);

    impl Home {
        fn with_vault_token(name: &str) -> Self {
            let dir = std::env::temp_dir().join(format!("vlt-home-{name}-{}", std::process::id()));
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(dir.join(".vault-token"), "s.home\n").unwrap();
            Self(dir)
        }
    }

    impl Drop for Home {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn ambient(token: Option<&str>, addr: Option<&str>) -> Ambient {
        Ambient {
            token: token.map(str::to_owned),
            addr: addr.map(str::to_owned),
        }
    }

    fn token_of(found: &FoundToken) -> Option<String> {
        use secrecy::ExposeSecret;
        found.token.as_ref().map(|t| t.expose_secret().to_owned())
    }

    const A: &str = "https://vault.a.example";
    const B: &str = "https://vault.b.example";

    #[test]
    fn vault_token_only_for_the_server_in_vault_addr() {
        let p = profile(A);
        let found = find_token_in(&p, ambient(Some("s.env"), Some(A)), None, None);
        assert_eq!(found.source, TokenSource::Env);
        assert_eq!(token_of(&found).as_deref(), Some("s.env"));

        let found = find_token_in(
            &p,
            ambient(Some("s.env"), Some("https://vault.a.example/")),
            None,
            None,
        );
        assert_eq!(
            token_of(&found).as_deref(),
            Some("s.env"),
            "a trailing slash is the same server"
        );

        let found = find_token_in(&p, ambient(Some("s.env"), Some(B)), None, None);
        assert_eq!(
            found.source,
            TokenSource::OtherServer {
                vault_addr: Some(B.into())
            }
        );
        assert_eq!(token_of(&found), None);

        // Without VAULT_ADDR nothing says which server VAULT_TOKEN is for.
        let found = find_token_in(&p, ambient(Some("s.env"), None), None, None);
        assert_eq!(found.source, TokenSource::OtherServer { vault_addr: None });
        assert_eq!(token_of(&found), None);

        let found = find_token_in(&p, ambient(Some("s.env"), Some("")), None, None);
        assert_eq!(found.source, TokenSource::OtherServer { vault_addr: None });
    }

    #[test]
    fn vault_token_file_only_for_the_server_in_vault_addr() {
        let home = Home::with_vault_token("file");
        let p = profile(A);
        let found = find_token_in(&p, ambient(None, Some(A)), Some(&home.0), None);
        assert_eq!(
            found.source,
            TokenSource::VaultTokenFile(home.0.join(".vault-token"))
        );
        assert_eq!(token_of(&found).as_deref(), Some("s.home"));

        let found = find_token_in(&p, ambient(None, Some(B)), Some(&home.0), None);
        assert_eq!(
            found.source,
            TokenSource::OtherServer {
                vault_addr: Some(B.into())
            }
        );
        assert_eq!(token_of(&found), None);

        let found = find_token_in(&p, ambient(None, None), Some(&home.0), None);
        assert_eq!(found.source, TokenSource::OtherServer { vault_addr: None });
        assert_eq!(token_of(&found), None);

        // A VAULT_TOKEN for another server does not unlock ~/.vault-token either.
        let found = find_token_in(&p, ambient(Some("s.env"), Some(B)), Some(&home.0), None);
        assert_eq!(token_of(&found), None);
    }

    #[test]
    fn token_file_wins_whatever_the_environment() {
        let home = Home::with_vault_token("token-file");
        let file = home.0.join("staging.token");
        std::fs::write(&file, "s.file").unwrap();
        let mut p = profile(A);
        p.token_file = Some(file.clone());
        for env in [
            ambient(Some("s.env"), Some(A)),
            ambient(Some("s.env"), Some(B)),
            ambient(None, None),
        ] {
            let found = find_token_in(&p, env, Some(&home.0), None);
            assert_eq!(found.source, TokenSource::TokenFile(file.clone()));
            assert_eq!(token_of(&found).as_deref(), Some("s.file"));
        }
    }

    #[test]
    fn helper_is_asked_whatever_vault_addr_says() {
        // The helper is told the profile's address, so it answers for that server.
        let p = profile(A);
        let helper = PathBuf::from("/nonexistent/vlt-test-helper");
        for env in [
            ambient(None, Some(B)),
            ambient(None, None),
            ambient(Some("s.env"), Some(B)),
        ] {
            let found = find_token_in(&p, env, None, Some(helper.clone()));
            assert_eq!(found.source, TokenSource::Helper(helper.clone()));
        }
        // VAULT_TOKEN for this very server still comes first.
        let found = find_token_in(&p, ambient(Some("s.env"), Some(A)), None, Some(helper));
        assert_eq!(found.source, TokenSource::Env);
    }

    #[test]
    fn adhoc_profiles_get_the_ambient_token_only_for_vault_addr() {
        let home = Home::with_vault_token("adhoc");
        let from_env = resolve(FileConfig::default(), None, None, Some(A.into())).unwrap();
        let found = find_token_in(
            from_env.profile(),
            ambient(Some("s.env"), Some(A)),
            Some(&home.0),
            None,
        );
        assert_eq!(token_of(&found).as_deref(), Some("s.env"));
        let found = find_token_in(
            from_env.profile(),
            ambient(None, Some(A)),
            Some(&home.0),
            None,
        );
        assert_eq!(token_of(&found).as_deref(), Some("s.home"));

        // `vault login` against A, then `vlt --addr B`: A's token stays home.
        let other = resolve(FileConfig::default(), None, Some(B), Some(A.into())).unwrap();
        let found = find_token_in(
            other.profile(),
            ambient(Some("s.env"), Some(A)),
            Some(&home.0),
            None,
        );
        assert_eq!(token_of(&found), None);
    }

    #[test]
    fn no_token_says_why_and_what_to_do() {
        let mut p = profile(B);
        p.name = "staging".into();
        let found = find_token_in(&p, ambient(None, Some(A)), None, None);
        let why = found.why_none(&p);
        for part in [
            "VAULT_ADDR is https://vault.a.example",
            "token_file",
            "token_helper",
            "VAULT_ADDR=https://vault.b.example",
            "staging",
        ] {
            assert!(why.contains(part), "{part} missing from: {why}");
        }
        let found = find_token_in(&p, ambient(None, None), None, None);
        assert!(
            found.why_none(&p).contains("VAULT_ADDR is unset"),
            "{}",
            found.why_none(&p)
        );

        let found = find_token_in(&p, ambient(None, Some(B)), None, None);
        assert_eq!(found.source, TokenSource::Nowhere);
        assert!(found.why_none(&p).contains("vault login"));
    }

    #[test]
    fn load_token_reports_a_missing_token_as_an_error() {
        let err = token_or_error(
            find_token_in(&profile(B), ambient(Some("s.env"), Some(A)), None, None),
            &profile(B),
        )
        .unwrap_err();
        assert!(
            matches!(&err, VaultError::NoToken(why) if why.contains("token_file")),
            "{err}"
        );
        assert!(err.is_fatal());
    }

    #[test]
    fn token_helper_from_vault_config() {
        assert_eq!(
            parse_token_helper(
                "# comment\ntoken_helper = \"/opt/homebrew/bin/vault-token-helper\"\n"
            )
            .as_deref(),
            Some("/opt/homebrew/bin/vault-token-helper")
        );
        assert_eq!(
            parse_token_helper("{\n  \"token_helper\": \"/usr/bin/h\"\n}").as_deref(),
            Some("/usr/bin/h")
        );
        assert_eq!(parse_token_helper("# token_helper = \"/x\""), None);
        assert_eq!(parse_token_helper("token_helper_x = \"/x\""), None);
        assert_eq!(parse_token_helper(""), None);
    }

    #[cfg(unix)]
    #[test]
    fn helper_gets_the_profile_address() {
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!("vlt-helper-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let script = dir.join("helper");
        std::fs::write(
            &script,
            "#!/bin/sh\n[ \"$1\" = get ] || exit 1\n[ \"$VAULT_ADDR\" = https://vault.b.example ] || exit 1\necho \"  s.b-token\"\n",
        )
        .unwrap();
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o700)).unwrap();
        let got_b = run_helper(&script, &profile("https://vault.b.example"));
        let got_a = run_helper(&script, &profile("https://vault.a.example"));
        let missing = run_helper(&dir.join("nope"), &profile("https://vault.b.example"));
        std::fs::remove_dir_all(&dir).unwrap();
        assert_eq!(got_b.as_deref(), Some("s.b-token"));
        assert_eq!(got_a, None);
        assert_eq!(missing, None);
    }

    /// A commented-out setting, as opposed to a comment in prose.
    fn is_toml(line: &str) -> bool {
        let table = line.starts_with('[') && line.ends_with(']');
        let setting = line
            .split_once(" = ")
            .is_some_and(|(k, _)| k.chars().all(|c| c.is_ascii_lowercase() || c == '_'));
        table || setting
    }

    #[test]
    fn example_config_is_valid() {
        let c = resolve(file(EXAMPLE), None, None, None).unwrap();
        assert_eq!(c.profile().name, "staging");
        // Every commented-out line is valid too, once uncommented.
        let uncommented: String = EXAMPLE
            .lines()
            .map(|l| l.strip_prefix("# ").filter(|l| is_toml(l)).unwrap_or(l))
            .map(|l| format!("{l}\n"))
            .collect();
        let c = resolve(file(&uncommented), None, None, None).unwrap();
        assert_eq!(c.profiles.len(), 2);
        assert_eq!(c.profile().name, "staging");
    }

    #[test]
    fn write_example_refuses_to_overwrite() {
        let dir = std::env::temp_dir().join(format!("vlt-init-{}", std::process::id()));
        let path = dir.join("sub").join("config.toml");
        assert_eq!(Config::write_example(Some(&path), false).unwrap(), path);
        assert_eq!(std::fs::read_to_string(&path).unwrap(), EXAMPLE);
        let err = Config::write_example(Some(&path), false).unwrap_err();
        assert!(err.to_string().contains("--force"));
        std::fs::write(&path, "x").unwrap();
        Config::write_example(Some(&path), true).unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), EXAMPLE);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn unknown_keys_are_rejected() {
        assert!(toml::from_str::<FileConfig>("refresh = 3").is_err());
    }
}
