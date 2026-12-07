//! A session: the player with its timeline, the time-anchored notes and the
//! instructions for the AI.

use std::cell::Cell;
use std::path::PathBuf;
use std::rc::Rc;
use std::time::Duration;

use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::input::{InputEvent, Textarea, TextareaState};
use gpui_kit::component::{ActiveTheme, IconName, Sizable, h_flex, v_flex};
use gpui_kit::prelude::*;
use gpui_kit::{
    App, Bounds, Context, Entity, EventEmitter, FontWeight, IntoElement, MouseButton,
    MouseDownEvent, PathPromptOptions, Pixels, PromptLevel, Render, ScrollHandle, SharedString,
    Subscription, Task, Window, black, canvas, div, px, relative, white,
};
use inkora_core::{
    Brief, MediaRef, MediaTime, MediaTrack, Note, NoteId, NoteOrigin, Session, TrackKind,
    insert_sorted,
};
use inkora_media::{Player, PlayerEvent, PlayerState};

use crate::SharedStore;
use crate::ai_panel::{AiPanel, AiPanelEvent};
use crate::child_window::ChildWindow;
use crate::jobs::{JobState, Jobs};
use crate::transcript_panel::{TranscriptEvent, TranscriptPanel};
use crate::ui::{self, Tone};

/// How often the view reads the player's state.
const POLL: Duration = Duration::from_millis(33);
/// Clicking this close to a note marker on the timeline jumps to the note.
const MARKER_SNAP_PX: f32 = 6.0;
/// Width of the side panel (notes, transcript, AI).
pub const SIDE_W: f32 = 400.;

