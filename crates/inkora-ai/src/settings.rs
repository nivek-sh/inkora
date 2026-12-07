//! Which providers are set up and which one does each job, as saved in the
//! app settings.

use serde::{Deserialize, Serialize};

use crate::{ProviderConfig, ProviderKind};

/// Key of these settings in the settings table.
pub const SETTINGS_KEY: &str = "ai";

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AiSettings {
    /// Every provider the user set up, in the order shown.
    pub providers: Vec<ProviderConfig>,
    /// Provider id for text work (plan, chapters, summary, guide…).
    pub text: Option<String>,
    /// Provider id for screenshots. `None`: the text provider, if it can see.
    pub vision: Option<String>,
    /// Only providers that run on this computer may be used.
    #[serde(default)]
    pub local_only: bool,
    /// Language for the OCR (`es`, `en-US`…); `None`: the Windows languages.
    #[serde(default)]
    pub ocr_language: Option<String>,
}

impl Default for AiSettings {
    /// One entry per built-in provider, none chosen yet.
    fn default() -> Self {
        Self {
            providers: ProviderKind::ALL
                .into_iter()
                .map(ProviderConfig::new)
                .collect(),
            text: None,
            vision: None,
            local_only: false,
            ocr_language: None,
        }
    }
}

impl AiSettings {
    pub fn get(&self, id: &str) -> Option<&ProviderConfig> {
        self.providers.iter().find(|p| p.id == id)
    }

    pub fn get_mut(&mut self, id: &str) -> Option<&mut ProviderConfig> {
        self.providers.iter_mut().find(|p| p.id == id)
    }

    pub fn text_provider(&self) -> Option<&ProviderConfig> {
        self.text.as_deref().and_then(|id| self.get(id))
    }

    /// The vision provider, falling back to the text one.
    pub fn vision_provider(&self) -> Option<&ProviderConfig> {
        self.vision
            .as_deref()
            .and_then(|id| self.get(id))
            .or_else(|| self.text_provider())
    }

    /// Adds any built-in provider missing from an older save.
    pub fn with_builtins(mut self) -> Self {
        for kind in ProviderKind::ALL {
            let builtin = ProviderConfig::new(kind);
            if self.get(&builtin.id).is_none() {
                self.providers.push(builtin);
            }
        }
        self
    }
}

/// Whether a configuration only talks to this computer.
pub fn is_local(config: &ProviderConfig) -> bool {
    config.kind == ProviderKind::OpenAiCompatible
        && config.base_url.as_deref().is_some_and(|url| {
            let host = url
                .split("://")
                .nth(1)
                .unwrap_or(url)
                .split(['/', ':'])
                .next()
                .unwrap_or("");
            matches!(host, "localhost" | "127.0.0.1" | "[::1]" | "::1")
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn vision_falls_back_to_text_and_local_is_detected() {
        let mut s = AiSettings {
            text: Some("codex".into()),
            ..Default::default()
        };
        assert_eq!(s.vision_provider().unwrap().kind, ProviderKind::Codex);
        s.vision = Some("claudecode".into());
        assert_eq!(s.vision_provider().unwrap().kind, ProviderKind::ClaudeCode);

        let mut local = ProviderConfig::new(ProviderKind::OpenAiCompatible);
        local.base_url = Some("http://localhost:11434/v1".into());
        assert!(is_local(&local));
        local.base_url = Some("https://api.openai.com/v1".into());
        assert!(!is_local(&local));

        let old = AiSettings {
            providers: vec![],
            ..Default::default()
        };
        assert_eq!(old.with_builtins().providers.len(), ProviderKind::ALL.len());
    }
}
