//! Schema migrations, applied in order and tracked with `PRAGMA user_version`.
//!
//! Never edit a migration that has shipped: append a new one.

use rusqlite::Connection;

use crate::Result;

/// Migration `i` takes the schema from version `i` to `i + 1`.
const MIGRATIONS: &[&str] = &[
    // 1: sessions, tracks, notes and session instructions.
    r#"
    CREATE TABLE sessions (
        id                TEXT PRIMARY KEY,
        title             TEXT NOT NULL,
        source            TEXT NOT NULL CHECK (source IN ('recorded', 'imported')),
        media_path        TEXT NOT NULL,
        media_size        INTEGER,
        media_fingerprint TEXT,
        duration_ms       INTEGER,
        status            TEXT NOT NULL DEFAULT 'ready',
        active_brief_id   TEXT,
        created_at        INTEGER NOT NULL,
        updated_at        INTEGER NOT NULL
    );

    CREATE TABLE media_tracks (
        session_id  TEXT NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,
        idx         INTEGER NOT NULL,
        kind        TEXT NOT NULL,
        codec       TEXT,
        label       TEXT,
        language    TEXT,
        width       INTEGER,
        height      INTEGER,
        fps         REAL,
        channels    INTEGER,
        sample_rate INTEGER,
        PRIMARY KEY (session_id, idx)
    );

    CREATE TABLE notes (
        id         TEXT PRIMARY KEY,
        session_id TEXT NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,
        t_ms       INTEGER NOT NULL CHECK (t_ms >= 0),
        text       TEXT NOT NULL,
        kind       TEXT NOT NULL DEFAULT 'note',
        origin     TEXT NOT NULL,
        created_at INTEGER NOT NULL
    );
    -- Same-instant notes keep the order they were written in (rowid).
    CREATE INDEX notes_by_time ON notes(session_id, t_ms);

    CREATE TABLE session_briefs (
        id         TEXT PRIMARY KEY,
        session_id TEXT NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,
        version    INTEGER NOT NULL,
        text       TEXT NOT NULL,
        plan_json  TEXT,
        created_at INTEGER NOT NULL,
        UNIQUE (session_id, version)
    );

    CREATE TABLE brief_templates (
        id         TEXT PRIMARY KEY,
        name       TEXT NOT NULL,
        text       TEXT NOT NULL,
        created_at INTEGER NOT NULL
    );
    "#,
    // 2: background jobs, transcript and full-text search.
    r#"
    CREATE TABLE jobs (
        session_id  TEXT NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,
        stage       TEXT NOT NULL,
        status      TEXT NOT NULL,
        progress    REAL NOT NULL DEFAULT 0,
        options     TEXT,
        input_hash  TEXT,
        state       TEXT,
        error       TEXT,
        created_at  INTEGER NOT NULL,
        started_at  INTEGER,
        finished_at INTEGER,
        PRIMARY KEY (session_id, stage)
    );

    CREATE TABLE transcript_segments (
        id         INTEGER PRIMARY KEY,
        session_id TEXT NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,
        -- Audio chunk that produced the segment; resuming redoes from a chunk on.
        chunk      INTEGER NOT NULL,
        start_ms   INTEGER NOT NULL,
        end_ms     INTEGER NOT NULL,
        text       TEXT NOT NULL,
        confidence REAL
    );
    CREATE INDEX transcript_by_time ON transcript_segments(session_id, start_ms);

    CREATE TABLE transcript_words (
        segment_id INTEGER NOT NULL REFERENCES transcript_segments(id) ON DELETE CASCADE,
        idx        INTEGER NOT NULL,
        start_ms   INTEGER NOT NULL,
        end_ms     INTEGER NOT NULL,
        word       TEXT NOT NULL,
        prob       REAL NOT NULL,
        PRIMARY KEY (segment_id, idx)
    ) WITHOUT ROWID;

    -- Accent-insensitive search: "transcripcion" finds "transcripción".
    CREATE VIRTUAL TABLE transcript_fts USING fts5(
        text, content = 'transcript_segments', content_rowid = 'id',
        tokenize = 'unicode61 remove_diacritics 2'
    );
    CREATE TRIGGER transcript_fts_ai AFTER INSERT ON transcript_segments BEGIN
        INSERT INTO transcript_fts(rowid, text) VALUES (new.id, new.text);
    END;
    CREATE TRIGGER transcript_fts_ad AFTER DELETE ON transcript_segments BEGIN
        INSERT INTO transcript_fts(transcript_fts, rowid, text) VALUES ('delete', old.id, old.text);
    END;
    CREATE TRIGGER transcript_fts_au AFTER UPDATE ON transcript_segments BEGIN
        INSERT INTO transcript_fts(transcript_fts, rowid, text) VALUES ('delete', old.id, old.text);
        INSERT INTO transcript_fts(rowid, text) VALUES (new.id, new.text);
    END;

    CREATE VIRTUAL TABLE notes_fts USING fts5(
        text, content = 'notes', content_rowid = 'rowid',
        tokenize = 'unicode61 remove_diacritics 2'
    );
    INSERT INTO notes_fts(rowid, text) SELECT rowid, text FROM notes;
    CREATE TRIGGER notes_fts_ai AFTER INSERT ON notes BEGIN
        INSERT INTO notes_fts(rowid, text) VALUES (new.rowid, new.text);
    END;
    CREATE TRIGGER notes_fts_ad AFTER DELETE ON notes BEGIN
        INSERT INTO notes_fts(notes_fts, rowid, text) VALUES ('delete', old.rowid, old.text);
    END;
    CREATE TRIGGER notes_fts_au AFTER UPDATE ON notes BEGIN
        INSERT INTO notes_fts(notes_fts, rowid, text) VALUES ('delete', old.rowid, old.text);
        INSERT INTO notes_fts(rowid, text) VALUES (new.rowid, new.text);
    END;
    "#,
    // 3: analysis — frames with OCR, AI outputs, AI call log, settings.
    r#"
    ALTER TABLE jobs ADD COLUMN resume_at INTEGER;

    CREATE TABLE frames (
        id          INTEGER PRIMARY KEY,
        session_id  TEXT NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,
        t_ms        INTEGER NOT NULL CHECK (t_ms >= 0),
        -- Relative to the session folder.
        file        TEXT NOT NULL,
        width       INTEGER NOT NULL,
        height      INTEGER NOT NULL,
        hash        INTEGER NOT NULL,
        sharpness   REAL NOT NULL,
        ocr_text    TEXT,
        -- OCR lines with their boxes (JSON).
        ocr_lines   TEXT,
        UNIQUE (session_id, t_ms)
    );

    CREATE VIRTUAL TABLE frames_fts USING fts5(
        ocr_text, content = 'frames', content_rowid = 'id',
        tokenize = 'unicode61 remove_diacritics 2'
    );
    CREATE TRIGGER frames_fts_ai AFTER INSERT ON frames BEGIN
        INSERT INTO frames_fts(rowid, ocr_text) VALUES (new.id, new.ocr_text);
    END;
    CREATE TRIGGER frames_fts_ad AFTER DELETE ON frames BEGIN
        INSERT INTO frames_fts(frames_fts, rowid, ocr_text) VALUES ('delete', old.id, old.ocr_text);
    END;
    CREATE TRIGGER frames_fts_au AFTER UPDATE ON frames BEGIN
        INSERT INTO frames_fts(frames_fts, rowid, ocr_text) VALUES ('delete', old.id, old.ocr_text);
        INSERT INTO frames_fts(rowid, ocr_text) VALUES (new.id, new.ocr_text);
    END;

    -- Every output version is kept; the newest of a kind (and title, for
    -- custom outputs) is the current one.
    CREATE TABLE outputs (
        id          TEXT PRIMARY KEY,
        session_id  TEXT NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,
        kind        TEXT NOT NULL,
        title       TEXT NOT NULL,
        body        TEXT NOT NULL,
        brief_id    TEXT,
        provider    TEXT,
        model       TEXT,
        created_at  INTEGER NOT NULL
    );
    CREATE INDEX outputs_by_session ON outputs(session_id, kind, created_at);

    CREATE TABLE ai_runs (
        id           INTEGER PRIMARY KEY,
        session_id   TEXT REFERENCES sessions(id) ON DELETE CASCADE,
        step         TEXT NOT NULL,
        provider     TEXT NOT NULL,
        model        TEXT,
        started_at   INTEGER NOT NULL,
        duration_ms  INTEGER NOT NULL,
        status       TEXT NOT NULL,
        error        TEXT,
        prompt_chars INTEGER NOT NULL,
        images       INTEGER NOT NULL,
        output_chars INTEGER NOT NULL
    );
    CREATE INDEX ai_runs_by_session ON ai_runs(session_id, started_at);

    CREATE TABLE settings (
        key   TEXT PRIMARY KEY,
        value TEXT NOT NULL
    );
    "#,
];

/// Latest schema version this build understands.
pub const SCHEMA_VERSION: u32 = MIGRATIONS.len() as u32;

pub fn migrate(conn: &mut Connection) -> Result<()> {
    let current: u32 = conn.query_row("PRAGMA user_version", [], |r| r.get(0))?;
    if current > SCHEMA_VERSION {
        return Err(crate::StoreError::FutureSchema {
            found: current,
            supported: SCHEMA_VERSION,
        });
    }
    for (i, sql) in MIGRATIONS.iter().enumerate().skip(current as usize) {
        let tx = conn.transaction()?;
        tx.execute_batch(sql)?;
        tx.pragma_update(None, "user_version", i as u32 + 1)?;
        tx.commit()?;
        tracing::info!(version = i + 1, "database migrated");
    }
    Ok(())
}
