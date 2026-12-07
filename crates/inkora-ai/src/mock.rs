//! A scripted provider for tests: answers come from a closure.

use std::sync::Mutex;
use std::sync::atomic::AtomicBool;

use crate::{Capabilities, Provider, ProviderConfig, ProviderKind, Request, Response, Result};

type Answer = dyn Fn(&Request) -> Result<Response> + Send + Sync;

pub struct MockProvider {
    config: ProviderConfig,
    capabilities: Capabilities,
    answer: Box<Answer>,
    /// Every request received, in order.
    pub requests: Mutex<Vec<Request>>,
}

impl MockProvider {
    pub fn new(answer: impl Fn(&Request) -> Result<Response> + Send + Sync + 'static) -> Self {
        let mut config = ProviderConfig::new(ProviderKind::OpenAiCompatible);
        config.id = "mock".into();
        config.name = "Simulado".into();
        Self {
            config,
            capabilities: Capabilities {
                vision: true,
                json_schema: true,
                local: true,
            },
            answer: Box::new(answer),
            requests: Mutex::new(Vec::new()),
        }
    }

    pub fn with_capabilities(mut self, capabilities: Capabilities) -> Self {
        self.capabilities = capabilities;
        self
    }

    /// Answers every request with this text.
    pub fn text(text: &str) -> Self {
        let text = text.to_owned();
        Self::new(move |_| {
            Ok(Response {
                text: text.clone(),
                ..Response::default()
            })
        })
    }
}

impl Provider for MockProvider {
    fn config(&self) -> &ProviderConfig {
        &self.config
    }

    fn capabilities(&self) -> Capabilities {
        self.capabilities
    }

    fn complete(&self, request: &Request, _cancel: &AtomicBool) -> Result<Response> {
        self.requests
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(request.clone());
        (self.answer)(request)
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use super::*;
    use crate::{Capabilities, complete_json};

    #[derive(serde::Deserialize, Debug, PartialEq)]
    struct Answer {
        n: u32,
    }

    #[test]
    fn complete_json_retries_once_with_the_error() {
        let calls = AtomicUsize::new(0);
        let mock = MockProvider::new(move |req| {
            let text = if calls.fetch_add(1, Ordering::SeqCst) == 0 {
                "no sé".to_owned()
            } else {
                assert!(req.prompt.contains("no se pudo usar"));
                "```json\n{\"n\": 7}\n```".to_owned()
            };
            Ok(Response {
                text,
                ..Response::default()
            })
        })
        .with_capabilities(Capabilities::default());
        let dir = tempfile::tempdir().unwrap();
        let req = Request::new("sys", "pide", dir.path())
            .with_schema("answer", serde_json::json!({"type": "object"}));
        let (a, _) = complete_json::<Answer>(&mock, &req, &AtomicBool::new(false)).unwrap();
        assert_eq!(a, Answer { n: 7 });
        let reqs = mock.requests.lock().unwrap();
        assert_eq!(reqs.len(), 2);
        // Without native schemas, the schema goes into the prompt.
        assert!(reqs[0].prompt.contains("JSON Schema"));
    }
}
