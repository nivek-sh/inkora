//! The session's transcript: job status and controls, a list that follows
//! playback, and search over the transcript and the notes.

use std::ops::Range;
use std::time::Duration;

use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::progress::Progress;
use gpui_kit::component::switch::Switch;
use gpui_kit::component::{IconName, Sizable, h_flex, v_flex};
use gpui_kit::prelude::*;
use gpui_kit::{
    AnyElement, Context, Entity, EventEmitter, FontWeight, HighlightStyle, IntoElement,
    ListAlignment, ListOffset, ListState, Render, SharedString, StyledText, Subscription, Task,
    Window, div, list, px,
};
use inkora_core::{MediaTime, SessionId, TranscribeOptions, TranscriptSegment, segment_at};
use inkora_store::{MATCH_END, MATCH_START, SearchHit, SearchSource};

use crate::SharedStore;
use crate::jobs::{JobState, Jobs, JobsEvent, describe_step};
use crate::ui::{self, Tone};

/// A segment stays highlighted this long after it ends (pauses between lines).
const GRACE: MediaTime = MediaTime::from_millis(1_500);
/// Waits for typing to pause before searching.
const SEARCH_DEBOUNCE: Duration = Duration::from_millis(150);
const SEARCH_LIMIT: usize = 200;

/// Audio languages offered, as (label, Whisper code; `None` detects it).
pub const LANGUAGES: [(&str, Option<&str>); 3] = [
    ("Español", Some("es")),
    ("Inglés", Some("en")),
    ("Detectar", None),
];

pub enum TranscriptEvent {
    Seek(MediaTime),
}

pub struct TranscriptPanel {
    store: SharedStore,
    jobs: Entity<Jobs>,
    session: SessionId,
    segments: Vec<TranscriptSegment>,
    list: ListState,
    position: MediaTime,
    current: Option<usize>,
    follow: bool,
    /// Language for the next transcription.
    language: Option<String>,
    search: Entity<InputState>,
    query: String,
    hits: Vec<SearchHit>,
    error: Option<SharedString>,
    _search_task: Option<Task<()>>,
    _subscriptions: Vec<Subscription>,
}

impl EventEmitter<TranscriptEvent> for TranscriptPanel {}

impl TranscriptPanel {
    pub fn new(
        store: SharedStore,
        jobs: Entity<Jobs>,
        session: SessionId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let search = cx.new(|cx| InputState::new(window, cx).placeholder("Buscar en el video"));
        let language = jobs
            .read(cx)
            .options(session)
            .map_or(Some("es".to_string()), |o| o.language.clone());
        let subscriptions = vec![
            cx.subscribe_in(&search, window, |this, input, event: &InputEvent, _, cx| {
                if matches!(event, InputEvent::Change) {
                    let query = input.read(cx).value().to_string();
                    this.schedule_search(query, cx);
                }
            }),
            cx.subscribe(&jobs, |this, _, event: &JobsEvent, cx| match event {
                JobsEvent::TranscriptUpdated(id) if *id == this.session => {
                    this.reload(cx);
                    // New lines may match what is being searched.
                    if !this.query.is_empty() {
                        this.run_search(cx);
                    }
                }
                _ => {}
            }),
            cx.observe(&jobs, |_, _, cx| cx.notify()),
        ];
        let mut panel = Self {
            store,
            jobs,
            session,
            segments: Vec::new(),
            list: ListState::new(0, ListAlignment::Top, px(400.)),
            position: MediaTime::ZERO,
            current: None,
            follow: true,
            language,
            search,
            query: String::new(),
            hits: Vec::new(),
            error: None,
            _search_task: None,
            _subscriptions: subscriptions,
        };
        panel.reload(cx);
        panel
    }

