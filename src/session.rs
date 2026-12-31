use std::env;
use std::ffi::OsString;
use std::fs;
use std::io::{self, Write};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

const CONFIG: &str = include_str!("../tmux.conf");
const SANDBOX: &str = r#"{"sandbox":{"enabled":true,"autoAllowBashIfSandboxed":true,"allowUnsandboxedCommands":false,"failIfUnavailable":true}}"#;

pub struct Workspace {
    documents: PathBuf,
    code: PathBuf,
    path: OsString,
    bypass: bool,
    chat_only: bool,
    zero: bool,
    weather_button: bool,
}

impl Workspace {
    pub fn new(home: &Path, bypass: bool) -> Result<Self, String> {
        let documents = home.join("Documents");
        let config = home.join(".config/tmux-starter");
        let enabled = |name: &str| {
            let path = config.join(name);
            path.try_exists()
                .map_err(|e| format!("{}: {e}", path.display()))
        };
        let chat_only = enabled("chat-only")?;
        let zero = enabled("session-zero")?;
        let setting = config.join("workdir");
        let code = match fs::read_to_string(&setting) {
            Ok(dir) if !dir.trim().is_empty() => home.join(dir.trim()),
            Ok(_) => return Err(format!("{} is empty", setting.display())),
            Err(e) if e.kind() == io::ErrorKind::NotFound => home.join("code/GitHub"),
            Err(e) => return Err(format!("{}: {e}", setting.display())),
        };
        for dir in [&documents, &code] {
            fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
        }
        // A login service often starts with just /usr/bin and /bin.
        let old = env::var_os("PATH").unwrap_or_default();
        let mut paths: Vec<_> = env::split_paths(&old).filter(|p| p.is_absolute()).collect();
        paths.extend([".local/bin", ".openclaw/bin", ".cargo/bin"].map(|p| home.join(p)));
        paths
            .extend(["/opt/homebrew/bin", "/usr/local/bin", "/usr/bin", "/bin"].map(PathBuf::from));
        let path = env::join_paths(paths).map_err(|e| e.to_string())?;
        Ok(Self {
            documents,
            code,
            path,
            bypass,
            chat_only,
            zero,
            weather_button: enabled("weather-button")?,
        })
    }

    fn tmux(&self) -> Command {
        let mut cmd = Command::new("tmux");
        if self.zero {
            cmd.args(["-u", "-L", "default"]);
        } else {
            cmd.args(["-u", "-L", "starter", "-f", "/dev/null"]);
        }
        cmd.env("PATH", &self.path)
            .env_remove("TMUX")
            .env_remove("TMUX_PANE");
        cmd
    }

    // Use a local option, not a format expansion that could inherit a global
    // marker. Target the verified session ID even if another session is renamed.
    fn managed_zero(&self) -> Result<String, String> {
        let result = self
            .tmux()
            .args([
                "display-message",
                "-p",
                "-t",
                "=0:",
                "#{session_id}",
                ";",
                "show-options",
                "-v",
                "-t",
                "=0:",
                "@tmux-starter",
            ])
            .output()
            .map_err(|e| format!("cannot run tmux: {e}"))?;
        let output = String::from_utf8_lossy(&result.stdout);
        if result.status.success()
            && let Some(id) = output.strip_suffix("\n1\n")
            && id
                .strip_prefix('$')
                .is_some_and(|n| n.parse::<u64>().is_ok())
        {
            return Ok(id.to_owned());
        }
        Err("Refusing to manage session 0 on the default socket without its own @tmux-starter 1 marker".into())
    }

    fn create_zero(&self) -> Result<String, String> {
        // An existing session won a race if -A tries to attach. Disconnect
        // stdin and require the ID emitted by -P only on successful creation.
        let result = self
            .tmux()
            .args([
                "new-session",
                "-A",
                "-s",
                "0",
                "-d",
                "-P",
                "-F",
                "#{session_id}",
                "-x",
                "120",
                "-y",
                "34",
                "-n",
                "docs",
                "-c",
            ])
            .arg(&self.documents)
            .stdin(Stdio::null())
            .output()
            .map_err(|e| format!("cannot run tmux: {e}"))?;
        let id = String::from_utf8_lossy(&result.stdout);
        if result.status.success()
            && id
                .trim_end()
                .strip_prefix('$')
                .is_some_and(|n| n.parse::<u64>().is_ok())
        {
            return Ok(id.trim_end().to_owned());
        }
        Err(format!(
            "cannot create session 0: {}",
            String::from_utf8_lossy(&result.stderr).trim()
        ))
    }

