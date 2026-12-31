//! Per-user startup jobs. The checker exits, but the tmux server must survive it.
use std::{
    env, fs, io,
    path::Path,
    process::{Command, Stdio},
};

const LABEL: &str = "local.tmux-starter";
const TIMER: &str = "tmux-starter.timer";

pub fn install() -> Result<(), String> {
    configure(true)
}

pub fn uninstall() -> Result<(), String> {
    configure(false)
}

fn configure(install: bool) -> Result<(), String> {
    let home = env::var("HOME").map_err(|_| "HOME must be set and valid UTF-8")?;
    if !Path::new(&home).is_absolute() || home.contains(char::is_control) {
        return Err("Expected an absolute home directory without control characters".into());
    }
    match env::consts::OS {
        "macos" => launchd(&home, install),
        "linux" => {
            let config = env::var_os("XDG_CONFIG_HOME")
                .map(std::path::PathBuf::from)
                .filter(|path| path.is_absolute())
                .unwrap_or_else(|| Path::new(&home).join(".config"));
            systemd(&config.join("systemd/user"), install)
        }
        _ => Err("Auto-start requires macOS launchd or Linux systemd".into()),
    }
}

fn plist(home: &str) -> String {
    let home = home
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;");
    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!-- Managed by tmux-starter -->
<plist version="1.0">
<dict>
    <key>Label</key><string>{LABEL}</string>
    <key>ProgramArguments</key>
    <array>
        <string>{home}/.local/bin/tmux-starter</string>
        <string>--ensure</string>
    </array>
    <key>RunAtLoad</key><true/>
    <key>StartInterval</key><integer>60</integer>
    <key>AbandonProcessGroup</key><true/>
</dict>
</plist>
"#
    )
}

fn launchd(home: &str, install: bool) -> Result<(), String> {
    let path = format!("{home}/Library/LaunchAgents/{LABEL}.plist");
    let file = Path::new(&path);
    let existing = managed(file)?;
    if !existing && !install {
        return Ok(());
    }
    let uid = run("id", &["-u"])?;
    let domain = format!("gui/{uid}");
    let target = format!("{domain}/{LABEL}");
    let loaded = launchctl_print(&target)?;
    if loaded && !existing {
        return Err(format!("Refusing to replace unrelated job {target}"));
    }
    if install {
        let job = plist(home);
        if loaded && fs::read_to_string(file).is_ok_and(|current| current == job) {
            return Ok(());
        }
        write(file, &job)?;
        // An SSH-only login may have no graphical launchd domain yet.
        if !loaded && !launchctl_print(&domain)? {
            eprintln!(
                "Saved {path} for the next graphical login. No active {domain} domain found."
            );
            return Ok(());
        }
    }
    if loaded {
        run("launchctl", &["bootout", &target])?;
    }
    if install {
        run("launchctl", &["enable", &target])?;
        run("launchctl", &["bootstrap", &domain, &path])?;
    } else {
        remove(file)?;
    }
    Ok(())
}

fn launchctl_print(target: &str) -> Result<bool, String> {
    Command::new("launchctl")
        .args(["print", target])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map(|s| s.success())
        .map_err(|e| format!("launchctl print {target}: {e}"))
}

// Run the check in its own scope so exiting the oneshot doesn't terminate
// a newly spawned tmux server. The timer can still fire again a minute later.
const SERVICE_UNIT: &str = "# Managed by tmux-starter
[Unit]
Description=Ensure the tmux workspace exists

[Service]
Type=oneshot
WorkingDirectory=%h
ExecStart=systemd-run --user --scope --quiet ./.local/bin/tmux-starter --ensure
";

const TIMER_UNIT: &str = "# Managed by tmux-starter
[Unit]
Description=Check the tmux workspace on startup and every minute

[Timer]
OnStartupSec=10s
OnUnitActiveSec=60s
AccuracySec=1s

[Install]
WantedBy=timers.target
";

