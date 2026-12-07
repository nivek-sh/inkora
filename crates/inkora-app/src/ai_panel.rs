//! The session's AI side: the analysis status and controls, the plan made
//! from the instructions (to confirm), and the outputs (summary, guide,
//! custom documents) with their screenshots, links to the instant and
//! export.

use std::path::{Path, PathBuf};

use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::progress::Progress;
use gpui_kit::component::{Disableable, IconName, Sizable, h_flex, v_flex};
use gpui_kit::prelude::*;
use gpui_kit::{
    AnyElement, Context, Entity, EventEmitter, FontStyle, FontWeight, HighlightStyle, Hsla,
    IntoElement, Render, ScrollHandle, SharedString, StyledText, Subscription, Window, div, img,
    px,
};
use inkora_core::{
    Block, BriefPlan, Document, Guide, MediaTime, OutputKind, SessionId, SessionMap, Summary,
    TimeMarks, Timestamp,
};
use inkora_export::{ExportContext, GAP_TEXT};
use inkora_store::OutputRow;

use crate::SharedStore;
use crate::jobs::{JobState, Jobs, JobsEvent, describe_step};
use crate::session_view::SIDE_W;
use crate::ui::{self, Tone};

/// Screenshot width: the side panel minus its padding (16 px a side) and border.
const IMAGE_W: f32 = SIDE_W - 35.;

pub enum AiPanelEvent {
    Seek(MediaTime),
    OpenSettings,
}

#[derive(Clone, Copy)]
enum Format {
    Markdown,
    Html,
    Docx,
}

impl Format {
    fn extension(self) -> &'static str {
        match self {
            Self::Markdown => "md",
            Self::Html => "html",
            Self::Docx => "docx",
        }
    }
}

/// An output ready to show.
struct Shown {
    row: OutputRow,
    label: String,
    doc: Document,
}

pub struct AiPanel {
    store: SharedStore,
    jobs: Entity<Jobs>,
    session: SessionId,
    session_dir: PathBuf,
    /// Where exports are offered by default: the video's folder.
    export_dir: PathBuf,
    outputs: Vec<Shown>,
    /// (kind, title) of the output on screen; kept across new versions.
    selected: Option<(OutputKind, String)>,
    /// Plan for the current instructions, if one was made.
    plan: Option<BriefPlan>,
    /// Each distinct provider · model doing a task.
    who: Vec<String>,
    status: Option<SharedString>,
    exported: Option<PathBuf>,
    error: Option<SharedString>,
    scroll: ScrollHandle,
    _subscriptions: Vec<Subscription>,
}

impl EventEmitter<AiPanelEvent> for AiPanel {}

impl AiPanel {
    pub fn new(
        store: SharedStore,
        jobs: Entity<Jobs>,
        session: SessionId,
        media: &Path,
        cx: &mut Context<Self>,
    ) -> Self {
        let session_dir = jobs.read(cx).session_dir(session);
        let subscriptions = vec![
            cx.subscribe(&jobs, |this, _, event: &JobsEvent, cx| match event {
                JobsEvent::OutputsUpdated(id) if *id == this.session => this.reload(cx),
                _ => {}
            }),
            cx.observe(&jobs, |_, _, cx| cx.notify()),
        ];
        let mut panel = Self {
            store,
            jobs,
            session,
            session_dir,
            export_dir: media.parent().map(Path::to_path_buf).unwrap_or_default(),
            outputs: Vec::new(),
            selected: None,
            plan: None,
            who: Vec::new(),
            status: None,
            exported: None,
            error: None,
            scroll: ScrollHandle::new(),
            _subscriptions: subscriptions,
        };
        panel.reload(cx);
        panel
    }

    pub fn has_outputs(&self) -> bool {
        !self.outputs.is_empty()
    }

