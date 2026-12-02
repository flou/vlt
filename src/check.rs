//! `vlt check`: diagnose a profile without opening the TUI. It sends the same
//! requests a session starts with (token lookup, mount and ACL discovery) and
//! nothing else, so it reads no secret and leaves no data read in the audit log.

use std::io::Write;

use secrecy::SecretString;

use crate::config::{Config, FoundToken};
use crate::index::crawler;
use crate::share::WebUi;
use crate::ui::text;
use crate::vault::{VaultClient, VaultError};

/// How the check ended; [`Verdict::exit_code`] is the process status.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verdict {
    Ok,
    /// The server could not be reached or refused something.
    Failed,
    /// No usable config or token: nothing works until the user fixes the config
    /// or logs in.
    Unusable,
}

impl Verdict {
    pub fn exit_code(self) -> i32 {
        match self {
            Self::Ok => 0,
            Self::Failed => 1,
            Self::Unusable => 2,
        }
    }
}

/// Runs the check of the active profile, writing a report line per step to `out`.
/// The token itself is never written.
pub async fn run(
    config: &Config,
    found: FoundToken,
    out: &mut impl Write,
) -> std::io::Result<Verdict> {
    let profile = config.profile();
    match &config.file {
        Some(path) => writeln!(out, "config   {}", path.display())?,
        None => writeln!(out, "config   none")?,
    }
    let ns = profile
        .namespace
        .as_deref()
        .map(|ns| format!(" (namespace {ns})"))
        .unwrap_or_default();
    writeln!(out, "profile  {} at {}{ns}", profile.name, profile.addr)?;

    let Some(token) = found.token else {
        writeln!(out, "token    FAIL none from {}", found.source)?;
        writeln!(
            out,
            "\nLog in with `vault login`, or see docs/how-to/tokens.md."
        )?;
        return Ok(Verdict::Unusable);
    };
    writeln!(out, "token    from {}", found.source)?;

    let client = match client(config, token) {
        Ok(client) => client,
        Err(e) => {
            writeln!(out, "account  FAIL {e}")?;
            return Ok(Verdict::Failed);
        }
    };
    match client.lookup_self().await {
        Ok(info) => {
            let ttl = match info.ttl {
                Some(ttl) => format!("expires in {}", text::duration(ttl)),
                None => "never expires".to_owned(),
            };
            writeln!(out, "account  {}, {ttl}", info.display_name)?;
        }
        Err(e) => {
            writeln!(out, "account  FAIL {e}")?;
            return Ok(match e {
                VaultError::Unauthenticated => Verdict::Unusable,
                _ => Verdict::Failed,
            });
        }
    }

    // Only the web UI links depend on it, so a failure is no reason to fail the check.
    match client.server_info().await {
        Ok(server) => {
            let ui = profile.web_ui.unwrap_or_else(|| WebUi::for_server(&server));
            writeln!(out, "server   {server}, {} web UI links", ui.name())?;
        }
        Err(e) => {
            let ui = profile.web_ui.unwrap_or_default();
            writeln!(out, "server   unknown ({e}), {} web UI links", ui.name())?;
        }
    }

    if let Some(roots) = &profile.roots {
        writeln!(out, "crawl    from roots: {}", roots.join(", "))?;
        return Ok(Verdict::Ok);
    }
    match crawler::discover(&client).await {
        Ok(plan) if plan.mounts.is_empty() => {
            writeln!(out, "mounts   none: the token sees no KV v2 mount")?;
            writeln!(
                out,
                "\nSet `roots` in the profile to the subtrees the token may list."
            )?;
            Ok(Verdict::Failed)
        }
        Ok(plan) => {
            writeln!(out, "mounts   {}", plan.mounts.join(", "))?;
            writeln!(out, "crawl    {} starting point(s)", plan.seeds.len())?;
            Ok(Verdict::Ok)
        }
        Err(e) => {
            writeln!(out, "mounts   FAIL {e}")?;
            if e == VaultError::Forbidden {
                writeln!(
                    out,
                    "\nThe token may not list mounts. Set `roots` in the profile to the \
                     subtrees it may list."
                )?;
            }
            Ok(Verdict::Failed)
        }
    }
}

fn client(config: &Config, token: SecretString) -> Result<VaultClient, VaultError> {
    let profile = config.profile();
    VaultClient::new(&profile.addr, token, profile.namespace.clone())
}
