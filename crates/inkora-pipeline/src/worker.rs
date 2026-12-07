//! The worker thread: takes sessions from the queue and runs their stages.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use inkora_core::{JobStage, JobStatus, SessionId};

use crate::transcribe::{Outcome, TranscribeStage};
use crate::{Event, Shared};

pub(crate) fn run(shared: Arc<Shared>) {
    lower_priority();
    let mut stage = TranscribeStage::default();
    loop {
        let Some((session, cancel)) = next(&shared) else {
            return;
        };
        let outcome = stage.run(&shared, session, &cancel);
        let shutting_down = shared.queue.lock().unwrap().shutdown;
        let store = shared.store();
        let result = match &outcome {
            Ok(Outcome::Done) => {
                let r = store.finish_job(session, JobStage::Transcribe, JobStatus::Done, None);
                shared.emit(Event::Finished(session));
                r
            }
            Ok(Outcome::Skipped) => Ok(()),
            // Closing the app: leave the job "running" so it resumes next time.
            Err(_) if shutting_down => Ok(()),
            Err(_) if cancel.load(Ordering::Relaxed) => {
                let r = store.finish_job(session, JobStage::Transcribe, JobStatus::Cancelled, None);
                shared.emit(Event::Cancelled(session));
                r
            }
            Err(e) => {
                let error = format!("{e:#}");
                tracing::error!(%session, "transcription failed: {error}");
                let r = store.finish_job(
                    session,
                    JobStage::Transcribe,
                    JobStatus::Failed,
                    Some(&error),
                );
                shared.emit(Event::Failed { session, error });
                r
            }
        };
        drop(store);
        if let Err(e) = result {
            tracing::error!(%session, "saving job status: {e}");
        }
        shared.queue.lock().unwrap().current = None;
    }
}

/// Blocks until there is work; `None` when shutting down.
fn next(shared: &Shared) -> Option<(SessionId, Arc<AtomicBool>)> {
    let mut q = shared.queue.lock().unwrap();
    loop {
        if q.shutdown {
            return None;
        }
        if let Some(session) = q.pending.pop_front() {
            let flag = Arc::new(AtomicBool::new(false));
            q.current = Some((session, flag.clone()));
            return Some((session, flag));
        }
        q = shared.wake.wait(q).unwrap();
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
