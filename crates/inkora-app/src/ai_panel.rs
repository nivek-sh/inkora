//! The session's AI side: the analysis status and controls, the plan made
//! from the instructions (to confirm), and the outputs (summary, guide,
//! custom documents) with their screenshots, links to the instant and
//! export.

use std::path::{Path, PathBuf};

use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::progress::Progress;
use gpui_kit::component::{ActiveTheme, Disableable, Selectable, Sizable, h_flex, v_flex};
use gpui_kit::prelude::*;
use gpui_kit::{
    AnyElement, Context, Entity, EventEmitter, FontStyle, FontWeight, HighlightStyle, Hsla,
    IntoElement, Render, ScrollHandle, SharedString, StyledText, Subscription, Window, div, img,
    px,
};
use inkora_core::{
    Block, BriefPlan, Document, Guide, MediaTime, OutputKind, SessionId, SessionMap, Summary,
    Timestamp,
};
use inkora_export::{ExportContext, GAP_TEXT};
use inkora_store::OutputRow;

use crate::SharedStore;
use crate::jobs::{JobState, Jobs, JobsEvent, describe_step};

/// Screenshot width: the side panel (380 px) minus padding and border.
const IMAGE_W: f32 = 354.;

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
    provider: Option<String>,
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
            provider: None,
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
        match store.current_outputs(self.session) {
            Ok(rows) => self.outputs = rows.into_iter().filter_map(shown).collect(),
            Err(e) => self.error = Some(format!("No se pudieron leer los resultados: {e}").into()),
        }
        self.plan = store
            .brief(self.session)
            .ok()
            .flatten()
            .and_then(|b| store.brief_plan(b.id).ok().flatten())
            .and_then(|json| serde_json::from_str(&json).ok());
        let settings = inkora_pipeline::load_ai_settings(&store);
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
        self.provider = (!who.is_empty()).then(|| who.join(" + "));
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

