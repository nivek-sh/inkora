//! Real transcription through the pipeline, including an interruption.
//!
//! Needs ffmpeg/ffprobe, a Whisper model in `models/` and
//! `vendor/samples/tormento_02_10min.mp3` (10 min of Spanish speech, see
//! ADR 0003). Fast with a GPU build:
//!
//! ```text
//! cargo test -p inkora-pipeline --features cuda --release -- --ignored --nocapture
//! ```

use std::path::Path;
use std::sync::mpsc::Receiver;
use std::time::{Duration, Instant};

use inkora_core::{JobStage, JobStatus, MediaRef, Session, SessionSource, TranscribeOptions};
use inkora_pipeline::{Event, Pipeline};
use inkora_store::Store;

const SAMPLE: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../vendor/samples/tormento_02_10min.mp3"
);

fn wait_for(rx: &Receiver<Event>, mut done: impl FnMut(&Event) -> bool) -> Event {
    let deadline = Instant::now() + Duration::from_secs(60 * 30);
    loop {
        let event = rx
            .recv_timeout(deadline.saturating_duration_since(Instant::now()))
            .expect("pipeline went silent");
        if let Event::Failed { error, .. } = &event {
            panic!("transcription failed: {error}");
        }
        if done(&event) {
            return event;
        }
    }
}

#[test]
#[ignore = "needs ffmpeg, a Whisper model and the sample audio"]
fn transcribes_resumes_after_close_and_never_duplicates() {
    let sample = Path::new(SAMPLE);
    if !sample.is_file() {
        eprintln!("skipped: {SAMPLE} not found");
        return;
    }
    let root = tempfile::tempdir().unwrap();

    // Import the sample like the app does.
    let session = {
        let mut store = Store::open(root.path()).unwrap();
        let info = inkora_media::probe(sample).unwrap();
        let fp = inkora_media::fingerprint(sample).unwrap();
        let mut media = MediaRef::new(sample.to_path_buf());
        media.size = Some(fp.size);
        media.fingerprint = Some(fp.hash);
        let mut session = Session::new("Tormento", SessionSource::Imported, media);
        session.duration = info.duration;
        store.create_session(&session, &info.tracks, None).unwrap();
        session
    };
    let options = TranscribeOptions {
        language: Some("es".into()),
    };

    // First run: stop right after the first chunk is saved ("close the app").
    let started = Instant::now();
    {
        let (pipeline, rx) = Pipeline::start(root.path().to_path_buf()).unwrap();
        pipeline.transcribe(session.id, &options).unwrap();
        wait_for(&rx, |e| matches!(e, Event::TranscriptUpdated(_)));
        eprintln!("first chunk after {:.1?}", started.elapsed());
    } // Drop = app closed mid-job.

    let store = Store::open(root.path()).unwrap();
    let job = store
        .job(session.id, JobStage::Transcribe)
        .unwrap()
        .unwrap();
    assert_eq!(
        job.status,
        JobStatus::Running,
        "left pending for the next start"
    );
    let partial = store.transcript(session.id).unwrap();
    assert!(!partial.is_empty());
    assert!(job.progress > 0.0 && job.progress < 1.0, "{}", job.progress);

    // Second run: picks the job up on its own and finishes it.
    {
        let (_pipeline, rx) = Pipeline::start(root.path().to_path_buf()).unwrap();
        wait_for(&rx, |e| matches!(e, Event::Finished { .. }));
    }
    eprintln!("finished after {:.1?}", started.elapsed());

    let job = store
        .job(session.id, JobStage::Transcribe)
        .unwrap()
        .unwrap();
    assert_eq!(job.status, JobStatus::Done);
    let segments = store.transcript_with_words(session.id).unwrap();
    // The chunk saved before closing is kept as is.
    assert_eq!(
        segments[..partial.len()]
            .iter()
            .map(|s| &s.text)
            .collect::<Vec<_>>(),
        partial.iter().map(|s| &s.text).collect::<Vec<_>>()
    );
    // Ordered, no duplicates, covering the whole 10 minutes.
    for pair in segments.windows(2) {
        assert!(pair[0].start <= pair[1].start);
        assert_ne!(pair[0].text, pair[1].text, "duplicated line");
    }
    let last = segments.last().unwrap();
    assert!(last.end.as_millis() > 9 * 60 * 1000, "ends at {}", last.end);
    assert!(segments.iter().all(|s| !s.words.is_empty()));

    let hits = store.search(session.id, "tormento", 5).unwrap();
    eprintln!(
        "{} segments; search 'tormento': {}",
        segments.len(),
        hits.len()
    );
    for s in segments.iter().take(5) {
        eprintln!("[{} → {}] {}", s.start, s.end, s.text);
    }
}
