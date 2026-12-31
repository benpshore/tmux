use std::fs;
use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
use std::path::PathBuf;
use std::process::Command;
use std::time::{Duration, Instant};

const CLI: &str = env!("CARGO_BIN_EXE_tmux-starter");

struct Fixture(PathBuf);

impl Fixture {
    fn new() -> Self {
        // Keep the Unix socket path short, including on macOS.
        let root = PathBuf::from(format!("/tmp/tmux-starter-test-{}", std::process::id()));
        fs::DirBuilder::new().mode(0o700).create(&root).unwrap();
        let home = Self(root.canonicalize().unwrap());
        let bin = home.0.join("bin");
        fs::create_dir(&bin).unwrap();
        for name in ["openclaw", "codex", "claude", "ssh"] {
            let stub = bin.join(name);
            fs::write(
                &stub,
                r#"#!/bin/sh
[ -n "$TMUX_PANE" ] || exit 0
printf '%s\n' "${0##*/}" "$@" > "$HOME/$TMUX_PANE.tmp"
mv "$HOME/$TMUX_PANE.tmp" "$HOME/$TMUX_PANE"
exec sleep 60
"#,
            )
            .unwrap();
            fs::set_permissions(&stub, fs::Permissions::from_mode(0o700)).unwrap();
            // Fail before tmux could search past a stub on a noexec /tmp.
            assert!(Command::new(stub).env_clear().status().unwrap().success());
        }
        let config = home.0.join(".config/tmux-starter");
        fs::create_dir_all(&config).unwrap();
        fs::write(config.join("workdir"), "code/GitHub/test org\n").unwrap();
        home
    }

    fn command(&self, program: &str) -> Command {
        let mut cmd = Command::new(program);
        cmd.env_clear()
            .current_dir(&self.0)
            .env("HOME", &self.0)
            .env("TMUX_TMPDIR", &self.0)
            .env("SHELL", "/bin/bash")
            .env("TERM", "xterm-256color")
            .env(
                "PATH",
                format!(
                    "{}/bin:/usr/bin:/bin:/opt/homebrew/bin:/usr/local/bin",
                    self.0.display()
                ),
            );
        if program == "tmux" {
            cmd.args(["-L", "starter"]);
        }
        cmd
    }

    fn run(&self, program: &str, args: &[&str]) -> String {
        let output = self.command(program).args(args).output().unwrap();
        assert!(
            output.status.success(),
            "{program} {args:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8(output.stdout).unwrap()
    }

    fn panes(&self) -> Vec<String> {
        self.run(
            "tmux",
            &["list-panes", "-a", "-F", "#{pane_id} #{pane_pid}"],
        )
        .lines()
        .map(str::to_owned)
        .collect()
    }

    fn argv(&self, pane: &str) -> Vec<String> {
        let file = self.0.join(pane.split_once(' ').unwrap().0);
        let deadline = Instant::now() + Duration::from_secs(5);
        while !file.exists() {
            assert!(Instant::now() < deadline, "no command recorded for {pane}");
            std::thread::sleep(Duration::from_millis(10));
        }
        fs::read_to_string(file)
            .unwrap()
            .lines()
            .map(str::to_owned)
            .collect()
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = self.command("tmux").arg("kill-server").output();
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn ensure_repairs_only_missing_windows_and_applies_future_claude_modes() {
    let home = Fixture::new();
    home.run(CLI, &["--ensure"]);
    let layout = || {
        home.run(
            "tmux",
            &["list-panes", "-a", "-F", "#I:#W.#P #{pane_current_path}"],
        )
    };
    let initial = layout();
    assert_eq!(
        initial.replace(home.0.to_str().unwrap(), "~"),
        "\
1:docs.0 ~/Documents
1:docs.1 ~/Documents
2:clw.0 ~/Documents
3:cdx.0 ~/code/GitHub/test org
4:cc.0 ~/code/GitHub/test org
5:pi2.0 ~/Documents
"
    );
    let mut panes = home.panes();
    assert_eq!(home.argv(&panes[2]), ["openclaw", "tui"]);
    assert_eq!(
        home.argv(&panes[3]),
        [
            "codex",
            "--model",
            "gpt-6.3-astra",
            "-c",
            r#"model_reasoning_effort="medium""#,
            "--approve-for-me"
        ]
    );
    assert_eq!(home.argv(&panes[5]), ["ssh", "pi2"]);
    let auto = home.argv(&panes[4]);
    assert_eq!(&auto[..4], ["claude", "--model", "opus", "--settings"]);
    assert!(auto[4].contains(r#""sandbox":{"enabled":true"#));
    assert_eq!(
        &auto[5..],
        [
            "--permission-mode",
            "auto",
            "--allow-dangerously-skip-permissions"
        ]
    );

    for mode in ["--claude-bypass", "--claude-auto"] {
        home.run(CLI, &[mode]);
        home.run(CLI, &["--ensure"]);
        assert_eq!(home.panes(), panes);
        home.run("tmux", &["kill-window", "-t", "starter:4"]);
        home.run(CLI, &["--ensure"]);
        assert_eq!(layout(), initial);
        let repaired = home.panes();
        assert_ne!(repaired[4], panes[4]);
        panes[4] = repaired[4].clone();
        assert_eq!(repaired, panes);
        let cc = home.argv(&panes[4]);
        if mode == "--claude-bypass" {
            assert_eq!(&cc[..5], &auto[..5]);
            assert_eq!(&cc[5..], ["--dangerously-skip-permissions"]);
        } else {
            assert_eq!(cc, auto);
        }
    }
}
