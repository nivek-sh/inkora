//! Background processing of sessions.
//!
//! A single worker thread takes jobs from a queue and runs them:
//! transcription and analysis (frames, OCR and the AI outputs). It works from
//! the media file on disk and its own database connection, so it keeps going
//! while the window is minimized, another session is open or the video is
//! paused, and nothing is played aloud. Every step is saved: closing the app
//! mid-way resumes from the last finished step on the next start.
//!
//! An AI provider that hits its usage limit pauses the analysis instead of
//! failing it; the job goes on by itself when the limit resets.

mod analyze;
mod transcribe;
mod worker;

use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::JoinHandle;

use anyhow::{Context, Result};
use inkora_core::{BriefPlan, JobStage, JobStatus, SessionId, Timestamp, TranscribeOptions};
use inkora_store::Store;
use serde::{Deserialize, Serialize};

pub use analyze::{AnalyzeStep, CopyPhase, PROMPTS_VERSION, load_ai_settings, save_ai_settings};

/// What the worker is doing for a session.
#[derive(Debug, Clone, PartialEq)]
pub enum Step {
    /// Downloading the Whisper model: bytes done / total.
    Model {
        done: u64,
        total: u64,
    },
    /// Decoding the audio track from the media file.
    Audio,
    /// Loading the model into memory (GPU or CPU).
    Loading,
    /// Transcribing chunk `chunk` (0-based) of `chunks`.
    Transcribe {
        chunk: usize,
        chunks: usize,
    },
    Analyze(AnalyzeStep),
}

#[derive(Debug, Clone, PartialEq)]
pub enum Event {
    Queued {
        session: SessionId,
        stage: JobStage,
    },
    /// `fraction` is the overall progress of the job, 0–1.
    Progress {
        session: SessionId,
        stage: JobStage,
        step: Step,
        fraction: f32,
    },
    /// New transcript segments were saved; reload them.
    TranscriptUpdated(SessionId),
    /// An AI output, the plan or the screenshots changed; reload them.
    OutputsUpdated(SessionId),
    Finished {
        session: SessionId,
        stage: JobStage,
    },
    Failed {
        session: SessionId,
        stage: JobStage,
        error: String,
    },
    Cancelled {
        session: SessionId,
        stage: JobStage,
    },
    /// A usage limit: the job goes on by itself at `until`.
    Paused {
        session: SessionId,
        stage: JobStage,
        until: Timestamp,
        reason: String,
    },
    /// Needs the user: confirm the plan, sign in, choose a provider…
    Waiting {
        session: SessionId,
        stage: JobStage,
        reason: String,
    },
}

impl Event {
    pub fn session(&self) -> SessionId {
        match self {
            Self::TranscriptUpdated(s) | Self::OutputsUpdated(s) => *s,
            Self::Queued { session, .. }
            | Self::Progress { session, .. }
            | Self::Finished { session, .. }
            | Self::Failed { session, .. }
            | Self::Cancelled { session, .. }
            | Self::Paused { session, .. }
            | Self::Waiting { session, .. } => *session,
        }
    }

    pub fn stage(&self) -> Option<JobStage> {
        match self {
            Self::TranscriptUpdated(_) | Self::OutputsUpdated(_) => None,
            Self::Queued { stage, .. }
            | Self::Progress { stage, .. }
            | Self::Finished { stage, .. }
            | Self::Failed { stage, .. }
            | Self::Cancelled { stage, .. }
            | Self::Paused { stage, .. }
            | Self::Waiting { stage, .. } => Some(*stage),
        }
    }
}

/// Options of the analysis stage.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AnalyzeOptions {}

type JobKey = (SessionId, JobStage);

#[derive(Default)]
struct Queue {
    pending: VecDeque<JobKey>,
    /// Paused jobs and when they may go on.
    delayed: Vec<(JobKey, Timestamp)>,
    current: Option<(JobKey, Arc<AtomicBool>)>,
    shutdown: bool,
}

impl Queue {
    fn contains(&self, key: JobKey) -> bool {
        self.pending.contains(&key)
            || self.delayed.iter().any(|(k, _)| *k == key)
            || self.current.as_ref().is_some_and(|(k, _)| *k == key)
    }

    /// Queues the job; a session's transcription goes before its analysis.
    fn push(&mut self, key: JobKey) {
        self.delayed.retain(|(k, _)| *k != key);
        if self.pending.contains(&key) || self.current.as_ref().is_some_and(|(k, _)| *k == key) {
            return;
        }
        if key.1 == JobStage::Transcribe
            && let Some(i) = self
                .pending
                .iter()
                .position(|k| *k == (key.0, JobStage::Analyze))
        {
            self.pending.insert(i, key);
        } else {
            self.pending.push_back(key);
        }
    }
}

