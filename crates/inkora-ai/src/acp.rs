//! Antigravity through ACP (Agent Client Protocol: JSON-RPC 2.0, one message
//! per line over stdio), the way T3 Code's `AntigravityTextGeneration` drives
//! `agy acp`: a fresh session per request, the model picked from the ones the
//! session offers, the prompt prefixed with "use only this input, no tools",
//! every permission request refused, and a check afterwards that nothing was
//! written to the working directory.
//!
//! A small client of our own instead of the `agent-client-protocol` crate:
//! that crate is async (tokio), and this is a handful of messages.

use std::collections::BTreeSet;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{ChildStdin, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver};
use std::thread;
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use crate::http::encode_image;
use crate::process::{self, find_program, looks_like_signed_out, looks_like_usage_limit};
use crate::{
    AiError, Capabilities, ModelInfo, Provider, ProviderConfig, Request, Response, Result,
};

const PREAMBLE: &str = "Usa solo la entrada de abajo. No uses herramientas, no leas ni escribas \
archivos, no ejecutes comandos ni hagas preguntas.";

/// Folders agy creates in every workspace on start.
const AGENT_DIRS: &[&str] = &[".gemini", ".agents", ".agent"];

pub(crate) struct Antigravity {
    config: ProviderConfig,
}

impl Antigravity {
    pub(crate) fn new(config: ProviderConfig) -> Self {
        Self { config }
    }
}

/// A running `agy acp` with the JSON-RPC plumbing.
struct Session {
    child: std::process::Child,
    stdin: ChildStdin,
    lines: Receiver<Value>,
    next_id: u64,
    /// Text of `agent_message_chunk` updates, in order.
    text: String,
}

impl Session {
    fn start(program: &Path, cwd: &Path) -> Result<Self> {
        let mut cmd = process::command(program);
        cmd.arg("acp")
            .current_dir(cwd)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let mut child = cmd
            .spawn()
            .map_err(|e| AiError::Provider(format!("no se pudo iniciar Antigravity: {e}")))?;
        let stdin = child.stdin.take().expect("piped");
        let stdout = child.stdout.take().expect("piped");
        let stderr = child.stderr.take().expect("piped");
        let (tx, lines) = mpsc::channel();
        thread::spawn(move || {
            for line in BufReader::new(stdout).lines().map_while(|l| l.ok()) {
                if let Ok(v) = serde_json::from_str::<Value>(line.trim())
                    && tx.send(v).is_err()
                {
                    break;
                }
            }
        });
        thread::spawn(move || {
            for line in BufReader::new(stderr).lines().map_while(|l| l.ok()) {
                tracing::debug!(target: "agy", "{line}");
            }
        });
        Ok(Self {
            child,
            stdin,
            lines,
            next_id: 1,
            text: String::new(),
        })
    }

    fn send(&mut self, msg: &Value) -> Result<()> {
        writeln!(self.stdin, "{msg}")
            .and_then(|_| self.stdin.flush())
            .map_err(|e| AiError::Provider(format!("Antigravity cerró la conexión: {e}")))
    }

