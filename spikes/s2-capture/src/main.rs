//! Spike S2: record the main monitor with libobs, system audio and microphone
//! on separate tracks, pause in the middle, and check that note timestamps
//! still match the file.
//!
//! ```text
//! cargo obs-build build --out-dir target/release   # once: OBS runtime next to the exe
//! cargo run -p s2-capture --release -- [seconds_per_segment]
//! ```
//!
//! Timeline: record A s → pause P s → record A s → stop. Two marker "notes"
//! are taken with `RecordingClock`; the report lists where they should land in
//! the file and the file duration, which should be ≈ 2·A (not 2·A + P).

use std::path::Path;
use std::thread::sleep;
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use inkora_core::RecordingClock;
use libobs_simple::output::simple::{HardwareCodec, ObsContextSimpleExt, OutputFormat};
use libobs_simple::sources::ObsSourceBuilder;
use libobs_simple::sources::windows::{MonitorCaptureSourceBuilder, ObsDisplayCaptureMethod};
use libobs_wrapper::context::ObsContext;
use libobs_wrapper::data::audio::{AudioEncoderSlot, AudioMixIndex, AudioMixMask};
use libobs_wrapper::data::output::ObsOutputTrait;
use libobs_wrapper::scenes::SceneItemTrait;
use libobs_wrapper::sources::ObsSourceAudioExt;
use libobs_wrapper::utils::{ObsPath, StartupInfo};

const DESKTOP_AUDIO: &str = "wasapi_output_capture";
const MIC_AUDIO: &str = "wasapi_input_capture";

fn main() -> Result<()> {
    let segment = Duration::from_secs(
        std::env::args()
            .nth(1)
            .map(|s| s.parse())
            .transpose()?
            .unwrap_or(6),
    );
    let pause = Duration::from_secs(3);

    let out_dir = Path::new("spikes/out");
    std::fs::create_dir_all(out_dir)?;
    let file = std::path::absolute(out_dir.join("s2-capture.mkv"))?;
    let _ = std::fs::remove_file(&file);

    let t_init = Instant::now();
    let mut obs = ObsContext::new(StartupInfo::default()).context("starting libobs")?;
    let init_secs = t_init.elapsed().as_secs_f64();

    // Video: primary monitor via DXGI duplication.
    let mut scene = obs.scene("main", Some(0))?;
    let monitors = MonitorCaptureSourceBuilder::get_monitors()?;
    let monitor = monitors.first().context("no monitors found")?;
    let monitor_item = obs
        .source_builder::<MonitorCaptureSourceBuilder, _>("monitor")?
        .set_monitor(monitor)
        .set_capture_method(ObsDisplayCaptureMethod::MethodDXGI)
        .add_to_scene(&mut scene)?;
    monitor_item.fit_source_to_screen()?;

    // Audio: mix 0 = everything, mix 1 = system only, mix 2 = mic only.
    let all = AudioMixIndex::new(0)?;
    let system_only = AudioMixIndex::new(1)?;
    let mic_only = AudioMixIndex::new(2)?;

    let desktop_type = obs
        .source_type(DESKTOP_AUDIO)?
        .with_context(|| format!("{DESKTOP_AUDIO} not available"))?;
    let desktop = obs.create_source(&desktop_type, "system-audio", Some(default_device(&obs)?))?;
    desktop.set_audio_mixes(AudioMixMask::empty().with_mix(all).with_mix(system_only))?;
    scene.add(desktop.clone())?;

    let mic_type = obs
        .source_type(MIC_AUDIO)?
        .with_context(|| format!("{MIC_AUDIO} not available"))?;
    let mic = obs.create_source(&mic_type, "microphone", Some(default_device(&obs)?))?;
    mic.set_audio_mixes(AudioMixMask::empty().with_mix(all).with_mix(mic_only))?;
    scene.add(mic.clone())?;

    let configured = obs
        .simple_output_builder(
            "inkora-recording",
            ObsPath::new(file.to_string_lossy().as_ref()),
        )
        .format(OutputFormat::MatroskaVideo)
        .prefer_hardware_encoder(HardwareCodec::H264)
        .audio_track(system_only, AudioEncoderSlot::new(1)?)
        .audio_track(mic_only, AudioEncoderSlot::new(2)?)
        .build_with_report()?;
    let report = configured.report().clone();
    let output = configured.into_output();

    output.start().context("starting output")?;
    let mut clock = RecordingClock::start_at(Instant::now());
    eprintln!(
        "recording… ({}s, pause {}s, {}s)",
        segment.as_secs(),
        pause.as_secs(),
        segment.as_secs()
    );

    sleep(segment / 2);
    let note_a = clock.now();
    sleep(segment / 2);

    let pause_result = output.pause();
    clock.pause_at(Instant::now());
    let paused_ok = pause_result.is_ok() && output.is_paused().unwrap_or(false);
    sleep(pause);
    let note_during_pause = clock.now();
    if pause_result.is_ok() {
        output.unpause().context("resuming")?;
    }
    clock.resume_at(Instant::now());

    sleep(segment / 2);
    let note_b = clock.now();
    sleep(segment / 2);
    let expected_end = clock.now();

    output.stop().context("stopping output")?;
    drop(output);
    drop(obs);

    let probed = ffprobe(&file).unwrap_or_else(|e| format!("error: {e:#}"));
    let summary = serde_json::to_string_pretty(&serde_json::json!({
        "file": file.display().to_string(),
        "obs_init_secs": init_secs,
        "video_encoder": report.video_encoder_plugin_id,
        "audio_encoders": report.audio_encoder_plugin_ids,
        "fallback_reasons": report.fallback_reasons,
        "pause_supported": paused_ok,
        "note_a_ms": note_a.as_millis(),
        "note_during_pause_ms": note_during_pause.as_millis(),
        "note_b_ms": note_b.as_millis(),
        "expected_duration_ms": expected_end.as_millis(),
        "ffprobe": probed,
    }))?;
    std::fs::write(out_dir.join("s2-capture.report.json"), &summary)?;
    println!("{summary}");
    Ok(())
}

/// Duration and stream layout as reported by ffprobe.
fn ffprobe(file: &Path) -> Result<String> {
    let out = std::process::Command::new("ffprobe")
        .args([
            "-v",
            "error",
            "-show_entries",
            "format=duration:stream=index,codec_type,codec_name",
            "-of",
            "compact",
        ])
        .arg(file)
        .output()
        .context("running ffprobe")?;
    Ok(String::from_utf8_lossy(&out.stdout)
        .trim()
        .replace('\n', " | "))
}

/// WASAPI sources follow the Windows default device when `device_id` is "default".
fn default_device(obs: &ObsContext) -> Result<libobs_wrapper::data::ObsData> {
    Ok(libobs_wrapper::data::ObsData::from_json(
        r#"{"device_id":"default"}"#,
        obs.runtime().clone(),
    )?)
}
