//! Media player on top of libmpv, drawing into a native child window.

use std::path::Path;

use anyhow::{Context, Result};
use inkora_core::MediaTime;

use crate::mpv::{Mpv, MpvEvent};

#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct PlayerState {
    pub position: MediaTime,
    pub duration: Option<MediaTime>,
    pub paused: bool,
    pub seeking: bool,
    /// Playback reached the end and is held on the last frame.
    pub at_end: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PlayerEvent {
    Loaded,
    Failed(String),
}

pub struct Player {
    mpv: Mpv,
}

impl Player {
    /// Opens `media` paused, drawing into the native window `wid` (an HWND
    /// as integer on Windows).
    pub fn embedded(wid: isize, media: &Path) -> Result<Self> {
        let dll = crate::locate::libmpv().context(
            "no se encontró libmpv-2.dll (cópiala junto al ejecutable, en vendor/mpv o en \
             INKORA_LIBMPV)",
        )?;
        let wid = wid.to_string();
        let mpv = Mpv::new(
            &dll,
            &[
                ("wid", &wid),
                ("hwdec", "auto-safe"),
                // Stay on the last frame instead of unloading at the end.
                ("keep-open", "yes"),
                ("pause", "yes"),
                // Audio-only files still get a (black) video area.
                ("force-window", "yes"),
                // Inkora owns input: mpv must not react to keys, clicks or drops.
                ("input-default-bindings", "no"),
                ("input-vo-keyboard", "no"),
                ("input-cursor", "no"),
                ("cursor-autohide", "no"),
                ("drag-and-drop", "no"),
                ("osc", "no"),
                ("osd-level", "0"),
                ("hr-seek", "yes"),
            ],
        )?;
        mpv.command(&["loadfile", &media.to_string_lossy()])?;
        Ok(Self { mpv })
    }

    pub fn state(&self) -> PlayerState {
        PlayerState {
            position: self
                .mpv
                .get_f64("time-pos")
                .map(MediaTime::from_secs_f64)
                .unwrap_or_default(),
            duration: self
                .mpv
                .get_f64("duration")
                .filter(|d| *d > 0.0)
                .map(MediaTime::from_secs_f64),
            paused: self.mpv.get_flag("pause").unwrap_or(true),
            seeking: self.mpv.get_flag("seeking").unwrap_or(false),
            at_end: self.mpv.get_flag("eof-reached").unwrap_or(false),
        }
    }

    /// Drains pending events. Call regularly from the owning thread.
    pub fn poll_events(&mut self) -> Vec<PlayerEvent> {
        let mut out = Vec::new();
        while let Some(ev) = self.mpv.next_event() {
            match ev {
                MpvEvent::FileLoaded => out.push(PlayerEvent::Loaded),
                MpvEvent::EndFile { error: Some(e) } => out.push(PlayerEvent::Failed(e)),
                MpvEvent::EndFile { error: None } | MpvEvent::Shutdown => {}
            }
        }
        out
    }

    pub fn set_paused(&self, paused: bool) -> Result<()> {
        self.mpv.set_flag("pause", paused)
    }

    /// Resumes playback; from the end, starts over.
    pub fn play(&self) -> Result<()> {
        if self.state().at_end {
            self.seek(MediaTime::ZERO)?;
        }
        self.set_paused(false)
    }

    pub fn toggle(&self) -> Result<()> {
        if self.state().paused {
            self.play()
        } else {
            self.set_paused(true)
        }
    }

    /// Frame-accurate jump to `t`.
    pub fn seek(&self, t: MediaTime) -> Result<()> {
        let secs = format!("{:.3}", t.as_secs_f64());
        self.mpv.command(&["seek", &secs, "absolute+exact"])
    }

    pub fn seek_by(&self, delta_ms: i64) -> Result<()> {
        let pos = self.state().position.as_millis() as i64;
        self.seek(MediaTime::from_millis((pos + delta_ms).max(0) as u64))
    }

    /// 0–100.
    pub fn set_volume(&self, volume: f64) -> Result<()> {
        self.mpv.set_f64("volume", volume.clamp(0.0, 100.0))
    }
}
