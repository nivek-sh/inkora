//! Blocking HTTP with JSON bodies, cancellable while waiting.

use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

use base64::Engine;
use serde_json::Value;

use crate::{AiError, Result};

pub(crate) struct HttpResponse {
    pub status: u16,
    pub body: Value,
    /// Raw body when it is not JSON.
    pub text: String,
    pub retry_after: Option<Duration>,
}

fn agent(timeout: Duration) -> ureq::Agent {
    use ureq::tls::{RootCerts, TlsConfig, TlsProvider};
    ureq::Agent::config_builder()
        .http_status_as_error(false)
        .timeout_global(Some(timeout))
        .tls_config(
            TlsConfig::builder()
                .provider(TlsProvider::NativeTls)
                .root_certs(RootCerts::PlatformVerifier)
                .build(),
        )
        .build()
        .into()
}

pub(crate) enum Method {
    Get,
    Post,
    Delete,
}

/// Sends the request on a helper thread so `cancel` is honoured while the
/// server thinks. A cancelled request finishes in the background and is
/// discarded.
pub(crate) fn request(
    method: Method,
    url: &str,
    headers: &[(&str, String)],
    body: Option<&Value>,
    timeout: Duration,
    cancel: &AtomicBool,
) -> Result<HttpResponse> {
    let url = url.to_owned();
    let headers: Vec<(String, String)> = headers
        .iter()
        .map(|(k, v)| ((*k).to_owned(), v.clone()))
        .collect();
    let body = body.map(|b| serde_json::to_string(b).expect("JSON serializes"));
    let (tx, rx) = mpsc::channel();
    thread::spawn(move || {
        let _ = tx.send(send(method, &url, &headers, body, timeout));
    });
    let started = Instant::now();
    loop {
        match rx.recv_timeout(Duration::from_millis(100)) {
            Ok(result) => return result,
            Err(mpsc::RecvTimeoutError::Timeout) => {
                if cancel.load(Ordering::Relaxed) {
                    return Err(AiError::Cancelled);
                }
                if started.elapsed() > timeout + Duration::from_secs(5) {
                    return Err(AiError::Timeout(timeout));
                }
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                return Err(AiError::Unavailable("la petición se interrumpió".into()));
            }
        }
    }
}

fn send(
    method: Method,
    url: &str,
    headers: &[(String, String)],
    body: Option<String>,
    timeout: Duration,
) -> Result<HttpResponse> {
    let agent = agent(timeout);
    let result = match method {
        Method::Get => {
            let mut req = agent.get(url);
            for (k, v) in headers {
                req = req.header(k, v);
            }
            req.call()
        }
        Method::Delete => {
            let mut req = agent.delete(url);
            for (k, v) in headers {
                req = req.header(k, v);
            }
            req.call()
        }
        Method::Post => {
            let mut req = agent.post(url).header("content-type", "application/json");
            for (k, v) in headers {
                req = req.header(k, v);
            }
            req.send(body.unwrap_or_default())
        }
    };
    let mut response = result.map_err(|e| match e {
        ureq::Error::Timeout(_) => AiError::Timeout(timeout),
        other => AiError::Unavailable(other.to_string()),
    })?;
    let status = response.status().as_u16();
    let retry_after = response
        .headers()
        .get("retry-after")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.trim().parse::<u64>().ok())
        .map(Duration::from_secs);
    let text = response
        .body_mut()
        .with_config()
        .limit(64 * 1024 * 1024)
        .read_to_string()
        .unwrap_or_default();
    let body = serde_json::from_str(&text).unwrap_or(Value::Null);
    Ok(HttpResponse {
        status,
        body,
        text,
        retry_after,
    })
}

/// The error message an API put in its body, or the raw text.
pub(crate) fn error_message(resp: &HttpResponse) -> String {
    let b = &resp.body;
    let msg = b
        .pointer("/error/message")
        .or_else(|| b.pointer("/message"))
        .or_else(|| b.pointer("/error"))
        .and_then(Value::as_str)
        .map(str::to_owned)
        .unwrap_or_else(|| resp.text.chars().take(300).collect());
    format!("HTTP {}: {msg}", resp.status)
}

/// Maps HTTP failures to errors the pipeline understands.
pub(crate) fn status_error(resp: &HttpResponse, sign_in_hint: &str) -> AiError {
    let message = error_message(resp);
    match resp.status {
        401 | 403 => AiError::NotSignedIn(format!("{sign_in_hint} ({message})")),
        429 => AiError::UsageLimit {
            message,
            resets_at: resp.retry_after.map(|d| now_ms() + d.as_millis() as i64),
        },
        408 | 500..=599 => AiError::Unavailable(message),
        _ => AiError::Provider(message),
    }
}

pub(crate) fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

/// MIME type and base64 of an image file.
pub(crate) fn encode_image(path: &Path) -> Result<(&'static str, String)> {
    let bytes = std::fs::read(path)
        .map_err(|e| AiError::Provider(format!("no se pudo leer {}: {e}", path.display())))?;
    Ok((
        image_mime(path),
        base64::engine::general_purpose::STANDARD.encode(bytes),
    ))
}

pub(crate) fn image_mime(path: &Path) -> &'static str {
    match path
        .extension()
        .and_then(|e| e.to_str())
        .map(str::to_lowercase)
        .as_deref()
    {
        Some("png") => "image/png",
        Some("webp") => "image/webp",
        Some("gif") => "image/gif",
        _ => "image/jpeg",
    }
}

/// `file:///C:/a%20b/c.jpg` for a local path.
pub(crate) fn file_url(path: &Path) -> String {
    let p = path.to_string_lossy().replace('\\', "/");
    let mut out = String::from(if p.starts_with('/') {
        "file://"
    } else {
        "file:///"
    });
    for b in p.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' | b'/' | b':' => {
                out.push(b as char)
            }
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn file_urls_are_percent_encoded() {
        assert_eq!(
            file_url(Path::new(r"C:\Users\a b\ñ.jpg")),
            "file:///C:/Users/a%20b/%C3%B1.jpg"
        );
    }
}
