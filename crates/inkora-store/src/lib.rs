//! Inkora persistence: one SQLite database for every session plus a folder
//! per session for derived files (audio, frames, exports).
//!
//! ```text
//! <root>/inkora.db
//! <root>/sessions/<uuid>/
//! ```
//!
//! The store is synchronous and owned by the UI thread: the writes it does
//! (a note, a title) take well under a millisecond with WAL enabled.

mod analysis;
mod jobs;
mod migrations;
mod search;
mod transcript;

use std::path::{Path, PathBuf};

use inkora_core::{
    Brief, BriefId, MediaInfo, MediaRef, MediaTime, MediaTrack, Note, NoteId, NoteKind, NoteOrigin,
    Session, SessionId, SessionSource, Timestamp, TrackKind, normalize_brief_text,
};
use rusqlite::{Connection, OptionalExtension, Row, params};
use uuid::Uuid;

pub use analysis::{AiRun, NewFrame, OutputRow};
pub use migrations::SCHEMA_VERSION;
pub use search::{MATCH_END, MATCH_START, SearchHit, SearchSource};

#[derive(Debug, thiserror::Error)]
pub enum StoreError {
    #[error(transparent)]
    Sqlite(#[from] rusqlite::Error),
    #[error(transparent)]
    Io(#[from] std::io::Error),
    #[error("database schema v{found} is newer than this build supports (v{supported})")]
    FutureSchema { found: u32, supported: u32 },
    #[error("corrupt value in column {column}: {value:?}")]
    Corrupt { column: &'static str, value: String },
    #[error("no data folder: set INKORA_DATA_DIR")]
    NoDataDir,
}

pub type Result<T, E = StoreError> = std::result::Result<T, E>;

/// A row of the session list.
#[derive(Debug, Clone, PartialEq)]
pub struct SessionSummary {
    pub id: SessionId,
    pub title: String,
    pub source: SessionSource,
    pub duration: Option<MediaTime>,
    pub note_count: u32,
    pub updated_at: Timestamp,
}

pub struct Store {
    conn: Connection,
    root: Option<PathBuf>,
}

impl Store {
    /// `INKORA_DATA_DIR` if set, otherwise `%APPDATA%\Inkora`.
    pub fn default_root() -> Result<PathBuf> {
        if let Some(dir) = std::env::var_os("INKORA_DATA_DIR") {
            return Ok(PathBuf::from(dir));
        }
        dirs::data_dir()
            .map(|d| d.join("Inkora"))
            .ok_or(StoreError::NoDataDir)
    }

    /// Opens (creating if needed) the database under `root` and migrates it.
    pub fn open(root: &Path) -> Result<Self> {
        std::fs::create_dir_all(root.join("sessions"))?;
        let conn = Connection::open(root.join("inkora.db"))?;
        conn.pragma_update(None, "journal_mode", "WAL")?;
        Self::init(conn, Some(root.to_path_buf()))
    }

    /// Database without files on disk, for tests.
    pub fn open_in_memory() -> Result<Self> {
        Self::init(Connection::open_in_memory()?, None)
    }

    fn init(mut conn: Connection, root: Option<PathBuf>) -> Result<Self> {
        conn.pragma_update(None, "foreign_keys", true)?;
        conn.pragma_update(None, "synchronous", "NORMAL")?;
        // The pipeline writes from its own connection while the UI reads.
        conn.busy_timeout(std::time::Duration::from_secs(5))?;
        migrations::migrate(&mut conn)?;
        Ok(Self { conn, root })
    }

    /// Folder for files derived from a session (audio, frames, exports).
    pub fn session_dir(&self, id: SessionId) -> Option<PathBuf> {
        self.root
            .as_ref()
            .map(|r| r.join("sessions").join(id.to_string()))
    }

    // ----- sessions -------------------------------------------------------

    /// Creates the session with its probed tracks and optional instructions
    /// in a single transaction.
    pub fn create_session(
        &mut self,
        session: &Session,
        tracks: &[MediaTrack],
        brief: Option<&str>,
    ) -> Result<Option<Brief>> {
        let tx = self.conn.transaction()?;
        tx.execute(
            "INSERT INTO sessions (id, title, source, media_path, media_size, media_fingerprint,
                                   duration_ms, created_at, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
            params![
                session.id.0.to_string(),
                session.title,
                session.source.as_str(),
                session.media.path.to_string_lossy(),
                session.media.size.map(|s| s as i64),
                session.media.fingerprint,
                session.duration.map(|d| d.as_millis() as i64),
                session.created_at.0,
                session.updated_at.0,
            ],
        )?;
        insert_tracks(&tx, session.id, tracks)?;
        let brief = match brief.and_then(normalize_brief_text) {
            Some(text) => Some(insert_brief(&tx, session.id, &text)?),
            None => None,
        };
        tx.commit()?;
        if let Some(dir) = self.session_dir(session.id) {
            std::fs::create_dir_all(dir)?;
        }
        Ok(brief)
    }

    /// Most recently touched first.
    pub fn list_sessions(&self) -> Result<Vec<SessionSummary>> {
        let mut stmt = self.conn.prepare(
            "SELECT s.id, s.title, s.source, s.duration_ms, s.updated_at,
                    (SELECT COUNT(*) FROM notes n WHERE n.session_id = s.id)
             FROM sessions s
             ORDER BY s.updated_at DESC, s.rowid DESC",
        )?;
        let rows = stmt.query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, Option<i64>>(3)?,
                r.get::<_, i64>(4)?,
                r.get::<_, u32>(5)?,
            ))
        })?;
        rows.map(|row| {
            let (id, title, source, duration, updated, notes) = row?;
            Ok(SessionSummary {
                id: parse_session_id(&id)?,
                title,
                source: parse_source(&source)?,
                duration: duration.map(millis),
                note_count: notes,
                updated_at: Timestamp(updated),
            })
        })
        .collect()
    }

    pub fn session(&self, id: SessionId) -> Result<Option<Session>> {
        let row = self
            .conn
            .query_row(
                "SELECT title, source, media_path, media_size, media_fingerprint, duration_ms,
                        created_at, updated_at
                 FROM sessions WHERE id = ?1",
                [id.0.to_string()],
                |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, String>(2)?,
                        r.get::<_, Option<i64>>(3)?,
                        r.get::<_, Option<String>>(4)?,
                        r.get::<_, Option<i64>>(5)?,
                        r.get::<_, i64>(6)?,
                        r.get::<_, i64>(7)?,
                    ))
                },
            )
            .optional()?;
        let Some((title, source, path, size, fingerprint, duration, created, updated)) = row else {
            return Ok(None);
        };
        Ok(Some(Session {
            id,
            title,
            source: parse_source(&source)?,
            media: MediaRef {
                path: PathBuf::from(path),
                size: size.map(|s| s as u64),
                fingerprint,
            },
            duration: duration.map(millis),
            created_at: Timestamp(created),
            updated_at: Timestamp(updated),
        }))
    }

    /// Stores what a probe learned: duration and the full track list.
    pub fn set_media_info(&mut self, id: SessionId, info: &MediaInfo) -> Result<()> {
        let tx = self.conn.transaction()?;
        tx.execute(
            "UPDATE sessions SET duration_ms = COALESCE(?2, duration_ms) WHERE id = ?1",
            params![
                id.0.to_string(),
                info.duration.map(|d| d.as_millis() as i64)
            ],
        )?;
        tx.execute(
            "DELETE FROM media_tracks WHERE session_id = ?1",
            [id.0.to_string()],
        )?;
        insert_tracks(&tx, id, &info.tracks)?;
        tx.commit()?;
        Ok(())
    }

    /// Fills in the duration when only the player could tell it.
    pub fn set_duration(&self, id: SessionId, duration: MediaTime) -> Result<()> {
        self.conn.execute(
            "UPDATE sessions SET duration_ms = ?2 WHERE id = ?1",
            params![id.0.to_string(), duration.as_millis() as i64],
        )?;
        Ok(())
    }

    pub fn tracks(&self, id: SessionId) -> Result<Vec<MediaTrack>> {
        let mut stmt = self.conn.prepare(
            "SELECT idx, kind, codec, label, language, width, height, fps, channels, sample_rate
             FROM media_tracks WHERE session_id = ?1 ORDER BY idx",
        )?;
        let rows = stmt.query_map([id.0.to_string()], |r| {
            Ok(MediaTrack {
                index: r.get(0)?,
                kind: TrackKind::parse(&r.get::<_, String>(1)?),
                codec: r.get(2)?,
                label: r.get(3)?,
                language: r.get(4)?,
                width: r.get(5)?,
                height: r.get(6)?,
                fps: r.get(7)?,
                channels: r.get(8)?,
                sample_rate: r.get(9)?,
            })
        })?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// Points the session at another copy of its media file.
    pub fn relocate_media(&self, id: SessionId, media: &MediaRef) -> Result<()> {
        self.conn.execute(
            "UPDATE sessions SET media_path = ?2, media_size = ?3, media_fingerprint = ?4,
                                 updated_at = ?5
             WHERE id = ?1",
            params![
                id.0.to_string(),
                media.path.to_string_lossy(),
                media.size.map(|s| s as i64),
                media.fingerprint,
                Timestamp::now().0,
            ],
        )?;
        Ok(())
    }

    pub fn rename_session(&self, id: SessionId, title: &str) -> Result<()> {
        self.conn.execute(
            "UPDATE sessions SET title = ?2, updated_at = ?3 WHERE id = ?1",
            params![id.0.to_string(), title, Timestamp::now().0],
        )?;
        Ok(())
    }

    /// Marks the session as recently used so it rises in the list.
    pub fn touch_session(&self, id: SessionId) -> Result<()> {
        self.conn.execute(
            "UPDATE sessions SET updated_at = ?2 WHERE id = ?1",
            params![id.0.to_string(), Timestamp::now().0],
        )?;
        Ok(())
    }

    /// Deletes the session, its rows and its derived files. The original
    /// media file is never touched.
    pub fn delete_session(&self, id: SessionId) -> Result<()> {
        self.conn
            .execute("DELETE FROM sessions WHERE id = ?1", [id.0.to_string()])?;
        if let Some(dir) = self.session_dir(id)
            && dir.exists()
        {
            std::fs::remove_dir_all(dir)?;
        }
        Ok(())
    }

    // ----- notes ----------------------------------------------------------

    /// Notes ordered by media time; same-instant notes in writing order.
    pub fn notes(&self, session: SessionId) -> Result<Vec<Note>> {
        let mut stmt = self.conn.prepare(
            "SELECT id, t_ms, text, kind, origin FROM notes
             WHERE session_id = ?1 ORDER BY t_ms, rowid",
        )?;
        let rows = stmt.query_map([session.0.to_string()], note_from_row)?;
        rows.map(|r| r?).collect()
    }

    pub fn add_note(&self, session: SessionId, note: &Note) -> Result<()> {
        let now = Timestamp::now().0;
        self.conn.execute(
            "INSERT INTO notes (id, session_id, t_ms, text, kind, origin, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            params![
                note.id.0.to_string(),
                session.0.to_string(),
                note.t.as_millis() as i64,
                note.text,
                note.kind.as_str(),
                note.origin.as_str(),
                now,
            ],
        )?;
        self.conn.execute(
            "UPDATE sessions SET updated_at = ?2 WHERE id = ?1",
            params![session.0.to_string(), now],
        )?;
        Ok(())
    }

    pub fn update_note_text(&self, id: NoteId, text: &str) -> Result<()> {
        self.conn.execute(
            "UPDATE notes SET text = ?2 WHERE id = ?1",
            params![id.0.to_string(), text],
        )?;
        Ok(())
    }

    pub fn delete_note(&self, id: NoteId) -> Result<()> {
        self.conn
            .execute("DELETE FROM notes WHERE id = ?1", [id.0.to_string()])?;
        Ok(())
    }

    // ----- session instructions -------------------------------------------

    /// The instructions currently in effect for the session, if any.
    pub fn brief(&self, session: SessionId) -> Result<Option<Brief>> {
        self.conn
            .query_row(
                "SELECT b.id, b.version, b.text, b.created_at
                 FROM sessions s JOIN session_briefs b ON b.id = s.active_brief_id
                 WHERE s.id = ?1",
                [session.0.to_string()],
                brief_from_row,
            )
            .optional()?
            .transpose()
    }

    /// Saves new instructions as the next version. Blank text clears the
    /// active instructions (history is kept). Unchanged text is a no-op.
    pub fn save_brief(&mut self, session: SessionId, text: &str) -> Result<Option<Brief>> {
        let current = self.brief(session)?;
        let Some(text) = normalize_brief_text(text) else {
            self.conn.execute(
                "UPDATE sessions SET active_brief_id = NULL WHERE id = ?1",
                [session.0.to_string()],
            )?;
            return Ok(None);
        };
        if current.as_ref().is_some_and(|b| b.text == text) {
            return Ok(current);
        }
        let tx = self.conn.transaction()?;
        let brief = insert_brief(&tx, session, &text)?;
        tx.commit()?;
        Ok(Some(brief))
    }

    /// Every saved version, newest first.
    pub fn brief_history(&self, session: SessionId) -> Result<Vec<Brief>> {
        let mut stmt = self.conn.prepare(
            "SELECT id, version, text, created_at FROM session_briefs
             WHERE session_id = ?1 ORDER BY version DESC",
        )?;
        let rows = stmt.query_map([session.0.to_string()], brief_from_row)?;
        rows.map(|r| r?).collect()
    }
}

