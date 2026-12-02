# vlt documentation

vlt is a fast, read-only terminal UI for HashiCorp Vault KV v2. These pages assume you already use the `vault` CLI and know what KV v2 mounts, policies and tokens are.

The docs follow the [Diátaxis](https://diataxis.fr/) split: learn with a tutorial, get a task done with a how-to, look facts up in the reference, and read the explanations to understand why vlt works the way it does.

## Tutorial

- [Getting started](tutorials/getting-started.md): run vlt against a throwaway Vault, find and copy a secret, then point it at your own server.

## How-to guides

- [Configure several Vault servers](how-to/configure-profiles.md)
- [Choose where vlt gets its token](how-to/tokens.md)
- [Use vlt with a narrow ACL policy](how-to/restricted-policies.md)
- [Share a secret or a path](how-to/share-a-secret.md)
- [Open a path someone sent you](how-to/open-a-path.md)
- [Remap keys](how-to/remap-keys.md)
- [Troubleshoot](how-to/troubleshoot.md)

## Reference

- [Command line](reference/cli.md)
- [Configuration file](reference/configuration.md)
- [Environment variables](reference/environment.md)
- [Files on disk](reference/files.md)
- [Vault requests and required capabilities](reference/vault-requests.md)
- [Keys](keys.md) (generated from the code)

## Explanation

- [Security model](explanation/security-model.md): what vlt promises about your secrets, and how.
- [How indexing works](explanation/indexing.md): why vlt keeps a local index of paths, and how it builds it.
- [Audit log footprint](explanation/audit-footprint.md): what your actions leave in Vault's audit log.

## Contributing

- [CONTRIBUTING.md](../CONTRIBUTING.md): set up, test and submit a change.
- [Architecture](explanation/architecture.md): how the code is put together and the rules that keep it safe.
