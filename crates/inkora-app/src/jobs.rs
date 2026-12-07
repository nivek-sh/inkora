//! App-wide view of background jobs. Owns the pipeline, so transcriptions
//! and analyses keep running whatever session is open, and turns pipeline
//! events into GPUI notifications.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::mpsc::{Receiver, TryRecvError};
use std::time::Duration;

use gpui_kit::{Context, EventEmitter, SharedString, Task};
use inkora_core::{BriefPlan, JobStage, JobStatus, SessionId, Timestamp, TranscribeOptions};
use inkora_pipeline::{AnalyzeStep, CopyPhase, Event, ModelStatus, Pipeline, Step};
use inkora_store::Store;

/// How often pipeline events are picked up.
const POLL: Duration = Duration::from_millis(100);

#[derive(Debug, Clone, PartialEq)]
pub enum JobState {
    Queued,
    Running {
        step: Step,
        fraction: f32,
    },
    Done,
    Failed(String),
    Cancelled {
        fraction: f32,
    },
    /// Usage limit: goes on by itself at `until`.
    Paused {
        until: Timestamp,
        reason: String,
    },
    /// Needs the user.
    Waiting(String),
}

impl JobState {
    pub fn is_active(&self) -> bool {
        matches!(self, Self::Queued | Self::Running { .. })
    }

    fn from_job(job: &inkora_core::Job) -> Self {
        match job.status {
            // Interrupted by closing the app: the pipeline resumes it.
            JobStatus::Queued | JobStatus::Running => Self::Queued,
            JobStatus::Done => Self::Done,
            JobStatus::Failed => Self::Failed(job.error.clone().unwrap_or_default()),
            JobStatus::Cancelled => Self::Cancelled {
                fraction: job.progress,
            },
            JobStatus::Paused => Self::Paused {
                until: job.resume_at.unwrap_or(Timestamp(0)),
                reason: job.error.clone().unwrap_or_default(),
            },
            JobStatus::Waiting => Self::Waiting(job.error.clone().unwrap_or_default()),
        }
    }
}

/// Short label for the session list: transcription first, then analysis.
pub fn list_badge(transcript: Option<&JobState>, analysis: Option<&JobState>) -> Option<String> {
    let t = match transcript {
        Some(JobState::Queued) => Some("En cola".into()),
        Some(JobState::Running { fraction, .. }) => {
            Some(format!("Transcribiendo {:.0} %", fraction * 100.0))
        }
        Some(JobState::Failed(_)) => Some("Error al transcribir".into()),
        Some(JobState::Cancelled { .. }) => Some("Transcripción detenida".into()),
        _ => None,
    };
    t.or_else(|| match analysis? {
        JobState::Queued => Some("Análisis en cola".into()),
        JobState::Running { fraction, .. } => Some(format!("Analizando {:.0} %", fraction * 100.0)),
        JobState::Failed(_) => Some("Error en el análisis".into()),
        JobState::Paused { .. } => Some("Análisis en pausa".into()),
        JobState::Waiting(_) => Some("Análisis: pendiente de ti".into()),
        _ => None,
    })
}

pub enum JobsEvent {
    TranscriptUpdated(SessionId),
    /// AI outputs, the plan or the screenshots changed.
    OutputsUpdated(SessionId),
    /// A job ended (done, failed, cancelled, paused or waiting).
    Ended,
}

pub struct Jobs {
    root: PathBuf,
    pipeline: Option<Pipeline>,
    pub start_error: Option<SharedString>,
    states: HashMap<(SessionId, JobStage), JobState>,
    /// Options of each session's last transcription, to resume or retry it.
    options: HashMap<SessionId, TranscribeOptions>,
    _poll: Option<Task<()>>,
}

impl EventEmitter<JobsEvent> for Jobs {}

