//! Which frames to look at: instants worth extracting inside a stretch of
//! video, and dropping near-duplicates (keeping the sharpest).

use std::path::PathBuf;

use inkora_core::MediaTime;

use crate::changes::VisualChange;
use crate::image_ops::hamming;

/// After a change the screen may still be drawing (animations, menus
/// opening): frames are taken this long after it.
pub const SETTLE: MediaTime = MediaTime::from_millis(700);

/// Instants to extract inside `[start, end)`: just after the start, after
/// each visual change in the range, and just before the end; at most `max`,
/// spread evenly when there are more.
pub fn instants(
    changes: &[VisualChange],
    start: MediaTime,
    end: MediaTime,
    max: usize,
) -> Vec<MediaTime> {
    let (s, e) = (start.as_millis(), end.as_millis());
    if e <= s || max == 0 {
        return Vec::new();
    }
    let clamp = |t: u64| t.clamp(s, e.saturating_sub(1).max(s));
    let mut out = vec![clamp(s + 300)];
    for c in changes {
        let t = c.t.as_millis();
        if t >= s && t < e {
            out.push(clamp(t + SETTLE.as_millis()));
        }
    }
    out.push(clamp(e.saturating_sub(300)));
    out.sort_unstable();
    out.dedup_by(|a, b| a.abs_diff(*b) < 400);
    if out.len() > max {
        let n = out.len();
        out = (0..max)
            .map(|i| {
                out[if max == 1 {
                    n / 2
                } else {
                    i * (n - 1) / (max - 1)
                }]
            })
            .collect();
        out.dedup();
    }
    out.into_iter().map(MediaTime::from_millis).collect()
}

#[derive(Debug, Clone, PartialEq)]
pub struct Candidate {
    pub t: MediaTime,
    pub path: PathBuf,
    pub hash: u64,
    pub sharpness: f32,
}

/// Drops frames that look like an earlier kept one (hash within
/// `max_distance` bits), keeping the sharpest of each look-alike run.
/// Order by time is preserved.
pub fn dedupe(candidates: Vec<Candidate>, max_distance: u32) -> Vec<Candidate> {
    let mut kept: Vec<Candidate> = Vec::new();
    for c in candidates {
        match kept
            .iter_mut()
            .rev()
            .find(|k| hamming(k.hash, c.hash) <= max_distance)
        {
            Some(k) => {
                if c.sharpness > k.sharpness * 1.15 {
                    *k = c;
                }
            }
            None => kept.push(c),
        }
    }
    kept.sort_by_key(|c| c.t);
    kept
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ms(v: u64) -> MediaTime {
        MediaTime::from_millis(v)
    }

    #[test]
    fn instants_follow_changes_and_respect_the_cap() {
        let changes = [
            VisualChange {
                t: ms(5_000),
                score: 0.3,
            },
            VisualChange {
                t: ms(9_000),
                score: 0.2,
            },
            VisualChange {
                t: ms(30_000),
                score: 0.2,
            },
        ];
        let got: Vec<u64> = instants(&changes, ms(0), ms(20_000), 10)
            .iter()
            .map(|t| t.as_millis())
            .collect();
        assert_eq!(got, vec![300, 5_700, 9_700, 19_700]);
        assert_eq!(instants(&changes, ms(0), ms(20_000), 2).len(), 2);
    }

    #[test]
    fn dedupe_keeps_the_sharpest_lookalike() {
        let c = |t, hash, sharpness| Candidate {
            t: ms(t),
            path: PathBuf::from(format!("{t}.jpg")),
            hash,
            sharpness,
        };
        let out = dedupe(
            vec![c(0, 0b1111, 10.0), c(1, 0b1110, 50.0), c(2, u64::MAX, 5.0)],
            4,
        );
        assert_eq!(out.len(), 2);
        assert_eq!(out[0].t, ms(1));
        assert_eq!(out[1].t, ms(2));
    }
}
