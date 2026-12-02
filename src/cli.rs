//! Command-line interface. Without a subcommand, vlt opens the TUI.

use std::path::PathBuf;

use clap::{Parser, Subcommand};

/// Fast, read-only TUI for HashiCorp Vault KV v2.
#[derive(Debug, Parser)]
#[command(name = "vlt", version)]
pub struct Cli {
    /// Profile name from the config file.
    #[arg(short, long, global = true)]
    pub profile: Option<String>,
    /// Vault address, overriding profiles and VAULT_ADDR.
    #[arg(long, global = true)]
    pub addr: Option<String>,
    /// Config file (default: ~/.config/vlt/config.toml).
    #[arg(long, global = true)]
    pub config: Option<PathBuf>,
    /// Confine the session to this `mount/dir` subtree: only it is crawled,
    /// searched, browsed and read. Repeat for several subtrees.
    #[arg(long, global = true, value_name = "MOUNT/DIR")]
    pub path: Vec<String>,
    /// Ignore the on-disk index cache at startup.
    #[arg(long, global = true)]
    pub no_cache: bool,
    /// Use the saved index as it is: no crawl at startup or in the background,
    /// only on ^R. Without a saved index, vlt crawls as usual. `ls` prints the
    /// saved index instead of crawling.
    #[arg(long, global = true, conflicts_with = "no_cache")]
    pub offline: bool,
    /// Same as `vlt ls`; kept so existing scripts work.
    #[arg(long, hide = true)]
    pub print_index: bool,

    #[command(subcommand)]
    pub command: Option<Command>,
}

#[derive(Debug, Subcommand)]
pub enum Command {
    /// Start the TUI (the default).
    Run,
    /// Crawl, print every indexed path to stdout and exit (timing on stderr).
    Ls,
    /// Check the profile's config, token and access to Vault, without the TUI.
    Check,
    /// Open a path, API path, `vault kv` command or web UI URL in the web UI.
    /// Reads no secret: at most it asks the server whether it is Vault or OpenBao.
    Open {
        /// What to open, e.g. `secret/app/db` or `secret/app/` for a directory.
        target: String,
    },
    /// Print every action and its keys, remapping applied, as `[keys.*]` config.
    Keys,
    /// Print shell completions.
    Completions {
        #[arg(value_enum)]
        shell: clap_complete::Shell,
    },
    /// Write a commented example config to the config file path.
    InitConfig {
        /// Overwrite an existing file.
        #[arg(long)]
        force: bool,
    },
}

impl Cli {
    /// The subcommand to run, `--print-index` counting as `ls`.
    pub fn action(&self) -> &Command {
        match &self.command {
            Some(command) => command,
            None if self.print_index => &Command::Ls,
            None => &Command::Run,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::CommandFactory;

    #[test]
    fn cli_is_well_formed() {
        Cli::command().debug_assert();
    }

    #[test]
    fn no_subcommand_means_run() {
        let cli = Cli::parse_from(["vlt", "-p", "prod"]);
        assert!(matches!(cli.action(), Command::Run));
        assert_eq!(cli.profile.as_deref(), Some("prod"));
    }

    #[test]
    fn print_index_is_ls() {
        let cli = Cli::parse_from(["vlt", "--print-index"]);
        assert!(matches!(cli.action(), Command::Ls));
    }

    #[test]
    fn global_options_follow_the_subcommand() {
        let cli = Cli::parse_from(["vlt", "ls", "-p", "dev", "--path", "secret/a/"]);
        assert!(matches!(cli.action(), Command::Ls));
        assert_eq!(cli.profile.as_deref(), Some("dev"));
        assert_eq!(cli.path, ["secret/a/"]);
    }

    #[test]
    fn offline_conflicts_with_no_cache() {
        assert!(Cli::parse_from(["vlt", "--offline"]).offline);
        assert!(Cli::try_parse_from(["vlt", "--offline", "--no-cache"]).is_err());
    }

    #[test]
    fn check_parses() {
        let cli = Cli::parse_from(["vlt", "check", "-p", "dev"]);
        assert!(matches!(cli.action(), Command::Check));
    }

    #[test]
    fn open_parses() {
        let cli = Cli::parse_from(["vlt", "open", "secret/app/db", "-p", "dev"]);
        assert!(matches!(cli.action(), Command::Open { target } if target == "secret/app/db"));
    }

    #[test]
    fn keys_parses() {
        let cli = Cli::parse_from(["vlt", "keys"]);
        assert!(matches!(cli.action(), Command::Keys));
    }

    #[test]
    fn completions_parse() {
        let cli = Cli::parse_from(["vlt", "completions", "zsh"]);
        assert!(matches!(
            cli.action(),
            Command::Completions {
                shell: clap_complete::Shell::Zsh
            }
        ));
    }

    #[test]
    fn init_config_parses() {
        let cli = Cli::parse_from(["vlt", "init-config", "--force", "--config", "/x.toml"]);
        assert!(matches!(cli.action(), Command::InitConfig { force: true }));
        assert_eq!(cli.config.as_deref(), Some(std::path::Path::new("/x.toml")));
    }
}
