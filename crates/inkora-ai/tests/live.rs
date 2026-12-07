//! Real requests to the subscription agents installed on this computer.
//! They spend a little of the user's quota, so they are ignored by default:
//!
//! ```sh
//! INKORA_OPENCODE_MODEL=opencode-go/deepseek-v4.1-flash \
//!   cargo test -p inkora-ai --test live -- --ignored --nocapture
//! ```

use std::path::Path;
use std::sync::atomic::AtomicBool;

use inkora_ai::{ProviderConfig, ProviderKind, Request, complete_json, detect, provider};
use serde::Deserialize;
use serde_json::json;

#[derive(Debug, Deserialize)]
struct Answer {
    puerto: u32,
    texto: String,
}

fn ask(kind: ProviderKind, model: Option<String>) {
    let status = detect::detect(kind, None);
    println!("{status:?}");
    assert!(
        status.program.is_some(),
        "{} no está instalado",
        kind.label()
    );

    let mut config = ProviderConfig::new(kind);
    config.model = model;
    let provider = provider(config);
    let dir = tempfile::tempdir().unwrap();
    let image = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/puerto.png");
    let request = Request::new(
        "Eres un asistente que lee capturas de pantalla. Responde en español.",
        "¿Qué número de puerto aparece en la imagen? Copia también el texto exacto.",
        dir.path(),
    )
    .with_images(vec![image])
    .with_schema(
        "puerto",
        json!({
            "type": "object",
            "properties": {
                "puerto": {"type": "integer"},
                "texto": {"type": "string"}
            },
            "required": ["puerto", "texto"],
            "additionalProperties": false
        }),
    );
    let started = std::time::Instant::now();
    let (answer, response) =
        complete_json::<Answer>(provider.as_ref(), &request, &AtomicBool::new(false))
            .unwrap_or_else(|e| panic!("{}: {e}", kind.label()));
    println!(
        "{}: {answer:?} (modelo {:?}, {:.1} s)",
        kind.label(),
        response.model,
        started.elapsed().as_secs_f32()
    );
    assert_eq!(answer.puerto, 8443);
    assert!(answer.texto.contains("8443"));
    // Nothing left behind but the agents' own folders.
    let leftovers: Vec<_> = std::fs::read_dir(dir.path())
        .unwrap()
        .flatten()
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|n| !n.starts_with('.') && !n.starts_with("codex-"))
        .collect();
    assert!(leftovers.is_empty(), "archivos escritos: {leftovers:?}");
}

#[test]
#[ignore = "usa la suscripción de Claude"]
fn claude_code_reads_an_image() {
    ask(
        ProviderKind::ClaudeCode,
        Some(std::env::var("INKORA_CLAUDE_MODEL").unwrap_or_else(|_| "haiku".into())),
    );
}

#[test]
#[ignore = "usa la suscripción de ChatGPT"]
fn codex_reads_an_image() {
    ask(
        ProviderKind::Codex,
        std::env::var("INKORA_CODEX_MODEL").ok(),
    );
}

#[test]
#[ignore = "usa OpenCode Go"]
fn opencode_reads_an_image() {
    ask(
        ProviderKind::OpenCode,
        Some(
            std::env::var("INKORA_OPENCODE_MODEL")
                .unwrap_or_else(|_| "opencode-go/deepseek-v4.1-flash".into()),
        ),
    );
}

#[test]
#[ignore = "usa la cuenta de Google de Antigravity"]
fn antigravity_reads_an_image() {
    ask(
        ProviderKind::Antigravity,
        std::env::var("INKORA_AGY_MODEL").ok(),
    );
}

/// Lists the models of each program: no quota spent, but it starts them.
#[test]
#[ignore = "arranca los programas instalados"]
fn every_program_lists_its_models() {
    for kind in [
        ProviderKind::ClaudeCode,
        ProviderKind::Codex,
        ProviderKind::OpenCode,
        ProviderKind::Antigravity,
    ] {
        let started = std::time::Instant::now();
        let models = provider(ProviderConfig::new(kind)).models();
        match &models {
            Ok(m) => println!(
                "{}: {} modelos en {:.1} s, p. ej. {:?}",
                kind.label(),
                m.len(),
                started.elapsed().as_secs_f32(),
                m.iter().take(3).map(|m| &m.id).collect::<Vec<_>>()
            ),
            Err(e) => println!("{}: {e}", kind.label()),
        }
        assert!(models.is_ok_and(|m| !m.is_empty()), "{}", kind.label());
    }
}
