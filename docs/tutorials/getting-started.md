# Getting started

In this tutorial you will run vlt against a throwaway Vault on your machine, find a secret by typing a few letters, read and copy one of its values, and then point vlt at your own Vault. It takes about ten minutes.

You will need:

- a clone of the vlt repository;
- [mise](https://mise.jdx.dev/) and a Rust toolchain (`cargo`);
- the `vault` CLI only for the last step; mise fetches the version the throwaway server needs.

## 1. Install vlt

From the repository root:

```sh
cargo install --path .
vlt --version
```

## 2. Start a throwaway Vault

```sh
mise run fake-vault
```

This starts an in-memory `vault server -dev` on `127.0.0.1:18200`, fills it with about 490 secrets, and opens vlt on a profile called `dev`. Nothing here touches a real Vault, and everything is deleted when you quit.

The top line shows the profile, the server and your token. The bottom line counts the indexed secrets:

```
 vlt  dev  http://127.0.0.1:18200                                    ● root
 ›                                                                    491/491
```

## 3. Find a secret

vlt starts with the cursor in the search query. Type:

```
prod pay data
```

The list narrows as you type. Each word is matched separately and fuzzily, so you did not need the full path `secrets/apps/prod/payments/database`. No request went to Vault: the search runs on the local index.

Press `⏎` to open the selected secret.

## 4. Read a value

The secret shows its fields, `NOTE`, `PASSWORD` and `USERNAME`, with every value masked.

1. Move to `PASSWORD` with `j`.
2. Press `r` to reveal it. Press `r` again to hide it.
3. Press `c` to copy it. The status line confirms the copy. The clipboard is cleared after 30 seconds.
4. Press `J` to see the whole secret as JSON, then `J` again to return to the fields.

Press `esc` to go back to the results.

## 5. Look around without reading values

The cursor is now on the results, so the list keys work: `j`/`k` move, `g`/`G` jump to the ends.

- The preview opens beside the list (below it on a narrow terminal); `v` hides or shows it. Rest the cursor on a secret: after a moment its versions and update times appear. The preview reads metadata only, never values.
- Press `⇥` to switch to the directory browser. `l` enters a directory and `h` goes back to its parent. Press `⇥` again to return to the search.
- Press `/` to put the cursor back in the query.

## 6. Go straight to a path

Press `:` and paste:

```
vault kv get -mount=secrets apps/dev/billing/api-key
```

Press `⏎`. vlt opens that secret. `:` also accepts a plain `mount/path`, an API path such as `/v1/secrets/data/…`, or a Vault web UI URL.

## 7. Switch to a restricted token

Press `^P` to open the command palette, type `restr` and press `⏎` on **Switch profile: restricted**.

This profile's token may only list `secrets/apps/prod/`. vlt finds that subtree from the token's policy and indexes it, though the token cannot list the mount root. Press `esc` to leave the query, then `L` to see the requests vlt sent to get there. Press `q` to close the log, then `q` again to quit.

## 8. Use your own Vault

Log in the way you usually do, for example:

```sh
export VAULT_ADDR=https://vault.example.com
vault login -method=oidc
vlt
```

vlt finds the token where the `vault` CLI would, for the server in `VAULT_ADDR`. The first start lists every path you can see, which takes from a few seconds to a minute depending on the size of your Vault. Later starts load the saved index at once, and crawl again in the background only when it is older than `refresh_secs` (4 hours by default); press `^R` to crawl sooner.

## Next steps

- Save your servers as profiles so `^P` switches between them: `vlt init-config` writes a commented config to start from, and [Configure several Vault servers](../how-to/configure-profiles.md) explains it.
- Learn every key: press `?` in vlt, or read the [key reference](../keys.md).
- Understand what vlt sends to Vault: [Audit log footprint](../explanation/audit-footprint.md).
