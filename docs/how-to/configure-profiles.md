# Configure several Vault servers

Save each Vault server you use as a profile, so that `^P` switches between them and each one keeps its own index, token and colour.

## Add profiles

Run `vlt init-config` to write a commented example to `~/.config/vlt/config.toml` (or `$XDG_CONFIG_HOME/vlt/config.toml`), then edit it:

```toml
default_profile = "staging"

[[profile]]
name = "staging"
addr = "https://vault.staging.example"

[[profile]]
name = "prod"
addr = "https://vault.prod.example"
color = "red"
```

- `name` is what you type after `--profile` and what the palette shows.
- `addr` is the server's address, as you would put it in `VAULT_ADDR`.
- `color` gives the header an accent colour, so you notice when you are on production. Use a colour name (`red`, `light-blue`) or a hex code (`"#d33682"`).

## Choose which profile starts

vlt picks the first rule that applies:

1. `--addr URL`: the profile with that address, or a temporary profile if none matches.
2. `--profile NAME` (or `-p NAME`).
3. `default_profile` in the config.
4. The profile whose address equals `VAULT_ADDR`.
5. The first profile in the file.

A trailing `/` in an address does not matter when vlt compares them. So if your shell sets `VAULT_ADDR` per project, leave out `default_profile` and vlt follows it.

## Switch profiles while running

Press `^P`, type part of the profile name and press `⏎` on **Switch profile: NAME**. vlt loads that profile's token and saved index and continues there. A crawl or read still running against the previous server stops at once, so that server sees no further requests.

## Use a Vault Enterprise namespace

```toml
[[profile]]
name = "team"
addr = "https://vault.example"
namespace = "team"
```

vlt sends the namespace with every request, adds it to copied `vault kv` commands and web UI URLs, and passes it to your token helper as `VAULT_NAMESPACE`.

## Tune one server

`refresh_secs`, `clipboard_clear_secs`, `concurrency` and `max_requests_per_sec` can be set at the top of the file for every server, and again inside a profile to override them for that server only:

```toml
concurrency = 6

[[profile]]
name = "playground"
addr = "https://vault.playground.example"
refresh_secs = 7200        # this Vault changes rarely
concurrency = 12           # and can take more parallel LISTs

[[profile]]
name = "prod"
addr = "https://vault.prod.example"
max_requests_per_sec = 10  # keep crawls gentle on the production server
```

See the [configuration reference](../reference/configuration.md) for defaults and limits.

## Related

- [Choose where vlt gets its token](tokens.md): a profile per server works best with a token per server.
