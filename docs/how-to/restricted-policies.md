# Use vlt with a narrow ACL policy

Many tokens may list a few deep subtrees but not the mount root. This page shows how to get those secrets into vlt's index.

## Let vlt find your subtrees

You usually have nothing to do. Besides each mount root, vlt reads your token's resultant ACL (`sys/internal/ui/resultant-acl`, allowed by Vault's `default` policy) and starts a crawl at every KV v2 metadata path your policies let you `list`. A policy like this one:

```hcl
path "secrets/metadata/team/payments/*" { capabilities = ["list"] }
path "secrets/data/team/payments/*"     { capabilities = ["read"] }
```

makes vlt crawl `secrets/team/payments/` even though `LIST secrets/` is denied.

Glob paths work too: with `secrets/metadata/team/+/config/*`, vlt starts from the part before the first `+`, `secrets/team/`.

To check what was found, press `L`: the log shows how many mounts and starting points were discovered, then one line per `LIST`.

## Set the starting points yourself

Set `roots` in the profile when discovery is not what you want: the resultant ACL is unavailable, it finds subtrees you don't care about, or a full crawl takes too long.

```toml
[[profile]]
name = "staging"
addr = "https://vault.staging.example"
roots = ["secrets/apps/prod", "secrets/shared"]
```

Each root is `mount/dir`. The first segment is taken as the mount. With `roots` set, vlt skips discovery and crawls only these subtrees. Press `^R` after you change them.

For a one-off session on a single subtree, start vlt with `--path` instead:

```sh
vlt --path secrets/apps/dev/
```

This goes further than `roots`: besides crawling only that subtree, vlt refuses to open or browse anything outside it, even a path pasted at the `:` prompt. See [Command line](../reference/cli.md).

## Read "⊘ no list permission"

A directory shown as `⊘ no list permission` was found but could not be listed. Its secrets are not in the index. You can still open one you know the path of: press `:` and paste the path. If the read works, vlt adds the secret to the index.

## Preview needs `read` on metadata

The preview (`v`) reads `GET mount/metadata/path`. A policy that grants `read` on `data/` only lets you open secrets but not preview them. Add `read` on the matching `metadata/` path if you want the preview.

## Related

- [How indexing works](../explanation/indexing.md)
- [Vault requests and required capabilities](../reference/vault-requests.md)
