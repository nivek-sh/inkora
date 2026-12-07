//! Which providers are set up and which one (and which model) does each
//! part of the analysis, as saved in the app settings.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::{ProviderConfig, ProviderKind};

/// Key of these settings in the settings table.
pub const SETTINGS_KEY: &str = "ai";

/// The parts of the analysis that ask an AI.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AiTask {
    /// Reading the session instructions into a plan.
    Plan,
    /// Chapters and key moments from the transcript.
    Map,
    /// Looking at the screenshots of each moment.
    Vision,
    Summary,
    Guide,
    /// Outputs asked for in the instructions.
    Custom,
    /// Reading a document shown on screen, from its screenshots.
    ReadScreen,
    /// Short questions about screenshots while copying a document: where
    /// it is, which captures show it, what a doubtful word says.
    ScreenChecks,
    /// Checking and cleaning a document copied from the screen.
    Review,
}

impl AiTask {
    pub const ALL: [Self; 9] = [
        Self::Plan,
        Self::Map,
        Self::Vision,
        Self::Summary,
        Self::Guide,
        Self::Custom,
        Self::ReadScreen,
        Self::ScreenChecks,
        Self::Review,
    ];

    /// Only used for documents copied from the screen.
    pub fn is_literal(self) -> bool {
        matches!(self, Self::ReadScreen | Self::ScreenChecks | Self::Review)
    }

    /// Sends screenshots to the model.
    pub fn sees_images(self) -> bool {
        matches!(self, Self::Vision | Self::ReadScreen | Self::ScreenChecks)
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Plan => "Entender tus instrucciones",
            Self::Map => "Capítulos y momentos",
            Self::Vision => "Mirar las capturas",
            Self::Summary => "Resumen",
            Self::Guide => "Guía paso a paso",
            Self::Custom => "Salidas personalizadas",
            Self::ReadScreen => "Leer documentos de la pantalla",
            Self::ScreenChecks => "Comprobaciones rápidas en la pantalla",
            Self::Review => "Revisar documentos copiados",
        }
    }

    /// What the task asks of the model, to help choose one.
    pub fn hint(self) -> &'static str {
        match self {
            Self::Plan => "Una llamada por cada versión de las instrucciones.",
            Self::Map => {
                "Lee toda la transcripción y decide qué importa y en qué segundo. \
                 De esta tarea depende todo lo demás: conviene un modelo potente."
            }
            Self::Vision => {
                "Una llamada por momento (hasta 40). Compara dos capturas ya leídas por el \
                 OCR: un modelo rápido que acepte imágenes suele bastar."
            }
            Self::Summary => "Una llamada. Redacta el resumen de la sesión.",
            Self::Guide => "Una llamada. Redacta los pasos con sus capturas.",
            Self::Custom => "Una llamada por salida pedida en las instrucciones.",
            Self::ReadScreen => {
                "Solo cuando las instrucciones piden copiar un documento que se ve en pantalla. \
                 Lo transcribe palabra por palabra en tandas de capturas, varias a la vez: \
                 necesita un modelo que vea imágenes, lea bien letra pequeña y no invente."
            }
            Self::ScreenChecks => {
                "Al copiar un documento: dónde está en la pantalla, qué capturas lo muestran y \
                 qué dice una palabra dudosa. Preguntas sencillas sobre imágenes, muchas \
                 llamadas cortas: basta un modelo rápido que vea imágenes."
            }
            Self::Review => {
                "Une las partes copiadas a la vez y lee el documento entero: lo ordena, quita \
                 repeticiones y restos de la pantalla, corrige errores de lectura evidentes y \
                 señala las dudas. Una o dos llamadas: conviene un modelo potente."
            }
        }
    }
}

