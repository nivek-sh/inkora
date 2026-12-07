//! The worker thread: takes jobs from the queue and runs them.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use inkora_core::{JobStage, JobStatus, Timestamp};

use crate::analyze::{AnalyzeStage, Stop};
use crate::transcribe::{Outcome, TranscribeStage};
use crate::{Event, JobKey, Shared};

pub(crate) fn run(shared: Arc<Shared>) {
    lower_priority();
    let mut transcribe = TranscribeStage::default();
    let mut analyze = AnalyzeStage;
    loop {
        let Some(((session, stage), cancel)) = next(&shared) else {
            return;
        };
        let outcome = match stage {
            JobStage::Transcribe => transcribe.run(&shared, session, &cancel),
            JobStage::Analyze => analyze.run(&shared, session, &cancel),
        };
        let shutting_down = shared.queue.lock().unwrap().shutdown;
        let store = shared.store();
        let result = match &outcome {
            Ok(Outcome::Done) => {
                let r = store.finish_job(session, stage, JobStatus::Done, None);
                shared.emit(Event::Finished { session, stage });
                r
            }
            Ok(Outcome::Skipped) => Ok(()),
            Ok(Outcome::Deferred) => {
                shared
                    .queue
                    .lock()
                    .unwrap()
                    .pending
                    .push_back((session, stage));
                Ok(())
            }
            // Closing the app: leave the job "running" so it resumes next time.
            Err(_) if shutting_down => Ok(()),
            Err(_) if cancel.load(Ordering::Relaxed) => {
                let r = store.finish_job(session, stage, JobStatus::Cancelled, None);
                shared.emit(Event::Cancelled { session, stage });
                r
            }
            Err(e) => match e.downcast_ref::<Stop>() {
                Some(Stop::Paused { until, reason }) => {
                    tracing::warn!(%session, "paused until {}: {reason}", until.0);
                    shared
                        .queue
                        .lock()
                        .unwrap()
                        .delayed
                        .push(((session, stage), *until));
                    let r = store.pause_job(session, stage, *until, reason);
                    shared.emit(Event::Paused {
                        session,
                        stage,
                        until: *until,
                        reason: reason.clone(),
                    });
                    r
                }
                Some(Stop::Waiting(reason)) => {
                    tracing::info!(%session, "waiting for the user: {reason}");
                    let r = store.finish_job(session, stage, JobStatus::Waiting, Some(reason));
                    shared.emit(Event::Waiting {
                        session,
                        stage,
                        reason: reason.clone(),
                    });
                    r
                }
                None => {
                    let error = format!("{e:#}");
                    tracing::error!(%session, stage = stage.as_str(), "job failed: {error}");
                    let r = store.finish_job(session, stage, JobStatus::Failed, Some(&error));
                    shared.emit(Event::Failed {
                        session,
                        stage,
                        error,
                    });
                    r
                }
            },
        };
        drop(store);
        if let Err(e) = result {
            tracing::error!(%session, "saving job status: {e}");
        }
        shared.queue.lock().unwrap().current = None;
    }
}

/// Blocks until there is work; `None` when shutting down. Paused jobs come
/// back when their time comes.
fn next(shared: &Shared) -> Option<(JobKey, Arc<AtomicBool>)> {
    let mut q = shared.queue.lock().unwrap();
    loop {
        if q.shutdown {
            return None;
        }
        let now = Timestamp::now();
        let due: Vec<JobKey> = q
            .delayed
            .iter()
            .filter(|(_, at)| at.0 <= now.0)
            .map(|(k, _)| *k)
            .collect();
        for key in due {
            q.delayed.retain(|(k, _)| *k != key);
            q.pending.push_back(key);
            shared.emit(Event::Queued {
                session: key.0,
                stage: key.1,
            });
        }
        if let Some(key) = q.pending.pop_front() {
            let flag = Arc::new(AtomicBool::new(false));
            q.current = Some((key, flag.clone()));
            return Some((key, flag));
        }
        let wait = q
            .delayed
            .iter()
            .map(|(_, at)| at.0 - now.0)
            .min()
            .map(|ms| Duration::from_millis(ms.clamp(1000, 60_000) as u64));
        q = match wait {
            Some(d) => shared.wake.wait_timeout(q, d).unwrap().0,
            None => shared.wake.wait(q).unwrap(),
        };
    }
}

/// The user keeps working on other things while this runs: the worker yields
/// to their applications.
fn lower_priority() {
    #[cfg(windows)]
    {
        use std::ffi::c_void;
        const THREAD_PRIORITY_BELOW_NORMAL: i32 = -1;
        #[link(name = "kernel32")]
        unsafe extern "system" {
            fn GetCurrentThread() -> *mut c_void;
            fn SetThreadPriority(thread: *mut c_void, priority: i32) -> i32;
        }
        // SAFETY: pseudo-handle of the calling thread; always valid.
        unsafe {
            SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_BELOW_NORMAL);
        }
    }
}
