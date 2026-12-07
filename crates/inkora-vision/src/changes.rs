//! Visual changes from a series of small grayscale thumbnails.
//!
//! A change is a jump in the mean absolute difference between consecutive
//! thumbnails that stands above both a fixed floor and the local noise
//! (scrolling or a playing video inside the recording keeps the difference
//! high without being a new screen).

use inkora_core::MediaTime;
use inkora_media::frames::Thumb;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct VisualChange {
    pub t: MediaTime,
    /// Mean absolute difference with the previous thumbnail, 0–1.
    pub score: f32,
}

/// Mean absolute difference of two thumbnails, 0–1.
pub fn difference(a: &[u8], b: &[u8]) -> f32 {
    if a.is_empty() || a.len() != b.len() {
        return 0.0;
    }
    let sum: u64 = a
        .iter()
        .zip(b)
        .map(|(x, y)| u64::from(x.abs_diff(*y)))
        .sum();
    sum as f32 / (a.len() as f32 * 255.0)
}

/// Instants where the picture changes noticeably. `min_gap` merges changes
/// closer than that (keeping the strongest).
pub fn visual_changes(thumbs: &[Thumb], floor: f32, min_gap: MediaTime) -> Vec<VisualChange> {
    let diffs: Vec<f32> = thumbs
        .windows(2)
        .map(|w| difference(&w[0].pixels, &w[1].pixels))
        .collect();
    let mut out: Vec<VisualChange> = Vec::new();
    for (i, &d) in diffs.iter().enumerate() {
        if d < floor {
            continue;
        }
        // Local noise: median of the neighbours, excluding this one.
        let lo = i.saturating_sub(5);
        let hi = (i + 6).min(diffs.len());
        let mut around: Vec<f32> = diffs[lo..hi]
            .iter()
            .enumerate()
            .filter(|(j, _)| lo + j != i)
            .map(|(_, v)| *v)
            .collect();
        around.sort_by(f32::total_cmp);
        let noise = around.get(around.len() / 2).copied().unwrap_or(0.0);
        if d < noise * 2.0 + floor / 2.0 {
            continue;
        }
        let change = VisualChange {
            t: thumbs[i + 1].t,
            score: d,
        };
        match out.last_mut() {
            Some(last) if change.t.as_millis() - last.t.as_millis() < min_gap.as_millis() => {
                if change.score > last.score {
                    *last = change;
                }
            }
            _ => out.push(change),
        }
    }
    out
}

/// Share of thumbnails in `[start, end)` that differ from the previous one by
/// more than `floor`: how much is moving on screen (scrolling, typing).
pub fn activity(thumbs: &[Thumb], start: MediaTime, end: MediaTime, floor: f32) -> f32 {
    let in_range: Vec<&[Thumb]> = thumbs
        .windows(2)
        .filter(|w| w[1].t >= start && w[1].t < end)
        .collect();
    if in_range.is_empty() {
        return 0.0;
    }
    let moving = in_range
        .iter()
        .filter(|w| difference(&w[0].pixels, &w[1].pixels) > floor)
        .count();
    moving as f32 / in_range.len() as f32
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
        assert!(
            activity(
                &thumbs,
                MediaTime::ZERO,
                MediaTime::from_millis(9_000),
                0.08
            ) < 0.01
        );
    }
}