pub(crate) struct Shared {
    queue: Mutex<Queue>,
    wake: Condvar,
    /// The worker's connection; also used by `enqueue`/`cancel` for the few
    /// writes they make.
    store: Mutex<Store>,
    root: PathBuf,
    events: Sender<Event>,
}

impl Shared {
    pub(crate) fn emit(&self, event: Event) {
        // The UI may be gone while shutting down; nothing to do then.
        let _ = self.events.send(event);
    }

    pub(crate) fn store(&self) -> std::sync::MutexGuard<'_, Store> {
        self.store.lock().unwrap_or_else(|e| e.into_inner())
    }
}

pub struct Pipeline {
    shared: Arc<Shared>,
    thread: Option<JoinHandle<()>>,
}

impl Pipeline {
    /// Starts the worker on the database under `root` and queues every job
    /// left pending by a previous run. Events arrive on the returned channel.
    pub fn start(root: PathBuf) -> Result<(Self, Receiver<Event>)> {
        let store = Store::open(&root)?;
        let pending = store.pending_jobs()?;
        let (tx, rx) = channel();
        let shared = Arc::new(Shared {
            queue: Mutex::new(Queue::default()),
            wake: Condvar::new(),
            store: Mutex::new(store),
            root,
            events: tx,
        });
        {
            let mut q = shared.queue.lock().unwrap();
            for (session, stage, resume_at) in pending {
                tracing::info!(%session, stage = stage.as_str(), "resuming pending job");
                match resume_at {
                    Some(at) => q.delayed.push(((session, stage), at)),
                    None => {
                        q.push((session, stage));
                        shared.emit(Event::Queued { session, stage });
                    }
                }
            }
        }
        let worker_shared = shared.clone();
        let thread = std::thread::Builder::new()
            .name("inkora-pipeline".into())
            .spawn(move || worker::run(worker_shared))?;
        Ok((
            Self {
                shared,
                thread: Some(thread),
            },
            rx,
        ))
    }

    fn enqueue(&self, session: SessionId, stage: JobStage) {
        self.shared.queue.lock().unwrap().push((session, stage));
        self.shared.emit(Event::Queued { session, stage });
        self.shared.wake.notify_one();
    }

    /// Queues (or re-queues) the transcription of `session`.
    pub fn transcribe(&self, session: SessionId, options: &TranscribeOptions) -> Result<()> {
        self.shared
            .store()
            .queue_job(session, JobStage::Transcribe, options)?;
        self.enqueue(session, JobStage::Transcribe);
        Ok(())
    }

    /// Transcribes `session` again from the start, discarding resume state.
    /// Does nothing while that session's job is running.
    pub fn retranscribe(&self, session: SessionId, options: &TranscribeOptions) -> Result<()> {
        if self.is_active(session, JobStage::Transcribe) {
            return Ok(());
        }
        self.shared
            .store()
            .reset_job(session, JobStage::Transcribe)?;
        self.transcribe(session, options)
    }

    /// Queues the analysis of `session`. With the same inputs as last time
    /// it goes on where it stopped; `fresh` makes every output again.
    pub fn analyze(&self, session: SessionId, fresh: bool) -> Result<()> {
        if fresh && self.is_active(session, JobStage::Analyze) {
            return Ok(());
        }
        // The analysis reads the transcript: make it first if it never ran
        // or was stopped (a failed one is not retried by itself).
        let transcribe = {
            let store = self.shared.store();
            if fresh {
                store.reset_job(session, JobStage::Analyze)?;
            }
            store.queue_job(session, JobStage::Analyze, &AnalyzeOptions::default())?;
            match store.job(session, JobStage::Transcribe)? {
                None => Some(TranscribeOptions::default()),
                Some(job) if job.status == JobStatus::Cancelled => Some(job.options),
                Some(_) => None,
            }
        };
        if let Some(options) = transcribe
            && !self.is_active(session, JobStage::Transcribe)
        {
            self.transcribe(session, &options)?;
        }
        self.enqueue(session, JobStage::Analyze);
        Ok(())
    }

    /// Makes again one output the instructions asked for (number `index`
    /// of the plan), keeping everything else the analysis already did.
    pub fn redo_output(&self, session: SessionId, index: usize) -> Result<()> {
        if self.is_active(session, JobStage::Analyze) {
            return Ok(());
        }
        {
            let store = self.shared.store();
            if let Some(job) = store.job(session, JobStage::Analyze)? {
                let state = analyze::forget_output(job.state.as_deref(), index);
                store.update_job_progress(
                    session,
                    JobStage::Analyze,
                    job.progress.min(0.9),
                    Some(&state),
                )?;
            }
            store.queue_job(session, JobStage::Analyze, &AnalyzeOptions::default())?;
        }
        self.enqueue(session, JobStage::Analyze);
        Ok(())
    }