    /// Sends a request and waits for its response, answering whatever the
    /// agent asks meanwhile.
    fn request(
        &mut self,
        method: &str,
        params: Value,
        timeout: Duration,
        cancel: &AtomicBool,
    ) -> Result<Value> {
        let id = self.next_id;
        self.next_id += 1;
        self.send(&json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}))?;
        let started = Instant::now();
        let mut cancel_sent = false;
        loop {
            if cancel.load(Ordering::Relaxed) && !cancel_sent && method == "session/prompt" {
                // Ask politely; the caller kills the process anyway.
                let sid = params["sessionId"].clone();
                let _ = self.send(
                    &json!({"jsonrpc": "2.0", "method": "session/cancel", "params": {"sessionId": sid}}),
                );
                cancel_sent = true;
            }
            if cancel.load(Ordering::Relaxed) {
                return Err(AiError::Cancelled);
            }
            if started.elapsed() > timeout {
                return Err(AiError::Timeout(timeout));
            }
            let msg = match self.lines.recv_timeout(Duration::from_millis(100)) {
                Ok(m) => m,
                Err(mpsc::RecvTimeoutError::Timeout) => continue,
                Err(mpsc::RecvTimeoutError::Disconnected) => {
                    return Err(AiError::Provider(
                        "Antigravity terminó inesperadamente".into(),
                    ));
                }
            };
            if msg.get("method").is_none() && msg["id"] == json!(id) {
                if let Some(err) = msg.get("error") {
                    return Err(rpc_error(err));
                }
                return Ok(msg["result"].clone());
            }
            self.handle_incoming(&msg)?;
        }
    }

    fn handle_incoming(&mut self, msg: &Value) -> Result<()> {
        let Some(method) = msg["method"].as_str() else {
            return Ok(());
        };
        match method {
            "session/update" => {
                let update = &msg["params"]["update"];
                if update["sessionUpdate"] == "agent_message_chunk"
                    && let Some(t) = update.pointer("/content/text").and_then(Value::as_str)
                {
                    self.text.push_str(t);
                }
            }
            "session/request_permission" => {
                tracing::info!("rejecting an Antigravity permission request");
                let options = msg["params"]["options"]
                    .as_array()
                    .cloned()
                    .unwrap_or_default();
                let reject = options
                    .iter()
                    .find(|o| o["kind"].as_str().is_some_and(|k| k.starts_with("reject")))
                    .and_then(|o| o["optionId"].as_str());
                let outcome = match reject {
                    Some(id) => json!({"outcome": "selected", "optionId": id}),
                    None => json!({"outcome": "cancelled"}),
                };
                self.send(
                    &json!({"jsonrpc": "2.0", "id": msg["id"], "result": {"outcome": outcome}}),
                )?;
            }
            _ if msg.get("id").is_some() => {
                // File or terminal access: not offered.
                self.send(&json!({
                    "jsonrpc": "2.0",
                    "id": msg["id"],
                    "error": {"code": -32601, "message": "no disponible en Inkora"}
                }))?;
            }
            _ => {}
        }
        Ok(())
    }

    fn open(&mut self, cwd: &Path, cancel: &AtomicBool) -> Result<(String, Value)> {
        let short = Duration::from_secs(60);
        self.request(
            "initialize",
            json!({
                "protocolVersion": 1,
                "clientCapabilities": {
                    "fs": {"readTextFile": false, "writeTextFile": false},
                    "terminal": false
                },
                "clientInfo": {"name": "inkora", "version": env!("CARGO_PKG_VERSION")}
            }),
            short,
            cancel,
        )?;
        let session = self.request(
            "session/new",
            json!({"cwd": cwd, "mcpServers": []}),
            short,
            cancel,
        )?;
        let sid = session["sessionId"]
            .as_str()
            .ok_or_else(|| AiError::Provider("Antigravity no abrió la sesión".into()))?
            .to_owned();
        Ok((sid, session))
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        process::kill_tree(&mut self.child);
    }
}

fn rpc_error(err: &Value) -> AiError {
    let message = err["message"].as_str().unwrap_or("error").to_owned();
    let data = err.get("data").map(|d| d.to_string()).unwrap_or_default();
    let full = format!("{message} {data}");
    if err["code"] == json!(-32000) || looks_like_signed_out(&full) {
        AiError::NotSignedIn(format!(
            "Antigravity no tiene sesión iniciada: abre «agy» en una terminal e inicia sesión con Google ({message})"
        ))
    } else if looks_like_usage_limit(&full) {
        AiError::UsageLimit {
            message,
            resets_at: None,
        }
    } else {
        AiError::Provider(format!("Antigravity: {message}"))
    }
}

/// Files in `dir` (recursively) outside the folders agy creates itself.
fn written_files(dir: &Path) -> BTreeSet<PathBuf> {
    fn walk(dir: &Path, root: &Path, out: &mut BTreeSet<PathBuf>) {
        let Ok(entries) = std::fs::read_dir(dir) else {
            return;
        };
        for e in entries.flatten() {
            let path = e.path();
            let name = e.file_name();
            if path.parent() == Some(root) && AGENT_DIRS.iter().any(|d| name == *d) {
                continue;
            }
            if path.is_dir() {
                walk(&path, root, out);
            } else {
                out.insert(path);
            }
        }
    }
    let mut out = BTreeSet::new();
    walk(dir, dir, &mut out);
    out
}

