use std::path::PathBuf;

use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::{MediaTime, Note};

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

/// "Record" and "Import video" produce the same kind of session; only the
/// origin of the media differs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SessionSource {
    Recorded,
    Imported,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Session {
    pub id: SessionId,
    pub title: String,
    pub source: SessionSource,
    pub media_path: PathBuf,
    pub duration: Option<MediaTime>,
    pub notes: Vec<Note>,
}

impl Session {
    pub fn new(title: impl Into<String>, source: SessionSource, media_path: PathBuf) -> Self {
        Self {
            id: SessionId::new(),
            title: title.into(),
            source,
            media_path,
            duration: None,
            notes: Vec::new(),
        }
    }

    pub fn add_note(&mut self, note: Note) {
        crate::note::insert_sorted(&mut self.notes, note);
    }
}
