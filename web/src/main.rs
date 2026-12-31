//! Local tmux input and readback. Only a private reverse proxy should expose it.
mod tmux;

use axum::{
    Json, Router,
    extract::{DefaultBodyLimit, Path, Request, State, rejection::JsonRejection},
    http::{HeaderMap, HeaderValue, Method, StatusCode, header},
    middleware::{self, Next},
    response::{IntoResponse, Response},
    routing::get,
};
use serde_json::{Value, json};
use std::{env, net::Ipv4Addr, path::PathBuf, sync::Arc};
use tokio::net::TcpListener;
use tower_http::services::ServeDir;

type Error = (StatusCode, Json<Value>);

fn error(code: StatusCode, message: &str) -> Error {
    (code, Json(json!({"error":message})))
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let port: u16 = env::var("TMUX_WEB_PORT")
        .unwrap_or_else(|_| "17680".into())
        .parse()?;
    let assets = env::var_os("TMUX_WEB_STATIC")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("static"));
    let hosts = origins(port, env::var("TMUX_WEB_HOST").ok().as_deref())?;
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, port)).await?;
    axum::serve(listener, app(assets, hosts)).await?;
    Ok(())
}

fn origins(port: u16, dns: Option<&str>) -> Result<Vec<String>, &'static str> {
    let mut allowed = vec![
        format!("http://localhost:{port}"),
        format!("http://127.0.0.1:{port}"),
    ];
    if let Some(dns) = dns {
        let authority = dns
            .parse::<axum::http::uri::Authority>()
            .map_err(|_| "Invalid TMUX_WEB_HOST")?;
        let host = authority.host();
        let suffix = &dns[host.len()..];
        if dns.contains('@')
            || host
                .split('.')
                .any(|s| s.is_empty() || !s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-'))
            || (!suffix.is_empty() && authority.port_u16().is_none())
        {
            return Err("Expected DNS name with optional port in TMUX_WEB_HOST");
        }
        let suffix = if suffix == ":443" { "" } else { suffix };
        allowed.push(format!("https://{host}{suffix}"));
        if let Some((label, _)) = host.split_once('.') {
            allowed.push(format!("https://{label}{suffix}"));
        }
    }
    Ok(allowed)
}

fn app(assets: PathBuf, hosts: Vec<String>) -> Router {
    Router::new()
        .route("/api/panes", get(list))
        .route("/api/pane/{id}", get(read).post(write))
        .fallback_service(ServeDir::new(assets).precompressed_gzip())
        .layer(DefaultBodyLimit::max(256 * 1024))
        .layer(middleware::from_fn_with_state(Arc::new(hosts), protect))
}

fn single<'a>(headers: &'a HeaderMap, name: &str) -> Option<&'a str> {
    let mut values = headers.get_all(name).iter();
    let value = values.next()?.to_str().ok()?;
    values.next().is_none().then_some(value)
}

fn allowed(request: &Request, origins: &[String]) -> bool {
    let headers = request.headers();
    let Some(host) = single(headers, "host") else {
        return false;
    };
    let Some(origin) = origins.iter().find(|o| {
        o.split_once("://")
            .is_some_and(|(_, authority)| authority.eq_ignore_ascii_case(host))
    }) else {
        return false;
    };
    match *request.method() {
        Method::GET | Method::HEAD => true,
        Method::POST => {
            single(headers, "origin").is_some_and(|value| value.eq_ignore_ascii_case(origin))
                && single(headers, "x-tmux-request") == Some("1")
                && single(headers, "content-type")
                    .and_then(|v| v.split(';').next())
                    .is_some_and(|v| v.trim().eq_ignore_ascii_case("application/json"))
        }
        _ => false,
    }
}

