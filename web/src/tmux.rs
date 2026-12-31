use super::{Error, error, ssh};
use axum::http::StatusCode;
use serde::{Deserialize, Serialize};
use std::{
    env,
    path::PathBuf,
    process::Stdio,
    sync::{Arc, LazyLock},
    time::Duration,
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    process::Command,
    sync::{Mutex, OnceCell, Semaphore},
    time::{Instant, sleep, timeout},
};

// Full and chat-only sessions start the two chat apps in opposite orders.
// A mode change preserves existing windows. Never expose arbitrary tmux names.
const APP: &str = "#{?#{m/r:^(docs|cdx|clw|cc|pi2|ssh)$,#{window_name}},#{window_name},other}";
// Identify only shells created by this app, even if another window uses the same name.
const SHELL: &str =
    "#{&&:#{m/r:^(shell|ssh)$,#{window_name}},#{==:#{@starter-web-shell},#{pane_id}}}";
// Numeric fields only. A server restart, move, exit or respawn invalidates the target.
const ID: &str = "#{pid}.#{start_time}.#{session_created}.#{window_index}.#{pane_index}.#{?pane_dead,#{?pane_dead_time,#{pane_dead_time},0},#{pane_pid}}.#{pane_dead}.#{pane_id}";
const MAX_CAPTURE: u64 = 4 * 1024 * 1024;
static REQUESTS: Semaphore = Semaphore::const_new(8);
static WRITERS: [Mutex<()>; 64] = [const { Mutex::const_new(()) }; 64];
static CREATE: Mutex<()> = Mutex::const_new(());
static READS: Mutex<Option<(Instant, Vec<Pane>)>> = Mutex::const_new(None);
const READ_TTL: Duration = Duration::from_millis(12);

static ZERO: LazyLock<bool> = LazyLock::new(|| {
    env::var_os("HOME").is_some_and(|home| {
        PathBuf::from(home)
            .join(".config/tmux-starter/session-zero")
            .is_file()
    })
});

pub(crate) fn socket() -> &'static str {
    if *ZERO { "default" } else { "starter" }
}

pub(crate) fn session() -> &'static str {
    if *ZERO { "0" } else { "starter" }
}

pub(crate) fn target_session() -> &'static str {
    if *ZERO { "=0:" } else { "=starter:" }
}

pub(crate) fn owned() -> &'static str {
    if *ZERO {
        "#{&&:#{==:#{session_name},0},#{==:#{@tmux-starter},1}}"
    } else {
        "#{==:#{session_name},starter}"
    }
}

// A format can inherit a global option, or pick up a pane-level override.
// Require the actual session option too, then recheck ownership in tmux at use.
pub(crate) async fn has_owner() -> bool {
    !*ZERO
        || run(
            &[
                "show-options",
                "-qv",
                "-t",
                target_session(),
                "@tmux-starter",
            ],
            None,
        )
        .await
        .is_ok_and(|value| value == "1\n")
}

#[derive(Clone, Serialize)]
pub struct Pane {
    pub(crate) id: String,
    window: usize,
    name: &'static str,
    index: u32,
    dead: bool,
    pub(crate) active: bool,
    width: u32,
    height: u32,
    #[serde(skip)]
    target: String,
    #[serde(skip)]
    capture: Arc<OnceCell<String>>,
}

#[derive(Deserialize)]
#[serde(untagged, deny_unknown_fields)]
pub enum Input {
    Paste {
        text: String,
        #[serde(default)]
        enter: bool,
    },
    Key {
        key: String,
    },
}

fn changed() -> Error {
    error(StatusCode::CONFLICT, "Pane changed. Refresh the pane list.")
}
fn unavailable() -> Error {
    error(StatusCode::SERVICE_UNAVAILABLE, "Workspace unavailable")
}

