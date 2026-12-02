# Remap keys

Every action's keys can be changed in the config file. This page shows how. The list of actions and their default keys is in the [key reference](../keys.md).

## Find the action and its context

Keys are grouped by context:

| Table | Where it applies |
|---|---|
| `[keys.global]` | everywhere, unless the current context binds the same key |
| `[keys.list]` | the search results and the directory browser |
| `[keys.detail]` | an open secret |
| `[keys.picker]` | the command palette and the help popup |

Look up the action name (for example `down`, `copy_value`, `open_browser`) in the [key reference](../keys.md), or run `vlt keys`: it prints every action of every context with its keys as `[keys.*]` tables, ready to copy into the config.

## Replace an action's keys

In `~/.config/vlt/config.toml`:

```toml
[keys.list]
down = ["j", "ctrl-e"]
up = ["k", "ctrl-y"]
```

An entry replaces every default key of that action in that context. To keep a default key, list it again.

`ctrl-y` is bound to `copy_path` in `[keys.global]` by default. Binding it in `[keys.list]` is allowed: the list's binding wins in lists, and the global one still applies elsewhere.

## Unbind an action

```toml
[keys.global]
open_browser = []
```

## Write a key

A key is `[modifier-]*key`: `ctrl-u`, `alt-enter`, `shift-tab`, `G`, `f1`, `?`. Names are case-insensitive; `G` and `shift-g` are the same key. The [key reference](../keys.md#key-grammar) has the full grammar.

## Check the result

Run `vlt keys`, or start vlt. A typo stops either with an error naming the problem:

- an unknown table or action lists the valid names;
- a key bound to two actions in the same table is rejected.

`vlt keys` then prints the keys in effect, your changes included; so does `?` in the app.

## What you can't remap

Inside a text field (the search query, the palette filter, the `:` prompt), printable keys are text, and the line-editing keys keep their editing meaning: the arrows, `home`, `end`, `backspace`, `delete`, `ctrl-a`, `ctrl-e`, `ctrl-b`, `ctrl-f`, `ctrl-h`, `ctrl-u`, `ctrl-w`, `alt-b`, `alt-f`, `alt-d`, `esc` and `enter`. A binding on one of those still works outside text fields. The full list is in [keys.md](../keys.md#text-entry).
