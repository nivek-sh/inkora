use std::path::PathBuf;

use inkora_core::{
    MediaInfo, MediaRef, MediaTime, MediaTrack, Note, NoteOrigin, Session, SessionSource, TrackKind,
};

use super::*;

fn imported(title: &str) -> Session {
    let mut media = MediaRef::new(PathBuf::from(r"C:\videos\clase.mp4"));
    media.size = Some(1_234_567);
    media.fingerprint = Some("abc".into());
    Session::new(title, SessionSource::Imported, media)
}

fn t(ms: u64) -> MediaTime {
    MediaTime::from_millis(ms)
}

#[test]
fn migrates_to_latest_version() {
    let store = Store::open_in_memory().unwrap();
    let v: u32 = store
        .conn
        .query_row("PRAGMA user_version", [], |r| r.get(0))
        .unwrap();
    assert_eq!(v, SCHEMA_VERSION);
}

#[test]
fn session_round_trip() {
    let mut store = Store::open_in_memory().unwrap();
    let mut session = imported("Clase 1");
    session.duration = Some(t(600_000));
    let mut video = MediaTrack::new(0, TrackKind::Video);
    video.width = Some(1920);
    video.fps = Some(30.0);
    let mut mic = MediaTrack::new(1, TrackKind::Audio);
    mic.label = Some("mic".into());
    store
        .create_session(&session, &[video.clone(), mic.clone()], None)
        .unwrap();

    let loaded = store.session(session.id).unwrap().unwrap();
    assert_eq!(loaded, session);
    assert_eq!(store.tracks(session.id).unwrap(), vec![video, mic]);
    assert!(store.session(SessionId::new()).unwrap().is_none());
}

#[test]
fn notes_survive_reopening_in_time_order() {
    let dir = tempfile::tempdir().unwrap();
    let session = imported("Clase 2");
    {
        let mut store = Store::open(dir.path()).unwrap();
        store.create_session(&session, &[], None).unwrap();
        for (ms, text) in [(42_000, "b"), (5_000, "a"), (42_000, "c")] {
            store
                .add_note(session.id, &Note::new(t(ms), text, NoteOrigin::Review))
                .unwrap();
        }
    }
    let store = Store::open(dir.path()).unwrap();
    let notes = store.notes(session.id).unwrap();
    let got: Vec<_> = notes
        .iter()
        .map(|n| (n.t.as_millis(), n.text.as_str()))
        .collect();
    assert_eq!(got, [(5_000, "a"), (42_000, "b"), (42_000, "c")]);
    assert!(store.session_dir(session.id).unwrap().is_dir());
}

#[test]
fn deleting_a_session_cascades() {
    let mut store = Store::open_in_memory().unwrap();
    let session = imported("Borrar");
    store
        .create_session(&session, &[MediaTrack::new(0, TrackKind::Audio)], Some("x"))
        .unwrap();
    store
        .add_note(session.id, &Note::new(t(1), "n", NoteOrigin::Live))
        .unwrap();
    store.delete_session(session.id).unwrap();
    let count = |table: &str| -> i64 {
        store
            .conn
            .query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |r| r.get(0))
            .unwrap()
    };
    for table in ["sessions", "notes", "media_tracks", "session_briefs"] {
        assert_eq!(count(table), 0, "{table}");
    }
}

#[test]
fn note_edits_and_deletes() {
    let mut store = Store::open_in_memory().unwrap();
    let session = imported("Notas");
    store.create_session(&session, &[], None).unwrap();
    let a = Note::new(t(1_000), "a", NoteOrigin::Review);
    let b = Note::new(t(2_000), "b", NoteOrigin::Review);
    store.add_note(session.id, &a).unwrap();
    store.add_note(session.id, &b).unwrap();
    store.update_note_text(a.id, "a2").unwrap();
    store.delete_note(b.id).unwrap();
    let notes = store.notes(session.id).unwrap();
    assert_eq!(notes.len(), 1);
    assert_eq!(notes[0].text, "a2");
    assert_eq!(store.list_sessions().unwrap()[0].note_count, 1);
}