    fn reload(&mut self, cx: &mut Context<Self>) {
        let loaded = self.store.borrow().transcript(self.session);
        match loaded {
            Ok(segments) => {
                let old = self.segments.len();
                // While transcribing, chunks only get appended: keep the scroll.
                let appended = segments.len() >= old
                    && segments[..old]
                        .iter()
                        .zip(&self.segments)
                        .all(|(a, b)| a.start == b.start && a.text == b.text);
                if appended {
                    self.list.splice(old..old, segments.len() - old);
                } else {
                    self.list.reset(segments.len());
                }
                self.segments = segments;
                self.current = None;
                self.set_position(self.position, cx);
            }
            Err(e) => self.error = Some(format!("No se pudo leer la transcripción: {e}").into()),
        }
        cx.notify();
    }

    /// Called by the session view as the player moves.
    pub fn set_position(&mut self, t: MediaTime, cx: &mut Context<Self>) {
        self.position = t;
        let current = segment_at(&self.segments, t, GRACE);
        if current != self.current {
            self.current = current;
            if self.follow
                && let Some(i) = current
            {
                self.reveal(i);
            }
            cx.notify();
        }
    }

    /// Puts line `i` near the top, with a little context above. By index:
    /// `scroll_to_reveal_item` needs the heights of lines never drawn and
    /// lands short after a long jump.
    fn reveal(&self, i: usize) {
        self.list.scroll_to(ListOffset {
            item_ix: i.saturating_sub(2),
            offset_in_item: px(0.),
        });
    }

    pub fn has_transcript(&self) -> bool {
        !self.segments.is_empty()
    }

