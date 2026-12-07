//! What the analysis stage keeps: screenshots with their OCR, AI outputs
//! (every version), a log of AI calls and app settings.

use inkora_core::{BriefId, Frame, MediaTime, OutputKind, SessionId, Timestamp};
use rusqlite::{OptionalExtension, Row, params};
use serde::Serialize;
use serde::de::DeserializeOwned;
use uuid::Uuid;

use crate::{Result, Store, corrupt, millis, parse_uuid};

/// A screenshot about to be saved.
#[derive(Debug, Clone, PartialEq)]
pub struct NewFrame {
    pub t: MediaTime,
    pub file: String,
    pub width: u32,
    pub height: u32,
    pub hash: u64,
    pub sharpness: f32,
}

/// A saved AI output (one version).
#[derive(Debug, Clone, PartialEq)]
pub struct OutputRow {
    pub id: Uuid,
    pub kind: OutputKind,
    pub title: String,
    /// JSON of the kind's type (`SessionMap`, `Summary`, `Guide`, `Document`).
    pub body: String,
    pub brief_id: Option<BriefId>,
    pub provider: Option<String>,
    pub model: Option<String>,
    pub created_at: Timestamp,
}

impl OutputRow {
    pub fn parse<T: DeserializeOwned>(&self) -> Option<T> {
        serde_json::from_str(&self.body)
            .inspect_err(|e| tracing::warn!(id = %self.id, "unreadable output: {e}"))
            .ok()
    }
}

/// One call to an AI provider, for the log in Settings.
#[derive(Debug, Clone, PartialEq)]
pub struct AiRun {
    pub session: Option<SessionId>,
    pub step: String,
    pub provider: String,
    pub model: Option<String>,
    pub started_at: Timestamp,
    pub duration_ms: u64,
    /// `ok`, `error`, `limit`.
    pub status: String,
    pub error: Option<String>,
    pub prompt_chars: usize,
    pub images: usize,
    pub output_chars: usize,
}

impl Store {
    // ----- frames ----------------------------------------------------------

    /// Saves a screenshot; one per instant, so saving the same instant again
    /// returns the existing id.
    pub fn add_frame(&self, session: SessionId, frame: &NewFrame) -> Result<i64> {
        self.conn.execute(
            "INSERT INTO frames (session_id, t_ms, file, width, height, hash, sharpness)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
             ON CONFLICT (session_id, t_ms) DO NOTHING",
            params![
                session.0.to_string(),
                frame.t.as_millis() as i64,
                frame.file,
                frame.width,
                frame.height,
                frame.hash as i64,
                f64::from(frame.sharpness),
            ],
        )?;
        Ok(self.conn.query_row(
            "SELECT id FROM frames WHERE session_id = ?1 AND t_ms = ?2",
            params![session.0.to_string(), frame.t.as_millis() as i64],
            |r| r.get(0),
        )?)
    }

    /// Hash and sharpness of a frame, for dropping look-alikes.
    pub fn frame_signature(&self, id: i64) -> Result<Option<(u64, f32)>> {
        Ok(self
            .conn
            .query_row(
                "SELECT hash, sharpness FROM frames WHERE id = ?1",
                [id],
                |r| Ok((r.get::<_, i64>(0)? as u64, r.get::<_, f64>(1)? as f32)),
            )
            .optional()?)
    }

    pub fn set_frame_ocr(&self, id: i64, text: &str, lines_json: &str) -> Result<()> {
        self.conn.execute(
            "UPDATE frames SET ocr_text = ?2, ocr_lines = ?3 WHERE id = ?1",
            params![id, text, lines_json],
        )?;
        Ok(())
    }

    /// OCR lines of a frame (JSON), if it was read.
    pub fn frame_ocr_lines(&self, id: i64) -> Result<Option<String>> {
        Ok(self
            .conn
            .query_row("SELECT ocr_lines FROM frames WHERE id = ?1", [id], |r| {
                r.get::<_, Option<String>>(0)
            })
            .optional()?
            .flatten())
    }

