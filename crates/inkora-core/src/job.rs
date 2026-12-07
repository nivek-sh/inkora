use serde::{Deserialize, Serialize};

use crate::Timestamp;

/// A pipeline stage. Each session has at most one job per stage.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum JobStage {
    Transcribe,
    /// Frames, OCR and the AI outputs (map, summary, guide, custom).
    Analyze,
}

impl JobStage {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Transcribe => "transcribe",
            Self::Analyze => "analyze",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "transcribe" => Some(Self::Transcribe),
            "analyze" => Some(Self::Analyze),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum JobStatus {
    Queued,
    Running,
    Done,
    Failed,
    Cancelled,
    /// A subscription or API hit its usage limit: the job goes on by itself
    /// at [`Job::resume_at`].
    Paused,
    /// Needs the user (confirm the plan, sign in, pick a provider); the
    /// reason is in [`Job::error`].
    Waiting,
}

impl JobStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Queued => "queued",
            Self::Running => "running",
            Self::Done => "done",
            Self::Failed => "failed",
            Self::Cancelled => "cancelled",
            Self::Paused => "paused",
            Self::Waiting => "waiting",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "queued" => Some(Self::Queued),
            "running" => Some(Self::Running),
            "done" => Some(Self::Done),
            "failed" => Some(Self::Failed),
            "cancelled" => Some(Self::Cancelled),
            "paused" => Some(Self::Paused),
            "waiting" => Some(Self::Waiting),
            _ => None,
        }
    }

    /// Jobs that should run (again) when the app starts: a running job means
    /// the app was closed in the middle of it; a paused one waits for its
    /// time.
    pub fn is_pending(self) -> bool {
        matches!(self, Self::Queued | Self::Running | Self::Paused)
    }
}

/// Options for the transcription stage, chosen by the user.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct TranscribeOptions {
    /// ISO 639-1 code (`es`, `en`…) or `None` to detect it.
    pub language: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Job {
    pub stage: JobStage,
    pub status: JobStatus,
    /// 0–1.
    pub progress: f32,
    pub options: TranscribeOptions,
    /// Hash of every input that affects the result; a mismatch means start over.
    pub input_hash: Option<String>,
    /// Stage-specific resume state (JSON), e.g. how many chunks are done.
    pub state: Option<String>,
    pub error: Option<String>,
    /// When a paused job goes on.
    pub resume_at: Option<Timestamp>,
}
