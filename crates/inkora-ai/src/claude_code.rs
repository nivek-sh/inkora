//! Claude Code with the user's Claude subscription, the way T3 Code's
//! `ClaudeTextGeneration` drives it: `claude -p`, no tools, no slash
//! commands, no MCP servers, no saved session, structured output through
//! `--json-schema`.
//!
//! `--bare` is never used: it ignores the subscription sign-in and requires
//! `ANTHROPIC_API_KEY`. `--setting-sources ""` keeps the user's personal
//! settings (hooks, permissions) out of the run, and `--system-prompt`
//! replaces Claude Code's coding prompt with Inkora's instructions.

use std::collections::HashSet;
use std::sync::Mutex;
use std::sync::atomic::AtomicBool;

use serde_json::{Value, json};

use crate::http::encode_image;
use crate::process::{self, find_program, looks_like_signed_out, looks_like_usage_limit};
use crate::{
    AiError, Capabilities, ModelInfo, Provider, ProviderConfig, Request, Response, Result,
};

pub(crate) struct ClaudeCode {
    config: ProviderConfig,
    /// Models that rejected images; later requests go without them (as T3).
    text_only: Mutex<HashSet<String>>,
}

impl ClaudeCode {
    pub(crate) fn new(config: ProviderConfig) -> Self {
        Self {
            config,
            text_only: Mutex::new(HashSet::new()),
        }
    }

    fn model_key(&self) -> String {
        self.config.model.clone().unwrap_or_default()
    }

    fn run(&self, request: &Request, with_images: bool, cancel: &AtomicBool) -> Result<Response> {
        let program = find_program("claude", self.config.binary.as_deref())
            .ok_or_else(|| AiError::NotInstalled("Claude Code".into()))?;
        std::fs::create_dir_all(&request.work_dir).map_err(|e| AiError::Provider(e.to_string()))?;
        let stream = with_images && !request.images.is_empty();
        let mut cmd = process::command(&program);
        cmd.current_dir(&request.work_dir).arg("-p");
        if stream {
            cmd.args([
                "--input-format",
                "stream-json",
                "--output-format",
                "stream-json",
                "--verbose",
            ]);
        } else {
            cmd.args(["--output-format", "json"]);
        }
        if let Some(schema) = &request.schema {
            cmd.arg("--json-schema").arg(schema.schema.to_string());
        }
        if let Some(model) = &self.config.model {
            cmd.args(["--model", model]);
        }
        if let Some(effort) = &self.config.effort {
            cmd.args(["--effort", effort]);
        }
        cmd.args([
            "--tools",
            "",
            "--disable-slash-commands",
            "--no-session-persistence",
            "--strict-mcp-config",
            "--permission-mode",
            "dontAsk",
            "--setting-sources",
            "",
        ]);
        if !request.system.trim().is_empty() {
            cmd.arg("--system-prompt").arg(&request.system);
        }
        let stdin = if stream {
            let mut content = vec![json!({"type": "text", "text": request.prompt})];
            for path in &request.images {
                let (mime, data) = encode_image(path)?;
                content.push(json!({
                    "type": "image",
                    "source": {"type": "base64", "media_type": mime, "data": data}
                }));
            }
            let line = json!({
                "type": "user",
                "message": {"role": "user", "content": content}
            });
            format!("{line}\n").into_bytes()
        } else {
            request.prompt.clone().into_bytes()
        };
        let out = process::run(cmd, Some(stdin), request.timeout, cancel)?;
        let result = if stream {
            out.stdout
                .lines()
                .filter_map(|l| serde_json::from_str::<Value>(l).ok())
                .rfind(|v| v["type"] == "result")
        } else {
            serde_json::from_str::<Value>(out.stdout.trim()).ok()
        };
        let Some(result) = result else {
            let detail = if out.stderr.trim().is_empty() {
                out.stdout
            } else {
                out.stderr
            };
            return Err(classify(detail.trim()));
        };
        if result["is_error"].as_bool() == Some(true) || result["subtype"] != "success" {
            let message = result["result"]
                .as_str()
                .map(str::to_owned)
                .unwrap_or_else(|| result["subtype"].to_string());
            return Err(classify(&message));
        }
        let model = main_model(&result["modelUsage"], self.config.model.as_deref());
        Ok(Response {
            text: result["result"].as_str().unwrap_or_default().to_owned(),
            structured: result
                .get("structured_output")
                .filter(|v| !v.is_null())
                .cloned(),
            model,
        })
    }
}

