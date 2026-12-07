//! Calls to the AI providers from the analysis: which provider does what,
//! retries of passing trouble, usage limits turned into pauses, missing
//! sign-ins into "waiting for the user", and a log line per call.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use anyhow::Result;
use inkora_ai::{AiError, AiSettings, Provider, Request, Response};
use inkora_core::{SessionId, Timestamp};
use inkora_store::AiRun;
use serde::de::DeserializeOwned;

use super::Stop;
use crate::Shared;

/// Waits before retrying an unavailable provider.
const RETRY_WAITS: [Duration; 2] = [Duration::from_secs(10), Duration::from_secs(60)];

/// A usage limit with no reset time: try again after this long.
const DEFAULT_PAUSE: Duration = Duration::from_secs(30 * 60);

pub(crate) struct Ai {
    pub text: Box<dyn Provider>,
    /// `None`: the text provider also does the screenshots.
    vision: Option<Box<dyn Provider>>,
    work_root: PathBuf,
}

impl Ai {
    /// The providers chosen in the settings, or why the user must step in.
    pub fn from_settings(settings: &AiSettings, work_root: &Path) -> Result<Self, Stop> {
        let text = settings.text_provider().ok_or_else(|| {
            Stop::Waiting(
                "Elige un proveedor de IA en Ajustes → IA para analizar la sesión.".into(),
            )
        })?;
        let check_local = |c: &inkora_ai::ProviderConfig| {
            if settings.local_only && !inkora_ai::settings::is_local(c) {
                Err(Stop::Waiting(format!(
                    "El modo solo local está activo y {} no es local. Elige un modelo local en Ajustes → IA.",
                    c.name
                )))
            } else {
                Ok(())
            }
        };
        check_local(text)?;
        let vision = match settings.vision_provider() {
            Some(v) if v.id != text.id => {
                check_local(v)?;
                Some(inkora_ai::provider(v.clone()))
            }
            _ => None,
        };
        Ok(Self {
            text: inkora_ai::provider(text.clone()),
            vision,
            work_root: work_root.to_path_buf(),
        })
    }

    pub fn vision(&self) -> &dyn Provider {
        self.vision.as_deref().unwrap_or(self.text.as_ref())
    }

    /// Identifies the providers and models, for the input hash.
    pub fn fingerprint(&self) -> String {
        let id = |p: &dyn Provider| {
            let c = p.config();
            format!("{}:{:?}:{:?}:{:?}", c.id, c.model, c.effort, c.base_url)
        };
        format!("{}|{}", id(self.text.as_ref()), id(self.vision()))
    }

    /// Empty work folder for a step; CLI agents run there.
    pub fn work_dir(&self, step: &str) -> Result<PathBuf> {
        let dir = self.work_root.join(step);
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir)?;
        Ok(dir)
    }

    /// Asks `provider` for JSON parsed into `T`.
    #[allow(clippy::too_many_arguments)]
    pub fn json<T: DeserializeOwned>(
        &self,
        shared: &Shared,
        session: SessionId,
        step: &str,
        provider: &dyn Provider,
        mut request: Request,
        cancel: &AtomicBool,
    ) -> Result<(T, Response)> {
        if !request.images.is_empty() && !provider.capabilities().vision {
            request.images.clear();
            request.prompt.push_str(
                "\n\n(El modelo no recibe las capturas: guíate por el texto leído en ellas.)",
            );
        }
        let mut attempt = 0;
        loop {
            let started = Instant::now();
            let started_at = Timestamp::now();
            let result = inkora_ai::complete_json::<T>(provider, &request, cancel);
            let (status, error) = match &result {
                Ok(_) => ("ok", None),
                Err(AiError::UsageLimit { .. }) => {
                    ("limit", result.as_ref().err().map(|e| e.to_string()))
                }
                Err(e) => ("error", Some(e.to_string())),
            };
            let run = AiRun {
                session: Some(session),
                step: step.to_string(),
                provider: provider.config().name.clone(),
                model: result
                    .as_ref()
                    .ok()
                    .and_then(|(_, r)| r.model.clone())
                    .or_else(|| provider.config().model.clone()),
                started_at,
                duration_ms: started.elapsed().as_millis() as u64,
                status: status.into(),
                error,
                prompt_chars: request.system.len() + request.prompt.len(),
                images: request.images.len(),
                output_chars: result.as_ref().map_or(0, |(_, r)| r.text.len()),
            };
            if let Err(e) = shared.store().log_ai_run(&run) {
                tracing::warn!("logging AI call: {e}");
            }
            match result {
                Ok(ok) => return Ok(ok),
                Err(AiError::Cancelled) => anyhow::bail!("cancelado"),
                Err(AiError::UsageLimit { message, resets_at }) => {
                    let until = resets_at
                        .filter(|at| *at > Timestamp::now().0)
                        // A minute of margin after the reset.
                        .map(|at| Timestamp(at + 60_000))
                        .unwrap_or_else(|| {
                            Timestamp(Timestamp::now().0 + DEFAULT_PAUSE.as_millis() as i64)
                        });
                    return Err(Stop::Paused {
                        until,
                        reason: format!("{}: límite de uso ({message})", provider.config().name),
                    }
                    .into());
                }
                Err(
                    e @ (AiError::NotSignedIn(_) | AiError::NotInstalled(_) | AiError::Config(_)),
                ) => {
                    return Err(Stop::Waiting(format!("{}: {e}", provider.config().name)).into());
                }
                Err(e) if e.is_transient() && attempt < RETRY_WAITS.len() => {
                    tracing::warn!(step, "AI call failed, retrying: {e}");
                    sleep(RETRY_WAITS[attempt], cancel)?;
                    attempt += 1;
                }
                Err(e) if e.is_transient() => {
                    // Still down after the retries: try again later by itself.
                    return Err(Stop::Paused {
                        until: Timestamp(Timestamp::now().0 + 10 * 60_000),
                        reason: format!("{}: {e}", provider.config().name),
                    }
                    .into());
                }
                Err(e) => {
                    return Err(anyhow::Error::new(e)
                        .context(format!("{} en el paso «{step}»", provider.config().name)));
                }
            }
        }
    }
}

fn sleep(d: Duration, cancel: &AtomicBool) -> Result<()> {
    let end = Instant::now() + d;
    while Instant::now() < end {
        if cancel.load(Ordering::Relaxed) {
            anyhow::bail!("cancelado");
        }
        std::thread::sleep(Duration::from_millis(200));
    }
    Ok(())
}
