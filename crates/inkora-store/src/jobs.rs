//! Background jobs: one row per session and stage, the source of truth for
//! what the pipeline must (re)do after a restart.

use std::collections::HashMap;

use inkora_core::{Job, JobStage, JobStatus, SessionId, Timestamp, TranscribeOptions};
use rusqlite::{OptionalExtension, params};

use crate::{Result, Store, corrupt, parse_session_id};

impl Store {
    pub fn job(&self, session: SessionId, stage: JobStage) -> Result<Option<Job>> {
        self.conn
            .query_row(
                "SELECT status, progress, options, input_hash, state, error
                 FROM jobs WHERE session_id = ?1 AND stage = ?2",
                params![session.0.to_string(), stage.as_str()],
                |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, f64>(1)?,
                        r.get::<_, Option<String>>(2)?,
                        r.get::<_, Option<String>>(3)?,
                        r.get::<_, Option<String>>(4)?,
                        r.get::<_, Option<String>>(5)?,
                    ))
                },
            )
            .optional()?
            .map(|(status, progress, options, input_hash, state, error)| {
                Ok(Job {
                    stage,
                    status: JobStatus::parse(&status)
                        .ok_or_else(|| corrupt("jobs.status", &status))?,
                    progress: progress as f32,
                    options: parse_options(options.as_deref()),
                    input_hash,
                    state,
                    error,
                })
            })
            .transpose()
    }

    /// Queues the stage for the session, keeping resume state if the inputs
    /// turn out to be the same.
    pub fn queue_job(
        &self,
        session: SessionId,
        stage: JobStage,
        options: &TranscribeOptions,
    ) -> Result<()> {
        let options = serde_json::to_string(options).expect("options serialize");
        self.conn.execute(
            "INSERT INTO jobs (session_id, stage, status, progress, options, created_at)
             VALUES (?1, ?2, 'queued', 0, ?3, ?4)
             ON CONFLICT (session_id, stage) DO UPDATE SET
                status = 'queued', options = excluded.options, error = NULL,
                finished_at = NULL",
            params![
                session.0.to_string(),
                stage.as_str(),
                options,
                Timestamp::now().0
            ],
        )?;
        Ok(())
    }

    /// Marks the job running with the hash of its inputs. A different hash
    /// than last time wipes the resume state.
    pub fn start_job(&self, session: SessionId, stage: JobStage, input_hash: &str) -> Result<()> {
        self.conn.execute(
            "UPDATE jobs SET
                status = 'running',
                state = CASE WHEN input_hash IS ?3 THEN state ELSE NULL END,
                progress = CASE WHEN input_hash IS ?3 THEN progress ELSE 0 END,
                input_hash = ?3, error = NULL, started_at = ?4
             WHERE session_id = ?1 AND stage = ?2",
            params![
                session.0.to_string(),
                stage.as_str(),
                input_hash,
                Timestamp::now().0
            ],
        )?;
        Ok(())
    }

    /// Forgets what a job already did, so its next run starts from scratch
    /// even with the same inputs ("transcribe again").
    pub fn reset_job(&self, session: SessionId, stage: JobStage) -> Result<()> {
        self.conn.execute(
            "UPDATE jobs SET state = NULL, progress = 0, input_hash = NULL
             WHERE session_id = ?1 AND stage = ?2",
            params![session.0.to_string(), stage.as_str()],
        )?;
        Ok(())
    }

    pub fn update_job_progress(
        &self,
        session: SessionId,
        stage: JobStage,
        progress: f32,
        state: Option<&str>,
    ) -> Result<()> {
        self.conn.execute(
            "UPDATE jobs SET progress = ?3, state = COALESCE(?4, state)
             WHERE session_id = ?1 AND stage = ?2",
            params![
                session.0.to_string(),
                stage.as_str(),
                f64::from(progress),
                state
            ],
        )?;
        Ok(())
    }

    pub fn finish_job(
        &self,
        session: SessionId,
        stage: JobStage,
        status: JobStatus,
        error: Option<&str>,
    ) -> Result<()> {
        self.conn.execute(
            "UPDATE jobs SET status = ?3, error = ?4, finished_at = ?5,
                progress = CASE WHEN ?3 = 'done' THEN 1 ELSE progress END
             WHERE session_id = ?1 AND stage = ?2",
            params![
                session.0.to_string(),
                stage.as_str(),
                status.as_str(),
                error,
                Timestamp::now().0
            ],
        )?;
        Ok(())
    }

    /// Jobs to run at startup, oldest first.
    pub fn pending_jobs(&self) -> Result<Vec<(SessionId, JobStage)>> {
        let mut stmt = self.conn.prepare(
            "SELECT session_id, stage FROM jobs
             WHERE status IN ('queued', 'running') ORDER BY created_at",
        )?;
        let rows = stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?;
        rows.map(|row| {
            let (id, stage) = row?;
            Ok((
                parse_session_id(&id)?,
                JobStage::parse(&stage).ok_or_else(|| corrupt("jobs.stage", &stage))?,
            ))
        })
        .collect()
    }

    /// Latest job of a stage for every session that has one, for the list.
    pub fn jobs_by_session(&self, stage: JobStage) -> Result<HashMap<SessionId, Job>> {
        let mut stmt = self
            .conn
            .prepare("SELECT session_id FROM jobs WHERE stage = ?1")?;
        let ids: Vec<String> = stmt
            .query_map([stage.as_str()], |r| r.get(0))?
            .collect::<Result<_, _>>()?;
        let mut out = HashMap::new();
        for id in ids {
            let id = parse_session_id(&id)?;
            if let Some(job) = self.job(id, stage)? {
                out.insert(id, job);
            }
        }
        Ok(out)
    }
}

fn parse_options(json: Option<&str>) -> TranscribeOptions {
    json.and_then(|j| serde_json::from_str(j).ok())
        .unwrap_or_default()
}
