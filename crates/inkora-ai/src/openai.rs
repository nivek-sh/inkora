//! Any OpenAI-compatible chat completions endpoint: OpenAI, OpenRouter,
//! Ollama, LM Studio, llama.cpp server, vLLM.

use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use serde_json::{Value, json};

use crate::http::{self, Method, encode_image};
use crate::{
    AiError, Capabilities, ModelInfo, Provider, ProviderConfig, Request, Response, Result,
};

const OPENAI: &str = "https://api.openai.com/v1";

pub(crate) struct OpenAiCompatible {
    config: ProviderConfig,
    /// Set when the endpoint rejected `response_format: json_schema`.
    no_schema: AtomicBool,
}

impl OpenAiCompatible {
    pub(crate) fn new(config: ProviderConfig) -> Self {
        Self {
            config,
            no_schema: AtomicBool::new(false),
        }
    }

    fn base(&self) -> String {
        self.config
            .base_url
            .as_deref()
            .filter(|u| !u.trim().is_empty())
            .unwrap_or(OPENAI)
            .trim_end_matches('/')
            .to_owned()
    }

    fn is_local(&self) -> bool {
        let b = self.base();
        b.contains("://localhost") || b.contains("://127.0.0.1") || b.contains("://[::1]")
    }

    fn headers(&self) -> Vec<(&'static str, String)> {
        let key = crate::secrets::api_key(&self.config.id).or_else(|| {
            std::env::var("OPENAI_API_KEY")
                .ok()
                .filter(|_| !self.is_local())
        });
        key.map(|k| vec![("authorization", format!("Bearer {k}"))])
            .unwrap_or_default()
    }

    fn body(&self, request: &Request, with_schema: bool) -> Result<Value> {
        let model = self
            .config
            .model
            .as_deref()
            .ok_or_else(|| AiError::Config("elige un modelo en Ajustes".into()))?;
        let mut content = vec![json!({"type": "text", "text": request.prompt})];
        for path in &request.images {
            let (mime, data) = encode_image(path)?;
            content.push(json!({
                "type": "image_url",
                "image_url": {"url": format!("data:{mime};base64,{data}")}
            }));
        }
        let mut messages = Vec::new();
        if !request.system.trim().is_empty() {
            messages.push(json!({"role": "system", "content": request.system}));
        }
        messages.push(json!({"role": "user", "content": content}));
        let mut body = json!({"model": model, "messages": messages});
        if with_schema && let Some(schema) = &request.schema {
            body["response_format"] = json!({
                "type": "json_schema",
                "json_schema": {"name": schema.name, "schema": schema.schema, "strict": true}
            });
        }
        if let Some(effort) = &self.config.effort {
            body["reasoning_effort"] = json!(effort);
        }
        Ok(body)
    }

    fn send(&self, request: &Request, with_schema: bool, cancel: &AtomicBool) -> Result<Response> {
        let body = self.body(request, with_schema)?;
        let resp = http::request(
            Method::Post,
            &format!("{}/chat/completions", self.base()),
            &self.headers(),
            Some(&body),
            request.timeout,
            cancel,
        )?;
        if !(200..300).contains(&resp.status) {
            return Err(http::status_error(
                &resp,
                "falta o no es válida la API key de este proveedor",
            ));
        }
        let text = resp.body["choices"][0]["message"]["content"]
            .as_str()
            .unwrap_or_default()
            .to_owned();
        if text.is_empty() {
            return Err(AiError::Provider(format!(
                "respuesta vacía ({})",
                resp.body["choices"][0]["finish_reason"]
            )));
        }
        let structured = (with_schema && request.schema.is_some())
            .then(|| serde_json::from_str(&text).ok())
            .flatten();
        Ok(Response {
            text,
            structured,
            model: resp.body["model"].as_str().map(str::to_owned),
        })
    }
}

impl Provider for OpenAiCompatible {
    fn config(&self) -> &ProviderConfig {
        &self.config
    }

    fn capabilities(&self) -> Capabilities {
        Capabilities {
            vision: self.config.vision.unwrap_or(true),
            json_schema: !self.no_schema.load(Ordering::Relaxed),
            local: self.is_local(),
        }
    }

    fn complete(&self, request: &Request, cancel: &AtomicBool) -> Result<Response> {
        let with_schema = request.schema.is_some() && !self.no_schema.load(Ordering::Relaxed);
        match self.send(request, with_schema, cancel) {
            Err(AiError::Provider(msg))
                if with_schema
                    && msg.contains("HTTP 400")
                    && msg.to_lowercase().contains("response_format") =>
            {
                tracing::warn!("endpoint rejects json_schema; asking for JSON in the prompt");
                self.no_schema.store(true, Ordering::Relaxed);
                let mut fallback = request.clone();
                if let Some(schema) = &request.schema {
                    fallback.prompt =
                        crate::json::with_schema_instructions(&request.prompt, &schema.schema);
                }
                self.send(&fallback, false, cancel)
            }
            other => other,
        }
    }

    fn models(&self) -> Result<Vec<ModelInfo>> {
        let resp = http::request(
            Method::Get,
            &format!("{}/models", self.base()),
            &self.headers(),
            None,
            Duration::from_secs(30),
            &AtomicBool::new(false),
        )?;
        if !(200..300).contains(&resp.status) {
            return Err(http::status_error(&resp, "falta o no es válida la API key"));
        }
        Ok(resp.body["data"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|m| m["id"].as_str())
            .map(|id| ModelInfo {
                id: id.to_owned(),
                name: id.to_owned(),
                vision: None,
            })
            .collect())
    }
}
