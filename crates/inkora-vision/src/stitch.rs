//! Rebuilding a document that was scrolled on screen, from the OCR of a
//! dense sequence of frames.
//!
//! 1. [`moving_region`]: the part of the screen that scrolls (the page),
//!    so toolbars and status bars that stay put are left out.
//! 2. Per frame, the OCR lines inside that region, minus the lines cut by
//!    its top or bottom edge.
//! 3. [`stitch`]: frames are joined where their lines overlap; when two
//!    consecutive frames share nothing (the scroll jumped), a gap is marked
//!    instead of guessing.
//!
//! Nothing is invented: every line comes from the OCR of some frame.

use std::path::Path;

use anyhow::Result;
use image::imageops::FilterType;
use serde::{Deserialize, Serialize};

use crate::image_ops::load_gray;
use crate::ocr::{OcrLine, OcrText};

/// Marker for a stretch of the document that no frame showed.
pub const GAP: &str = "[…]";

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Region {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl Region {
    pub fn contains(&self, x: f32, y: f32) -> bool {
        x >= self.x && x <= self.x + self.w && y >= self.y && y <= self.y + self.h
    }
}

/// The area that changes between consecutive frames, in the frames' pixel
/// coordinates. `None` when nothing moves.
pub fn moving_region(frames: &[&Path]) -> Result<Option<Region>> {
    const W: u32 = 320;
    let mut prev: Option<image::GrayImage> = None;
    let mut moving: Vec<u32> = Vec::new();
    let (mut full_w, mut full_h, mut small_h) = (0u32, 0u32, 0u32);
    for path in frames {
        let img = load_gray(path)?;
        if full_w == 0 {
            full_w = img.width();
            full_h = img.height();
            small_h = (full_h * W / full_w.max(1)).max(1);
            moving = vec![0; (W * small_h) as usize];
        }
        if img.width() != full_w || img.height() != full_h {
            continue;
        }
        let small = image::imageops::resize(&img, W, small_h, FilterType::Triangle);
        if let Some(p) = &prev {
            for (i, (a, b)) in p.as_raw().iter().zip(small.as_raw()).enumerate() {
                if a.abs_diff(*b) > 24 {
                    moving[i] += 1;
                }
            }
        }
        prev = Some(small);
    }
    if frames.len() < 2 || full_w == 0 {
        return Ok(None);
    }
    // Rows and columns where a meaningful share of pixels moved at least once.
    let moved = |x: u32, y: u32| moving[(y * W + x) as usize] > 0;
    let rows: Vec<u32> = (0..small_h)
        .filter(|&y| (0..W).filter(|&x| moved(x, y)).count() as u32 > W / 50)
        .collect();
    let cols: Vec<u32> = (0..W)
        .filter(|&x| (0..small_h).filter(|&y| moved(x, y)).count() as u32 > small_h / 50)
        .collect();
    let (Some(&y0), Some(&y1), Some(&x0), Some(&x1)) =
        (rows.first(), rows.last(), cols.first(), cols.last())
    else {
        return Ok(None);
    };
    let scale = full_w as f32 / W as f32;
    Ok(Some(Region {
        x: x0 as f32 * scale,
        y: y0 as f32 * scale,
        w: (x1 - x0 + 1) as f32 * scale,
        h: (y1 - y0 + 1) as f32 * scale,
    }))
}

/// A line of the rebuilt document.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DocLine {
    pub text: String,
    /// Space above this line, in line heights (paragraph breaks are larger).
    pub gap_before: f32,
    /// Left edge relative to the region, in line heights (indentation).
    pub indent: f32,
    /// Index of the frame this reading comes from.
    pub frame: usize,
}

impl DocLine {
    pub fn is_gap(&self) -> bool {
        self.text == GAP
    }
}

