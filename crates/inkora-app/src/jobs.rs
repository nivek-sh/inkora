//! App-wide view of background jobs. Owns the pipeline, so transcriptions
//! keep running whatever session is open, and turns pipeline events into
//! GPUI notifications.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::mpsc::{Receiver, TryRecvError};
use std::time::Duration;

use gpui_kit::{Context, EventEmitter, SharedString, Task};
use inkora_core::{JobStage, JobStatus, SessionId, TranscribeOptions};
use inkora_pipeline::{Event, ModelStatus, Pipeline, Step};
use inkora_store::Store;

/// How often pipeline events are picked up.
const POLL: Duration = Duration::from_millis(100);

#[derive(Debug, Clone, PartialEq)]
pub enum JobState {
    Queued,
    Running { step: Step, fraction: f32 },
    Done,
    Failed(String),
    Cancelled { fraction: f32 },
}

impl JobState {
    pub fn is_active(&self) -> bool {
        matches!(self, Self::Queued | Self::Running { .. })
    }

    /// Short label for the session list.
    pub fn badge(&self) -> Option<String> {
        match self {
            Self::Queued => Some("En cola".into()),
            Self::Running { fraction, .. } => {
                Some(format!("Transcribiendo {:.0} %", fraction * 100.0))
            }
            Self::Done => None,
            Self::Failed(_) => Some("Error al transcribir".into()),
            Self::Cancelled { .. } => Some("Transcripción detenida".into()),
        }
    }
}

pub enum JobsEvent {
    TranscriptUpdated(SessionId),
    /// A job ended (done, failed or cancelled).
    Ended,
}

pub struct Jobs {
    root: PathBuf,
    pipeline: Option<Pipeline>,
    pub start_error: Option<SharedString>,
    states: HashMap<SessionId, JobState>,
    /// Options of each session's last transcription, to resume or retry it.
    options: HashMap<SessionId, TranscribeOptions>,
    _poll: Option<Task<()>>,
}

impl EventEmitter<JobsEvent> for Jobs {}

impl Jobs {
    pub fn new(root: PathBuf, store: &Store, cx: &mut Context<Self>) -> Self {
        let mut states = HashMap::new();
        let mut options = HashMap::new();
        match store.jobs_by_session(JobStage::Transcribe) {
            Ok(jobs) => {
                for (id, job) in jobs {
                    let state = match job.status {
                        // Interrupted by closing the app: the pipeline resumes it.
                        JobStatus::Queued | JobStatus::Running => JobState::Queued,
                        JobStatus::Done => JobState::Done,
                        JobStatus::Failed => JobState::Failed(job.error.unwrap_or_default()),
                        JobStatus::Cancelled => JobState::Cancelled {
                            fraction: job.progress,
                        },
                    };
                    states.insert(id, state);
                    options.insert(id, job.options);
                }
            }
            Err(e) => tracing::error!("loading jobs: {e}"),
        }

        let (pipeline, start_error, poll) = match Pipeline::start(root.clone()) {
            Ok((pipeline, rx)) => (Some(pipeline), None, Some(Self::poll(rx, cx))),
            Err(e) => {
                tracing::error!("pipeline: {e:#}");
                (
                    None,
                    Some(format!("No se pudo iniciar el procesamiento: {e:#}").into()),
                    None,
                )
            }
        };
        Self {
            root,
            pipeline,
            start_error,
            states,
            options,
            _poll: poll,
        }
    }

