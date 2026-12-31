//! List names and directory flags only. Paths stay out of URLs and error messages.
use crate::{Error, error, tmux};
use axum::{Json, extract::rejection::JsonRejection, http::StatusCode};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    env, fs, io,
    path::{Path, PathBuf},
    sync::{Arc, LazyLock, Weak},
    time::Duration,
};
use tokio::{
    sync::{Mutex, Semaphore},
    time::timeout,
};

const PAGE: usize = 200;
static SCANS: Semaphore = Semaphore::const_new(4);
type Gates = HashMap<PathBuf, Weak<Mutex<()>>>;
static DIRECTORIES: LazyLock<Mutex<Gates>> = LazyLock::new(Mutex::default);

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Browse {
    path: String,
    #[serde(default)]
    hidden: bool,
    #[serde(default)]
    offset: usize,
    query: Option<String>,
}

#[derive(Serialize)]
struct Entry {
    name: String,
    dir: bool,
}

pub async fn browse(body: Result<Json<Browse>, JsonRejection>) -> Result<Json<Value>, Error> {
    let Json(options) = body.map_err(|err| error(err.status(), "Invalid browse request"))?;
    bounded(Duration::from_secs(5), async {
        if !tmux::has_owner().await || tmux::panes().await?.is_empty() {
            return Err(error(
                StatusCode::SERVICE_UNAVAILABLE,
                "Workspace unavailable",
            ));
        }
        let home = env::var_os("HOME").ok_or_else(unavailable)?;
        list(Path::new(&home), options).await
    })
    .await
}

async fn bounded<T>(
    limit: Duration,
    job: impl Future<Output = Result<T, Error>>,
) -> Result<T, Error> {
    timeout(limit, job)
        .await
        .map_err(|_| error(StatusCode::GATEWAY_TIMEOUT, "Folder access timed out"))?
}

// A permission prompt can block the OS call beyond the HTTP deadline. Keep
// both guards in the worker, so retries queue without consuming another slot.
async fn scan<T: Send + 'static>(
    path: PathBuf,
    work: impl FnOnce(&Path) -> Result<T, Error> + Send + 'static,
) -> Result<T, Error> {
    let gate = {
        let mut dirs = DIRECTORIES.lock().await;
        dirs.retain(|_, gate| gate.strong_count() != 0);
        let gate = dirs.get(&path).and_then(Weak::upgrade).unwrap_or_default();
        dirs.insert(path.clone(), Arc::downgrade(&gate));
        gate
    };
    let guard = gate.lock_owned().await;
    let permit = SCANS.acquire().await.map_err(|_| unavailable())?;
    tokio::task::spawn_blocking(move || {
        let _guards = (guard, permit);
        work(&path)
    })
    .await
    .map_err(|_| unavailable())?
}

fn unavailable() -> Error {
    error(StatusCode::INTERNAL_SERVER_ERROR, "Cannot list folder")
}

fn invalid() -> Error {
    error(StatusCode::BAD_REQUEST, "Invalid folder path")
}

fn failed(err: io::Error) -> Error {
    match err.kind() {
        io::ErrorKind::PermissionDenied => error(StatusCode::FORBIDDEN, "Folder access denied"),
        io::ErrorKind::NotFound => error(StatusCode::NOT_FOUND, "Folder not found"),
        io::ErrorKind::NotADirectory | io::ErrorKind::InvalidInput => invalid(),
        _ => unavailable(),
    }
}

async fn list(home: &Path, options: Browse) -> Result<Json<Value>, Error> {
    let path = Path::new(&options.path);
    let path = match path.strip_prefix("~") {
        Ok(rest) => home.join(rest),
        Err(_) => path.to_owned(),
    };
    if !path.is_absolute() || options.path.contains(char::is_control) {
        return Err(invalid());
    }
    // Resolve under a guard too. Symlink aliases then share the real folder's gate.
    let path = scan(path, |p| p.canonicalize().map_err(failed)).await?;
    if path.to_str().is_none_or(|s| s.contains(char::is_control)) {
        return Err(invalid());
    }

    scan(path, move |path| entries(path, options)).await
}