fn systemd(dir: &Path, install: bool) -> Result<(), String> {
    let service = dir.join("tmux-starter.service");
    let timer = dir.join(TIMER);
    let has_service = managed(&service)?;
    let has_timer = managed(&timer)?;
    if install {
        write(&service, SERVICE_UNIT)?;
        write(&timer, TIMER_UNIT)?;
        run("systemctl", &["--user", "daemon-reload"])?;
        run("systemctl", &["--user", "enable", "--now", TIMER])?;
    } else if has_service || has_timer {
        if has_timer {
            run("systemctl", &["--user", "disable", "--now", TIMER])?;
            remove(&timer)?;
        }
        if has_service {
            remove(&service)?;
        }
        run("systemctl", &["--user", "daemon-reload"])?;
    }
    Ok(())
}

fn run(program: &str, args: &[&str]) -> Result<String, String> {
    let result = Command::new(program)
        .args(args)
        .output()
        .map_err(|e| format!("{program}: {e}"))?;
    if !result.status.success() {
        return Err(format!(
            "{program} {} failed ({}): {}",
            args.join(" "),
            result.status,
            String::from_utf8_lossy(&result.stderr).trim()
        ));
    }
    Ok(String::from_utf8_lossy(&result.stdout).trim().to_owned())
}

// Never replace or remove an unrelated job with a matching name.
fn managed(path: &Path) -> Result<bool, String> {
    match fs::symlink_metadata(path) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(false),
        Err(e) => return Err(format!("{}: {e}", path.display())),
        Ok(meta) if meta.is_file() => {
            let text = fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
            if text.lines().take(2).any(|line| {
                line == "# Managed by tmux-starter" || line == "<!-- Managed by tmux-starter -->"
            }) {
                return Ok(true);
            }
        }
        _ => {}
    }
    Err(format!(
        "Refusing to modify unmanaged job {}",
        path.display()
    ))
}

fn write(path: &Path, content: &str) -> Result<(), String> {
    use std::{io::Write, os::unix::fs::OpenOptionsExt};
    let temporary = path.with_extension(format!("{}.tmp", std::process::id()));
    fs::create_dir_all(path.parent().unwrap()).map_err(|e| format!("{}: {e}", path.display()))?;
    let mut file = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&temporary)
        .map_err(|e| format!("{}: {e}", temporary.display()))?;
    file.write_all(content.as_bytes())
        .and_then(|()| fs::rename(&temporary, path))
        .map_err(|e| {
            let _ = fs::remove_file(&temporary);
            format!("{}: {e}", path.display())
        })
}

fn remove(path: &Path) -> Result<(), String> {
    fs::remove_file(path).map_err(|e| format!("{}: {e}", path.display()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn user_jobs_are_recognizable_and_safe_to_replace() {
        let dir = env::temp_dir().join(format!("tmux-starter-jobs-{}", std::process::id()));
        fs::create_dir(&dir).unwrap();
        let path = dir.join("job");
        assert!(!managed(&path).unwrap());
        fs::write(&path, "my existing job").unwrap();
        assert!(managed(&path).is_err());
        let agent = plist("/Users/A & B <C>");
        assert!(agent.contains("/Users/A &amp; B &lt;C&gt;/.local/bin/tmux-starter"));
        for job in [SERVICE_UNIT, TIMER_UNIT, &agent] {
            write(&path, job).unwrap();
            assert!(managed(&path).unwrap());
        }
        #[cfg(target_os = "macos")]
        {
            let program = Command::new("plutil")
                .args(["-extract", "ProgramArguments.0", "raw"])
                .arg(&path)
                .output()
                .unwrap();
            assert!(program.status.success());
            assert_eq!(
                String::from_utf8(program.stdout).unwrap().trim(),
                "/Users/A & B <C>/.local/bin/tmux-starter"
            );
        }
        let link = dir.join("link");
        std::os::unix::fs::symlink(&path, &link).unwrap();
        assert!(managed(&link).is_err());
        fs::remove_dir_all(dir).unwrap();
    }
}
