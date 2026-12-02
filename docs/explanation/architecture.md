# Architecture

This page explains how vlt's code is organised and why. Read it before your first non-trivial change. For setup and the day-to-day workflow, see [CONTRIBUTING.md](../../CONTRIBUTING.md).

## The shape of the program

```
            keys, paste, ticks                      Commands
 terminal ───────────────────► App::update ──────────────────────► worker ──► Vault
    ▲                            (pure)      Effect::Send(cmd)       │  GET / LIST
    │                               │                                │
    │  ui::draw(&App)               │ other Effects                  │ AppEvents
    └───────────────────────────────┤ (Copy, SaveCache,              │
                                    │  OpenUrl, SwitchProfile)       │
                         main.rs Runtime::apply ◄────────────────────┘
                         (clipboard, cache file, browser, profile switch)
```

Three parts, each with one job:

- **`App` (`src/app/`)** holds all UI state and decides what happens. `App::update(Action) -> Vec<Effect>` is pure: no I/O, no clock reads beyond `Instant` comparisons, no network. Keys, pastes, ticks and replies from the worker all arrive as an `Action`. Anything that touches the outside world leaves as an `Effect`.
- **The worker (`src/worker.rs`)** owns the `VaultClient`. It receives `Command`s (`CheckToken`, `Crawl`, `ReadSecret`, `ReadMetadata`, `ReloadToken`) over a channel, runs each on its own tokio task, and replies with `AppEvent`s. It keeps those tasks in a `JoinSet`, so when its channel closes it aborts every one still running, in-flight requests included. Loading the token can run an external helper, so it runs on the blocking pool.
- **`main.rs`** sets up the terminal, runs the event loop and executes effects in `Runtime::apply`: it forwards `Send` to the worker, writes the clipboard, saves the cache (off the UI task, one write at a time and in order, so a large index never stalls input), opens URLs and swaps the worker on a profile switch.

The event loop is a single `tokio::select!` over terminal input, worker events and a 100 ms tick. It waits for one action, calls `update`, applies the effects, and draws a frame (inside a synchronized update, so the terminal never shows half a frame) only when the screen may have changed. Keys, pastes, resizes and worker events always count as a change. A tick counts only when it changed something, which `update` reports through `App::take_redraw` (a flash expired, the preview fetch fired, a re-crawl started); otherwise the loop redraws once a second to keep labels such as the token TTL and "indexed 3m ago" current, so an idle vlt draws one frame a second instead of ten. After a worker event the loop also handles whatever else the worker has already queued, up to a bounded batch, before drawing, so a burst of replies costs one frame. The crawler itself reports progress at most every 100 ms, plus the final count when it ends, so a fast crawl neither floods the channel nor delays its own `CrawlDone`. It also sends the secrets found since its last batch as `AppEvent::CrawlBatch`, at most every 500 ms plus a final flush. `App` merges a batch into its index and search only while it has no finished index (`indexed_at` unset: first run, `--no-cache`, a new profile), so hits appear while a large first crawl is still running; with a cached index it ignores batches. `CrawlDone` stays authoritative and replaces whatever the batches built, and a failed crawl does not save the partial list (only `CrawlDone(Ok)` does).

## Why `update` is pure

Because `update` only returns effects, the whole UI can be tested without a terminal, a Vault or a clipboard. A test builds an `App`, feeds it keys and fake `AppEvent`s, and asserts on the state and the effects it returns:

- The unit tests in `src/app/` check behaviour: "pressing `c` on a field returns a sensitive `Copy`", "a `NotFound` reply removes the entry and returns `SaveCache`".

If you find yourself wanting to call the clipboard, the filesystem or the client from `update`, add an `Effect` variant instead and execute it in `Runtime::apply`.

## Stale replies

Replies come back asynchronously, so a reply may arrive after you have moved on. `ReadSecret` carries a `generation` number. The app ignores a reply whose generation isn't the current one, so a slow read never replaces the secret you opened after it. A profile switch replaces the worker and its channel. Dropping the old channel aborts the old worker's tasks, so its crawl stops listing the old server, a later crawl of that server never runs alongside it (each crawl paces itself, so two at once would exceed `max_requests_per_sec`), and no reply for the old profile arrives.

## Modules