/// The lines of one frame that belong to the document: inside `region`,
/// not cut by its top edge (unless `keep_top`) or its bottom edge (unless
/// `keep_bottom`).
pub fn frame_lines(
    ocr: &OcrText,
    region: Option<Region>,
    frame: usize,
    keep_top: bool,
    keep_bottom: bool,
) -> Vec<DocLine> {
    let region = region.unwrap_or(Region {
        x: 0.0,
        y: 0.0,
        w: ocr.width as f32,
        h: ocr.height as f32,
    });
    let mut lines: Vec<&OcrLine> = ocr
        .lines
        .iter()
        .filter(|l| {
            let (cx, cy) = l.center();
            region.contains(cx, cy) && !l.text.trim().is_empty()
        })
        .collect();
    lines.sort_by(|a, b| a.y.total_cmp(&b.y));
    let mut heights: Vec<f32> = lines.iter().map(|l| l.h).collect();
    heights.sort_by(f32::total_cmp);
    let line_h = heights
        .get(heights.len() / 2)
        .copied()
        .unwrap_or(1.0)
        .max(1.0);
    // Near an edge: may be cut, and another frame shows it whole. Touching
    // it: clipped for sure, even at the start or end of the document.
    let margin = line_h * 0.6;
    let touching = line_h * 0.15;
    let mut out = Vec::new();
    let mut prev_bottom: Option<f32> = None;
    for l in lines {
        let top = l.y - region.y;
        let bottom = region.y + region.h - (l.y + l.h);
        let skip = top < touching
            || bottom < touching
            || (top < margin && !keep_top)
            || (bottom < margin && !keep_bottom);
        let gap_before = prev_bottom.map_or(0.0, |b| ((l.y - b) / line_h).max(0.0));
        prev_bottom = Some(l.y + l.h);
        if skip {
            continue;
        }
        out.push(DocLine {
            text: l.text.trim().to_string(),
            gap_before,
            indent: ((l.x - region.x) / line_h).max(0.0),
            frame,
        });
    }
    out
}

fn normalize(s: &str) -> Vec<char> {
    s.chars()
        .filter(|c| c.is_alphanumeric())
        .flat_map(char::to_lowercase)
        .collect()
}

/// Similarity of two strings, 0–1 (1 − normalized edit distance).
pub fn similarity(a: &str, b: &str) -> f32 {
    let (a, b) = (normalize(a), normalize(b));
    if a.is_empty() && b.is_empty() {
        return 1.0;
    }
    let mut row: Vec<usize> = (0..=b.len()).collect();
    for (i, ca) in a.iter().enumerate() {
        let mut diag = row[0];
        row[0] = i + 1;
        for (j, cb) in b.iter().enumerate() {
            let up = row[j + 1];
            row[j + 1] = if ca == cb {
                diag
            } else {
                1 + diag.min(up).min(row[j])
            };
            diag = up;
        }
    }
    1.0 - row[b.len()] as f32 / a.len().max(b.len()) as f32
}

const SAME_LINE: f32 = 0.8;

/// Where `next` continues `acc`: the index in `acc` that `next[0]` matches,
/// chosen as the alignment with the most matching lines (at least 2, or 1
/// when `next` has a single line).
fn overlap(acc: &[DocLine], next: &[DocLine]) -> Option<usize> {
    let search_from = acc.len().saturating_sub(200);
    let mut best: Option<(usize, usize)> = None;
    for start in search_from..acc.len() {
        if acc[start].is_gap() {
            continue;
        }
        let span = (acc.len() - start).min(next.len());
        let matches = (0..span)
            .filter(|&k| similarity(&acc[start + k].text, &next[k].text) >= SAME_LINE)
            .count();
        // Most of the shared span has to agree.
        if matches * 10 < span * 7 {
            continue;
        }
        if best.is_none_or(|(_, m)| matches >= m) {
            best = Some((start, matches));
        }
    }
    let need = if next.len() == 1 { 1 } else { 2 };
    best.filter(|&(_, m)| m >= need).map(|(s, _)| s)
}

