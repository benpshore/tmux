//! A single private control client notices output across all starter windows.
//! Only rendered captures are sent to browsers, never the control stream.
use crate::tmux;
use axum::{
    extract::Path,
    response::{
        IntoResponse,
        sse::{Event, KeepAlive, Sse},
    },
};
use futures_util::stream::unfold;
use std::{
    collections::HashMap, convert::Infallible, process::Stdio, sync::LazyLock, time::Duration,
};
use tokio::{
    io::{AsyncBufReadExt, BufReader},
    process::Command,
    sync::{Mutex, broadcast, watch},
    task::JoinHandle,
    time::sleep,
};

type Changes = broadcast::Sender<Option<u32>>;
// Selection is independent of the latest rendered frame. A selection change
// must reach even subscribers whose current pane has produced no output.
static SELECTION: LazyLock<watch::Sender<()>> = LazyLock::new(|| watch::channel(()).0);
static HUB: LazyLock<Mutex<Hub>> = LazyLock::new(|| {
    Mutex::new(Hub {
        feeds: HashMap::new(),
        changes: broadcast::channel(128).0,
        observer: None,
    })
});

struct Hub {
    feeds: HashMap<String, watch::Sender<Event>>,
    changes: Changes,
    observer: Option<JoinHandle<()>>,
}

fn snapshot(text: &str) -> Event {
    Event::default().data(crate::snapshot::frame(text).to_string())
}

fn unavailable() -> Event {
    Event::default().event("unavailable").data("{}")
}

pub async fn stream(Path(id): Path<String>) -> impl IntoResponse {
    let selection = SELECTION.subscribe();
    let mut feed = subscribe(id).await;
    // Immediately send the current view, then only the latest changed view.
    // Slow clients skip intermediate frames instead of growing a queue.
    feed.mark_changed();
    let events = unfold((feed, selection), |(mut feed, mut selection)| async move {
        let event = tokio::select! {
            changed = feed.changed() => {
                changed.ok()?;
                feed.borrow_and_update().clone()
            }
            changed = selection.changed() => {
                changed.ok()?;
                Event::default().event("selection").data("{}")
            }
        };
        Some((Ok::<_, Infallible>(event), (feed, selection)))
    });
    Sse::new(events).keep_alive(KeepAlive::default().interval(Duration::from_secs(5)))
}

async fn subscribe(id: String) -> watch::Receiver<Event> {
    let mut hub = HUB.lock().await;
    let changes = hub.changes.subscribe();
    let Ok(initial) = tmux::capture(&id).await else {
        return watch::channel(unavailable()).1;
    };
    if let Some(tx) = hub.feeds.get(&id) {
        return tx.subscribe();
    }
    // The ID came from a validated pane. Its final component is the numeric tmux pane ID.
    let Some(number) = id.rsplit('.').next().and_then(|n| n.parse().ok()) else {
        return watch::channel(unavailable()).1;
    };
    let (tx, rx) = watch::channel(snapshot(&initial));
    if hub.observer.is_none() {
        hub.observer = Some(tokio::spawn(observe(hub.changes.clone())));
    }
    hub.feeds.insert(id.clone(), tx.clone());
    tokio::spawn(publish(id, number, initial, tx, changes));
    rx
}

async fn publish(
    id: String,
    number: u32,
    mut previous: String,
    tx: watch::Sender<Event>,
    mut changes: broadcast::Receiver<Option<u32>>,
) {
    loop {
        tokio::select! {
            _ = tx.closed() => {
                let mut hub = HUB.lock().await;
                if tx.receiver_count() == 0 {
                    hub.remove(&id);
                    return;
                }
                continue;
            }
            _ = wait_for_change(&mut changes, Some(number)) => {}
        }
        let Ok(text) = tmux::capture(&id).await else {
            HUB.lock().await.remove(&id);
            let _ = tx.send_replace(unavailable());
            return;
        };
        if text != previous {
            let _ = tx.send_replace(snapshot(&text));
            previous = text;
        }
    }
}

