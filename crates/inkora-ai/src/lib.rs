//! AI providers for Inkora's analysis stages.
//!
//! Every provider answers one self-contained request at a time (instructions,
//! prompt, optional images and an output schema) and returns the answer. That
//! is all the pipeline needs: it never chats or lets a model act.
//!
//! Two families:
//! - **Paid per token**: an OpenAI-compatible endpoint (OpenAI, OpenRouter,
//!   Ollama, LM Studio…) and the Anthropic API.
//! - **Subscriptions**, driven exactly the way T3 Code drives them for its
//!   background text generation: the official CLI, already signed in, run
//!   once per request with tools off and nothing left in the agent's history.
//!   Claude Code (`claude -p`), Codex (`codex exec`), OpenCode (its local HTTP
//!   server) and Antigravity (`agy acp`). Inkora never sees their credentials.
//!
//! All calls block; the pipeline runs them on its worker thread. Each takes a
//! cancel flag that is checked while waiting.

mod acp;
mod anthropic;
mod claude_code;
mod codex;
pub mod detect;
mod http;
mod json;
mod mock;
mod openai;
mod opencode;
mod process;
pub mod secrets;
pub mod settings;

use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::time::Duration;

use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::Value;

pub use json::extract_json;
pub use mock::MockProvider;
pub use settings::{AiSettings, AiTask, TaskChoice};

/// One request to a model.
#[derive(Debug, Clone)]
pub struct Request {
    /// Instructions: role, rules, output format. Kept apart from `prompt`
    /// where the provider allows it.
    pub system: String,
    /// The task and its material (transcript, notes, OCR…).
    pub prompt: String,
    /// JPEG or PNG files, sent after the text.
    pub images: Vec<PathBuf>,
    /// Schema the answer must follow. Providers with native structured output
    /// enforce it; the rest get it in the prompt and the answer is validated.
    pub schema: Option<OutputSchema>,
    /// Folder the CLI agents run in. It should hold nothing the request does
    /// not need: agents can look around their working directory.
    pub work_dir: PathBuf,
    pub timeout: Duration,
}

impl Request {
    pub fn new(system: impl Into<String>, prompt: impl Into<String>, work_dir: &Path) -> Self {
        Self {
            system: system.into(),
            prompt: prompt.into(),
            images: Vec::new(),
            schema: None,
            work_dir: work_dir.to_path_buf(),
            timeout: Duration::from_secs(10 * 60),
        }
    }

    pub fn with_schema(mut self, name: &str, schema: Value) -> Self {
        self.schema = Some(OutputSchema {
            name: name.to_owned(),
            schema,
        });
        self
    }

    pub fn with_images(mut self, images: Vec<PathBuf>) -> Self {
        self.images = images;
        self
    }

    /// System and user text in one block, for providers without a separate
    /// system prompt.
    pub(crate) fn combined_prompt(&self) -> String {
        if self.system.trim().is_empty() {
            self.prompt.clone()
        } else {
            format!("{}\n\n---\n\n{}", self.system.trim(), self.prompt)
        }
    }
}

#[derive(Debug, Clone)]
pub struct OutputSchema {
    /// Identifier-like name (`chapters`, `guide`…), required by some APIs.
    pub name: String,
    /// JSON Schema in the strict subset every provider accepts: every object
    /// has `additionalProperties: false` and lists all its properties as
    /// required; optional values are `["string", "null"]`-style unions.
    pub schema: Value,
}

#[derive(Debug, Clone, Default)]
pub struct Response {
    pub text: String,
    /// The parsed answer when the provider returned structured output.
    pub structured: Option<Value>,
    /// Model that actually answered, when the provider reports it.
    pub model: Option<String>,
}

/// What a provider can do, used to plan the stages (e.g. no vision means the
/// visual analysis works from OCR text only).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct Capabilities {
    pub vision: bool,
    /// Enforces a JSON Schema natively.
    pub json_schema: bool,
    /// Runs on this computer: nothing leaves it.
    pub local: bool,
}