/// Reads a document scrolled across `frames` (in time order): finds the
/// scrolling area, runs OCR on every frame and stitches the result.
/// `progress` gets 0–1.
pub fn read_scrolled(
    frames: &[&Path],
    lang: Option<&str>,
    cancel: &std::sync::atomic::AtomicBool,
    mut progress: impl FnMut(f32),
) -> Result<Vec<DocLine>> {
    let region = moving_region(frames)?;
    let mut per_frame = Vec::with_capacity(frames.len());
    for (i, path) in frames.iter().enumerate() {
        if cancel.load(std::sync::atomic::Ordering::Relaxed) {
            anyhow::bail!("cancelado");
        }
        let ocr = crate::ocr::recognize(path, lang)?;
        per_frame.push(frame_lines(&ocr, region, i, i == 0, i + 1 == frames.len()));
        progress((i + 1) as f32 / frames.len() as f32);
    }
    Ok(stitch(per_frame))
}

/// Joins the lines of consecutive frames into one document.
pub fn stitch(frames: Vec<Vec<DocLine>>) -> Vec<DocLine> {
    let mut acc: Vec<DocLine> = Vec::new();
    for next in frames {
        if next.is_empty() {
            continue;
        }
        if acc.is_empty() {
            acc = next;
            continue;
        }
        match overlap(&acc, &next) {
            Some(start) => {
                let shared = acc.len() - start;
                if next.len() > shared {
                    acc.extend(next.into_iter().skip(shared));
                }
            }
            None => {
                acc.push(DocLine {
                    text: GAP.to_string(),
                    gap_before: 1.0,
                    indent: 0.0,
                    frame: next[0].frame,
                });
                acc.extend(next);
            }
        }
    }
    acc
}

/// The document as text: paragraphs separated by a blank line, lines of a
/// paragraph joined with spaces (hyphenated breaks rejoined).
pub fn to_paragraphs(lines: &[DocLine]) -> String {
    let mut gaps: Vec<f32> = lines
        .iter()
        .skip(1)
        .filter(|l| !l.is_gap())
        .map(|l| l.gap_before)
        .collect();
    gaps.sort_by(f32::total_cmp);
    let normal = gaps.get(gaps.len() / 4).copied().unwrap_or(0.3);
    let mut out = String::new();
    for (i, l) in lines.iter().enumerate() {
        let new_para = i == 0 || l.is_gap() || lines[i - 1].is_gap() || l.gap_before > normal + 0.5;
        if i > 0 {
            if new_para {
                out.push_str("\n\n");
            } else if out.ends_with('-') {
                out.pop();
            } else {
                out.push(' ');
            }
        }
        out.push_str(&l.text);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lines(frame: usize, texts: &[&str]) -> Vec<DocLine> {
        texts
            .iter()
            .map(|t| DocLine {
                text: t.to_string(),
                gap_before: 0.3,
                indent: 0.0,
                frame,
            })
            .collect()
    }

    #[test]
    fn stitches_overlapping_frames_tolerating_ocr_noise() {
        let doc = stitch(vec![
            lines(0, &["uno", "dos tres", "cuatro cinco", "seis siete"]),
            lines(1, &["cuatro cinc0", "seis siete", "ocho nueve", "diez"]),
            lines(2, &["ocho nueve", "diez", "once doce"]),
        ]);
        let texts: Vec<&str> = doc.iter().map(|l| l.text.as_str()).collect();
        assert_eq!(
            texts,
            vec![
                "uno",
                "dos tres",
                "cuatro cinco",
                "seis siete",
                "ocho nueve",
                "diez",
                "once doce"
            ]
        );
    }

    #[test]
    fn marks_a_gap_when_frames_do_not_overlap() {
        let doc = stitch(vec![
            lines(0, &["primera línea", "segunda línea"]),
            lines(1, &["algo muy distinto", "y otra cosa"]),
        ]);
        assert_eq!(doc.len(), 5);
        assert!(doc[2].is_gap());
    }

    #[test]
    fn similarity_ignores_case_and_punctuation() {
        assert!(similarity("Hola, Mundo.", "hola mundo") > 0.99);
        assert!(similarity("abc", "xyz") < 0.1);
    }

    #[test]
    fn paragraphs_follow_vertical_gaps() {
        let mut l = lines(0, &["Primer párrafo que se par-", "te en dos.", "Segundo."]);
        l[2].gap_before = 1.5;
        assert_eq!(
            to_paragraphs(&l),
            "Primer párrafo que se parte en dos.\n\nSegundo."
        );
    }
}
