//! whisper.cpp through `whisper-rs`.

use std::ffi::c_void;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use anyhow::{Context, Result, bail};
use inkora_core::{MediaTime, TranscriptSegment, Word};
use whisper_rs::{FullParams, SamplingStrategy, WhisperContext, WhisperContextParameters};

/// whisper.cpp abort callback: `data` points at the job's cancel flag.
unsafe extern "C" fn should_abort(data: *mut c_void) -> bool {
    // SAFETY: set in `Engine::transcribe` to an `AtomicBool` that stays alive
    // for the whole call.
    unsafe { (*(data as *const AtomicBool)).load(Ordering::Relaxed) }
}

pub struct EngineOptions {
    /// ISO 639-1 code, or `None` to detect it.
    pub language: Option<String>,
    pub prompt: Option<String>,
    pub threads: i32,
}

impl EngineOptions {
    /// On CPU, half the cores so the computer stays usable while it runs.
    pub fn default_threads() -> i32 {
        let cores = std::thread::available_parallelism().map_or(4, |n| n.get());
        if crate::backend() == "cpu" {
            (cores / 2).clamp(1, 8) as i32
        } else {
            4
        }
    }
}

pub struct Transcription {
    pub segments: Vec<TranscriptSegment>,
    /// Language whisper used (detected when none was given).
    pub language: Option<String>,
}

pub struct Engine {
    ctx: WhisperContext,
    vad_model: Option<String>,
}

impl Engine {
    /// Loads a ggml model. `vad_model` enables Silero VAD when given.
    pub fn load(model: &Path, vad_model: Option<&Path>) -> Result<Self> {
        static LOGGING: std::sync::Once = std::sync::Once::new();
        // Route whisper.cpp's chatter to `tracing` instead of stderr.
        LOGGING.call_once(whisper_rs::install_logging_hooks);
        let path = model.to_str().context("ruta del modelo no es UTF-8")?;
        let ctx = WhisperContext::new_with_params(path, WhisperContextParameters::default())
            .with_context(|| format!("cargando el modelo {}", model.display()))?;
        Ok(Self {
            ctx,
            vad_model: vad_model.and_then(|p| p.to_str()).map(str::to_owned),
        })
    }

    /// Transcribes `samples` (16 kHz mono) that start at `offset` in the
    /// media. `progress` receives 0–1; setting `cancel` aborts.
    pub fn transcribe(
        &self,
        samples: &[f32],
        offset: MediaTime,
        options: &EngineOptions,
        progress: impl FnMut(f32) + 'static,
        cancel: Arc<AtomicBool>,
    ) -> Result<Transcription> {
        let mut state = self
            .ctx
            .create_state()
            .context("creando el estado de whisper")?;
        let mut params = FullParams::new(SamplingStrategy::Greedy { best_of: 1 });
        params.set_language(Some(options.language.as_deref().unwrap_or("auto")));
        params.set_n_threads(options.threads);
        if let Some(prompt) = &options.prompt {
            params.set_initial_prompt(prompt);
        }
        // Per-token timing for words; segments limited to ~one sentence so
        // the panel follows playback closely (ADR 0003).
        params.set_token_timestamps(true);
        params.set_max_len(120);
        params.set_split_on_word(true);
        // No "[Música]" or "(aplausos)" lines.
        params.set_suppress_nst(true);
        if let Some(vad) = &self.vad_model {
            params.set_vad_model_path(Some(vad));
            params.enable_vad(true);
        }
        params.set_print_special(false);
        params.set_print_progress(false);
        params.set_print_realtime(false);
        params.set_print_timestamps(false);

        let mut progress = progress;
        params.set_progress_callback_safe(move |pct: i32| progress(pct as f32 / 100.0));
        // Not `set_abort_callback_safe`: in whisper-rs 0.16 it registers the
        // trampoline for the wrong type and returns garbage, which makes
        // whisper abort the encoder ("Error code: -6"). The raw API with a
        // pointer to the flag is simpler anyway.
        // SAFETY: `cancel` outlives `state.full` below, which is the only
        // place whisper calls the callback.
        unsafe {
            params.set_abort_callback(Some(should_abort));
            params.set_abort_callback_user_data(Arc::as_ptr(&cancel) as *mut c_void);
        }

        let result = state.full(params, samples);
        if cancel.load(Ordering::Relaxed) {
            bail!("cancelado");
        }
        result.context("whisper falló al transcribir")?;

        let eot = self.ctx.token_eot();
        let offset_ms = offset.as_millis();
        // whisper reports centiseconds from the start of `samples`.
        let at = |cs: i64| MediaTime::from_millis(offset_ms + cs.max(0) as u64 * 10);
        let mut segments = Vec::new();
        for seg in state.as_iter() {
            let text = seg.to_str_lossy()?.trim().to_string();
            if text.is_empty() {
                continue;
            }
            let mut words: Vec<Word> = Vec::new();
            let mut probs: Vec<Vec<f32>> = Vec::new();
            for i in 0..seg.n_tokens() {
                let Some(token) = seg.get_token(i) else {
                    continue;
                };
                if token.token_id() >= eot {
                    continue; // timestamps and other special tokens
                }
                let piece = token.to_str_lossy()?.into_owned();
                let data = token.token_data();
                // A leading space starts a new word; anything else continues it.
                if piece.starts_with(' ') || words.is_empty() {
                    words.push(Word {
                        start: at(data.t0),
                        end: at(data.t1),
                        text: piece.trim_start().to_string(),
                        prob: 0.0,
                    });
                    probs.push(vec![data.p]);
                } else if let (Some(w), Some(p)) = (words.last_mut(), probs.last_mut()) {
                    w.text.push_str(&piece);
                    w.end = at(data.t1);
                    p.push(data.p);
                }
            }
            for (w, p) in words.iter_mut().zip(&probs) {
                w.prob = p.iter().sum::<f32>() / p.len() as f32;
            }
            words.retain(|w| !w.text.trim().is_empty());
            let confidence = (!words.is_empty())
                .then(|| words.iter().map(|w| w.prob).sum::<f32>() / words.len() as f32);
            segments.push(TranscriptSegment {
                start: at(seg.start_timestamp()),
                end: at(seg.end_timestamp()),
                text,
                confidence,
                words,
            });
        }
        let language = whisper_rs::get_lang_str(state.full_lang_id_from_state()).map(str::to_owned);
        Ok(Transcription { segments, language })
    }
}