    fn schedule_search(&mut self, query: String, cx: &mut Context<Self>) {
        self.query = query.trim().to_string();
        if self.query.is_empty() {
            self.hits.clear();
            self._search_task = None;
            cx.notify();
            return;
        }
        self._search_task = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(SEARCH_DEBOUNCE).await;
            this.update(cx, |this, cx| this.run_search(cx)).ok();
        }));
    }

    fn run_search(&mut self, cx: &mut Context<Self>) {
        let result = self
            .store
            .borrow()
            .search(self.session, &self.query, SEARCH_LIMIT);
        match result {
            Ok(hits) => self.hits = hits,
            Err(e) => {
                tracing::warn!("search: {e}");
                self.hits.clear();
            }
        }
        cx.notify();
    }

    fn clear_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.search.update(cx, |s, cx| s.set_value("", window, cx));
        self.schedule_search(String::new(), cx);
    }

    fn start(&mut self, fresh: bool, cx: &mut Context<Self>) {
        let options = TranscribeOptions {
            language: self.language.clone(),
        };
        let session = self.session;
        self.jobs
            .update(cx, |jobs, cx| jobs.transcribe(session, options, fresh, cx));
    }

    /// Continues with the options it was started with.
    fn resume(&mut self, cx: &mut Context<Self>) {
        let session = self.session;
        self.jobs.update(cx, |jobs, cx| {
            let options = jobs.options(session).cloned().unwrap_or_default();
            jobs.transcribe(session, options, false, cx);
        });
    }

    fn cancel(&mut self, cx: &mut Context<Self>) {
        let session = self.session;
        self.jobs.update(cx, |jobs, cx| jobs.cancel(session, cx));
    }

    // ----- rendering ------------------------------------------------------

    fn render_languages(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let items = LANGUAGES
            .iter()
            .map(|(label, code)| {
                let code = code.map(str::to_string);
                ui::Segment::new(
                    *label,
                    self.language == code,
                    cx.listener(move |this, _, _, cx| {
                        this.language = code.clone();
                        cx.notify();
                    }),
                )
            })
            .collect();
        ui::segmented("lang", items)
    }

    fn render_status(&self, cx: &mut Context<Self>) -> AnyElement {
        let jobs = self.jobs.read(cx);
        let state = jobs.state(self.session).cloned();
        let start_error = jobs.start_error.clone();
        let model = jobs.model_status();

        if let Some(e) = start_error {
            return ui::callout(Tone::Danger, e).into_any_element();
        }

        let background = "Sigue en segundo plano: puedes minimizar Inkora, abrir otra sesión \
                          o pausar el video.";
        match state {
            Some(JobState::Queued) => v_flex()
                .gap_2()
                .child(
                    h_flex()
                        .gap_2()
                        .items_center()
                        .child(ui::icon(IconName::LoaderCircle, ui::accent()))
                        .child(
                            div()
                                .flex_1()
                                .text_sm()
                                .font_weight(FontWeight::MEDIUM)
                                .child("En cola para transcribir…"),
                        )
                        .child(
                            Button::new("cancel-job")
                                .small()
                                .outline()
                                .label("Cancelar")
                                .on_click(cx.listener(|this, _, _, cx| this.cancel(cx))),
                        ),
                )
                .child(ui::help(background))
                .into_any_element(),
            Some(JobState::Running { step, fraction }) => v_flex()
                .gap_2()
                .child(
                    h_flex()
                        .gap_2()
                        .items_center()
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .text_sm()
                                .font_weight(FontWeight::MEDIUM)
                                .child(describe_step(&step)),
                        )
                        .child(
                            div()
                                .text_sm()
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(ui::accent())
                                .child(format!("{:.0} %", fraction * 100.0)),
                        )
                        .child(
                            Button::new("cancel-job")
                                .small()
                                .outline()
                                .label("Detener")
                                .tooltip("Lo ya transcrito se conserva")
                                .on_click(cx.listener(|this, _, _, cx| this.cancel(cx))),
                        ),
                )
                .child(Progress::new("job-progress").value(fraction * 100.0))
                .child(ui::help(background))
                .into_any_element(),
            Some(JobState::Cancelled { fraction }) => v_flex()
                .gap_2()
                .child(ui::callout(
                    Tone::Neutral,
                    format!(
                        "Transcripción detenida al {:.0} %. Al reanudarla sigue donde quedó.",
                        fraction * 100.0
                    ),
                ))
                .child(
                    h_flex().child(div().flex_1()).child(
                        Button::new("resume-job")
                            .small()
                            .primary()
                            .label("Reanudar")
                            .on_click(cx.listener(|this, _, _, cx| this.resume(cx))),
                    ),
                )
                .into_any_element(),
            Some(JobState::Failed(error)) => v_flex()
                .gap_2()
                .child(ui::callout(
                    Tone::Danger,
                    format!("No se pudo transcribir: {error}"),
                ))
                .child(ui::field(
                    "Idioma del audio",
                    h_flex()
                        .gap_2()
                        .items_center()
                        .child(self.render_languages(cx))
                        .child(div().flex_1())
                        .child(
                            Button::new("retry-job")
                                .small()
                                .primary()
                                .label("Reintentar")
                                .on_click(cx.listener(|this, _, _, cx| this.start(false, cx))),
                        ),
                    None,
                ))
                .into_any_element(),
            Some(JobState::Done) if self.has_transcript() => h_flex()
                .gap_2()
                .items_center()
                .child(
                    h_flex()
                        .flex_1()
                        .gap_1p5()
                        .items_center()
                        .child(ui::icon(IconName::CircleCheck, Tone::Success.colors().0))
                        .child(div().text_sm().font_weight(FontWeight::MEDIUM).child(
                            match self.segments.len() {
                                1 => "Transcrita · 1 línea".to_string(),
                                n => format!("Transcrita · {n} líneas"),
                            },
                        )),
                )
                .child(
                    Button::new("redo-job")
                        .small()
                        .outline()
                        .icon(IconName::RefreshCw)
                        .label("Rehacer")
                        .tooltip("Transcribir de nuevo desde el principio, con el idioma elegido")
                        .on_click(cx.listener(|this, _, _, cx| this.start(true, cx))),
                )
                .into_any_element(),
            // Never transcribed (or done without any speech).
            _ => {
                let mut model_line = format!("Modelo {} ({})", model.label, model.backend);
                if !model.installed {
                    model_line.push_str(&format!(
                        " · se descarga una vez, {} MB",
                        model.size_bytes / 1_000_000
                    ));
                }
                let done_empty = matches!(state, Some(JobState::Done));
                v_flex()
                    .gap_3()
                    .when(done_empty, |el| {
                        el.child(ui::callout(Tone::Warning, "No se detectó voz en el audio."))
                    })
                    .child(
                        v_flex()
                            .gap_1()
                            .child(
                                div()
                                    .text_base()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .child("Transcribe el audio"),
                            )
                            .child(div().text_sm().text_color(ui::text_soft()).child(
                                "Se hace en este equipo: nada sale de él. Luego puedes buscar \
                                 en lo dicho y la IA lo usa para el análisis.",
                            )),
                    )
                    .child(ui::field(
                        "Idioma del audio",
                        self.render_languages(cx),
                        Some(model_line),
                    ))
                    .child(
                        h_flex().child(div().flex_1()).child(
                            Button::new("start-job")
                                .primary()
                                .icon(IconName::Play)
                                .label("Transcribir")
                                .on_click(
                                    cx.listener(move |this, _, _, cx| this.start(done_empty, cx)),
                                ),
                        ),
                    )
                    .into_any_element()
            }
        }
    }

    fn render_segment(
        &mut self,
        ix: usize,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let Some(seg) = self.segments.get(ix) else {
            return div().into_any_element();
        };
        let current = self.current == Some(ix);
        let t = seg.start;
        // Doubtful lines are dimmed so they get a second look.
        let doubtful = seg.confidence.is_some_and(|c| c < 0.5);
        let row = h_flex()
            .id(("seg", ix))
            .w_full()
            .gap_3()
            .px_2()
            .py_1p5()
            .items_start()
            .cursor_pointer()
            .rounded_md()
            .when(current, |el| el.bg(ui::accent_soft()))
            .when(!current, |el| el.hover(|s| s.bg(ui::sunken())))
            .on_click(cx.listener(move |_, _, _, cx| cx.emit(TranscriptEvent::Seek(t))))
            .child(
                div()
                    .flex_none()
                    .w(px(44.))
                    .pt(px(1.))
                    .text_xs()
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(if current {
                        ui::accent()
                    } else {
                        ui::text_faint()
                    })
                    .child(t.to_string()),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .text_sm()
                    .when(current, |el| el.text_color(ui::accent_strong()))
                    .when(doubtful && !current, |el| el.text_color(ui::text_faint()))
                    .child(seg.text.clone()),
            );
        div().w_full().px_2().child(row).into_any_element()
    }

    fn render_hits(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let mark = HighlightStyle {
            font_weight: Some(FontWeight::BOLD),
            background_color: Some(gpui_kit::rgb(0xfde68a).into()),
            ..Default::default()
        };
        let rows = self.hits.iter().enumerate().map(|(i, hit)| {
            let t = hit.t;
            let (text, ranges) = parse_snippet(&hit.snippet);
            let source = match hit.source {
                SearchSource::Transcript => ("Dicho", Tone::Neutral),
                SearchSource::Note => ("Nota", Tone::Warning),
                SearchSource::Screen => ("Pantalla", Tone::Accent),
            };
            let row = v_flex()
                .id(("hit", i))
                .w_full()
                .gap_1()
                .px_2()
                .py_1p5()
                .rounded_md()
                .cursor_pointer()
                .hover(|s| s.bg(ui::sunken()))
                .on_click(cx.listener(move |_, _, _, cx| cx.emit(TranscriptEvent::Seek(t))))
                .child(
                    h_flex()
                        .gap_2()
                        .items_center()
                        .child(ui::tag(source.0, source.1))
                        .child(ui::help(t.to_string())),
                )
                .child(div().text_sm().child(
                    StyledText::new(text).with_highlights(ranges.into_iter().map(|r| (r, mark))),
                ));
            div().w_full().px_2().child(row)
        });
        let count = match self.hits.len() {
            0 => "Sin resultados".to_string(),
            1 => "1 resultado".to_string(),
            n if n >= SEARCH_LIMIT => format!("Más de {SEARCH_LIMIT} resultados"),
            n => format!("{n} resultados"),
        };
        v_flex()
            .id("hits")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .py_1()
            .child(
                h_flex()
                    .px_4()
                    .py_1()
                    .items_center()
                    .child(div().flex_1().child(ui::label(count)))
                    .child(
                        Button::new("clear-search")
                            .xsmall()
                            .ghost()
                            .label("Limpiar")
                            .on_click(
                                cx.listener(|this, _, window, cx| this.clear_search(window, cx)),
                            ),
                    ),
            )
            .children(rows)
    }
}

