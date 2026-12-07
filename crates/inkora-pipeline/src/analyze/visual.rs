//! The local, visual half of the analysis: where the screen changes, the
//! screenshots each moment needs, their OCR and the highlighted copies.

use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;

use anyhow::{Context, Result};
use inkora_core::{MediaTime, Moment, MomentKind, Rect, SessionId};
use inkora_media::frames::{self, Thumb};
use inkora_store::{NewFrame, Store};
use inkora_vision::changes::{changes_from_scores, difference};
use inkora_vision::ocr::OcrText;
use inkora_vision::stitch::DocLine;
use inkora_vision::{VisualChange, image_ops};
use serde::{Deserialize, Serialize};

/// One thumbnail every half second.
pub(crate) const SAMPLE_MS: u64 = 500;
/// Share of changed pixels that counts as a change on screen: a few words
/// (a value in a dropdown) on a 128×72 thumbnail.
const CHANGE_FLOOR: f32 = 0.0008;
/// Share of changed pixels that counts as movement (scrolling).
const MOTION_FLOOR: f32 = 0.01;
/// Bump when the index is computed differently: cached ones are redone.
const INDEX_VERSION: u32 = 2;
/// Screenshots are kept up to this width.
const FRAME_WIDTH: u32 = 1920;

/// Saved in the work folder so a resumed or repeated analysis skips the pass
/// over the video.
#[derive(Debug, Serialize, Deserialize)]
pub(crate) struct VisualIndex {
    /// Identifies the media file the index was made from.
    pub key: String,
    /// Share of pixels changed since the previous thumbnail, one per
    /// [`SAMPLE_MS`].
    pub motion: Vec<f32>,
    pub changes: Vec<VisualChange>,
}

impl VisualIndex {
    /// Stretches with continuous movement (scrolling, typing), merged across
    /// pauses of up to 1.5 s and at least 2 s long.
    pub fn movement(&self, range: (MediaTime, MediaTime)) -> Vec<(MediaTime, MediaTime)> {
        let mut out: Vec<(u64, u64)> = Vec::new();
        for (i, &m) in self.motion.iter().enumerate() {
            let t = i as u64 * SAMPLE_MS;
            if m < MOTION_FLOOR || t < range.0.as_millis() || t > range.1.as_millis() {
                continue;
            }
            match out.last_mut() {
                Some(last) if t - last.1 <= 1500 => last.1 = t,
                _ => out.push((t.saturating_sub(SAMPLE_MS), t)),
            }
        }
        out.into_iter()
            .filter(|(s, e)| e - s >= 2000)
            .map(|(s, e)| (MediaTime::from_millis(s), MediaTime::from_millis(e)))
            .collect()
    }
}

pub(crate) fn visual_index(
    media: &Path,
    duration: Option<MediaTime>,
    cache: &Path,
    key: &str,
    cancel: &AtomicBool,
    progress: impl FnMut(f32),
) -> Result<VisualIndex> {
    let key = format!("{INDEX_VERSION}|{key}");
    if let Ok(json) = std::fs::read_to_string(cache)
        && let Ok(index) = serde_json::from_str::<VisualIndex>(&json)
        && index.key == key
    {
        return Ok(index);
    }
    // Only the previous thumbnail is kept: a long video would not fit.
    let mut prev: Option<Thumb> = None;
    let mut scores: Vec<VisualChange> = Vec::new();
    frames::sample_gray(
        media,
        MediaTime::from_millis(SAMPLE_MS),
        duration,
        cancel,
        progress,
        |thumb| {
            let score = prev
                .as_ref()
                .map_or(0.0, |p| difference(&p.pixels, &thumb.pixels));
            scores.push(VisualChange { t: thumb.t, score });
            prev = Some(thumb);
        },
    )?;
    let motion = scores.iter().map(|s| s.score).collect();
    let changes = changes_from_scores(&scores, CHANGE_FLOOR, MediaTime::from_millis(SAMPLE_MS));
    let index = VisualIndex {
        key,
        motion,
        changes,
    };
    if let Some(dir) = cache.parent() {
        std::fs::create_dir_all(dir)?;
    }
    std::fs::write(cache, serde_json::to_string(&index)?)?;
    Ok(index)
}