async fn run(args: &[&str], stdin: Option<&[u8]>) -> Result<String, Error> {
    let _permit = REQUESTS.acquire().await.map_err(|_| unavailable())?;
    let action = async {
        let mut child = Command::new("tmux")
            .args(["-u", "-N", "-L", socket(), "-f", "/dev/null"])
            .args(args)
            .env_remove("TMUX")
            .env_remove("TMUX_PANE")
            .kill_on_drop(true)
            .stdin(if stdin.is_some() {
                Stdio::piped()
            } else {
                Stdio::null()
            })
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|_| unavailable())?;
        if let Some(data) = stdin {
            child
                .stdin
                .take()
                .unwrap()
                .write_all(data)
                .await
                .map_err(|_| unavailable())?;
        }
        let mut output = Vec::new();
        child
            .stdout
            .take()
            .unwrap()
            .take(MAX_CAPTURE + 1)
            .read_to_end(&mut output)
            .await
            .map_err(|_| unavailable())?;
        if output.len() as u64 > MAX_CAPTURE
            || !child.wait().await.map_err(|_| unavailable())?.success()
        {
            return Err(unavailable());
        }
        Ok(String::from_utf8_lossy(&output).into_owned())
    };
    timeout(Duration::from_secs(5), action)
        .await
        .map_err(|_| unavailable())?
}

fn parse(row: &str) -> Option<Pane> {
    let mut cols = row.split_ascii_whitespace();
    let raw = cols.next()?;
    let (signature, target) = raw.rsplit_once(".%")?;
    let parts: Vec<u64> = signature
        .split('.')
        .map(str::parse)
        .collect::<Result<_, _>>()
        .ok()?;
    let [_, _, _, window, index, _, dead] = parts[..] else {
        return None;
    };
    let window = usize::try_from(window).ok()?;
    let active = cols.next()? == "1";
    let width = cols.next()?.parse().ok()?;
    let height = cols.next()?.parse().ok()?;
    let name = match (window, cols.next(), cols.next()) {
        (1, _, Some("docs")) => "docs",
        (2 | 3, _, Some("cdx")) => "cdx",
        (2 | 3, _, Some("clw")) => "clw",
        (4.., Some("1"), Some("ssh")) => "ssh",
        (4.., Some("1"), Some("other")) => "shell",
        (4, _, Some("cc")) => "cc",
        (5, _, Some("pi2")) => "pi2",
        _ => return None,
    };
    if index > u64::from(window == 1) || dead > 1 {
        return None;
    }
    let target = target.parse::<u32>().ok()?;
    Some(Pane {
        id: format!("{signature}.{target}"),
        target: format!("%{target}"),
        capture: Arc::default(),
        window,
        name,
        index: index as u32,
        dead: dead == 1,
        active,
        width,
        height,
    })
}

// Filter both displayed metadata and fresh write targets, even if optional
// windows are still running. An unreadable setting never exposes extra panes.
fn chat_only(home: Option<&std::path::Path>) -> bool {
    home.is_none_or(|dir| {
        dir.join(".config/tmux-starter/chat-only")
            .try_exists()
            .unwrap_or(true)
    })
}

fn visible(mut panes: Vec<Pane>, home: Option<PathBuf>) -> Vec<Pane> {
    if chat_only(home.as_deref()) {
        panes.retain(|pane| !matches!(pane.name, "cc" | "pi2"));
    }
    panes
}

async fn fresh_panes() -> Result<Vec<Pane>, Error> {
    if !has_owner().await {
        return Ok(Vec::new());
    }
    let fmt = format!(
        "{ID} #{{&&:#{{window_active}},#{{pane_active}}}} #{{pane_width}} #{{pane_height}} {SHELL} {APP}"
    );
    let rows = run(
        &[
            "list-panes",
            "-s",
            "-t",
            target_session(),
            "-f",
            owned(),
            "-F",
            &fmt,
        ],
        None,
    )
    .await?;
    Ok(visible(
        rows.lines().filter_map(parse).collect(),
        env::var_os("HOME").map(PathBuf::from),
    ))
}

