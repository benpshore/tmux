mod session;
mod ssh;
mod startup;
mod weather;

use std::env;
use std::fs::{self, File};
use std::io::{self, IsTerminal};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

const USAGE: &str = "Usage: just tmux [OPTION]

  (no option)       Install SSH auto-attach and open the workspace
  --auto-start      Also enable the per-user startup and periodic check
  --no-auto-start   Disable startup checks without closing the session
  --no-ssh          Remove the SSH hook for this login shell
  --attach          Open the workspace without installing anything
  --ensure          Create missing windows in the background
  --claude-auto     Start future cc windows in Auto mode (default)
  --claude-bypass   Start future cc windows with --dangerously-skip-permissions
  --weather         Print the device weather readout, if available
  -h, --help        Show this help

Without a terminal, the workspace stays detached. Inside tmux, no nested
client is opened. Ctrl-b d detaches. Ctrl-b R retries an exited program.";

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("tmux-starter: {err}");
            ExitCode::FAILURE
        }
    }
}

fn run() -> Result<(), String> {
    let mut args = env::args().skip(1);
    let flag = args.next().unwrap_or_default();
    if args.next().is_some() {
        return Err(USAGE.into());
    }
    match flag.as_str() {
        "-h" | "--help" => {
            println!("{USAGE}");
            return Ok(());
        }
        "--no-auto-start" => return startup::uninstall(),
        "--no-ssh" => return ssh::uninstall(),
        "" | "--auto-start" | "--ensure" | "--attach" | "--weather" | "--claude-auto"
        | "--claude-bypass" => {}
        _ => return Err(USAGE.into()),
    }

    let home = env::var_os("HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .ok_or("HOME must be an absolute path")?;
    if flag == "--weather" {
        if let Some(label) = weather::readout(&home) {
            println!("{label}");
        }
        return Ok(());
    }

    // Serialize a simultaneous login and startup check. Release before attaching.
    let state = home.join(".local/share/tmux-starter");
    let lock = lock_workspace(&state).map_err(|e| format!("{}: {e}", state.display()))?;
    let bypass = state.join("claude-bypass");
    match flag.as_str() {
        "--claude-bypass" => {
            fs::write(bypass, "").map_err(|e| e.to_string())?;
            eprintln!("New cc windows will bypass permissions. Existing sessions are unchanged.");
            return Ok(());
        }
        "--claude-auto" => {
            if bypass.exists() {
                fs::remove_file(bypass).map_err(|e| e.to_string())?;
            }
            return Ok(());
        }
        _ => {}
    }
    let workspace = session::Workspace::new(&home, bypass.exists())?;
    workspace.ensure()?;
    if flag.is_empty() || flag == "--auto-start" {
        install_binary(&home).map_err(|e| format!("installing tmux-starter: {e}"))?;
        ssh::install()?;
        if flag == "--auto-start" {
            startup::install()?;
        }
    }
    drop(lock);

    if flag != "--ensure" && io::stdin().is_terminal() && io::stdout().is_terminal() {
        if env::var_os("TMUX").is_some() {
            eprintln!("Workspace ready. Detach first to open it from outside tmux.");
        } else {
            return workspace.attach();
        }
    }
    Ok(())
}

fn lock_workspace(dir: &Path) -> io::Result<File> {
    fs::create_dir_all(dir)?;
    let file = File::options()
        .create(true)
        .truncate(false)
        .write(true)
        .open(dir.join("lock"))?;
    file.lock()?;
    Ok(file)
}

// SSH and startup must still work after the build directory is cleaned.
fn install_binary(home: &Path) -> io::Result<()> {
    let source = env::current_exe()?;
    let dir = home.join(".local/bin");
    let target = dir.join("tmux-starter");
    if source == target {
        return Ok(());
    }
    fs::create_dir_all(&dir)?;
    if target.is_symlink() {
        return Err(io::Error::other("~/.local/bin/tmux-starter is a symlink"));
    }
    let temp = dir.join(format!(".tmux-starter-{}", std::process::id()));
    let mut file = File::create_new(&temp)?;
    let result = (|| {
        let mut binary = File::open(source)?;
        io::copy(&mut binary, &mut file)?;
        file.set_permissions(binary.metadata()?.permissions())?;
        fs::rename(&temp, target)
    })();
    if result.is_err() {
        let _ = fs::remove_file(temp);
    }
    result
}
