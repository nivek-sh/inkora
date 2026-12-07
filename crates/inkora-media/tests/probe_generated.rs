//! Probes a short clip generated with ffmpeg. Skipped when ffmpeg/ffprobe are
//! not available (as on CI), so no media files live in the repo.

use std::process::Command;

use inkora_core::TrackKind;
use inkora_media::locate;

#[test]
fn probes_a_generated_clip() {
    let (Some(ffmpeg), Some(_)) = (locate::ffmpeg(), locate::ffprobe()) else {
        eprintln!("skipped: ffmpeg/ffprobe not found");
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    let clip = dir.path().join("clip.mkv");
    let status = Command::new(ffmpeg)
        .args([
            "-v",
            "error",
            "-f",
            "lavfi",
            "-i",
            "testsrc=size=320x240:rate=25:duration=2",
        ])
        .args(["-f", "lavfi", "-i", "sine=frequency=440:duration=2"])
        .args([
            "-c:v",
            "mpeg4",
            "-c:a",
            "aac",
            "-metadata:s:a:0",
            "title=mic",
        ])
        .arg(&clip)
        .status()
        .unwrap();
    assert!(status.success());

    let info = inkora_media::probe(&clip).unwrap();
    let duration = info.duration.unwrap().as_millis();
    assert!(
        (1_900..=2_100).contains(&duration),
        "duration {duration} ms"
    );
    let video = info
        .tracks
        .iter()
        .find(|t| t.kind == TrackKind::Video)
        .unwrap();
    assert_eq!((video.width, video.height), (Some(320), Some(240)));
    let audio = info.audio_tracks().next().unwrap();
    assert_eq!(audio.label.as_deref(), Some("mic"));

    // A file that is not media is rejected with a clear error.
    let text = dir.path().join("notes.txt");
    std::fs::write(&text, "hola").unwrap();
    assert!(inkora_media::probe(&text).is_err());
}
