# Vault requests and required capabilities

vlt sends only `GET` and `LIST` requests, all under `/v1/`, with the headers `X-Vault-Token`, `X-Vault-Request: true` and, when the profile sets a namespace, `X-Vault-Namespace`.

## Endpoints

| Request | When | Capability needed | Reads values? |
|---|---|---|---|
| `GET auth/token/lookup-self` | at start, on `^R`, on a profile switch | `read` (granted by the `default` policy) | no |
| `GET sys/internal/ui/mounts` | each crawl, unless `roots` is set | none beyond a valid token; vlt keeps the KV v2 mounts | no |
| `GET sys/internal/ui/resultant-acl` | each crawl, unless `roots` is set | granted by the `default` policy; optional (the crawl falls back to mount roots) | no |
| `LIST <mount>/metadata/<dir>` | once per directory per crawl | `list` | no |
| `GET <mount>/metadata/<path>` | preview, after the cursor rests on a secret for 300 ms | `read` on the metadata path | no |
| `GET <mount>/data/<path>` | opening a secret | `read` on the data path | **yes** |

## How often

| Action | Requests |
|---|---|
| Start, `^R`, profile switch | `lookup-self` (`^R` also reloads the token first), then a crawl |
| Crawl | `mounts`, `resultant-acl`, then one `LIST` per directory reachable from the starting points, at most `concurrency` at a time |
| Background refresh | a crawl every `refresh_secs` (default 30 min) |
| Searching, scrolling, browsing | none |
| Preview (`v`) | one metadata `GET` per secret the cursor rests on; repeated visits use the copy already fetched until the next `^R` |
| Opening a secret | one data `GET` |
| Copying a path, command or URL | none |
| `vlt check` | `lookup-self`, then `mounts` and `resultant-acl` unless the profile has `roots`; no `LIST` |

Press `L` to see these counts per endpoint for the current profile.

## Errors

| HTTP status | Shown as | Effect |
|---|---|---|
| 401, or 403 on `lookup-self` | `no valid token` | stops the crawl |
| 403 | `permission denied` | the directory shows as `⊘ no list permission`, or the secret can't be opened |
| 404, or a soft-deleted current version | `not found` | the secret is removed from the index |
| connection failure | `vault unreachable` | stops the crawl |
| anything else | `vault returned <status>: <message>` | |
