<!-- Generated from the code by `mise run docs`. Do not edit by hand. -->

# Keys

Every action vlt can do from the keyboard, with its default keys. Press `?` (or `F1`) in the app for the keys in effect, your remapping included.

## Contexts

A key is looked up in the context of the screen first, then in `global`. A context can therefore reuse a global key: `q` quits from a list but goes back from a secret and closes a popup.

| context | where |
|---------|-------|
| `global` | everywhere, unless the current context binds the same key |
| `list` | the search results and the directory browser |
| `detail` | an open secret |
| `picker` | the command palette (^P) and the help popup (?) |

## Text entry

The search query, the palette filter and the `:` prompt are text fields: printable keys there are text, and only bindings on other keys (arrows, `enter`, `tab`, `ctrl-…`, `f1`) apply. They are not remappable:

| key | does |
|-----|------|
| `left` `right` `ctrl-b` `ctrl-f` | move the caret a character |
| `alt-b` `alt-f` `ctrl-left` `ctrl-right` | move the caret a word |
| `ctrl-a` `home` / `ctrl-e` `end` | caret to the start / end (in the query and palette these win over `top` and `bottom`) |
| `backspace` `ctrl-h` / `delete` | delete the character before / after the caret |
| `ctrl-w` `alt-backspace` | delete back to the previous space or `/` |
| `alt-d` | delete the next word |
| `ctrl-u` | clear (this wins over `page_up`) |
| `esc` | query: give the keys to the results, keeping the query (`/` comes back); prompt: cancel |
| `enter` | query: open the selected secret; prompt: go |

vlt starts in the query. Opening a secret from it leaves you on the results, so `esc` from the secret lands where the list keys work.

A paste (bracketed paste) goes into the text field that has the focus. Anywhere else it opens the `:` prompt with the pasted text, so a pasted path cannot run commands.

## `[keys.global]`

| action | default keys | does |
|--------|--------------|------|
| `quit` | `q` | quit |
| `help` | `?` `f1` | show the keys |
| `log` | `L` | show the log and the requests sent to Vault |
| `palette` | `ctrl-p` | command palette |
| `refresh` | `ctrl-r` | re-index (and re-read the token from disk) |
| `copy_path` | `y` `ctrl-y` | copy the selected path |
| `go` | `:` | go to a pasted path, `vault kv` command or web UI URL |
| `copy_command` | `Y` | copy the `vault kv get` (or `list`) command (on an open secret `Y` is `show_yaml`: use the palette) |
| `copy_url` | `U` | copy the Vault web UI URL |
| `open_browser` | `o` | open in the Vault web UI |

## `[keys.list]`

| action | default keys | does |
|--------|--------------|------|
| `up` | `k` `up` `ctrl-k` | move up |
| `down` | `j` `down` `ctrl-j` `ctrl-n` | move down |
| `top` | `g` `home` | go to the top |
| `bottom` | `G` `end` | go to the bottom |
| `page_up` | `ctrl-u` `pageup` | page up |
| `page_down` | `ctrl-d` `pagedown` | page down |
| `open` | `enter` `l` `right` | open the secret or directory |
| `parent` | `backspace` `h` `left` | parent directory (browser) |
| `search` | `/` | edit the search query |
| `toggle_browse` | `tab` | switch between search and the browser |
| `toggle_preview` | `v` | show or hide the preview (versions and metadata, no values) |
| `back` | `esc` | clear the query (results), back to search (browser) |

## `[keys.detail]`

| action | default keys | does |
|--------|--------------|------|
| `up` | `k` `up` | move up |
| `down` | `j` `down` | move down |
| `top` | `g` `home` | go to the top |
| `bottom` | `G` `end` | go to the bottom |
| `page_up` | `ctrl-u` `pageup` | page up |
| `page_down` | `ctrl-d` `pagedown` | page down |
| `reveal` | `r` `enter` `space` | reveal or hide the field |
| `reveal_all` | `a` | reveal or hide every field |
| `copy_value` | `c` | copy the field's value, or the whole JSON/YAML document (the clipboard auto-clears) |
| `show_json` | `J` | show as JSON (again: back to the fields) |
| `show_yaml` | `Y` | show as YAML (again: back to the fields) |
| `copy_env` | `E` | copy every field as KEY=value lines |
| `browse_here` | `b` | browse the secret's directory |
| `prev_version` | `[` | read the previous version |
| `next_version` | `]` | read the next version |
| `back` | `esc` `q` `backspace` `h` `left` | back to the fields from JSON/YAML, else to the list |

## `[keys.picker]`

| action | default keys | does |
|--------|--------------|------|
| `up` | `k` `up` `ctrl-k` `ctrl-p` | move up |
| `down` | `j` `down` `ctrl-j` `ctrl-n` | move down |
| `top` | `g` `home` | go to the top |
| `bottom` | `G` `end` | go to the bottom |
| `page_up` | `ctrl-u` `pageup` | page up |
| `page_down` | `ctrl-d` `pagedown` | page down |
| `select` | `enter` | run the command |
| `cancel` | `esc` `q` | close |

## Remapping

In `~/.config/vlt/config.toml`:

```toml
[keys.list]
down = ["j", "ctrl-e"]   # replaces every default key of `down` in lists
top = []                  # unbinds it
```

- An entry replaces every default key of that action in that context; `[]` unbinds it.
- An unknown table or action name is an error that lists the valid ones.
- A key bound to two actions in one context is an error at startup.

## Key grammar

A key is `[modifier-]*key`:

| part | values |
|------|--------|
| modifier | `ctrl` (or `control`), `alt` (or `option`, `meta`), `shift`, `super` (or `cmd`, `command`) |
| named key | `enter` `esc` `tab` `backspace` `space` `up` `down` `left` `right` `home` `end` `pageup` `pagedown` `insert` `delete` `f1`…`f12` |
| character | any single character: `j`, `?`, `/`, `-` |

Names are case-insensitive. `shift-g` and `G` are the same key, and so are `shift-tab` and the back-tab some terminals send. `ctrl--` is ctrl and minus.
