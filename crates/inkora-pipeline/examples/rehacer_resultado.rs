//! Makes one output of a session's instructions again, without the app, and
//! prints the progress. For trying changes to an output on real data; work
//! on a copy of the data folder, as it is modified.
//!
//! ```sh
//! cargo run --release -p inkora-pipeline --example rehacer_resultado -- \
//!   <carpeta de datos> <título de la sesión (o el principio)> <número de resultado>
//! ```
//!
//! The number is the output's position in the confirmed plan, from 0.

use std::path::PathBuf;
use std::time::Instant;

use inkora_core::{JobStage, OutputKind};
use inkora_pipeline::{Event, Pipeline};
use inkora_store::Store;

fn main() -> anyhow::Result<()> {
    let mut args = std::env::args().skip(1);
    let (Some(root), Some(title), Some(index)) = (args.next(), args.next(), args.next()) else {
        anyhow::bail!("uso: rehacer_resultado <carpeta de datos> <título> <número>");
    };
    let root = PathBuf::from(root);
    let index: usize = index.parse()?;
    let session = {
        let store = Store::open(&root)?;
        store
            .list_sessions()?
            .into_iter()
            .find(|s| s.title.starts_with(&title))
            .ok_or_else(|| anyhow::anyhow!("no hay ninguna sesión «{title}…»"))?
    };
    println!("Sesión: {} ({})", session.title, session.id);

    let started = Instant::now();
    let (pipeline, rx) = Pipeline::start(root.clone())?;
    pipeline.redo_output(session.id, index)?;
    let mut last = String::new();
    for event in rx {
        if event.session() != session.id {
            continue;
        }
        match event {
            Event::Progress { step, fraction, .. } => {
                let line = format!("{:>3.0} % {step:?}", fraction * 100.0);
                if line != last {
                    println!("[{:>6.1} s] {line}", started.elapsed().as_secs_f32());
                    last = line;
                }
            }
            Event::Finished {
                stage: JobStage::Analyze,
                ..
            } => break,
            Event::Failed { error, .. } => anyhow::bail!("falló: {error}"),
            Event::Waiting { reason, .. } => anyhow::bail!("espera al usuario: {reason}"),
            Event::Paused { reason, .. } => anyhow::bail!("en pausa: {reason}"),
            _ => {}
        }
    }
    drop(pipeline);
    println!("Hecho en {:.0} s", started.elapsed().as_secs_f32());

    let store = Store::open(&root)?;
    for run in store.ai_runs(Some(session.id), 100)? {
        if run.step.starts_with("documento") {
            println!(
                "{:<20} {:>7} ms  {:>2} img  {} · {}  {}",
                run.step,
                run.duration_ms,
                run.images,
                run.provider,
                run.model.as_deref().unwrap_or("-"),
                run.error.as_deref().unwrap_or("")
            );
        }
    }
    let outputs = store.current_outputs(session.id)?;
    if let Some(o) = outputs
        .iter()
        .rev()
        .find(|o| matches!(o.kind, OutputKind::Literal | OutputKind::Custom))
    {
        println!("Último resultado: «{}»", o.title);
    }
    Ok(())
}