fn insert_tracks(conn: &Connection, id: SessionId, tracks: &[MediaTrack]) -> Result<()> {
    let mut stmt = conn.prepare(
        "INSERT INTO media_tracks (session_id, idx, kind, codec, label, language, width, height,
                                   fps, channels, sample_rate)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
    )?;
    for t in tracks {
        stmt.execute(params![
            id.0.to_string(),
            t.index,
            t.kind.as_str(),
            t.codec,
            t.label,
            t.language,
            t.width,
            t.height,
            t.fps,
            t.channels,
            t.sample_rate,
        ])?;
    }
    Ok(())
}

/// Inserts the next version and makes it the active one.
fn insert_brief(conn: &Connection, session: SessionId, text: &str) -> Result<Brief> {
    let version: u32 = conn.query_row(
        "SELECT COALESCE(MAX(version), 0) + 1 FROM session_briefs WHERE session_id = ?1",
        [session.0.to_string()],
        |r| r.get(0),
    )?;
    let brief = Brief {
        id: BriefId::new(),
        version,
        text: text.to_owned(),
        created_at: Timestamp::now(),
    };
    conn.execute(
        "INSERT INTO session_briefs (id, session_id, version, text, created_at)
         VALUES (?1, ?2, ?3, ?4, ?5)",
        params![
            brief.id.0.to_string(),
            session.0.to_string(),
            brief.version,
            brief.text,
            brief.created_at.0,
        ],
    )?;
    conn.execute(
        "UPDATE sessions SET active_brief_id = ?2 WHERE id = ?1",
        params![session.0.to_string(), brief.id.0.to_string()],
    )?;
    Ok(brief)
}

