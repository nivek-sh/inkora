use serde::{Deserialize, Serialize};

use crate::MediaTime;

/// One word with its own timing, for fine-grained sync and later stages
/// (moments, karaoke-style highlighting).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Word {
    pub start: MediaTime,
    pub end: MediaTime,
    pub text: String,
    /// Mean token probability, 0–1.
    pub prob: f32,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TranscriptSegment {
    pub start: MediaTime,
    pub end: MediaTime,
    pub text: String,
    /// Mean word probability, 0–1, when known.
    pub confidence: Option<f32>,
    pub words: Vec<Word>,
}

/// Index of the segment playing at `t`: the last one that started at or
/// before `t`, as long as `t` is not past its end by more than `grace`
/// (pauses between sentences keep the previous line highlighted).
pub fn segment_at(segments: &[TranscriptSegment], t: MediaTime, grace: MediaTime) -> Option<usize> {
    let idx = segments.partition_point(|s| s.start <= t).checked_sub(1)?;
    let seg = &segments[idx];
    (t.as_millis() <= seg.end.as_millis() + grace.as_millis()).then_some(idx)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn seg(start: u64, end: u64) -> TranscriptSegment {
        TranscriptSegment {
            start: MediaTime::from_millis(start),
            end: MediaTime::from_millis(end),
            text: String::new(),
            confidence: None,
            words: Vec::new(),
        }
    }

    #[test]
    fn finds_the_segment_under_the_playhead() {
        let segs = [seg(0, 2_000), seg(2_500, 4_000), seg(10_000, 12_000)];
        let t = MediaTime::from_millis;
        let grace = t(1_000);
        assert_eq!(segment_at(&segs, t(100), grace), Some(0));
        assert_eq!(segment_at(&segs, t(2_200), grace), Some(0));
        assert_eq!(segment_at(&segs, t(3_000), grace), Some(1));
        assert_eq!(segment_at(&segs, t(7_000), grace), None);
        assert_eq!(segment_at(&segs, t(11_000), grace), Some(2));
        assert_eq!(segment_at(&[], t(0), grace), None);
    }
}
