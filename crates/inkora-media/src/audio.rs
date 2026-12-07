//! Audio for transcription: one track decoded straight from the file to
//! 16 kHz mono WAV with ffmpeg.
//!
//! This never goes through the player, so it runs with the window minimized,
//! the video paused or another session open, and nothing is heard.

use std::fs::File;
use std::io::{BufRead, BufReader, Read, Seek, SeekFrom};
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};

use anyhow::{Context, Result, bail};
use inkora_core::{MediaTime, MediaTrack, TrackKind};

pub const SAMPLE_RATE: u32 = 16_000;

/// The track worth transcribing: the microphone of an Inkora recording
/// (clean voice, no app sounds) or else the first audio track.
pub fn transcription_track(tracks: &[MediaTrack]) -> Option<&MediaTrack> {
    let audio = || tracks.iter().filter(|t| t.kind == TrackKind::Audio);
    audio()
        .find(|t| {
            t.label
                .as_deref()
                .is_some_and(|l| l.eq_ignore_ascii_case("mic"))
        })
        .or_else(|| audio().next())
}

/// Decodes stream `track` (container index; `None` = ffmpeg's pick) of
/// `media` into `out` as 16 kHz mono 16-bit WAV.
///
/// `progress` receives 0–1 when `duration` is known. Setting `cancel` stops
/// ffmpeg; a partial file is never left at `out`.
pub fn extract_wav(
    media: &Path,
    track: Option<u32>,
    duration: Option<MediaTime>,
    out: &Path,
    cancel: &AtomicBool,
    mut progress: impl FnMut(f32),
) -> Result<()> {
    let ffmpeg = crate::locate::ffmpeg()
        .context("no se encontró ffmpeg (ponlo en el PATH, en vendor/ffmpeg o en INKORA_FFMPEG)")?;
    let tmp = out.with_extension("wav.part");
    let map = match track {
        Some(i) => format!("0:{i}"),
        None => "0:a:0".to_string(),
    };
    let mut cmd = Command::new(ffmpeg);
    cmd.args(["-nostdin", "-v", "error", "-y", "-i"])
        .arg(media)
        .args(["-map", &map, "-vn", "-ac", "1", "-ar"])
        .arg(SAMPLE_RATE.to_string())
        .args([
            "-c:a",
            "pcm_s16le",
            "-bitexact",
            "-map_metadata",
            "-1",
            "-f",
            "wav",
            "-progress",
            "pipe:1",
            "-nostats",
        ])
        .arg(&tmp)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    crate::process::background(&mut cmd);
    let mut child = cmd.spawn().context("ejecutando ffmpeg")?;

    let stdout = child.stdout.take().expect("piped stdout");
    for line in BufReader::new(stdout).lines() {
        if cancel.load(Ordering::Relaxed) {
            let _ = child.kill();
            let _ = child.wait();
            let _ = std::fs::remove_file(&tmp);
            bail!("cancelado");
        }
        let Ok(line) = line else { break };
        // `out_time_us` is the position reached in the output, in microseconds.
        if let (Some(us), Some(total)) = (line.strip_prefix("out_time_us="), duration)
            && let Ok(us) = us.trim().parse::<u64>()
            && total.as_millis() > 0
        {
            progress((us as f32 / 1000.0 / total.as_millis() as f32).clamp(0.0, 1.0));
        }
    }
    let mut stderr = String::new();
    if let Some(mut e) = child.stderr.take() {
        let _ = e.read_to_string(&mut stderr);
    }
    let status = child.wait()?;
    if !status.success() {
        let _ = std::fs::remove_file(&tmp);
        bail!("ffmpeg no pudo extraer el audio: {}", stderr.trim());
    }
    std::fs::rename(&tmp, out)?;
    progress(1.0);
    Ok(())
}

/// Random access to the samples of a 16-bit mono WAV, as f32 in −1..1.
pub struct WavReader {
    file: File,
    data_start: u64,
    samples: u64,
}

