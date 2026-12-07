//! Transcript storage. Segments are written per audio chunk so an
//! interrupted transcription resumes from the first unfinished chunk.

use inkora_core::{SessionId, TranscriptSegment, Word};
use rusqlite::params;

use crate::{Result, Store, millis};

impl Store {
    /// Segments in time order, without words (enough for the panel).
    pub fn transcript(&self, session: SessionId) -> Result<Vec<TranscriptSegment>> {
        let mut stmt = self.conn.prepare(
            "SELECT start_ms, end_ms, text, confidence FROM transcript_segments
             WHERE session_id = ?1 ORDER BY start_ms, id",
        )?;
        let rows = stmt.query_map([session.0.to_string()], |r| {
            Ok(TranscriptSegment {
                start: millis(r.get(0)?),
                end: millis(r.get(1)?),
                text: r.get(2)?,
                confidence: r.get::<_, Option<f64>>(3)?.map(|c| c as f32),
                words: Vec::new(),
            })
        })?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// Words of every segment, in time order. For export and later stages.
    pub fn transcript_with_words(&self, session: SessionId) -> Result<Vec<TranscriptSegment>> {
        let mut segments = Vec::new();
        let mut seg_stmt = self.conn.prepare(
            "SELECT id, start_ms, end_ms, text, confidence FROM transcript_segments
             WHERE session_id = ?1 ORDER BY start_ms, id",
        )?;
        let mut word_stmt = self.conn.prepare(
            "SELECT start_ms, end_ms, word, prob FROM transcript_words
             WHERE segment_id = ?1 ORDER BY idx",
        )?;
        let rows = seg_stmt.query_map([session.0.to_string()], |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, i64>(1)?,
                r.get::<_, i64>(2)?,
                r.get::<_, String>(3)?,
                r.get::<_, Option<f64>>(4)?,
            ))
        })?;
        for row in rows {
            let (id, start, end, text, confidence) = row?;
            let words = word_stmt
                .query_map([id], |r| {
                    Ok(Word {
                        start: millis(r.get(0)?),
                        end: millis(r.get(1)?),
                        text: r.get(2)?,
                        prob: r.get::<_, f64>(3)? as f32,
                    })
                })?
                .collect::<Result<_, _>>()?;
            segments.push(TranscriptSegment {
                start: millis(start),
                end: millis(end),
                text,
                confidence: confidence.map(|c| c as f32),
                words,
            });
        }
        Ok(segments)
    }

    pub fn has_transcript(&self, session: SessionId) -> Result<bool> {
        Ok(self.conn.query_row(
            "SELECT EXISTS (SELECT 1 FROM transcript_segments WHERE session_id = ?1)",
            [session.0.to_string()],
            |r| r.get(0),
        )?)
    }

    /// Replaces the segments of `chunk` and everything after it, so a
    /// resumed run never duplicates text.
    pub fn save_transcript_chunk(
        &mut self,
        session: SessionId,
        chunk: u32,
        segments: &[TranscriptSegment],
    ) -> Result<()> {
        let tx = self.conn.transaction()?;
        tx.execute(
            "DELETE FROM transcript_segments WHERE session_id = ?1 AND chunk >= ?2",
            params![session.0.to_string(), chunk],
        )?;
        {
            let mut seg_stmt = tx.prepare(
                "INSERT INTO transcript_segments (session_id, chunk, start_ms, end_ms, text, confidence)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            )?;
            let mut word_stmt = tx.prepare(
                "INSERT INTO transcript_words (segment_id, idx, start_ms, end_ms, word, prob)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            )?;
            for seg in segments {
                seg_stmt.execute(params![
                    session.0.to_string(),
                    chunk,
                    seg.start.as_millis() as i64,
                    seg.end.as_millis() as i64,
                    seg.text,
                    seg.confidence.map(f64::from),
                ])?;
                let id = tx.last_insert_rowid();
                for (i, w) in seg.words.iter().enumerate() {
                    word_stmt.execute(params![
                        id,
                        i as i64,
                        w.start.as_millis() as i64,
                        w.end.as_millis() as i64,
                        w.text,
                        f64::from(w.prob),
                    ])?;
                }
            }
        }
        tx.commit()?;
        Ok(())
    }

    /// Drops every segment from `chunk` on (0 clears the transcript).
    pub fn truncate_transcript(&self, session: SessionId, chunk: u32) -> Result<()> {
        self.conn.execute(
            "DELETE FROM transcript_segments WHERE session_id = ?1 AND chunk >= ?2",
            params![session.0.to_string(), chunk],
        )?;
        Ok(())
    }
}
