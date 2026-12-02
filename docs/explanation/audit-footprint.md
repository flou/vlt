# Audit log footprint

Vault's audit log records every request with the token that made it. Security teams read it, and alerts are built on it: a token that reads hundreds of secrets in a minute looks like exfiltration. A tool that read a secret every time you scrolled past it would make every vlt user look like an attacker. This page explains what vlt does to avoid that.

## Reading is a deliberate act

The only request that returns secret values is `GET <mount>/data/<path>`, and vlt sends it only when you open a secret (`⏎`, or `:` with a path). One open, one data read. An audit entry for a data read from vlt therefore means a person chose to open that secret.

## Looking around reads nothing

- **Search** runs on the local index. Typing sends no requests.
- **Browsing** directories uses the same index. Moving through the tree sends no requests.
- **Copying a path, a `vault kv` command or a web UI URL** builds the text locally.

## The preview reads metadata only, and only when you stop

The preview pane (`v`) shows versions, timestamps and custom metadata. They come from `GET <mount>/metadata/<path>`, which returns no values; Vault logs it as a metadata read, not a data read.

It is still a request, so vlt waits until the cursor has rested on a secret for 300 ms before sending it. Holding `j` to scroll through a hundred secrets sends nothing; stopping on one sends one metadata read. Results are kept until the next `^R`, so going back to a secret doesn't ask again.

## Crawls are LISTs

A crawl sends `LIST <mount>/metadata/<dir>` for each directory, plus the two discovery requests (`sys/internal/ui/mounts`, `sys/internal/ui/resultant-acl`). Listing returns key names only. A crawl runs at start when the saved index is older than `refresh_secs` (or there is none), every `refresh_secs` while vlt is open, and on `^R`; with `--offline` and a saved index, only on `^R`. Its size is proportional to the number of directories, not secrets, and `vlt ls` reports it:

```
$ vlt ls > /dev/null
crawling 2 seed(s) in 2 mount(s)…
491 secrets, 0 unlisted dirs, 156 requests in 14.63ms
```

(That is the throwaway Vault from `mise run fake-vault`: 491 secrets cost 156 `LIST`s. The time was taken with `max_requests_per_sec = 0`; at the default 20 a second, the same crawl takes about 8 seconds.)

If crawls are too frequent for your Vault, raise `refresh_secs` or restrict the crawl with `roots`. A crawl starts at most `max_requests_per_sec` requests a second (default 20), so its load is spread over time rather than sent in one burst; lower it for a busy server, or set `0` to crawl as fast as `concurrency` allows.

## See it for yourself

Press `L`. The log panel shows how many requests vlt has sent since the profile was opened, by endpoint, and one line per request with its path and outcome. It shows exactly what the audit log will contain for your session.