fn next_window(windows: &str, chat_only: bool) -> Result<u32, Error> {
    let first = if chat_only { 4 } else { 6 };
    let used: std::collections::HashSet<u32> =
        windows.lines().filter_map(|n| n.parse().ok()).collect();
    (first..=i32::MAX as u32)
        .find(|n| !used.contains(n))
        .ok_or_else(unavailable)
}

pub async fn new_window(destination: Option<ssh::Destination>) -> Result<Pane, Error> {
    let _lock = CREATE.lock().await;
    if !has_owner().await {
        return Err(unavailable());
    }
    // Include unrelated windows when choosing a free number. Never overwrite one.
    let windows = run(
        &[
            "list-windows",
            "-t",
            target_session(),
            "-f",
            owned(),
            "-F",
            "#{window_index}",
        ],
        None,
    )
    .await?;
    if windows.trim().is_empty() {
        return Err(unavailable());
    }
    let home = PathBuf::from(env::var_os("HOME").ok_or_else(unavailable)?);
    let index = next_window(&windows, chat_only(Some(&home)))?;
    let target = format!("{}{index}", target_session());
    let docs = home.join("Documents");
    if !docs.is_absolute() || !docs.is_dir() {
        return Err(unavailable());
    }
    // Multiple command arguments make tmux exec ssh directly. Destination's
    // character allowlist excludes all tmux quoting and expansion syntax.
    let (name, command) = match destination {
        Some(host) => ("ssh", format!(" ssh -- '{}'", host.as_str())),
        None => ("shell", String::new()),
    };
    let create = format!(
        "new-window -P -F '#{{pane_id}}' -t {target} -n {name} -c '#{{HOME}}/Documents'{command} ; set-option -wF -t {target} @starter-web-shell '#{{pane_id}}'"
    );
    let created = run(
        &[
            "if-shell",
            "-F",
            "-t",
            target_session(),
            owned(),
            &create,
            "display-message -p changed",
        ],
        None,
    )
    .await?;
    READS.lock().await.take();
    fresh_panes()
        .await?
        .into_iter()
        .find(|p| p.window == index as usize && p.target == created.trim())
        .ok_or_else(changed)
}

// Coalesce phone polls into a single tmux query and at most one capture per pane.
// Release the snapshots even if the last viewer disconnects.
pub async fn panes() -> Result<Vec<Pane>, Error> {
    let mut cache = READS.lock().await;
    if let Some((stamp, panes)) = cache.as_ref()
        && stamp.elapsed() < READ_TTL
    {
        return Ok(visible(
            panes.clone(),
            env::var_os("HOME").map(PathBuf::from),
        ));
    }
    let panes = fresh_panes().await?;
    let stamp = Instant::now();
    *cache = Some((stamp, panes.clone()));
    tokio::spawn(async move {
        sleep(READ_TTL).await;
        let mut cache = READS.lock().await;
        if cache.as_ref().is_some_and(|(current, _)| *current == stamp) {
            cache.take();
        }
    });
    Ok(panes)
}

fn lookup(panes: Vec<Pane>, id: &str) -> Result<Pane, Error> {
    panes.into_iter().find(|p| p.id == id).ok_or_else(changed)
}

impl Pane {
    // tmux itself rechecks the target before every action, including the delayed Return.
    // Only numeric fields and our own fixed names, keys and commands enter its parser.
    async fn guarded(&self, command: &str, writing: bool) -> Result<String, Error> {
        let mut actual = format!("#{{session_name}}.#{{window_name}}.{ID}.#{{window_linked}}");
        let mut expected = format!(
            "{}.{}.{}.{}.0",
            session(),
            self.name,
            self.id.rsplit_once('.').unwrap().0,
            self.target
        );
        if matches!(self.name, "shell" | "ssh") {
            actual.push('.');
            actual.push_str(SHELL);
            expected.push_str(".1");
        }
        if writing {
            actual.push_str(".#{pane_in_mode}.#{synchronize-panes}");
            expected.push_str(".0.0");
        }
        let condition = format!("#{{&&:{},#{{==:{actual},{expected}}}}}", owned());
        let text = run(
            &[
                "if-shell",
                "-F",
                "-t",
                &self.target,
                &condition,
                command,
                "display-message -p changed",
            ],
            None,
        )
        .await?;
        if text == "changed\n" {
            return Err(changed());
        }
        Ok(text)
    }
}