/// Whether a moment needs screenshots.
pub(crate) fn wants_frames(m: &Moment) -> bool {
    m.on_screen || matches!(m.kind, MomentKind::Action | MomentKind::Setting)
}

/// Instants of the screenshots for a moment: just before the screen
/// changed around `t` and once it settled, with the changes in between.
/// Without a change nearby, one shot just after `t`.
pub(crate) fn moment_instants(
    m: &Moment,
    changes: &[VisualChange],
) -> (Option<MediaTime>, MediaTime, Vec<MediaTime>) {
    let t = m.t.as_millis();
    let near: Vec<&VisualChange> = changes
        .iter()
        .filter(|c| {
            let ct = c.t.as_millis();
            ct + 3000 >= t && ct <= t + 6000
        })
        .collect();
    let used = near.iter().map(|c| c.t).collect();
    match (near.first(), near.last()) {
        (Some(first), Some(last)) => (
            Some(MediaTime::from_millis(
                first.t.as_millis().saturating_sub(600),
            )),
            MediaTime::from_millis(last.t.as_millis() + inkora_vision::select::SETTLE.as_millis()),
            used,
        ),
        _ => (None, MediaTime::from_millis(t + 500), used),
    }
}

/// Extracts (or reuses) the screenshot at `t` and saves it. Returns its id
/// and path.
pub(crate) fn frame_at(
    store: &Store,
    session: SessionId,
    session_dir: &Path,
    media: &Path,
    t: MediaTime,
) -> Result<(i64, PathBuf)> {
    let file = format!("frames/{}.jpg", t.as_millis());
    let path = session_dir.join(&file);
    if !path.is_file() {
        frames::extract_jpeg(media, t, &path, FRAME_WIDTH)?;
    }
    let (width, height) =
        image_ops::dimensions(&path).with_context(|| format!("leyendo {}", path.display()))?;
    let frame = NewFrame {
        t,
        file,
        width,
        height,
        hash: image_ops::dhash(&path)?,
        sharpness: image_ops::sharpness(&path)?,
    };
    Ok((store.add_frame(session, &frame)?, path))
}

/// OCR of a saved frame, read once and kept in the database.
pub(crate) fn ocr_frame(
    store: &Store,
    id: i64,
    path: &Path,
    lang: Option<&str>,
) -> Result<OcrText> {
    if let Some(json) = store.frame_ocr_lines(id)?
        && let Ok(text) = serde_json::from_str::<OcrText>(&json)
    {
        return Ok(text);
    }
    let text = inkora_vision::recognize(path, lang)?;
    store.set_frame_ocr(id, &text.text(), &serde_json::to_string(&text)?)?;
    Ok(text)
}

