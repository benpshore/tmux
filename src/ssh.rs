//! Interactive SSH auto-attach for Bash and zsh login shells.

use std::env;
use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};

// The leading newline belongs to the block. Removing it restores even a file
// that originally had no final newline. A failed attach must not end a login.
const HOOK: &str = r#"
# >>> tmux-starter ssh >>>
case "$-" in
    *i*)
        if [ -n "${SSH_TTY:-}" ] && [ -t 0 ] && [ -t 1 ] &&
           [ -z "${TMUX:-}${SSH_ORIGINAL_COMMAND:-}" ] &&
           [ -z "${BASH_EXECUTION_STRING:-}${ZSH_EXECUTION_STRING:-}" ] &&
           [ "${TMUX_STARTER_SKIP:-}" != 1 ] &&
           [ -x "$HOME/.local/bin/tmux-starter" ]; then
            "$HOME/.local/bin/tmux-starter" --attach || :
        fi
        ;;
esac
# <<< tmux-starter ssh <<<
"#;

pub fn install() -> Result<(), String> {
    configure(true)
}

pub fn uninstall() -> Result<(), String> {
    configure(false)
}

fn configure(enable: bool) -> Result<(), String> {
    let home = PathBuf::from(env::var_os("HOME").ok_or("HOME is unset")?);
    let shell = PathBuf::from(env::var_os("SHELL").ok_or("SHELL is unset")?);
    let zdotdir = env::var_os("ZDOTDIR")
        .filter(|p| !p.is_empty())
        .map(PathBuf::from);
    let path = profile(&home, &shell, zdotdir.as_deref())?;
    if !path.is_absolute() {
        return Err(format!(
            "Expected an absolute login profile path, got {}",
            path.display()
        ));
    }
    update(&path, enable).map_err(|err| format!("{}: {err}", path.display()))
}

fn profile(home: &Path, shell: &Path, zdotdir: Option<&Path>) -> Result<PathBuf, String> {
    match shell.file_name().and_then(|s| s.to_str()) {
        Some("zsh") => Ok(zdotdir.unwrap_or(home).join(".zlogin")),
        Some("bash") => {
            // Creating a higher-priority file would hide the current profile.
            for name in [".bash_profile", ".bash_login", ".profile"] {
                let path = home.join(name);
                if path
                    .try_exists()
                    .map_err(|err| format!("{}: {err}", path.display()))?
                {
                    return Ok(path);
                }
            }
            Ok(home.join(".bash_profile"))
        }
        _ => Err(format!(
            "SSH auto-attach supports Bash or zsh, got {}",
            shell.display()
        )),
    }
}

fn update(path: &Path, enable: bool) -> io::Result<()> {
    let path = if path.is_symlink() {
        path.canonicalize()?
    } else {
        path.to_owned()
    };
    let mut contents = match fs::read_to_string(&path) {
        Ok(s) => s,
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            if enable {
                OpenOptions::new()
                    .write(true)
                    .create_new(true)
                    .mode(0o600)
                    .open(path)?
                    .write_all(HOOK.as_bytes())?;
            }
            return Ok(());
        }
        Err(e) => return Err(e),
    };
    let without = contents.replacen(HOOK, "", 1);
    if without.contains(">>> tmux-starter ssh") || without.contains("<<< tmux-starter ssh") {
        return Err(io::Error::other(
            "edited or duplicate tmux-starter SSH block, left unchanged",
        ));
    }
    if enable == (contents != without) {
        return Ok(());
    }
    if enable {
        contents.push_str(HOOK);
    } else {
        contents = without;
    }

    // Replace the target atomically, leaving a dotfiles symlink intact.
    let temp = path.with_file_name(format!(".tmux-starter-{}.tmp", std::process::id()));
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&temp)?;
    let result = (|| {
        file.write_all(contents.as_bytes())?;
        file.set_permissions(fs::metadata(&path)?.permissions())?;
        fs::rename(&temp, &path)
    })();
    if result.is_err() {
        let _ = fs::remove_file(temp);
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::{PermissionsExt, symlink};

    #[test]
    fn install_and_uninstall_preserve_the_active_profile() {
        let home = env::temp_dir().join(format!("tmux-starter-ssh-{}", std::process::id()));
        fs::create_dir(&home).unwrap();
        let bash = || profile(&home, Path::new("/bin/bash"), None).unwrap();
        assert_eq!(bash(), home.join(".bash_profile"));
        assert_eq!(
            profile(&home, Path::new("zsh"), Some(&home.join(".config/zsh"))).unwrap(),
            home.join(".config/zsh/.zlogin")
        );

        let source = home.join("dotfile");
        let original = "export EXAMPLE=1";
        fs::write(&source, original).unwrap();
        fs::set_permissions(&source, fs::Permissions::from_mode(0o640)).unwrap();
        let login = home.join(".profile");
        symlink(&source, &login).unwrap();
        assert_eq!(bash(), login);
        for _ in 0..2 {
            update(&login, true).unwrap();
        }
        assert!(login.is_symlink());
        assert_eq!(
            fs::read_to_string(&source).unwrap(),
            format!("{original}{HOOK}")
        );
        assert_eq!(
            fs::metadata(&source).unwrap().permissions().mode() & 0o777,
            0o640
        );
        let suffix = "\nexport AFTER=2\n";
        fs::write(&source, format!("{original}{HOOK}{suffix}")).unwrap();
        for _ in 0..2 {
            update(&login, false).unwrap();
        }
        assert_eq!(
            fs::read_to_string(&source).unwrap(),
            format!("{original}{suffix}")
        );

        fs::write(home.join(".bash_login"), "").unwrap();
        assert_eq!(bash(), home.join(".bash_login"));
        let edited = HOOK.replace("SSH_TTY", "OTHER");
        fs::write(home.join(".bash_profile"), &edited).unwrap();
        assert_eq!(bash(), home.join(".bash_profile"));
        assert!(update(&bash(), false).is_err());
        assert!(update(&bash(), true).is_err());
        assert_eq!(fs::read_to_string(bash()).unwrap(), edited);
        fs::remove_dir_all(home).unwrap();
    }
}
