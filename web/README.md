# tmuxm1

A black, mobile-first client for a running tmux session. Axum serves a Rust
WebAssembly UI that uses browser text layout and native form controls. The
optional terminal grid loads a separate GPUI/WASM module on demand.
`wasm-bindgen` generates the browser bindings. The build scripts supply the
small module loaders.

## Connect

Start [the workspace](../README.md) first. The launcher and server read the
same local settings. Create `~/.config/tmux-starter/session-zero` before
starting both to use session 0 on the default socket. The web service requires
the launcher's session-local ownership marker on 0. Otherwise it uses session
`starter` on the `starter` socket. `chat-only` leaves Claude Code and pi2 out.

On iPhone, open the private link in Safari, tap **Share → Add to Home Screen**,
enable **Open as Web App** and tap **Add**. The app uses the visible viewport
above the keyboard and adapts to changes in width and orientation. A live
connection is required. Drafts exist in memory in the current page only.
Reloading the app discards them. There is no offline queue.

## Controls

- The window name opens the switcher, including the two Documents panes.
  A selection changes the real active tmux window and pane for everyone,
  including native terminals. **+** opens a shared shell in `~/Documents`.
- The folder button opens the host filesystem at the pane’s current directory.
  Use **↑** to browse parents up to the root, **Pane** to return, or jump to
  **Home** or **Documents**. Filter names in the current folder, toggle dotfiles
  with **Hidden**, or tap **More** for another 200 entries. Selecting a file
  or **Insert folder** inserts a quoted local path in your draft. Browsing
  reads directory names and file types only. It does not change the shell's
  directory or send a command. The account’s permissions apply. On macOS,
  protected folders can require approval at the Mac. A slow folder times out
  after five seconds so you can keep browsing other folders.
- Type or dictate in the empty field. **↑** sends the text and presses Return.
  **⌘ Enter** or **Ctrl Enter** does the same. Return adds a line in chat.
  In a shell, tap the output to type and press Return to send. **Shift Return**
  adds a line. A blank Return in a shell sends the Return key.
  The **…** menu has **Paste only**, Esc, Ctrl-C, Tab, navigation and editing
  keys. **Ctrl** applies to the next letter or left bracket.
- **… → SSH** shows explicit aliases from the host’s top-level `~/.ssh/config`.
  Pick an alias or type a destination such as `user@host`. Only **Connect**
  opens a new shared SSH window. OpenSSH handles host keys and authentication
  as usual. Prefer key-based sign-in. Other viewers share that terminal and
  the ordinary input field displays your typing.
- **… → Upload** or dropping files on the page uploads them immediately,
  up to 64 MiB each. **Insert path** adds the resulting local path to the
  draft at the selection. Review before sending, especially in a shell.
  Removing a chip or changing panes clears the attachment from the page.
  Uploaded files remain under `~/.local/share/tmuxm1/uploads` until deleted.
  The server never serves that directory as web assets.
- Chat view groups visible Codex and OpenClaw output into turns and highlights
  common code locally. It infers turns from terminal markers and styles, so
  line breaks, prompts and roles can be ambiguous. It reads the pane and up to
  300 lines of scrollback, without opening chat history files.
- Pull the conversation left to reveal times. Where the terminal provides
  no clock, **Seen** is the time this page first displayed a turn. The header
  shows recognized running states and elapsed times from the active TUI.
  A timer marked **seen** measures how long the page has observed that state.
  A status change never selects a menu item or sends a keystroke.
- **… → Terminal** shows the captured text on its original grid. Swipe across
  wide rows. GPUI falls back to selectable text if GPU initialization fails.
  Only native clients set the tmux grid. Resizing a web view, opening its
  keyboard or switching modes leaves other viewers' terminal sizes alone.

A shared tmux control client listens for output and selection changes.
Axum streams updates over server-sent events. The browser renders the newest
snapshot on each animation frame. Cadence depends on the device, browser,
network and application output. Several clients can write at once. The server
serializes web sends by pane and pins them to the displayed target. Native
keystrokes can still interleave.

## Private access

**Anyone who can reach this service can control the shells as your local
account and browse its readable directories.** The app has no password. Keep it behind a private proxy and restrict
access in the tailnet policy. Local processes can also reach the loopback port.
Do not enable Funnel or publish it on the open internet.

Use a separate [Tailscale Service](https://tailscale.com/docs/features/tailscale-services)
on a tagged host. Define the service for TCP 443 in the admin console, grant
access only to intended clients, and use the matching HTTPS hostname. From
the checkout root, with the [build prerequisites](../README.md#optional-phone-interface)
installed, run the following in one shell.

```bash
export TMUX_WEB_HOST="tmuxm1.$(tailscale status --json | jq -r .MagicDNSSuffix)"
just web
```

Check the local UI first. Then, from another shell on the same machine, run

```bash
tailscale serve --service=svc:tmuxm1 --https=443 http://127.0.0.1:17680
```

Approve the host if needed. Open the HTTPS link printed by Tailscale on
a device with access. To stop sharing only this service endpoint, run

```bash
tailscale serve --service=svc:tmuxm1 --https=443 off
```

The binary binds to `127.0.0.1`. Set `TMUX_WEB_PORT` for a different local
port. To run from a service manager, build with `just web-build`, copy
`web/target/release/tmux-starter-web` and `web/static/` together, set
`TMUX_WEB_STATIC` to the absolute path to the static directory, and pass
`TMUX_WEB_HOST` and a PATH containing tmux. Use the same user and
`TMUX_TMPDIR` as the launcher. Use `just tmux --auto-start` for automatic
session creation. No terminal content is needed at build time.

## Checks

`just web-test` checks the Rust server and both browser crates with formatting,
Clippy and tests. `just web-build` generates `static/ui/` and `static/gpui/`
locally. GPUI uses [JetBrains Mono](gpui/fonts/OFL.txt).
