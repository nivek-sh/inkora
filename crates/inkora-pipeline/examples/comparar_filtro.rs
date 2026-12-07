//! Compares models on the check that sets aside captures without the
//! document, against the answers kept from a real run. For choosing the
//! model of «Comprobaciones rápidas en la pantalla».
//!
//! First make a copied document with the work folder kept:
//!
//! ```sh
//! INKORA_KEEP_WORK=1 cargo run --release -p inkora-pipeline --example rehacer_resultado -- \
//!   <copia de datos> <título> <número>
//! cargo run --release -p inkora-pipeline --example comparar_filtro -- \
//!   <copia de datos>/sessions/<id>/work/documento-<número> \
//!   opencode:opencode-go/qwen3.8-flash claude:claude-haiku-5-5 …
//! ```
//!
//! Each model answers every group of captures (four calls at a time); the
//! table shows the time per call and how often it agrees with the run.
//! «Perdidas» are captures of the document it would set aside: the costly
//! mistake, as that text would be missing.

use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::Instant;

use inkora_ai::{ProviderConfig, ProviderKind, Request, complete_json, provider};
use serde::Deserialize;
use serde_json::{Value, json};

const SYSTEM: &str = include_str!("../prompts/sistema.md");
const SCREEN: &str = include_str!("../prompts/documento-filtrar.md");
const GROUP: usize = 12;
const PARALLEL: usize = 4;

#[derive(Deserialize)]
struct Answer {
    frames: Vec<Screened>,
}

#[derive(Deserialize)]
struct Screened {
    image: i64,
    document: bool,
}

fn schema() -> Value {
    json!({
        "type": "object",
        "properties": {"frames": {"type": "array", "items": {
            "type": "object",
            "properties": {"image": {"type": "integer"}, "document": {"type": "boolean"}},
            "required": ["image", "document"],
            "additionalProperties": false
        }}},
        "required": ["frames"],
        "additionalProperties": false
    })
}

fn kind(name: &str) -> anyhow::Result<ProviderKind> {
    Ok(match name {
        "claude" => ProviderKind::ClaudeCode,
        "codex" => ProviderKind::Codex,
        "opencode" => ProviderKind::OpenCode,
        "antigravity" => ProviderKind::Antigravity,
        other => anyhow::bail!("proveedor desconocido: {other}"),
    })
}

fn main() -> anyhow::Result<()> {
    let mut args = std::env::args().skip(1);
    let Some(work) = args.next().map(PathBuf::from) else {
        anyhow::bail!("uso: comparar_filtro <carpeta documento-N> <proveedor:modelo>…");
    };
    let state: Value = serde_json::from_str(&std::fs::read_to_string(work.join("estado.json"))?)?;
    let frames = state["frames"].as_array().cloned().unwrap_or_default();
    let candidates = state["candidates"].as_array().cloned().unwrap_or_default();
    let shown: Vec<bool> = state["shown"]
        .as_array()
        .map(|a| a.iter().map(|v| v.as_bool().unwrap_or(true)).collect())
        .unwrap_or_default();
    let description = state["description"]
        .as_str()
        .unwrap_or_default()
        .to_string();
    let images: Vec<PathBuf> = candidates
        .iter()
        .map(|c| {
            let f = c[0].as_u64().unwrap_or(0) as usize;
            let t = frames[f]["t_ms"].as_u64().unwrap_or(0);
            work.join("miniaturas").join(format!("{t}.jpg"))
        })
        .collect();
    anyhow::ensure!(
        !images.is_empty() && shown.len() == images.len(),
        "la carpeta no tiene el resultado del filtro"
    );
    let groups: Vec<(usize, usize)> = (0..images.len())
        .step_by(GROUP)
        .map(|s| (s, (s + GROUP).min(images.len())))
        .collect();
    println!(
        "{} capturas en {} grupos; la referencia ve el documento en {}.\n",
        images.len(),
        groups.len(),
        shown.iter().filter(|s| **s).count()
    );
    println!(
        "{:<45} {:>8} {:>8} {:>9} {:>8} {:>7}",
        "Modelo", "s/llam.", "total s", "acierto", "perdidas", "fallos"
    );

    for spec in args {
        let (p, model) = spec.split_once(':').unwrap_or((spec.as_str(), ""));
        let mut config = ProviderConfig::new(kind(p)?);
        config.model = (!model.is_empty()).then(|| model.to_string());
        let ai = provider(config);
        let cancel = AtomicBool::new(false);
        let answers: Mutex<Vec<Option<Vec<bool>>>> = Mutex::new(vec![None; groups.len()]);
        let times: Mutex<Vec<f32>> = Mutex::new(Vec::new());
        let next = AtomicUsize::new(0);
        let started = Instant::now();
        let tmp = std::env::temp_dir().join(format!("inkora-filtro-{}", std::process::id()));
        std::thread::scope(|s| {
            for w in 0..PARALLEL {
                let (answers, times, next, ai, cancel) = (&answers, &times, &next, &ai, &cancel);
                let spec = spec.as_str();
                let (groups, images, description, tmp) = (&groups, &images, &description, &tmp);
                s.spawn(move || {
                    loop {
                        let g = next.fetch_add(1, Ordering::Relaxed);
                        let Some(&(from, to)) = groups.get(g) else {
                            break;
                        };
                        let prompt = SCREEN
                            .replace("{{title}}", "la reunión")
                            .replace("{{output_title}}", "el documento mostrado")
                            .replace("{{description}}", description)
                            .replace("{{count}}", &(to - from).to_string());
                        let dir = tmp.join(format!("{w}"));
                        let _ = std::fs::create_dir_all(&dir);
                        let request = Request::new(SYSTEM, prompt, Path::new(&dir))
                            .with_schema("document_frames", schema())
                            .with_images(images[from..to].to_vec());
                        let t0 = Instant::now();
                        let result = complete_json::<Answer>(ai.as_ref(), &request, cancel);
                        times.lock().unwrap().push(t0.elapsed().as_secs_f32());
                        if let Ok((a, _)) = result {
                            let mut out = vec![true; to - from];
                            for f in a.frames {
                                if let Some(x) = usize::try_from(f.image - 1)
                                    .ok()
                                    .and_then(|k| out.get_mut(k))
                                {
                                    *x = f.document;
                                }
                            }
                            answers.lock().unwrap()[g] = Some(out);
                        } else if let Err(e) = result {
                            eprintln!("  {spec}, grupo {}: {e}", g + 1);
                        }
                    }
                });
            }
        });
        let _ = std::fs::remove_dir_all(&tmp);
        let total = started.elapsed().as_secs_f32();
        let times = times.into_inner().unwrap();
        let per_call = times.iter().sum::<f32>() / times.len().max(1) as f32;
        let (mut same, mut lost, mut failed, mut counted) = (0, 0, 0, 0);
        for (g, answer) in answers.into_inner().unwrap().into_iter().enumerate() {
            let (from, to) = groups[g];
            match answer {
                Some(a) => {
                    for (k, said) in a.into_iter().enumerate() {
                        counted += 1;
                        let truth = shown[from + k];
                        if said == truth {
                            same += 1;
                        } else if truth {
                            lost += 1;
                        }
                    }
                }
                None => failed += to - from,
            }
        }
        println!(
            "{:<45} {:>8.1} {:>8.0} {:>8.1}% {:>8} {:>7}",
            spec,
            per_call,
            total,
            100.0 * same as f32 / counted.max(1) as f32,
            lost,
            failed
        );
    }
    Ok(())
}