fn note_from_row(r: &Row<'_>) -> rusqlite::Result<Result<Note>> {
    let id: String = r.get(0)?;
    let t: i64 = r.get(1)?;
    let text: String = r.get(2)?;
    let kind: String = r.get(3)?;
    let origin: String = r.get(4)?;
    Ok((|| {
        Ok(Note {
            id: NoteId(parse_uuid("notes.id", &id)?),
            t: millis(t),
            text,
            kind: NoteKind::parse(&kind).ok_or_else(|| corrupt("notes.kind", &kind))?,
            origin: NoteOrigin::parse(&origin).ok_or_else(|| corrupt("notes.origin", &origin))?,
        })
    })())
}

fn brief_from_row(r: &Row<'_>) -> rusqlite::Result<Result<Brief>> {
    let id: String = r.get(0)?;
    let version: u32 = r.get(1)?;
    let text: String = r.get(2)?;
    let created: i64 = r.get(3)?;
    Ok(parse_uuid("session_briefs.id", &id).map(|id| Brief {
        id: BriefId(id),
        version,
        text,
        created_at: Timestamp(created),
    }))
}

fn millis(ms: i64) -> MediaTime {
    MediaTime::from_millis(ms.max(0) as u64)
}

fn corrupt(column: &'static str, value: &str) -> StoreError {
    StoreError::Corrupt {
        column,
        value: value.to_owned(),
    }
}

fn parse_uuid(column: &'static str, s: &str) -> Result<Uuid> {
    Uuid::parse_str(s).map_err(|_| corrupt(column, s))
}

fn parse_session_id(s: &str) -> Result<SessionId> {
    parse_uuid("sessions.id", s).map(SessionId)
}

fn parse_source(s: &str) -> Result<SessionSource> {
    SessionSource::parse(s).ok_or_else(|| corrupt("sessions.source", s))
}

#[cfg(test)]
mod tests;
