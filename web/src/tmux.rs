use super::{Error, error};
use axum::http::StatusCode;
use serde::{Deserialize, Serialize};
use std::{process::Stdio, sync::Arc, time::Duration};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    process::Command,
    sync::{Mutex, OnceCell, Semaphore},
    time::{Instant, sleep, timeout},
};

const WINDOWS: [&str; 5] = ["docs", "clw", "cdx", "cc", "pi2"];
// Numeric fields only. A server restart, move, exit or respawn invalidates the target.
const ID: &str = "#{pid}.#{start_time}.#{session_created}.#{window_index}.#{pane_index}.#{?pane_dead,#{?pane_dead_time,#{pane_dead_time},0},#{pane_pid}}.#{pane_dead}.#{pane_id}";
const MAX_CAPTURE: u64 = 4 * 1024 * 1024;
static REQUESTS: Semaphore = Semaphore::const_new(8);
static WRITERS: [Mutex<()>; 6] = [const { Mutex::const_new(()) }; 6];
static READS: Mutex<Option<(Instant, Vec<Pane>)>> = Mutex::const_new(None);
const READ_TTL: Duration = Duration::from_millis(100);

#[derive(Clone, Serialize)]
pub struct Pane {
    id: String,
    window: usize,
    name: &'static str,
    index: u32,
    dead: bool,
    active: bool,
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
            .args(["-u", "-L", "starter", "-f", "/dev/null"])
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
    let name = *WINDOWS.get(window.checked_sub(1)?)?;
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
        active: cols.next()? == "1",
        width: cols.next()?.parse().ok()?,
        height: cols.next()?.parse().ok()?,
    })
}

async fn fresh_panes() -> Result<Vec<Pane>, Error> {
    let fmt = format!(
        "{ID} #{{&&:#{{window_active}},#{{pane_active}}}} #{{pane_width}} #{{pane_height}}"
    );
    let rows = run(&["list-panes", "-s", "-t", "=starter", "-F", &fmt], None).await?;
    Ok(rows.lines().filter_map(parse).collect())
}

// Coalesce phone polls into a single tmux query and at most one capture per pane.
// Release the snapshots even if the last viewer disconnects.
pub async fn panes() -> Result<Vec<Pane>, Error> {
    let mut cache = READS.lock().await;
    if let Some((stamp, panes)) = cache.as_ref()
        && stamp.elapsed() < READ_TTL
    {
        return Ok(panes.clone());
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
            "starter.{}.{}.{}.0",
            self.name,
            self.id.rsplit_once('.').unwrap().0,
            self.target
        );
        if writing {
            actual.push_str(".#{pane_in_mode}.#{synchronize-panes}");
            expected.push_str(".0.0");
        }
        let condition = format!("#{{==:{actual},{expected}}}");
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
                &format!("capture-pane -p -S -300 -t {}", pane.target),
                false,
            )
            .await
        })
        .await
        .cloned()
}

fn key_name(key: &str) -> Result<&str, Error> {
    match key {
        "C-c" | "Enter" | "Tab" | "Escape" | "Up" | "Down" | "Left" | "Right" => Ok(key),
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
            .filter(|w| (2..=5).contains(w))
            .ok_or_else(changed),
        _ => Err(changed()),
    }
}

pub async fn send(id: &str, input: Input) -> Result<(), Error> {
    let slot = queue(id)?;
    let _lock = WRITERS[slot].lock().await;
    let pane = lookup(fresh_panes().await?, id)?;
    let result = send_to(&pane, input, slot).await;
    READS.lock().await.take();
    result
}

async fn send_to(pane: &Pane, input: Input, slot: usize) -> Result<(), Error> {
    let target = &pane.target;
    match input {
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
            let paste = format!("paste-buffer -p -d -b {buffer} -t {target}");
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
    fn only_managed_slots_have_targets() {
        let parse_slot =
            |window, index| parse(&format!("42.101.102.{window}.{index}.49.0.%11 1 70 21"));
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
        assert!(queue("42.101.102.6.0.49.0.11").is_err());
        assert!(queue("42.101.102.2.1.49.0.11").is_err());
        assert!(parse_slot(0, 0).is_none());
        assert!(parse_slot(6, 0).is_none());
        assert!(parse("42.101.102.3.0.53.0.%5; 1 120 40").is_none());
        let alive = parse_slot(3, 0).unwrap();
        let exited = parse("42.101.102.3.0.103.1.%11 0 80 24").unwrap();
        let replacement = parse("42.101.102.3.0.55.0.%11 1 80 24").unwrap();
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
        ] {
            assert!(serde_json::from_str::<Input>(bad).is_err());
        }
    }
}
