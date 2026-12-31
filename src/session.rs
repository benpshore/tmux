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
}

impl Workspace {
    pub fn new(home: &Path, bypass: bool) -> Result<Self, String> {
        let documents = home.join("Documents");
        let setting = home.join(".config/tmux-starter/workdir");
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
        })
    }

    fn tmux(&self) -> Command {
        let mut cmd = Command::new("tmux");
        cmd.args(["-u", "-L", "starter", "-f", "/dev/null"])
            .env("PATH", &self.path)
            .env_remove("TMUX")
            .env_remove("TMUX_PANE");
        cmd
    }

    pub fn attach(&self) -> Result<(), String> {
        let err = self
            .tmux()
            .args(["new-session", "-A", "-s", "starter"])
            .exec();
        Err(format!("attach: {err}"))
    }

    pub fn ensure(&self) -> Result<(), String> {
        let list = self
            .tmux()
            .args(["list-windows", "-t", "=starter", "-F", "#I"])
            .output()
            .map_err(|e| format!("cannot run tmux: {e}"))?;
        let indices = String::from_utf8_lossy(&list.stdout);
        let missing = |index: &str| !indices.lines().any(|i| i == index);
        let fresh = !list.status.success();
        let mut cmd = self.tmux();
        if fresh {
            cmd.args([
                "start-server",
                ";",
                "source-file",
                "-",
                ";",
                "new-session",
                "-d",
                "-s",
                "starter",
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
            cmd.args(["new-window", "-d", "-t", "starter:1", "-n", "docs", "-c"])
                .arg(&self.documents);
        } else {
            if ["2", "3", "4", "5"].iter().all(|i| !missing(i)) {
                return Ok(());
            }
            cmd.arg("start-server");
        }

        if missing("1") {
            cmd.args([";", "split-window", "-d", "-v", "-l", "20%", "-t", "starter:1", "-c"])
                .arg(&self.documents)
                .args([";", "set-hook", "-w", "-t", "starter:1", "window-resized",
                    "if-shell -F '#{&&:#{==:#{window_panes},2},#{==:#{window_zoomed_flag},0}}' 'resize-pane -t starter:1.1 -y 20%'"]);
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
        let apps: [(&str, &str, &Path, &[&str]); 4] = [
            ("2", "clw", &self.documents, &["openclaw", "tui"]),
            (
                "3",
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
            ("4", "cc", &self.code, &claude),
            ("5", "pi2", &self.documents, &["ssh", "pi2"]),
        ];
        for (index, name, dir, argv) in apps {
            if missing(index) {
                // Multiple argv elements let tmux exec directly without a shell.
                let target = format!("starter:{index}");
                cmd.args([";", "new-window", "-d", "-t", &target, "-n", name, "-c"])
                    .arg(dir)
                    .args(argv)
                    .args([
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
            cmd.args([";", "select-window", "-t", "starter:1"]);
            cmd.stdin(Stdio::piped());
        }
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
