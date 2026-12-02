# Command line

```
vlt [OPTIONS] [COMMAND]
```

Without a command, vlt opens the TUI on the profile chosen as described in [Configuration: profile selection](configuration.md#profile-selection).

## Options

The options apply to every command and can come before or after it (`vlt -p prod ls` and `vlt ls -p prod` are the same).

| Option | Description |
|---|---|
| `-p`, `--profile <NAME>` | Start on this profile from the config file. Unknown names are an error. |
| `--addr <URL>` | Vault address. Overrides `--profile`, `default_profile` and `VAULT_ADDR`. If a profile has this address, that profile and its settings are used; otherwise vlt creates a temporary profile named after the host. |
| `--config <PATH>` | Config file to read instead of the default. A missing file is an error here, unlike the default path. |
| `--path <MOUNT/DIR>` | Confine the session to this subtree of the starting profile, e.g. `secrets/apps/dev/`. The first segment is the mount. vlt crawls only this subtree (in place of discovery or the profile's `roots`), and refuses to read, preview or browse anything outside it, including paths typed at the `:` prompt. Repeat the option for several subtrees. `.` and `..` segments are an error. Other profiles are not confined. The header shows the scope after `path:`. |
| `--no-cache` | Ignore the saved index at startup and crawl from scratch. The new index is still saved. |
| `-h`, `--help` | Print help. |
| `-V`, `--version` | Print the version. |

## Commands

| Command | Does |
|---|---|
| `run` | Open the TUI (the default). |
| `ls` | Crawl once, print every indexed path (`mount/path`) to stdout, report the request count and timing on stderr, and exit. Doesn't open the TUI or use the cached index. `--print-index` is an older spelling of it. |
| `init-config [--force]` | Write a commented example config to the `--config` path, else `$XDG_CONFIG_HOME/vlt/config.toml`, else `~/.config/vlt/config.toml`. An existing file is an error unless `--force`. Needs no Vault address. |

## Exit status

`0` on success. Non-zero, with a message on stderr, when the config can't be loaded or a command fails.

## Examples

```sh
vlt                                   # default profile, or the one matching VAULT_ADDR
vlt -p prod                           # a named profile
vlt --addr https://vault.example      # a server with or without a profile
vlt --path secrets/apps/dev/          # search one subtree only
vlt ls | grep payments                # use the index in scripts
```
