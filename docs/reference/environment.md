# Environment variables

## Read by vlt

| Variable | Effect |
|---|---|
| `VAULT_ADDR` | Server address when no `--addr`, `--profile` or `default_profile` applies; selects the profile with the same address. Also gates `VAULT_TOKEN` (below). |
| `VAULT_TOKEN` | Token, used only when the profile has no `token_file` and `VAULT_ADDR` is unset or names the profile's server. |
| `VAULT_CONFIG_PATH` | Vault CLI config to read `token_helper` from, instead of `~/.vault`. |
| `XDG_CONFIG_HOME` | Base directory of the config file: `$XDG_CONFIG_HOME/vlt/config.toml`. |
| `VLT_CACHE_DIR` | Directory for the index cache and the log, instead of the platform cache directory. |
| `RUST_LOG` | Log level filter for `vlt.log`, in [`tracing` `EnvFilter`](https://docs.rs/tracing-subscriber/latest/tracing_subscriber/filter/struct.EnvFilter.html) syntax. Default `vlt=info`. The in-app log panel is not affected. |

vlt does not read `VAULT_NAMESPACE`, `VAULT_CACERT` or `VAULT_SKIP_VERIFY`. Set the namespace with the profile's `namespace`. TLS is verified against the operating system's trusted certificates (rustls with the platform verifier), so a corporate CA installed in the system keychain works.

## Set by vlt

| Variable | When |
|---|---|
| `VAULT_ADDR` | Set to the profile's address for the token helper process. |
| `VAULT_NAMESPACE` | Set to the profile's namespace for the token helper process, or removed when the profile has none. |

## Development only

| Variable | Used by |
|---|---|
| `VLT_FAKE_PORT` | `mise run fake-vault`: port of the throwaway Vault (default `18200`). |
| `VLT_UPDATE_DOCS` | `mise run docs`: makes the docs test rewrite `docs/keys.md` instead of failing when it is stale. |