#[derive(Debug, thiserror::Error)]
pub enum AiError {
    #[error("{0} no está instalado o no se encuentra")]
    NotInstalled(String),
    /// Missing sign-in or API key. The text says how to fix it.
    #[error("{0}")]
    NotSignedIn(String),
    /// The subscription's quota (or the API's rate limit) is used up.
    #[error("límite de uso alcanzado: {message}")]
    UsageLimit {
        message: String,
        /// When it resets (Unix ms), if the provider said.
        resets_at: Option<i64>,
    },
    /// Temporary trouble on the provider's side (overloaded, 5xx, network).
    #[error("el proveedor no está disponible ahora: {0}")]
    Unavailable(String),
    #[error("el modelo no acepta imágenes")]
    ImagesUnsupported,
    #[error("cancelado")]
    Cancelled,
    #[error("sin respuesta tras {0:?}")]
    Timeout(Duration),
    #[error("respuesta no válida: {0}")]
    InvalidOutput(String),
    #[error("{0}")]
    Config(String),
    #[error("{0}")]
    Provider(String),
}

impl AiError {
    /// Worth retrying later without the user doing anything.
    pub fn is_transient(&self) -> bool {
        matches!(
            self,
            Self::UsageLimit { .. } | Self::Unavailable(_) | Self::Timeout(_)
        )
    }
}

pub type Result<T, E = AiError> = std::result::Result<T, E>;

/// The kinds of provider Inkora knows.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProviderKind {
    ClaudeCode,
    Codex,
    OpenCode,
    Antigravity,
    OpenAiCompatible,
    Anthropic,
}

impl ProviderKind {
    pub const ALL: [Self; 6] = [
        Self::ClaudeCode,
        Self::Codex,
        Self::OpenCode,
        Self::Antigravity,
        Self::OpenAiCompatible,
        Self::Anthropic,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::ClaudeCode => "Claude Code",
            Self::Codex => "Codex",
            Self::OpenCode => "OpenCode",
            Self::Antigravity => "Antigravity",
            Self::OpenAiCompatible => "Compatible con OpenAI",
            Self::Anthropic => "API de Anthropic",
        }
    }

    /// Uses the user's subscription through its CLI (no API key).
    pub fn is_subscription(self) -> bool {
        matches!(
            self,
            Self::ClaudeCode | Self::Codex | Self::OpenCode | Self::Antigravity
        )
    }

    /// What the subscription is, for the UI.
    pub fn plan_hint(self) -> &'static str {
        match self {
            Self::ClaudeCode => "Suscripción Claude Pro/Max",
            Self::Codex => "Suscripción ChatGPT",
            Self::OpenCode => "OpenCode Go u otros proveedores de OpenCode",
            Self::Antigravity => "Cuenta de Google",
            Self::OpenAiCompatible => "OpenAI, OpenRouter, Ollama, LM Studio…",
            Self::Anthropic => "API key de Anthropic (pago por uso)",
        }
    }

    /// The CLI program, for subscription providers.
    pub fn program(self) -> Option<&'static str> {
        match self {
            Self::ClaudeCode => Some("claude"),
            Self::Codex => Some("codex"),
            Self::OpenCode => Some("opencode"),
            Self::Antigravity => Some("agy"),
            Self::OpenAiCompatible | Self::Anthropic => None,
        }
    }

    /// Command that signs the user in, run in a terminal.
    pub fn sign_in_command(self) -> Option<&'static str> {
        match self {
            Self::ClaudeCode => Some("claude auth login"),
            Self::Codex => Some("codex login"),
            Self::OpenCode => Some("opencode auth login"),
            // The first interactive run signs in with Google.
            Self::Antigravity => Some("agy"),
            Self::OpenAiCompatible | Self::Anthropic => None,
        }
    }

    pub fn install_url(self) -> Option<&'static str> {
        match self {
            Self::ClaudeCode => Some("https://code.claude.com/docs/en/setup"),
            Self::Codex => Some("https://developers.openai.com/codex/cli"),
            Self::OpenCode => Some("https://opencode.ai/docs"),
            Self::Antigravity => Some("https://antigravity.google/docs/getting-started"),
            Self::OpenAiCompatible | Self::Anthropic => None,
        }
    }

    /// Whether it needs an API key stored with [`secrets`].
    pub fn needs_api_key(self) -> bool {
        matches!(self, Self::Anthropic)
    }
}

