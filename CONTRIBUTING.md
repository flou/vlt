# Contributing to vlt

This guide gets you from a clone to a reviewed change. Read [Architecture](docs/explanation/architecture.md) for how the code fits together and the invariants it must keep.

## Set up

You need [mise](https://mise.jdx.dev/) and a Rust toolchain (edition 2024). mise fetches the pinned Vault version for the throwaway server.

```sh
git clone <repo> && cd vlt
cargo build
mise run check
```

`mise run check` should end with `all gates passed`.

## Run vlt without touching a real Vault

```sh
mise run fake-vault                       # TUI on the `dev` profile (root token)
mise run fake-vault -- -p restricted      # start on the ACL-limited token
mise run fake-vault -- ls                 # any vlt arguments after --
```

This starts an in-memory `vault server -dev` (port `$VLT_FAKE_PORT`, default 18200), seeds about 490 nested secrets with `scripts/seed-dev.sh`, and runs a debug build with two profiles:

- `dev`: the root token; sees everything.
- `restricted`: may list only `secrets/apps/prod/`. It exercises ACL-based discovery and `⊘ no list permission`. Switch with `^P`.

Config, index cache and log go to a temporary directory. The server and the directory are removed when vlt exits.

Never experiment against a real Vault.

## The gates

`mise run check` runs every gate, continues past failures, and exits non-zero if any failed:

| Gate | Command |
|---|---|
| fmt | `cargo fmt --all -- --check` |
| clippy | `cargo clippy --all-targets --all-features -- -D warnings` |
| test | `cargo test --all-targets` |
| doctest | `cargo test --doc` |
| deny | `mise run deny` (licenses, advisories, bans, sources from `deny.toml`) |
| tls | fails if openssl or native-tls is in `cargo tree` |

Run it before you call a change done. Don't pipe it into `tail` or `grep`: you'd get the pipe's exit status, not the gate's.

## Tests

| Kind | Where | Use it for |
|---|---|---|
| Unit | `#[cfg(test)]` modules in `src/` | logic: search scoring, path parsing, config resolution, `App::update` behaviour |
| Vault API | `tests/vault_api.rs` (wiremock) | anything that sends a request or parses a response |
| Docs | `src/docs.rs` | fails when `docs/keys.md` is stale |

## Common changes

### Add or change a key binding

1. In `src/keymap.rs`, add the variant to `Action` and give it a `name()` (the config name, snake_case) and a `description()`.
2. Add a `(Context, Action, &[keys])` row to `DEFAULT_BINDINGS`. A key bound twice in one context fails the keymap tests.
3. Handle the action in `App` (`src/app/mod.rs`, or `src/app/detail.rs` for the detail view), returning `Effect`s for any I/O. Add it to the palette in `open_palette` (`src/app/palette.rs`) if it makes sense there.
4. Run `mise run docs` to regenerate `docs/keys.md`. Never edit that file by hand.
5. If the key is user-visible, update the key table in `README.md`.

### Add a Vault request

1. Add a method to `VaultClient` in `src/vault/client.rs` using `Verb::Get` or `Verb::List` and an `Endpoint` for the request counters. Never add another verb.
2. Call the new method in `client_only_ever_sends_get_or_list` in `tests/vault_api.rs`, so the read-only guard covers it.
3. Test the success and error paths against wiremock.
4. Reach it from the app through a `Command` and an `AppEvent` in `src/worker.rs`, never directly from `update`.
5. Document it in [Vault requests](docs/reference/vault-requests.md).

### Add a dependency

It must pass `deny.toml` (`mise run deny`) and must not bring in openssl or native-tls. Prefer crates already in the tree.

### Change config, CLI flags or behaviour users see

Update the matching page under `docs/` (see the [docs index](docs/README.md)): config keys in `reference/configuration.md`, flags in `reference/cli.md`, env vars in `reference/environment.md`.

## Rules that don't bend

- **Read-only:** only `GET` and `LIST`.
- **Secret values never reach disk or logs.** Keep them as `SecretString` and expose them only at the point of use. Don't log a token, a value, a response body, or the `Debug` of a struct holding one.
- **Masked by default;** copies of values go through `Effect::Copy { sensitive: true }`.
- **Preview reads metadata only**, after `PREVIEW_DELAY`.
- **`App::update` stays pure.**

[Architecture: Invariants](docs/explanation/architecture.md#invariants) explains each and its guard.

## Commits

[Conventional Commits](https://www.conventionalcommits.org/) (`feat:`, `fix:`, `docs:`, `refactor:`, `test:`, `style:`, …). The body explains the behaviour and why, in plain prose. Comments and docs follow the same tone: plain, direct English that explains why, not what.

## Coding agents

[AGENTS.md](AGENTS.md) is the short brief for coding agents. Keep it in sync when you change a rule here.
