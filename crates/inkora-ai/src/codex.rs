//! Codex with the user's ChatGPT subscription, the way T3 Code's
//! `CodexTextGeneration` drives it: `codex exec --ephemeral` in a read-only
//! sandbox, with plugins, apps, hooks and every MCP server of the user turned
//! off (one could act on the prompt), the schema in `--output-schema` and the
//! answer read from `--output-last-message`.

use std::sync::atomic::AtomicBool;

use serde_json::Value;

use crate::process::{self, find_program, looks_like_signed_out, looks_like_usage_limit};
use crate::{
    AiError, Capabilities, ModelInfo, Provider, ProviderConfig, Request, Response, Result,
};

/// Turned off with trailing `-c` overrides, which win over the user's config.
const NO_EXTRAS: &[&str] = &[
    "features.plugins=false",
    "features.apps=false",
    "features.hooks=false",
    "features.codex_hooks=false",
];

pub(crate) struct Codex {
    config: ProviderConfig,
}

impl Codex {
    pub(crate) fn new(config: ProviderConfig) -> Self {
        Self { config }
    }

    /// Names of the user's MCP servers, to turn each one off.
    fn mcp_servers(&self, program: &std::path::Path) -> Vec<String> {
        let Some(out) = process::probe(program, &["mcp", "list", "--json"]) else {
            return Vec::new();
        };
        serde_json::from_str::<Value>(out.stdout.trim())
            .ok()
            .and_then(|v| v.as_array().cloned())
            .unwrap_or_default()
            .iter()
            .filter(|s| s["enabled"].as_bool() != Some(false))
            .filter_map(|s| s["name"].as_str().map(str::to_owned))
            // Codex splits -c keys on dots and the first '='.
            .filter(|n| !n.contains('.') && !n.contains('='))
            .collect()
    }
}

impl Provider for Codex {
    fn config(&self) -> &ProviderConfig {
        &self.config
    }

    fn capabilities(&self) -> Capabilities {
        Capabilities {
            vision: true,
            json_schema: true,
            local: false,
        }
    }

    fn complete(&self, request: &Request, cancel: &AtomicBool) -> Result<Response> {
        let program = find_program("codex", self.config.binary.as_deref())
            .ok_or_else(|| AiError::NotInstalled("Codex".into()))?;
        let dir = &request.work_dir;
        std::fs::create_dir_all(dir).map_err(|e| AiError::Provider(e.to_string()))?;
        let out_path = dir.join("codex-answer.json");
        let _ = std::fs::remove_file(&out_path);

        let mut cmd = process::command(&program);
        cmd.current_dir(dir).arg("exec");
        for name in self.mcp_servers(&program) {
            cmd.arg("-c")
                .arg(format!("mcp_servers.{name}.enabled=false"));
        }
        for flag in NO_EXTRAS {
            cmd.args(["-c", flag]);
        }
        cmd.args([
            "--ephemeral",
            "--skip-git-repo-check",
            "-s",
            "read-only",
            "--json",
        ]);
        if let Some(model) = &self.config.model {
            cmd.args(["--model", model]);
        }
        if let Some(effort) = &self.config.effort {
            cmd.arg("-c")
                .arg(format!("model_reasoning_effort={effort}"));
        }
        if let Some(schema) = &request.schema {
            let schema_path = dir.join("codex-schema.json");
            std::fs::write(&schema_path, schema.schema.to_string())
                .map_err(|e| AiError::Provider(e.to_string()))?;
            cmd.arg("--output-schema").arg(&schema_path);
        }
        cmd.arg("--output-last-message").arg(&out_path);
        for image in &request.images {
            cmd.arg("--image").arg(image);
        }
        cmd.arg("-");

        let out = process::run(
            cmd,
            Some(request.combined_prompt().into_bytes()),
            request.timeout,
            cancel,
        )?;
        let events: Vec<Value> = out
            .stdout
            .lines()
            .filter_map(|l| serde_json::from_str(l).ok())
            .collect();
        let failure = events.iter().rev().find_map(|e| match e["type"].as_str() {
            Some("turn.failed") => e
                .pointer("/error/message")
                .and_then(Value::as_str)
                .map(str::to_owned),
            Some("error") => e["message"].as_str().map(str::to_owned),
            _ => None,
        });
        let answer = std::fs::read_to_string(&out_path).ok();
        let _ = std::fs::remove_file(&out_path);
        match (answer, failure) {
            (Some(text), None) if !text.trim().is_empty() => {
                let structured = request
                    .schema
                    .as_ref()
                    .and_then(|_| serde_json::from_str(text.trim()).ok());
                Ok(Response {
                    text,
                    structured,
                    model: self.config.model.clone(),
                })
            }
            (_, failure) => {
                let message = failure.unwrap_or_else(|| {
                    if out.success {
                        "Codex terminó sin respuesta".into()
                    } else {
                        out.stderr.trim().chars().take(500).collect()
                    }
                });
                Err(classify(&message))
            }
        }
    }

