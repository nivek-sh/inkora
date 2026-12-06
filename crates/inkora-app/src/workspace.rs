use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::{ActiveTheme, Disableable, h_flex, v_flex};
use gpui_kit::prelude::*;
use gpui_kit::{
    Context, Entity, FontWeight, IntoElement, Render, Subscription, Task, Window, black, div, px,
    relative, white,
};
use inkora_core::{MediaTime, Note, NoteOrigin, insert_sorted};

use crate::clock::{PlaybackClock, TICK};

/// Length of the placeholder timeline until a real video is loaded.
const DEMO_DURATION: MediaTime = MediaTime::from_millis(10 * 60 * 1000);

/// Main window: sessions on the left, player and timeline in the middle,
/// time-anchored notes on the right.
pub struct Workspace {
    clock: PlaybackClock,
    notes: Vec<Note>,
    note_input: Entity<InputState>,
    ticker: Option<Task<()>>,
    _subscriptions: Vec<Subscription>,
}

impl Workspace {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let note_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("Escribe una nota y pulsa Enter…"));

        let subscription = cx.subscribe_in(
            &note_input,
            window,
            |this, input, event: &InputEvent, window, cx| {
                if let InputEvent::PressEnter { .. } = event {
                    this.submit_note(input, window, cx);
                }
            },
        );

        Self {
            clock: PlaybackClock::new(),
            notes: Vec::new(),
            note_input,
            ticker: None,
            _subscriptions: vec![subscription],
        }
    }

    fn submit_note(
        &mut self,
        input: &Entity<InputState>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let text = input.read(cx).value().trim().to_string();
        if text.is_empty() {
            return;
        }
        // The note belongs to the instant the user started writing about;
        // using the moment Enter is pressed is good enough for now.
        let note = Note::new(self.clock.position(), text, NoteOrigin::Review);
        insert_sorted(&mut self.notes, note);
        input.update(cx, |state, cx| state.set_value("", window, cx));
        cx.notify();
    }

    fn toggle_playback(&mut self, cx: &mut Context<Self>) {
        self.clock.toggle();
        if self.clock.is_playing() {
            self.ticker = Some(cx.spawn(async move |this, cx| {
                loop {
                    cx.background_executor().timer(TICK).await;
                    if this.update(cx, |_, cx| cx.notify()).is_err() {
                        break;
                    }
                }
            }));
        } else {
            self.ticker = None;
        }
        cx.notify();
    }

    fn seek(&mut self, t: MediaTime, cx: &mut Context<Self>) {
        self.clock.seek(t.min(DEMO_DURATION));
        cx.notify();
    }

    fn render_sidebar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        v_flex()
            .w(px(240.))
            .h_full()
            .flex_none()
            .gap_3()
            .p_4()
            .bg(theme.sidebar)
            .border_r_1()
            .border_color(theme.border)
            .child(
                div()
                    .text_xl()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child("Inkora"),
            )
            .child(
                Button::new("record")
                    .primary()
                    .label("Grabar")
                    .disabled(true)
                    .tooltip("Grabación con libobs: fase 4"),
            )
            .child(
                Button::new("import")
                    .label("Importar video")
                    .disabled(true)
                    .tooltip("Importar y revisar: fase 1"),
            )
            .child(
                div()
                    .mt_4()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child("SESIONES"),
            )
            .child(
                div()
                    .text_sm()
                    .text_color(theme.muted_foreground)
                    .child("Todavía no hay sesiones."),
            )
    }

    fn render_player(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let position = self.clock.position().min(DEMO_DURATION);
        let progress = position.as_millis() as f32 / DEMO_DURATION.as_millis() as f32;

        let markers = self.notes.iter().enumerate().map(|(i, note)| {
            let t = note.t;
            let left = note.t.as_millis() as f32 / DEMO_DURATION.as_millis() as f32;
            div()
                .id(("marker", i))
                .absolute()
                .top_0()
                .left(relative(left.min(1.0)))
                .w(px(4.))
                .h_full()
                .bg(theme.warning)
                .cursor_pointer()
                .on_click(cx.listener(move |this, _, _, cx| this.seek(t, cx)))
        });

        v_flex()
            .flex_1()
            .h_full()
            .min_w_0()
            .child(
                v_flex()
                    .flex_1()
                    .items_center()
                    .justify_center()
                    .gap_2()
                    .bg(black())
                    .text_color(white())
                    .child(div().text_3xl().child(position.to_string()))
                    .child(
                        div()
                            .text_sm()
                            .opacity(0.6)
                            .child("Reproductor pendiente del spike S1"),
                    ),
            )
            .child(
                v_flex()
                    .gap_2()
                    .p_3()
                    .border_t_1()
                    .border_color(theme.border)
                    .child(
                        div()
                            .relative()
                            .h(px(12.))
                            .w_full()
                            .rounded_sm()
                            .bg(theme.muted)
                            .child(
                                div()
                                    .absolute()
                                    .top_0()
                                    .left_0()
                                    .h_full()
                                    .w(relative(progress))
                                    .rounded_sm()
                                    .bg(theme.primary),
                            )
                            .children(markers),
                    )
                    .child(
                        h_flex()
                            .gap_2()
                            .items_center()
                            .child(
                                Button::new("back")
                                    .label("−5 s")
                                    .ghost()
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.clock.skip(-5_000);
                                        cx.notify();
                                    })),
                            )
                            .child(
                                Button::new("play")
                                    .primary()
                                    .label(if self.clock.is_playing() {
                                        "Pausa"
                                    } else {
                                        "Reproducir"
                                    })
                                    .on_click(
                                        cx.listener(|this, _, _, cx| this.toggle_playback(cx)),
                                    ),
                            )
                            .child(
                                Button::new("fwd")
                                    .label("+5 s")
                                    .ghost()
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.clock.skip(5_000);
                                        cx.notify();
                                    })),
                            )
                            .child(
                                div()
                                    .ml_2()
                                    .text_sm()
                                    .text_color(theme.muted_foreground)
                                    .child(format!("{position} / {DEMO_DURATION}")),
                            ),
                    ),
            )
    }

    fn render_notes(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let rows = self.notes.iter().enumerate().map(|(i, note)| {
            let t = note.t;
            h_flex()
                .gap_2()
                .items_start()
                .py_1()
                .child(
                    Button::new(("note-t", i))
                        .label(note.t.to_string())
                        .ghost()
                        .tooltip("Ir a este instante")
                        .on_click(cx.listener(move |this, _, _, cx| this.seek(t, cx))),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .pt_1()
                        .text_sm()
                        .child(note.text.clone()),
                )
        });

        v_flex()
            .w(px(340.))
            .h_full()
            .flex_none()
            .border_l_1()
            .border_color(theme.border)
            .child(
                div()
                    .p_3()
                    .border_b_1()
                    .border_color(theme.border)
                    .font_weight(FontWeight::SEMIBOLD)
                    .child("Notas"),
            )
            .child(
                v_flex()
                    .id("notes")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .px_3()
                    .py_2()
                    .when(self.notes.is_empty(), |list| {
                        list.child(
                            div()
                                .text_sm()
                                .text_color(theme.muted_foreground)
                                .child("Las notas quedan ancladas al instante del video."),
                        )
                    })
                    .children(rows),
            )
            .child(
                div()
                    .p_3()
                    .border_t_1()
                    .border_color(theme.border)
                    .child(Input::new(&self.note_input)),
            )
    }
}

impl Render for Workspace {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        h_flex()
            .size_full()
            .bg(cx.theme().background)
            .text_color(cx.theme().foreground)
            .child(self.render_sidebar(cx))
            .child(self.render_player(cx))
            .child(self.render_notes(cx))
    }
}
