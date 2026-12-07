//! Video frames with ffmpeg, straight from the file (never through the
//! player): a cheap low-resolution pass over the whole video to find visual
//! changes, and full-resolution stills at chosen instants.

use std::io::{BufReader, Read};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};

use anyhow::{Context, Result, bail};
use inkora_core::MediaTime;

/// Size of the grayscale thumbnails of [`sample_gray`].
pub const THUMB_W: usize = 128;
pub const THUMB_H: usize = 72;

/// A grayscale thumbnail of the video at `t`.
#[derive(Debug, Clone)]
pub struct Thumb {
    pub t: MediaTime,
    /// `THUMB_W × THUMB_H` bytes, row by row.
    pub pixels: Vec<u8>,
}

fn ffmpeg() -> Result<std::path::PathBuf> {
    crate::locate::ffmpeg()
        .context("no se encontró ffmpeg (ponlo en el PATH, en vendor/ffmpeg o en INKORA_FFMPEG)")
}

fn secs(t: MediaTime) -> String {
    format!("{:.3}", t.as_millis() as f64 / 1000.0)
}

/// Decodes the first video stream once, keeping one small grayscale
/// thumbnail every `interval`. Cheap enough to run over a whole video.
///
/// `progress` gets 0–1 when `duration` is known.
pub fn sample_gray(
    media: &Path,
    interval: MediaTime,
    duration: Option<MediaTime>,
    cancel: &AtomicBool,
    mut progress: impl FnMut(f32),
    mut on_thumb: impl FnMut(Thumb),
) -> Result<()> {
    let step = interval.as_millis().max(100);
    let fps = 1000.0 / step as f64;
    let mut cmd = Command::new(ffmpeg()?);
    cmd.args(["-nostdin", "-v", "error", "-i"])
        .arg(media)
        .args(["-map", "0:v:0", "-an", "-sn", "-vf"])
        .arg(format!(
            "fps={fps:.6},scale={THUMB_W}:{THUMB_H}:flags=area,format=gray"
        ))
        .args(["-f", "rawvideo", "pipe:1"])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    crate::process::background(&mut cmd);
    let mut child = cmd.spawn().context("ejecutando ffmpeg")?;
    let mut stdout = BufReader::new(child.stdout.take().expect("piped"));
    let mut stderr = child.stderr.take().expect("piped");
    let err_thread = std::thread::spawn(move || {
        let mut s = String::new();
        let _ = stderr.read_to_string(&mut s);
        s
    });
    let expected = duration.map(|d| (d.as_millis() / step).max(1));
    let mut buf = vec![0u8; THUMB_W * THUMB_H];
    let mut i = 0u64;
    loop {
        if cancel.load(Ordering::Relaxed) {
            let _ = child.kill();
            let _ = child.wait();
            bail!("cancelado");
        }
        match stdout.read_exact(&mut buf) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::UnexpectedEof => break,
            Err(e) => return Err(e).context("leyendo fotogramas de ffmpeg"),
        }
        on_thumb(Thumb {
            t: MediaTime::from_millis(i * step),
            pixels: buf.clone(),
        });
        i += 1;
        if let Some(n) = expected {
            progress((i as f32 / n as f32).min(1.0));
        }
    }
    let status = child.wait()?;
    let err = err_thread.join().unwrap_or_default();
    if !status.success() && i == 0 {
        bail!("ffmpeg no pudo leer el video: {}", err.trim());
    }
    Ok(())
}

/// Saves the frame at `t` as a JPEG no wider than `max_width`.
pub fn extract_jpeg(media: &Path, t: MediaTime, out: &Path, max_width: u32) -> Result<()> {
    if let Some(dir) = out.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let tmp = out.with_extension("part.jpg");
    let mut cmd = Command::new(ffmpeg()?);
    cmd.args(["-nostdin", "-v", "error", "-y", "-ss"])
        .arg(secs(t))
        .arg("-i")
        .arg(media)
        .args(["-map", "0:v:0", "-frames:v", "1", "-vf"])
        .arg(format!("scale='min(iw,{max_width})':-2"))
        .args(["-q:v", "2"])
        .arg(&tmp)
        .stdout(Stdio::null())
        .stderr(Stdio::piped());
    crate::process::background(&mut cmd);
    let out_ = cmd.output().context("ejecutando ffmpeg")?;
    if !out_.status.success() || !tmp.is_file() {
        let _ = std::fs::remove_file(&tmp);
        bail!(
            "ffmpeg no pudo extraer el fotograma en {t}: {}",
            String::from_utf8_lossy(&out_.stderr).trim()
        );
    }
    std::fs::rename(&tmp, out)?;
    Ok(())
}

/// Frames every `interval` between `start` and `end`, as JPEGs in `dir`
/// (one ffmpeg pass). Used where text on screen must be read densely.
pub fn extract_sequence(
    media: &Path,
    start: MediaTime,
    end: MediaTime,
    interval: MediaTime,
    dir: &Path,
    max_width: u32,
    cancel: &AtomicBool,
) -> Result<Vec<(MediaTime, PathBuf)>> {
    std::fs::create_dir_all(dir)?;
    let step = interval.as_millis().max(100);
    let fps = 1000.0 / step as f64;
    let pattern = dir.join("seq-%06d.jpg");
    let mut cmd = Command::new(ffmpeg()?);
    cmd.args(["-nostdin", "-v", "error", "-y", "-ss"])
        .arg(secs(start))
        .arg("-to")
        .arg(secs(end))
        .arg("-i")
        .arg(media)
        .args(["-map", "0:v:0", "-vf"])
        .arg(format!("fps={fps:.6},scale='min(iw,{max_width})':-2"))
        .args(["-q:v", "2", "-start_number", "0"])
        .arg(&pattern)
        .stdout(Stdio::null())
        .stderr(Stdio::piped());
    crate::process::background(&mut cmd);
    let mut child = cmd.spawn().context("ejecutando ffmpeg")?;
    loop {
        if let Some(status) = child.try_wait()? {
            if !status.success() {
                let mut err = String::new();
                if let Some(mut e) = child.stderr.take() {
                    let _ = e.read_to_string(&mut err);
                }
                bail!("ffmpeg no pudo extraer los fotogramas: {}", err.trim());
            }
            break;
        }
        if cancel.load(Ordering::Relaxed) {
            let _ = child.kill();
            let _ = child.wait();
            bail!("cancelado");
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    let mut out = Vec::new();
    for i in 0.. {
        let path = dir.join(format!("seq-{i:06}.jpg"));
        if !path.is_file() {
            break;
        }
        out.push((
            MediaTime::from_millis(start.as_millis() + i as u64 * step),
            path,
        ));
    }
    Ok(out)
}
