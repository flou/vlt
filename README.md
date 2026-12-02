# vlt

A fast, **read-only** terminal UI for HashiCorp Vault KV v2, built for deep paths.

`vlt` lists secret *paths* once and keeps them in a local index. Fuzzy search runs locally, so typing sends no requests to Vault. A secret's values are fetched only when you open it, are masked until you reveal them, and are never written to disk. `vlt` only sends `GET` and `LIST` requests and never writes to Vault.

```
 vlt  staging  https://vault.staging.example                ● oidc-alice · 7h58m
 › prod ordsvc github                                                      1/481
────────────────────────────────────────────────────────────────────────────────
▌ secrets/apps/prod/order-service/GITHUB_TOKEN

 481 secrets · indexed 2m ago                     ⏎ open · esc results · F1 help
```

## Install

```sh
cargo install --path .
```

## Quick start

Log in as usual (`vault login`), then run `vlt`. It finds the server in `VAULT_ADDR` and the token where the `vault` CLI would; `VAULT_TOKEN` and `~/.vault-token` are only ever sent to that server. For several servers, `vlt init-config` writes a commented config with profiles to fill in.

Type to search (fzf syntax: `'exact ^prefix suffix$ !not`), `⏎` to open a secret, `r` to reveal a field, `c` to copy it. `esc` hands the keys to the results, `/` returns to the query.

| Where | Keys |
|---|---|
| Results and browser | `jk` `gG` `^U^D` move · `⏎`/`l` open · `⌫`/`h` parent · `/` search · `⇥` browse · `v` preview · `esc` clear the query / leave the browser |
| Secret | `r` reveal · `a` reveal all · `c` copy value · `J` show as JSON · `Y` show as YAML · `E` copy as `KEY=value` · `b` browse · `[` `]` older / newer version · `esc`/`q` back |
| Anywhere | `:` go to a path · `y` copy path · `Y` copy `vault kv` command (on an open secret `Y` shows YAML: use the palette) · `U` copy web UI URL · `o` open in the browser · `^P` palette · `^R` re-index · `L` log and request counts · `?`/`F1` help · `q` quit |

Every key can be remapped; `?` shows the keys in effect.

## Documentation

New to vlt? Start with the [Getting started tutorial](docs/tutorials/getting-started.md). It uses a throwaway local Vault.

- **How-to guides:** [several servers](docs/how-to/configure-profiles.md) · [tokens](docs/how-to/tokens.md) · [narrow ACL policies](docs/how-to/restricted-policies.md) · [sharing a secret](docs/how-to/share-a-secret.md) · [opening a pasted path](docs/how-to/open-a-path.md) · [remapping keys](docs/how-to/remap-keys.md) · [troubleshooting](docs/how-to/troubleshoot.md)
- **Reference:** [CLI](docs/reference/cli.md) · [config file](docs/reference/configuration.md) · [environment](docs/reference/environment.md) · [files on disk](docs/reference/files.md) · [Vault requests](docs/reference/vault-requests.md) · [keys](docs/keys.md)
- **Explanation:** [security model](docs/explanation/security-model.md) · [how indexing works](docs/explanation/indexing.md) · [audit log footprint](docs/explanation/audit-footprint.md)

All of it is indexed in [docs/README.md](docs/README.md).

## Contributing

See [CONTRIBUTING.md](CONTRIBUTING.md) and [Architecture](docs/explanation/architecture.md). In short:

```sh
mise run check        # every gate: fmt, clippy -D warnings, tests, doctests, cargo-deny, rustls-only
mise run fake-vault   # vlt against a throwaway local Vault, no real data touched
mise run docs         # regenerate docs/keys.md after changing a key binding
```

## License

Licensed under either of [Apache License, Version 2.0](LICENSE-APACHE) or [MIT license](LICENSE-MIT) at your option.