impl Jobs {
    pub fn new(root: PathBuf, store: &Store, cx: &mut Context<Self>) -> Self {
        let mut states = HashMap::new();
        let mut options = HashMap::new();
        for stage in [JobStage::Transcribe, JobStage::Analyze] {
            match store.jobs_by_session(stage) {
                Ok(jobs) => {
                    for (id, job) in jobs {
                        states.insert((id, stage), JobState::from_job(&job));
                        if stage == JobStage::Transcribe {
                            options.insert(id, job.options);
                        }
                    }
                }
                Err(e) => tracing::error!("loading jobs: {e}"),
            }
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
                Event::Queued { stage, .. } => {
                    self.states.insert((session, stage), JobState::Queued);
                }
                Event::Progress {
                    stage,
                    step,
                    fraction,
                    ..
                } => {
                    self.states
                        .insert((session, stage), JobState::Running { step, fraction });
                }
                Event::TranscriptUpdated(_) => cx.emit(JobsEvent::TranscriptUpdated(session)),
                Event::OutputsUpdated(_) => cx.emit(JobsEvent::OutputsUpdated(session)),
                Event::Finished { stage, .. } => {
                    self.states.insert((session, stage), JobState::Done);
                    if stage == JobStage::Transcribe {
                        cx.emit(JobsEvent::TranscriptUpdated(session));
                    } else {
                        cx.emit(JobsEvent::OutputsUpdated(session));
                    }
                    cx.emit(JobsEvent::Ended);
                }
                Event::Failed { stage, error, .. } => {
                    self.states
                        .insert((session, stage), JobState::Failed(error));
                    cx.emit(JobsEvent::Ended);
                }
                Event::Cancelled { stage, .. } => {
                    let fraction = match self.states.get(&(session, stage)) {
                        Some(JobState::Running { fraction, .. }) => *fraction,
                        Some(JobState::Cancelled { fraction }) => *fraction,
                        _ => 0.0,
                    };
                    self.states
                        .insert((session, stage), JobState::Cancelled { fraction });
                    cx.emit(JobsEvent::Ended);
                }
                Event::Paused {
                    stage,
                    until,
                    reason,
                    ..
                } => {
                    self.states
                        .insert((session, stage), JobState::Paused { until, reason });
                    cx.emit(JobsEvent::Ended);
                }
                Event::Waiting { stage, reason, .. } => {
                    self.states
                        .insert((session, stage), JobState::Waiting(reason));
                    cx.emit(JobsEvent::OutputsUpdated(session));
                    cx.emit(JobsEvent::Ended);
                }
            }
        }
        cx.notify();
    }

    /// The session's transcription.
    pub fn state(&self, session: SessionId) -> Option<&JobState> {
        self.states.get(&(session, JobStage::Transcribe))
    }

    /// The session's analysis.
    pub fn analysis(&self, session: SessionId) -> Option<&JobState> {
        self.states.get(&(session, JobStage::Analyze))
    }

    /// The job currently running, if any, for the taskbar and the title.
    pub fn running(&self) -> Option<(SessionId, f32)> {
        self.states.iter().find_map(|((id, _), s)| match s {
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
        let key = (session, JobStage::Transcribe);
        match result {
            Ok(()) => {
                self.states.insert(key, JobState::Queued);
            }
            Err(e) => {
                self.states.insert(key, JobState::Failed(format!("{e:#}")));
            }
        }
        cx.notify();
    }

    /// Queues the analysis (and the transcription first, if it never ran).
    pub fn analyze(&mut self, session: SessionId, fresh: bool, cx: &mut Context<Self>) {
        let Some(pipeline) = &self.pipeline else {
            return;
        };
        let key = (session, JobStage::Analyze);
        match pipeline.analyze(session, fresh) {
            Ok(()) => {
                self.states.insert(key, JobState::Queued);
            }
            Err(e) => {
                self.states.insert(key, JobState::Failed(format!("{e:#}")));
            }
        }
        cx.notify();
    }

    /// Makes one output of the instructions again (number `index` of the
    /// plan), keeping the rest of the analysis.
    pub fn redo_output(&mut self, session: SessionId, index: usize, cx: &mut Context<Self>) {
        let Some(pipeline) = &self.pipeline else {
            return;
        };
        let key = (session, JobStage::Analyze);
        match pipeline.redo_output(session, index) {
            Ok(()) => {
                self.states.insert(key, JobState::Queued);
            }
            Err(e) => {
                self.states.insert(key, JobState::Failed(format!("{e:#}")));
            }
        }
        cx.notify();
    }

    /// Confirms how the instructions were understood; a waiting analysis
    /// goes on.
    pub fn confirm_plan(
        &mut self,
        session: SessionId,
        plan: BriefPlan,
        cx: &mut Context<Self>,
    ) -> anyhow::Result<()> {
        if let Some(pipeline) = &self.pipeline {
            pipeline.confirm_plan(session, plan)?;
        }
        cx.notify();
        Ok(())
    }

    /// After changing the AI settings: paused or waiting analyses try again.
    pub fn retry_waiting(&mut self, cx: &mut Context<Self>) {
        if let Some(pipeline) = &self.pipeline
            && let Err(e) = pipeline.retry_waiting()
        {
            tracing::error!("retry: {e:#}");
        }
        cx.notify();
    }

    pub fn cancel(&mut self, session: SessionId, cx: &mut Context<Self>) {
        self.cancel_stage(session, JobStage::Transcribe, cx);
    }

    pub fn cancel_stage(&mut self, session: SessionId, stage: JobStage, cx: &mut Context<Self>) {
        if let Some(pipeline) = &self.pipeline
            && let Err(e) = pipeline.cancel(session, stage)
        {
            tracing::error!("cancel: {e:#}");
        }
        cx.notify();
    }

    /// A deleted session must not stay in the queue.
    pub fn forget(&mut self, session: SessionId, cx: &mut Context<Self>) {
        self.cancel_stage(session, JobStage::Analyze, cx);
        self.cancel_stage(session, JobStage::Transcribe, cx);
        self.states.retain(|(id, _), _| *id != session);
        self.options.remove(&session);
    }

    /// Stops the worker now (on quit). A running job is left to resume on
    /// the next start.
    pub fn shutdown(&mut self) {
        self.pipeline = None;
    }

    /// Folder of the session's own files (screenshots, work files).
    pub fn session_dir(&self, session: SessionId) -> PathBuf {
        self.root.join("sessions").join(session.to_string())
    }

    pub fn model_status(&self) -> ModelStatus {
        inkora_pipeline::model_status(&self.root)
    }
}

/// "Transcribiendo · bloque 2 de 6" and similar, for the progress lines.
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
        Step::Analyze(step) => match step {
            AnalyzeStep::Visual => "Buscando cambios en la pantalla…".into(),
            AnalyzeStep::Plan => "Interpretando las instrucciones…".into(),
            AnalyzeStep::Map { part, parts } if *parts > 1 => {
                format!("Capítulos y momentos · parte {} de {parts}", part + 1)
            }
            AnalyzeStep::Map { .. } => "Capítulos y momentos…".into(),
            AnalyzeStep::Screens { done, total } => {
                format!("Mirando la pantalla · momento {} de {total}", done + 1)
            }
            AnalyzeStep::Summary => "Escribiendo el resumen…".into(),
            AnalyzeStep::Guide => "Escribiendo la guía…".into(),
            AnalyzeStep::Output { title } => format!("Preparando «{title}»…"),
            AnalyzeStep::Copy { title, phase } => match phase {
                CopyPhase::Frames { done, total } => {
                    format!("«{title}» · leyendo la pantalla, {} de {total}", done + 1)
                }
                CopyPhase::Locate => format!("«{title}» · buscando el documento en la pantalla…"),
                CopyPhase::Screen { done, total } => format!(
                    "«{title}» · apartando lo que no es el documento, {} de {total}",
                    done + 1
                ),
                CopyPhase::Read { done, total } => {
                    format!("«{title}» · copiando, tanda {} de {total}", done + 1)
                }
                CopyPhase::Review { .. } => format!("«{title}» · uniendo y revisando la copia…"),
                CopyPhase::Verify { done, total } => {
                    format!("«{title}» · comprobando dudas, {} de {total}", done + 1)
                }
            },
        },
    }
}
