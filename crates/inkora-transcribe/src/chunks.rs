//! Splits long audio into chunks that end in quiet moments.
//!
//! Transcribing chunk by chunk gives visible progress, bounded memory and a
//! resume point. Cutting at the quietest instant near the target length
//! avoids splitting a word in half.

use std::ops::Range;

/// Target chunk length: 5 minutes at 16 kHz.
pub const TARGET: u64 = 5 * 60 * 16_000;
/// How far around the target the cut may move: ±15 s.
pub const SEARCH: u64 = 15 * 16_000;
/// A tail shorter than this is merged into the previous chunk.
pub const MIN_TAIL: u64 = 30 * 16_000;
/// Loudness is measured over 100 ms frames.
const FRAME: usize = 1_600;

/// Chunk boundaries (in samples) for `total` samples. `read(start, len)`
/// returns audio around each candidate cut.
pub fn plan<E>(
    total: u64,
    mut read: impl FnMut(u64, u64) -> Result<Vec<f32>, E>,
) -> Result<Vec<Range<u64>>, E> {
    let mut chunks = Vec::new();
    let mut start = 0;
    while start < total {
        let ideal = start + TARGET;
        if ideal + MIN_TAIL >= total {
            chunks.push(start..total);
            break;
        }
        let from = ideal - SEARCH;
        let window = read(from, 2 * SEARCH)?;
        let cut = from + quietest_frame(&window) as u64;
        chunks.push(start..cut);
        start = cut;
    }
    Ok(chunks)
}

/// Sample offset of the middle of the quietest frame in `samples`.
fn quietest_frame(samples: &[f32]) -> usize {
    samples
        .chunks(FRAME)
        .enumerate()
        .map(|(i, frame)| {
            let energy: f32 = frame.iter().map(|s| s * s).sum::<f32>() / frame.len() as f32;
            (i, energy)
        })
        .min_by(|a, b| a.1.total_cmp(&b.1))
        .map_or(samples.len() / 2, |(i, _)| i * FRAME + FRAME / 2)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A tone everywhere except silent gaps at the given sample offsets.
    fn audio_with_gaps(gaps: &[u64]) -> impl FnMut(u64, u64) -> Result<Vec<f32>, ()> + '_ {
        move |start, len| {
            Ok((start..start + len)
                .map(|i| {
                    if gaps.iter().any(|g| i >= *g && i < g + FRAME as u64 * 2) {
                        0.0
                    } else {
                        (i as f32 * 0.05).sin() * 0.5
                    }
                })
                .collect())
        }
    }

    #[test]
    fn short_audio_is_one_chunk() {
        let chunks = plan(TARGET + MIN_TAIL - 1, audio_with_gaps(&[])).unwrap();
        assert_eq!(chunks, vec![0..TARGET + MIN_TAIL - 1]);
    }

    #[test]
    fn cuts_land_in_silence_and_cover_everything() {
        let gap1 = TARGET + 7 * 16_000; // 7 s after the target
        let gap2 = gap1 + TARGET - 12 * 16_000;
        let total = gap2 + TARGET / 2;
        let chunks = plan(total, audio_with_gaps(&[gap1, gap2])).unwrap();
        assert_eq!(chunks.len(), 3);
        assert_eq!(chunks[0].start, 0);
        assert_eq!(chunks.last().unwrap().end, total);
        for pair in chunks.windows(2) {
            assert_eq!(pair[0].end, pair[1].start);
        }
        assert!((gap1..gap1 + FRAME as u64 * 2).contains(&chunks[0].end));
        assert!((gap2..gap2 + FRAME as u64 * 2).contains(&chunks[1].end));
    }
}
