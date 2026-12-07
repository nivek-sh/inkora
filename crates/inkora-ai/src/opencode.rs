//! OpenCode 2 (OpenCode Go and the other providers OpenCode has signed in),
//! the way T3 Code's OpenCode 2 text generation drives it: Inkora starts a
//! local server (`opencode serve` with a generated password) or uses an
//! external one, and per request creates a temporary session, sends the
//! prompt, rejects every permission request as it arrives, reads the reply
//! and deletes the session.
//!
//! OpenCode 1.x (`/session` routes) is not supported: it needs OpenCode 2.

use std::io::{BufRead, BufReader};
use std::process::{Child, Stdio};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

use base64::Engine;
use serde_json::{Value, json};

use crate::http::{self, HttpResponse, Method, file_url};
use crate::process::{self, find_program, looks_like_signed_out, looks_like_usage_limit};
use crate::{
    AiError, Capabilities, ModelInfo, Provider, ProviderConfig, Request, Response, Result,
};

const USER: &str = "opencode";

struct Server {
    url: String,
    password: String,
    /// `None` for an external server.
    child: Option<Child>,
}

impl Drop for Server {
    fn drop(&mut self) {
        if let Some(child) = &mut self.child {
            process::kill_tree(child);
        }
    }
}

pub(crate) struct OpenCode {
    config: ProviderConfig,
    server: Mutex<Option<Server>>,
}

impl OpenCode {
    pub(crate) fn new(config: ProviderConfig) -> Self {
        Self {
            config,
            server: Mutex::new(None),
        }
    }

    /// The running server, starting the managed one if needed.
    fn connection(&self) -> Result<(String, String)> {
        let mut guard = self.server.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(server) = guard.as_mut() {
            let alive = server
                .child
                .as_mut()
                .is_none_or(|c| matches!(c.try_wait(), Ok(None)));
            if alive {
                return Ok((server.url.clone(), server.password.clone()));
            }
            *guard = None;
        }
        let server = match &self.config.base_url {
            Some(url) if !url.trim().is_empty() => Server {
                url: url.trim_end_matches('/').to_owned(),
                password: crate::secrets::api_key(&self.config.id).unwrap_or_default(),
                child: None,
            },
            _ => self.start_server()?,
        };
        let conn = (server.url.clone(), server.password.clone());
        *guard = Some(server);
        Ok(conn)
    }

    fn start_server(&self) -> Result<Server> {
        let program = find_program("opencode", self.config.binary.as_deref())
            .ok_or_else(|| AiError::NotInstalled("OpenCode".into()))?;
        let password = uuid::Uuid::new_v4().simple().to_string();
        let mut cmd = process::command(&program);
        cmd.args(["serve", "--hostname=127.0.0.1", "--port=0"])
            .env("OPENCODE_SERVER_PASSWORD", &password)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let mut child = cmd
            .spawn()
            .map_err(|e| AiError::Provider(format!("no se pudo iniciar OpenCode: {e}")))?;
        let (tx, rx) = mpsc::channel();
        for pipe in [
            child
                .stdout
                .take()
                .map(|p| Box::new(p) as Box<dyn std::io::Read + Send>),
            child
                .stderr
                .take()
                .map(|p| Box::new(p) as Box<dyn std::io::Read + Send>),
        ]
        .into_iter()
        .flatten()
        {
            let tx = tx.clone();
            thread::spawn(move || {
                for line in BufReader::new(pipe).lines().map_while(|l| l.ok()) {
                    if let Some(url) = listening_url(&line) {
                        let _ = tx.send(url);
                    }
                }
            });
        }
        match rx.recv_timeout(Duration::from_secs(60)) {
            Ok(url) => {
                tracing::info!(%url, "OpenCode server started");
                Ok(Server {
                    url,
                    password,
                    child: Some(child),
                })
            }
            Err(_) => {
                process::kill_tree(&mut child);
                Err(AiError::Provider(
                    "OpenCode no arrancó su servidor (se necesita OpenCode 2)".into(),
                ))
            }
        }
    }

    fn call(
        &self,
        method: Method,
        path: &str,
        body: Option<&Value>,
        cancel: &AtomicBool,
        timeout: Duration,
    ) -> Result<HttpResponse> {
        let (url, password) = self.connection()?;
        let auth = base64::engine::general_purpose::STANDARD.encode(format!("{USER}:{password}"));
        let resp = http::request(
            method,
            &format!("{url}{path}"),
            &[("authorization", format!("Basic {auth}"))],
            body,
            timeout,
            cancel,
        )?;
        if (200..300).contains(&resp.status) {
            Ok(resp)
        } else if resp.status == 404 && resp.text.trim_start().starts_with('<') {
            Err(AiError::Provider(
                "este servidor de OpenCode no tiene la API de OpenCode 2".into(),
            ))
        } else {
            Err(classify(&http::error_message(&resp)))
        }
    }