    /// Reads the outputs, the plan and the provider again.
    pub fn reload(&mut self, cx: &mut Context<Self>) {
        let store = self.store.borrow();
        self.error = None;
        let settings = inkora_pipeline::load_ai_settings(&store);
        match store.current_outputs(self.session) {
            Ok(rows) => {
                self.outputs = rows
                    .into_iter()
                    .filter_map(|r| shown(r, settings.times))
                    .collect()
            }
            Err(e) => self.error = Some(format!("No se pudieron leer los resultados: {e}").into()),
        }
        self.plan = store
            .brief(self.session)
            .ok()
            .flatten()
            .and_then(|b| store.brief_plan(b.id).ok().flatten())
            .and_then(|json| serde_json::from_str(&json).ok());
        // Who does the work, in a few words: one name, or each distinct one.
        let mut who: Vec<String> = Vec::new();
        for task in inkora_ai::AiTask::ALL {
            if let Some(p) = settings.for_task(task) {
                let name = match &p.model {
                    Some(m) => format!("{} · {m}", p.name),
                    None => p.name.clone(),
                };
                if !who.contains(&name) {
                    who.push(name);
                }
            }
        }
        self.who = who;
        drop(store);

        let still_there = self.selected.as_ref().is_some_and(|(kind, title)| {
            self.outputs
                .iter()
                .any(|o| o.row.kind == *kind && same_title(&o.row, *kind, title))
        });
        if !still_there {
            // The guide is what most sessions are for; then the summary.
            let pick = [OutputKind::Guide, OutputKind::Summary, OutputKind::Custom]
                .iter()
                .find_map(|k| self.outputs.iter().find(|o| o.row.kind == *k))
                .or(self.outputs.first());
            self.selected = pick.map(|o| (o.row.kind, o.row.title.clone()));
        }
        cx.notify();
    }

    fn current(&self) -> Option<&Shown> {
        let (kind, title) = self.selected.as_ref()?;
        self.outputs
            .iter()
            .find(|o| o.row.kind == *kind && same_title(&o.row, *kind, title))
    }

    fn analyze(&mut self, fresh: bool, cx: &mut Context<Self>) {
        self.status = None;
        self.jobs
            .update(cx, |jobs, cx| jobs.analyze(self.session, fresh, cx));
    }

    fn stop(&mut self, cx: &mut Context<Self>) {
        let session = self.session;
        self.jobs.update(cx, |jobs, cx| {
            jobs.cancel_stage(session, inkora_core::JobStage::Analyze, cx)
        });
    }

    fn retry(&mut self, cx: &mut Context<Self>) {
        self.jobs.update(cx, |jobs, cx| jobs.retry_waiting(cx));
    }

    fn confirm(&mut self, cx: &mut Context<Self>) {
        let Some(plan) = self.plan.clone() else {
            return;
        };
        let session = self.session;
        let result = self
            .jobs
            .update(cx, |jobs, cx| jobs.confirm_plan(session, plan, cx));
        if let Err(e) = result {
            self.error = Some(format!("No se pudo confirmar: {e:#}").into());
        }
        self.reload(cx);
    }

