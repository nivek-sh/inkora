use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::MediaTime;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct SessionId(pub Uuid);

impl SessionId {
    pub fn new() -> Self {
        Self(Uuid::new_v4())
    }
}

impl Default for SessionId {
    fn default() -> Self {
        Self::new()
    }
}

impl std::fmt::Display for SessionId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.0.fmt(f)
    }
}

/// "Record" and "Import video" produce the same kind of session; only the
/// origin of the media differs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SessionSource {
    Recorded,
    Imported,
}

impl SessionSource {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Recorded => "recorded",
            Self::Imported => "imported",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "recorded" => Some(Self::Recorded),
            "imported" => Some(Self::Imported),
            _ => None,
        }
    }
}

/// Wall-clock instant stored as milliseconds since the Unix epoch.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default, Serialize, Deserialize,
)]
#[serde(transparent)]
pub struct Timestamp(pub i64);

impl Timestamp {
    pub fn now() -> Self {
        let ms = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX));
        Self(ms)
    }
}

/// The media file a session points at. Imported videos are referenced in
/// place, so size and fingerprint let Inkora notice when the file moved or
/// changed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MediaRef {
    pub path: PathBuf,
    pub size: Option<u64>,
    /// Hash of the size plus the first and last MiB; see `inkora-media`.
    pub fingerprint: Option<String>,
}

impl MediaRef {
    pub fn new(path: PathBuf) -> Self {
        Self {
            path,
            size: None,
            fingerprint: None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Session {
    pub id: SessionId,
    pub title: String,
    pub source: SessionSource,
    pub media: MediaRef,
    pub duration: Option<MediaTime>,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}

impl Session {
    pub fn new(title: impl Into<String>, source: SessionSource, media: MediaRef) -> Self {
        let now = Timestamp::now();
        Self {
            id: SessionId::new(),
            title: title.into(),
            source,
            media,
            duration: None,
            created_at: now,
            updated_at: now,
        }
    }
}
