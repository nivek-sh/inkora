//! Background processing of sessions.
//!
//! A single worker thread takes sessions from a queue and runs their stages
//! (for now, transcription). It works from the media file on disk and its own
//! database connection, so it keeps going while the window is minimized,
//! another session is open or the video is paused, and nothing is played
//! aloud. Every step is saved: closing the app mid-way resumes from the last
//! finished chunk on the next start.

mod transcribe;
mod worker;

use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::JoinHandle;

use anyhow::Result;
use inkora_core::{JobStage, JobStatus, SessionId, TranscribeOptions};
use inkora_store::Store;

/// What the worker is doing for a session.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Step {
    /// Downloading the Whisper model: bytes done / total.
    Model { done: u64, total: u64 },
    /// Decoding the audio track from the media file.
    Audio,
    /// Loading the model into memory (GPU or CPU).
    Loading,
    /// Transcribing chunk `chunk` (0-based) of `chunks`.
    Transcribe { chunk: usize, chunks: usize },
}

#[derive(Debug, Clone, PartialEq)]
pub enum Event {
    Queued(SessionId),
    /// `fraction` is the overall progress of the job, 0–1.
    Progress {
        session: SessionId,
        step: Step,
        fraction: f32,
    },
    /// New transcript segments were saved; reload them.
    TranscriptUpdated(SessionId),
    Finished(SessionId),
    Failed {
        session: SessionId,
        error: String,
    },
    Cancelled(SessionId),
}

impl Event {
    pub fn session(&self) -> SessionId {
        match self {
            Self::Queued(s)
            | Self::TranscriptUpdated(s)
            | Self::Finished(s)
            | Self::Cancelled(s) => *s,
            Self::Progress { session, .. } | Self::Failed { session, .. } => *session,
        }
    }
}

#[derive(Default)]
struct Queue {
    pending: VecDeque<SessionId>,
    current: Option<(SessionId, Arc<AtomicBool>)>,
    shutdown: bool,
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
            for (session, stage) in pending {
                if stage == JobStage::Transcribe && !q.pending.contains(&session) {
                    tracing::info!(%session, "resuming pending transcription");
                    q.pending.push_back(session);
                    shared.emit(Event::Queued(session));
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

    /// Queues (or re-queues) the transcription of `session`.
    pub fn transcribe(&self, session: SessionId, options: &TranscribeOptions) -> Result<()> {
        self.shared
            .store()
            .queue_job(session, JobStage::Transcribe, options)?;
        let mut q = self.shared.queue.lock().unwrap();
        let running = q.current.as_ref().is_some_and(|(s, _)| *s == session);
        if !running && !q.pending.contains(&session) {
            q.pending.push_back(session);
        }
        drop(q);
        self.shared.emit(Event::Queued(session));
        self.shared.wake.notify_one();
        Ok(())
    }

    /// Transcribes `session` again from the start, discarding resume state.
    /// Does nothing while that session's job is running.
    pub fn retranscribe(&self, session: SessionId, options: &TranscribeOptions) -> Result<()> {
        if self.is_active(session) {
            return Ok(());
        }
        self.shared
            .store()
            .reset_job(session, JobStage::Transcribe)?;
        self.transcribe(session, options)
    }

    /// Stops the session's job: removed from the queue, or aborted if it is
    /// running (whisper stops within a second or two). Work done so far is kept.
    pub fn cancel(&self, session: SessionId) -> Result<()> {
        let mut q = self.shared.queue.lock().unwrap();
        if let Some((current, flag)) = &q.current
            && *current == session
        {
            flag.store(true, Ordering::Relaxed);
            return Ok(());
        }
        let was_queued = q.pending.iter().any(|s| *s == session);
        q.pending.retain(|s| *s != session);
        drop(q);
        if was_queued {
            self.shared.store().finish_job(
                session,
                JobStage::Transcribe,
                JobStatus::Cancelled,
                None,
            )?;
            self.shared.emit(Event::Cancelled(session));
        }
        Ok(())
    }

    /// Whether `session` is queued or running.
    pub fn is_active(&self, session: SessionId) -> bool {
        let q = self.shared.queue.lock().unwrap();
        q.pending.contains(&session) || q.current.as_ref().is_some_and(|(s, _)| *s == session)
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