/// Who does a task. `None` in `model` or `effort`: the provider's own setting.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TaskChoice {
    pub provider: String,
    #[serde(default)]
    pub model: Option<String>,
    #[serde(default)]
    pub effort: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AiSettings {
    /// Every provider the user set up, in the order shown.
    pub providers: Vec<ProviderConfig>,
    /// Default provider: does every task without a choice of its own.
    pub text: Option<String>,
    /// Older saves: provider for screenshots. Moved into `tasks` on load.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vision: Option<String>,
    /// Tasks done by another provider or model than the default.
    #[serde(default)]
    pub tasks: BTreeMap<AiTask, TaskChoice>,
    /// Only providers that run on this computer may be used.
    #[serde(default)]
    pub local_only: bool,
    /// Language for the OCR (`es`, `en-US`…); `None`: the Windows languages.
    #[serde(default)]
    pub ocr_language: Option<String>,
    /// Where documents show the instant each part comes from.
    #[serde(default)]
    pub times: inkora_core::TimeMarks,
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
            tasks: BTreeMap::new(),
            local_only: false,
            ocr_language: None,
            times: inkora_core::TimeMarks::default(),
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

    /// The default provider.
    pub fn text_provider(&self) -> Option<&ProviderConfig> {
        self.text.as_deref().and_then(|id| self.get(id))
    }

    /// The task's own choice, if it has one whose provider still exists.
    pub fn choice(&self, task: AiTask) -> Option<&TaskChoice> {
        self.tasks
            .get(&task)
            .filter(|c| self.get(&c.provider).is_some())
    }

    /// Configuration that does `task`: its own choice (with the model and
    /// effort chosen for it) or the default provider.
    pub fn for_task(&self, task: AiTask) -> Option<ProviderConfig> {
        let Some(choice) = self.choice(task) else {
            return self.text_provider().cloned();
        };
        let mut config = self.get(&choice.provider)?.clone();
        if choice.model.is_some() {
            config.model = choice.model.clone();
        }
        if choice.effort.is_some() {
            config.effort = choice.effort.clone();
        }
        Some(config)
    }

    /// Adds any built-in provider missing from an older save and moves the
    /// old screenshot provider into the tasks.
    pub fn with_builtins(mut self) -> Self {
        for kind in ProviderKind::ALL {
            let builtin = ProviderConfig::new(kind);
            if self.get(&builtin.id).is_none() {
                self.providers.push(builtin);
            }
        }
        if let Some(vision) = self.vision.take() {
            self.tasks.entry(AiTask::Vision).or_insert(TaskChoice {
                provider: vision,
                ..Default::default()
            });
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
    fn tasks_fall_back_to_the_default_and_override_the_model() {
        let mut s = AiSettings {
            text: Some("claudecode".into()),
            ..Default::default()
        };
        s.get_mut("claudecode").unwrap().model = Some("sonnet".into());
        let map = s.for_task(AiTask::Map).unwrap();
        assert_eq!(map.kind, ProviderKind::ClaudeCode);
        assert_eq!(map.model.as_deref(), Some("sonnet"));

        // Same subscription, another model for the screenshots.
        s.tasks.insert(
            AiTask::Vision,
            TaskChoice {
                provider: "claudecode".into(),
                model: Some("haiku".into()),
                effort: None,
            },
        );
        assert_eq!(
            s.for_task(AiTask::Vision).unwrap().model.as_deref(),
            Some("haiku")
        );
        // Another subscription for the guide, with its own default model.
        s.tasks.insert(
            AiTask::Guide,
            TaskChoice {
                provider: "codex".into(),
                ..Default::default()
            },
        );
        let guide = s.for_task(AiTask::Guide).unwrap();
        assert_eq!((guide.kind, guide.model), (ProviderKind::Codex, None));
        // A choice whose provider is gone falls back to the default.
        s.tasks.insert(
            AiTask::Summary,
            TaskChoice {
                provider: "borrado".into(),
                ..Default::default()
            },
        );
        assert_eq!(
            s.for_task(AiTask::Summary).unwrap().kind,
            ProviderKind::ClaudeCode
        );
    }

    #[test]
    fn old_saves_are_upgraded_and_local_is_detected() {
        let json = r#"{"providers":[],"text":"codex","vision":"claudecode"}"#;
        let old: AiSettings = serde_json::from_str(json).unwrap();
        let s = old.with_builtins();
        assert_eq!(s.providers.len(), ProviderKind::ALL.len());
        assert_eq!(s.vision, None);
        assert_eq!(
            s.for_task(AiTask::Vision).unwrap().kind,
            ProviderKind::ClaudeCode
        );
        assert_eq!(s.for_task(AiTask::Map).unwrap().kind, ProviderKind::Codex);
        // Task keys survive a round trip.
        let back: AiSettings = serde_json::from_str(&serde_json::to_string(&s).unwrap()).unwrap();
        assert_eq!(back, s);

        let mut local = ProviderConfig::new(ProviderKind::OpenAiCompatible);
        local.base_url = Some("http://localhost:11434/v1".into());
        assert!(is_local(&local));
        local.base_url = Some("https://api.openai.com/v1".into());
        assert!(!is_local(&local));
    }
}
