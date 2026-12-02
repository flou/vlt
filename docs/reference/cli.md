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
| `--path <MOUNT/DIR>` | Confine the session to this subtree of the starting profile, e.g. `secrets/apps/dev/`. The first segment is the mount. vlt crawls only this subtree (in place of discovery or the profile's `roots`), and refuses to read, preview or browse anything outside it, including paths typed at the `:` prompt. Repeat the option for several subtrees. `.` and `..` segments and control characters are an error. Other profiles are not confined. The header shows the scope after `path:`. |
| `--no-cache` | Ignore the saved index at startup and crawl from scratch. The new index is still saved. |
| `--offline` | Use the saved index as it is, however old: no crawl at startup or every `refresh_secs`, only when you press `^R`. The bottom line shows `offline (^R)`. Without a saved index for the profile, vlt crawls as usual. Opening a secret still reads it from Vault. With `ls`, prints the saved index instead of crawling, and fails when there is none. Can't be combined with `--no-cache`. `vlt check` tells whether there is a saved index. |
| `-h`, `--help` | Print help. |
| `-V`, `--version` | Print the version. |

## Commands

| Command | Does |
|---|---|
| `run` | Open the TUI (the default). |
| `ls` | Crawl once, print every indexed path (`mount/path`) to stdout, report the request count and timing on stderr, and exit. Doesn't open the TUI or use the cached index, unless `--offline` is given: then it prints the cached index and sends nothing to Vault. `--print-index` is an older spelling of it. |
| `check` | Check the starting profile without opening the TUI: config, token, access to Vault. See [below](#vlt-check). |
| `open <TARGET>` | Open the Vault web UI on a secret or directory, and print the URL. `TARGET` is anything the `:` prompt takes: `mount/path`, `mount/dir/`, an API path, a `vault kv` command or a web UI URL. The saved index of the starting profile tells a secret from a directory; without one, a trailing `/` means a directory. Honours `--path`. Reads nothing from Vault: its only request is `sys/seal-status`, without a token, to pick the URL shape of Vault or OpenBao (skipped when the profile sets `web_ui`). |
| `keys` | Print every action with its keys, per context, as `[keys.*]` tables to copy into the config, with your remapping applied. Needs no Vault address. |
| `completions <SHELL>` | Print the completion script for `bash`, `elvish`, `fish`, `powershell` or `zsh`, e.g. `vlt completions zsh > ~/.zfunc/_vlt`. |
| `init-config [--force]` | Write a commented example config to the `--config` path, else `$XDG_CONFIG_HOME/vlt/config.toml`, else `~/.config/vlt/config.toml`. An existing file is an error unless `--force`. Needs no Vault address. |

### `vlt check`

Prints one line per step and stops at the first that fails:

1. `config`: the config file read, or `none`.
2. `profile`: the starting profile, its address and namespace.
3. `index`: the saved index the TUI would start from, read from disk only: how many secrets and how old, or why there is none (`none saved`, or `ignored` when it was saved for another address, by an older vlt, or can't be read), with the file's path. It never fails the check.
   A `warning` line follows when the address is plain `http` to a host that is not loopback, since the token would travel unencrypted. It never fails the check.
4. `token`: where the token came from (`token_file`, `VAULT_TOKEN`, the token helper or `~/.vault-token`; see [Token lookup](configuration.md#token-lookup)). Without a token it says why: when `VAULT_TOKEN` and `~/.vault-token` were skipped because `VAULT_ADDR` is unset or names another server, it says so and what to configure instead. The token itself is never printed.
5. `account`: the token's display name and remaining TTL, from `lookup-self`.
6. `server`: Vault or OpenBao and its version, from `seal-status`, and the web UI links vlt builds for it (`kv` or `legacy`). An unknown server does not fail the check.
7. `mounts` and `crawl`: the KV v2 mounts the token sees and the number of starting points of a crawl; or, for a profile with `roots`, those roots.

It sends no `LIST` and reads no secret: see [Vault requests](vault-requests.md#how-often).

### Escaped output

`ls`, `open`, `check` and fatal errors print plain text. Any control character in it, such as the escape byte, is written as an escape like `\u{1b}` instead of being sent to the terminal, so a crafted key name or server message can't set the clipboard, retitle the window or redraw the screen. Paths and messages without control characters print unchanged. A fatal error is now one `Error: cause: context` line.

## Exit status

| Code | Meaning |
|---|---|
| `0` | Success. |
| `1` | Failure, with a message on stderr; for `check`, Vault unreachable or a refused request. |
| `2` | `check` only: the config can't be loaded, there is no token, or Vault rejects it. |

## Examples

```sh
vlt                                   # default profile, or the one matching VAULT_ADDR
vlt -p prod                           # a named profile
vlt --addr https://vault.example      # a server with or without a profile
vlt --path secrets/apps/dev/          # search one subtree only
vlt ls | grep payments                # use the index in scripts
vlt --offline                         # the saved index, no crawl until ^R
vlt -p prod check                     # why doesn't prod work?
vlt open secrets/apps/dev/payments    # the web UI page of a secret
```