| Path | Responsibility |
|---|---|
| `src/cli.rs` | Command-line options and subcommands (clap) |
| `src/main.rs` | Runs the subcommands, terminal setup, event loop, effect execution |
| `src/app/mod.rs` | State machine: `App`, modes (search, browse, detail), focus, key dispatch, preview timing |
| `src/app/browse.rs` | The directory browser: `Browse` and how it walks the index |
| `src/app/cursor.rs` | `Cursor`, scroll offsets and the shared scroll step for movement keys |
| `src/app/detail.rs` | The open secret: `Detail`, its actions and the copies it makes |
| `src/app/index.rs` | Crawl state and keeping the index, search hits and listings consistent |
| `src/app/palette.rs` | The command palette: items, filter and the commands it runs |
| `src/app/popups.rs` | The help popup and the log panel |
| `src/worker.rs` | Owns the client; runs commands off the UI task |
| `src/vault/client.rs` | HTTP client: `GET`/`LIST` only, error classification, request stats |
| `src/vault/error.rs` | `VaultError` (thiserror): forbidden, not found, unauthenticated, unreachable, other |
| `src/vault/stats.rs` | Per-endpoint request counters for the log panel |
| `src/index/mod.rs` | `Index`: mounts, sorted entries, unlisted directories; directory views for the browser |
| `src/index/crawler.rs` | Mount and ACL discovery, bounded-concurrency breadth-first crawl |
| `src/search.rs` | nucleo fuzzy search over full paths, with a minimum score against scattered matches. A query that only extends the previous one searches that search's candidates, and highlight positions are computed only for the rows drawn |
| `src/target.rs` | Parses `:` input: paths, API paths, `vault` commands, web UI URLs |
| `src/share.rs` | Renders `vault kv` commands, UI URLs, JSON, YAML, `KEY=value` |
| `src/keymap.rs` | `DEFAULT_BINDINGS`, key parsing, user remapping, conflict checks |
| `src/docs.rs` | Renders `docs/keys.md` from the keymap; a test fails when it is stale |
| `src/config.rs` | Config file, profile selection, token lookup |
| `src/cache.rs` | Index cache on disk (0600, atomic writes) |
| `src/clipboard.rs` | Clipboard with auto-clear of sensitive copies |
| `src/logging.rs` | File log and the in-memory ring behind the log panel |
| `src/ui/` | Rendering only: reads `&App`, draws, never mutates state |

## One table for keys

`DEFAULT_BINDINGS` in `src/keymap.rs` lists every `(context, action, keys)`. Key dispatch, the help popup, the footer hints, config validation and `docs/keys.md` all read from it, so they can't disagree. Adding an action means adding it there and handling it in `App`; the help and the docs follow.

## Invariants

These are the promises in the [security model](security-model.md), seen from the code. A change that breaks one is a bug even if every test passes, so each also has a guard.

| Invariant | Where it lives | Guard |
|---|---|---|
| Read-only: only `GET` and `LIST` | `Verb` enum in `src/vault/client.rs` | `client_only_ever_sends_get_or_list` in `tests/vault_api.rs` calls every public client method |
| Values never on disk or in logs | `SecretString` from the response onward; the cache holds `Index` only; the client logs method, path and status, never bodies | review; no `Debug` of value-holding structs in logs |
| Masked by default | `DetailState` starts with nothing revealed | app unit tests `copy_field_is_sensitive_and_reveal_toggles`, `copy_command_url_and_fields` |
| Sensitive copies auto-clear | `Effect::Copy { sensitive: true }` → `Clipboard` | app unit tests on `sensitive` |
| Preview reads metadata only, after a delay | `PREVIEW_DELAY` and `Command::ReadMetadata` | app unit tests on preview timing |
| rustls only | `reqwest` with `default-features = false` | `tls` gate in `mise run check`; `deny.toml` |

## Error handling

`VaultError` (thiserror) classifies failures so the UI can tell "you may not see this" from "this doesn't exist" and from "nothing will work" (`is_fatal`: bad or missing token, server down, redirect). A forbidden directory becomes an unlisted entry; a transient error (429, 5xx) is retried with backoff; anything else stops the crawl, so the previous index is kept rather than replaced by one with holes. Config, keymap and the binary use `anyhow` with context, because their errors go straight to a human.
