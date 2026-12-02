# Security model

vlt sits between you and the secrets your team depends on, so it is built around a short list of promises. This page explains each one, why it exists and how the code keeps it.

## vlt can't change Vault

vlt only reads. The HTTP client has exactly two verbs, `GET` and `LIST`, as an enum with no others; no public method can send anything else. A test calls every public client method against a mock server and fails if any other method arrives.

This matters more than it looks. A TUI encourages fast keystrokes, and a misplaced key in a tool that can write might delete a secret or overwrite a version. With vlt, the worst a wrong key can do is show or copy something. Your token's policy is the real limit on what you can do. vlt simply never uses the write half of it.

A request also goes only where it says. The URL library vlt uses drops tabs and newlines from a path segment and then reads what is left, `.\t.` becoming `..`, as a step up. So vlt refuses any path with a `.` or `..` segment or a control character before building a request, `--path` and the `:` prompt reject such paths, and the crawler skips listed keys like that. Otherwise a crafted key name or a pasted link with `%09` in it could read outside `--path`, or turn a metadata read into a data read.

What vlt prints is held to the same standard. The TUI drops control characters when it draws, but `vlt ls`, `vlt open`, `vlt check` and error messages write plain text, and a key name holding an OSC 52 sequence (`ESC ] 52 ; c ; … BEL`) would set your clipboard when listed, while other sequences retitle the window or redraw the screen. So those commands write control characters escaped, as `\u{1b}`, and leave every other path as it is.

## Values stay in memory

Secret values are held as `SecretString` (from the `secrecy` crate) from the moment vlt parses the HTTP response. That type zeroes its memory when dropped and prints as `[REDACTED]` if anyone formats it for debugging, so a value can't slip into a log line by accident. The code exposes the plain text only where it is needed: to draw a revealed field, or to put it on the clipboard.

Zeroing is best effort, not a guarantee that no copy survives. What vlt does:

- the response body buffer and the text read back from the clipboard (to check it before clearing) are zeroed when dropped;
- values move from the parsed response into `SecretString` without being cloned, so no second copy is left in the parsed JSON.

What it can't do, and so what may linger in process memory until it is overwritten:

- the HTTP stack's own buffers (chunks held by reqwest and hyper);
- the parsed JSON's other parts, and memory the allocator freed before it could be wiped;
- a revealed value, which is copied into the terminal draw buffer on every frame;
- the clipboard, the terminal and the operating system, once a value has been handed to them.

This is why memory dumps of the running process are listed under [what vlt doesn't protect against](#what-vlt-doesnt-protect-against).

What *is* written to disk:

- the **index cache**, which holds paths only, readable only by you (mode `0600`);
- the **log**, which holds request paths and outcomes, never values, tokens or response bodies.

So vlt can't leak a value through a backup, a synced home directory or a shared log.

## Masked until you ask

Every value shows as masked when a secret opens, including in the JSON and YAML views. Revealing is a deliberate key press per field (`r`) or per secret (`a`), and it doesn't survive leaving the secret. Opening a secret on a shared screen, or in a screen recording, shows its field names, not its contents.

## The clipboard forgets

Copying a value is often safer than revealing it, but a clipboard keeps things long after you've forgotten them and clipboard managers keep history. vlt clears a copied value after 30 seconds, and again when it exits, whether you quit, close the terminal window (SIGHUP), stop it with SIGTERM or SIGINT, or it fails or crashes, but only if the clipboard still holds what vlt put there. That way it never wipes something you copied from elsewhere in the meantime. Paths, commands and URLs aren't sensitive and are left alone.

The delay is configurable (`clipboard_clear_secs`).

Clearing only empties the live clipboard; a clipboard manager that already recorded the value would keep it. So a copy that contains a value is marked with each platform's "don't record this" convention: `org.nspasteboard.ConcealedType` on macOS (honoured by Maccy, Paste and most others), the `x-kde-passwordManagerHint` type on Linux (Klipper and others, on X11 and Wayland), and the exclusion formats on Windows that keep it out of clipboard history and cloud sync. A manager that ignores these conventions still sees the value; vlt can't stop that.

## A token goes only to its own server

vlt finds tokens the way the `vault` CLI does, with one extra guard. `VAULT_TOKEN` and `~/.vault-token` hold a single token for the server in `VAULT_ADDR`, so vlt uses them only when `VAULT_ADDR` is set and names the profile's server. Without the guard, `vault login` against production followed by a switch to your staging profile (or `vlt --addr` to another server) would send the production token to staging: it puts a credential where it doesn't belong and into another server's audit log, and a server you don't control could keep it. A profile for any other server needs its own `token_file` or a per-server token helper; until it has one, vlt sends it no request that needs a token, and says why.

The token helper gets the same care: vlt runs it with `VAULT_ADDR` set to the profile's address, so a per-server helper returns the right token. Its stdin and stderr are detached so that it can neither wait for input nor draw over the screen.

vlt also never follows an HTTP redirect. The token travels in the `X-Vault-Token` header, and HTTP clients keep custom headers when a redirect sends them to another host, so a standby node, load balancer or proxy answering with a redirect could otherwise pass your token to a different server, or downgrade an `https` address to plain `http`. A redirect is reported as an error naming where it points, and you decide whether to change the address. An `https` address never falls back to `http`.

## Browsing doesn't read secrets

Search runs on the local index, and the preview reads metadata only. You can therefore look around freely without reading any secret data. See [Audit log footprint](audit-footprint.md).

## Plain http addresses

Like the `vault` CLI, vlt accepts a plain `http://` address, but then the token and every response cross the network unencrypted. When the host is not loopback (`localhost`, `127.0.0.0/8`, `::1`), vlt warns: a red message on the bottom line when the TUI starts (and when you switch to such a profile), a line in the log, and a `warning` line in `vlt check`. It still connects; use an `https` address unless the link is otherwise protected.

## TLS

The HTTP stack is rustls only. openssl and native-tls are kept out of the dependency tree by a check in CI. Certificates are verified against the operating system's trust store. There is no option to skip verification.

## What vlt doesn't protect against

- Someone with access to your user account can read your Vault token wherever the `vault` CLI keeps it. vlt adds no new token storage.
- A revealed value is on screen: terminal scrollback isn't involved (vlt uses the alternate screen), but a screenshot or screen share is.
- Memory dumps of the running process.
