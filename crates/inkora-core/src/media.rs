use serde::{Deserialize, Serialize};

use crate::MediaTime;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TrackKind {
    Video,
    Audio,
    Subtitle,
    Other,
}

impl TrackKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Video => "video",
            Self::Audio => "audio",
            Self::Subtitle => "subtitle",
            Self::Other => "other",
        }
    }

    pub fn parse(s: &str) -> Self {
        match s {
            "video" => Self::Video,
            "audio" => Self::Audio,
            "subtitle" => Self::Subtitle,
            _ => Self::Other,
        }
    }
}

/// One stream of the media file, as reported by the probe.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MediaTrack {
    /// Stream index inside the container.
    pub index: u32,
    pub kind: TrackKind,
    pub codec: Option<String>,
    /// Stream title, e.g. `mic` or `app` in Inkora recordings.
    pub label: Option<String>,
    pub language: Option<String>,
    pub width: Option<u32>,
    pub height: Option<u32>,
    pub fps: Option<f64>,
    pub channels: Option<u32>,
    pub sample_rate: Option<u32>,
}

impl MediaTrack {
    pub fn new(index: u32, kind: TrackKind) -> Self {
        Self {
            index,
            kind,
            codec: None,
            label: None,
            language: None,
            width: None,
            height: None,
            fps: None,
            channels: None,
            sample_rate: None,
        }
    }
}

/// What a probe learns about a media file.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct MediaInfo {
    pub duration: Option<MediaTime>,
    pub tracks: Vec<MediaTrack>,
}

impl MediaInfo {
    pub fn has_video(&self) -> bool {
        self.tracks.iter().any(|t| t.kind == TrackKind::Video)
    }

    pub fn audio_tracks(&self) -> impl Iterator<Item = &MediaTrack> {
        self.tracks.iter().filter(|t| t.kind == TrackKind::Audio)
    }
}
