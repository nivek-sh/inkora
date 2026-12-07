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