    fn model_ref(&self) -> Result<Value> {
        let model = self.config.model.as_deref().ok_or_else(|| {
            AiError::Config("elige un modelo de OpenCode en Ajustes (proveedor/modelo)".into())
        })?;
        let (provider, id) = model.split_once('/').ok_or_else(|| {
            AiError::Config(format!(
                "el modelo de OpenCode debe tener la forma proveedor/modelo: {model}"
            ))
        })?;
        let mut r = json!({"providerID": provider, "id": id});
        if let Some(effort) = &self.config.effort {
            r["variant"] = json!(effort);
        }
        Ok(r)
    }

    fn run(&self, request: &Request, cancel: &AtomicBool) -> Result<Response> {
        let short = Duration::from_secs(30);
        let never = AtomicBool::new(false);
        std::fs::create_dir_all(&request.work_dir).map_err(|e| AiError::Provider(e.to_string()))?;
        let session = self.call(
            Method::Post,
            "/api/session",
            Some(&json!({
                "title": "Inkora",
                "location": {"directory": request.work_dir},
                "model": self.model_ref()?,
                // Free models refuse denied permissions up front; ask and
                // reject each request as it arrives (as T3 Code does).
                "permissions": [{"action": "*", "resource": "*", "effect": "ask"}],
            })),
            cancel,
            short,
        )?;
        let sid = session.body["data"]["id"]
            .as_str()
            .ok_or_else(|| AiError::Provider("OpenCode no devolvió la sesión".into()))?
            .to_owned();
        let result = self.prompt_and_wait(&sid, request, cancel);
        if matches!(result, Err(AiError::Cancelled) | Err(AiError::Timeout(_))) {
            let _ = self.call(
                Method::Post,
                &format!("/api/session/{sid}/interrupt"),
                None,
                &never,
                short,
            );
        }
        let _ = self.call(
            Method::Delete,
            &format!("/api/session/{sid}"),
            None,
            &never,
            short,
        );
        result
    }

    fn prompt_and_wait(
        &self,
        sid: &str,
        request: &Request,
        cancel: &AtomicBool,
    ) -> Result<Response> {
        let short = Duration::from_secs(30);
        let files: Vec<Value> = request
            .images
            .iter()
            .filter(|p| p.is_file())
            .map(|p| {
                json!({
                    "uri": file_url(p),
                    "name": p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default(),
                })
            })
            .collect();
        let mut body = json!({"text": request.combined_prompt()});
        if !files.is_empty() {
            body["files"] = json!(files);
        }
        self.call(
            Method::Post,
            &format!("/api/session/{sid}/prompt"),
            Some(&body),
            cancel,
            short,
        )?;

        // `wait` blocks until the agent stops; meanwhile reject any permission
        // request so it never waits on a human.
        let started = Instant::now();
        let waiting = AtomicBool::new(true);
        let wait_result = thread::scope(|s| {
            let waiter = s.spawn(|| {
                let r = self.call(
                    Method::Post,
                    &format!("/api/experimental/session/{sid}/wait"),
                    None,
                    cancel,
                    request.timeout,
                );
                waiting.store(false, Ordering::Relaxed);
                r
            });
            while waiting.load(Ordering::Relaxed) {
                if cancel.load(Ordering::Relaxed) || started.elapsed() > request.timeout {
                    break;
                }
                self.reject_permissions(sid);
                thread::sleep(Duration::from_millis(500));
            }
            waiter.join().unwrap_or(Err(AiError::Cancelled))
        });
        if cancel.load(Ordering::Relaxed) {
            return Err(AiError::Cancelled);
        }
        wait_result?;

        let messages = self.call(
            Method::Get,
            &format!("/api/session/{sid}/message"),
            None,
            cancel,
            short,
        )?;
        reply_from_messages(&messages.body["data"])
    }

    fn reject_permissions(&self, sid: &str) {
        let never = AtomicBool::new(false);
        let Ok(list) = self.call(
            Method::Get,
            &format!("/api/session/{sid}/permission"),
            None,
            &never,
            Duration::from_secs(10),
        ) else {
            return;
        };
        for request in list.body["data"].as_array().into_iter().flatten() {
            if let Some(id) = request["id"].as_str() {
                tracing::info!(%sid, "rejecting an OpenCode permission request");
                let _ = self.call(
                    Method::Post,
                    &format!("/api/session/{sid}/permission/{id}/reply"),
                    Some(&json!({
                        "decision": "reject",
                        "message": "Las herramientas no están disponibles: responde solo con texto.",
                    })),
                    &never,
                    Duration::from_secs(10),
                );
            }
        }
    }
}