impl Provider for Antigravity {
    fn config(&self) -> &ProviderConfig {
        &self.config
    }

    fn capabilities(&self) -> Capabilities {
        Capabilities {
            vision: true,
            json_schema: false,
            local: false,
        }
    }

    fn complete(&self, request: &Request, cancel: &AtomicBool) -> Result<Response> {
        let program = find_program("agy", self.config.binary.as_deref())
            .ok_or_else(|| AiError::NotInstalled("Antigravity (agy)".into()))?;
        let cwd = &request.work_dir;
        std::fs::create_dir_all(cwd).map_err(|e| AiError::Provider(e.to_string()))?;
        let before = written_files(cwd);
        let mut session = Session::start(&program, cwd)?;
        let (sid, info) = session.open(cwd, cancel)?;
        if let Some(model) = &self.config.model {
            let offered = info
                .pointer("/models/availableModels")
                .and_then(Value::as_array)
                .is_some_and(|m| m.iter().any(|x| x["modelId"] == json!(model)));
            if offered {
                session.request(
                    "session/set_model",
                    json!({"sessionId": sid, "modelId": model}),
                    Duration::from_secs(30),
                    cancel,
                )?;
            } else {
                tracing::warn!(%model, "Antigravity does not offer this model; using its default");
            }
        }
        let mut prompt = vec![json!({
            "type": "text",
            "text": format!("{PREAMBLE}\n\n{}", request.combined_prompt()),
        })];
        for image in &request.images {
            let (mime, data) = encode_image(image)?;
            prompt.push(json!({"type": "image", "mimeType": mime, "data": data}));
        }
        let result = session.request(
            "session/prompt",
            json!({"sessionId": sid, "prompt": prompt}),
            request.timeout,
            cancel,
        )?;
        let model = info
            .pointer("/models/currentModelId")
            .and_then(Value::as_str)
            .map(str::to_owned);
        let text = std::mem::take(&mut session.text);
        drop(session);

        let new_files: Vec<_> = written_files(cwd).difference(&before).cloned().collect();
        if !new_files.is_empty() {
            return Err(AiError::Provider(format!(
                "Antigravity escribió archivos durante la generación: {}",
                new_files
                    .iter()
                    .map(|p| p.display().to_string())
                    .collect::<Vec<_>>()
                    .join(", ")
            )));
        }
        match result["stopReason"].as_str() {
            Some("end_turn") | None => {}
            Some("cancelled") => return Err(AiError::Cancelled),
            Some(other) => {
                if text.trim().is_empty() {
                    return Err(AiError::Provider(format!("Antigravity se detuvo: {other}")));
                }
            }
        }
        if text.trim().is_empty() {
            return Err(AiError::Provider("Antigravity no respondió".into()));
        }
        Ok(Response {
            text,
            structured: None,
            model: self.config.model.clone().or(model),
        })
    }

    fn models(&self) -> Result<Vec<ModelInfo>> {
        let program = find_program("agy", self.config.binary.as_deref())
            .ok_or_else(|| AiError::NotInstalled("Antigravity (agy)".into()))?;
        let dir =
            std::env::temp_dir().join(format!("inkora-agy-{}", uuid::Uuid::new_v4().simple()));
        std::fs::create_dir_all(&dir).map_err(|e| AiError::Provider(e.to_string()))?;
        let models = {
            let mut session = Session::start(&program, &dir)?;
            let (_, info) = session.open(&dir, &AtomicBool::new(false))?;
            info.pointer("/models/availableModels")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(|m| {
                    Some(ModelInfo {
                        id: m["modelId"].as_str()?.to_owned(),
                        name: m["name"].as_str().unwrap_or_default().to_owned(),
                        vision: None,
                    })
                })
                .collect()
        };
        let _ = std::fs::remove_dir_all(&dir);
        Ok(models)
    }
}