    pub fn frames(&self, session: SessionId) -> Result<Vec<Frame>> {
        let mut stmt = self.conn.prepare(
            "SELECT id, t_ms, file, width, height, ocr_text FROM frames
             WHERE session_id = ?1 ORDER BY t_ms",
        )?;
        let rows = stmt.query_map([session.0.to_string()], frame_from_row)?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    pub fn frame(&self, id: i64) -> Result<Option<Frame>> {
        Ok(self
            .conn
            .query_row(
                "SELECT id, t_ms, file, width, height, ocr_text FROM frames WHERE id = ?1",
                [id],
                frame_from_row,
            )
            .optional()?)
    }

    /// Forgets every screenshot of the session (the files are the caller's).
    pub fn delete_frames(&self, session: SessionId) -> Result<()> {
        self.conn.execute(
            "DELETE FROM frames WHERE session_id = ?1",
            [session.0.to_string()],
        )?;
        Ok(())
    }

    // ----- outputs ---------------------------------------------------------

    #[allow(clippy::too_many_arguments)]
    pub fn save_output(
        &self,
        session: SessionId,
        kind: OutputKind,
        title: &str,
        body: &impl Serialize,
        brief: Option<BriefId>,
        provider: Option<&str>,
        model: Option<&str>,
    ) -> Result<OutputRow> {
        let row = OutputRow {
            id: Uuid::new_v4(),
            kind,
            title: title.to_string(),
            body: serde_json::to_string(body).expect("output serializes"),
            brief_id: brief,
            provider: provider.map(str::to_string),
            model: model.map(str::to_string),
            created_at: Timestamp::now(),
        };
        self.conn.execute(
            "INSERT INTO outputs (id, session_id, kind, title, body, brief_id, provider, model,
                                  created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
            params![
                row.id.to_string(),
                session.0.to_string(),
                kind.as_str(),
                row.title,
                row.body,
                brief.map(|b| b.0.to_string()),
                row.provider,
                row.model,
                row.created_at.0,
            ],
        )?;
        Ok(row)
    }

    /// Newest version of an output kind.
    pub fn latest_output(&self, session: SessionId, kind: OutputKind) -> Result<Option<OutputRow>> {
        self.conn
            .query_row(
                &format!(
                    "SELECT {OUTPUT_COLUMNS} FROM outputs WHERE session_id = ?1 AND kind = ?2
                     ORDER BY created_at DESC, rowid DESC LIMIT 1"
                ),
                params![session.0.to_string(), kind.as_str()],
                output_from_row,
            )
            .optional()?
            .transpose()
    }

    /// The current outputs: the newest of each kind, and of each title for
    /// custom and literal outputs. Map first, then summary, guide, the rest
    /// by title.
    pub fn current_outputs(&self, session: SessionId) -> Result<Vec<OutputRow>> {
        let mut stmt = self.conn.prepare(&format!(
            "SELECT {OUTPUT_COLUMNS} FROM outputs WHERE session_id = ?1
             ORDER BY created_at DESC, rowid DESC"
        ))?;
        let rows = stmt.query_map([session.0.to_string()], output_from_row)?;
        let mut out: Vec<OutputRow> = Vec::new();
        for row in rows {
            let row = row??;
            let named = matches!(row.kind, OutputKind::Custom | OutputKind::Literal);
            let seen = out
                .iter()
                .any(|o| o.kind == row.kind && (!named || o.title == row.title));
            if !seen {
                out.push(row);
            }
        }
        out.sort_by_key(|o| {
            (
                match o.kind {
                    OutputKind::Map => 0,
                    OutputKind::Summary => 1,
                    OutputKind::Guide => 2,
                    _ => 3,
                },
                o.title.clone(),
            )
        });
        Ok(out)
    }

    pub fn output(&self, id: Uuid) -> Result<Option<OutputRow>> {
        self.conn
            .query_row(
                &format!("SELECT {OUTPUT_COLUMNS} FROM outputs WHERE id = ?1"),
                [id.to_string()],
                output_from_row,
            )
            .optional()?
            .transpose()
    }

    /// Every version of an output (same kind and title), newest first.
    pub fn output_history(
        &self,
        session: SessionId,
        kind: OutputKind,
        title: &str,
    ) -> Result<Vec<OutputRow>> {
        let mut stmt = self.conn.prepare(&format!(
            "SELECT {OUTPUT_COLUMNS} FROM outputs WHERE session_id = ?1 AND kind = ?2
               AND (title = ?3 OR ?2 IN ('map', 'summary', 'guide'))
             ORDER BY created_at DESC, rowid DESC"
        ))?;
        let rows = stmt.query_map(
            params![session.0.to_string(), kind.as_str(), title],
            output_from_row,
        )?;
        rows.map(|r| r?).collect()
    }

    // ----- AI log ----------------------------------------------------------

    pub fn log_ai_run(&self, run: &AiRun) -> Result<()> {
        self.conn.execute(
            "INSERT INTO ai_runs (session_id, step, provider, model, started_at, duration_ms,
                                  status, error, prompt_chars, images, output_chars)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
            params![
                run.session.map(|s| s.0.to_string()),
                run.step,
                run.provider,
                run.model,
                run.started_at.0,
                run.duration_ms as i64,
                run.status,
                run.error,
                run.prompt_chars as i64,
                run.images as i64,
                run.output_chars as i64,
            ],
        )?;
        Ok(())
    }

