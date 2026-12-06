//! Spike S3: how fast does whisper.cpp transcribe Spanish on this machine?
//!
//! ```text
//! [S3_PROMPT="…"] cargo run -p s3-whisper --release [--features cuda] -- <model.bin> <media file> [lang] [threads]
//! ```
//!
//! Any media file works: ffmpeg (on PATH) decodes it to 16 kHz mono f32.
//! Prints segments with media timestamps, then a JSON report with load time,
//! transcription time and the real-time factor.

use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Instant;

use anyhow::{Context, Result, bail};
use inkora_core::MediaTime;
use serde::Serialize;
use whisper_rs::{FullParams, SamplingStrategy, WhisperContext, WhisperContextParameters};

const SAMPLE_RATE: usize = 16_000;

#[derive(Serialize)]
struct Segment {
    start_ms: u64,
    end_ms: u64,
    text: String,
}

#[derive(Serialize)]
struct Report {
    model: String,
    media: String,
    gpu_feature: &'static str,
    threads: i32,
    prompt: Option<String>,
    audio_secs: f64,
    decode_secs: f64,
    load_secs: f64,
    transcribe_secs: f64,
    /// transcribe time / audio time. Below 1.0 is faster than real time.
    rtf: f64,
    segments: usize,
}

fn main() -> Result<()> {
    let mut args = std::env::args().skip(1);
    let model = PathBuf::from(args.next().context("arg 1: path to a ggml model")?);
    let media = PathBuf::from(args.next().context("arg 2: path to a media file")?);
    let lang = args.next().unwrap_or_else(|| "es".into());
    let threads: i32 = match args.next() {
        Some(t) => t.parse().context("arg 4: thread count")?,
        None => std::thread::available_parallelism().map_or(4, |n| n.get() as i32),
    };
    // Optional context for the decoder, e.g. to nudge punctuation and casing.
    let prompt = std::env::var("S3_PROMPT").ok().filter(|p| !p.is_empty());

    let t0 = Instant::now();
    let samples = decode_audio(&media)?;
    let decode_secs = t0.elapsed().as_secs_f64();
    let audio_secs = samples.len() as f64 / SAMPLE_RATE as f64;
    eprintln!("decoded {audio_secs:.1}s of audio in {decode_secs:.2}s");

    let t1 = Instant::now();
    let ctx = WhisperContext::new_with_params(
        model.to_str().context("model path is not UTF-8")?,
        WhisperContextParameters::default(),
    )
    .context("loading model")?;
    let mut state = ctx.create_state().context("creating state")?;
    let load_secs = t1.elapsed().as_secs_f64();

    let mut params = FullParams::new(SamplingStrategy::Greedy { best_of: 1 });
    params.set_language(Some(&lang));
    params.set_n_threads(threads);
    if let Some(p) = &prompt {
        params.set_initial_prompt(p);
    }
    params.set_print_special(false);
    params.set_print_progress(false);
    params.set_print_realtime(false);
    params.set_print_timestamps(false);

    let t2 = Instant::now();
    state.full(params, &samples).context("transcribing")?;
    let transcribe_secs = t2.elapsed().as_secs_f64();

    let mut segments = Vec::new();
    for seg in state.as_iter() {
        // whisper timestamps are in centiseconds
        let start = MediaTime::from_millis(seg.start_timestamp().max(0) as u64 * 10);
        let end = MediaTime::from_millis(seg.end_timestamp().max(0) as u64 * 10);
        let text = seg.to_string().trim().to_string();
        println!("[{start} → {end}] {text}");
        segments.push(Segment {
            start_ms: start.as_millis(),
            end_ms: end.as_millis(),
            text,
        });
    }

    let report = Report {
        model: file_name(&model),
        media: file_name(&media),
        gpu_feature: if cfg!(feature = "cuda") {
            "cuda"
        } else if cfg!(feature = "vulkan") {
            "vulkan"
        } else {
            "cpu"
        },
        threads,
        prompt: prompt.clone(),
        audio_secs,
        decode_secs,
        load_secs,
        transcribe_secs,
        rtf: transcribe_secs / audio_secs,
        segments: segments.len(),
    };

    let out_dir = Path::new("spikes/out");
    std::fs::create_dir_all(out_dir)?;
    let stem = format!(
        "s3-{}-{}{}",
        report.model.trim_end_matches(".bin"),
        report.gpu_feature,
        if report.prompt.is_some() {
            "-prompt"
        } else {
            ""
        }
    );
    std::fs::write(
        out_dir.join(format!("{stem}.segments.json")),
        serde_json::to_string_pretty(&segments)?,
    )?;
    let report_json = serde_json::to_string_pretty(&report)?;
    std::fs::write(out_dir.join(format!("{stem}.report.json")), &report_json)?;
    eprintln!("{report_json}");
    Ok(())
}

/// Decodes the first audio stream to 16 kHz mono f32 with ffmpeg.
fn decode_audio(media: &Path) -> Result<Vec<f32>> {
    let mut child = Command::new("ffmpeg")
        .args(["-nostdin", "-v", "error", "-i"])
        .arg(media)
        .args([
            "-vn",
            "-ac",
            "1",
            "-ar",
            &SAMPLE_RATE.to_string(),
            "-f",
            "f32le",
            "-",
        ])
        .stdout(Stdio::piped())
        .spawn()
        .context("running ffmpeg (is it on PATH?)")?;

    let mut bytes = Vec::new();
    child
        .stdout
        .take()
        .expect("piped stdout")
        .read_to_end(&mut bytes)?;
    let status = child.wait()?;
    if !status.success() {
        bail!("ffmpeg failed with {status}");
    }
    if bytes.is_empty() {
        bail!("no audio decoded from {}", media.display());
    }
    Ok(bytes
        .as_chunks::<4>()
        .0
        .iter()
        .map(|b| f32::from_le_bytes(*b))
        .collect())
}

fn file_name(p: &Path) -> String {
    p.file_name().map_or_else(
        || p.display().to_string(),
        |n| n.to_string_lossy().into_owned(),
    )
}
