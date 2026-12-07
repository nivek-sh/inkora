//! Network test: downloads the small VAD model and verifies its checksum,
//! including resuming from a partial file. Run with `cargo test -- --ignored`.

use std::sync::atomic::AtomicBool;

use inkora_transcribe::models::{Models, VAD};

#[test]
#[ignore = "downloads from Hugging Face"]
fn downloads_and_resumes_with_checksum() {
    let dir = tempfile::tempdir().unwrap();
    // A partial download left by a previous run: the first 100 KB.
    let cancel = AtomicBool::new(false);
    // No extra dirs: the repo's models/ must not satisfy the lookup.
    let models = Models::with_extra(dir.path().to_path_buf(), Vec::new());
    let full = models.ensure(&VAD, &cancel, |_, _| {}).unwrap();
    let bytes = std::fs::read(&full).unwrap();
    std::fs::remove_file(&full).unwrap();
    std::fs::write(full.with_extension("bin.part"), &bytes[..100_000]).unwrap();

    let mut last = 0;
    let path = models.ensure(&VAD, &cancel, |done, _| last = done).unwrap();
    assert_eq!(std::fs::read(&path).unwrap(), bytes);
    assert_eq!(last, VAD.size);
    assert!(!path.with_extension("bin.part").exists());
}
