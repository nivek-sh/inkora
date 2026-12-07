//! The Anthropic Messages API, paid per token with an API key.
//!
//! Raw HTTP (there is no official Rust SDK): `anthropic-version: 2026-10-21`,
//! structured output through `output_config.format`, images as base64 blocks
//! before the text, and server-side refusal fallbacks on the models that
//! support them.

use std::sync::atomic::AtomicBool;
use std::time::Duration;

use serde_json::{Value, json};

use crate::http::{self, Method, encode_image};
use crate::{
    AiError, Capabilities, ModelInfo, Provider, ProviderConfig, Request, Response, Result,
};

const API: &str = "https://api.anthropic.com";
const VERSION: &str = "2026-10-21";
pub(crate) const DEFAULT_MODEL: &str = "claude-opus-5-5";
/// Models that accept `fallbacks: "default"` (refusals are re-run on a
/// fallback model inside the same call).
const FALLBACK_MODELS: &[&str] = &[
    "claude-fable-5-2",
    "claude-fable-5-1",
    "claude-opus-5-5",
    "claude-opus-5",
    "claude-sonnet-5-5",
];

pub(crate) struct AnthropicApi {
    config: ProviderConfig,
}

impl AnthropicApi {
    pub(crate) fn new(config: ProviderConfig) -> Self {
        Self { config }
    }

    fn base(&self) -> String {
        self.config
            .base_url
            .as_deref()
            .filter(|u| !u.trim().is_empty())
            .unwrap_or(API)
            .trim_end_matches('/')
            .to_owned()
    }

    fn model(&self) -> &str {
        self.config.model.as_deref().unwrap_or(DEFAULT_MODEL)
    }

    fn headers(&self) -> Result<Vec<(&'static str, String)>> {
        let key = crate::secrets::api_key(&self.config.id)
            .or_else(|| std::env::var("ANTHROPIC_API_KEY").ok())
            .ok_or_else(|| {
                AiError::NotSignedIn("falta la API key de Anthropic: añádela en Ajustes".into())
            })?;
        let mut h = vec![
            ("x-api-key", key),
            ("anthropic-version", VERSION.to_owned()),
        ];
        if FALLBACK_MODELS.contains(&self.model()) {
            h.push((
                "anthropic-beta",
                "server-side-fallback-2026-07-01".to_owned(),
            ));
        }
        Ok(h)
    }
}

impl Provider for AnthropicApi {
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
        let mut content = Vec::new();
        for path in &request.images {
            let (mime, data) = encode_image(path)?;
            content.push(json!({
                "type": "image",
                "source": {"type": "base64", "media_type": mime, "data": data}
            }));
        }
        content.push(json!({"type": "text", "text": request.prompt}));
        let mut body = json!({
            "model": self.model(),
            "max_tokens": 16000,
            "messages": [{"role": "user", "content": content}],
        });
        if !request.system.trim().is_empty() {
            body["system"] = json!(request.system);
        }
        let mut output_config = serde_json::Map::new();
        if let Some(schema) = &request.schema {
            output_config.insert(
                "format".into(),
                json!({"type": "json_schema", "schema": schema.schema}),
            );
        }
        if let Some(effort) = &self.config.effort {
            output_config.insert("effort".into(), json!(effort));
        }
        if !output_config.is_empty() {
            body["output_config"] = Value::Object(output_config);
        }
        if FALLBACK_MODELS.contains(&self.model()) {
            body["fallbacks"] = json!("default");
        }
        let resp = http::request(
            Method::Post,
            &format!("{}/v1/messages", self.base()),
            &self.headers()?,
            Some(&body),
            request.timeout,
            cancel,
        )?;
        if !(200..300).contains(&resp.status) {
            // 529 overloaded and 5xx are transient; 429 is the rate limit.
            return Err(http::status_error(
                &resp,
                "la API key de Anthropic no es válida",
            ));
        }
        match resp.body["stop_reason"].as_str() {
            Some("refusal") => {
                let why = resp.body["stop_details"]["explanation"]
                    .as_str()
                    .unwrap_or("el modelo rechazó la petición");
                return Err(AiError::Provider(format!("rechazado: {why}")));
            }
            Some("max_tokens") => {
                return Err(AiError::InvalidOutput(
                    "la respuesta se cortó (max_tokens)".into(),
                ));
            }
            _ => {}
        }
        let text: String = resp.body["content"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|b| b["type"] == "text")
            .filter_map(|b| b["text"].as_str())
            .collect();
        let structured = request
            .schema
            .as_ref()
            .and_then(|_| serde_json::from_str(&text).ok());
        Ok(Response {
            text,
            structured,
            model: resp.body["model"].as_str().map(str::to_owned),
        })
    }

    fn models(&self) -> Result<Vec<ModelInfo>> {
        let resp = http::request(
            Method::Get,
            &format!("{}/v1/models", self.base()),
            &self.headers()?,
            None,
            Duration::from_secs(30),
            &AtomicBool::new(false),
        )?;
        if !(200..300).contains(&resp.status) {
            return Err(http::status_error(
                &resp,
                "la API key de Anthropic no es válida",
            ));
        }
        Ok(resp.body["data"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|m| {
                Some(ModelInfo {
                    id: m["id"].as_str()?.to_owned(),
                    name: m["display_name"].as_str().unwrap_or_default().to_owned(),
                    vision: Some(true),
                })
            })
            .collect())
    }
}
