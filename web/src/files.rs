//! Store one user-chosen file privately. Uploading never writes to a terminal.
use crate::{Error, error, tmux};
use axum::{
    Json,
    extract::{
        Multipart,
        multipart::{MultipartError, MultipartRejection},
    },
    http::StatusCode,
};
use rustix::{
    fd::OwnedFd,
    fs::{AtFlags, Mode, OFlags, mkdirat, open, openat, unlinkat},
    io::Errno,
};
use serde_json::{Value, json};
use std::{
    env, io,
    path::{Path, PathBuf},
};
use tokio::io::AsyncWriteExt;

const ROOT: &str = ".local/share/tmuxm1/uploads";
const FILE_LIMIT: usize = 64 * 1024 * 1024;
pub const BODY_LIMIT: usize = FILE_LIMIT + 64 * 1024; // multipart headers and boundary

fn home() -> io::Result<PathBuf> {
    env::var_os("HOME")
        .map(PathBuf::from)
        .filter(|dir| dir.is_absolute() && dir.to_str().is_some())
        .ok_or_else(|| io::Error::other("Expected an absolute home directory"))
}

pub fn check_static_root(assets: &Path) -> io::Result<()> {
    let uploads = home()?.canonicalize()?.join(ROOT);
    let assets = assets.canonicalize()?;
    if assets.starts_with(&uploads) || uploads.starts_with(&assets) {
        return Err(io::Error::other(
            "Static assets and private uploads must be separate",
        ));
    }
    Ok(())
}

fn filename(name: &str) -> Option<String> {
    let name = name.trim();
    if name.is_empty()
        || name.len() > 255
        || matches!(name, "." | "..")
        || name.contains(['/', '\\'])
        || name.chars().any(char::is_control)
    {
        return None;
    }
    Some(
        name.chars()
            .map(|c| {
                if c.is_alphanumeric() || matches!(c, ' ' | '.' | '-' | '_') {
                    c
                } else {
                    '_'
                }
            })
            .collect(),
    )
}

// Keep directory descriptors so neither file creation nor cleanup follows links.
struct Pending {
    uploads: OwnedFd,
    dir: OwnedFd,
    token: String,
    name: String,
    saved: bool,
}

impl Pending {
    fn create(home: &Path, name: String) -> io::Result<(Self, std::fs::File)> {
        let flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
        let mut uploads = open(home, flags, Mode::empty())?;
        for part in ROOT.split('/') {
            match mkdirat(&uploads, part, Mode::RWXU) {
                Ok(()) | Err(Errno::EXIST) => (),
                Err(e) => return Err(e.into()),
            }
            uploads = openat(&uploads, part, flags, Mode::empty())?;
        }
        let mut random = [0_u8; 16];
        getrandom::fill(&mut random).map_err(|_| io::Error::other("No system randomness"))?;
        let token = format!("{:032x}", u128::from_ne_bytes(random));
        mkdirat(&uploads, token.as_str(), Mode::RWXU)?;
        let dir = openat(&uploads, token.as_str(), flags, Mode::empty())?;
        let file = openat(
            &dir,
            name.as_str(),
            OFlags::CREATE | OFlags::EXCL | OFlags::WRONLY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            Mode::RUSR | Mode::WUSR,
        )?;
        Ok((
            Self {
                uploads,
                dir,
                token,
                name,
                saved: false,
            },
            file.into(),
        ))
    }
}

impl Drop for Pending {
    fn drop(&mut self) {
        if !self.saved {
            let _ = unlinkat(&self.dir, self.name.as_str(), AtFlags::empty());
            let _ = unlinkat(&self.uploads, self.token.as_str(), AtFlags::REMOVEDIR);
        }
    }
}

fn invalid() -> Error {
    error(StatusCode::BAD_REQUEST, "Expected one file named file")
}
fn failed(_: io::Error) -> Error {
    error(StatusCode::INTERNAL_SERVER_ERROR, "Could not store file")
}
fn malformed(err: MultipartError) -> Error {
    error(err.status(), "Malformed or oversized upload")
}