#[test]
fn briefs_are_versioned() {
    let mut store = Store::open_in_memory().unwrap();
    let session = imported("Brief");
    let first = store
        .create_session(&session, &[], Some("  Recrea el documento Word  "))
        .unwrap()
        .unwrap();
    assert_eq!(first.version, 1);
    assert_eq!(first.text, "Recrea el documento Word");

    // Same text: no new version.
    let same = store
        .save_brief(session.id, "Recrea el documento Word")
        .unwrap()
        .unwrap();
    assert_eq!(same.id, first.id);

    let second = store
        .save_brief(session.id, "Recrea el documento literal")
        .unwrap()
        .unwrap();
    assert_eq!(second.version, 2);
    assert_eq!(store.brief(session.id).unwrap(), Some(second.clone()));

    // Clearing keeps the history.
    assert_eq!(store.save_brief(session.id, "   ").unwrap(), None);
    assert_eq!(store.brief(session.id).unwrap(), None);
    let history: Vec<_> = store
        .brief_history(session.id)
        .unwrap()
        .into_iter()
        .map(|b| b.version)
        .collect();
    assert_eq!(history, [2, 1]);

    // Writing again continues the numbering.
    let third = store.save_brief(session.id, "Otra").unwrap().unwrap();
    assert_eq!(third.version, 3);
}

#[test]
fn media_info_replaces_tracks_and_keeps_known_duration() {
    let mut store = Store::open_in_memory().unwrap();
    let mut session = imported("Probe");
    session.duration = Some(t(10_000));
    store
        .create_session(&session, &[MediaTrack::new(0, TrackKind::Other)], None)
        .unwrap();
    let info = MediaInfo {
        duration: None,
        tracks: vec![
            MediaTrack::new(0, TrackKind::Video),
            MediaTrack::new(1, TrackKind::Audio),
        ],
    };
    store.set_media_info(session.id, &info).unwrap();
    assert_eq!(store.tracks(session.id).unwrap(), info.tracks);
    assert_eq!(
        store.session(session.id).unwrap().unwrap().duration,
        Some(t(10_000))
    );

    store.set_duration(session.id, t(12_000)).unwrap();
    assert_eq!(
        store.session(session.id).unwrap().unwrap().duration,
        Some(t(12_000))
    );
}

#[test]
fn list_is_most_recent_first() {
    let mut store = Store::open_in_memory().unwrap();
    let mut old = imported("Vieja");
    old.updated_at = Timestamp(1);
    let mut new = imported("Nueva");
    new.updated_at = Timestamp(2);
    store.create_session(&old, &[], None).unwrap();
    store.create_session(&new, &[], None).unwrap();
    let titles: Vec<_> = store
        .list_sessions()
        .unwrap()
        .into_iter()
        .map(|s| s.title)
        .collect();
    assert_eq!(titles, ["Nueva", "Vieja"]);

    store.touch_session(old.id).unwrap();
    assert_eq!(store.list_sessions().unwrap()[0].title, "Vieja");
}

fn segment(start: u64, end: u64, text: &str) -> inkora_core::TranscriptSegment {
    inkora_core::TranscriptSegment {
        start: t(start),
        end: t(end),
        text: text.into(),
        confidence: Some(0.9),
        words: vec![inkora_core::Word {
            start: t(start),
            end: t(end),
            text: text.into(),
            prob: 0.9,
        }],
    }
}

#[test]
fn transcript_chunks_replace_from_the_resumed_chunk() {
    let mut store = Store::open_in_memory().unwrap();
    let session = imported("Transcripción");
    store.create_session(&session, &[], None).unwrap();
    store
        .save_transcript_chunk(
            session.id,
            0,
            &[segment(0, 1_000, "uno"), segment(1_000, 2_000, "dos")],
        )
        .unwrap();
    store
        .save_transcript_chunk(session.id, 1, &[segment(300_000, 301_000, "parcial")])
        .unwrap();
    // The app was closed during chunk 1: redoing it must not duplicate text.
    store
        .save_transcript_chunk(session.id, 1, &[segment(300_000, 301_500, "tres")])
        .unwrap();
    let texts: Vec<_> = store
        .transcript(session.id)
        .unwrap()
        .into_iter()
        .map(|s| s.text)
        .collect();
    assert_eq!(texts, ["uno", "dos", "tres"]);
    let with_words = store.transcript_with_words(session.id).unwrap();
    assert_eq!(with_words[2].words[0].text, "tres");
    assert!(store.has_transcript(session.id).unwrap());

    store.truncate_transcript(session.id, 0).unwrap();
    assert!(!store.has_transcript(session.id).unwrap());
    assert!(store.search(session.id, "uno", 10).unwrap().is_empty());
}

