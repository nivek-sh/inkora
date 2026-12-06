//! Spike S1: video with audio inside a GPUI window.
//!
//! Two ways to put mpv in a GPUI window are compared:
//!
//! - `sw`: mpv renders each frame on the CPU into a BGRA buffer, which GPUI
//!   shows as an image. Pure GPUI layering (overlays work), but every frame is
//!   converted on the CPU and uploaded to the GPU.
//! - `wid`: mpv draws with its own GPU renderer into a native child window
//!   placed over the player area. Cheap and smooth, but GPUI cannot draw on
//!   top of it (popovers/tooltips over the video get hidden).
//!
//! ```text
//! cargo run -p s1-player --release -- <video> [sw|wid] [--auto]
//! ```
//!
//! `--auto` plays for a while, performs scripted seeks, writes
//! `spikes/out/s1-<mode>.report.json` and quits. Without it the window stays
//! open for manual testing (type notes while the video plays, click a note to
//! seek to it).

mod child_window;
mod mpv;
mod stats;

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use anyhow::{Context as _, Result, bail};
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::input::{InputEvent, Textarea, TextareaState};
use gpui_kit::component::{ActiveTheme, Sizable, h_flex, v_flex};
use gpui_kit::prelude::*;
use gpui_kit::{
    Bounds, Context, Entity, ImageSource, IntoElement, ObjectFit, Pixels, Render, RenderImage,
    Subscription, Task, Window, WindowBounds, WindowOptions, canvas, div, img, px, size,
};
use inkora_core::{MediaTime, Note, NoteOrigin, insert_sorted};

use crate::child_window::ChildWindow;
use crate::mpv::{Mpv, RENDER_UPDATE_FRAME};
use crate::stats::{CpuMeter, SeekResult};

/// Size of the software render target. mpv letterboxes into it.
const SW_WIDTH: u32 = 1280;
const SW_HEIGHT: u32 = 720;
/// UI poll interval for new frames and player state.
const TICK: Duration = Duration::from_millis(8);
/// `(x, y, width, height)` in physical pixels of the parent client area.
type PhysicalRect = (i32, i32, i32, i32);

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Mode {
    Sw,
    Wid,
}

struct Args {
    video: PathBuf,
    mode: Mode,
    auto: bool,
}

fn parse_args() -> Result<Args> {
    let mut video = None;
    let mut mode = Mode::Sw;
    let mut auto = false;
    for arg in std::env::args().skip(1) {
        match arg.as_str() {
            "sw" => mode = Mode::Sw,
            "wid" => mode = Mode::Wid,
            "--auto" => auto = true,
            other => video = Some(PathBuf::from(other)),
        }
    }
    let video = video.context("usage: s1-player <video> [sw|wid] [--auto]")?;
    if !video.exists() {
        bail!("{} does not exist", video.display());
    }
    Ok(Args { video, mode, auto })
}

/// Latest frame produced by the render thread.
struct SharedFrame {
    seq: AtomicU64,
    data: Mutex<Option<Vec<u8>>>,
    rendered: AtomicU64,
    render_nanos: AtomicU64,
}

/// Wakes the render thread when mpv says a frame may be ready.
struct Wakeup {
    pending: Mutex<bool>,
    cv: Condvar,
    stop: AtomicBool,
}

