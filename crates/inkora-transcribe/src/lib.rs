//! Local transcription with whisper.cpp.
//!
//! - [`models`]: which models exist, where they live and how to download
//!   them with checksum verification.
//! - [`chunks`]: long audio is split at quiet points into ~5 minute chunks,
//!   so progress is visible and an interrupted job resumes from a chunk.
//! - [`engine`]: runs whisper on a chunk with progress and cancellation and
//!   returns segments with per-word timing.

pub mod chunks;
pub mod engine;
pub mod models;

pub use engine::{Engine, EngineOptions, Transcription};
pub use models::{ModelInfo, Models};

/// GPU backend compiled in, shown in the UI and recorded with results.
pub const fn backend() -> &'static str {
    if cfg!(feature = "cuda") {
        "cuda"
    } else if cfg!(feature = "vulkan") {
        "vulkan"
    } else {
        "cpu"
    }
}

/// Initial prompt that nudges whisper towards proper casing and punctuation
/// in the given language (see ADR 0003). `None` for auto-detection.
pub fn default_prompt(language: Option<&str>) -> Option<&'static str> {
    match language? {
        "es" => Some("Transcripción en español, con mayúsculas, tildes y puntuación correctas."),
        "en" => Some("Transcription in English, with correct capitalization and punctuation."),
        _ => None,
    }
}

/// Version of everything in this crate that changes results (prompts,
/// chunking, decoding parameters). Part of the job's input hash.
pub const PIPELINE_VERSION: u32 = 1;