#[test]
fn search_finds_transcript_and_notes_ignoring_accents() {
    let mut store = Store::open_in_memory().unwrap();
    let session = imported("Buscar");
    let other = imported("Otra");
    store.create_session(&session, &[], None).unwrap();
    store.create_session(&other, &[], None).unwrap();
    store
        .save_transcript_chunk(
            session.id,
            0,
            &[
                segment(5_000, 8_000, "Ahora ejecutamos el escaneo de puertos"),
                segment(9_000, 12_000, "y revisamos la configuración"),
            ],
        )
        .unwrap();
    store
        .save_transcript_chunk(other.id, 0, &[segment(1_000, 2_000, "escaneo ajeno")])
        .unwrap();
    store
        .add_note(
            session.id,
            &Note::new(t(7_000), "Ojo con el escáner", NoteOrigin::Review),
        )
        .unwrap();

    let hits = store.search(session.id, "configuracion", 10).unwrap();
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].t, t(9_000));
    assert!(
        hits[0]
            .snippet
            .contains(&format!("{MATCH_START}configuración{MATCH_END}"))
    );

    // Prefix match on the last word, across transcript and notes, in time order.
    let hits = store.search(session.id, "escan", 10).unwrap();
    let got: Vec<_> = hits.iter().map(|h| (h.source, h.t.as_millis())).collect();
    assert_eq!(
        got,
        [
            (SearchSource::Transcript, 5_000),
            (SearchSource::Note, 7_000)
        ]
    );
    assert!(store.search(session.id, "  \"", 10).unwrap().is_empty());
}