pub async fn capture(id: &str) -> Result<String, Error> {
    let pane = lookup(panes().await?, id)?;
    pane.capture
        .get_or_try_init(|| async {
            pane.guarded(
                &format!("capture-pane -ep -S -300 -t {}", pane.target),
                false,
            )
            .await
        })
        .await
        .cloned()
}

fn abbreviated(cwd: &std::path::Path, home: &std::path::Path) -> String {
    match cwd.strip_prefix(home) {
        Ok(rest) if rest.as_os_str().is_empty() => "~".into(),
        Ok(rest) => format!("~/{}", rest.display()),
        Err(_) => cwd.display().to_string(),
    }
}

// Resolve the directory only on request. Keep it out of listings and live frames.
pub async fn cwd(id: &str) -> Result<String, Error> {
    let pane = lookup(panes().await?, id)?;
    if pane.dead {
        return Err(changed());
    }
    let output = pane
        .guarded(
            &format!(
                "display-message -p -t {} '#{{pane_current_path}}'",
                pane.target
            ),
            false,
        )
        .await?;
    let path = PathBuf::from(output.strip_suffix('\n').unwrap_or(&output));
    let home = PathBuf::from(env::var_os("HOME").ok_or_else(unavailable)?);
    if !path.is_absolute() || !home.is_absolute() {
        return Err(unavailable());
    }
    Ok(abbreviated(&path, &home))
}

fn key_name(key: &str) -> Result<&str, Error> {
    match key {
        "Enter" | "Tab" | "Escape" | "Up" | "Down" | "Left" | "Right" => Ok(key),
        _ if matches!(key.as_bytes(), [b'C', b'-', b'a'..=b'z' | b'[']) => Ok(key),
        "Backspace" => Ok("BSpace"),
        _ => Err(error(StatusCode::BAD_REQUEST, "Unsupported key")),
    }
}

fn literal(text: &str) -> Result<String, Error> {
    if text.is_empty()
        || text.len() > 64 * 1024
        || text
            .chars()
            .any(|c| c.is_control() && !matches!(c, '\n' | '\t' | '\r'))
    {
        return Err(error(
            StatusCode::BAD_REQUEST,
            "Use 1–65536 bytes of plain text",
        ));
    }
    Ok(text.replace("\r\n", "\n").replace('\r', "\n"))
}

// The window and pane indices only choose a FIFO queue. The full identity
// is checked against fresh tmux metadata after our turn arrives.
fn queue(id: &str) -> Result<usize, Error> {
    let mut fields = id.split('.').skip(3);
    match (fields.next(), fields.next()) {
        (Some("1"), Some("0")) => Ok(0),
        (Some("1"), Some("1")) => Ok(1),
        (Some(window), Some("0")) => window
            .parse()
            .ok()
            .filter(|w| (2..=i32::MAX as usize).contains(w))
            .ok_or_else(changed),
        _ => Err(changed()),
    }
}

pub async fn send(id: &str, input: Input) -> Result<(), Error> {
    let slot = queue(id)?;
    // Bound lock storage even when native tmux clients use sparse window numbers.
    let _lock = WRITERS[slot % WRITERS.len()].lock().await;
    let pane = lookup(fresh_panes().await?, id)?;
    let result = send_to(&pane, input, slot).await;
    READS.lock().await.take();
    result
}