/// OCR lines for the prompt: `[n] text (x %, y %)`.
pub(crate) fn ocr_listing(ocr: &OcrText) -> String {
    if ocr.is_empty() {
        return "(no se leyó texto)".into();
    }
    let (w, h) = (ocr.width.max(1) as f32, ocr.height.max(1) as f32);
    ocr.lines
        .iter()
        .enumerate()
        .map(|(i, l)| {
            format!(
                "[{i}] {} ({:.0} %, {:.0} %)",
                l.text,
                l.x / w * 100.0,
                l.y / h * 100.0
            )
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// Box around the chosen OCR lines, as fractions of the frame.
pub(crate) fn lines_rect(ocr: &OcrText, ids: &[i64]) -> Option<Rect> {
    let (w, h) = (ocr.width.max(1) as f32, ocr.height.max(1) as f32);
    ids.iter()
        .filter_map(|&i| usize::try_from(i).ok().and_then(|i| ocr.lines.get(i)))
        .map(|l| Rect {
            x: l.x / w,
            y: l.y / h,
            w: l.w / w,
            h: l.h / h,
        })
        .reduce(Rect::union)
}

/// Draws the highlight on a copy of the frame; returns its path relative
/// to the session folder.
pub(crate) fn annotate(session_dir: &Path, frame_file: &str, rect: Rect) -> Result<String> {
    let src = session_dir.join(frame_file);
    let file = frame_file.replace(".jpg", "-marcado.jpg");
    image_ops::draw_highlight(
        &src,
        [rect.x, rect.y, rect.w, rect.h],
        &session_dir.join(&file),
    )?;
    Ok(file)
}

/// Copies text shown on screen in `range` word by word: a frame per second
/// while the screen moves (scrolling) and one per still stretch, stitched
/// where they overlap. Gaps stay marked.
pub(crate) fn literal_lines(
    media: &Path,
    index: &VisualIndex,
    range: (MediaTime, MediaTime),
    work: &Path,
    lang: Option<&str>,
    cancel: &AtomicBool,
    mut progress: impl FnMut(f32),
) -> Result<Vec<DocLine>> {
    let mut instants: Vec<MediaTime> = Vec::new();
    let moving = index.movement(range);
    for (s, e) in &moving {
        let mut t = s.as_millis();
        while t <= e.as_millis() + 1000 {
            instants.push(MediaTime::from_millis(t));
            t += 1000;
        }
    }
    // One frame in the middle of every still stretch between movements.
    let mut edges = vec![range.0];
    for (s, e) in &moving {
        edges.push(*s);
        edges.push(*e);
    }
    edges.push(range.1);
    for pair in edges.chunks(2) {
        if let [a, b] = pair
            && b.as_millis() > a.as_millis() + 1500
        {
            instants.push(MediaTime::from_millis((a.as_millis() + b.as_millis()) / 2));
        }
    }
    instants.sort();
    instants.dedup();
    std::fs::create_dir_all(work)?;
    let mut paths: Vec<PathBuf> = Vec::new();
    let mut last_hash: Option<u64> = None;
    for (i, t) in instants.iter().enumerate() {
        let path = work.join(format!("lit-{}.jpg", t.as_millis()));
        if !path.is_file() {
            frames::extract_jpeg(media, *t, &path, FRAME_WIDTH)?;
        }
        // Identical consecutive frames add nothing.
        let hash = image_ops::dhash(&path)?;
        if last_hash.is_none_or(|h| image_ops::hamming(h, hash) > 0) {
            paths.push(path);
        }
        last_hash = Some(hash);
        progress(0.3 * (i + 1) as f32 / instants.len() as f32);
        if cancel.load(std::sync::atomic::Ordering::Relaxed) {
            anyhow::bail!("cancelado");
        }
    }
    let refs: Vec<&Path> = paths.iter().map(PathBuf::as_path).collect();
    inkora_vision::stitch::read_scrolled(&refs, lang, cancel, |p| progress(0.3 + 0.7 * p))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn movement_merges_short_pauses() {
        let mut motion = vec![0.0; 40];
        for m in motion.iter_mut().take(12).skip(4) {
            *m = 0.02; // 2–6 s
        }
        motion[14] = 0.02; // 7 s, after a 1 s pause
        motion[30] = 0.02; // lone blip at 15 s
        let index = VisualIndex {
            key: String::new(),
            motion,
            changes: vec![],
        };
        let all = (MediaTime::ZERO, MediaTime::from_millis(60_000));
        assert_eq!(
            index.movement(all),
            vec![(MediaTime::from_millis(1500), MediaTime::from_millis(7000))]
        );
    }

    #[test]
    fn instants_bracket_the_changes_near_the_moment() {
        let moment = Moment {
            t: MediaTime::from_millis(20_000),
            start: MediaTime::from_millis(15_000),
            end: MediaTime::from_millis(30_000),
            kind: MomentKind::Setting,
            title: String::new(),
            detail: String::new(),
            on_screen: true,
            visual: None,
        };
        let c = |ms| VisualChange {
            t: MediaTime::from_millis(ms),
            score: 0.1,
        };
        let (before, after, used) =
            moment_instants(&moment, &[c(5_000), c(19_000), c(21_500), c(40_000)]);
        assert_eq!(before, Some(MediaTime::from_millis(18_400)));
        assert_eq!(after, MediaTime::from_millis(22_200));
        assert_eq!(used.len(), 2);
        let (before, after, used) = moment_instants(&moment, &[c(5_000)]);
        assert_eq!((before, after), (None, MediaTime::from_millis(20_500)));
        assert!(used.is_empty());
    }
}