fn spawn_render_thread(mpv: &Arc<Mpv>, shared: Arc<SharedFrame>) -> Result<Arc<Wakeup>> {
    let mut renderer = mpv.sw_renderer()?;
    let wakeup = Arc::new(Wakeup {
        pending: Mutex::new(false),
        cv: Condvar::new(),
        stop: AtomicBool::new(false),
    });
    let w = wakeup.clone();
    renderer.set_update_callback(Box::new(move || {
        *w.pending.lock().unwrap() = true;
        w.cv.notify_one();
    }));

    let w = wakeup.clone();
    std::thread::Builder::new()
        .name("mpv-render".into())
        .spawn(move || {
            let stride = SW_WIDTH as usize * 4;
            let mut buf = vec![0u8; stride * SW_HEIGHT as usize];
            while !w.stop.load(Ordering::Relaxed) {
                {
                    let mut pending = w.pending.lock().unwrap();
                    while !*pending && !w.stop.load(Ordering::Relaxed) {
                        pending =
                            w.cv.wait_timeout(pending, Duration::from_millis(100))
                                .unwrap()
                                .0;
                    }
                    *pending = false;
                }
                if renderer.update() & RENDER_UPDATE_FRAME == 0 {
                    continue;
                }
                let t = Instant::now();
                if let Err(e) = renderer.render(&mut buf, SW_WIDTH, SW_HEIGHT, stride) {
                    eprintln!("render failed: {e:#}");
                    continue;
                }
                // "bgr0" leaves the 4th byte undefined; GPUI wants opaque BGRA.
                for px in buf.as_chunks_mut::<4>().0 {
                    px[3] = 255;
                }
                shared
                    .render_nanos
                    .fetch_add(t.elapsed().as_nanos() as u64, Ordering::Relaxed);
                shared.rendered.fetch_add(1, Ordering::Relaxed);
                *shared.data.lock().unwrap() = Some(buf.clone());
                shared.seq.fetch_add(1, Ordering::Release);
            }
        })?;
    Ok(wakeup)
}

struct PendingSeek {
    target: MediaTime,
    started: Instant,
}

struct Player {
    mode: Mode,
    mpv: Arc<Mpv>,
    shared: Arc<SharedFrame>,
    wakeup: Option<Arc<Wakeup>>,
    child: Option<ChildWindow>,
    child_bounds: Arc<Mutex<Option<PhysicalRect>>>,
    image: Option<Arc<RenderImage>>,
    shown_seq: u64,
    displayed: u64,
    position: MediaTime,
    duration: MediaTime,
    paused: bool,
    notes: Vec<Note>,
    input: Entity<TextareaState>,
    pending_seek: Option<PendingSeek>,
    seeks: Vec<SeekResult>,
    cpu: CpuMeter,
    started: Instant,
    auto: bool,
    _ticker: Task<()>,
    _subscriptions: Vec<Subscription>,
}

impl Player {
    fn new(args: &Args, window: &mut Window, cx: &mut Context<Self>) -> Result<Self> {
        let dll = find_mpv_dll()?;
        let shared = Arc::new(SharedFrame {
            seq: AtomicU64::new(0),
            data: Mutex::new(None),
            rendered: AtomicU64::new(0),
            render_nanos: AtomicU64::new(0),
        });

        let mut child = None;
        let mpv = match args.mode {
            Mode::Sw => Arc::new(Mpv::new(
                &dll,
                &[
                    ("vo", "libmpv"),
                    ("hwdec", "auto-safe"),
                    ("keep-open", "yes"),
                    ("volume", "15"),
                ],
            )?),
            Mode::Wid => {
                let parent = child_window::parent_hwnd(window)?;
                let c = ChildWindow::new(parent)?;
                let wid = c.hwnd_string();
                child = Some(c);
                Arc::new(Mpv::new(
                    &dll,
                    &[
                        ("wid", &wid),
                        ("hwdec", "auto-safe"),
                        ("keep-open", "yes"),
                        ("volume", "15"),
                    ],
                )?)
            }
        };
        let wakeup = match args.mode {
            Mode::Sw => Some(spawn_render_thread(&mpv, shared.clone())?),
            Mode::Wid => None,
        };
        mpv.command(&["loadfile", &args.video.to_string_lossy()])?;

        let input = cx.new(|cx| {
            TextareaState::new(window, cx)
                .auto_grow(1, 6)
                .submit_on_enter(true)
                .placeholder("Nota mientras se reproduce…")
        });
        let sub = cx.subscribe_in(
            &input,
            window,
            |this, input, ev: &InputEvent, window, cx| {
                // Shift+Enter also emits PressEnter after inserting the line break.
                if let InputEvent::PressEnter { shift: false, .. } = ev {
                    let text = input.read(cx).value().trim().to_string();
                    if !text.is_empty() {
                        insert_sorted(
                            &mut this.notes,
                            Note::new(this.position, text, NoteOrigin::Review),
                        );
                        input.update(cx, |s, cx| s.set_value("", window, cx));
                    }
                }
            },
        );

        let ticker = cx.spawn_in(window, async move |this, cx| {
            loop {
                cx.background_executor().timer(TICK).await;
                if this
                    .update_in(cx, |this, window, cx| this.tick(window, cx))
                    .is_err()
                {
                    break;
                }
            }
        });

        Ok(Self {
            mode: args.mode,
            mpv,
            shared,
            wakeup,
            child,
            child_bounds: Arc::new(Mutex::new(None)),
            image: None,
            shown_seq: 0,
            displayed: 0,
            position: MediaTime::ZERO,
            duration: MediaTime::ZERO,
            paused: false,
            notes: Vec::new(),
            input,
            pending_seek: None,
            seeks: Vec::new(),
            cpu: CpuMeter::start(),
            started: Instant::now(),
            auto: args.auto,
            _ticker: ticker,
            _subscriptions: vec![sub],
        })
    }