fn classify(message: &str) -> AiError {
    if message.is_empty() {
        return AiError::Provider("Claude Code terminó sin respuesta".into());
    }
    if looks_like_usage_limit(message) {
        AiError::UsageLimit {
            message: message.to_owned(),
            resets_at: reset_from_message(message),
        }
    } else if looks_like_signed_out(message) {
        AiError::NotSignedIn(format!(
            "Claude Code no tiene sesión iniciada: ejecuta «claude auth login» ({message})"
        ))
    } else if is_image_rejection(message) {
        AiError::ImagesUnsupported
    } else {
        AiError::Provider(format!("Claude Code: {message}"))
    }
}

/// The model that gave the answer. `modelUsage` also lists the small side
/// calls Claude Code makes with another model (usually haiku), so it is the
/// one asked for, else the one that read the most context.
fn main_model(usage: &Value, requested: Option<&str>) -> Option<String> {
    let models = usage.as_object()?;
    if let Some(want) = requested
        && let Some(name) = models.keys().find(|k| k.contains(want))
    {
        return Some(name.clone());
    }
    let context = |v: &Value| {
        [
            "inputTokens",
            "cacheReadInputTokens",
            "cacheCreationInputTokens",
        ]
        .iter()
        .map(|k| v[*k].as_u64().unwrap_or(0))
        .sum::<u64>()
    };
    models
        .iter()
        .max_by_key(|(_, v)| context(v))
        .map(|(k, _)| k.clone())
}

/// Only a rejection of images as such marks a model text-only, not a size or
/// count limit (same rule as T3 Code).
fn is_image_rejection(message: &str) -> bool {
    let m = message.to_lowercase();
    m.lines()
        .any(|l| l.contains("image") && (l.contains("not support") || l.contains("unsupported")))
}

/// "Claude AI usage limit reached|1796700000" carries the reset in seconds.
fn reset_from_message(message: &str) -> Option<i64> {
    let (_, tail) = message.rsplit_once('|')?;
    let secs: i64 = tail.trim().parse().ok()?;
    Some(secs * 1000)
}

impl Provider for ClaudeCode {
    fn config(&self) -> &ProviderConfig {
        &self.config
    }

    fn capabilities(&self) -> Capabilities {
        let text_only = self
            .text_only
            .lock()
            .map(|s| s.contains(&self.model_key()))
            .unwrap_or(false);
        Capabilities {
            vision: !text_only,
            json_schema: true,
            local: false,
        }
    }

    fn complete(&self, request: &Request, cancel: &AtomicBool) -> Result<Response> {
        let skip_images = !self.capabilities().vision;
        match self.run(request, !skip_images, cancel) {
            Err(AiError::ImagesUnsupported) if !request.images.is_empty() => {
                tracing::warn!(model = %self.model_key(), "model rejected images; using text only");
                if let Ok(mut s) = self.text_only.lock() {
                    s.insert(self.model_key());
                }
                self.run(request, false, cancel)
            }
            other => other,
        }
    }

    fn models(&self) -> Result<Vec<ModelInfo>> {
        // Claude Code tells its models when it starts (what the Agent SDK's
        // `supportedModels()` reads, and T3 Code with it): `initialize`
        // alone, without a message, so no quota is spent.
        let program = find_program("claude", self.config.binary.as_deref())
            .ok_or_else(|| AiError::NotInstalled("Claude Code".into()))?;
        let dir = std::env::temp_dir().join("inkora-modelos");
        std::fs::create_dir_all(&dir).map_err(|e| AiError::Provider(e.to_string()))?;
        let mut cmd = process::command(&program);
        cmd.current_dir(&dir).args([
            "-p",
            "--input-format",
            "stream-json",
            "--output-format",
            "stream-json",
            "--verbose",
            "--tools",
            "",
            "--disable-slash-commands",
            "--no-session-persistence",
            "--strict-mcp-config",
            "--setting-sources",
            "",
        ]);
        let line = json!({
            "type": "control_request",
            "request_id": "inkora-models",
            "request": {"subtype": "initialize"}
        });
        let out = process::run(
            cmd,
            Some(
                format!(
                    "{line}
"
                )
                .into_bytes(),
            ),
            std::time::Duration::from_secs(30),
            &AtomicBool::new(false),
        )?;
        let models = parse_initialize(&out.stdout);
        if models.is_empty() {
            // An older Claude Code: the aliases always work.
            return Ok(["opus", "sonnet", "haiku"]
                .into_iter()
                .map(|id| ModelInfo {
                    id: id.into(),
                    name: format!("{} más reciente", capitalized(id)),
                    vision: Some(true),
                })
                .collect());
        }
        Ok(models)
    }
}

fn capitalized(s: &str) -> String {
    let mut c = s.chars();
    c.next()
        .map(|f| f.to_uppercase().chain(c).collect())
        .unwrap_or_default()
}