#[test]
fn jobs_resume_only_with_the_same_inputs() {
    use inkora_core::{JobStage, JobStatus, TranscribeOptions};

    let store = {
        let mut s = Store::open_in_memory().unwrap();
        s.create_session(&imported("Job"), &[], None).unwrap();
        s
    };
    let id = store.list_sessions().unwrap()[0].id;
    let opts = TranscribeOptions {
        language: Some("es".into()),
    };
    store.queue_job(id, JobStage::Transcribe, &opts).unwrap();
    assert_eq!(
        store.pending_jobs().unwrap(),
        [(id, JobStage::Transcribe, None)]
    );

    store.start_job(id, JobStage::Transcribe, "h1").unwrap();
    store
        .update_job_progress(id, JobStage::Transcribe, 0.5, Some(r#"{"chunks_done":3}"#))
        .unwrap();
    // Restarted with the same inputs: state survives.
    store.queue_job(id, JobStage::Transcribe, &opts).unwrap();
    store.start_job(id, JobStage::Transcribe, "h1").unwrap();
    let job = store.job(id, JobStage::Transcribe).unwrap().unwrap();
    assert_eq!(job.status, JobStatus::Running);
    assert_eq!(job.options, opts);
    assert_eq!(job.state.as_deref(), Some(r#"{"chunks_done":3}"#));
    assert!((job.progress - 0.5).abs() < 1e-6);

    // Different inputs (e.g. another model): start over.
    store.start_job(id, JobStage::Transcribe, "h2").unwrap();
    let job = store.job(id, JobStage::Transcribe).unwrap().unwrap();
    assert_eq!(job.state, None);
    assert_eq!(job.progress, 0.0);

    // Redoing one part only: the new inputs are adopted and the state kept.
    store
        .update_job_progress(id, JobStage::Transcribe, 0.7, Some(r#"{"chunks_done":5}"#))
        .unwrap();
    store
        .adopt_input_hash(id, JobStage::Transcribe, "h3")
        .unwrap();
    store.start_job(id, JobStage::Transcribe, "h3").unwrap();
    let job = store.job(id, JobStage::Transcribe).unwrap().unwrap();
    assert_eq!(job.state.as_deref(), Some(r#"{"chunks_done":5}"#));

    store
        .finish_job(id, JobStage::Transcribe, JobStatus::Done, None)
        .unwrap();
    assert!(store.pending_jobs().unwrap().is_empty());
    let jobs = store.jobs_by_session(JobStage::Transcribe).unwrap();
    assert_eq!(jobs[&id].status, JobStatus::Done);
    assert_eq!(jobs[&id].progress, 1.0);
}

#[test]
fn paused_jobs_come_back_with_their_time() {
    use inkora_core::{JobStage, JobStatus};

    let mut store = Store::open_in_memory().unwrap();
    store.create_session(&imported("IA"), &[], None).unwrap();
    let id = store.list_sessions().unwrap()[0].id;
    store
        .queue_job(id, JobStage::Analyze, &serde_json::json!({"redo": true}))
        .unwrap();
    store.start_job(id, JobStage::Analyze, "h").unwrap();
    store
        .pause_job(id, JobStage::Analyze, Timestamp(42), "límite de uso")
        .unwrap();
    let job = store.job(id, JobStage::Analyze).unwrap().unwrap();
    assert_eq!(job.status, JobStatus::Paused);
    assert_eq!(job.resume_at, Some(Timestamp(42)));
    assert_eq!(job.error.as_deref(), Some("límite de uso"));
    assert_eq!(
        store.pending_jobs().unwrap(),
        [(id, JobStage::Analyze, Some(Timestamp(42)))]
    );
    let opts: serde_json::Value = store.job_options(id, JobStage::Analyze).unwrap();
    assert_eq!(opts["redo"], true);

    store
        .finish_job(id, JobStage::Analyze, JobStatus::Waiting, Some("confirma"))
        .unwrap();
    assert!(store.pending_jobs().unwrap().is_empty());
}

#[test]
fn frames_outputs_and_settings() {
    use inkora_core::{OutputKind, Summary};

    let mut store = Store::open_in_memory().unwrap();
    store.create_session(&imported("IA"), &[], None).unwrap();
    let id = store.list_sessions().unwrap()[0].id;

    let frame = NewFrame {
        t: t(5_000),
        file: "frames/5000.jpg".into(),
        width: 1920,
        height: 1080,
        hash: u64::MAX,
        sharpness: 12.5,
    };
    let f = store.add_frame(id, &frame).unwrap();
    assert_eq!(store.add_frame(id, &frame).unwrap(), f);
    assert_eq!(store.frame_signature(f).unwrap(), Some((u64::MAX, 12.5)));
    store
        .set_frame_ocr(f, "Puerto de escucha 8443", "[]")
        .unwrap();
    let hits = store.search(id, "escucha", 10).unwrap();
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].source, SearchSource::Screen);
    assert_eq!(hits[0].t, t(5_000));
    assert_eq!(
        store.frames(id).unwrap()[0].ocr_text.as_deref(),
        Some("Puerto de escucha 8443")
    );

    let summary = Summary {
        title: "v1".into(),
        ..Default::default()
    };
    store
        .save_output(
            id,
            OutputKind::Summary,
            "Resumen",
            &summary,
            None,
            Some("claude"),
            None,
        )
        .unwrap();
    let v2 = Summary {
        title: "v2".into(),
        ..Default::default()
    };
    store
        .save_output(
            id,
            OutputKind::Summary,
            "Resumen",
            &v2,
            None,
            Some("codex"),
            Some("gpt"),
        )
        .unwrap();
    store
        .save_output(id, OutputKind::Custom, "Acta", &v2, None, None, None)
        .unwrap();
    let current = store.current_outputs(id).unwrap();
    assert_eq!(current.len(), 2);
    assert_eq!(current[0].kind, OutputKind::Summary);
    assert_eq!(current[0].parse::<Summary>().unwrap().title, "v2");
    assert_eq!(
        store
            .output_history(id, OutputKind::Summary, "Resumen")
            .unwrap()
            .len(),
        2
    );

    store.set_setting_json("ai.text", &"claude").unwrap();
    assert_eq!(
        store.setting_json::<String>("ai.text").unwrap().as_deref(),
        Some("claude")
    );

    store
        .log_ai_run(&AiRun {
            session: Some(id),
            step: "summary".into(),
            provider: "claude".into(),
            model: None,
            started_at: Timestamp(1),
            duration_ms: 2000,
            status: "ok".into(),
            error: None,
            prompt_chars: 100,
            images: 0,
            output_chars: 50,
        })
        .unwrap();
    assert_eq!(store.ai_runs(Some(id), 10).unwrap()[0].session, Some(id));

    // Deleting the session removes everything that hangs from it.
    store.delete_session(id).unwrap();
    assert!(store.ai_runs(None, 10).unwrap().is_empty());
}
