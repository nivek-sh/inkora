//! Phase 3, exit criterion 1: the speaker says "hacemos esto" while changing
//! an option; the guide must name the option, show the highlighted
//! screenshot and point at the instant. Runs the whole pipeline
//! (transcription, then analysis) with a real provider.
//!
//! ```text
//! node scripts/fixtures/cambio-opcion.mjs <dir>
//! INKORA_OPTION_DIR=<dir> INKORA_MODELS_DIR=<repo>/models \
//! INKORA_TEST_PROVIDER=claudecode   # codex, opencode, antigravity, openaicompatible…
//! INKORA_TEST_MODEL=haiku           # optional
//! INKORA_TEST_TASKS='{"map":{"provider":"codex"},"vision":{"provider":"claudecode","model":"haiku"}}'
//!                                    # optional: who does each task
//! cargo test -p inkora-pipeline --test analysis -- --ignored --nocapture
//! ```

use std::path::PathBuf;
use std::sync::mpsc::Receiver;
use std::time::{Duration, Instant};

use inkora_ai::AiTask;
use inkora_core::{
    Guide, JobStage, MediaRef, OutputKind, Session, SessionMap, SessionSource, TranscribeOptions,
};
use inkora_pipeline::{Event, Pipeline, load_ai_settings, save_ai_settings};
use inkora_store::Store;

fn wait_for_analysis(rx: &Receiver<Event>) {
    let deadline = Instant::now() + Duration::from_secs(30 * 60);
    loop {
        let event = rx
            .recv_timeout(deadline.saturating_duration_since(Instant::now()))
            .expect("pipeline went silent");
        match &event {
            Event::Failed { error, stage, .. } => panic!("{stage:?} failed: {error}"),
            Event::Waiting { reason, .. } => panic!("waiting: {reason}"),
            Event::Paused { reason, .. } => panic!("paused: {reason}"),
            Event::Progress { step, fraction, .. } => {
                eprintln!("{:>3.0} % {step:?}", fraction * 100.0)
            }
            Event::Finished {
                stage: JobStage::Analyze,
                ..
            } => return,
            _ => {}
        }
    }
}

#[test]
#[ignore = "needs the fixture video, a Whisper model and a signed-in AI provider"]
fn guide_names_the_option_changed_on_screen() {
    let dir = PathBuf::from(std::env::var("INKORA_OPTION_DIR").expect("INKORA_OPTION_DIR"));
    let video = dir.join("cambio-opcion.mp4");
    let expected: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(dir.join("esperado.json")).unwrap()).unwrap();
    let change_ms = expected["change_ms"].as_f64().unwrap() as u64;
    let provider = std::env::var("INKORA_TEST_PROVIDER").unwrap_or_else(|_| "claudecode".into());

    let keep = std::env::var_os("INKORA_KEEP_DIR").map(PathBuf::from);
    let temp = tempfile::tempdir().unwrap();
    let root = keep.unwrap_or_else(|| temp.path().to_path_buf());
    let session = {
        let mut store = Store::open(&root).unwrap();
        let info = inkora_media::probe(&video).unwrap();
        let fp = inkora_media::fingerprint(&video).unwrap();
        let mut media = MediaRef::new(video.clone());
        media.size = Some(fp.size);
        media.fingerprint = Some(fp.hash);
        let mut session = Session::new("Ajustes de copias", SessionSource::Imported, media);
        session.duration = info.duration;
        store.create_session(&session, &info.tracks, None).unwrap();

        let mut settings = load_ai_settings(&store);
        let config = settings.get_mut(&provider).expect("unknown provider id");
        if let Ok(model) = std::env::var("INKORA_TEST_MODEL") {
            config.model = Some(model);
        }
        if let Ok(url) = std::env::var("INKORA_TEST_BASE_URL") {
            config.base_url = Some(url);
        }
        settings.text = Some(provider.clone());
        if let Ok(tasks) = std::env::var("INKORA_TEST_TASKS") {
            settings.tasks = serde_json::from_str(&tasks).expect("INKORA_TEST_TASKS");
        }
        save_ai_settings(&store, &settings).unwrap();
        session
    };

    let started = Instant::now();
    {
        let (pipeline, rx) = Pipeline::start(root.clone()).unwrap();
        let es = TranscribeOptions {
            language: Some("es".into()),
        };
        pipeline.transcribe(session.id, &es).unwrap();
        pipeline.analyze(session.id, false).unwrap();
        wait_for_analysis(&rx);
    }
    eprintln!("analysis done in {:.1?}", started.elapsed());

    let store = Store::open(&root).unwrap();
    // Each AI call went to the provider and model chosen for its task.
    let settings = load_ai_settings(&store);
    let runs = store.ai_runs(Some(session.id), 200).unwrap();
    for run in &runs {
        eprintln!(
            "{:<13} {:>6} ms  {} · {}",
            run.step,
            run.duration_ms,
            run.provider,
            run.model.as_deref().unwrap_or("-")
        );
        let task = match run.step.as_str() {
            "plan" => AiTask::Plan,
            "mapa" => AiTask::Map,
            "vision" => AiTask::Vision,
            "resumen" => AiTask::Summary,
            "guia" => AiTask::Guide,
            "documento-leer" => AiTask::ReadScreen,
            "documento-zona" | "documento-filtrar" | "documento-verificar" => AiTask::ScreenChecks,
            "documento-revisar" => AiTask::Review,
            _ => AiTask::Custom,
        };
        let expected = settings.for_task(task).unwrap();
        assert_eq!(run.provider, expected.name, "{} went elsewhere", run.step);
        if let (Some(want), Some(got)) = (&expected.model, &run.model) {
            assert!(
                got.contains(want.as_str()),
                "{}: model {got}, expected {want}",
                run.step
            );
        }
    }
    for s in store.transcript(session.id).unwrap() {
        eprintln!("[{}] {}", s.start, s.text);
    }
    let map: SessionMap = store
        .latest_output(session.id, OutputKind::Map)
        .unwrap()
        .unwrap()
        .parse()
        .unwrap();
    for m in &map.moments {
        eprintln!("moment [{}] {:?} {} — {:?}", m.t, m.kind, m.title, m.visual);
    }
    let guide: Guide = store
        .latest_output(session.id, OutputKind::Guide)
        .unwrap()
        .expect("no guide")
        .parse()
        .unwrap();
    eprintln!("{guide:#?}");

    let norm = |s: &str| s.to_lowercase().replace('í', "i");
    let step = guide
        .steps
        .iter()
        .find(|s| {
            let all = norm(&format!(
                "{} {} {:?} {:?}",
                s.title, s.instruction, s.element, s.value
            ));
            all.contains("frecuencia") && all.contains("cada hora")
        })
        .expect("no step names «Frecuencia de copia» → «Cada hora»");
    let image = step.image.as_ref().expect("step without screenshot");
    assert!(
        image.contains("marcado"),
        "screenshot not highlighted: {image}"
    );
    assert!(
        root.join("sessions")
            .join(session.id.to_string())
            .join(image)
            .is_file()
    );
    let t = step.t.as_millis();
    assert!(
        t + 3000 >= change_ms && t <= change_ms + 2000,
        "step at {} but the change is at {change_ms} ms",
        step.t
    );
    let runs = store.ai_runs(Some(session.id), 50).unwrap();
    eprintln!(
        "{} AI calls, {:.1} s in total",
        runs.len(),
        runs.iter().map(|r| r.duration_ms).sum::<u64>() as f32 / 1000.0
    );
}
