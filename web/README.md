# tmuxm1

The app follows the five windows in the `starter` session on the
`starter` socket. Each browser chooses its own pane. Changing tabs leaves
other clients' selections and terminal sizes alone.

- Tap **Top** or **Bottom** in docs to switch shells. **Aa** switches between
  the GPUI canvas and selectable text. The latter also works without GPU support.
- Type or dictate into the empty text field. The up-arrow button sends your
  text followed by Return. **Paste only** omits Return. The key strip works
  independently of the draft. A hardware keyboard can use **⌘ Enter** or
  **Ctrl Enter** to send. Plain Return in the text box inserts a new line.
- The display shows tmux's plain text capture and up to 300 scrollback lines.
  It wraps text to the viewport. It does not recreate terminal colors,
  cursor movement or a character-by-character PTY. Programs receive input
  in the same pane other clients use. Web writes queue per pane. Direct
  keystrokes from a separate SSH or tmux client can still interleave.
- Drafts stay in the current page's memory. The server shares read snapshots for
  100 ms between viewers and queues sends per pane. It rejects changed pane
  identities, linked windows, and writes to synchronized panes or copy mode.

## Private access

**Anyone who can reach this service can control the shells as your local
account.** The app has no password. Keep it behind a private proxy and restrict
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

`just web-test` runs Rust formatting, Clippy, backend tests and a Node
syntax check. `just web-build` builds both crates and generates
`static/gpui/` locally. GPUI uses [JetBrains Mono](gpui/fonts/OFL.txt).
