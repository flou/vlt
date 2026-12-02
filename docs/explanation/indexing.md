# How indexing works

vlt's speed comes from one decision: list every secret *path* once, keep the list locally, and search it on your machine. This page explains why, how the list is built, and what it costs.

## Why index at all

KV v2 has no search. The only way to find `secrets/apps/prod/payments/database` is to know it, or to `LIST` your way down level by level. On a Vault with thousands of secrets in deep trees, browsing level by level is slow and finding things by memory is unreliable.

An index turns this around. Once vlt has every path, typing `prod pay data` is a fuzzy match over a few thousand strings in memory: instant, and free for Vault. Paths change rarely compared to how often people look things up, so one crawl serves many searches.

## Where the crawl starts

A token can often list deep subtrees without being allowed to list the mount above them. A crawl that starts only at mount roots would find nothing for such a token, so vlt starts from two kinds of points:

- **Mount roots.** `sys/internal/ui/mounts` returns the mounts the token can see. vlt keeps the KV v2 ones.
- **ACL starting points.** `sys/internal/ui/resultant-acl` returns the token's effective policy. vlt reads it for paths under `<mount>/metadata/` that grant `list` and not `deny`, and turns each into a directory to start from. A glob such as `secrets/metadata/team/+/config/*` starts from the part before the first `+` wildcard.

Both endpoints are available to a token with Vault's `default` policy. If the resultant ACL can't be read, vlt crawls the mount roots only.

A profile's `roots` setting replaces both with a fixed list. This is useful when you only care about one subtree of a large Vault, or when discovery isn't available.

## The crawl

From the starting points, vlt walks the tree breadth-first, with `LIST <mount>/metadata/<dir>` for each directory:

- each directory is listed once, even when starting points overlap;
- at most `concurrency` requests (default 6) are in flight, which keeps the crawl fast without flooding Vault, and `max_requests_per_sec` (default 20) caps how many start each second;
- a directory that returns `permission denied` is kept as *unlisted* and shown as `⊘ no list permission`, so you can see the gap instead of wondering why something is missing;
- a `429` (rate limit quota) or a `5xx` (a sealed, standby or overloaded node) is retried up to three times, after 250 ms, 500 ms and 1 s, or after the server's `Retry-After` when that is longer (at most 30 s);
- any other error, including one that outlasts the retries, stops the crawl and the previous index stays in place, on screen and on disk. A partial index would silently drop every secret under the directories that failed.

Progress shows in the bottom line. While it runs, you keep searching the previous index.

With no previous index (the first run, `--no-cache`, a new profile), there is nothing to search while a large Vault is crawled, so the crawl hands over the secrets it has found so far, at most every half second, and you can search and browse them as they arrive. This partial list is only a preview: the crawl saves nothing until it finishes, and its complete result then replaces it. With a previous index, vlt keeps showing that one until the crawl is done.

## Keeping it fresh

The index is saved per profile in the cache directory and loaded at once at the next start, so vlt is usable before the network answers. Then:

- a start crawls again in the background only when the saved index is older than `refresh_secs`;
- a crawl runs every `refresh_secs` (default 4 hours) while vlt is open;
- with `--offline`, neither happens: vlt keeps the saved index however old it is, for when Vault is slow or out of reach, or a crawl would cost too much (see [Command line](../reference/cli.md));
- `^R` re-reads the token and crawls now;
- opening a secret that no longer exists removes it from the index, and opening one by path (`:`) that wasn't indexed adds it.

When a crawl finishes, the status line reports what changed (`Index updated: +3 −1`).

The trade-off is that a secret created a minute ago may not be searchable until the next crawl. In practice paths change rarely, and the `:` prompt opens any path you know regardless of the index.

## What the index holds

Paths, the list of mounts, the unlisted directories and the time of the crawl. Never values or metadata. See [Files on disk](../reference/files.md) and [Security model](security-model.md).