    fn tick(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let mut changed = false;

        if self.mode == Mode::Sw {
            let seq = self.shared.seq.load(Ordering::Acquire);
            if seq != self.shown_seq {
                if let Some(data) = self.shared.data.lock().unwrap().take() {
                    let buffer = image::RgbaImage::from_raw(SW_WIDTH, SW_HEIGHT, data)
                        .expect("buffer matches size");
                    let new = Arc::new(RenderImage::new(vec![image::Frame::new(buffer)]));
                    if let Some(old) = self.image.replace(new) {
                        // Free the previous frame's atlas tile.
                        window.drop_image(old).ok();
                    }
                    self.displayed += 1;
                }
                self.shown_seq = seq;
                changed = true;
            }
        }

        if let Some(t) = self.mpv.get_f64("time-pos") {
            let pos = MediaTime::from_secs_f64(t);
            if pos != self.position {
                self.position = pos;
                changed = true;
            }
        }
        if self.duration == MediaTime::ZERO
            && let Some(d) = self.mpv.get_f64("duration")
        {
            self.duration = MediaTime::from_secs_f64(d);
        }
        self.paused = self.mpv.get_flag("pause").unwrap_or(false);

        if let Some(seek) = &self.pending_seek
            && self.mpv.get_flag("seeking") == Some(false)
            && seek.started.elapsed() > Duration::from_millis(20)
        {
            let landed = self.position;
            self.seeks
                .push(SeekResult::new(seek.target, landed, seek.started.elapsed()));
            self.pending_seek = None;
        }

        if let (Some(child), Some(rect)) = (&self.child, *self.child_bounds.lock().unwrap()) {
            child.place(rect);
        }

        if self.auto {
            self.drive_auto(cx);
        }
        if changed {
            cx.notify();
        }
    }

    /// Scripted run: 4 s warm-up, five exact seeks 3 s apart, 15 s of plain
    /// playback, then write the report and quit.
    fn drive_auto(&mut self, cx: &mut Context<Self>) {
        const SEEKS: [u64; 5] = [60_000, 12_345, 90_500, 30_000, 45_250];
        let elapsed = self.started.elapsed();
        let step = elapsed.as_millis().saturating_sub(4_000) / 3_000;
        let done = self.seeks.len() + usize::from(self.pending_seek.is_some());
        if elapsed > Duration::from_secs(4) && (step as usize) >= done && done < SEEKS.len() {
            self.seek(MediaTime::from_millis(SEEKS[done]));
        }
        if self.seeks.len() == SEEKS.len() && elapsed > Duration::from_secs(4 + 3 * 5 + 15) {
            self.write_report()
                .unwrap_or_else(|e| eprintln!("report failed: {e:#}"));
            cx.quit();
        }
    }