// A layout change wakes every feed. Coalesce redraws, then also check quiet
// panes every four seconds in case the control client missed a notification.
async fn wait_for_change(changes: &mut broadcast::Receiver<Option<u32>>, pane: Option<u32>) {
    let _ = tokio::time::timeout(Duration::from_secs(4), async {
        while let Ok(Some(changed)) = changes.recv().await {
            if Some(changed) == pane {
                break;
            }
        }
        sleep(Duration::from_millis(14)).await;
        *changes = changes.resubscribe();
    })
    .await;
}

impl Hub {
    fn remove(&mut self, id: &str) {
        self.feeds.remove(id);
        if self.feeds.is_empty()
            && let Some(task) = self.observer.take()
        {
            task.abort();
        }
    }
}

async fn observe(changes: Changes) {
    let mut notifications = changes.subscribe();
    let selection = async {
        let mut previous = None;
        loop {
            if let Ok(panes) = tmux::panes().await {
                let active = panes
                    .into_iter()
                    .find(|pane| pane.active)
                    .map(|pane| pane.id);
                if previous.as_ref().is_some_and(|last| last != &active) {
                    SELECTION.send_replace(());
                }
                previous = Some(active);
            }
            wait_for_change(&mut notifications, None).await;
        }
    };
    let control = async {
        loop {
            if tmux::has_owner().await {
                let _ = control_client(&changes).await;
            }
            sleep(Duration::from_secs(2)).await;
        }
    };
    tokio::join!(control, selection);
}

async fn control_client(changes: &Changes) -> std::io::Result<()> {
    // Keep stdin open without writing to it. -E preserves the existing environment.
    // A read-only client can prevent other commands from writing when it is the only client.
    // The default socket can be shared with unrelated personal sessions.
    // Check ownership inside tmux, including on a control-client restart.
    let attach = format!("attach-session -f ignore-size -E -t ={}", tmux::session());
    let mut child = Command::new("tmux")
        .args(["-u", "-N", "-L", tmux::socket(), "-f", "/dev/null", "-C"])
        .args([
            "if-shell",
            "-F",
            "-t",
            tmux::target_session(),
            tmux::owned(),
            &attach,
            "display-message -p unavailable",
        ])
        .env_remove("TMUX")
        .env_remove("TMUX_PANE")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()?;
    let mut reader = BufReader::new(child.stdout.take().unwrap());
    let mut line = Vec::new();
    while reader.read_until(b'\n', &mut line).await? != 0 {
        if let Some(change) = parse(&line) {
            let _ = changes.send(change);
        }
        line.clear();
    }
    Ok(())
}

// Only parse the notification type and pane number. Output may contain arbitrary bytes.
fn parse(line: &[u8]) -> Option<Option<u32>> {
    if let Some(rest) = line.strip_prefix(b"%output %") {
        let end = rest.iter().position(|&c| c == b' ')?;
        return Some(Some(std::str::from_utf8(&rest[..end]).ok()?.parse().ok()?));
    }
    if line.starts_with(b"%layout-change ")
        || line.starts_with(b"%session-changed ")
        || line.starts_with(b"%session-window-changed ")
        || line.starts_with(b"%window-")
    {
        return Some(None);
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn control_payloads_are_ignored() {
        assert_eq!(parse(b"%output %42 \xff%output %3 \n"), Some(Some(42)));
        assert_eq!(parse(b"%output %nope bad"), None);
        assert_eq!(parse(b"%session-changed $0 starter"), Some(None));
        assert_eq!(parse(b"%session-window-changed $0 @1"), Some(None));
        assert_eq!(parse(b"%window-pane-changed @1 %3"), Some(None));
        assert_eq!(parse(b"%layout-change @1 ..."), Some(None));
        assert_eq!(parse(b"%begin 123 45 6"), None);
    }
}
