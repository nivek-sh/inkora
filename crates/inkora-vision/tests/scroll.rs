//! Rebuilding a scrolled document from a video (phase 3, exit criterion 2).
//!
//! Generate the video first:
//!   node scripts/fixtures/documento-desplazado.mjs <dir>
//! then:
//!   INKORA_SCROLL_DIR=<dir> cargo test -p inkora-vision --test scroll -- --ignored --nocapture

use std::path::PathBuf;
use std::sync::atomic::AtomicBool;

use inkora_core::MediaTime;
use inkora_media::frames::extract_sequence;
use inkora_vision::stitch::{GAP, read_scrolled, to_paragraphs};

/// Share of characters right: 1 − edit distance / length of the expected text.
fn char_accuracy(expected: &str, got: &str) -> f64 {
    let a: Vec<char> = expected.chars().collect();
    let b: Vec<char> = got.chars().collect();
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
    1.0 - row[b.len()] as f64 / a.len().max(1) as f64
}

#[test]
#[ignore = "necesita el video generado y OCR de Windows"]
fn rebuilds_a_scrolled_document() {
    let dir = PathBuf::from(std::env::var("INKORA_SCROLL_DIR").expect("INKORA_SCROLL_DIR"));
    let video = dir.join("documento.mp4");
    let expected = std::fs::read_to_string(dir.join("esperado.txt")).unwrap();
    let interval: u64 = std::env::var("INKORA_SCROLL_STEP_MS")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(1000);
    let frames_dir = tempfile::tempdir().unwrap();
    let cancel = AtomicBool::new(false);
    let start = std::time::Instant::now();
    let frames = extract_sequence(
        &video,
        MediaTime::ZERO,
        MediaTime::from_millis(60_000),
        MediaTime::from_millis(interval),
        frames_dir.path(),
        1920,
        &cancel,
    )
    .unwrap();
    let paths: Vec<&std::path::Path> = frames.iter().map(|(_, p)| p.as_path()).collect();
    let lines = read_scrolled(&paths, Some("es"), &cancel, |_| {}).unwrap();
    let text = to_paragraphs(&lines);
    let accuracy = char_accuracy(expected.trim(), text.trim());
    let expected_paras = expected.trim().split("\n\n").count();
    let got_paras = text.trim().split("\n\n").count();
    let gaps = lines.iter().filter(|l| l.text == GAP).count();
    std::fs::write(dir.join("reconstruido.txt"), &text).unwrap();
    println!(
        "{} fotogramas, {:.1} s, precisión {:.2} %, párrafos {got_paras}/{expected_paras}, huecos {gaps}",
        frames.len(),
        start.elapsed().as_secs_f32(),
        accuracy * 100.0
    );
    assert!(accuracy >= 0.98, "precisión {accuracy}");
    assert_eq!(got_paras, expected_paras);
    assert_eq!(gaps, 0);
}