/// An output row turned into a document to show; unreadable ones are left out.
fn shown(row: OutputRow) -> Option<Shown> {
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
        let theme = cx.theme();
        let hover = theme.muted;
        div()
            .id(("t", id))
            .flex_none()
            .px_1()
            .rounded_sm()
            .text_xs()
            .text_color(theme.primary)
            .cursor_pointer()
            .hover(move |s| s.bg(hover))
            .child(t.to_string())
            .on_click(cx.listener(move |_, _, _, cx| cx.emit(AiPanelEvent::Seek(t))))
    }

    fn button(
        id: &'static str,
        label: &'static str,
        primary: bool,
        cx: &mut Context<Self>,
        f: impl Fn(&mut Self, &mut Context<Self>) + 'static,
    ) -> Button {
        let b = Button::new(id).small().label(label);
        let b = if primary { b.primary() } else { b.ghost() };
        b.on_click(cx.listener(move |this, _, _, cx| f(this, cx)))
    }

    fn render_status(&self, cx: &mut Context<Self>) -> AnyElement {
        let jobs = self.jobs.read(cx);
        let state = jobs.analysis(self.session).cloned();
        let transcribing = jobs.state(self.session).is_some_and(JobState::is_active);
        let start_error = jobs.start_error.clone();
        let theme = cx.theme();
        let (muted, danger, warning) = (theme.muted_foreground, theme.danger, theme.warning);
        let text = |s: String| div().flex_1().text_sm().child(s);
        let hint = move |s: String| div().text_xs().text_color(muted).child(s);

        if let Some(e) = start_error {
            return div()
                .text_sm()
                .text_color(danger)
                .child(e)
                .into_any_element();
        }
        let settings = Button::new("ai-settings")
            .small()
            .ghost()
            .label("Ajustes de IA")
            .on_click(cx.listener(|_, _, _, cx| cx.emit(AiPanelEvent::OpenSettings)));
        let provider = self
            .provider
            .clone()
            .unwrap_or_else(|| "ninguno elegido".into());

        match state {
            Some(JobState::Queued) => v_flex()
                .gap_2()
                .child(
                    h_flex()
                        .gap_2()
                        .items_center()
                        .child(text(if transcribing {
                            "Esperando a la transcripción para analizar…".into()
                        } else {
                            "En cola para analizar…".into()
                        }))
                        .child(Self::button("ai-stop", "Detener", false, cx, |this, cx| {
                            this.stop(cx)
                        })),
                )
                .into_any_element(),
            Some(JobState::Running { step, fraction }) => v_flex()
                .gap_2()
                .child(
                    h_flex()
                        .gap_2()
                        .items_center()
                        .child(text(describe_step(&step)))
                        .child(
                            div()
                                .text_sm()
                                .text_color(muted)
                                .child(format!("{:.0} %", fraction * 100.0)),
                        )
                        .child(Self::button("ai-stop", "Detener", false, cx, |this, cx| {
                            this.stop(cx)
                        })),
                )
                .child(Progress::new("ai-progress").value(fraction * 100.0))
                .child(hint(format!(
                    "Con {provider}. Sigue en segundo plano; lo ya hecho se conserva."
                )))
                .into_any_element(),
            Some(JobState::Paused { until, reason }) => v_flex()
                .gap_2()
                .child(text(format!(
                    "En pausa: {reason}. Sigue sola {}.",
                    until_text(until)
                )))
                .child(
                    h_flex()
                        .gap_2()
                        .child(div().flex_1())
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
                self.render_plan(cx)
            }
            Some(JobState::Waiting(reason)) => v_flex()
                .gap_2()
                .child(div().text_sm().text_color(warning).child(reason))
                .child(
                    h_flex()
                        .gap_2()
                        .child(div().flex_1())
                        .child(settings)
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
                .child(
                    div()
                        .text_sm()
                        .text_color(danger)
                        .child(format!("No se pudo analizar: {error}")),
                )
                .child(
                    h_flex()
                        .gap_2()
                        .child(div().flex_1())
                        .child(settings)
                        .child(Self::button(
                            "ai-retry",
                            "Reintentar",
                            true,
                            cx,
                            |this, cx| this.analyze(false, cx),
                        )),
                )
                .into_any_element(),
            Some(JobState::Cancelled { .. }) => h_flex()
                .gap_2()
                .items_center()
                .child(text("Análisis detenido.".into()))
                .child(Self::button(
                    "ai-resume",
                    "Reanudar",
                    true,
                    cx,
                    |this, cx| this.analyze(false, cx),
                ))
                .into_any_element(),
            Some(JobState::Done) if self.has_outputs() => h_flex()
                .gap_2()
                .items_center()
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .text_xs()
                        .text_color(muted)
                        .child(format!("Proveedor: {provider}")),
                )
                .child(settings)
                .child(
                    Self::button("ai-redo", "Volver a analizar", false, cx, |this, cx| {
                        this.analyze(true, cx)
                    })
                    .tooltip("Rehace todo con las instrucciones y el proveedor actuales"),
                )
                .into_any_element(),
            // Never analyzed.
            _ => v_flex()
                .gap_2()
                .child(div().text_sm().child(
                    "La IA marca capítulos y momentos clave, mira la pantalla en cada \
                     cambio y escribe un resumen y una guía paso a paso con capturas. \
                     Sigue tus instrucciones si las escribiste.",
                ))
                .child(
                    h_flex()
                        .gap_2()
                        .items_center()
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .text_xs()
                                .text_color(muted)
                                .child(format!("Proveedor: {provider}")),
                        )
                        .child(settings)
                        .child(
                            Self::button("ai-start", "Analizar", true, cx, |this, cx| {
                                this.analyze(false, cx)
                            })
                            .disabled(self.provider.is_none()),
                        ),
                )
                .into_any_element(),
        }
    }

    fn render_plan(&self, cx: &mut Context<Self>) -> AnyElement {
        let Some(plan) = &self.plan else {
            return div().into_any_element();
        };
        let theme = cx.theme();
        let muted = theme.muted_foreground;
        let heading = |s: &str| {
            div()
                .mt_1()
                .text_xs()
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(muted)
                .child(s.to_uppercase())
        };
        let bullets = |items: &[String]| {
            v_flex().gap_0p5().children(
                items
                    .iter()
                    .map(|i| div().text_sm().child(format!("• {i}"))),
            )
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

        v_flex()
            .gap_1()
            .p_3()
            .rounded_lg()
            .border_1()
            .border_color(theme.primary)
            .child(
                div()
                    .text_sm()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child("Así entendí tus instrucciones"),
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
            .child(
                div().mt_1().text_xs().text_color(muted).child(
                    "Si algo no es así, corrige las instrucciones y guárdalas: rehago el plan.",
                ),
            )
            .child(
                h_flex()
                    .mt_1()
                    .gap_2()
                    .child(div().flex_1())
                    .child(Self::button("ai-stop", "Detener", false, cx, |this, cx| {
                        this.stop(cx)
                    }))
                    .child(Self::button(
                        "ai-confirm",
                        "Confirmar y seguir",
                        true,
                        cx,
                        |this, cx| this.confirm(cx),
                    )),
            )
            .into_any_element()
    }

    fn render_selector(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let theme = cx.theme();
        let selected = self.selected.clone();
        let tabs = self.outputs.iter().enumerate().map(|(i, o)| {
            let key = (o.row.kind, o.row.title.clone());
            let is = selected
                .as_ref()
                .is_some_and(|(k, t)| *k == key.0 && same_title(&o.row, *k, t));
            Button::new(("output", i))
                .small()
                .ghost()
                .label(o.label.clone())
                .selected(is)
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.selected = Some(key.clone());
                    this.scroll.scroll_to_item(0);
                    cx.notify();
                }))
        });
        let export =
            |id: &'static str, label: &'static str, format: Format| {
                Button::new(id).small().ghost().label(label).on_click(
                    cx.listener(move |this, _, window, cx| this.export(format, window, cx)),
                )
            };
        v_flex()
            .gap_1()
            .px_2()
            .py_1()
            .border_b_1()
            .border_color(theme.border)
            .child(h_flex().flex_wrap().gap_1().children(tabs))
            .child(
                h_flex()
                    .gap_1()
                    .items_center()
                    .child(
                        div()
                            .flex_1()
                            .px_1()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .child("Exportar"),
                    )
                    .child(export("export-md", "Markdown", Format::Markdown))
                    .child(export("export-html", "HTML", Format::Html))
                    .child(export("export-docx", "Word", Format::Docx)),
            )
    }

    fn render_document(&self, doc: &Document, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let theme = cx.theme();
        let (muted, code_bg, border) = (theme.muted_foreground, theme.muted, theme.border);
        let mut chip_id = 0usize;
        let mut next_chip = || {
            chip_id += 1;
            chip_id
        };
        let mut out: Vec<AnyElement> = vec![
            div()
                .text_lg()
                .font_weight(FontWeight::SEMIBOLD)
                .child(doc.title.clone())
                .into_any_element(),
        ];
        for block in &doc.blocks {
            let el = match block {
                Block::Heading { level, text, t } => h_flex()
                    .mt_2()
                    .gap_2()
                    .items_baseline()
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
                            .child(rich(text, code_bg)),
                    )
                    .children(t.map(|t| self.chip(next_chip(), t, cx)))
                    .into_any_element(),
                Block::Paragraph { text, t } => h_flex()
                    .gap_2()
                    .items_start()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_sm()
                            .child(rich(text, code_bg)),
                    )
                    .children(t.map(|t| self.chip(next_chip(), t, cx)))
                    .into_any_element(),
                Block::List { items, ordered } => v_flex()
                    .gap_1()
                    .children(items.iter().enumerate().map(|(i, item)| {
                        let mark = if *ordered {
                            format!("{}.", i + 1)
                        } else {
                            "•".into()
                        };
                        h_flex()
                            .gap_2()
                            .items_start()
                            .child(div().flex_none().text_sm().text_color(muted).child(mark))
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
                        .gap_1()
                        .child(
                            div()
                                .id(("shot", id))
                                .w_full()
                                .rounded_md()
                                .overflow_hidden()
                                .border_1()
                                .border_color(border)
                                .when(seek.is_some(), |d| d.cursor_pointer())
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
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .text_xs()
                                        .text_color(muted)
                                        .child(caption.clone()),
                                )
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
            };
            out.push(el);
        }
        out
    }
}

impl Render for AiPanel {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let status = self.render_status(cx);
        let selector = self.has_outputs().then(|| self.render_selector(cx));
        let body = self
            .current()
            .map(|s| s.doc.clone())
            .map(|doc| self.render_document(&doc, cx));
        let theme = cx.theme();
        let muted = theme.muted_foreground;
        let exported = self.exported.clone();

        v_flex()
            .size_full()
            .min_h_0()
            .child(
                v_flex()
                    .gap_2()
                    .p_3()
                    .border_b_1()
                    .border_color(theme.border)
                    .child(status)
                    .children(
                        self.error
                            .clone()
                            .map(|e| div().text_xs().text_color(theme.danger).child(e)),
                    )
                    .children(self.status.clone().map(|s| {
                        h_flex()
                            .gap_2()
                            .items_center()
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .text_xs()
                                    .text_color(muted)
                                    .child(s),
                            )
                            .children(exported.map(|path| {
                                Button::new("open-export")
                                    .small()
                                    .ghost()
                                    .label("Abrir")
                                    .on_click(move |_, _, cx| cx.open_with_system(&path))
                            }))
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
                    .px_3()
                    .py_3()
                    .children(body.into_iter().flatten()),
            )
    }
}
