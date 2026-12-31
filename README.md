# tmux starter

A Rust launcher for a shared tmux workspace on macOS or Linux. Use the same
processes from a local terminal, SSH and the optional [phone app](web/).
The launcher calls tmux directly with Rust's standard library.

## Three windows on the default server

Install Rust 1.89+, [just](https://just.systems), Bash, tmux 3.4+, curl, Codex
and OpenClaw. Sign in to your tools, then run these commands in the checkout.

```bash
mkdir -p ~/.config/tmux-starter
touch ~/.config/tmux-starter/chat-only ~/.config/tmux-starter/session-zero
printf '%s\n' 'code/GitHub/my-org' > ~/.config/tmux-starter/workdir
just tmux
```

Choose a real project directory in place of `code/GitHub/my-org`. The two empty
files select independent options. `chat-only` starts the following windows.

| Window | Initial directory | Program |
|---|---|---|
| 1 docs | `~/Documents` | Two shells, with the lower pane at 20% |
| 2 cdx | Configured work directory | Codex Astra, medium effort, automatic approval review |
| 3 clw | Configured work directory | `openclaw tui` |

`session-zero` uses the default tmux socket and `tmux new-session -A -s 0`.
The launcher creates the initial session detached, configures its panes and
then attaches interactively. Later calls preserve running windows and restore
missing window numbers. A plain `tmux new-session -A -s 0` rejoins a running
session. Use `just tmux` to create the whole layout after a restart.

The launcher refuses to take over an existing unmarked session 0. Check
`tmux list-sessions` first. If 0 is occupied, keep it by renaming it to an
unused name before setup. Only the managed session and its windows receive
settings on this shared server. Your server's existing key bindings still
apply. The standard **Ctrl-b c** opens another Documents shell.
For a clickable weather readout on the default server, create
`~/.config/tmux-starter/weather-button` before running `just tmux`.
This adds **Ctrl-b W** and the right status click only when the respective
bindings are free. They check for the managed session before toggling the
readout. On a narrow client they display it briefly. The
[weather privacy and disable settings](#dedicated-server-shortcuts) apply here too.

Restart the web service after changing its session or layout markers.
Changing the layout
does not stop running programs or rearrange existing windows.

## Five windows on a dedicated server

With neither marker present, configure Claude Code and the SSH host in addition
to the dependencies above. Run from this checkout as your normal user.

```bash
just tmux
```

This starts the apps, installs `~/.local/bin/tmux-starter`, enables interactive
SSH auto-attach for your login shell, and connects with
`tmux -L starter new-session -A -s starter`. Without a terminal it leaves the
session detached. Inside tmux it skips nesting. For a one-off run without
installing the SSH hook, use `just tmux --attach`.

| Key after Ctrl-b | Window | Starts in | Runs |
|---|---|---|---|
| 1 | docs | ~/Documents | Two shells with a 20% lower pane |
| 2 | clw | ~/Documents | `openclaw tui` |
| 3 | cdx | Code folder | Codex Astra, medium effort, automatic approval review |
| 4 | cc | Code folder | Claude Code Opus, Auto mode, Bash sandbox enabled |
| 5 | pi2 | ~/Documents | `ssh pi2` |

The code folder defaults to `~/code/GitHub`. Set it before starting to point
both coding apps at your own project parent. The file accepts a path relative
to home or an absolute path. Missing folders are created.

```bash
mkdir -p ~/.config/tmux-starter
printf '%s\n' 'code/GitHub/my-org' > ~/.config/tmux-starter/workdir
```

Codex uses `gpt-6.3-astra` and [`--approve-for-me`](https://developers.openai.com/codex/cli/reference/).
Claude's [Auto and bypass modes](https://code.claude.com/docs/en/permission-modes)
are separate. Auto starts with bypass available in the mode picker. To start
future cc windows with `--dangerously-skip-permissions`, run
`just tmux --claude-bypass`. Restore Auto with `just tmux --claude-auto`.
Bypass skips most tool permission checks. Use it only in a trusted, isolated
environment. Both settings request a [Bash sandbox](https://code.claude.com/docs/en/sandbox-setup)
with automatic approval inside it, unsandboxed retries disabled and failure
if unavailable. On Linux install bubblewrap and socat. Account eligibility,
trust dialogs and first-run prompts still apply.

## Dedicated server shortcuts

- Tap a tab or press **Ctrl-b** then **1–5**. The most recently active client
  sets the window size. **Ctrl-b z** zooms a pane and **Ctrl-b d** detaches.
- The bottom bar shows all five names from 19 columns, adds numbers at 29,
  weather at 40, time at 60, the session at 72 and date at 90.
  Smaller terminals keep numeric tabs. Tap the right edge or press **Ctrl-b W**
  to collapse or expand weather. Below 40 columns it appears briefly on demand.
- Weather uses [wttr.in](https://github.com/chubin/wttr.in#one-line-output)
  with no place or coordinates in the request. The provider sees the server's
  public IP and estimates the area from it. A VPN can affect the result. Only a
  fixed condition key and the feels-like temperature in °C are cached for
  15 minutes. To disable requests, create `~/.config/tmux-starter/no-weather`.
- **Ctrl-b R** retries an exited app, including a disconnected SSH session.
  Exited panes keep the last error visible. Reopening the workspace fills
  missing window numbers without restarting live commands. To change how an app
  starts, exit it, close its window and rerun `just tmux`.

## SSH and startup

The marked block in `~/.zlogin` (respects exported `ZDOTDIR`) or Bash's active
login profile applies to interactive SSH logins with a terminal. Local shells,
nested sessions, remote commands and file transfers skip it. Detach to get a
plain login shell. Set `TMUX_STARTER_SKIP=1` before the block to opt out.
SSH server settings stay unchanged.

| Command | Effect |
|---|---|
| `just tmux --auto-start` | Start now and install a per-user check every minute |
| `just tmux --no-auto-start` | Remove the startup job and leave the session open |
| `just tmux --no-ssh` | Remove the current shell's login hook |
| `just tmux --ensure` | Create the session or fill missing windows, detached |
| `just tmux --attach` | Open without changing installed hooks or jobs |
| `just tmux --weather` | Check the current status readout |
| `just test` | Run formatting, Clippy and tests with an isolated tmux socket |

On macOS, `~/Library/LaunchAgents/local.tmux-starter.plist` runs at graphical
login. On Linux, `tmux-starter.timer` triggers a user service 10 seconds after
the systemd user manager starts. For boot before login on Linux, an administrator
can enable lingering for the account. The launcher leaves that policy alone.

To remove the installation, run `just tmux --no-auto-start` and
`just tmux --no-ssh`, then delete `~/.local/bin/tmux-starter`. Stop the
dedicated session only after saving your work. Use `tmux -L starter ls` to
inspect it.

## Optional phone interface

The [Axum server and Rust/WASM client](web/) follow the shared active pane.
The default view wraps chat and shell output to the screen. An optional GPUI
view preserves terminal rows. The CLI runs independently of the web app.

1. Run `just tmux` first. Detach with **Ctrl-b d** if needed.
2. Set up the WebAssembly toolchain and run the server.

   ```bash
   rustup target add wasm32-unknown-unknown
   cargo install wasm-bindgen-cli --version 0.2.131 --locked
   just web
   ```

3. Open [the local app](http://127.0.0.1:17680/). For a private HTTPS proxy,
   set `TMUX_WEB_HOST` to its exact DNS name before starting the server.
   See [web setup](web/README.md) for the access model and service instructions.
