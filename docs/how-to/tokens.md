# Choose where vlt gets its token

vlt never asks you to log in. It reads a token the way the `vault` CLI does, so `vault login` (or your own login wrapper) is all the setup it needs. This page shows how to choose which token each profile uses.

## How vlt looks for a token

For the active profile, vlt uses the first of these that gives a token:

1. The profile's `token_file`.
2. `VAULT_TOKEN`, but only if `VAULT_ADDR` names this profile's server.
3. The `token_helper` from the Vault CLI config (`$VAULT_CONFIG_PATH`, else `~/.vault`), run as `<helper> get` with `VAULT_ADDR` set to the profile's address.
4. `~/.vault-token`, but only if `VAULT_ADDR` names this profile's server.

`VAULT_TOKEN` and `~/.vault-token` hold one token, for the server in `VAULT_ADDR`. vlt never sends them to another server: a profile for a different address, or any profile when `VAULT_ADDR` is unset, gets no token from them. vlt then sends no request that needs a token, the header shows `● no token for this server, see L`, and `L` and `vlt check` say what to configure: a `token_file`, a token helper, or `VAULT_ADDR`.

The header shows the token's display name and remaining time when it is valid. Press `L` to see which server and token vlt is using.

## One server: do nothing

If you only use one Vault, export its address in `VAULT_ADDR` (as `vault login` needs anyway): `vault login` writes `~/.vault-token`, and vlt reads it for that server.

## Several servers: use a token helper

With a token helper that stores one token per server, such as [vault-token-helper](https://github.com/joemiller/vault-token-helper), every profile gets its own token automatically.

1. Install the helper and configure it in `~/.vault`:

   ```hcl
   token_helper = "/opt/homebrew/bin/vault-token-helper"
   ```

2. Log in to each server once:

   ```sh
   VAULT_ADDR=https://vault.staging.example vault login -method=oidc
   VAULT_ADDR=https://vault.prod.example vault login -method=oidc
   ```

3. Add a profile for each server (see [Configure several Vault servers](configure-profiles.md)).

vlt runs `<helper> get` with `VAULT_ADDR` set to the profile's address (and `VAULT_NAMESPACE` to its namespace), so `^P` switches the server and the token together.

vlt trusts the helper to answer for the address it is given. A helper that ignores `VAULT_ADDR` and keeps a single token returns that token for every profile; with such a helper, give the other profiles a `token_file`.

## Several servers without a helper: use token files

Write each token to its own file and point the profile at it:

```sh
VAULT_ADDR=https://vault.prod.example vault login -method=oidc -no-store -field=token \
  > ~/.vault-token-prod
chmod 600 ~/.vault-token-prod
```

```toml
[[profile]]
name = "prod"
addr = "https://vault.prod.example"
token_file = "~/.vault-token-prod"
```

A `token_file` always wins, even over `VAULT_TOKEN`.

## Use `VAULT_TOKEN`

```sh
VAULT_ADDR=https://vault.staging.example VAULT_TOKEN=hvs.… vlt
```

vlt ignores `VAULT_TOKEN` (and `~/.vault-token`) for a profile whose address differs from `VAULT_ADDR`, and for every profile when `VAULT_ADDR` is unset. This stops a token meant for one server from being sent to another when you switch profiles or pass `--addr`.

## After the token expires

The header turns red and says `token expired, run vault login then ^R` (or `no valid token` when Vault rejects it). Log in again in another terminal, then press `^R` in vlt: it reads the token again and re-indexes. You do not need to restart.
