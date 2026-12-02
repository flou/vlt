# Troubleshoot

Start with `vlt check` (add `-p <profile>` for another server): it shows the config file, the profile, where the token comes from, whether Vault accepts it and which mounts it sees, and stops at the first problem. Then find the message you see below and follow the fix.

## vlt won't start

**`no Vault address: set VAULT_ADDR, pass --addr, or add a [[profile]] …`**
vlt has no server to talk to. Export `VAULT_ADDR`, pass `--addr`, or [add a profile](configure-profiles.md).

**`unknown profile `x` (known: …)`**
`--profile` or `default_profile` names a profile the config doesn't define. Check the spelling against the list.

**`parsing …/config.toml`**
The config has a TOML error or an unknown key; the message points at it. Unknown keys are errors so that typos don't go unnoticed. See the [configuration reference](../reference/configuration.md).

**`in the [keys] tables: …`**
See [Remap keys](remap-keys.md#check-the-result).

**`config file … does not exist`**
The file given with `--config` is missing. Without `--config`, a missing file is fine.

## The token

**`● no valid token, run vault login then ^R`** or **`● token expired …`**
Log in again in another terminal, then press `^R`. If it persists, vlt is probably reading a different token than you expect; see [Choose where vlt gets its token](tokens.md). A common cause is a `VAULT_TOKEN` exported for another server: vlt ignores it when `VAULT_ADDR` names a different server.

**`● no token for this server, see L`**
vlt found no token meant for this profile's server and sent nothing. `VAULT_TOKEN` and `~/.vault-token` are used only for the server in `VAULT_ADDR`; press `L` (or run `vlt check`) for the exact reason. Set `token_file` in the profile, configure a token helper, or start vlt with `VAULT_ADDR` set to the profile's address; see [Choose where vlt gets its token](tokens.md).

**`vault unreachable: …`**
The address is wrong, the VPN is down or the certificate is not trusted. Check with `vault status` using the same `VAULT_ADDR`.

**`vault redirected to https://…; vlt does not follow redirects …`**
The address answered with a redirect, typically a standby node pointing at the active one, or a load balancer or proxy pointing elsewhere. vlt refuses to follow it so that your token is never sent to a server you didn't configure. Set the profile's `address` (or `VAULT_ADDR`) to the server named in the message, if you trust it.

**`plain http: the token is sent unencrypted …`**
The profile's `addr` (or `VAULT_ADDR`) starts with `http://` and names a host other than localhost, so the token crosses the network in cleartext. vlt still connects, as the `vault` CLI does. Switch the address to `https://` if the server offers it.

## The index

**A secret you know exists is missing from search.**
- It may be new: press `^R` to re-index now. The index also refreshes every 4 hours (`refresh_secs`).
- Its directory may be unlistable for your token: browse to the parent with `⇥` and look for `⊘ no list permission`. Open the secret with `:` and its path; vlt adds it to the index.
- Your profile may set `roots` that don't cover it.

**The index looks wrong or stale after a config change.**
Start once with `vlt --no-cache` to ignore the saved index, or press `^R`. `vlt check` shows the saved index's size and age, and why it is ignored if it is.

**`Already indexing…`**
A crawl is running. Wait for the bottom line to show the count.

**`Indexing failed: …`**
Press `L` to see which request failed. The previous index is kept, so search still works.

**`Indexing failed: vault returned 503: …`** or **`… 429: …`**
Vault was sealed, on a standby node, overloaded, or applied a rate limit quota, and still was after three retries. Press `^R` once it recovers. For a `429`, lower `max_requests_per_sec` for the profile.

**`Secret no longer exists; removed from the index`**
It was deleted (or its current version was soft-deleted) since the last crawl. vlt removed it.

## Reading a secret

**`permission denied`**
Your policy doesn't grant `read` on `mount/data/path`. Listing and reading are separate capabilities.

**The preview stays empty or reports `permission denied`.**
The preview needs `read` on `mount/metadata/path`. See [Use vlt with a narrow ACL policy](restricted-policies.md#preview-needs-read-on-metadata).

## Copying

**Copy fails with a clipboard error.**
On Linux, vlt needs a running X11 or Wayland session. Over SSH there is no clipboard to copy to.

## Get more detail

- Press `L` for the log panel: token, index, last crawl, request counts and recent requests.
- The full log is in `vlt.log` in the cache directory (see [Files on disk](../reference/files.md)). Set `RUST_LOG=vlt=debug` for more detail.
- `vlt ls` crawls once without the TUI, prints every path to stdout, and reports the request count and time on stderr.
