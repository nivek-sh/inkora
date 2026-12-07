use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::MediaTime;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct NoteId(pub Uuid);

impl NoteId {
    pub fn new() -> Self {
        Self(Uuid::new_v4())
    }
}

impl Default for NoteId {
    fn default() -> Self {
        Self::new()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum NoteKind {
    #[default]
    Note,
    /// A quick bookmark with no text required.
    Marker,
    /// Something the user wants the AI to answer from the recording.
    Question,
}

/// Where the note was written. Live notes are strong hints for the AI: the
/// user flagged that moment while it was happening.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NoteOrigin {
    Live,
    Review,
}

impl NoteKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Note => "note",
            Self::Marker => "marker",
            Self::Question => "question",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "note" => Some(Self::Note),
            "marker" => Some(Self::Marker),
            "question" => Some(Self::Question),
            _ => None,
        }
    }
}

impl NoteOrigin {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Live => "live",
            Self::Review => "review",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "live" => Some(Self::Live),
            "review" => Some(Self::Review),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Note {
    pub id: NoteId,
    pub t: MediaTime,
    pub text: String,
    pub kind: NoteKind,
    pub origin: NoteOrigin,
}

impl Note {
    pub fn new(t: MediaTime, text: impl Into<String>, origin: NoteOrigin) -> Self {
        Self {
            id: NoteId::new(),
            t,
            text: text.into(),
            kind: NoteKind::Note,
            origin,
        }
    }
}

/// Keeps notes ordered by media time; notes at the same instant keep the
/// order they were written in.
pub fn insert_sorted(notes: &mut Vec<Note>, note: Note) {
    let idx = notes.partition_point(|n| n.t <= note.t);
    notes.insert(idx, note);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn insert_sorted_is_stable_by_time() {
        let mut notes = Vec::new();
        let t = MediaTime::from_millis;
        insert_sorted(&mut notes, Note::new(t(5_000), "b", NoteOrigin::Review));
        insert_sorted(&mut notes, Note::new(t(1_000), "a", NoteOrigin::Review));
        insert_sorted(&mut notes, Note::new(t(5_000), "c", NoteOrigin::Live));
        let texts: Vec<_> = notes.iter().map(|n| n.text.as_str()).collect();
        assert_eq!(texts, ["a", "b", "c"]);
    }

    #[test]
    fn serializes_t_as_millis() {
        let note = Note::new(MediaTime::from_millis(522_000), "x", NoteOrigin::Live);
        let json = serde_json::to_value(&note).unwrap();
        assert_eq!(json["t"], 522_000);
        assert_eq!(json["origin"], "live");
    }
}