    fn seek(&mut self, t: MediaTime) {
        let secs = format!("{:.3}", t.as_secs_f64());
        if self.mpv.command(&["seek", &secs, "absolute+exact"]).is_ok() {
            self.pending_seek = Some(PendingSeek {
                target: t,
                started: Instant::now(),
            });
        }
    }

    fn write_report(&self) -> Result<()> {
        let secs = self.started.elapsed().as_secs_f64();
        let rendered = self.shared.rendered.load(Ordering::Relaxed);
        let render_ms = if rendered > 0 {
            self.shared.render_nanos.load(Ordering::Relaxed) as f64 / rendered as f64 / 1e6
        } else {
            0.0
        };
        let report = serde_json::json!({
            "mode": format!("{:?}", self.mode).to_lowercase(),
            "seconds": secs,
            "sw_target": if self.mode == Mode::Sw { Some(format!("{SW_WIDTH}x{SW_HEIGHT}")) } else { None },
            "frames_rendered": rendered,
            "frames_displayed": self.displayed,
            "displayed_fps": self.displayed as f64 / secs,
            "avg_sw_render_ms": render_ms,
            "mpv_frame_drops": self.mpv.get_f64("frame-drop-count"),
            "mpv_decoder_drops": self.mpv.get_f64("decoder-frame-drop-count"),
            "mpv_vo_delayed": self.mpv.get_f64("vo-delayed-frame-count"),
            "mpv_estimated_vf_fps": self.mpv.get_f64("estimated-vf-fps"),
            "process_cpu_percent_of_one_core": self.cpu.percent_of_one_core(),
            "seeks": self.seeks,
        });
        let out = Path::new("spikes/out");
        std::fs::create_dir_all(out)?;
        let text = serde_json::to_string_pretty(&report)?;
        std::fs::write(
            out.join(format!(
                "s1-{}.report.json",
                report["mode"].as_str().unwrap()
            )),
            &text,
        )?;
        println!("{text}");
        Ok(())
    }

    fn toggle_pause(&mut self) {
        let _ = self.mpv.set_flag("pause", !self.paused);
    }

    fn render_video(&self) -> gpui_kit::AnyElement {
        match self.mode {
            Mode::Sw => match &self.image {
                Some(image) => img(ImageSource::Render(image.clone()))
                    .size_full()
                    .object_fit(ObjectFit::Contain)
                    .into_any_element(),
                None => div().size_full().into_any_element(),
            },
            Mode::Wid => {
                // Records where the native child window must sit, in physical
                // pixels relative to the window's client area.
                let slot = self.child_bounds.clone();
                canvas(
                    move |bounds: Bounds<Pixels>, window, _| {
                        let s = window.scale_factor();
                        let r = (
                            (f32::from(bounds.origin.x) * s) as i32,
                            (f32::from(bounds.origin.y) * s) as i32,
                            (f32::from(bounds.size.width) * s) as i32,
                            (f32::from(bounds.size.height) * s) as i32,
                        );
                        *slot.lock().unwrap() = Some(r);
                    },
                    |_, _, _, _| {},
                )
                .size_full()
                .into_any_element()
            }
        }
    }
}

impl Drop for Player {
    fn drop(&mut self) {
        if let Some(w) = &self.wakeup {
            w.stop.store(true, Ordering::Relaxed);
            w.cv.notify_one();
        }
    }
}

impl Render for Player {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let duration = self.duration.max(MediaTime::from_millis(1));
        let progress = self.position.as_millis() as f32 / duration.as_millis() as f32;
        let last_seek = self.seeks.last().map(|s| {
            format!(
                "último salto: {} → {} ({:+} ms, {} ms)",
                s.target, s.landed, s.error_ms, s.latency_ms
            )
        });