    fn poll(rx: Receiver<Event>, cx: &mut Context<Self>) -> Task<()> {
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(POLL).await;
                let mut events = Vec::new();
                let disconnected = loop {
                    match rx.try_recv() {
                        Ok(e) => events.push(e),
                        Err(TryRecvError::Empty) => break false,
                        Err(TryRecvError::Disconnected) => break true,
                    }
                };
                if !events.is_empty() && this.update(cx, |this, cx| this.apply(events, cx)).is_err()
                {
                    break;
                }
                if disconnected {
                    break;
                }
            }
        })
    }

    fn apply(&mut self, events: Vec<Event>, cx: &mut Context<Self>) {
        for event in events {
            let session = event.session();
            match event {
                Event::Queued(_) => {
                    self.states.insert(session, JobState::Queued);
                }
                Event::Progress { step, fraction, .. } => {
                    self.states
                        .insert(session, JobState::Running { step, fraction });
                }
                Event::TranscriptUpdated(_) => cx.emit(JobsEvent::TranscriptUpdated(session)),
                Event::Finished(_) => {
                    self.states.insert(session, JobState::Done);
                    cx.emit(JobsEvent::TranscriptUpdated(session));
                    cx.emit(JobsEvent::Ended);
                }
                Event::Failed { error, .. } => {
                    self.states.insert(session, JobState::Failed(error));
                    cx.emit(JobsEvent::Ended);
                }
                Event::Cancelled(_) => {
                    let fraction = match self.states.get(&session) {
                        Some(JobState::Running { fraction, .. }) => *fraction,
                        Some(JobState::Cancelled { fraction }) => *fraction,
                        _ => 0.0,
                    };
                    self.states
                        .insert(session, JobState::Cancelled { fraction });
                    cx.emit(JobsEvent::Ended);
                }
            }
        }
        cx.notify();
    }

    pub fn state(&self, session: SessionId) -> Option<&JobState> {
        self.states.get(&session)
    }

    /// The job currently running, if any, for the taskbar and the title.
    pub fn running(&self) -> Option<(SessionId, f32)> {
        self.states.iter().find_map(|(id, s)| match s {
            JobState::Running { fraction, .. } => Some((*id, *fraction)),
            _ => None,
        })
    }

    pub fn any_active(&self) -> bool {
        self.states.values().any(JobState::is_active)
    }

    /// Options the session was last transcribed with.
    pub fn options(&self, session: SessionId) -> Option<&TranscribeOptions> {
        self.options.get(&session)
    }

    /// Queues the transcription. With the same options as last time it
    /// resumes where it stopped; `fresh` starts over.
    pub fn transcribe(
        &mut self,
        session: SessionId,
        options: TranscribeOptions,
        fresh: bool,
        cx: &mut Context<Self>,
    ) {
        let Some(pipeline) = &self.pipeline else {
            return;
        };
        let result = if fresh {
            pipeline.retranscribe(session, &options)
        } else {
            pipeline.transcribe(session, &options)
        };
        self.options.insert(session, options);
        match result {
            Ok(()) => {
                self.states.insert(session, JobState::Queued);
            }
            Err(e) => {
                self.states
                    .insert(session, JobState::Failed(format!("{e:#}")));
            }
        }
        cx.notify();
    }

    pub fn cancel(&mut self, session: SessionId, cx: &mut Context<Self>) {
        if let Some(pipeline) = &self.pipeline
            && let Err(e) = pipeline.cancel(session)
        {
            tracing::error!("cancel: {e:#}");
        }
        cx.notify();
    }

    /// A deleted session must not stay in the queue.
    pub fn forget(&mut self, session: SessionId, cx: &mut Context<Self>) {
        self.cancel(session, cx);
        self.states.remove(&session);
        self.options.remove(&session);
    }

    /// Stops the worker now (on quit). A running job is left to resume on
    /// the next start.
    pub fn shutdown(&mut self) {
        self.pipeline = None;
    }

    pub fn model_status(&self) -> ModelStatus {
        inkora_pipeline::model_status(&self.root)
    }
}

/// "Transcribiendo · bloque 2 de 6" and similar, for the transcript panel.
pub fn describe_step(step: &Step) -> String {
    match step {
        Step::Model { done, total } => format!(
            "Descargando el modelo de voz… {} de {} MB",
            done / 1_000_000,
            total / 1_000_000
        ),
        Step::Audio => "Extrayendo el audio del archivo…".into(),
        Step::Loading => "Cargando el modelo…".into(),
        Step::Transcribe { chunk, chunks } => {
            if *chunks > 1 {
                format!("Transcribiendo · bloque {} de {chunks}", chunk + 1)
            } else {
                "Transcribiendo…".into()
            }
        }
    }
}
