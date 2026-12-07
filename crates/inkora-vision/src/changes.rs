//! Visual changes from a series of small grayscale thumbnails.
//!
//! The score of a step is the share of thumbnail pixels that changed
//! noticeably, so a dropdown opening or a value changing in a corner of a
//! static screen counts, while video compression noise does not. A change
//! is a score that stands above both a fixed floor and the local noise
//! (scrolling or a video playing inside the recording keeps scores high
//! without being a new screen).

use inkora_core::MediaTime;
use inkora_media::frames::Thumb;
use serde::{Deserialize, Serialize};

/// A pixel changed if its gray level moved more than this (0–255).
const PIXEL_THRESHOLD: u8 = 16;

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct VisualChange {
    pub t: MediaTime,
    /// Share of the picture that changed, 0–1.
    pub score: f32,
}

/// Share of pixels that changed between two thumbnails, 0–1.
pub fn difference(a: &[u8], b: &[u8]) -> f32 {
    if a.is_empty() || a.len() != b.len() {
        return 0.0;
    }
    let changed = a
        .iter()
        .zip(b)
        .filter(|(x, y)| x.abs_diff(**y) > PIXEL_THRESHOLD)
        .count();
    changed as f32 / a.len() as f32
}

/// Instants where the picture changes noticeably, from consecutive
/// thumbnails.
pub fn visual_changes(thumbs: &[Thumb], floor: f32, min_gap: MediaTime) -> Vec<VisualChange> {
    let scores: Vec<VisualChange> = thumbs
        .windows(2)
        .map(|w| VisualChange {
            t: w[1].t,
            score: difference(&w[0].pixels, &w[1].pixels),
        })
        .collect();
    changes_from_scores(&scores, floor, min_gap)
}

/// Picks the changes out of per-step scores (each step's difference with
/// the previous one). `min_gap` merges changes closer than that, keeping
/// the strongest.
pub fn changes_from_scores(
    scores: &[VisualChange],
    floor: f32,
    min_gap: MediaTime,
) -> Vec<VisualChange> {
    let mut out: Vec<VisualChange> = Vec::new();
    for (i, s) in scores.iter().enumerate() {
        if s.score < floor {
            continue;
        }
        // Local noise: median of the neighbours, excluding this one.
        let lo = i.saturating_sub(5);
        let hi = (i + 6).min(scores.len());
        let mut around: Vec<f32> = scores[lo..hi]
            .iter()
            .enumerate()
            .filter(|(j, _)| lo + j != i)
            .map(|(_, v)| v.score)
            .collect();
        around.sort_by(f32::total_cmp);
        let noise = around.get(around.len() / 2).copied().unwrap_or(0.0);
        if s.score < noise * 2.0 + floor / 2.0 {
            continue;
        }
        match out.last_mut() {
            Some(last) if s.t.as_millis() - last.t.as_millis() < min_gap.as_millis() => {
                if s.score > last.score {
                    *last = *s;
                }
            }
            _ => out.push(*s),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use inkora_media::frames::{THUMB_H, THUMB_W};

    fn thumb(sec: u64, level: u8) -> Thumb {
        Thumb {
            t: MediaTime::from_millis(sec * 1000),
            pixels: vec![level; THUMB_W * THUMB_H],
        }
    }

    #[test]
    fn finds_screen_switches_and_ignores_small_noise() {
        // Static screen, small flicker, a switch at 10 s, another at 20 s.
        let mut thumbs = Vec::new();
        for s in 0..30u64 {
            let base = if s < 10 {
                40
            } else if s < 20 {
                200
            } else {
                100
            };
            thumbs.push(thumb(s, base + (s % 2) as u8));
        }
        let changes = visual_changes(&thumbs, 0.08, MediaTime::from_millis(2000));
        let times: Vec<u64> = changes.iter().map(|c| c.t.as_millis()).collect();
        assert_eq!(times, vec![10_000, 20_000]);
    }

    #[test]
    fn a_small_change_on_a_still_screen_counts() {
        let mut thumbs: Vec<Thumb> = (0..10).map(|s| thumb(s, 230)).collect();
        // A word changes: 12 pixels of 9216 at 5 s, and stays.
        for t in thumbs.iter_mut().skip(5) {
            for p in &mut t.pixels[3000..3012] {
                *p = 30;
            }
        }
        let changes = visual_changes(&thumbs, 0.0008, MediaTime::from_millis(500));
        assert_eq!(changes.len(), 1);
        assert_eq!(changes[0].t, MediaTime::from_millis(5000));
    }
}
