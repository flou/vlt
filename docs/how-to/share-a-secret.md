# Share a secret or a path

Often you don't want to paste a value. You want to tell a colleague where a secret is, or give a script its values. vlt has a key for each case.

## Share where a secret is

These keys work on a result, in the browser and on an open secret, with one exception: on an open secret `Y` shows YAML, so copy the command from the palette (`^P`, **Copy as vault command**). None of them reads a value.

| Key | Copies | Example |
|---|---|---|
| `y` | the path | `secrets/app/prd/db` |
| `Y` | a `vault kv` command | `vault kv get -mount=secrets app/prd/db` |
| `U` | the Vault web UI URL | `https://vault.example/ui/vault/secrets/secrets/kv/app%2Fprd%2Fdb/details` |
| `o` | (opens that URL in your browser) | |

On a directory, `Y` copies `vault kv list …` and `U` the UI's list page. With a profile `namespace`, the command gets `-namespace=…` and the URL `?namespace=…`.

Whoever receives any of these can paste it into vlt's `:` prompt (see [Open a path someone sent you](open-a-path.md)).

## Copy a value

Open the secret, move to the field, and press `c`. You don't need to reveal it first.

## Copy the whole secret

On an open secret:

- `E` copies every field as `KEY=value` lines, ready for a `.env` file or `export`. Values are shell-quoted. Only fields whose name is a valid shell variable name (letters, digits and `_`, not starting with a digit) are copied: a name such as `my-key`, or one an attacker crafted to run a command when the copy is sourced, is left out, and the status line lists what was skipped. If no name is valid, nothing is copied.
- `J` shows the secret as JSON, `Y` as YAML. Press `c` there to copy the whole document with its real values. Press `J` or `Y` again to return to the fields.

Values in the JSON and YAML views stay masked on screen until you press `a`. The copy always holds the real values.

## How long copies stay on the clipboard

Anything that contains a value (`c`, `E`, a JSON or YAML document) is cleared from the clipboard after 30 seconds, and when vlt exits (closing its terminal window or killing it with SIGTERM counts), as long as the clipboard still holds what vlt put there. These copies are also marked so that clipboard managers and Windows clipboard history don't record them (see [the security model](../explanation/security-model.md#the-clipboard-forgets)). Paths, commands and URLs are not cleared.

To change the delay, set `clipboard_clear_secs` in the config. `0` turns clearing off:

```toml
clipboard_clear_secs = 10
```