    pub fn attach(&self) -> Result<(), String> {
        let mut cmd = self.tmux();
        if self.zero {
            self.managed_zero()?;
            cmd.args(["new-session", "-A", "-s", "0"]);
        } else {
            cmd.args(["new-session", "-A", "-s", "starter"]);
        }
        Err(format!("attach: {}", cmd.exec()))
    }

    // Key tables belong to the entire server. On a shared socket add only
    // explicitly opted-in, unused shortcuts and guard the action at keypress.
    fn weather_keys(&self, cmd: &mut Command) -> Result<(), String> {
        for (table, key) in [("prefix", "W"), ("root", "MouseDown1StatusRight")] {
            let keys = self
                .tmux()
                .args(["list-keys", "-T", table])
                .output()
                .map_err(|e| format!("listing tmux keys: {e}"))?;
            let bindings = String::from_utf8_lossy(&keys.stdout);
            if !keys.status.success()
                || bindings.lines().any(|line| {
                    let mut fields = line.split_ascii_whitespace();
                    fields.any(|field| field == "-T")
                        && fields.next() == Some(table)
                        && fields.next() == Some(key)
                })
            {
                continue;
            }
            let toggle = concat!(
                "if-shell -F '#{e|<:#{client_width},40}' ",
                r#"{ run-shell -b '"$HOME/.local/bin/tmux-starter" --weather' } "#,
                "{ set-option -F @compact '#{?#{@compact},0,1}' }"
            );
            cmd.args([
                ";",
                "bind-key",
                "-T",
                table,
                key,
                "if-shell",
                "-F",
                "#{&&:#{==:#{session_name},0},#{==:#{@tmux-starter},1}}",
                toggle,
            ]);
        }
        Ok(())
    }

