# Files on disk

vlt reads one config file and writes to one cache directory. It never writes a secret value to disk.

## Config file

| Platform | Path |
|---|---|
| all | `$XDG_CONFIG_HOME/vlt/config.toml`, else `~/.config/vlt/config.toml` |

vlt only reads it, except `vlt init-config`, which writes the commented example there. See [Configuration file](configuration.md).

## Cache directory

`$VLT_CACHE_DIR` if set, otherwise:

| Platform | Path |
|---|---|
| macOS | `~/Library/Caches/vlt/` |
| Linux | `$XDG_CACHE_HOME/vlt/`, else `~/.cache/vlt/` |

vlt creates the directory with `0700`, and tightens an existing one to `0700` when you own it and it is more open. A shared directory with the sticky bit (such as `/tmp`) or one owned by someone else is left as it is. Not applied on non-Unix platforms.

### `index-<profile>-<hash>.json`

The path index of one profile. Characters other than letters, digits, `-` and `_` in the profile name become `_`, and a short hash of the exact name follows, so `prod.eu` and `prod_eu` never share a file (profile names must be unique in the config file). A session started with `--path` keeps its own file, named after the profile and the paths (`index-staging_secrets_apps_dev_-<hash>.json`), so its narrow index never replaces the profile's full one.

- **Contents:** a format version, the server address, the KV v2 mounts, every indexed `mount/path`, the directories that could not be listed, and when the index was built. No values, no metadata, no token.
- **Permissions:** `0600`, written atomically: a uniquely named temporary file (`index-<profile>-<hash>.json.<pid>.<random>.tmp`) is created exclusively with `0600`, then renamed over the cache file. A leftover temporary file therefore cannot make the cache looser.
- **Written:** after each crawl, and when opening a secret adds it to or removes it from the index.
- **Read:** at startup and on a profile switch, unless `--no-cache` is given, and by `vlt ls --offline` and `vlt open`. It is ignored when its format version differs from the running vlt's, or when its address differs from the profile's current `addr`; a file without an `addr` field counts as unreadable and is ignored too. It is then replaced after the next crawl. A usable index younger than `refresh_secs` is shown as is, with no startup crawl; an older one is shown while a crawl refreshes it. Entries are sorted and deduplicated on load, so a hand-edited file cannot break lookups.

Deleting it is safe: vlt crawls again. Cache files named `index-<profile>.json`, from versions before the hash was added, are no longer read; delete them at will.

### `vlt.log`

Application log, appended across runs: startup, profile, index cache, crawl and token events. Level set by `RUST_LOG` (default `vlt=info`). The one-line-per-request entries (method, path, outcome, time) are at debug level: the log panel (`L`) always shows them, `vlt.log` only with `RUST_LOG=vlt=debug`. Never a value, a token or a response body, but at debug level it does list the secret paths that were requested, so it is `0600` like the index; an existing looser log file is tightened at startup.

## Other files vlt reads

| File | Why |
|---|---|
| the profile's `token_file` | token |
| `~/.vault` or `$VAULT_CONFIG_PATH` | the `token_helper` line only |
| `~/.vault-token` | token, when no other source applies and `VAULT_ADDR` names the profile's server |