/// The text of the latest assistant message (the list comes newest first).
fn reply_from_messages(messages: &Value) -> Result<Response> {
    let items = messages.as_array().cloned().unwrap_or_default();
    if let Some(idle) = items.iter().find(|m| m["type"] == "idle")
        && idle["outcome"] != "succeeded"
    {
        let detail = idle
            .pointer("/error/message")
            .and_then(Value::as_str)
            .unwrap_or("la generación no terminó bien");
        return Err(classify(detail));
    }
    let assistant = items
        .iter()
        .find(|m| m["type"] == "assistant")
        .ok_or_else(|| AiError::Provider("OpenCode no respondió".into()))?;
    if let Some(error) = assistant.get("error").filter(|e| !e.is_null()) {
        let detail = error["message"]
            .as_str()
            .map(str::to_owned)
            .unwrap_or_else(|| error.to_string());
        return Err(classify(&detail));
    }
    let text: Vec<&str> = assistant["content"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|p| p["type"] == "text")
        .filter_map(|p| p["text"].as_str())
        .collect();
    let text = text.join("\n").trim().to_owned();
    if text.is_empty() {
        return Err(AiError::Provider(
            "OpenCode devolvió una respuesta vacía".into(),
        ));
    }
    let model = match (
        assistant
            .pointer("/model/providerID")
            .and_then(Value::as_str),
        assistant.pointer("/model/id").and_then(Value::as_str),
    ) {
        (Some(p), Some(m)) => Some(format!("{p}/{m}")),
        _ => None,
    };
    Ok(Response {
        text,
        structured: None,
        model,
    })
}

fn listening_url(line: &str) -> Option<String> {
    let lower = line.to_lowercase();
    let at = lower.find("listening on")?;
    let rest = line[at + "listening on".len()..].trim();
    let url = rest.split_whitespace().next()?;
    url.starts_with("http")
        .then(|| url.trim_end_matches('/').to_owned())
}

fn classify(message: &str) -> AiError {
    if looks_like_usage_limit(message) {
        AiError::UsageLimit {
            message: message.to_owned(),
            resets_at: None,
        }
    } else if looks_like_signed_out(message) {
        AiError::NotSignedIn(format!(
            "OpenCode no tiene sesión iniciada: ejecuta «opencode auth login» ({message})"
        ))
    } else {
        AiError::Provider(format!("OpenCode: {message}"))
    }
}

impl Provider for OpenCode {
    fn config(&self) -> &ProviderConfig {
        &self.config
    }

    fn capabilities(&self) -> Capabilities {
        Capabilities {
            vision: self.config.vision.unwrap_or(true),
            json_schema: false,
            local: false,
        }
    }

    fn complete(&self, request: &Request, cancel: &AtomicBool) -> Result<Response> {
        self.run(request, cancel)
    }

    fn models(&self) -> Result<Vec<ModelInfo>> {
        // A server just started fills its catalog in a few seconds and
        // answers an empty list meanwhile; T3 Code retries it too.
        let mut resp = None;
        for attempt in 0..10 {
            if attempt > 0 {
                std::thread::sleep(Duration::from_millis(1500));
            }
            let r = self.call(
                Method::Get,
                "/api/model",
                None,
                &AtomicBool::new(false),
                Duration::from_secs(30),
            )?;
            let empty = r.body["data"].as_array().is_none_or(Vec::is_empty);
            resp = Some(r);
            if !empty {
                break;
            }
        }
        let Some(resp) = resp else {
            return Ok(Vec::new());
        };
        Ok(resp.body["data"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|m| {
                let provider = m["providerID"].as_str()?;
                let id = m["id"].as_str()?;
                let vision = m
                    .pointer("/capabilities/input")
                    .and_then(Value::as_array)
                    .map(|i| i.iter().any(|x| x == "image"));
                Some(ModelInfo {
                    id: format!("{provider}/{id}"),
                    name: format!("{} ({provider})", m["name"].as_str().unwrap_or(id)),
                    vision,
                })
            })
            .collect::<Vec<_>>())
        .map(|mut models| {
            // Grouped by provider, as `opencode models` lists them.
            models.sort_by(|a, b| a.id.cmp(&b.id));
            models
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_the_listening_line() {
        assert_eq!(
            listening_url("server listening on http://127.0.0.1:47213").as_deref(),
            Some("http://127.0.0.1:47213")
        );
        assert_eq!(listening_url("starting"), None);
    }

    #[test]
    fn reads_the_assistant_reply() {
        let data = json!([
            {"type": "idle", "outcome": "succeeded"},
            {"type": "assistant", "model": {"id": "m", "providerID": "opencode-go"},
             "content": [{"type": "text", "text": "{\"ok\": true}"}]},
            {"type": "user", "text": "hola"}
        ]);
        let r = reply_from_messages(&data).unwrap();
        assert_eq!(r.text, "{\"ok\": true}");
        assert_eq!(r.model.as_deref(), Some("opencode-go/m"));
    }
}