/// The models of Claude Code's `initialize` answer: each exact model
/// first, then the aliases that follow the newest of a family.
fn parse_initialize(stdout: &str) -> Vec<ModelInfo> {
    let Some(list) = stdout
        .lines()
        .filter_map(|l| serde_json::from_str::<Value>(l).ok())
        .find(|v| v["type"] == "control_response")
        .and_then(|v| {
            let r = &v["response"];
            r["response"]["models"]
                .as_array()
                .or_else(|| r["models"].as_array())
                .cloned()
        })
    else {
        return Vec::new();
    };
    let mut exact: Vec<ModelInfo> = Vec::new();
    let mut latest: Vec<ModelInfo> = Vec::new();
    for m in &list {
        let Some(value) = m["value"].as_str().filter(|v| !v.is_empty()) else {
            continue;
        };
        // `default` points at Claude Code's own default, not a model.
        if value == "default" {
            continue;
        }
        let resolved = m["resolvedModel"].as_str().unwrap_or(value);
        let name = m["displayName"].as_str().unwrap_or(resolved).trim();
        if !exact.iter().any(|e| e.id == resolved) {
            exact.push(ModelInfo {
                id: resolved.to_owned(),
                name: name.to_owned(),
                vision: Some(true),
            });
        }
        if value != resolved {
            latest.push(ModelInfo {
                id: value.to_owned(),
                name: format!("{} más reciente (hoy {name})", capitalized(value)),
                vision: Some(true),
            });
        }
    }
    exact.extend(latest);
    exact
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lists_exact_models_then_the_newest_of_each_family() {
        // As answered by Claude Code 2.1.337, trimmed.
        let stdout = [
            json!({"type": "system", "subtype": "init"}),
            json!({"type": "control_response", "response": {"subtype": "success",
                "request_id": "inkora-models", "response": {"models": [
                {"value": "default", "resolvedModel": "claude-opus-5-5",
                 "displayName": "Default (recommended)"},
                {"value": "opus", "resolvedModel": "claude-opus-5-5", "displayName": "Opus 5.5"},
                {"value": "sonnet", "resolvedModel": "claude-sonnet-5-5",
                 "displayName": "Sonnet 5.5"},
                {"value": "claude-opus-4-8", "resolvedModel": "claude-opus-4-8",
                 "displayName": "Opus 4.8", "overflow": true}
            ]}}}),
        ]
        .map(|v| v.to_string())
        .join(
            "
",
        );
        let models = parse_initialize(&stdout);
        let got: Vec<(&str, &str)> = models
            .iter()
            .map(|m| (m.id.as_str(), m.name.as_str()))
            .collect();
        assert_eq!(
            got,
            [
                ("claude-opus-5-5", "Opus 5.5"),
                ("claude-sonnet-5-5", "Sonnet 5.5"),
                ("claude-opus-4-8", "Opus 4.8"),
                ("opus", "Opus más reciente (hoy Opus 5.5)"),
                ("sonnet", "Sonnet más reciente (hoy Sonnet 5.5)"),
            ]
        );
        assert!(parse_initialize("nada").is_empty());
    }

    #[test]
    fn the_main_model_is_not_the_side_call() {
        // As printed by `claude -p --model sonnet` (2.1.337).
        let usage = json!({
            "claude-haiku-5-5": {"inputTokens": 1171, "outputTokens": 19,
                "cacheReadInputTokens": 0, "cacheCreationInputTokens": 0},
            "claude-sonnet-5-5": {"inputTokens": 2, "outputTokens": 4,
                "cacheReadInputTokens": 3501, "cacheCreationInputTokens": 3504},
        });
        assert_eq!(
            main_model(&usage, Some("sonnet")).as_deref(),
            Some("claude-sonnet-5-5")
        );
        assert_eq!(
            main_model(&usage, None).as_deref(),
            Some("claude-sonnet-5-5")
        );
        assert_eq!(
            main_model(&usage, Some("haiku")).as_deref(),
            Some("claude-haiku-5-5")
        );
    }

    #[test]
    fn classifies_claude_errors() {
        assert!(matches!(
            classify("Claude AI usage limit reached|1796700000"),
            AiError::UsageLimit {
                resets_at: Some(1_796_700_000_000),
                ..
            }
        ));
        assert!(matches!(
            classify("Invalid API key · Please run /login"),
            AiError::NotSignedIn(_)
        ));
        assert!(matches!(
            classify("API Error: 400 this model does not support image input"),
            AiError::ImagesUnsupported
        ));
        assert!(matches!(
            classify("API Error: 400 image exceeds 5 MB maximum"),
            AiError::Provider(_)
        ));
    }
}