async fn send_to(pane: &Pane, input: Input, slot: usize) -> Result<(), Error> {
    let target = &pane.target;
    match input {
        Input::Key { key } if key == "Select" => {
            let select = format!(
                "select-window -t {}{} ; select-pane -t {target}",
                target_session(),
                pane.window
            );
            pane.guarded(&select, false).await?;
        }
        Input::Key { key } if key == "Retry" && pane.dead && pane.window != 1 => {
            pane.guarded(&format!("respawn-pane -t {target}"), true)
                .await?;
        }
        _ if pane.dead => return Err(changed()),
        Input::Key { key } => {
            let key = key_name(&key)?;
            pane.guarded(&format!("send-keys -t {target} {key}"), true)
                .await?;
        }
        Input::Paste { text, enter } => {
            let data = literal(&text)?;
            let buffer = format!("tmux-web-{}-{slot}", std::process::id());
            run(&["load-buffer", "-b", &buffer, "-"], Some(data.as_bytes())).await?;
            let paste = format!("paste-buffer -p -r -d -b {buffer} -t {target}");
            if let Err(e) = pane.guarded(&paste, true).await {
                let _ = run(&["delete-buffer", "-b", &buffer], None).await;
                return Err(e);
            }
            if enter {
                sleep(Duration::from_millis(180)).await;
                pane.guarded(&format!("send-keys -t {target} Enter"), true)
                    .await?;
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn directory_abbreviation_respects_path_boundaries() {
        use std::path::Path;
        let home = Path::new("/home/test");
        assert_eq!(abbreviated(home, home), "~");
        assert_eq!(abbreviated(Path::new("/home/test/a b"), home), "~/a b");
        assert_eq!(abbreviated(Path::new("/home/tester"), home), "/home/tester");
    }

    #[test]
    fn only_single_control_letters_and_escape_are_valid() {
        for suffix in ('a'..='z').chain(['[']) {
            let key = format!("C-{suffix}");
            assert_eq!(key_name(&key).unwrap(), key);
        }
        for bad in [
            "c-a",
            "C-A",
            "C-;",
            "C-",
            "C-ab",
            "C-[;",
            "C-a ; kill-server",
            "C-a\n",
        ] {
            assert!(key_name(bad).is_err());
        }
    }

    fn sample(window: usize, index: usize) -> Option<Pane> {
        let app = ["other", "docs", "clw", "cdx", "cc", "pi2"]
            .get(window)
            .unwrap_or(&"other");
        parse(&format!(
            "42.101.102.{window}.{index}.49.0.%11 1 70 21 0 {app}"
        ))
    }

    #[test]
    fn marked_shells_use_free_numbers_and_survive_mode_changes() {
        assert_eq!(next_window("1\n2\n3\n", true).unwrap(), 4);
        assert_eq!(next_window("1\n2\n3\n4\n6\n", true).unwrap(), 5);
        assert_eq!(next_window("1\n2\n3\n", false).unwrap(), 6);
        assert_eq!(next_window("1\n2\n3\n6\n", false).unwrap(), 7);
        for n in 4..=6 {
            let shell = parse(&format!("1.2.3.{n}.0.4.0.%{n} 0 80 20 1 other")).unwrap();
            assert_eq!(shell.name, "shell");
            assert_eq!(visible(vec![shell], None).len(), 1);
            assert!(parse(&format!("1.2.3.{n}.0.4.0.%{n} 0 80 20 0 other")).is_none());
            let ssh = parse(&format!("1.2.3.{n}.0.4.0.%{n} 0 80 20 1 ssh")).unwrap();
            assert_eq!(ssh.name, "ssh");
            assert_eq!(visible(vec![ssh], None).len(), 1);
            assert!(parse(&format!("1.2.3.{n}.0.4.0.%{n} 0 80 20 0 ssh")).is_none());
        }
    }

    #[test]
    fn chat_only_hides_running_optional_windows_and_rejects_old_ids() {
        let home = env::temp_dir().join(format!("tmux-web-chat-{}", std::process::id()));
        std::fs::create_dir(&home).unwrap();
        let config = home.join(".config/tmux-starter");
        std::fs::create_dir_all(&config).unwrap();
        let mut all: Vec<_> = (1..=5).map(|n| sample(n, 0).unwrap()).collect();
        all.push(parse("1.2.3.6.0.4.0.%6 0 80 20 1 other").unwrap());
        let list = || visible(all.clone(), Some(home.clone()));
        let names = || list().into_iter().map(|p| p.name).collect::<Vec<_>>();
        assert_eq!(names(), ["docs", "clw", "cdx", "cc", "pi2", "shell"]);
        std::fs::write(config.join("chat-only"), "").unwrap();
        assert_eq!(names(), ["docs", "clw", "cdx", "shell"]);
        assert_eq!(parse("1.2.3.2.0.4.0.%2 0 80 20 0 cdx").unwrap().name, "cdx");
        assert_eq!(parse("1.2.3.3.0.4.0.%3 0 80 20 0 clw").unwrap().name, "clw");
        assert!(parse("1.2.3.3.0.4.0.%3 0 80 20 0 other").is_none());
        for pane in &all {
            assert_eq!(
                lookup(list(), &pane.id).is_ok(),
                !matches!(pane.window, 4 | 5)
            );
        }
        std::fs::remove_dir_all(home).unwrap();
    }

    #[test]
    fn only_managed_slots_have_targets() {
        let parse_slot = sample;
        for window in 1..=5 {
            let pane = parse_slot(window, 0).unwrap();
            assert_eq!(pane.target, "%11");
            assert_eq!(
                queue(&pane.id).unwrap(),
                if window == 1 { 0 } else { window }
            );
            assert!(pane.active);
            assert_eq!(parse_slot(window, 1).is_some(), window == 1);
            assert!(parse_slot(window, 2).is_none());
        }
        assert_eq!(queue(&parse_slot(1, 1).unwrap().id).unwrap(), 1);
        assert_eq!(queue("42.101.102.6.0.49.0.11").unwrap(), 6);
        assert!(queue("42.101.102.0.0.49.0.11").is_err());
        assert!(queue("42.101.102.2.1.49.0.11").is_err());
        assert!(parse_slot(0, 0).is_none());
        assert!(parse_slot(6, 0).is_none());
        assert!(parse("42.101.102.6.0.49.0.%11 1 80 24 0").is_none());
        assert_eq!(
            parse("42.101.102.6.0.49.0.%11 1 80 24 1 other")
                .unwrap()
                .name,
            "shell"
        );
        assert!(parse("42.101.102.3.0.53.0.%5; 1 120 40").is_none());
        let alive = parse_slot(3, 0).unwrap();
        let exited = parse("42.101.102.3.0.103.1.%11 0 80 24 0 cdx").unwrap();
        let replacement = parse("42.101.102.3.0.55.0.%11 1 80 24 0 cdx").unwrap();
        assert!(exited.dead);
        assert_ne!(alive.id, exited.id);
        assert_ne!(alive.id, replacement.id);
    }

    #[test]
    fn input_is_either_plain_text_or_one_key() {
        assert_eq!(
            literal("😀 $(test)\r\nsecond").unwrap(),
            "😀 $(test)\nsecond"
        );
        for bad in ["", "\x1b[201~", "bad\x00", &"a".repeat(65537)] {
            assert!(literal(bad).is_err());
        }
        assert!(key_name("Enter ; kill-server").is_err());
        assert_eq!(key_name("Backspace").unwrap(), "BSpace");
        for bad in [
            r#"{"text":"ok","key":"Enter"}"#,
            r#"{"key":"Enter","command":"extra"}"#,
            r#"{"enter":true}"#,
            r#"{"columns":55,"rows":10}"#,
        ] {
            assert!(serde_json::from_str::<Input>(bad).is_err());
        }
    }
}