async fn protect(State(hosts): State<Arc<Vec<String>>>, request: Request, next: Next) -> Response {
    let mut response = if allowed(&request, &hosts) {
        next.run(request).await
    } else {
        error(StatusCode::FORBIDDEN, "Request denied").into_response()
    };
    let headers = response.headers_mut();
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    headers.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    headers.insert(
        header::REFERRER_POLICY,
        HeaderValue::from_static("no-referrer"),
    );
    headers.insert(
        "cross-origin-resource-policy",
        HeaderValue::from_static("same-origin"),
    );
    headers.insert(header::CONTENT_SECURITY_POLICY, HeaderValue::from_static("default-src 'none'; base-uri 'none'; object-src 'none'; form-action 'none'; frame-ancestors 'self'; frame-src 'self'; script-src 'self' 'wasm-unsafe-eval'; style-src 'self' 'unsafe-inline'; connect-src 'self'; font-src 'self'; img-src 'self' data:; worker-src 'self' blob:"));
    response
}

async fn list() -> Result<Json<Value>, Error> {
    Ok(Json(json!({"panes":tmux::panes().await?})))
}

async fn read(Path(id): Path<String>) -> Result<Json<Value>, Error> {
    Ok(Json(json!({"text":tmux::capture(&id).await?})))
}

async fn write(
    Path(id): Path<String>,
    body: Result<Json<tmux::Input>, JsonRejection>,
) -> Result<Json<Value>, Error> {
    let Json(input) = body.map_err(|e| error(e.status(), "Invalid input"))?;
    // Keep ownership of the temporary buffer until cleanup, even on client disconnect.
    tokio::spawn(async move { tmux::send(&id, input).await })
        .await
        .map_err(|_| error(StatusCode::INTERNAL_SERVER_ERROR, "Send failed"))??;
    Ok(Json(json!({"ok":true})))
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::Body;
    use tower::ServiceExt;

    fn post(host: &str, origin: &str) -> Request {
        Request::post("/api/pane/invalid")
            .header("host", host)
            .header("origin", origin)
            .header("Content-Type", "application/json; charset=utf-8")
            .header("X-Tmux-Request", "1")
            .body(Body::empty())
            .unwrap()
    }

    #[test]
    fn host_origin_and_request_header_must_all_match() {
        let hosts = origins(17680, Some("device.example.test:8443")).unwrap();
        for (host, origin) in [
            ("localhost:17680", "http://localhost:17680"),
            ("127.0.0.1:17680", "http://127.0.0.1:17680"),
            (
                "device.example.test:8443",
                "https://device.example.test:8443",
            ),
            ("device:8443", "https://device:8443"),
        ] {
            assert!(allowed(&post(host, origin), &hosts));
            for key in ["host", "origin", "content-type", "x-tmux-request"] {
                let mut request = post(host, origin);
                request.headers_mut().remove(key);
                assert!(!allowed(&request, &hosts));
                request
                    .headers_mut()
                    .append(key, HeaderValue::from_static("x"));
                request
                    .headers_mut()
                    .append(key, HeaderValue::from_static("x"));
                assert!(!allowed(&request, &hosts));
            }
        }
        for (host, origin) in [
            ("localhost:17680", "http://127.0.0.1:17680"),
            ("localhost:17680", "https://third.example"),
            (
                "device.example.test:8443",
                "http://device.example.test:8443",
            ),
            ("device.example.test:8443", "https://device:8443"),
            ("device.other.test:8443", "https://device.other.test:8443"),
            ("device.example.test", "https://device.example.test"),
        ] {
            assert!(!allowed(&post(host, origin), &hosts));
        }
        assert!(origins(17680, Some("https://example.test/path")).is_err());
    }

    #[tokio::test]
    async fn responses_are_private_including_errors() {
        let service = app(PathBuf::from("static"), origins(17680, None).unwrap());
        let mut request = post("localhost:17680", "http://localhost:17680");
        request
            .headers_mut()
            .insert("content-type", HeaderValue::from_static("text/plain"));
        let response = service.oneshot(request).await.unwrap();
        assert_eq!(response.status(), StatusCode::FORBIDDEN);
        let headers = response.headers();
        assert_eq!(headers[header::CACHE_CONTROL], "no-store");
        assert!(!headers.contains_key(header::ACCESS_CONTROL_ALLOW_ORIGIN));
        assert!(
            headers[header::CONTENT_SECURITY_POLICY]
                .to_str()
                .unwrap()
                .contains("frame-ancestors 'self'")
        );
    }
}