    fn export(&mut self, format: Format, window: &mut Window, cx: &mut Context<Self>) {
        let Some(shown) = self.current() else {
            return;
        };
        let doc = shown.doc.clone();
        let name = format!("{}.{}", file_name(&doc.title), format.extension());
        let rx = cx.prompt_for_new_path(&self.export_dir, Some(&name));
        let session_id = self.session.to_string();
        let session_dir = self.session_dir.clone();
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(path))) = rx.await else {
                return;
            };
            this.update(cx, |this, cx| {
                this.status = Some("Exportando…".into());
                this.exported = None;
                cx.notify();
            })
            .ok();
            let out = path.clone();
            let result = cx
                .background_spawn(async move {
                    let ctx = ExportContext {
                        session_id: &session_id,
                        session_dir: &session_dir,
                    };
                    match format {
                        Format::Markdown => inkora_export::export_markdown(&doc, &ctx, &out),
                        Format::Html => inkora_export::export_html(&doc, &ctx, &out),
                        Format::Docx => inkora_export::export_docx(&doc, &ctx, &out),
                    }
                })
                .await;
            this.update(cx, |this, cx| {
                match result {
                    Ok(()) => {
                        this.status = Some(format!("Exportado: {}", path.display()).into());
                        if let Some(dir) = path.parent() {
                            this.export_dir = dir.to_path_buf();
                        }
                        this.exported = Some(path);
                    }
                    Err(e) => {
                        this.status = None;
                        this.error = Some(format!("No se pudo exportar: {e:#}").into());
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }
}

fn same_title(row: &OutputRow, kind: OutputKind, title: &str) -> bool {
    !matches!(kind, OutputKind::Custom | OutputKind::Literal) || row.title == title
}

/// An output row turned into a document to show, with the times the
/// settings ask for (the map keeps all: they are what it is for);
/// unreadable ones are left out.
fn shown(row: OutputRow, times: TimeMarks) -> Option<Shown> {
    let (label, doc) = match row.kind {
        OutputKind::Map => (
            "Mapa".to_string(),
            inkora_export::map_document(&row.title, &row.parse::<SessionMap>()?),
        ),
        OutputKind::Summary => (
            "Resumen".to_string(),
            inkora_export::summary_document(&row.parse::<Summary>()?),
        ),
        OutputKind::Guide => (
            "Guía".to_string(),
            inkora_export::guide_document(&row.parse::<Guide>()?),
        ),
        OutputKind::Custom | OutputKind::Literal => (row.title.clone(), row.parse::<Document>()?),
    };
    let doc = match row.kind {
        OutputKind::Map => doc.tidy(),
        _ => doc.tidy().with_times(times),
    };
    Some(Shown { row, label, doc })
}

/// Title as a file name: no characters Windows refuses.
fn file_name(title: &str) -> String {
    let name: String = title
        .chars()
        .map(|c| match c {
            '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*' => '-',
            c if c.is_control() => ' ',
            c => c,
        })
        .collect();
    let name = name.trim().trim_end_matches('.');
    if name.is_empty() {
        "Inkora".into()
    } else {
        name.chars().take(80).collect()
    }
}

/// "en 25 min", "en 3 h".
fn until_text(until: Timestamp) -> String {
    let mins = ((until.0 - Timestamp::now().0).max(0) + 59_999) / 60_000;
    if mins < 60 {
        format!("en {mins} min")
    } else {
        format!("en {} h {} min", mins / 60, mins % 60)
    }
}

/// `**bold**`, `*italic*` and `` `code` `` as styled text.
fn rich(text: &str, code_bg: Hsla) -> StyledText {
    let mut plain = String::new();
    let mut highlights = Vec::new();
    for span in inkora_export::spans(text) {
        let start = plain.len();
        plain.push_str(&span.text);
        if span.bold || span.italic || span.code {
            highlights.push((
                start..plain.len(),
                HighlightStyle {
                    font_weight: span.bold.then_some(FontWeight::BOLD),
                    font_style: span.italic.then_some(FontStyle::Italic),
                    background_color: span.code.then_some(code_bg),
                    ..Default::default()
                },
            ));
        }
    }
    StyledText::new(plain).with_highlights(highlights)
}

impl AiPanel {
    fn chip(&self, id: usize, t: MediaTime, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        ui::time_chip(
            ("t", id),
            t,
            cx.listener(move |_, _, _, cx| cx.emit(AiPanelEvent::Seek(t))),
        )
    }

    fn button(
        id: &'static str,
        label: &'static str,
        primary: bool,
        cx: &mut Context<Self>,
        f: impl Fn(&mut Self, &mut Context<Self>) + 'static,
    ) -> Button {
        let b = Button::new(id).small().label(label);
        let b = if primary { b.primary() } else { b.outline() };
        b.on_click(cx.listener(move |this, _, _, cx| f(this, cx)))
    }

    fn settings_button(cx: &mut Context<Self>) -> Button {
        Button::new("ai-settings")
            .small()
            .outline()
            .icon(IconName::Settings)
            .label("Modelos")
            .tooltip("Qué proveedor y modelo hace cada tarea")
            .on_click(cx.listener(|_, _, _, cx| cx.emit(AiPanelEvent::OpenSettings)))
    }

    /// Who does the work, as tags.
    fn who(&self) -> impl IntoElement + use<> {
        h_flex()
            .flex_wrap()
            .gap_1()
            .items_center()
            .child(ui::help("Con"))
            .children(self.who.iter().map(|w| ui::tag(w.clone(), Tone::Neutral)))
    }

    fn render_status(&self, cx: &mut Context<Self>) -> AnyElement {
        let jobs = self.jobs.read(cx);
        let state = jobs.analysis(self.session).cloned();
        let transcribing = jobs.state(self.session).is_some_and(JobState::is_active);
        let start_error = jobs.start_error.clone();
        let actions = || h_flex().gap_2().items_center().child(div().flex_1());

        if let Some(e) = start_error {
            return ui::callout(Tone::Danger, e).into_any_element();
        }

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
                                .child(if transcribing {
                                    "Esperando a que termine la transcripción…"
                                } else {
                                    "En cola para analizar…"
                                }),
                        )
                        .child(Self::button("ai-stop", "Detener", false, cx, |this, cx| {
                            this.stop(cx)
                        })),
                )
                .child(self.who())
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
                        .child(Self::button("ai-stop", "Detener", false, cx, |this, cx| {
                            this.stop(cx)
                        })),
                )
                .child(Progress::new("ai-progress").value(fraction * 100.0))
                .child(self.who())
                .child(ui::help(
                    "Sigue en segundo plano aunque cambies de sesión; lo ya hecho se conserva.",
                ))
                .into_any_element(),
            Some(JobState::Paused { until, reason }) => v_flex()
                .gap_2()
                .child(ui::callout(
                    Tone::Neutral,
                    format!("En pausa: {reason}. Sigue sola {}.", until_text(until)),
                ))
                .child(
                    actions()
                        .child(Self::button("ai-stop", "Detener", false, cx, |this, cx| {
                            this.stop(cx)
                        }))
                        .child(Self::button(
                            "ai-retry",
                            "Reintentar ahora",
                            true,
                            cx,
                            |this, cx| this.retry(cx),
                        )),
                )
                .into_any_element(),
            Some(JobState::Waiting(_)) if self.plan.as_ref().is_some_and(|p| !p.confirmed) => {
                div().into_any_element()
            }
            Some(JobState::Waiting(reason)) => v_flex()
                .gap_2()
                .child(ui::callout(Tone::Warning, reason))
                .child(
                    actions()
                        .child(Self::settings_button(cx))
                        .child(Self::button(
                            "ai-retry",
                            "Reintentar",
                            true,
                            cx,
                            |this, cx| this.retry(cx),
                        )),
                )
                .into_any_element(),
            Some(JobState::Failed(error)) => v_flex()
                .gap_2()
                .child(ui::callout(
                    Tone::Danger,
                    format!("No se pudo analizar: {error}"),
                ))
                .child(
                    actions()
                        .child(Self::settings_button(cx))
                        .child(Self::button(
                            "ai-retry",
                            "Reintentar",
                            true,
                            cx,
                            |this, cx| this.analyze(false, cx),
                        )),
                )
                .into_any_element(),
            Some(JobState::Cancelled { .. }) => v_flex()
                .gap_2()
                .child(ui::callout(
                    Tone::Neutral,
                    "Análisis detenido. Al reanudarlo sigue donde quedó.",
                ))
                .child(actions().child(Self::button(
                    "ai-resume",
                    "Reanudar",
                    true,
                    cx,
                    |this, cx| this.analyze(false, cx),
                )))
                .into_any_element(),
            Some(JobState::Done) if self.has_outputs() => h_flex()
                .gap_2()
                .items_center()
                .child(
                    h_flex()
                        .flex_1()
                        .gap_1p5()
                        .items_center()
                        .child(ui::icon(
                            IconName::CircleCheck,
                            ui::Tone::Success.colors().0,
                        ))
                        .child(
                            div()
                                .text_sm()
                                .font_weight(FontWeight::MEDIUM)
                                .child("Análisis listo"),
                        ),
                )
                .child(Self::settings_button(cx))
                .child(
                    Button::new("ai-redo")
                        .small()
                        .outline()
                        .icon(IconName::RefreshCw)
                        .label("Rehacer")
                        .tooltip("Vuelve a analizar con las instrucciones y los modelos actuales")
                        .on_click(cx.listener(|this, _, _, cx| this.analyze(true, cx))),
                )
                .into_any_element(),
            // Never analyzed.
            _ => v_flex()
                .gap_3()
                .child(
                    v_flex()
                        .gap_1()
                        .child(
                            div()
                                .text_base()
                                .font_weight(FontWeight::SEMIBOLD)
                                .child("Analiza el video con IA"),
                        )
                        .child(div().text_sm().text_color(ui::text_soft()).child(
                            "Marca capítulos y momentos clave, mira la pantalla en cada cambio y \
                             escribe un resumen y una guía paso a paso con capturas, siguiendo \
                             tus instrucciones si las escribiste.",
                        )),
                )
                .child(if self.who.is_empty() {
                    ui::callout(
                        Tone::Warning,
                        "Elige primero un proveedor de IA en «Modelos».",
                    )
                    .into_any_element()
                } else {
                    self.who().into_any_element()
                })
                .child(
                    h_flex()
                        .gap_2()
                        .child(Self::settings_button(cx))
                        .child(div().flex_1())
                        .child(
                            Button::new("ai-start")
                                .primary()
                                .icon(IconName::Play)
                                .label("Analizar")
                                .disabled(self.who.is_empty())
                                .on_click(cx.listener(|this, _, _, cx| this.analyze(false, cx))),
                        ),
                )
                .into_any_element(),
        }
    }

    fn render_plan(&self) -> AnyElement {
        let Some(plan) = &self.plan else {
            return div().into_any_element();
        };
        let heading = |s: &str| div().mt_1().child(ui::label(s.to_string()));
        let bullets = |items: &[String]| {
            v_flex().gap_1().children(items.iter().map(|i| {
                h_flex()
                    .gap_2()
                    .items_start()
                    .child(div().text_sm().text_color(ui::accent()).child("•"))
                    .child(div().flex_1().min_w_0().text_sm().child(i.clone()))
            }))
        };
        let outputs: Vec<String> = plan
            .outputs
            .iter()
            .map(|o| {
                let kind = match o.kind {
                    OutputKind::Literal => " (texto literal de la pantalla)",
                    _ => "",
                };
                let range = match (o.start, o.end) {
                    (Some(s), Some(e)) => format!(" · {s}–{e}"),
                    (Some(s), None) => format!(" · desde {s}"),
                    (None, Some(e)) => format!(" · hasta {e}"),
                    _ => String::new(),
                };
                format!("{}{kind}{range}: {}", o.title, o.instructions)
            })
            .collect();

        ui::card()
            .p_3()
            .gap_2()
            .border_color(ui::accent_line())
            .child(
                h_flex()
                    .gap_2()
                    .items_center()
                    .child(ui::icon(IconName::Bot, ui::accent()))
                    .child(
                        div()
                            .flex_1()
                            .text_sm()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child("Así entendí tus instrucciones"),
                    )
                    .child(ui::tag("Por confirmar", Tone::Warning)),
            )
            .child(div().text_sm().child(plan.understanding.clone()))
            .when(!plan.focus.is_empty(), |el| {
                el.child(heading("En qué me fijo"))
                    .child(bullets(&plan.focus))
            })
            .when(!plan.ignore.is_empty(), |el| {
                el.child(heading("Qué dejo fuera"))
                    .child(bullets(&plan.ignore))
            })
            .when(!outputs.is_empty(), |el| {
                el.child(heading("Además preparo")).child(bullets(&outputs))
            })
            .when(!plan.questions.is_empty(), |el| {
                el.child(heading("Dudas")).child(bullets(&plan.questions))
            })
            .into_any_element()
    }

    /// The analysis stops until the plan is confirmed: what to do, always
    /// in sight under the plan.
    fn render_plan_bar(&self, cx: &mut Context<Self>) -> AnyElement {
        v_flex()
            .gap_2()
            .px_4()
            .py_3()
            .border_t_1()
            .border_color(ui::line())
            .bg(ui::accent_soft())
            .child(
                h_flex()
                    .gap_2()
                    .items_center()
                    .child(ui::icon(IconName::Info, ui::accent()))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_sm()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child("Revisa el plan y confírmalo para seguir"),
                    ),
            )
            .child(ui::help(
                "Si algo no es así, corrige tus instrucciones arriba y pulsa «Guardar»: la IA rehace el plan.",
            ))
            .child(
                h_flex()
                    .gap_2()
                    .child(div().flex_1())
                    .child(Self::button("ai-stop", "Detener", false, cx, |this, cx| {
                        this.stop(cx)
                    }))
                    .child(
                        Self::button("ai-confirm", "Confirmar y seguir", true, cx, |this, cx| {
                            this.confirm(cx)
                        })
                        .icon(IconName::Check),
                    ),
            )
            .into_any_element()
    }

    /// The plan waits for the user's confirmation.
    fn plan_pending(&self, cx: &gpui_kit::App) -> bool {
        matches!(
            self.jobs.read(cx).analysis(self.session),
            Some(JobState::Waiting(_))
        ) && self.plan.as_ref().is_some_and(|p| !p.confirmed)
    }

    fn render_selector(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let selected = self.selected.clone();
        let items = self
            .outputs
            .iter()
            .map(|o| {
                let key = (o.row.kind, o.row.title.clone());
                let is = selected
                    .as_ref()
                    .is_some_and(|(k, t)| *k == key.0 && same_title(&o.row, *k, t));
                ui::Segment::new(
                    o.label.clone(),
                    is,
                    cx.listener(move |this, _, _, cx| {
                        this.selected = Some(key.clone());
                        this.scroll.scroll_to_item(0);
                        cx.notify();
                    }),
                )
            })
            .collect();
        let export =
            |id: &'static str, label: &'static str, format: Format| {
                Button::new(id).xsmall().outline().label(label).on_click(
                    cx.listener(move |this, _, window, cx| this.export(format, window, cx)),
                )
            };
        // Outputs the instructions asked for can be made again on their own.
        let redo = self.selected_plan_index().map(|index| {
            let busy = self
                .jobs
                .read(cx)
                .analysis(self.session)
                .is_some_and(JobState::is_active);
            Button::new("redo-output")
                .xsmall()
                .ghost()
                .icon(IconName::RefreshCw)
                .label("Rehacer este")
                .tooltip("Vuelve a preparar solo este resultado; el resto del análisis se conserva")
                .disabled(busy)
                .on_click(cx.listener(move |this, _, _, cx| {
                    let session = this.session;
                    this.jobs
                        .update(cx, |jobs, cx| jobs.redo_output(session, index, cx));
                }))
        });
        v_flex()
            .gap_2()
            .px_4()
            .py_3()
            .border_b_1()
            .border_color(ui::line())
            .child(ui::label("RESULTADOS"))
            .child(ui::segmented("outputs", items))
            .child(
                h_flex()
                    .gap_1p5()
                    .items_center()
                    .child(ui::icon(IconName::ExternalLink, ui::text_faint()))
                    .child(ui::help("Exportar como"))
                    .child(export("export-docx", "Word", Format::Docx))
                    .child(export("export-html", "HTML", Format::Html))
                    .child(export("export-md", "Markdown", Format::Markdown))
                    .child(div().flex_1())
                    .children(redo),
            )
    }

    /// Position in the plan of the selected output, if the instructions
    /// asked for it.
    fn selected_plan_index(&self) -> Option<usize> {
        let (kind, title) = self.selected.as_ref()?;
        if !matches!(kind, OutputKind::Custom | OutputKind::Literal) {
            return None;
        }
        self.plan
            .as_ref()?
            .outputs
            .iter()
            .position(|o| o.kind == *kind && &o.title == title)
    }

    fn render_document(&self, doc: &Document, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let code_bg = ui::sunken();
        let muted = ui::text_faint();
        let mut chip_id = 0usize;
        let mut next_chip = || {
            chip_id += 1;
            chip_id
        };
        let mut out: Vec<AnyElement> = vec![
            div()
                .text_xl()
                .font_weight(FontWeight::SEMIBOLD)
                .child(doc.title.clone())
                .into_any_element(),
        ];
        for block in &doc.blocks {
            let el = match block {
                Block::Heading { level, text, t } => {
                    // Guide steps ("3. Title") get a round number.
                    let step = text
                        .split_once(". ")
                        .and_then(|(n, rest)| Some((n.parse::<usize>().ok()?, rest)));
                    let (number, title) = match step {
                        Some((n, rest)) => (Some(n), rest),
                        None => (None, text.as_str()),
                    };
                    h_flex()
                        .mt_3()
                        .gap_2()
                        .items_center()
                        .children(number.map(ui::step_number))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .font_weight(FontWeight::SEMIBOLD)
                                .map(|d| {
                                    if *level <= 2 {
                                        d.text_base()
                                    } else {
                                        d.text_sm()
                                    }
                                })
                                .child(rich(title, code_bg)),
                        )
                        .children(t.map(|t| self.chip(next_chip(), t, cx)))
                        .into_any_element()
                }
                Block::Paragraph { text, t } => h_flex()
                    .gap_2()
                    .items_start()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_sm()
                            .line_height(px(21.))
                            .child(rich(text, code_bg)),
                    )
                    .children(t.map(|t| self.chip(next_chip(), t, cx)))
                    .into_any_element(),
                Block::List { items, ordered } => v_flex()
                    .gap_2()
                    .children(items.iter().enumerate().map(|(i, item)| {
                        let mark = if *ordered {
                            format!("{}.", i + 1)
                        } else {
                            "•".into()
                        };
                        h_flex()
                            .gap_2()
                            .items_start()
                            .child(
                                div()
                                    .flex_none()
                                    .min_w(px(14.))
                                    .text_sm()
                                    .text_color(muted)
                                    .child(mark),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .text_sm()
                                    .child(rich(&item.text, code_bg)),
                            )
                            .children(item.t.map(|t| self.chip(next_chip(), t, cx)))
                    }))
                    .into_any_element(),
                Block::Image { file, caption, t } => {
                    let id = next_chip();
                    let seek = *t;
                    v_flex()
                        .gap_1p5()
                        .child(
                            div()
                                .id(("shot", id))
                                .w_full()
                                .rounded_lg()
                                .overflow_hidden()
                                .border_1()
                                .border_color(ui::line())
                                .when(seek.is_some(), |d| {
                                    d.cursor_pointer().hover(|s| s.border_color(ui::accent()))
                                })
                                .on_click(cx.listener(move |_, _, _, cx| {
                                    if let Some(t) = seek {
                                        cx.emit(AiPanelEvent::Seek(t));
                                    }
                                }))
                                .child(img(self.session_dir.join(file)).w(px(IMAGE_W))),
                        )
                        .child(
                            h_flex()
                                .gap_2()
                                .items_center()
                                .child(div().flex_1().min_w_0().child(ui::help(caption.clone())))
                                .children(t.map(|t| self.chip(next_chip(), t, cx))),
                        )
                        .into_any_element()
                }
                Block::Gap { t } => h_flex()
                    .gap_2()
                    .child(
                        div()
                            .flex_1()
                            .text_sm()
                            .italic()
                            .text_color(muted)
                            .child(GAP_TEXT),
                    )
                    .children(t.map(|t| self.chip(next_chip(), t, cx)))
                    .into_any_element(),
                Block::Table { rows, t } => {
                    let width = rows.iter().map(Vec::len).max().unwrap_or(0);
                    v_flex()
                        .gap_1()
                        .child(
                            v_flex()
                                .w_full()
                                .rounded_md()
                                .overflow_hidden()
                                .border_1()
                                .border_color(ui::line())
                                .children(rows.iter().enumerate().map(|(i, row)| {
                                    h_flex()
                                        .w_full()
                                        .items_start()
                                        .when(i > 0, |r| r.border_t_1().border_color(ui::line()))
                                        .when(i == 0, |r| r.bg(ui::sunken()))
                                        .children((0..width).map(|c| {
                                            div()
                                                .flex_1()
                                                .min_w_0()
                                                .px_1p5()
                                                .py_1()
                                                .text_xs()
                                                .when(c > 0, |d| {
                                                    d.border_l_1().border_color(ui::line())
                                                })
                                                .when(i == 0, |d| {
                                                    d.font_weight(FontWeight::SEMIBOLD)
                                                })
                                                .child(rich(
                                                    row.get(c).map_or("", String::as_str),
                                                    code_bg,
                                                ))
                                        }))
                                })),
                        )
                        .children(t.map(|t| {
                            h_flex()
                                .child(div().flex_1())
                                .child(self.chip(next_chip(), t, cx))
                        }))
                        .into_any_element()
                }
                Block::Code { language, text } => v_flex()
                    .w_full()
                    .rounded_md()
                    .border_1()
                    .border_color(ui::line())
                    .bg(ui::sunken())
                    .px_3()
                    .py_2()
                    .gap_0p5()
                    .children(language.as_ref().map(|l| {
                        div()
                            .text_xs()
                            .text_color(muted)
                            .child(SharedString::from(l.clone()))
                    }))
                    .children(text.lines().map(|line| {
                        div()
                            .font_family("Consolas")
                            .text_xs()
                            .whitespace_nowrap()
                            .child(SharedString::from(if line.is_empty() {
                                " ".to_string()
                            } else {
                                line.replace('\t', "    ")
                            }))
                    }))
                    .into_any_element(),
            };
            out.push(el);
        }
        out
    }
}