        let notes = self.notes.iter().enumerate().map(|(i, n)| {
            let t = n.t;
            v_flex()
                .w_full()
                .items_start()
                .gap_1()
                .py_1()
                .child(
                    Button::new(("n", i))
                        .ghost()
                        .xsmall()
                        .label(n.t.to_string())
                        .on_click(cx.listener(move |this, _, _, _| this.seek(t))),
                )
                .child(
                    div()
                        .w_full()
                        .min_w_0()
                        .px_3()
                        .py_2()
                        .rounded_lg()
                        .bg(theme.muted)
                        .text_sm()
                        .child(n.text.clone()),
                )
        });

        h_flex()
            .size_full()
            .bg(theme.background)
            .text_color(theme.foreground)
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .child(
                        div()
                            .flex_1()
                            .min_h_0()
                            .overflow_hidden()
                            .bg(gpui_kit::black())
                            .child(self.render_video()),
                    )
                    .child(
                        div().h(px(6.)).w_full().bg(theme.muted).child(
                            div()
                                .h_full()
                                .w(gpui_kit::relative(progress.clamp(0.0, 1.0)))
                                .bg(theme.primary),
                        ),
                    )
                    .child(
                        h_flex()
                            .gap_2()
                            .p_2()
                            .items_center()
                            .child(
                                Button::new("play")
                                    .primary()
                                    .label(if self.paused { "Reproducir" } else { "Pausa" })
                                    .on_click(cx.listener(|this, _, _, _| this.toggle_pause())),
                            )
                            .child(Button::new("b").ghost().label("−5 s").on_click(cx.listener(
                                |this, _, _, _| {
                                    this.seek(
                                        this.position.saturating_sub(MediaTime::from_millis(5_000)),
                                    )
                                },
                            )))
                            .child(Button::new("f").ghost().label("+5 s").on_click(cx.listener(
                                |this, _, _, _| {
                                    this.seek(MediaTime::from_millis(
                                        this.position.as_millis() + 5_000,
                                    ))
                                },
                            )))
                            .child(
                                div()
                                    .text_sm()
                                    .child(format!("{} / {}", self.position, self.duration)),
                            )
                            .child(div().text_xs().text_color(theme.muted_foreground).child(
                                format!(
                                    "modo {:?} · {} cuadros mostrados",
                                    self.mode, self.displayed
                                ),
                            ))
                            .children(last_seek.map(|s| div().text_xs().child(s))),
                    ),
            )
            .child(
                v_flex()
                    .w(px(320.))
                    .flex_none()
                    .h_full()
                    .border_l_1()
                    .border_color(theme.border)
                    .child(div().p_2().child("Notas"))
                    .child(
                        v_flex()
                            .id("notes")
                            .flex_1()
                            .min_h_0()
                            .overflow_y_scroll()
                            .p_2()
                            .children(notes),
                    )
                    .child(div().p_2().child(Textarea::new(&self.input))),
            )
    }
}

fn find_mpv_dll() -> Result<PathBuf> {
    let candidates = [
        std::env::current_exe()?.with_file_name("libmpv-2.dll"),
        PathBuf::from("vendor/mpv/libmpv-2.dll"),
    ];
    candidates
        .into_iter()
        .find(|p| p.exists())
        .context("libmpv-2.dll not found next to the exe or in vendor/mpv")
}

fn main() -> Result<()> {
    let args = parse_args()?;
    gpui_kit::application()
        .with_assets(gpui_kit::assets::Assets)
        .run(move |cx| {
            gpui_kit::init(cx);
            let options = WindowOptions {
                window_bounds: Some(WindowBounds::centered(None, size(px(1400.), px(820.)), cx)),
                ..Default::default()
            };
            gpui_kit::open_window(options, cx, |window, cx| {
                window.set_window_title("Inkora · spike S1");
                cx.new(|cx| match Player::new(&args, window, cx) {
                    Ok(p) => p,
                    Err(e) => {
                        eprintln!("s1-player: {e:#}");
                        std::process::exit(1);
                    }
                })
            })
            .expect("window");
        });
    Ok(())
}
