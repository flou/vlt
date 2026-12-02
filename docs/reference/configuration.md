# Configuration file

The config file is optional. Without one, vlt uses `VAULT_ADDR` and the defaults below.

**Location:** `$XDG_CONFIG_HOME/vlt/config.toml`, else `~/.config/vlt/config.toml`, on every platform. Override it with `--config`.

**Format:** TOML. Unknown keys are an error, so that typos are caught at startup.

## Example

```toml
refresh_secs = 14400
clipboard_clear_secs = 30
concurrency = 6
default_profile = "staging"

[[profile]]
name = "staging"
addr = "https://vault.staging.example"

[[profile]]
name = "playground"
addr = "https://vault.playground.example"
namespace = "team"
roots = ["secrets/apps"]
token_file = "~/.vault-token-playground"
color = "#d33682"
refresh_secs = 7200

[keys.list]
down = ["j", "ctrl-e"]
top = []
```

## Top-level settings

| Key | Type | Default | Description |
|---|---|---|---|
| `default_profile` | string | (none) | Profile to start on when no `--profile` or `--addr` is given. Must name a defined profile. |
| `refresh_secs` | integer | `14400` | Seconds between background re-crawls, counted from when the index was built. At start, vlt crawls only when the saved index is older than this; `^R` always crawls. Values under `30` are raised to `30`. |
| `clipboard_clear_secs` | integer | `30` | Clear a copied value from the clipboard after this many seconds. `0` disables clearing. |
| `preview` | boolean | `true` | Start with the preview pane open in the results and the browser. `v` toggles it. The pane reads metadata only, never values. |
| `leaf_first` | boolean | `true` | Search results show the secret's name first, in a column, then its directories dimmed. `false` shows the whole path in one piece, cut on the left when it does not fit. |
| `concurrency` | integer | `6` | `LIST` requests in flight during a crawl. Clamped to `1`–`32`. |
| `max_requests_per_sec` | integer | `20` | Most `LIST` requests a crawl starts per second, to spread its load on Vault over time. `0`: no cap, only `concurrency` bounds the crawl. |

## `[[profile]]`

One table per Vault server. Order matters only as the last fallback of [profile selection](#profile-selection).

| Key | Type | Required | Description |
|---|---|---|---|
| `name` | string | yes | Unique profile name (duplicates are a config error), used by `--profile`, `default_profile`, the palette and the cache file name. |
| `addr` | string | yes | Server address, e.g. `https://vault.example`. A trailing `/` is ignored when addresses are compared. |
| `namespace` | string | no | Vault Enterprise namespace. Sent as `X-Vault-Namespace`, added to copied commands and URLs, and passed to the token helper as `VAULT_NAMESPACE`. |
| `roots` | array of strings | no | Crawl only these `mount/dir` subtrees, instead of discovering mounts and ACL starting points. The first segment is the mount. |
| `token_file` | path | no | Read the token from this file. `~` is expanded. Takes precedence over every other token source. |
| `color` | string | no | Accent colour for this profile: a name (`red`, `light-blue`, …) or `"#rrggbb"`. |
| `web_ui` | string | no | Shape of the web UI links vlt copies and opens: `"kv"` for Vault 1.15 and later (`…/kv/<path>/details`), `"legacy"` for OpenBao and older Vault (`…/show/<path>`). Unset, vlt asks the server with `GET sys/seal-status` and picks; if the server doesn't answer, `"kv"`. |
| `refresh_secs` | integer | no | Overrides the top-level value for this profile. |
| `clipboard_clear_secs` | integer | no | Overrides the top-level value for this profile. |
| `concurrency` | integer | no | Overrides the top-level value for this profile. |
| `max_requests_per_sec` | integer | no | Overrides the top-level value for this profile; `0` turns the cap off. |

A profile's own `refresh_secs`, `clipboard_clear_secs`, `concurrency` or `max_requests_per_sec` wins over the top-level value, which wins over the default.

## `[keys.*]`

Remap keys per context: `[keys.global]`, `[keys.list]`, `[keys.detail]`, `[keys.picker]`. Each entry is `action = ["key", …]`; it replaces the action's default keys in that context, and `[]` unbinds it. Unknown tables or actions, and a key bound to two actions in one table, are errors at startup. The actions, defaults and key grammar are in the [key reference](../keys.md).

## Profile selection

At startup vlt picks the active profile with the first rule that applies:

1. `--addr`: the profile with that address, else a new temporary profile named after the host.
2. `--profile`, else `default_profile`: the profile with that name; an error if none.
3. The profile whose `addr` equals `VAULT_ADDR`.
4. The first `[[profile]]`.
5. With no profiles at all: a temporary profile for `VAULT_ADDR`.
6. Otherwise vlt exits with `no Vault address`.

## Token lookup

Per profile, the first that yields a non-empty token:

1. `token_file`.
2. `VAULT_TOKEN`, if `VAULT_ADDR` equals the profile's `addr`.
3. The `token_helper` in the Vault CLI config (`$VAULT_CONFIG_PATH`, else `~/.vault`), run as `<helper> get` with `VAULT_ADDR` set to the profile's address.
4. `~/.vault-token`, if `VAULT_ADDR` equals the profile's `addr`.

Otherwise the profile has no token and vlt sends no request that needs one; `vlt check` and the log panel (`L`) say why.

See [Choose where vlt gets its token](../how-to/tokens.md).