/// Splits an FTS snippet into plain text and the byte ranges of its matches.
fn parse_snippet(snippet: &str) -> (String, Vec<Range<usize>>) {
    let mut text = String::with_capacity(snippet.len());
    let mut ranges = Vec::new();
    let mut open = None;
    for c in snippet.chars() {
        match c {
            MATCH_START => open = Some(text.len()),
            MATCH_END => {
                if let Some(start) = open.take()
                    && start < text.len()
                {
                    ranges.push(start..text.len());
                }
            }
            c => text.push(c),
        }
    }
    (text, ranges)
}

impl Render for TranscriptPanel {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let status = self.render_status(cx);
        let searching = !self.query.is_empty();
        let body = if searching {
            self.render_hits(cx).into_any_element()
        } else if self.segments.is_empty() {
            div().flex_1().into_any_element()
        } else {
            list(self.list.clone(), cx.processor(Self::render_segment))
                .flex_1()
                .min_h_0()
                .py_1()
                .into_any_element()
        };
        let follow = self.follow;
        let has_segments = !self.segments.is_empty();
        v_flex()
            .size_full()
            .child(
                v_flex()
                    .gap_2()
                    .px_4()
                    .py_3()
                    .border_b_1()
                    .border_color(ui::line())
                    .child(status),
            )
            .when(has_segments, |el| {
                el.child(
                    h_flex()
                        .gap_3()
                        .items_center()
                        .px_4()
                        .py_2()
                        .child(
                            div().flex_1().min_w_0().child(
                                Input::new(&self.search)
                                    .small()
                                    .cleanable(true)
                                    .prefix(ui::icon(IconName::Search, ui::text_faint())),
                            ),
                        )
                        .when(!searching, |el| {
                            el.child(
                                Switch::new("follow")
                                    .small()
                                    .label("Seguir el video")
                                    .checked(follow)
                                    .tooltip(
                                        "La lista acompaña al video y marca la línea que suena",
                                    )
                                    .on_click(cx.listener(|this, checked: &bool, _, cx| {
                                        this.follow = *checked;
                                        if let (true, Some(i)) = (this.follow, this.current) {
                                            this.reveal(i);
                                        }
                                        cx.notify();
                                    })),
                            )
                        }),
                )
            })
            .children(
                self.error
                    .clone()
                    .map(|e| div().px_4().child(ui::callout(Tone::Danger, e))),
            )
            .child(body)
    }
}

#[cfg(test)]
mod tests {
    use super::parse_snippet;
    use inkora_store::{MATCH_END, MATCH_START};

    #[test]
    fn snippet_marks_become_ranges() {
        let s = format!("…el {MATCH_START}tormentó{MATCH_END} de {MATCH_START}ayer{MATCH_END}");
        let (text, ranges) = parse_snippet(&s);
        assert_eq!(text, "…el tormentó de ayer");
        let words: Vec<&str> = ranges.iter().map(|r| &text[r.clone()]).collect();
        assert_eq!(words, ["tormentó", "ayer"]);
    }
}