    fn models(&self) -> Result<Vec<ModelInfo>> {
        // `codex exec` lists nothing, but every Codex client keeps the
        // catalog of the signed-in account in `models_cache.json` (T3 Code
        // reads it too). No file yet: the settings accept any id.
        let Some(path) = codex_home().map(|h| h.join("models_cache.json")) else {
            return Ok(Vec::new());
        };
        let Ok(text) = std::fs::read_to_string(path) else {
            return Ok(Vec::new());
        };
        Ok(parse_models_cache(&text))
    }
}

/// `CODEX_HOME`, or `~/.codex`.
fn codex_home() -> Option<std::path::PathBuf> {
    if let Some(home) = std::env::var_os("CODEX_HOME").filter(|h| !h.is_empty()) {
        return Some(home.into());
    }
    std::env::var_os("USERPROFILE")
        .or_else(|| std::env::var_os("HOME"))
        .map(|h| std::path::PathBuf::from(h).join(".codex"))
}

/// The models Codex shows in its picker, in its order.
fn parse_models_cache(text: &str) -> Vec<ModelInfo> {
    let Ok(cache) = serde_json::from_str::<Value>(text) else {
        return Vec::new();
    };
    let mut models: Vec<(i64, ModelInfo)> = cache["models"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|m| m["visibility"].as_str().is_none_or(|v| v == "list"))
        .filter_map(|m| {
            let id = m["slug"].as_str()?;
            let vision = m["input_modalities"]
                .as_array()
                .map(|i| i.iter().any(|x| x == "image"));
            Some((
                m["priority"].as_i64().unwrap_or(i64::MAX),
                ModelInfo {
                    id: id.to_owned(),
                    name: m["display_name"].as_str().unwrap_or(id).to_owned(),
                    vision,
                },
            ))
        })
        .collect();
    models.sort_by_key(|(priority, _)| *priority);
    models.into_iter().map(|(_, m)| m).collect()
}

fn classify(message: &str) -> AiError {
    if looks_like_usage_limit(message) {
        AiError::UsageLimit {
            message: message.to_owned(),
            resets_at: None,
        }
    } else if looks_like_signed_out(message) {
        AiError::NotSignedIn(format!(
            "Codex no tiene sesión iniciada: ejecuta «codex login» ({message})"
        ))
    } else {
        AiError::Provider(format!("Codex: {message}"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_the_listed_models_of_the_cache() {
        let text = r#"{"models": [
            {"slug": "b", "display_name": "B", "priority": 2, "visibility": "list",
             "input_modalities": ["text"]},
            {"slug": "hidden", "display_name": "H", "priority": 0, "visibility": "hide"},
            {"slug": "a", "display_name": "A", "priority": 1, "visibility": "list",
             "input_modalities": ["text", "image"]}
        ]}"#;
        let models = parse_models_cache(text);
        let ids: Vec<&str> = models.iter().map(|m| m.id.as_str()).collect();
        assert_eq!(ids, ["a", "b"]);
        assert_eq!(models[0].vision, Some(true));
        assert_eq!(models[1].vision, Some(false));
        assert!(parse_models_cache("no json").is_empty());
    }
}
