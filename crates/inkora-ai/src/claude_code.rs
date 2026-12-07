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
        // Claude Code takes aliases that follow the latest model of each tier.
        Ok([
            ("sonnet", "Sonnet (el más reciente)"),
            ("opus", "Opus (el más reciente)"),
            ("haiku", "Haiku (el más reciente)"),
        ]
        .into_iter()
        .map(|(id, name)| ModelInfo {
            id: id.into(),
            name: name.into(),
            vision: Some(true),
        })
        .collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