    /// Latest AI calls, newest first.
    pub fn ai_runs(&self, session: Option<SessionId>, limit: usize) -> Result<Vec<AiRun>> {
        let mut stmt = self.conn.prepare(
            "SELECT session_id, step, provider, model, started_at, duration_ms, status, error,
                    prompt_chars, images, output_chars
             FROM ai_runs WHERE ?1 IS NULL OR session_id = ?1
             ORDER BY started_at DESC, id DESC LIMIT ?2",
        )?;
        let rows = stmt.query_map(
            params![session.map(|s| s.0.to_string()), limit as i64],
            |r| {
                Ok((
                    r.get::<_, Option<String>>(0)?,
                    AiRun {
                        session: None,
                        step: r.get(1)?,
                        provider: r.get(2)?,
                        model: r.get(3)?,
                        started_at: Timestamp(r.get(4)?),
                        duration_ms: r.get::<_, i64>(5)? as u64,
                        status: r.get(6)?,
                        error: r.get(7)?,
                        prompt_chars: r.get::<_, i64>(8)? as usize,
                        images: r.get::<_, i64>(9)? as usize,
                        output_chars: r.get::<_, i64>(10)? as usize,
                    },
                ))
            },
        )?;
        rows.map(|row| {
            let (session, mut run) = row?;
            run.session = session.map(|s| crate::parse_session_id(&s)).transpose()?;
            Ok(run)
        })
        .collect()
    }

    // ----- settings --------------------------------------------------------

    pub fn setting(&self, key: &str) -> Result<Option<String>> {
        Ok(self
            .conn
            .query_row("SELECT value FROM settings WHERE key = ?1", [key], |r| {
                r.get(0)
            })
            .optional()?)
    }

    pub fn set_setting(&self, key: &str, value: &str) -> Result<()> {
        self.conn.execute(
            "INSERT INTO settings (key, value) VALUES (?1, ?2)
             ON CONFLICT (key) DO UPDATE SET value = excluded.value",
            params![key, value],
        )?;
        Ok(())
    }

    /// A setting stored as JSON; `None` when missing or unreadable.
    pub fn setting_json<T: DeserializeOwned>(&self, key: &str) -> Result<Option<T>> {
        Ok(self
            .setting(key)?
            .and_then(|v| serde_json::from_str(&v).ok()))
    }

    pub fn set_setting_json(&self, key: &str, value: &impl Serialize) -> Result<()> {
        self.set_setting(
            key,
            &serde_json::to_string(value).expect("setting serializes"),
        )
    }

    // ----- instruction plans -----------------------------------------------

    /// The plan made from a version of the instructions (JSON `BriefPlan`).
    pub fn brief_plan(&self, brief: BriefId) -> Result<Option<String>> {
        Ok(self
            .conn
            .query_row(
                "SELECT plan_json FROM session_briefs WHERE id = ?1",
                [brief.0.to_string()],
                |r| r.get::<_, Option<String>>(0),
            )
            .optional()?
            .flatten())
    }

    pub fn set_brief_plan(&self, brief: BriefId, plan_json: Option<&str>) -> Result<()> {
        self.conn.execute(
            "UPDATE session_briefs SET plan_json = ?2 WHERE id = ?1",
            params![brief.0.to_string(), plan_json],
        )?;
        Ok(())
    }
}

const OUTPUT_COLUMNS: &str = "id, kind, title, body, brief_id, provider, model, created_at";

fn output_from_row(r: &Row<'_>) -> rusqlite::Result<Result<OutputRow>> {
    let id: String = r.get(0)?;
    let kind: String = r.get(1)?;
    let brief: Option<String> = r.get(4)?;
    let title = r.get(2)?;
    let body = r.get(3)?;
    let provider = r.get(5)?;
    let model = r.get(6)?;
    let created: i64 = r.get(7)?;
    Ok((|| {
        Ok(OutputRow {
            id: parse_uuid("outputs.id", &id)?,
            kind: OutputKind::parse(&kind).ok_or_else(|| corrupt("outputs.kind", &kind))?,
            title,
            body,
            brief_id: brief
                .map(|b| parse_uuid("outputs.brief_id", &b).map(BriefId))
                .transpose()?,
            provider,
            model,
            created_at: Timestamp(created),
        })
    })())
}

fn frame_from_row(r: &Row<'_>) -> rusqlite::Result<Frame> {
    Ok(Frame {
        id: r.get(0)?,
        t: millis(r.get(1)?),
        file: r.get(2)?,
        width: r.get(3)?,
        height: r.get(4)?,
        ocr_text: r.get(5)?,
    })
}
