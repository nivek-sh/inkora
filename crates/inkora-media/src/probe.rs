//! Media probing with `ffprobe` run as a subprocess.

use std::path::Path;
use std::process::Command;

use inkora_core::{MediaInfo, MediaTime, MediaTrack, TrackKind};
use serde::Deserialize;

#[derive(Debug, thiserror::Error)]
pub enum ProbeError {
    #[error("no se encontró ffprobe (ponlo en el PATH, en vendor/ffmpeg o en INKORA_FFPROBE)")]
    NotFound,
    #[error("no se pudo ejecutar ffprobe: {0}")]
    Spawn(#[from] std::io::Error),
    #[error("ffprobe no reconoce el archivo: {0}")]
    Failed(String),
    #[error("salida de ffprobe inválida: {0}")]
    Parse(#[from] serde_json::Error),
}

/// Duration and streams of `path`.
pub fn probe(path: &Path) -> Result<MediaInfo, ProbeError> {
    let ffprobe = crate::locate::ffprobe().ok_or(ProbeError::NotFound)?;
    let mut cmd = Command::new(ffprobe);
    cmd.args([
        "-v",
        "error",
        "-print_format",
        "json",
        "-show_format",
        "-show_streams",
    ])
    .arg(path);
    hide_console(&mut cmd);
    let out = cmd.output()?;
    if !out.status.success() {
        let msg = String::from_utf8_lossy(&out.stderr).trim().to_owned();
        return Err(ProbeError::Failed(if msg.is_empty() {
            format!("código {}", out.status)
        } else {
            msg
        }));
    }
    let info = parse(&out.stdout)?;
    if info.tracks.is_empty() {
        return Err(ProbeError::Failed(
            "no tiene pistas de audio ni video".into(),
        ));
    }
    Ok(info)
}

/// Keeps the GUI app from flashing a console window for each subprocess.
fn hide_console(cmd: &mut Command) {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    #[cfg(not(windows))]
    let _ = cmd;
}

#[derive(Deserialize)]
struct Output {
    #[serde(default)]
    streams: Vec<Stream>,
    format: Option<Format>,
}

#[derive(Deserialize)]
struct Format {
    duration: Option<String>,
}

#[derive(Deserialize)]
struct Stream {
    index: u32,
    codec_type: Option<String>,
    codec_name: Option<String>,
    width: Option<u32>,
    height: Option<u32>,
    avg_frame_rate: Option<String>,
    channels: Option<u32>,
    sample_rate: Option<String>,
    duration: Option<String>,
    #[serde(default)]
    disposition: Disposition,
    #[serde(default)]
    tags: Tags,
}

#[derive(Deserialize, Default)]
struct Disposition {
    #[serde(default)]
    attached_pic: u8,
}

#[derive(Deserialize, Default)]
struct Tags {
    title: Option<String>,
    language: Option<String>,
}

pub(crate) fn parse(json: &[u8]) -> Result<MediaInfo, serde_json::Error> {
    let out: Output = serde_json::from_slice(json)?;
    let mut duration = out
        .format
        .and_then(|f| f.duration)
        .and_then(|d| d.parse::<f64>().ok())
        .map(MediaTime::from_secs_f64);

    let mut tracks = Vec::new();
    for s in out.streams {
        let kind = match s.codec_type.as_deref() {
            // Cover art in audio files is a one-frame "video" stream.
            Some("video") if s.disposition.attached_pic == 1 => TrackKind::Other,
            Some(kind) => TrackKind::parse(kind),
            None => TrackKind::Other,
        };
        if duration.is_none() {
            duration = s
                .duration
                .as_deref()
                .and_then(|d| d.parse::<f64>().ok())
                .map(MediaTime::from_secs_f64);
        }
        tracks.push(MediaTrack {
            index: s.index,
            kind,
            codec: s.codec_name,
            label: s.tags.title,
            language: s.tags.language.filter(|l| l != "und"),
            width: s.width,
            height: s.height,
            fps: s.avg_frame_rate.as_deref().and_then(parse_rate),
            channels: s.channels,
            sample_rate: s.sample_rate.and_then(|r| r.parse().ok()),
        });
    }
    Ok(MediaInfo { duration, tracks })
}

/// `"30000/1001"` → 29.97. `"0/0"` (unknown) → `None`.
fn parse_rate(rate: &str) -> Option<f64> {
    let (num, den) = rate.split_once('/')?;
    let (num, den): (f64, f64) = (num.parse().ok()?, den.parse().ok()?);
    (num > 0.0 && den > 0.0).then(|| num / den)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Trimmed output of `ffprobe -show_format -show_streams` for an Inkora
    /// recording: H.264 + three AAC tracks.
    const RECORDING: &str = r#"{
      "streams": [
        { "index": 0, "codec_name": "h264", "codec_type": "video", "width": 1920, "height": 1080,
          "avg_frame_rate": "30000/1001", "disposition": { "attached_pic": 0 } },
        { "index": 1, "codec_name": "aac", "codec_type": "audio", "sample_rate": "48000",
          "channels": 2, "avg_frame_rate": "0/0", "tags": { "title": "mix", "language": "und" } },
        { "index": 2, "codec_name": "aac", "codec_type": "audio", "sample_rate": "48000",
          "channels": 1, "tags": { "title": "mic", "language": "spa" } }
      ],
      "format": { "duration": "12.033000", "format_name": "matroska,webm" }
    }"#;

    #[test]
    fn parses_tracks_and_duration() {
        let info = parse(RECORDING.as_bytes()).unwrap();
        assert_eq!(info.duration, Some(MediaTime::from_millis(12_033)));
        assert_eq!(info.tracks.len(), 3);
        let video = &info.tracks[0];
        assert_eq!(video.kind, TrackKind::Video);
        assert_eq!((video.width, video.height), (Some(1920), Some(1080)));
        assert!((video.fps.unwrap() - 29.97).abs() < 0.01);
        let mix = &info.tracks[1];
        assert_eq!(mix.label.as_deref(), Some("mix"));
        assert_eq!(mix.language, None);
        assert_eq!(mix.fps, None);
        assert_eq!(info.tracks[2].sample_rate, Some(48_000));
        assert_eq!(info.tracks[2].language.as_deref(), Some("spa"));
        assert!(info.has_video());
        assert_eq!(info.audio_tracks().count(), 2);
    }

    #[test]
    fn cover_art_is_not_video() {
        let json = r#"{
          "streams": [
            { "index": 0, "codec_type": "audio", "codec_name": "mp3", "duration": "600.5" },
            { "index": 1, "codec_type": "video", "codec_name": "mjpeg",
              "disposition": { "attached_pic": 1 } }
          ],
          "format": {}
        }"#;
        let info = parse(json.as_bytes()).unwrap();
        assert!(!info.has_video());
        assert_eq!(info.duration, Some(MediaTime::from_millis(600_500)));
    }
}
