//! Suggest explicit Host aliases only. OpenSSH handles the real connection and trust prompts.
use crate::{Error, error, tmux};
use axum::{Json, extract::rejection::JsonRejection, http::StatusCode};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{collections::BTreeMap, env, io, net::Ipv6Addr, path::PathBuf};
use tokio::io::AsyncReadExt;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Connect {
    host: String,
}

// Keep construction private. Only one concrete, validated argument can reach tmux.
pub struct Destination(String);

impl Destination {
    fn parse(input: &str) -> Option<Self> {
        let (user, host) = match input.split_once('@') {
            Some((user, host)) if name(user) => (Some(user), host),
            Some(_) => return None,
            None => (None, input),
        };
        let host = match host.strip_prefix('[').and_then(|s| s.strip_suffix(']')) {
            Some(ip) if ip.parse::<Ipv6Addr>().is_ok() => ip,
            _ if hostname(host) => host,
            _ => return None,
        };
        Some(Self(match user {
            Some(user) => format!("{user}@{host}"),
            None => host.to_owned(),
        }))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

fn name(value: &str) -> bool {
    value.len() <= 255
        && value
            .as_bytes()
            .first()
            .is_some_and(|b| b.is_ascii_alphanumeric() || *b == b'_')
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
}

fn hostname(host: &str) -> bool {
    name(host) || host.parse::<Ipv6Addr>().is_ok()
}

// Don't invoke ssh -G, follow Includes, evaluate Match exec, or read known_hosts.
fn aliases(config: &str) -> Vec<&str> {
    let mut hosts = BTreeMap::new();
    for line in config.lines() {
        let Some((key, rest)) = line.trim_start().split_once([' ', '\t', '=']) else {
            continue;
        };
        if !key.eq_ignore_ascii_case("Host") {
            continue;
        }
        let rest = rest.trim_start();
        let mut rest = rest.strip_prefix('=').unwrap_or(rest).trim_start();
        while !rest.is_empty() && !rest.starts_with('#') {
            let (alias, tail) = if let Some(quote @ ('"' | '\'')) = rest.chars().next() {
                let Some((token, tail)) = rest[1..].split_once(quote) else {
                    break;
                };
                if !tail.is_empty() && !tail.starts_with(char::is_whitespace) {
                    break;
                }
                (token, tail)
            } else {
                rest.split_once(char::is_whitespace).unwrap_or((rest, ""))
            };
            if hostname(alias) {
                hosts.entry(alias.to_ascii_lowercase()).or_insert(alias);
            }
            rest = tail.trim_start();
        }
    }
    hosts.into_values().collect()
}

async fn config() -> io::Result<String> {
    const MAX: u64 = 1024 * 1024;
    let home = env::var_os("HOME").ok_or_else(|| io::Error::other("Missing HOME"))?;
    let path = PathBuf::from(home).join(".ssh/config");
    let metadata = tokio::fs::metadata(&path).await?;
    if !metadata.is_file() || metadata.len() > MAX {
        return Err(io::Error::other("Invalid SSH config"));
    }
    let mut text = String::new();
    tokio::fs::File::open(path)
        .await?
        .take(MAX + 1)
        .read_to_string(&mut text)
        .await?;
    if text.len() as u64 > MAX {
        return Err(io::Error::other("Invalid SSH config"));
    }
    Ok(text)
}

pub async fn hosts() -> Result<Json<Value>, Error> {
    if !tmux::has_owner().await || tmux::panes().await?.is_empty() {
        return Err(error(
            StatusCode::SERVICE_UNAVAILABLE,
            "Workspace unavailable",
        ));
    }
    let text = match config().await {
        Ok(text) => text,
        Err(err) if err.kind() == io::ErrorKind::NotFound => String::new(),
        Err(_) => {
            return Err(error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "Unable to list SSH aliases",
            ));
        }
    };
    Ok(Json(json!({"hosts": aliases(&text)})))
}

pub async fn connect(body: Result<Json<Connect>, JsonRejection>) -> Result<Json<Value>, Error> {
    let Json(body) = body.map_err(|err| error(err.status(), "Invalid SSH request"))?;
    let destination = Destination::parse(&body.host)
        .ok_or_else(|| error(StatusCode::BAD_REQUEST, "Expected a host or user@host"))?;
    Ok(Json(
        json!({"pane":tmux::new_window(Some(destination)).await?}),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn suggestions_are_explicit_aliases_only() {
        let config = r#"
# Host ignored
Host   "office" HOME lab # ignored
    HostName private.example
    User private
    ProxyCommand ssh jump nc %h %p
    IdentityFile ~/.ssh/private
Include ignored
Match exec "echo Host something"
    HostName private.example
hOsT = 'Home' *.example !excluded skip? [abc] -invalid
Host=backup
Host "not a real alias" build
Host *
"#;
        assert_eq!(
            aliases(config),
            ["backup", "build", "HOME", "lab", "office"]
        );
    }

    #[test]
    fn accepts_only_one_literal_destination() {
        for host in [
            "pi2",
            "office-1",
            "u.name@dev.example",
            "_user@192.0.2.1",
            "user@2001:db8::1",
        ] {
            assert_eq!(Destination::parse(host).unwrap().as_str(), host);
        }
        assert_eq!(
            Destination::parse("user@[::1]").unwrap().as_str(),
            "user@::1"
        );
        for bad in [
            "",
            " ",
            "-o",
            "-v@host",
            "u@-F",
            "user@",
            "@x",
            "a@b@x",
            "h -p22",
            "host:22",
            "ssh://host",
            "a\nb",
            "a\tb",
            "*.example",
            "test;id",
            "$(cmd)",
            "a|b",
            "a'b",
            "x#{pane_id}",
            "/tmp/path",
            "foo%h",
            "foo\\bar",
            &"a".repeat(256),
        ] {
            assert!(Destination::parse(bad).is_none());
        }
        assert!(serde_json::from_str::<Connect>(r#"{"host":"ok","args":["-v"]}"#).is_err());
    }
}