impl WavReader {
    pub fn open(path: &Path) -> Result<Self> {
        let mut file = File::open(path).with_context(|| format!("abriendo {}", path.display()))?;
        let mut riff = [0u8; 12];
        file.read_exact(&mut riff)?;
        if &riff[0..4] != b"RIFF" || &riff[8..12] != b"WAVE" {
            bail!("{} no es un WAV", path.display());
        }
        let mut format_ok = false;
        loop {
            let mut header = [0u8; 8];
            file.read_exact(&mut header)
                .context("WAV sin bloque de datos")?;
            let size = u32::from_le_bytes(header[4..8].try_into().unwrap()) as u64;
            match &header[0..4] {
                b"fmt " => {
                    let mut fmt = vec![0u8; size as usize];
                    file.read_exact(&mut fmt)?;
                    let tag = u16::from_le_bytes([fmt[0], fmt[1]]);
                    let channels = u16::from_le_bytes([fmt[2], fmt[3]]);
                    let rate = u32::from_le_bytes(fmt[4..8].try_into().unwrap());
                    let bits = u16::from_le_bytes([fmt[14], fmt[15]]);
                    if tag != 1 || channels != 1 || rate != SAMPLE_RATE || bits != 16 {
                        bail!(
                            "WAV inesperado: formato {tag}, {channels} canales, {rate} Hz, {bits} bits"
                        );
                    }
                    format_ok = true;
                }
                b"data" => {
                    if !format_ok {
                        bail!("WAV sin bloque de formato");
                    }
                    let data_start = file.stream_position()?;
                    // ffmpeg writes the real size; trust the file length if it disagrees.
                    let available = file.metadata()?.len().saturating_sub(data_start);
                    let samples = size.min(available) / 2;
                    return Ok(Self {
                        file,
                        data_start,
                        samples,
                    });
                }
                _ => {
                    // Chunks are word-aligned.
                    file.seek(SeekFrom::Current((size + (size & 1)) as i64))?;
                }
            }
        }
    }

    pub fn len(&self) -> u64 {
        self.samples
    }

    pub fn is_empty(&self) -> bool {
        self.samples == 0
    }

    pub fn duration(&self) -> MediaTime {
        MediaTime::from_millis(self.samples * 1000 / u64::from(SAMPLE_RATE))
    }

    /// Up to `count` samples starting at sample `start`.
    pub fn read(&mut self, start: u64, count: u64) -> Result<Vec<f32>> {
        let start = start.min(self.samples);
        let count = count.min(self.samples - start);
        self.file
            .seek(SeekFrom::Start(self.data_start + start * 2))?;
        let mut bytes = vec![0u8; (count * 2) as usize];
        self.file.read_exact(&mut bytes)?;
        Ok(bytes
            .as_chunks::<2>()
            .0
            .iter()
            .map(|b| f32::from(i16::from_le_bytes(*b)) / 32_768.0)
            .collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write_wav(path: &Path, samples: &[i16]) {
        let mut bytes = Vec::new();
        let data_len = (samples.len() * 2) as u32;
        bytes.extend_from_slice(b"RIFF");
        bytes.extend_from_slice(&(36 + 8 + 4 + data_len).to_le_bytes());
        bytes.extend_from_slice(b"WAVE");
        // An extra chunk before fmt, as some muxers write.
        bytes.extend_from_slice(b"LIST");
        bytes.extend_from_slice(&4u32.to_le_bytes());
        bytes.extend_from_slice(b"INFO");
        bytes.extend_from_slice(b"fmt ");
        bytes.extend_from_slice(&16u32.to_le_bytes());
        bytes.extend_from_slice(&1u16.to_le_bytes());
        bytes.extend_from_slice(&1u16.to_le_bytes());
        bytes.extend_from_slice(&SAMPLE_RATE.to_le_bytes());
        bytes.extend_from_slice(&(SAMPLE_RATE * 2).to_le_bytes());
        bytes.extend_from_slice(&2u16.to_le_bytes());
        bytes.extend_from_slice(&16u16.to_le_bytes());
        bytes.extend_from_slice(b"data");
        bytes.extend_from_slice(&data_len.to_le_bytes());
        for s in samples {
            bytes.extend_from_slice(&s.to_le_bytes());
        }
        std::fs::write(path, bytes).unwrap();
    }

    #[test]
    fn reads_ranges_of_samples() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.wav");
        let samples: Vec<i16> = (0..32_000).map(|i| (i % 100) as i16 * 100).collect();
        write_wav(&path, &samples);
        let mut wav = WavReader::open(&path).unwrap();
        assert_eq!(wav.len(), 32_000);
        assert_eq!(wav.duration(), MediaTime::from_millis(2_000));
        let chunk = wav.read(150, 3).unwrap();
        assert_eq!(chunk.len(), 3);
        assert!((chunk[0] - 5_000.0 / 32_768.0).abs() < 1e-6);
        // Reads past the end are clipped.
        assert_eq!(wav.read(31_990, 100).unwrap().len(), 10);
        assert!(wav.read(40_000, 10).unwrap().is_empty());
    }

    #[test]
    fn prefers_the_mic_track() {
        let mut mix = MediaTrack::new(1, TrackKind::Audio);
        mix.label = Some("mix".into());
        let mut mic = MediaTrack::new(2, TrackKind::Audio);
        mic.label = Some("Mic".into());
        let video = MediaTrack::new(0, TrackKind::Video);
        let tracks = [video.clone(), mix.clone(), mic];
        assert_eq!(transcription_track(&tracks).unwrap().index, 2);
        assert_eq!(transcription_track(&[video.clone(), mix]).unwrap().index, 1);
        assert!(transcription_track(&[video]).is_none());
    }
}
