//! The transcription stage: audio → chunks → whisper → saved segments.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::AtomicBool;

use anyhow::{Context, Result, bail};
use inkora_core::{JobStage, MediaTime, Session, SessionId};
use inkora_media::audio::{self, SAMPLE_RATE, WavReader};
use inkora_transcribe::models::{self, ModelInfo, Models};
use inkora_transcribe::{Engine, EngineOptions, chunks};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::{Event, Shared, Step};

/// Share of the overall progress taken by decoding the audio.
const AUDIO_SHARE: f32 = 0.05;

pub(crate) enum Outcome {
    Done,
    /// The session no longer exists.
    Skipped,
    /// Not yet: another job must run first (it goes back to the queue).
    Deferred,
}

/// Saved in the job row after each chunk.
#[derive(Debug, Default, Serialize, Deserialize)]
struct ResumeState {
    chunks_done: usize,
    /// Detected on the first chunk and reused, so every chunk agrees.
    language: Option<String>,
}

/// Keeps the loaded model between jobs: loading turbo takes a few seconds.
#[derive(Default)]
pub(crate) struct TranscribeStage {
    engine: Option<(&'static str, Engine)>,
}

impl TranscribeStage {
    pub(crate) fn run(
        &mut self,
        shared: &Shared,
        session_id: SessionId,
        cancel: &Arc<AtomicBool>,
    ) -> Result<Outcome> {
        let (session, tracks, job) = {
            let store = shared.store();
            let Some(session) = store.session(session_id)? else {
                return Ok(Outcome::Skipped);
            };
            let tracks = store.tracks(session_id)?;
            let job = store
                .job(session_id, JobStage::Transcribe)?
                .context("falta el trabajo de transcripción")?;
            (session, tracks, job)
        };
        if !session.media.path.is_file() {
            bail!("no se encuentra el video: {}", session.media.path.display());
        }
        let track = if tracks.is_empty() {
            None // never probed: let ffmpeg pick the first audio stream
        } else {
            Some(
                audio::transcription_track(&tracks)
                    .context("el archivo no tiene audio")?
                    .index,
            )
        };
        let model = chosen_model();
        let language = job.options.language.clone();
        let input_hash = input_hash(&session, track, &model, language.as_deref());

        // A different input hash wipes the resume state (see Store::start_job).
        let state: ResumeState = {
            let store = shared.store();
            store.start_job(session_id, JobStage::Transcribe, &input_hash)?;
            let job = store.job(session_id, JobStage::Transcribe)?;
            let state = job
                .and_then(|j| j.state)
                .and_then(|s| serde_json::from_str(&s).ok())
                .unwrap_or_default();
            if matches!(state, ResumeState { chunks_done: 0, .. }) {
                store.truncate_transcript(session_id, 0)?;
            }
            state
        };

        // 1. Models (downloaded once, verified).
        let model_dir = Models::new(shared.root.join("models"));
        let model_path = model_dir.ensure(&model, cancel, |done, total| {
            shared.emit(Event::Progress {
                session: session_id,
                stage: JobStage::Transcribe,
                step: Step::Model { done, total },
                fraction: 0.0,
            });
        })?;
        let vad_path = match model_dir.ensure(&models::VAD, cancel, |_, _| {}) {
            Ok(p) => Some(p),
            Err(e) => {
                tracing::warn!("VAD model unavailable, continuing without it: {e:#}");
                None
            }
        };

        // 2. Audio, decoded from the file (not from playback).
        let session_dir = shared.root.join("sessions").join(session_id.to_string());
        std::fs::create_dir_all(&session_dir)?;
        let wav = session_dir.join(format!("audio-{}.wav", &input_hash[..12]));
        if !wav.is_file() {
            remove_old_audio(&session_dir);
            shared.emit(progress(session_id, Step::Audio, 0.0));
            audio::extract_wav(
                &session.media.path,
                track,
                session.duration,
                &wav,
                cancel,
                |p| shared.emit(progress(session_id, Step::Audio, p * AUDIO_SHARE)),
            )?;
        }
        let mut reader = WavReader::open(&wav)?;
        let total = reader.len();
        if total == 0 {
            bail!("la pista de audio está vacía");
        }
        let plan = chunks::plan(total, |start, len| reader.read(start, len))?;

        // 3. Model in memory.
        if self.engine.as_ref().is_none_or(|(id, _)| *id != model.id) {
            self.engine = None; // free the previous model first
            shared.emit(progress(session_id, Step::Loading, AUDIO_SHARE));
            let engine = Engine::load(&model_path, vad_path.as_deref())?;
            self.engine = Some((model.id, engine));
        }
        let engine = &self.engine.as_ref().expect("loaded above").1;

        // 4. Chunk by chunk, saving each one.
        let mut state = state;
        let chunk_count = plan.len();
        for (i, range) in plan.iter().enumerate().skip(state.chunks_done) {
            let samples = reader.read(range.start, range.end - range.start)?;
            let offset = MediaTime::from_millis(range.start * 1000 / u64::from(SAMPLE_RATE));
            let lang = state.language.clone().or_else(|| language.clone());
            let options = EngineOptions {
                prompt: inkora_transcribe::default_prompt(lang.as_deref()).map(str::to_owned),
                language: lang,
                threads: EngineOptions::default_threads(),
            };
            let (events, start, len) =
                (shared.events.clone(), range.start, range.end - range.start);
            let step = Step::Transcribe {
                chunk: i,
                chunks: chunk_count,
            };
            let on_progress = move |p: f32| {
                let done = start as f32 + p.clamp(0.0, 1.0) * len as f32;
                let _ = events.send(progress(
                    session_id,
                    step.clone(),
                    AUDIO_SHARE + (1.0 - AUDIO_SHARE) * done / total as f32,
                ));
            };
            on_progress(0.0);
            let result =
                engine.transcribe(&samples, offset, &options, on_progress, cancel.clone())?;

            if state.language.is_none() {
                state.language = result.language;
            }
            state.chunks_done = i + 1;
            let fraction = AUDIO_SHARE + (1.0 - AUDIO_SHARE) * range.end as f32 / total as f32;
            {
                let mut store = shared.store();
                store.save_transcript_chunk(session_id, i as u32, &result.segments)?;
                store.update_job_progress(
                    session_id,
                    JobStage::Transcribe,
                    fraction,
                    Some(&serde_json::to_string(&state)?),
                )?;
            }
            shared.emit(Event::TranscriptUpdated(session_id));
            tracing::info!(%session_id, chunk = i + 1, of = chunk_count, "chunk transcribed");
        }
        Ok(Outcome::Done)
    }
}

fn progress(session: SessionId, step: Step, fraction: f32) -> Event {
    Event::Progress {
        session,
        stage: JobStage::Transcribe,
        step,
        fraction,
    }
}

/// `INKORA_WHISPER_MODEL` (an id from the catalog) or the build's default.
pub(crate) fn chosen_model() -> ModelInfo {
    std::env::var("INKORA_WHISPER_MODEL")
        .ok()
        .and_then(|id| models::by_id(&id))
        .unwrap_or_else(models::default_model)
}

/// Everything that changes the transcript. Same hash → resume; different
/// hash → start over.
fn input_hash(
    session: &Session,
    track: Option<u32>,
    model: &ModelInfo,
    language: Option<&str>,
) -> String {
    let media = match &session.media.fingerprint {
        Some(fp) => fp.clone(),
        None => format!("{}|{:?}", session.media.path.display(), session.media.size),
    };
    let key = format!(
        "v{}|{media}|{track:?}|{}|{language:?}",
        inkora_transcribe::PIPELINE_VERSION,
        model.id
    );
    Sha256::digest(key.as_bytes())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// Audio decoded for previous inputs (another track or file version).
fn remove_old_audio(dir: &Path) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if name.starts_with("audio-") && (name.ends_with(".wav") || name.ends_with(".part")) {
            let path: PathBuf = entry.path();
            let _ = std::fs::remove_file(path);
        }
    }
}
