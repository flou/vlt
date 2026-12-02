# AGENTS.md

vlt is a fast, read-only TUI for HashiCorp Vault KV v2 (Rust 2024, ratatui + crossterm, tokio, reqwest/rustls). See [README.md](README.md) for what it does from a user's view, [CONTRIBUTING.md](CONTRIBUTING.md) for the workflow in full, and [docs/explanation/architecture.md](docs/explanation/architecture.md) for the design. User docs live in `docs/` (index: [docs/README.md](docs/README.md)); update the matching page when you change config, flags or user-visible behaviour.

## Invariants (do not break)

- **Read-only.** `src/vault/client.rs` only sends `GET` and `LIST` (the `Verb` enum). Never add another verb or a write endpoint. `tests/vault_api.rs` has a guard test that exercises every public client method and fails on any other method; add new client methods to it.
- **Secret values never touch disk or logs.** Values are `SecretString` (`secrecy`) and are exposed only at the point of use. The index cache (`src/cache.rs`, mode 0600) holds paths only. Never log a value, a token, or the `Debug` of a struct holding one.
- **Masked by default.** Values render masked until revealed; copies go through `Effect::Copy` and are auto-cleared (`src/clipboard.rs`).
- **Preview reads metadata only** (`GET mount/metadata/path`), after `PREVIEW_DELAY`, so scrolling leaves no data reads in the audit log.
- **rustls only.** openssl and native-tls must not enter the dependency tree (`mise run check` enforces it). New dependencies must pass `deny.toml`.

## Layout

- `src/cli.rs`: clap definitions. `src/main.rs`: runs the subcommands, terminal setup, event loop; executes `Effect`s.
- `src/app/`: state machine. `mod.rs` holds `App` and the key dispatch; `browse.rs`, `cursor.rs`, `detail.rs`, `index.rs` (crawl and index upkeep), `palette.rs` and `popups.rs` hold one concern each, with their tests; `test_support.rs` has the shared fixtures. `update` is pure: no I/O, it returns `Effect`s (`Send(Command)`, `Copy`, …). Keep it that way; it is what makes the app testable without a terminal.
- `src/worker.rs`: owns the `VaultClient`, runs `Command`s off the UI task, replies with `AppEvent`s.
- `src/vault/`: HTTP client and errors. `src/index/`: path index and the breadth-first crawler (mount roots plus ACL-derived starting points).
- `src/keymap.rs`: `DEFAULT_BINDINGS` is the single source for dispatch, the help popup, the footer and `docs/keys.md`.
- `src/search.rs` (nucleo fuzzy search), `src/target.rs` (parses `:` input: paths, API paths, `vault kv` commands, web UI URLs), `src/share.rs` (JSON/YAML/`KEY=value` rendering), `src/config.rs`, `src/ui/` (rendering only).

## Workflow

- `mise run check` runs every gate: fmt, clippy `-D warnings`, tests, doctests, cargo-deny, rustls-only. Run it before calling work done. Don't pipe it into `tail` or `grep`: you'd get the pipe's exit status, not the gate's.
- Changed a key binding or an action? Run `mise run docs` to regenerate `docs/keys.md`; a test fails when it is stale. Never edit `docs/keys.md` by hand. Update the README key table when user-visible keys change.
- Vault API changes: test against wiremock in `tests/vault_api.rs`.
- Manual testing: `mise run fake-vault` starts a throwaway `vault server -dev` with ~490 seeded secrets and two profiles, `dev` (root) and `restricted` (ACL-limited crawl). Never experiment against a real Vault.

## Style

- Commits: Conventional Commits (`feat:`, `fix:`, `docs:`, `style:`, …) with a body that explains the behaviour and why, in plain prose.
- Comments and docs: plain, direct English; explain why, not what.
- Errors: `thiserror` for the Vault client (`src/vault/error.rs`), `anyhow` for config, keymap and the binary.
