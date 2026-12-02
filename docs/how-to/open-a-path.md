# Open a path someone sent you

Someone sends you a path, a `vault` command or a link to the Vault web UI. Paste it into vlt to open the secret or directory, without retyping the path.

## Steps

1. Press `:`.
2. Paste the text and press `⏎`.

If you paste while no text field has the focus, vlt opens the `:` prompt with the pasted text, so you can skip step 1. A paste never runs as a series of single-key commands.

## What you can paste

| Form | Example |
|---|---|
| `mount/path` | `secrets/app/prd/db` |
| API path | `/v1/secrets/data/app/prd/db`, `secrets/metadata/app/prd/` |
| `vault kv` command | `vault kv get -mount=secrets app/prd/db`, `vault kv list secrets/app/` |
| `vault read` command | `vault read secrets/data/app/prd/db` |
| Web UI URL | `https://vault.example/ui/vault/secrets/secrets/kv/app%2Fprd%2Fdb/details?version=2` |

Quotes around the text are ignored. Command flags such as `-field`, `-version`, `-namespace`, `-ca-cert`, `-client-cert` and `-wrap-ttl` are skipped, together with their value, and quoted paths (`'team #1/a b'`) are read the way a shell would. Web UI URLs from both the current UI (`…/kv/…`) and the older one (`…/show/…`, `…/list/…`) are understood.

A path that ends with `/`, or that the index knows as a directory, opens in the directory browser. Anything else opens as a secret.

## When the path isn't in the index

vlt still reads the secret. If the read works, the secret is added to the index, so you can find it by search next time. If it fails, the error tells you why: `permission denied` or `not found`.

Pasting a link from another Vault server does not switch servers. Switch the profile first with `^P`.

## Open it in the web UI instead

To hand the path to the browser without starting vlt, run `vlt open` with the same text, quoted for the shell:

```sh
vlt open 'vault kv get -mount=secrets app/prd/db'
vlt -p prod open secrets/app/prd/
```

It prints the web UI URL and opens it. It reads nothing from Vault: the starting profile's saved index tells a secret from a directory, and without one a trailing `/` means a directory. It only asks the server whether it is Vault or OpenBao, whose web UIs take different URLs; set [`web_ui`](../reference/configuration.md#profile) in the profile to skip that.
