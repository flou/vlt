//! `docs/keys.md`, rendered from [`crate::keymap::DEFAULT_BINDINGS`], the same data dispatch, the
//! help popup and the footer use, so the page cannot drift from the code. A test
//! compares it with the checked-in file; `mise run docs` (`VLT_UPDATE_DOCS=1 cargo test
//! docs::`) rewrites it.
//!
//! Test-only: the binary never renders documentation.

use std::fmt::Write as _;

use crate::keymap::{Context, Keymap};

const GENERATED: &str = "<!-- Generated from the code by `mise run docs`. Do not edit by hand. -->";

pub fn keys_page() -> String {
    let keymap = Keymap::default();
    let mut out = String::new();
    let _ = writeln!(out, "{GENERATED}\n");
    out.push_str(
        "# Keys\n\n\
         Every action vlt can do from the keyboard, with its default keys. Press `?` (or \
         `F1`) in the app for the keys in effect, your remapping included.\n\n\
         ## Contexts\n\n\
         A key is looked up in the context of the screen first, then in `global`. A context \
         can therefore reuse a global key: `q` quits from a list but goes back from a secret \
         and closes a popup.\n\n\
         | context | where |\n\
         |---------|-------|\n",
    );
    for context in Context::ALL {
        let _ = writeln!(out, "| `{}` | {} |", context.name(), context.description());
    }
    out.push_str(
        "\n## Text entry\n\n\
         The search query, the palette filter and the `:` prompt are text fields: printable \
         keys there are text, and only bindings on other keys (arrows, `enter`, `tab`, \
         `ctrl-…`, `f1`) apply. They are not remappable:\n\n\
         | key | does |\n\
         |-----|------|\n\
         | `left` `right` `ctrl-b` `ctrl-f` | move the caret a character |\n\
         | `alt-b` `alt-f` `ctrl-left` `ctrl-right` | move the caret a word |\n\
         | `ctrl-a` `home` / `ctrl-e` `end` | caret to the start / end (in the query and palette these win over `top` and `bottom`) |\n\
         | `backspace` `ctrl-h` / `delete` | delete the character before / after the caret |\n\
         | `ctrl-w` `alt-backspace` | delete back to the previous space or `/` |\n\
         | `alt-d` | delete the next word |\n\
         | `ctrl-u` | clear (this wins over `page_up`) |\n\
         | `esc` | query: give the keys to the results, keeping the query (`/` comes back); prompt: cancel |\n\
         | `enter` | query: open the selected secret; prompt: go |\n\n\
         vlt starts in the query. Opening a secret from it leaves you on the results, so \
         `esc` from the secret lands where the list keys work.\n\n\
         A paste (bracketed paste) goes into the text field that has the focus. Anywhere \
         else it opens the `:` prompt with the pasted text, so a pasted path cannot run \
         commands.\n",
    );
    for context in Context::ALL {
        let _ = write!(
            out,
            "\n## `[keys.{}]`\n\n| action | default keys | does |\n|--------|--------------|------|\n",
            context.name()
        );
        for (action, keys) in keymap.bindings(context) {
            let keys: Vec<String> = keys.iter().map(|k| format!("`{k}`")).collect();
            let _ = writeln!(
                out,
                "| `{}` | {} | {} |",
                action.name(),
                keys.join(" "),
                action.description_in(context).replace('|', "\\|")
            );
        }
    }
    out.push_str(
        "\n## Remapping\n\n\
         In `~/.config/vlt/config.toml`:\n\n\
         ```toml\n\
         [keys.list]\n\
         down = [\"j\", \"ctrl-e\"]   # replaces every default key of `down` in lists\n\
         top = []                  # unbinds it\n\
         ```\n\n\
         - An entry replaces every default key of that action in that context; `[]` \
         unbinds it.\n\
         - An unknown table or action name is an error that lists the valid ones.\n\
         - A key bound to two actions in one context is an error at startup.\n\n\
         ## Key grammar\n\n\
         A key is `[modifier-]*key`:\n\n\
         | part | values |\n\
         |------|--------|\n\
         | modifier | `ctrl` (or `control`), `alt` (or `option`, `meta`), `shift`, `super` (or `cmd`, `command`) |\n\
         | named key | `enter` `esc` `tab` `backspace` `space` `up` `down` `left` `right` `home` `end` `pageup` `pagedown` `insert` `delete` `f1`…`f12` |\n\
         | character | any single character: `j`, `?`, `/`, `-` |\n\n\
         Names are case-insensitive. `shift-g` and `G` are the same key, and so are \
         `shift-tab` and the back-tab some terminals send. `ctrl--` is ctrl and minus.\n",
    );
    out
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    #[test]
    fn keys_page_is_up_to_date() {
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("docs/keys.md");
        let page = super::keys_page();
        if std::env::var_os("VLT_UPDATE_DOCS").is_some() {
            std::fs::write(&path, &page).unwrap();
            return;
        }
        let on_disk = std::fs::read_to_string(&path).unwrap_or_default();
        assert!(
            on_disk == page,
            "docs/keys.md is out of date: run `mise run docs`"
        );
    }
}