pub enum SessionEvent {
    /// Something shown in the session list changed (notes, duration).
    Changed,
    Deleted,
    OpenSettings,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Tab {
    Notes,
    Transcript,
    Ai,
}

enum MediaStatus {
    Ready,
    Missing,
    Failed(SharedString),
}

pub struct SessionView {
    store: SharedStore,
    session: Session,
    tracks: Vec<MediaTrack>,
    notes: Vec<Note>,
    // Field order matters on drop: mpv must stop before its window goes away.
    player: Option<Player>,
    video: Option<Rc<ChildWindow>>,
    media_status: MediaStatus,
    /// Set when the file on disk no longer matches what was imported.
    media_warning: Option<SharedString>,
    state: PlayerState,
    composer: Entity<TextareaState>,
    /// Instant the note being written belongs to: where the user started typing.
    draft_t: Option<MediaTime>,
    brief: Option<Brief>,
    brief_input: Entity<TextareaState>,
    brief_open: bool,
    brief_status: Option<SharedString>,
    notes_scroll: ScrollHandle,
    tab: Tab,
    jobs: Entity<Jobs>,
    transcript: Entity<TranscriptPanel>,
    ai: Entity<AiPanel>,
    timeline_bounds: Rc<Cell<Bounds<Pixels>>>,
    error: Option<SharedString>,
    _poll: Task<()>,
    _subscriptions: Vec<Subscription>,
}

impl EventEmitter<SessionEvent> for SessionView {}

impl SessionView {
    pub fn new(
        store: SharedStore,
        jobs: Entity<Jobs>,
        session: Session,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let (notes, tracks, brief, error) = {
            let s = store.borrow();
            let notes = s.notes(session.id);
            let tracks = s.tracks(session.id);
            let brief = s.brief(session.id);
            let error: Option<SharedString> = [
                notes.as_ref().err().map(ToString::to_string),
                tracks.as_ref().err().map(ToString::to_string),
                brief.as_ref().err().map(ToString::to_string),
            ]
            .into_iter()
            .flatten()
            .next()
            .map(Into::into);
            (
                notes.unwrap_or_default(),
                tracks.unwrap_or_default(),
                brief.unwrap_or_default(),
                error,
            )
        };
        if let Err(e) = store.borrow().touch_session(session.id) {
            tracing::warn!("touch session: {e}");
        }

        // Chat-style composer: grows with the text, Enter saves, Shift+Enter breaks the line.
        let composer = cx.new(|cx| {
            TextareaState::new(window, cx)
                .auto_grow(1, 6)
                .submit_on_enter(true)
                .placeholder("Escribe una nota…")
        });
        let brief_input = cx.new(|cx| {
            TextareaState::new(window, cx)
                .auto_grow(3, 10)
                .placeholder("Qué hay en el video y qué esperas de la IA.")
                .default_value(brief.as_ref().map(|b| b.text.clone()).unwrap_or_default())
        });

        let transcript =
            cx.new(|cx| TranscriptPanel::new(store.clone(), jobs.clone(), session.id, window, cx));
        let ai = cx.new(|cx| {
            AiPanel::new(
                store.clone(),
                jobs.clone(),
                session.id,
                &session.media.path,
                cx,
            )
        });
        // Sessions open on the furthest along: AI results, then transcript.
        let tab = if ai.read(cx).has_outputs() {
            Tab::Ai
        } else if transcript.read(cx).has_transcript() {
            Tab::Transcript
        } else {
            Tab::Notes
        };

        let mut subscriptions = vec![cx.subscribe_in(
            &composer,
            window,
            |this, input, event: &InputEvent, window, cx| match event {
                // Shift+Enter also emits PressEnter after inserting the line break.
                InputEvent::PressEnter { shift: false, .. } => this.submit_note(input, window, cx),
                InputEvent::Change => {
                    let empty = input.read(cx).value().trim().is_empty();
                    if empty {
                        this.draft_t = None;
                    } else if this.draft_t.is_none() {
                        this.draft_t = Some(this.state.position);
                    }
                    cx.notify();
                }
                _ => {}
            },
        )];
        subscriptions.push(cx.observe(&jobs, |_, _, cx| cx.notify()));
        subscriptions.push(
            cx.subscribe(
                &transcript,
                |this, _, event: &TranscriptEvent, cx| match event {
                    TranscriptEvent::Seek(t) => this.seek(*t, cx),
                },
            ),
        );
        subscriptions.push(
            cx.subscribe(&ai, |this, _, event: &AiPanelEvent, cx| match event {
                AiPanelEvent::Seek(t) => this.seek(*t, cx),
                AiPanelEvent::OpenSettings => cx.emit(SessionEvent::OpenSettings),
            }),
        );

        let poll = cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(POLL).await;
                if this.update(cx, |this, cx| this.poll(cx)).is_err() {
                    break;
                }
            }
        });

        let mut view = Self {
            store,
            session,
            tracks,
            notes,
            player: None,
            video: None,
            media_status: MediaStatus::Ready,
            media_warning: None,
            state: PlayerState::default(),
            composer,
            draft_t: None,
            brief_open: false,
            brief,
            brief_input,
            brief_status: None,
            notes_scroll: ScrollHandle::new(),
            tab,
            jobs: jobs.clone(),
            transcript,
            ai,
            timeline_bounds: Rc::new(Cell::new(Bounds::default())),
            error,
            _poll: poll,
            _subscriptions: subscriptions,
        };
        view.check_media();
        view.start_player(window);
        view
    }

    pub fn session(&self) -> &Session {
        &self.session
    }

    /// Stops playback and removes the native video window right away, before
    /// GPUI gets around to dropping the view.
    pub fn shutdown(&mut self) {
        self.player = None;
        self.video = None;
    }

    /// Warns when the referenced file changed size since import (cheap check;
    /// the full fingerprint is only recomputed on relocation).
    fn check_media(&mut self) {
        self.media_warning = None;
        match std::fs::metadata(&self.session.media.path) {
            Err(_) => self.media_status = MediaStatus::Missing,
            Ok(meta) => {
                self.media_status = MediaStatus::Ready;
                if self.session.media.size.is_some_and(|s| s != meta.len()) {
                    self.media_warning = Some(
                        "El archivo cambió desde que se importó: las notas pueden no coincidir."
                            .into(),
                    );
                }
            }
        }
    }

    fn start_player(&mut self, window: &mut Window) {
        self.shutdown();
        self.state = PlayerState::default();
        if !matches!(self.media_status, MediaStatus::Ready) {
            return;
        }
        let started = ChildWindow::new(window).and_then(|video| {
            let player = Player::embedded(video.id(), &self.session.media.path)?;
            Ok((player, video))
        });
        match started {
            Ok((player, video)) => {
                self.player = Some(player);
                self.video = Some(Rc::new(video));
            }
            Err(e) => {
                tracing::error!("player: {e:#}");
                self.media_status = MediaStatus::Failed(format!("{e:#}").into());
            }
        }
    }

    fn poll(&mut self, cx: &mut Context<Self>) {
        let Some(player) = &mut self.player else {
            return;
        };
        for event in player.poll_events() {
            match event {
                PlayerEvent::Loaded => {}
                PlayerEvent::Failed(e) => {
                    self.media_status = MediaStatus::Failed(
                        format!("No se pudo reproducir el archivo: {e}").into(),
                    );
                    self.shutdown();
                    cx.notify();
                    return;
                }
            }
        }
        let state = player.state();
        if state != self.state {
            self.state = state;
            let position = state.position;
            self.transcript
                .update(cx, |panel, cx| panel.set_position(position, cx));
            cx.notify();
        }
        // Without ffprobe the duration comes from the player.
        if self.session.duration.is_none()
            && let Some(d) = state.duration
        {
            self.session.duration = Some(d);
            if let Err(e) = self.store.borrow().set_duration(self.session.id, d) {
                tracing::warn!("set duration: {e}");
            }
            cx.emit(SessionEvent::Changed);
        }
    }

    fn duration(&self) -> Option<MediaTime> {
        self.state.duration.or(self.session.duration)
    }

    fn with_player(&mut self, f: impl FnOnce(&Player) -> anyhow::Result<()>) {
        if let Some(player) = &self.player
            && let Err(e) = f(player)
        {
            tracing::warn!("player command: {e:#}");
        }
    }

    pub fn seek(&mut self, t: MediaTime, cx: &mut Context<Self>) {
        self.with_player(|p| p.seek(t));
        // Show the target right away; the poll catches up with the real position.
        self.state.position = t;
        self.transcript
            .update(cx, |panel, cx| panel.set_position(t, cx));
        cx.notify();
    }

    fn seek_to_x(&mut self, x: Pixels, cx: &mut Context<Self>) {
        let Some(duration) = self.duration().filter(|d| d.as_millis() > 0) else {
            return;
        };
        let bounds = self.timeline_bounds.get();
        let width = f32::from(bounds.size.width);
        if width <= 0.0 {
            return;
        }
        let dx = (f32::from(x) - f32::from(bounds.origin.x)).clamp(0.0, width);
        let to_x = |t: MediaTime| t.as_millis() as f32 / duration.as_millis() as f32 * width;
        let snapped = self
            .notes
            .iter()
            .map(|n| (n.t, (to_x(n.t) - dx).abs()))
            .filter(|(_, d)| *d <= MARKER_SNAP_PX)
            .min_by(|a, b| a.1.total_cmp(&b.1))
            .map(|(t, _)| t);
        let t = snapped.unwrap_or_else(|| {
            MediaTime::from_millis((dx / width * duration.as_millis() as f32) as u64)
        });
        self.seek(t, cx);
    }

    fn submit_note(
        &mut self,
        input: &Entity<TextareaState>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let text = input.read(cx).value().trim().to_string();
        if text.is_empty() {
            return;
        }
        let t = self.draft_t.take().unwrap_or(self.state.position);
        let note = Note::new(t, text, NoteOrigin::Review);
        if let Err(e) = self.store.borrow().add_note(self.session.id, &note) {
            self.error = Some(format!("No se pudo guardar la nota: {e}").into());
            cx.notify();
            return;
        }
        insert_sorted(&mut self.notes, note);
        // Same-time notes keep insertion order, so the new one is the last at or before `t`.
        let idx = self.notes.partition_point(|n| n.t <= t) - 1;
        self.notes_scroll.scroll_to_item(idx);
        input.update(cx, |state, cx| state.set_value("", window, cx));
        cx.emit(SessionEvent::Changed);
        cx.notify();
    }

    fn delete_note(&mut self, id: NoteId, cx: &mut Context<Self>) {
        if let Err(e) = self.store.borrow().delete_note(id) {
            self.error = Some(format!("No se pudo borrar la nota: {e}").into());
        } else {
            self.notes.retain(|n| n.id != id);
            cx.emit(SessionEvent::Changed);
        }
        cx.notify();
    }

    fn save_brief(&mut self, cx: &mut Context<Self>) {
        let text = self.brief_input.read(cx).value().to_string();
        let result = self.store.borrow_mut().save_brief(self.session.id, &text);
        match result {
            Ok(brief) => {
                self.brief_status = Some(match &brief {
                    Some(b) => format!("Guardadas (versión {})", b.version).into(),
                    None => "Sin instrucciones".into(),
                });
                self.brief = brief;
                // New instructions get their own plan.
                self.ai.update(cx, |ai, cx| ai.reload(cx));
            }
            Err(e) => self.error = Some(format!("No se pudieron guardar: {e}").into()),
        }
        cx.notify();
    }

    fn locate_media(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let rx = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("Buscar el video de la sesión".into()),
        });
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(paths))) = rx.await else {
                return;
            };
            let Some(path) = paths.into_iter().next() else {
                return;
            };
            this.update_in(cx, |this, window, cx| this.relocate(path, window, cx))
                .ok();
        })
        .detach();
    }

    fn relocate(&mut self, path: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        let mut media = MediaRef::new(path);
        let mut mismatch = false;
        match inkora_media::fingerprint(&media.path) {
            Ok(fp) => {
                mismatch = self
                    .session
                    .media
                    .fingerprint
                    .as_ref()
                    .is_some_and(|old| *old != fp.hash);
                media.size = Some(fp.size);
                media.fingerprint = Some(fp.hash);
            }
            Err(e) => tracing::warn!("fingerprint: {e}"),
        }
        if let Err(e) = self.store.borrow().relocate_media(self.session.id, &media) {
            self.error = Some(format!("No se pudo actualizar la ruta: {e}").into());
            cx.notify();
            return;
        }
        self.session.media = media;
        self.check_media();
        if mismatch {
            self.media_warning = Some(
                "El archivo elegido no es el que se importó: las notas pueden no coincidir.".into(),
            );
        }
        self.start_player(window);
        cx.notify();
    }

    fn confirm_delete(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let answer = window.prompt(
            PromptLevel::Warning,
            &format!("¿Eliminar la sesión «{}»?", self.session.title),
            Some("Se borran sus notas e instrucciones. El video original no se toca."),
            &["Eliminar", "Cancelar"],
            cx,
        );
        cx.spawn(async move |this, cx| {
            if answer.await != Ok(0) {
                return;
            }
            this.update(cx, |this, cx| {
                this.shutdown();
                // Out of the queue first, so the worker does not write to a deleted session.
                let id = this.session.id;
                this.jobs.update(cx, |jobs, cx| jobs.forget(id, cx));
                match this.store.borrow().delete_session(this.session.id) {
                    Ok(()) => cx.emit(SessionEvent::Deleted),
                    Err(e) => this.error = Some(format!("No se pudo eliminar: {e}").into()),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    // ----- rendering ------------------------------------------------------

    fn render_header(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let folder = self.session.media.path.parent().map(|p| p.to_path_buf());
        h_flex()
            .gap_3()
            .px_4()
            .py_3()
            .items_center()
            .border_b_1()
            .border_color(ui::line())
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .gap_0p5()
                    .child(
                        div()
                            .truncate()
                            .text_lg()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(self.session.title.clone()),
                    )
                    .child(ui::help(self.describe_media()).truncate()),
            )
            .children(folder.map(|dir| {
                Button::new("open-folder")
                    .ghost()
                    .small()
                    .icon(IconName::FolderOpen)
                    .label("Carpeta del video")
                    .tooltip(self.session.media.path.display().to_string())
                    .on_click(move |_, _, cx| cx.open_with_system(&dir))
            }))
            .child(
                Button::new("delete-session")
                    .ghost()
                    .small()
                    .icon(IconName::Delete)
                    .label("Eliminar")
                    .tooltip("Elimina la sesión con sus notas y resultados; el video no se toca")
                    .on_click(cx.listener(|this, _, window, cx| this.confirm_delete(window, cx))),
            )
    }

    /// "grabacion.mp4 · 1920×1080 · 2 pistas de audio · 40:12".
    fn describe_media(&self) -> String {
        let name = self
            .session
            .media
            .path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| self.session.media.path.display().to_string());
        let mut parts = vec![name];
        if let Some(v) = self.tracks.iter().find(|t| t.kind == TrackKind::Video)
            && let (Some(w), Some(h)) = (v.width, v.height)
        {
            parts.push(format!("{w}×{h}"));
        }
        let audio = self
            .tracks
            .iter()
            .filter(|t| t.kind == TrackKind::Audio)
            .count();
        if audio > 1 {
            parts.push(format!("{audio} pistas de audio"));
        }
        if let Some(d) = self.duration() {
            parts.push(d.to_string());
        }
        parts.join(" · ")
    }

    fn render_video(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let theme = cx.theme();
        let message = |text: SharedString| {
            div()
                .max_w(px(520.))
                .text_center()
                .text_sm()
                .text_color(white())
                .child(text)
        };
        let content = match (&self.media_status, &self.video) {
            (MediaStatus::Ready, Some(video)) => {
                // Keeps the native window over this element, in the same frame
                // the layout changes.
                let video = video.clone();
                canvas(
                    move |bounds, window, _| video.place(bounds, window.scale_factor()),
                    |_, _, _, _| {},
                )
                .w_full()
                .flex_1()
                .min_h_0()
                .into_any_element()
            }
            (MediaStatus::Missing, _) => v_flex()
                .gap_3()
                .items_center()
                .child(message(
                    format!(
                        "No se encuentra el video: {}",
                        self.session.media.path.display()
                    )
                    .into(),
                ))
                .child(
                    Button::new("locate")
                        .primary()
                        .label("Buscar archivo…")
                        .on_click(cx.listener(|this, _, window, cx| this.locate_media(window, cx))),
                )
                .into_any_element(),
            (MediaStatus::Failed(e), _) => v_flex()
                .gap_3()
                .items_center()
                .child(message(e.clone()))
                .child(
                    Button::new("locate")
                        .label("Elegir otro archivo…")
                        .on_click(cx.listener(|this, _, window, cx| this.locate_media(window, cx))),
                )
                .into_any_element(),
            (MediaStatus::Ready, None) => message("Cargando…".into()).into_any_element(),
        };
        v_flex()
            .flex_1()
            .min_h_0()
            .overflow_hidden()
            .items_center()
            .justify_center()
            .bg(black())
            .child(content)
            .children(self.media_warning.clone().map(|w| {
                div()
                    .w_full()
                    .px_3()
                    .py_1()
                    .text_xs()
                    .bg(theme.warning)
                    .text_color(black())
                    .child(w)
            }))
    }

    fn render_timeline(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let duration = self.duration().unwrap_or_default();
        let fraction = |t: MediaTime| {
            if duration.as_millis() == 0 {
                0.0
            } else {
                (t.as_millis() as f32 / duration.as_millis() as f32).clamp(0.0, 1.0)
            }
        };
        let markers = self.notes.iter().map(|note| {
            div()
                .absolute()
                .top(px(3.))
                .left(relative(fraction(note.t)))
                .ml(px(-1.5))
                .w(px(3.))
                .h(px(14.))
                .rounded_sm()
                .bg(gpui_kit::rgb(0xf59e0b))
        });
        let bounds = self.timeline_bounds.clone();
        let position = fraction(self.state.position);

        div()
            .id("timeline")
            .relative()
            .h(px(20.))
            .w_full()
            .cursor_pointer()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, ev: &MouseDownEvent, _, cx| this.seek_to_x(ev.position.x, cx)),
            )
            .child(
                canvas(move |b, _, _| bounds.set(b), |_, _, _, _| {})
                    .absolute()
                    .size_full(),
            )
            .child(
                div()
                    .absolute()
                    .top(px(7.))
                    .h(px(6.))
                    .w_full()
                    .rounded_full()
                    .bg(ui::line())
                    .child(
                        div()
                            .h_full()
                            .w(relative(position))
                            .rounded_full()
                            .bg(ui::accent()),
                    ),
            )
            .children(markers)
            .child(
                div()
                    .absolute()
                    .top(px(3.))
                    .left(relative(position))
                    .ml(px(-7.))
                    .size(px(14.))
                    .rounded_full()
                    .bg(ui::surface())
                    .border_2()
                    .border_color(ui::accent())
                    .shadow_sm(),
            )
    }

    fn render_controls(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let timeline = self.render_timeline(cx);
        let playing = self.player.is_some() && !self.state.paused;
        let duration = self.duration();
        v_flex()
            .gap_2()
            .px_4()
            .pt_3()
            .pb_3()
            .border_t_1()
            .border_color(ui::line())
            .child(timeline)
            .child(
                h_flex()
                    .gap_2()
                    .items_center()
                    .child(
                        Button::new("back")
                            .outline()
                            .small()
                            .label("−5 s")
                            .tooltip("Retroceder 5 segundos")
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.with_player(|p| p.seek_by(-5_000));
                                cx.notify();
                            })),
                    )
                    .child(
                        Button::new("play")
                            .primary()
                            .icon(if playing {
                                IconName::Pause
                            } else {
                                IconName::Play
                            })
                            .label(if playing { "Pausa" } else { "Reproducir" })
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.with_player(Player::toggle);
                                cx.notify();
                            })),
                    )
                    .child(
                        Button::new("fwd")
                            .outline()
                            .small()
                            .label("+5 s")
                            .tooltip("Avanzar 5 segundos")
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.with_player(|p| p.seek_by(5_000));
                                cx.notify();
                            })),
                    )
                    .child(
                        h_flex()
                            .ml_3()
                            .gap_1()
                            .text_sm()
                            .child(
                                div()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .child(self.state.position.to_string()),
                            )
                            .children(duration.map(|d| {
                                div().text_color(ui::text_faint()).child(format!("/ {d}"))
                            })),
                    )
                    .child(div().flex_1())
                    .when(!self.notes.is_empty(), |el| {
                        el.child(
                            h_flex()
                                .gap_1p5()
                                .items_center()
                                .child(
                                    div()
                                        .w(px(3.))
                                        .h(px(12.))
                                        .rounded_sm()
                                        .bg(gpui_kit::rgb(0xf59e0b)),
                                )
                                .child(ui::help("Notas en la línea de tiempo")),
                        )
                    }),
            )
    }

    /// The instructions for the AI, at the top of the AI tab.
    fn render_brief(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let preview: SharedString = match &self.brief {
            Some(b) => b
                .text
                .lines()
                .find(|l| !l.trim().is_empty())
                .unwrap_or_default()
                .to_string()
                .into(),
            None => "Opcional: qué hay en el video y qué esperas de la IA.".into(),
        };
        let open = self.brief_open;
        let header = h_flex()
            .id("brief-toggle")
            .gap_2()
            .px_3()
            .py_2()
            .items_center()
            .cursor_pointer()
            .hover(|s| s.bg(ui::canvas()))
            .on_click(cx.listener(|this, _, _, cx| {
                this.brief_open = !this.brief_open;
                cx.notify();
            }))
            .child(ui::icon(IconName::FileText, ui::accent()))
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .child(
                        div()
                            .text_sm()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child("Tus instrucciones para la IA"),
                    )
                    .when(!open, |el| el.child(ui::help(preview).truncate())),
            )
            .children(
                self.brief
                    .as_ref()
                    .map(|b| ui::tag(format!("versión {}", b.version), Tone::Neutral)),
            )
            .child(ui::icon(
                if open {
                    IconName::ChevronDown
                } else {
                    IconName::ChevronRight
                },
                ui::text_faint(),
            ));
        v_flex()
            .mx_3()
            .mt_3()
            .rounded_lg()
            .overflow_hidden()
            .border_1()
            .border_color(if open { ui::accent_line() } else { ui::line() })
            .bg(ui::surface())
            .child(header)
            .when(open, |el| {
                el.child(
                    v_flex()
                        .gap_2()
                        .px_3()
                        .pb_3()
                        .child(Textarea::new(&self.brief_input))
                        .child(
                            h_flex()
                                .gap_2()
                                .items_center()
                                .child(div().flex_1().min_w_0().child(ui::help(
                                    self.brief_status.clone().unwrap_or_else(|| {
                                        "Guían el análisis: en qué fijarse, qué dejar fuera, \
                                         qué documentos preparar."
                                            .into()
                                    }),
                                )))
                                .child(
                                    Button::new("save-brief")
                                        .small()
                                        .primary()
                                        .label("Guardar")
                                        .on_click(
                                            cx.listener(|this, _, _, cx| this.save_brief(cx)),
                                        ),
                                ),
                        ),
                )
            })
    }

    fn render_notes(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        // The note the playhead is on (or just past) gets highlighted.
        let current = self
            .notes
            .partition_point(|n| n.t <= self.state.position)
            .checked_sub(1);
        let rows = self.notes.iter().enumerate().map(|(i, note)| {
            let (t, id) = (note.t, note.id);
            let is_current = current == Some(i);
            v_flex()
                .w_full()
                .gap_1p5()
                .px_3()
                .py_2()
                .rounded_lg()
                .border_1()
                .border_color(if is_current {
                    ui::accent_line()
                } else {
                    ui::line()
                })
                .bg(if is_current {
                    ui::accent_soft()
                } else {
                    ui::surface()
                })
                .child(
                    h_flex()
                        .items_center()
                        .child(ui::time_chip(
                            ("note-t", i),
                            t,
                            cx.listener(move |this, _, _, cx| this.seek(t, cx)),
                        ))
                        .child(div().flex_1())
                        .child(
                            Button::new(("note-del", i))
                                .icon(IconName::Delete)
                                .ghost()
                                .xsmall()
                                .tooltip("Borrar nota")
                                .on_click(
                                    cx.listener(move |this, _, _, cx| this.delete_note(id, cx)),
                                ),
                        ),
                )
                .child(div().w_full().min_w_0().text_sm().child(note.text.clone()))
        });

        let anchor = self.draft_t.unwrap_or(self.state.position);

        v_flex()
            .flex_1()
            .min_h_0()
            .child(
                v_flex()
                    .id("notes")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .track_scroll(&self.notes_scroll)
                    .gap_2()
                    .p_3()
                    .when(self.notes.is_empty(), |list| {
                        list.child(ui::empty(
                            IconName::FileText,
                            "Todavía no hay notas",
                            "Escribe abajo mientras ves el video: cada nota queda anclada al \
                             instante en que empezaste a escribirla.",
                        ))
                    })
                    .children(rows),
            )
            .children(
                self.error
                    .clone()
                    .map(|e| div().px_3().child(ui::callout(Tone::Danger, e))),
            )
            .child(
                v_flex()
                    .gap_1p5()
                    .p_3()
                    .border_t_1()
                    .border_color(ui::line())
                    .bg(ui::canvas())
                    .child(
                        h_flex()
                            .gap_1p5()
                            .items_center()
                            .child(ui::label("Nueva nota en"))
                            .child(ui::tag(anchor.to_string(), Tone::Accent)),
                    )
                    .child(Textarea::new(&self.composer))
                    .child(ui::help("Enter guarda · Shift+Enter cambia de línea")),
            )
    }
}