    /// Confirms (possibly edited) plan for the session's current
    /// instructions and lets a waiting analysis go on.
    pub fn confirm_plan(&self, session: SessionId, mut plan: BriefPlan) -> Result<()> {
        {
            let store = self.shared.store();
            let brief = store
                .brief(session)?
                .context("la sesión no tiene instrucciones")?;
            plan.confirmed = true;
            store.set_brief_plan(brief.id, Some(&serde_json::to_string(&plan)?))?;
        }
        self.shared.emit(Event::OutputsUpdated(session));
        let waiting = self
            .shared
            .store()
            .job(session, JobStage::Analyze)?
            .is_some_and(|j| j.status == JobStatus::Waiting);
        if waiting {
            self.shared.store().queue_job(
                session,
                JobStage::Analyze,
                &AnalyzeOptions::default(),
            )?;
            self.enqueue(session, JobStage::Analyze);
        }
        Ok(())
    }

    /// Lets every paused or waiting analysis try again now (e.g. after the
    /// user signed in or changed the provider).
    pub fn retry_waiting(&self) -> Result<()> {
        let jobs = self.shared.store().jobs_by_session(JobStage::Analyze)?;
        for (session, job) in jobs {
            if matches!(job.status, JobStatus::Paused | JobStatus::Waiting) {
                self.shared.store().queue_job(
                    session,
                    JobStage::Analyze,
                    &AnalyzeOptions::default(),
                )?;
                self.enqueue(session, JobStage::Analyze);
            }
        }
        Ok(())
    }

    /// Stops the session's job: removed from the queue, or aborted if it is
    /// running (whisper stops within a second or two, an AI call at once).
    /// Work done so far is kept.
    pub fn cancel(&self, session: SessionId, stage: JobStage) -> Result<()> {
        let key = (session, stage);
        let mut q = self.shared.queue.lock().unwrap();
        if let Some((current, flag)) = &q.current
            && *current == key
        {
            flag.store(true, Ordering::Relaxed);
            return Ok(());
        }
        let was_queued = q.pending.contains(&key) || q.delayed.iter().any(|(k, _)| *k == key);
        q.pending.retain(|k| *k != key);
        q.delayed.retain(|(k, _)| *k != key);
        drop(q);
        let job = self.shared.store().job(session, stage)?;
        let waiting = job.is_some_and(|j| j.status == JobStatus::Waiting);
        if was_queued || waiting {
            self.shared
                .store()
                .finish_job(session, stage, JobStatus::Cancelled, None)?;
            self.shared.emit(Event::Cancelled { session, stage });
        }
        Ok(())
    }

    /// Whether the session's job of `stage` is queued, paused or running.
    pub fn is_active(&self, session: SessionId, stage: JobStage) -> bool {
        self.shared.queue.lock().unwrap().contains((session, stage))
    }
}

impl Drop for Pipeline {
    /// Stops the worker. A running job is aborted but stays marked as
    /// running, so it resumes on the next start.
    fn drop(&mut self) {
        {
            let mut q = self.shared.queue.lock().unwrap();
            q.shutdown = true;
            if let Some((_, flag)) = &q.current {
                flag.store(true, Ordering::Relaxed);
            }
        }
        self.shared.wake.notify_all();
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

/// The Whisper model transcription will use and whether it is already on disk.
#[derive(Debug, Clone, PartialEq)]
pub struct ModelStatus {
    pub label: &'static str,
    pub size_bytes: u64,
    pub installed: bool,
    /// `cuda`, `vulkan` or `cpu`.
    pub backend: &'static str,
}

pub fn model_status(root: &std::path::Path) -> ModelStatus {
    let model = transcribe::chosen_model();
    let models = inkora_transcribe::Models::new(root.join("models"));
    ModelStatus {
        label: model.label,
        size_bytes: model.size,
        installed: models.find(&model).is_some(),
        backend: inkora_transcribe::backend(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn transcription_goes_before_the_same_sessions_analysis() {
        let (a, b) = (SessionId::new(), SessionId::new());
        let mut q = Queue::default();
        q.push((a, JobStage::Analyze));
        q.push((b, JobStage::Transcribe));
        q.push((a, JobStage::Transcribe));
        q.push((a, JobStage::Analyze));
        assert_eq!(
            Vec::from(q.pending.clone()),
            vec![
                (a, JobStage::Transcribe),
                (a, JobStage::Analyze),
                (b, JobStage::Transcribe)
            ]
        );
        q.delayed.push(((b, JobStage::Analyze), Timestamp(0)));
        assert!(q.contains((b, JobStage::Analyze)));
        q.push((b, JobStage::Analyze));
        assert!(q.delayed.is_empty());
    }
}
