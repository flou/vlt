# Command line

```
vlt [OPTIONS]
```

With no options, vlt opens the TUI on the profile chosen as described in [Configuration: profile selection](configuration.md#profile-selection).

| Option | Description |
|---|---|
| `-p`, `--profile <NAME>` | Start on this profile from the config file. Unknown names are an error. |
| `--addr <URL>` | Vault address. Overrides `--profile`, `default_profile` and `VAULT_ADDR`. If a profile has this address, that profile and its settings are used; otherwise vlt creates a temporary profile named after the host. |
| `--config <PATH>` | Config file to read instead of the default. A missing file is an error here, unlike the default path. |
| `--path <MOUNT/DIR>` | Confine the session to this subtree of the starting profile, e.g. `secrets/apps/dev/`. The first segment is the mount. vlt crawls only this subtree (in place of discovery or the profile's `roots`), and refuses to read, preview or browse anything outside it, including paths typed at the `:` prompt. Repeat the option for several subtrees. `.` and `..` segments are an error. Other profiles are not confined. The header shows the scope after `path:`. |
| `--print-index` | Crawl once, print every indexed path (`mount/path`) to stdout, report the request count and timing on stderr, and exit. Doesn't open the TUI or use the cached index. |
| `--no-cache` | Ignore the saved index at startup and crawl from scratch. The new index is still saved. |
| `-h`, `--help` | Print help. |
| `-V`, `--version` | Print the version. |

## Exit status

`0` on a normal exit. Non-zero, with a message on stderr, when the config can't be loaded or `--print-index` fails.

## Examples

```sh
vlt                                   # default profile, or the one matching VAULT_ADDR
vlt -p prod                           # a named profile
vlt --addr https://vault.example      # a server with or without a profile
vlt --path secrets/apps/dev/   # search one subtree only
vlt --print-index | grep payments     # use the index in scripts
```
