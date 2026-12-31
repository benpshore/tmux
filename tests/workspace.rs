use std::fs;
use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
use std::path::PathBuf;
use std::process::Command;
use std::time::{Duration, Instant};

const CLI: &str = env!("CARGO_BIN_EXE_tmux-starter");

struct Fixture(PathBuf);

impl Fixture {
    fn new(name: &str) -> Self {
        // Keep the Unix socket path short, including on macOS.
        let root = PathBuf::from(format!(
            "/tmp/tmux-starter-test-{}-{name}",
            std::process::id()
        ));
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

    fn zero(name: &str) -> Self {
        let fixture = Self::new(name);
        for marker in ["session-zero", "chat-only"] {
            fs::write(fixture.0.join(".config/tmux-starter").join(marker), "").unwrap();
        }
        fixture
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
            let socket = if self.0.join(".config/tmux-starter/session-zero").exists() {
                "default"
            } else {
                "starter"
            };
            cmd.args(["-L", socket]);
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

    fn layout(&self) -> String {
        self.run(
            "tmux",
            &["list-panes", "-a", "-F", "#I:#W.#P #{pane_current_path}"],
        )
        .replace(self.0.to_str().unwrap(), "~")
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
    let home = Fixture::new("full");
    home.run(CLI, &["--ensure"]);
    let initial = home.layout();
    assert_eq!(
        initial,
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
        assert_eq!(home.layout(), initial);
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

#[test]
fn chat_only_starts_codex_then_openclaw_in_the_code_directory() {
    let home = Fixture::new("chat");
    let marker = home.0.join(".config/tmux-starter/chat-only");
    fs::write(&marker, "").unwrap();
    home.run(CLI, &["--ensure"]);
    let chat = "\
1:docs.0 ~/Documents
1:docs.1 ~/Documents
2:cdx.0 ~/code/GitHub/test org
3:clw.0 ~/code/GitHub/test org
";
    assert_eq!(home.layout(), chat);
    let first = home.panes();
    assert_eq!(home.argv(&first[2])[0], "codex");
    assert_eq!(home.argv(&first[3]), ["openclaw", "tui"]);
    home.run(CLI, &["--ensure"]);
    assert_eq!(home.panes(), first);
    home.run("tmux", &["kill-window", "-t", "starter:3"]);
    home.run(CLI, &["--ensure"]);
    assert_eq!(home.layout(), chat);
    let repaired = home.panes();
    assert_eq!(repaired[..3], first[..3]);
    assert_ne!(repaired[3], first[3]);
    assert_eq!(home.argv(&repaired[3]), ["openclaw", "tui"]);

    // Changing the marker while an app is open must not duplicate it.
    fs::remove_file(&marker).unwrap();
    home.run("tmux", &["kill-window", "-t", "starter:2"]);
    home.run(CLI, &["--ensure"]);
    assert_eq!(
        home.layout(),
        format!("{chat}4:cc.0 ~/code/GitHub/test org\n5:pi2.0 ~/Documents\n")
    );
    let full = home.panes();
    assert_eq!(full[3], repaired[3]);
    assert_eq!(home.argv(&full[2])[0], "codex");
    fs::write(&marker, "").unwrap();
    home.run(CLI, &["--ensure"]);
    assert_eq!(home.panes(), full);
    for target in ["starter:4", "starter:5"] {
        home.run("tmux", &["kill-window", "-t", target]);
    }
    home.run(CLI, &["--ensure"]);
    assert_eq!(home.layout(), chat);
}

#[test]
fn refuses_unmanaged_zero_even_with_global_or_window_markers() {
    let home = Fixture::zero("unmanaged");
    home.run(
        "tmux",
        &[
            "new-session",
            "-d",
            "-s",
            "0",
            "-n",
            "personal",
            ";",
            "set-option",
            "-g",
            "@tmux-starter",
            "1",
            ";",
            "set-option",
            "-w",
            "@tmux-starter",
            "1",
        ],
    );
    let original = home.panes();
    for flag in ["--ensure", "--attach"] {
        let output = home.command(CLI).arg(flag).output().unwrap();
        assert!(!output.status.success());
        assert!(String::from_utf8_lossy(&output.stderr).contains("Refusing to manage session 0"));
        assert_eq!(home.panes(), original);
        assert_eq!(
            home.run(
                "tmux",
                &["show-options", "-qv", "-t", "=0:", "@tmux-starter"]
            ),
            ""
        );
    }
}

#[test]
fn manages_zero_without_touching_neighbors_or_server_settings() {
    let home = Fixture::zero("managed");
    home.run(
        "tmux",
        &[
            "new-session",
            "-d",
            "-s",
            "other",
            "-n",
            "private",
            ";",
            "set-option",
            "-g",
            "base-index",
            "7",
            ";",
            "set-option",
            "-gw",
            "pane-base-index",
            "8",
            ";",
            "bind-key",
            "c",
            "display-message",
            "unchanged",
        ],
    );
    let snapshot = || {
        [
            home.run("tmux", &["show-options", "-g"]),
            home.run("tmux", &["show-options", "-gw"]),
            home.run("tmux", &["show-options", "-s"]),
            home.run("tmux", &["list-keys"]),
            home.run(
                "tmux",
                &[
                    "list-panes",
                    "-s",
                    "-t",
                    "=other",
                    "-F",
                    "#I:#W.#P #{pane_id} #{pane_pid}",
                ],
            ),
        ]
    };
    let neighbor = snapshot();
    home.run(CLI, &["--ensure"]);
    assert_eq!(
        home.run(
            "tmux",
            &["show-options", "-v", "-t", "=0:", "@tmux-starter"]
        ),
        "1\n"
    );
    let layout = || {
        home.run(
            "tmux",
            &[
                "list-panes",
                "-s",
                "-t",
                "=0",
                "-F",
                "#I:#W.#P #{pane_current_path}",
            ],
        )
        .replace(home.0.to_str().unwrap(), "~")
    };
    let expected = "1:docs.0 ~/Documents\n1:docs.1 ~/Documents\n2:cdx.0 ~/code/GitHub/test org\n3:clw.0 ~/code/GitHub/test org\n";
    assert_eq!(layout(), expected);
    let panes = home.panes();
    home.run(CLI, &["--ensure"]);
    assert_eq!(home.panes(), panes);
    home.run("tmux", &["kill-window", "-t", "=0:2"]);
    home.run(CLI, &["--ensure"]);
    assert_eq!(layout(), expected);
    assert_eq!(snapshot(), neighbor);
}

#[test]
fn bare_new_window_tags_only_the_new_shell_on_each_socket() {
    for home in [Fixture::new("shell"), Fixture::zero("shell-zero")] {
        home.run(CLI, &["--ensure"]);
        let docs = home.0.join("Documents");
        // The stock prefix+c binding invokes bare new-window from the
        // session working directory, which is also used for new clients.
        let output = home
            .command("tmux")
            .arg("new-window")
            .current_dir(&docs)
            .output()
            .unwrap();
        assert!(output.status.success());
        let marked = home.run(
            "tmux",
            &[
                "display-message",
                "-p",
                "#W #{pane_current_path} #{==:#{pane_id},#{@starter-web-shell}}",
            ],
        );
        assert_eq!(marked, format!("shell {} 1\n", docs.display()));
        home.run("tmux", &["new-window", "-n", "personal", "sleep", "60"]);
        assert_eq!(
            home.run(
                "tmux",
                &["display-message", "-p", "#W:#{@starter-web-shell}"]
            ),
            "personal:\n"
        );
        let panes = home.panes();
        home.run(CLI, &["--ensure"]);
        assert_eq!(home.panes(), panes);
    }
}

#[test]
fn opted_in_weather_keys_leave_existing_bindings_alone() {
    let home = Fixture::zero("weather-keys");
    home.run(CLI, &["--ensure"]);
    home.run("tmux", &["bind-key", "W", "display-message", "kept"]);
    home.run(
        "tmux",
        &["unbind-key", "-q", "-T", "root", "MouseDown1StatusRight"],
    );
    fs::write(home.0.join(".config/tmux-starter/weather-button"), "").unwrap();
    home.run(CLI, &["--ensure"]);
    let keys = home.run("tmux", &["list-keys"]);
    assert!(keys.lines().any(|l| l.contains("kept")));
    let button = keys
        .lines()
        .find(|l| l.contains("MouseDown1StatusRight") && l.contains("@tmux-starter"))
        .unwrap();
    assert!(button.contains("@compact"));
    assert!(!button.contains("set-option -g"));
    home.run(CLI, &["--ensure"]);
    assert_eq!(keys, home.run("tmux", &["list-keys"]));
}
