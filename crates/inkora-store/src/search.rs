//! Full-text search over a session's transcript, notes and the text read
//! on its screenshots (FTS5).

use inkora_core::{MediaTime, SessionId};
use rusqlite::params;

use crate::{Result, Store, millis};

/// Marks the matched terms inside [`SearchHit::snippet`].
pub const MATCH_START: char = '\u{2}';
pub const MATCH_END: char = '\u{3}';

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SearchSource {
    Transcript,
    Note,
    /// Text read on a screenshot (OCR).
    Screen,
}

#[derive(Debug, Clone, PartialEq)]
pub struct SearchHit {
    pub source: SearchSource,
    pub t: MediaTime,
    /// Excerpt with matches wrapped in [`MATCH_START`] / [`MATCH_END`].
    pub snippet: String,
}

impl Store {
    /// Transcript segments, notes and screenshots matching `query`, in time order.
    /// Accents and case are ignored; the last word matches as a prefix so
    /// results appear while typing.
    pub fn search(&self, session: SessionId, query: &str, limit: usize) -> Result<Vec<SearchHit>> {
        let Some(fts) = fts_query(query) else {
            return Ok(Vec::new());
        };
        let marks = (MATCH_START.to_string(), MATCH_END.to_string());
        let mut hits = Vec::new();

        let mut stmt = self.conn.prepare(
            "SELECT s.start_ms, snippet(transcript_fts, 0, ?3, ?4, '…', 16)
             FROM transcript_fts JOIN transcript_segments s ON s.id = transcript_fts.rowid
             WHERE transcript_fts MATCH ?2 AND s.session_id = ?1
             ORDER BY s.start_ms LIMIT ?5",
        )?;
        let rows = stmt.query_map(
            params![session.0.to_string(), fts, marks.0, marks.1, limit as i64],
            |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?)),
        )?;
        for row in rows {
            let (t, snippet) = row?;
            hits.push(SearchHit {
                source: SearchSource::Transcript,
                t: millis(t),
                snippet,
            });
        }

        let mut stmt = self.conn.prepare(
            "SELECT n.t_ms, snippet(notes_fts, 0, ?3, ?4, '…', 16)
             FROM notes_fts JOIN notes n ON n.rowid = notes_fts.rowid
             WHERE notes_fts MATCH ?2 AND n.session_id = ?1
             ORDER BY n.t_ms LIMIT ?5",
        )?;
        let rows = stmt.query_map(
            params![session.0.to_string(), fts, marks.0, marks.1, limit as i64],
            |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?)),
        )?;
        for row in rows {
            let (t, snippet) = row?;
            hits.push(SearchHit {
                source: SearchSource::Note,
                t: millis(t),
                snippet,
            });
        }

        let mut stmt = self.conn.prepare(
            "SELECT f.t_ms, snippet(frames_fts, 0, ?3, ?4, '…', 16)
             FROM frames_fts JOIN frames f ON f.id = frames_fts.rowid
             WHERE frames_fts MATCH ?2 AND f.session_id = ?1
             ORDER BY f.t_ms LIMIT ?5",
        )?;
        let rows = stmt.query_map(
            params![session.0.to_string(), fts, marks.0, marks.1, limit as i64],
            |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?)),
        )?;
        for row in rows {
            let (t, snippet) = row?;
            hits.push(SearchHit {
                source: SearchSource::Screen,
                t: millis(t),
                snippet,
            });
        }

        hits.sort_by_key(|h| h.t);
        hits.truncate(limit);
        Ok(hits)
    }
}

/// Turns user input into a safe FTS5 query: every word quoted (so `-`, `:`
/// or `"` are literal) and the last one as a prefix. `None` if nothing is left.
pub(crate) fn fts_query(input: &str) -> Option<String> {
    let words: Vec<String> = input
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .map(|w| format!("\"{w}\""))
        .collect();
    let (last, rest) = words.split_last()?;
    let mut q = rest.join(" ");
    if !q.is_empty() {
        q.push(' ');
    }
    q.push_str(last);
    q.push('*');
    Some(q)
}

#[cfg(test)]
mod tests {
    use super::fts_query;

    #[test]
    fn queries_are_quoted_and_prefixed() {
        assert_eq!(fts_query("  "), None);
        assert_eq!(fts_query("nmap"), Some("\"nmap\"*".into()));
        assert_eq!(
            fts_query("escaneo de puer"),
            Some("\"escaneo\" \"de\" \"puer\"*".into())
        );
        // Operators and quotes become plain separators.
        assert_eq!(fts_query("a\" OR -b:"), Some("\"a\" \"OR\" \"b\"*".into()));
    }
}