fn entries(path: &Path, options: Browse) -> Result<Json<Value>, Error> {
    let query = options.query.unwrap_or_default().to_lowercase();
    let mut matches = Vec::new();
    for child in fs::read_dir(path).map_err(failed)? {
        let child = child.map_err(failed)?;
        let Ok(name) = child.file_name().into_string() else {
            continue;
        };
        if (!options.hidden && name.starts_with('.')) || name.contains(char::is_control) {
            continue;
        }
        let folded = name.to_lowercase();
        if !folded.contains(&query) {
            continue;
        }
        let dir = child
            .file_type()
            .is_ok_and(|kind| kind.is_dir() || (kind.is_symlink() && child.path().is_dir()));
        matches.push((!dir, folded, name));
    }
    matches.sort_unstable();
    let truncated = matches.len() > options.offset.saturating_add(PAGE);
    let entries: Vec<_> = matches
        .into_iter()
        .skip(options.offset)
        .take(PAGE)
        .map(|(file, _, name)| Entry { name, dir: !file })
        .collect();
    Ok(Json(json!({
        "path": path, "parent": path.parent(), "entries": entries, "truncated": truncated
    })))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::symlink;

    fn options(body: Value) -> Browse {
        serde_json::from_value(body).unwrap()
    }

    #[tokio::test]
    async fn resolves_links_and_lists_only_names_and_directory_flags() {
        let home = env::temp_dir().join(format!("browse-test-{}", getrandom::u64().unwrap()));
        fs::create_dir(&home).unwrap();
        let dir = home.join("Work folder");
        fs::create_dir(&dir).unwrap();
        symlink(&dir, home.join("link")).unwrap();
        for name in ["a.txt", "Bad\nName", ".hidden"] {
            fs::write(home.join(name), "private fixture").unwrap();
        }
        let Json(data) = list(&home, options(json!({"path":"~"}))).await.unwrap();
        assert_eq!(
            data["entries"],
            json!([
                {"name":"link","dir":true},
                {"name":"Work folder","dir":true},
                {"name":"a.txt","dir":false}
            ])
        );
        let Json(data) = list(&home, options(json!({"path":home,"hidden":true})))
            .await
            .unwrap();
        assert_eq!(data["entries"][2]["name"], ".hidden");
        assert_eq!(data["entries"].as_array().unwrap().len(), 4);
        let Json(data) = list(&home, options(json!({"path":"~/link"})))
            .await
            .unwrap();
        assert_eq!(data["path"], json!(dir.canonicalize().unwrap()));
        assert_eq!(data["parent"], json!(home.canonicalize().unwrap()));
        for path in ["relative", "~other", "~/a.txt", "~/Bad\nName"] {
            assert_eq!(
                list(&home, options(json!({"path":path})))
                    .await
                    .unwrap_err()
                    .0,
                StatusCode::BAD_REQUEST
            );
        }
        assert_eq!(
            list(&home, options(json!({"path":"~/missing"})))
                .await
                .unwrap_err()
                .0,
            StatusCode::NOT_FOUND
        );
        assert_eq!(
            failed(io::ErrorKind::PermissionDenied.into()).0,
            StatusCode::FORBIDDEN
        );
        fs::remove_dir_all(home).unwrap();
    }

    #[tokio::test]
    async fn filters_before_paging_and_handles_past_end_offsets() {
        let home = env::temp_dir().join(format!("browse-test-{}", getrandom::u64().unwrap()));
        fs::create_dir(&home).unwrap();
        fs::create_dir(home.join("aaa")).unwrap();
        for n in 0..=PAGE {
            fs::create_dir(home.join(format!("Demo {n:03}"))).unwrap();
        }
        let page = async |offset| {
            list(
                &home,
                options(json!({"path":"~", "query":"EMo", "offset":offset})),
            )
            .await
            .unwrap()
            .0
        };
        let first = page(0).await;
        assert_eq!(first["truncated"], true);
        assert_eq!(first["entries"].as_array().unwrap().len(), PAGE);
        assert_eq!(first["entries"][0]["name"], "Demo 000");
        let last = page(PAGE).await;
        assert_eq!(last["truncated"], false);
        assert_eq!(last["entries"], json!([{"name":"Demo 200","dir":true}]));
        assert_eq!(page(usize::MAX).await["entries"], json!([]));
        fs::remove_dir_all(home).unwrap();
    }

    #[tokio::test]
    async fn timed_out_scan_blocks_only_its_folder_until_the_worker_finishes() {
        let home = env::temp_dir().join(format!("browse-test-{}", getrandom::u64().unwrap()));
        fs::create_dir(&home).unwrap();
        let folder = home.join("blocked");
        fs::create_dir(&folder).unwrap();
        symlink(&folder, home.join("alias")).unwrap();

        // Hold the blocking thread as if the OS were waiting on permission.
        let (release, wait) = std::sync::mpsc::channel();
        let (ready, entered) = tokio::sync::oneshot::channel();
        let first = scan(folder.canonicalize().unwrap(), move |_| {
            let _ = ready.send(());
            let _ = wait.recv_timeout(Duration::from_secs(5));
            Ok(())
        });
        let limit = Duration::from_millis(100);
        let timed = tokio::spawn(bounded(limit, first));
        entered.await.unwrap();
        assert_eq!(
            timed.await.unwrap().unwrap_err().0,
            StatusCode::GATEWAY_TIMEOUT
        );
        let blocked = || list(&home, options(json!({"path":"~/alias"})));
        assert_eq!(
            bounded(limit, blocked()).await.unwrap_err().0,
            StatusCode::GATEWAY_TIMEOUT
        );
        let other = list(&home, options(json!({"path":"~"})));
        assert!(bounded(Duration::from_secs(1), other).await.is_ok());
        release.send(()).unwrap();
        assert!(bounded(Duration::from_secs(1), blocked()).await.is_ok());
        fs::remove_dir_all(home).unwrap();
    }
}