    pub fn ensure(&self) -> Result<(), String> {
        let name = if self.zero { "0" } else { "starter" };
        let mut session = format!("={name}");
        let list = self
            .tmux()
            .args(["list-windows", "-t", &session, "-F", "#I:#W"])
            .output()
            .map_err(|e| format!("cannot run tmux: {e}"))?;
        let fresh = !list.status.success();
        if self.zero {
            session = if fresh {
                self.create_zero()?
            } else {
                self.managed_zero()?
            };
        }
        let target = format!("{session}:");
        let docs = format!("{session}:1");
        let windows = String::from_utf8_lossy(&list.stdout);
        let name_at = |index: &str| {
            windows
                .lines()
                .filter_map(|line| line.split_once(':'))
                .find_map(|(i, name)| (i == index).then_some(name))
        };
        // Pausing optional windows must never terminate an existing process.
        let missing = |index: &str| {
            !(self.chat_only && matches!(index, "4" | "5")) && name_at(index).is_none()
        };
        let app_indices = ["2", "3", "4", "5"];
        let mut cmd = self.tmux();
        cmd.arg("start-server");
        if fresh && self.zero {
            cmd.args([";", "set-option", "-t", &target, "@tmux-starter", "1"]);
            cmd.args([";", "set-environment", "-t", &session, "PATH"])
                .arg(&self.path);
            scoped_options(&mut cmd, &target, false);
            cmd.args([";", "move-window", "-r", "-t", &target]);
        } else if fresh {
            cmd.args([";", "source-file", "-"]).stdin(Stdio::piped());
            cmd.args([
                ";",
                "new-session",
                "-d",
                "-s",
                name,
                "-x",
                "120",
                "-y",
                "34",
                "-n",
                "docs",
                "-c",
            ])
            .arg(&self.documents);
        } else if missing("1") {
            cmd.args([";", "new-window", "-d", "-t", &docs, "-n", "docs", "-c"])
                .arg(&self.documents);
        }

        if self.zero && self.weather_button {
            self.weather_keys(&mut cmd)?;
        }

        if missing("1") {
            if self.zero {
                scoped_options(&mut cmd, &docs, true);
            }
            cmd.args([";", "split-window", "-d", "-v", "-l", "20%", "-t", &docs, "-c"])
                .arg(&self.documents)
                .args([";", "set-hook", "-w", "-t", &docs, "window-resized",
                    "if-shell -F '#{&&:#{==:#{window_panes},2},#{==:#{window_zoomed_flag},0}}' 'resize-pane -t :.1 -y 20%'"]);
        }
        let mut claude = vec!["claude", "--model", "opus", "--settings", SANDBOX];
        if self.bypass {
            claude.push("--dangerously-skip-permissions");
        } else {
            claude.extend([
                "--permission-mode",
                "auto",
                "--allow-dangerously-skip-permissions",
            ]);
        }
        let claw_dir = if self.chat_only {
            &self.code
        } else {
            &self.documents
        };
        let mut apps: [(&str, &Path, &[&str]); 4] = [
            ("clw", claw_dir, &["openclaw", "tui"]),
            (
                "cdx",
                &self.code,
                &[
                    "codex",
                    "--model",
                    "gpt-6.3-astra",
                    "-c",
                    r#"model_reasoning_effort="medium""#,
                    "--approve-for-me",
                ],
            ),
            ("cc", &self.code, &claude),
            ("pi2", &self.documents, &["ssh", "pi2"]),
        ];
        // If the marker changed, repair alongside the surviving app without
        // launching a second copy of it or moving a live terminal.
        let codex_first = match (name_at("2"), name_at("3")) {
            (Some("cdx"), _) | (_, Some("clw")) => true,
            (Some("clw"), _) | (_, Some("cdx")) => false,
            _ => self.chat_only,
        };
        if codex_first {
            apps.swap(0, 1);
        }
        for (index, (name, dir, argv)) in app_indices.into_iter().zip(apps) {
            if missing(index) {
                // Multiple argv elements let tmux exec directly without a shell.
                let target = format!("{session}:{index}");
                cmd.args([";", "new-window", "-d", "-t", &target, "-n", name, "-c"])
                    .arg(dir)
                    .args(argv);
                if self.zero {
                    scoped_options(&mut cmd, &target, true);
                }
                cmd.args([
                    ";",
                    "set-window-option",
                    "-t",
                    &target,
                    "remain-on-exit",
                    "on",
                ]);
            }
        }
        if fresh {
            cmd.args([";", "select-window", "-t", &docs]);
        }
        // Ctrl-b c runs bare new-window, inheriting the session's Documents
        // directory. No global key-table change, even on a shared server.
        cmd.args([";", "set-hook", "-t", &target, "after-new-window[932]",
            "if-shell -F '#{&&:#{==:#{pane_start_command},},#{==:#{hook_arguments},}}' { rename-window shell ; set-option -wF @starter-web-shell '#{pane_id}' }"]);
        let mut child = cmd.spawn().map_err(|e| format!("tmux: {e}"))?;
        let sent = child
            .stdin
            .take()
            .map(|mut stdin| stdin.write_all(CONFIG.as_bytes()));
        let status = child.wait().map_err(|e| e.to_string())?;
        if !status.success() {
            return Err(format!("tmux setup failed ({status})"));
        }
        sent.transpose().map_err(|e| e.to_string())?;
        Ok(())
    }
}

// Reuse only the scoped settings from our config on a shared server. Pass
// values as separate arguments, never source commands or change key tables.
fn scoped_options(cmd: &mut Command, target: &str, window: bool) {
    for line in CONFIG.lines() {
        let Some((key, value)) = line
            .strip_prefix("set -g ")
            .or_else(|| line.strip_prefix("setw -g "))
            .and_then(|s| s.split_once(' '))
        else {
            continue;
        };
        let window_option = line.starts_with("setw ") || key.starts_with("pane-");
        if window != window_option
            || (!window
                && !matches!(
                    key,
                    "base-index"
                        | "renumber-windows"
                        | "mouse"
                        | "history-limit"
                        | "display-time"
                        | "bell-action"
                        | "@weather"
                        | "@compact"
                )
                && !key.starts_with("status")
                && !key.starts_with("message-"))
        {
            continue;
        }
        let command = if window {
            "set-window-option"
        } else {
            "set-option"
        };
        cmd.args([";", command, "-t", target, key, value.trim_matches('\'')]);
    }
}
