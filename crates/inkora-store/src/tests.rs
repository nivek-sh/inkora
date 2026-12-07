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