impl Render for AiPanel {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // A long plan scrolls; its buttons stay at the bottom.
        if self.plan_pending(cx) {
            return v_flex()
                .size_full()
                .min_h_0()
                .child(
                    v_flex()
                        .id("ai-plan")
                        .flex_1()
                        .min_h_0()
                        .overflow_y_scroll()
                        .px_4()
                        .py_3()
                        .gap_2()
                        .children(self.error.clone().map(|e| ui::callout(Tone::Danger, e)))
                        .child(self.render_plan()),
                )
                .child(self.render_plan_bar(cx));
        }
        let status = self.render_status(cx);
        let selector = self.has_outputs().then(|| self.render_selector(cx));
        let body = self
            .current()
            .map(|s| s.doc.clone())
            .map(|doc| self.render_document(&doc, cx));
        let exported = self.exported.clone();

        v_flex()
            .size_full()
            .min_h_0()
            .child(
                v_flex()
                    .gap_2()
                    .px_4()
                    .py_3()
                    .border_b_1()
                    .border_color(ui::line())
                    .child(status)
                    .children(self.error.clone().map(|e| ui::callout(Tone::Danger, e)))
                    .children(self.status.clone().map(|s| {
                        let tone = if exported.is_some() {
                            Tone::Success
                        } else {
                            Tone::Neutral
                        };
                        ui::callout(
                            tone,
                            h_flex()
                                .gap_2()
                                .items_center()
                                .child(div().flex_1().min_w_0().child(s))
                                .children(exported.map(|path| {
                                    Button::new("open-export")
                                        .xsmall()
                                        .outline()
                                        .label("Abrir")
                                        .on_click(move |_, _, cx| cx.open_with_system(&path))
                                })),
                        )
                    })),
            )
            .children(selector)
            .child(
                v_flex()
                    .id("ai-document")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .track_scroll(&self.scroll)
                    .gap_2()
                    .px_4()
                    .py_4()
                    .children(body.into_iter().flatten()),
            )
    }
}
