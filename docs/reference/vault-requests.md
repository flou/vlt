# Vault requests and required capabilities

vlt sends only `GET` and `LIST` requests, all under `/v1/`, with the headers `X-Vault-Token`, `X-Vault-Request: true` and, when the profile sets a namespace, `X-Vault-Namespace`.

## Endpoints

| Request | When | Capability needed | Reads values? |
|---|---|---|---|
| `GET auth/token/lookup-self` | at start, on `^R`, on a profile switch | `read` (granted by the `default` policy) | no |
| `GET sys/seal-status` | at start and on a profile switch, by `vlt check`, and by `vlt open`; never when the profile sets `web_ui` | none: no token needed | no |
| `GET sys/internal/ui/mounts` | each crawl, unless `roots` is set | none beyond a valid token; vlt keeps the KV v2 mounts | no |
| `GET sys/internal/ui/resultant-acl` | each crawl, unless `roots` is set | granted by the `default` policy; optional (the crawl falls back to mount roots) | no |
| `LIST <mount>/metadata/<dir>` | once per directory per crawl | `list` | no |
| `GET <mount>/metadata/<path>` | preview, after the cursor rests on a secret for 300 ms; and right after a secret opens, for the metadata shown under its fields | `read` on the metadata path | no |
| `GET <mount>/data/<path>` | opening a secret; `?version=N` when stepping to an older version with `[` / `]` | `read` on the data path | **yes** |

## How often

| Action | Requests |
|---|---|
| Start, `^R`, profile switch | `lookup-self` (`^R` also reloads the token first), then a crawl (skipped at start and on a switch when the saved index is younger than `refresh_secs`, or under `--offline` when there is one at all); at start and on a switch, also `seal-status` |
| Crawl | `mounts`, `resultant-acl`, then one `LIST` per directory reachable from the starting points, at most `concurrency` at a time and `max_requests_per_sec` (default 20) per second |
| Background refresh | a crawl every `refresh_secs` (default 4 h) |
| Searching, scrolling, browsing | none |
| Preview (on at start, `v` toggles; `preview = false` starts it closed) | one metadata `GET` per secret the cursor rests on; repeated visits use the copy already fetched until the next `^R` |
| Stepping to another version (`[`, `]`) | one data `GET` per step |
| Opening a secret | one data `GET`, then one metadata `GET` (skipped when it is already fetched) |
| Copying a path, command or URL | none |
| `vlt check` | `lookup-self`, `seal-status`, then `mounts` and `resultant-acl` unless the profile has `roots`; no `LIST` |
| `vlt open` | `seal-status`, sent without a token, unless the profile sets `web_ui` |

`seal-status` tells Vault from OpenBao, whose web UIs take different URLs. Neither names itself: OpenBao answers with a `commit_date` field where Vault has `build_date`. See [`web_ui`](configuration.md#profile).

Press `L` to see these counts per endpoint for the current profile.

## Errors

| HTTP status | Shown as | Effect |
|---|---|---|
| 401, or 403 on `lookup-self` | `no valid token` | stops the crawl |
| 403 | `permission denied` | the directory shows as `⊘ no list permission`, or the secret can't be opened |
| 404, or a soft-deleted current version | `not found` | the secret is removed from the index |
| 429, 500, 502, 503, 504 | `vault returned <status>: <message>` | the crawl retries the request up to three times, honouring `Retry-After` (at most 30 s), then stops; the previous index is kept |
| connection failure | `vault unreachable` | stops the crawl |
| 3xx redirect | `vault redirected to <origin>` | stops the crawl; vlt never follows redirects |
| response body over 32 MiB | `vault response larger than 32 MiB` | stops the crawl; the previous index is kept |
| directories nested deeper than 64 levels, or over 5 million directories and secrets in one crawl | `crawl stopped: <reason>` | stops the crawl; the previous index is kept |
| anything else | `vault returned <status>: <message>` | stops the crawl |

vlt reads at most 32 MiB of any response, and 64 KiB of an error body (only its `errors` messages are used; a longer one is shown without a message). The depth and size caps stop a looping key (`a/` inside `a/`) or a hostile server from making a crawl grow without end.

vlt refuses, without sending anything, a path with a `.` or `..` segment or a control character (a tab or newline, say, from a `%09` in a pasted link): such a request would reach a different path than the one shown. It shows `invalid path`, and the crawler skips listed keys like that.