impl SessionView {
    fn render_tabs(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let current = self.tab;
        let tab = |label: &'static str, which: Tab, badge: Option<(String, Tone)>| {
            ui::TabItem::new(
                label,
                which == current,
                cx.listener(move |this, _, _, cx| {
                    this.tab = which;
                    cx.notify();
                }),
            )
            .badge(badge)
        };
        let notes = (!self.notes.is_empty()).then(|| (self.notes.len().to_string(), Tone::Neutral));
        let transcript = self.jobs_badge(cx).map(|b| (b, Tone::Accent));
        let ai = self.ai_badge(cx);
        ui::tabs(
            "session-tabs",
            vec![
                tab("Notas", Tab::Notes, notes),
                tab("Transcripción", Tab::Transcript, transcript),
                tab("IA", Tab::Ai, ai),
            ],
        )
    }

    fn jobs_badge(&self, cx: &App) -> Option<String> {
        badge(self.jobs.read(cx).state(self.session.id)?)
    }

    fn ai_badge(&self, cx: &App) -> Option<(String, Tone)> {
        match self.jobs.read(cx).analysis(self.session.id)? {
            JobState::Paused { .. } => Some(("en pausa".into(), Tone::Neutral)),
            JobState::Waiting(_) => Some(("pendiente de ti".into(), Tone::Warning)),
            JobState::Failed(_) => Some(("error".into(), Tone::Danger)),
            other => badge(other).map(|b| (b, Tone::Accent)),
        }
    }

    fn render_side(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let tabs = self.render_tabs(cx);
        let content = match self.tab {
            Tab::Notes => self.render_notes(cx).into_any_element(),
            Tab::Transcript => div()
                .flex_1()
                .min_h_0()
                .child(self.transcript.clone())
                .into_any_element(),
            Tab::Ai => v_flex()
                .flex_1()
                .min_h_0()
                .child(self.render_brief(cx))
                .child(div().flex_1().min_h_0().child(self.ai.clone()))
                .into_any_element(),
        };
        v_flex()
            .w(px(SIDE_W))
            .h_full()
            .flex_none()
            .border_l_1()
            .border_color(ui::line())
            .bg(ui::surface())
            .child(tabs)
            .child(content)
    }
}

impl Render for SessionView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        h_flex()
            .size_full()
            .bg(ui::surface())
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .child(self.render_header(cx))
                    .child(self.render_video(cx))
                    .child(self.render_controls(cx)),
            )
            .child(self.render_side(cx))
    }
}

/// Progress of a running or queued job, for the tab labels.
fn badge(state: &JobState) -> Option<String> {
    match state {
        JobState::Queued => Some("en cola".into()),
        JobState::Running { fraction, .. } => Some(format!("{:.0} %", fraction * 100.0)),
        _ => None,
    }
}