/// A configured provider, as saved in the settings.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ProviderConfig {
    /// Stable id: the kind's name for the built-in ones, a UUID for extra
    /// OpenAI-compatible endpoints. Also the key of its secret.
    pub id: String,
    pub kind: ProviderKind,
    pub name: String,
    /// OpenAI-compatible endpoint, Anthropic override, or an external
    /// OpenCode server.
    #[serde(default)]
    pub base_url: Option<String>,
    /// `None`: the CLI's own default (Claude Code, Codex, Antigravity).
    #[serde(default)]
    pub model: Option<String>,
    /// Reasoning effort (`low`, `medium`, `high`…), when the provider has it.
    #[serde(default)]
    pub effort: Option<String>,
    /// Path to the CLI when it is not on `PATH`.
    #[serde(default)]
    pub binary: Option<PathBuf>,
    /// Force vision on/off (OpenAI-compatible models can't be asked).
    #[serde(default)]
    pub vision: Option<bool>,
}

impl ProviderConfig {
    pub fn new(kind: ProviderKind) -> Self {
        Self {
            id: format!("{kind:?}").to_lowercase(),
            kind,
            name: kind.label().to_owned(),
            base_url: None,
            model: None,
            effort: None,
            binary: None,
            vision: None,
        }
    }
}

/// A model a provider offers, for the settings picker.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ModelInfo {
    pub id: String,
    pub name: String,
    /// Takes images, if known.
    pub vision: Option<bool>,
}

pub trait Provider: Send + Sync {
    fn config(&self) -> &ProviderConfig;
    fn capabilities(&self) -> Capabilities;
    /// Answers one request. Blocks; returns [`AiError::Cancelled`] soon after
    /// `cancel` is set.
    fn complete(&self, request: &Request, cancel: &AtomicBool) -> Result<Response>;
    /// Models to offer in the settings.
    fn models(&self) -> Result<Vec<ModelInfo>> {
        Ok(Vec::new())
    }
}

/// Builds the provider for a saved configuration.
pub fn provider(config: ProviderConfig) -> Box<dyn Provider> {
    match config.kind {
        ProviderKind::ClaudeCode => Box::new(claude_code::ClaudeCode::new(config)),
        ProviderKind::Codex => Box::new(codex::Codex::new(config)),
        ProviderKind::OpenCode => Box::new(opencode::OpenCode::new(config)),
        ProviderKind::Antigravity => Box::new(acp::Antigravity::new(config)),
        ProviderKind::OpenAiCompatible => Box::new(openai::OpenAiCompatible::new(config)),
        ProviderKind::Anthropic => Box::new(anthropic::AnthropicApi::new(config)),
    }
}

/// Asks for a JSON answer and parses it into `T`.
///
/// With native structured output the schema is enforced by the provider.
/// Otherwise the schema goes into the prompt, the answer's JSON is extracted
/// and parsed, and one retry tells the model what was wrong.
pub fn complete_json<T: DeserializeOwned>(
    provider: &dyn Provider,
    request: &Request,
    cancel: &AtomicBool,
) -> Result<(T, Response)> {
    let native = provider.capabilities().json_schema;
    let mut request = request.clone();
    if !native && let Some(schema) = &request.schema {
        request.prompt = json::with_schema_instructions(&request.prompt, &schema.schema);
    }
    let response = provider.complete(&request, cancel)?;
    match json::parse_answer::<T>(&response) {
        Ok(value) => Ok((value, response)),
        Err(first) => {
            tracing::warn!(provider = %provider.config().name, "invalid JSON answer, retrying once: {first}");
            let mut retry = request.clone();
            retry.prompt = json::with_correction(&request.prompt, &response.text, &first);
            let response = provider.complete(&retry, cancel)?;
            json::parse_answer::<T>(&response)
                .map(|value| (value, response))
                .map_err(AiError::InvalidOutput)
        }
    }
}

/// Free-text answer.
pub fn complete_text(
    provider: &dyn Provider,
    request: &Request,
    cancel: &AtomicBool,
) -> Result<String> {
    Ok(provider.complete(request, cancel)?.text)
}