pub async fn upload(body: Result<Multipart, MultipartRejection>) -> Result<Json<Value>, Error> {
    let form = body.map_err(|_| invalid())?;
    if !tmux::has_owner().await || tmux::panes().await?.is_empty() {
        return Err(error(
            StatusCode::SERVICE_UNAVAILABLE,
            "Workspace unavailable",
        ));
    }
    save(form, &home().map_err(failed)?).await
}

async fn save(mut form: Multipart, home: &Path) -> Result<Json<Value>, Error> {
    let mut field = form
        .next_field()
        .await
        .map_err(malformed)?
        .ok_or_else(invalid)?;
    if field.name() != Some("file") {
        return Err(invalid());
    }
    let name = field.file_name().and_then(filename).ok_or_else(invalid)?;
    let (mut pending, file) = Pending::create(home, name).map_err(failed)?;
    let mut output = tokio::fs::File::from_std(file);
    let mut size = 0;
    while let Some(bytes) = field.chunk().await.map_err(malformed)? {
        size += bytes.len();
        if size > FILE_LIMIT {
            return Err(error(StatusCode::PAYLOAD_TOO_LARGE, "File exceeds 64 MiB"));
        }
        output.write_all(&bytes).await.map_err(failed)?;
    }
    drop(field);
    if form.next_field().await.map_err(malformed)?.is_some() {
        return Err(invalid());
    }
    output.flush().await.map_err(failed)?;
    let path = home.join(ROOT).join(&pending.token).join(&pending.name);
    pending.saved = true;
    Ok(Json(json!({"path":path,"name":pending.name})))
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{
        body::Body,
        extract::{FromRequest, Request},
    };
    use std::{
        fs,
        os::unix::fs::{PermissionsExt, symlink},
    };

    async fn form(names: &[&str]) -> Multipart {
        let mut body = String::new();
        for name in names {
            body.push_str(&format!("--demo\r\nContent-Disposition: form-data; name=\"file\"; filename=\"{name}\"\r\n\r\nabc\r\n"));
        }
        body.push_str("--demo--\r\n");
        let request = Request::post("/api/files")
            .header("content-type", "multipart/form-data; boundary=demo")
            .body(Body::from(body))
            .unwrap();
        Multipart::from_request(request, &()).await.unwrap()
    }

    #[tokio::test]
    async fn names_are_confined_private_and_never_overwrite() {
        let home = env::temp_dir().join(format!("upload-test-{}", getrandom::u64().unwrap()));
        fs::create_dir(&home).unwrap();
        for name in ["../outside", "folder/file", "..", ".", "bad\\name"] {
            assert!(save(form(&[name]).await, &home).await.is_err());
        }
        symlink(&home, home.join(".local")).unwrap();
        assert!(save(form(&["ok.txt"]).await, &home).await.is_err());
        fs::remove_file(home.join(".local")).unwrap();
        assert!(save(form(&["a.txt", "b.txt"]).await, &home).await.is_err());
        assert_eq!(fs::read_dir(home.join(ROOT)).unwrap().count(), 0);
        let mut paths = Vec::new();
        for _ in 0..2 {
            let Json(response) = save(form(&["A test?.txt"]).await, &home).await.unwrap();
            assert_eq!(response["name"], "A test_.txt");
            let file = PathBuf::from(response["path"].as_str().unwrap());
            assert!(file.starts_with(home.join(ROOT)));
            assert_eq!(fs::read(&file).unwrap(), b"abc");
            let mode = |path: &Path| fs::metadata(path).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode(&file), 0o600);
            assert_eq!(mode(file.parent().unwrap()), 0o700);
            paths.push(file);
        }
        assert_ne!(paths[0], paths[1]);
        fs::remove_dir_all(home).unwrap();
    }
}
