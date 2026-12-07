//! AI settings, in two pages: which provider and model does each part of
//! the analysis (`tasks`), and the providers themselves (the subscription
//! CLIs found on this computer and their sign-in, default model and
//! effort, API keys, a connection test), plus local-only mode and the OCR
//! language.

mod tasks;

use std::sync::atomic::AtomicBool;
use std::time::{Duration, Instant};

use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::switch::Switch;
use gpui_kit::component::{Disableable, IconName, Sizable, h_flex, v_flex};
use gpui_kit::prelude::*;
use gpui_kit::{
    AnyElement, Context, Entity, EventEmitter, FontWeight, IntoElement, Render, ScrollHandle,
    SharedString, Subscription, Window, div, point, px,
};
use inkora_ai::detect::CliStatus;
use inkora_ai::{AiSettings, ModelInfo, ProviderConfig, ProviderKind, Request};

use crate::SharedStore;
use crate::jobs::Jobs;
use crate::ui::{self, Tone};

/// Most models listed under a provider.
const MAX_MODELS: usize = 40;

pub enum SettingsEvent {
    Close,
}

/// UI state of one provider.
struct Card {
    id: String,
    model: Entity<InputState>,
    base_url: Entity<InputState>,
    api_key: Entity<InputState>,
    has_key: bool,
    detected: Option<CliStatus>,
    detecting: bool,
    models: Option<Result<Vec<ModelInfo>, String>>,
    loading_models: bool,
    test: Option<Result<String, String>>,
    testing: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Page {
    Tasks,
    Providers,
    Privacy,
}

pub struct SettingsView {
    store: SharedStore,
    jobs: Entity<Jobs>,
    settings: AiSettings,
    page: Page,
    tasks: tasks::TaskPage,
    cards: Vec<Card>,
    open: Option<String>,
    scroll: ScrollHandle,
    changed: bool,
    error: Option<SharedString>,
    _subscriptions: Vec<Subscription>,
}

impl EventEmitter<SettingsEvent> for SettingsView {}

/// Reasoning effort offered, when the provider takes one.
fn efforts(kind: ProviderKind) -> &'static [(&'static str, &'static str)] {
    match kind {
        ProviderKind::ClaudeCode | ProviderKind::Codex => {
            &[("low", "Baja"), ("medium", "Media"), ("high", "Alta")]
        }
        ProviderKind::OpenCode => &[("low", "Baja"), ("medium", "Media"), ("high", "Alta")],
        _ => &[],
    }
}

fn model_placeholder(kind: ProviderKind) -> &'static str {
    match kind {
        ProviderKind::OpenCode => "proveedor/modelo, p. ej. opencode-go/…",
        ProviderKind::OpenAiCompatible => "Nombre del modelo, p. ej. qwen2.5vl:7b",
        ProviderKind::Anthropic => "claude-sonnet-5-5",
        _ => "El predeterminado del programa",
    }
}

fn url_placeholder(kind: ProviderKind) -> Option<&'static str> {
    match kind {
        ProviderKind::OpenAiCompatible => Some("http://localhost:11434/v1"),
        ProviderKind::Anthropic => Some("https://api.anthropic.com (opcional)"),
        ProviderKind::OpenCode => Some("Servidor propio de OpenCode (opcional)"),
        _ => None,
    }
}

fn takes_key(kind: ProviderKind) -> bool {
    matches!(
        kind,
        ProviderKind::Anthropic | ProviderKind::OpenAiCompatible
    )
}

impl SettingsView {
    pub fn new(
        store: SharedStore,
        jobs: Entity<Jobs>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let settings = inkora_pipeline::load_ai_settings(&store.borrow());
        let mut subscriptions = Vec::new();
        let mut cards = Vec::new();
        for p in &settings.providers {
            let model = cx.new(|cx| {
                InputState::new(window, cx)
                    .placeholder(model_placeholder(p.kind))
                    .default_value(p.model.clone().unwrap_or_default())
            });
            let base_url = cx.new(|cx| {
                InputState::new(window, cx)
                    .placeholder(url_placeholder(p.kind).unwrap_or_default())
                    .default_value(p.base_url.clone().unwrap_or_default())
            });
            let api_key = cx.new(|cx| {
                InputState::new(window, cx)
                    .masked(true)
                    .placeholder("Pega la clave y pulsa Enter")
            });
            for (input, field) in [(&model, Field::Model), (&base_url, Field::BaseUrl)] {
                let id = p.id.clone();
                subscriptions.push(cx.subscribe(
                    input,
                    move |this, input, event: &InputEvent, cx| {
                        if matches!(event, InputEvent::Change) {
                            let value = input.read(cx).value().trim().to_string();
                            this.set_field(&id, field, value, cx);
                        }
                    },
                ));
            }
            let id = p.id.clone();
            subscriptions.push(cx.subscribe_in(
                &api_key,
                window,
                move |this, input, event: &InputEvent, window, cx| {
                    if matches!(event, InputEvent::PressEnter { .. }) {
                        this.save_key(&id, input, window, cx);
                    }
                },
            ));
            cards.push(Card {
                id: p.id.clone(),
                model,
                base_url,
                api_key,
                has_key: takes_key(p.kind) && inkora_ai::secrets::has_api_key(&p.id),
                detected: None,
                detecting: false,
                models: None,
                loading_models: false,
                test: None,
                testing: false,
            });
        }
        let open = settings.text.clone();
        let tasks = tasks::TaskPage::new(&settings, window, cx, &mut subscriptions);
        // Without a provider there is nothing to assign yet.
        let page = if settings.text.is_some() {
            Page::Tasks
        } else {
            Page::Providers
        };
        let mut view = Self {
            store,
            jobs,
            settings,
            page,
            tasks,
            cards,
            open,
            scroll: ScrollHandle::new(),
            changed: false,
            error: None,
            _subscriptions: subscriptions,
        };
        let ids: Vec<String> = view
            .settings
            .providers
            .iter()
            .filter(|p| p.kind.is_subscription())
            .map(|p| p.id.clone())
            .collect();
        for id in ids {
            view.detect(&id, cx);
        }
        view
    }

    fn config(&self, id: &str) -> Option<ProviderConfig> {
        self.settings.get(id).cloned()
    }

    fn card_mut(&mut self, id: &str) -> Option<&mut Card> {
        self.cards.iter_mut().find(|c| c.id == id)
    }

    fn save(&mut self, cx: &mut Context<Self>) {
        let result = inkora_pipeline::save_ai_settings(&self.store.borrow(), &self.settings);
        match result {
            Ok(()) => {
                self.error = None;
                self.changed = true;
            }
            Err(e) => {
                self.error = Some(format!("No se pudieron guardar los ajustes: {e:#}").into())
            }
        }
        cx.notify();
    }

    fn update(&mut self, id: &str, cx: &mut Context<Self>, f: impl FnOnce(&mut ProviderConfig)) {
        if let Some(config) = self.settings.get_mut(id) {
            f(config);
            if let Some(card) = self.card_mut(id) {
                card.test = None;
            }
            self.save(cx);
        }
    }

    fn set_field(&mut self, id: &str, field: Field, value: String, cx: &mut Context<Self>) {
        let value = (!value.is_empty()).then_some(value);
        self.update(id, cx, |c| match field {
            Field::Model => c.model = value,
            Field::BaseUrl => c.base_url = value,
        });
    }

    fn save_key(
        &mut self,
        id: &str,
        input: &Entity<InputState>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let key = input.read(cx).value().trim().to_string();
        if key.is_empty() {
            return;
        }
        match inkora_ai::secrets::set_api_key(id, &key) {
            Ok(()) => {
                input.update(cx, |i, cx| i.set_value("", window, cx));
                if let Some(card) = self.card_mut(id) {
                    card.has_key = true;
                    card.test = None;
                }
                self.changed = true;
            }
            Err(e) => self.error = Some(format!("No se pudo guardar la clave: {e}").into()),
        }
        cx.notify();
    }

    fn detect(&mut self, id: &str, cx: &mut Context<Self>) {
        let Some(config) = self.config(id) else {
            return;
        };
        if let Some(card) = self.card_mut(id) {
            card.detecting = true;
        }
        let id = id.to_string();
        cx.spawn(async move |this, cx| {
            let status = cx
                .background_spawn(async move {
                    inkora_ai::detect::detect(config.kind, config.binary.as_deref())
                })
                .await;
            this.update(cx, |this, cx| {
                if let Some(card) = this.card_mut(&id) {
                    card.detecting = false;
                    card.detected = Some(status);
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    fn load_models(&mut self, id: &str, cx: &mut Context<Self>) {
        let Some(config) = self.config(id) else {
            return;
        };
        if let Some(card) = self.card_mut(id) {
            card.loading_models = true;
        }
        let id = id.to_string();
        cx.spawn(async move |this, cx| {
            let models = cx
                .background_spawn(async move {
                    inkora_ai::provider(config)
                        .models()
                        .map_err(|e| e.to_string())
                })
                .await;
            this.update(cx, |this, cx| {
                if let Some(card) = this.card_mut(&id) {
                    card.loading_models = false;
                    card.models = Some(models);
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    fn pick_model(&mut self, id: &str, model: String, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(card) = self.cards.iter().find(|c| c.id == id) {
            let input = card.model.clone();
            // `set_value` emits no Change event: save here.
            input.update(cx, |i, cx| i.set_value(model.clone(), window, cx));
            self.set_field(id, Field::Model, model, cx);
        }
    }

    /// One short question to the provider, off the UI thread.
    fn test(&mut self, id: &str, cx: &mut Context<Self>) {
        let Some(config) = self.config(id) else {
            return;
        };
        if let Some(card) = self.card_mut(id) {
            card.testing = true;
            card.test = None;
        }
        let id = id.to_string();
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_spawn(async move {
                    let dir = std::env::temp_dir().join("inkora-prueba");
                    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
                    let mut request = Request::new(
                        "Eres una prueba de conexión. Responde solo con la palabra OK.",
                        "Responde OK.",
                        &dir,
                    );
                    request.timeout = Duration::from_secs(120);
                    let provider = inkora_ai::provider(config);
                    let started = Instant::now();
                    let response = provider
                        .complete(&request, &AtomicBool::new(false))
                        .map_err(|e| e.to_string())?;
                    let model = response
                        .model
                        .or_else(|| provider.config().model.clone())
                        .map(|m| format!(" con {m}"))
                        .unwrap_or_default();
                    Ok(format!(
                        "Responde{model} en {:.1} s.",
                        started.elapsed().as_secs_f32()
                    ))
                })
                .await;
            this.update(cx, |this, cx| {
                if let Some(card) = this.card_mut(&id) {
                    card.testing = false;
                    card.test = Some(result);
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    fn sign_in(&mut self, kind: ProviderKind) {
        if let Err(e) = inkora_ai::detect::open_sign_in_terminal(kind) {
            self.error = Some(format!("No se pudo abrir la terminal: {e}").into());
        }
    }

    fn close(&mut self, cx: &mut Context<Self>) {
        if self.changed {
            // Analyses waiting for a provider or a sign-in try again.
            self.jobs.update(cx, |jobs, cx| jobs.retry_waiting(cx));
        }
        cx.emit(SettingsEvent::Close);
    }
}

#[derive(Clone, Copy)]
enum Field {
    Model,
    BaseUrl,
}

/// Where a provider stands, as a tag and a detail line.
struct Status {
    tag: &'static str,
    tone: Tone,
    detail: String,
}

impl SettingsView {
    fn status(&self, config: &ProviderConfig, card: &Card) -> Status {
        let status = |tag, tone, detail: String| Status { tag, tone, detail };
        if config.kind.is_subscription() {
            if card.detecting && card.detected.is_none() {
                return status("Buscando…", Tone::Neutral, String::new());
            }
            let Some(s) = &card.detected else {
                return status("Sin comprobar", Tone::Neutral, String::new());
            };
            if s.program.is_none() {
                return status(
                    "No instalado",
                    Tone::Neutral,
                    "No está en este equipo".into(),
                );
            }
            let mut parts = vec![match &s.version {
                Some(v) => format!("Versión {v}"),
                None => "Instalado".into(),
            }];
            if let Some(a) = &s.account {
                parts.push(format!("cuenta {a}"));
            }
            let detail = parts.join(" · ");
            match s.signed_in {
                Some(false) => status("Sin sesión", Tone::Warning, detail),
                _ if s.ready() => status("Listo", Tone::Success, detail),
                _ => status("Revisar", Tone::Warning, detail),
            }
        } else if config.kind == ProviderKind::OpenAiCompatible {
            match &config.base_url {
                Some(url) if config.model.is_some() => {
                    let place = if inkora_ai::settings::is_local(config) {
                        format!("Local · {url}")
                    } else {
                        url.clone()
                    };
                    status("Configurado", Tone::Success, place)
                }
                Some(url) => status("Falta el modelo", Tone::Warning, url.clone()),
                None => status("Sin configurar", Tone::Neutral, String::new()),
            }
        } else if card.has_key {
            status("Clave guardada", Tone::Success, String::new())
        } else {
            status("Sin clave", Tone::Neutral, String::new())
        }
    }

    fn toggle_card(&mut self, id: &str, cx: &mut Context<Self>) {
        self.open = if self.open.as_deref() == Some(id) {
            None
        } else {
            Some(id.to_string())
        };
        cx.notify();
    }

    /// The provider card, opened, on the providers page.
    pub(super) fn show_provider(&mut self, id: &str, cx: &mut Context<Self>) {
        self.open = Some(id.to_string());
        self.show_page(Page::Providers, cx);
    }

    /// Each page starts at its top.
    fn show_page(&mut self, page: Page, cx: &mut Context<Self>) {
        self.page = page;
        self.scroll.set_offset(point(px(0.), px(0.)));
        cx.notify();
    }

    fn render_card(&self, index: usize, cx: &mut Context<Self>) -> AnyElement {
        let card = &self.cards[index];
        let Some(config) = self.settings.get(&card.id).cloned() else {
            return div().into_any_element();
        };
        let id = card.id.clone();
        let open = self.open.as_deref() == Some(id.as_str());
        let is_default = self.settings.text.as_deref() == Some(id.as_str());
        let status = self.status(&config, card);
        let used = self.tasks_using(&id);

        let mut detail = vec![config.kind.plan_hint().to_string()];
        if !status.detail.is_empty() {
            detail.push(status.detail.clone());
        }
        let header = {
            let id = id.clone();
            h_flex()
                .id(("provider", index))
                .gap_3()
                .items_center()
                .px_4()
                .py_3()
                .cursor_pointer()
                .hover(|s| s.bg(ui::canvas()))
                .on_click(cx.listener(move |this, _, _, cx| this.toggle_card(&id, cx)))
                .child(
                    v_flex()
                        .flex_1()
                        .min_w_0()
                        .gap_1()
                        .child(
                            h_flex()
                                .gap_2()
                                .items_center()
                                .flex_wrap()
                                .child(
                                    div()
                                        .text_sm()
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .child(config.name.clone()),
                                )
                                .child(ui::tag(status.tag, status.tone))
                                .when(is_default, |el| {
                                    el.child(ui::tag("Predeterminado", Tone::Accent))
                                })
                                .when(used > 0, |el| {
                                    el.child(ui::tag(
                                        if used == 1 {
                                            "En 1 tarea".to_string()
                                        } else {
                                            format!("En {used} tareas")
                                        },
                                        Tone::Neutral,
                                    ))
                                })
                                .when(config.kind == ProviderKind::OpenAiCompatible, |el| {
                                    el.child(ui::tag("Experimental", Tone::Warning))
                                }),
                        )
                        .child(ui::help(detail.join(" · "))),
                )
                .child(ui::icon(
                    if open {
                        IconName::ChevronDown
                    } else {
                        IconName::ChevronRight
                    },
                    ui::text_faint(),
                ))
        };

        let mut body = v_flex()
            .gap_4()
            .px_4()
            .pt_3()
            .pb_4()
            .border_t_1()
            .border_color(ui::line());
        if open {
            let kind = config.kind;
            // Install and sign-in for the subscription CLIs.
            if kind.is_subscription() {
                let detected = card.detected.clone();
                let mut row = h_flex().gap_2().items_center().flex_wrap();
                if detected.as_ref().is_some_and(|d| d.program.is_none()) {
                    if let Some(url) = kind.install_url() {
                        row = row.child(
                            Button::new("install")
                                .small()
                                .primary()
                                .icon(IconName::ExternalLink)
                                .label("Cómo instalarlo")
                                .on_click(move |_, _, cx| cx.open_url(url)),
                        );
                    }
                } else if let Some(command) = kind.sign_in_command() {
                    let signed_out = detected
                        .as_ref()
                        .is_some_and(|d| d.signed_in == Some(false));
                    row = row.child(
                        Button::new("sign-in")
                            .small()
                            .when(signed_out, |b| b.primary())
                            .when(!signed_out, |b| b.outline())
                            .icon(IconName::SquareTerminal)
                            .label(if signed_out {
                                "Iniciar sesión"
                            } else {
                                "Cambiar de cuenta"
                            })
                            .tooltip(format!("Abre una terminal con «{command}»"))
                            .on_click(cx.listener(move |this, _, _, _| this.sign_in(kind))),
                    );
                }
                let id2 = id.clone();
                row = row.child(
                    Button::new("detect")
                        .small()
                        .outline()
                        .icon(IconName::RefreshCw)
                        .label(if card.detecting {
                            "Buscando…"
                        } else {
                            "Volver a comprobar"
                        })
                        .disabled(card.detecting)
                        .on_click(cx.listener(move |this, _, _, cx| this.detect(&id2, cx))),
                );
                let mut account = v_flex().gap_2().child(ui::label("Programa y cuenta"));
                if let Some(warning) = detected.as_ref().and_then(|d| d.warning.clone()) {
                    account = account.child(ui::callout(Tone::Warning, warning));
                }
                body = body.child(account.child(row));
            }

            if url_placeholder(kind).is_some() {
                body = body.child(ui::field(
                    "Dirección",
                    Input::new(&card.base_url).small(),
                    None,
                ));
            }
            if takes_key(kind) {
                let hint = if card.has_key {
                    "Guardada en el almacén de credenciales de Windows. Pega otra y pulsa Enter \
                     para cambiarla."
                } else if kind == ProviderKind::OpenAiCompatible {
                    "Solo si el servicio la pide; los modelos locales no la necesitan. Pulsa \
                     Enter para guardarla."
                } else {
                    "Pulsa Enter para guardarla."
                };
                body = body.child(ui::field(
                    "Clave",
                    Input::new(&card.api_key).small(),
                    Some(hint.into()),
                ));
            }

            // Model, with the provider's list when it has one.
            let id2 = id.clone();
            let mut model = v_flex().gap_2().child(ui::field(
                "Modelo predeterminado",
                h_flex()
                    .gap_2()
                    .child(div().flex_1().child(Input::new(&card.model).small()))
                    .child(
                        Button::new("models")
                            .small()
                            .outline()
                            .label(if card.loading_models {
                                "Cargando…"
                            } else {
                                "Ver modelos"
                            })
                            .disabled(card.loading_models)
                            .on_click(
                                cx.listener(move |this, _, _, cx| this.load_models(&id2, cx)),
                            ),
                    ),
                Some(
                    "Lo usan las tareas que no eligen otro modelo en «Qué modelo hace qué».".into(),
                ),
            ));
            match &card.models {
                Some(Ok(models)) if models.is_empty() => {
                    model = model.child(ui::help(
                        "Este proveedor no ofrece una lista: escribe el nombre del modelo.",
                    ));
                }
                Some(Ok(models)) => {
                    let current = config.model.clone();
                    model = model.child(h_flex().flex_wrap().gap_1p5().children(
                        models.iter().take(MAX_MODELS).enumerate().map(|(i, m)| {
                            let id = id.clone();
                            let value = m.id.clone();
                            ui::choice_chip(
                                ("model", i),
                                model_label(m),
                                current.as_deref() == Some(m.id.as_str()),
                                cx.listener(move |this, _, window, cx| {
                                    this.pick_model(&id, value.clone(), window, cx)
                                }),
                            )
                        }),
                    ));
                }
                Some(Err(e)) => {
                    model = model.child(ui::callout(
                        Tone::Danger,
                        format!("No se pudo leer la lista: {e}"),
                    ));
                }
                None => {}
            }
            body = body.child(model);

            let levels = efforts(kind);
            if !levels.is_empty() {
                let current = config.effort.clone();
                let mut items = vec![{
                    let id = id.clone();
                    ui::Segment::new(
                        "Del programa",
                        current.is_none(),
                        cx.listener(move |this, _, _, cx| {
                            this.update(&id, cx, |c| c.effort = None)
                        }),
                    )
                }];
                for (value, label) in levels {
                    let id = id.clone();
                    items.push(ui::Segment::new(
                        *label,
                        current.as_deref() == Some(*value),
                        cx.listener(move |this, _, _, cx| {
                            this.update(&id, cx, |c| c.effort = Some((*value).into()))
                        }),
                    ));
                }
                body = body.child(ui::field(
                    "Esfuerzo predeterminado",
                    div().child(ui::segmented(
                        SharedString::from(format!("effort-{id}")),
                        items,
                    )),
                    Some(
                        "Cuánto razona el modelo antes de responder: más esfuerzo, más lento."
                            .into(),
                    ),
                ));
            }

            if kind == ProviderKind::OpenAiCompatible {
                body = body.child(ui::callout(
                    Tone::Warning,
                    "Experimental: los modelos locales (Ollama, LM Studio…) y este adaptador \
                     todavía no se han probado con un análisis completo.",
                ));
                let id = id.clone();
                body = body.child(
                    Checkbox::new("vision")
                        .label("El modelo acepta imágenes")
                        .checked(config.vision == Some(true))
                        .on_click(cx.listener(move |this, checked: &bool, _, cx| {
                            let v = *checked;
                            this.update(&id, cx, |c| c.vision = Some(v))
                        })),
                );
            }

            // Default role and the connection test.
            let (id_default, id_test) = (id.clone(), id.clone());
            body = body.child(
                h_flex()
                    .pt_3()
                    .gap_2()
                    .items_center()
                    .border_t_1()
                    .border_color(ui::line())
                    .child(if is_default {
                        h_flex()
                            .gap_1p5()
                            .items_center()
                            .text_sm()
                            .text_color(ui::accent_strong())
                            .child(ui::icon(IconName::CircleCheck, ui::accent()))
                            .child("Es el proveedor predeterminado")
                            .into_any_element()
                    } else {
                        Button::new("use-default")
                            .small()
                            .outline()
                            .label("Usar como predeterminado")
                            .tooltip("Hará todas las tareas a las que no les elijas otro proveedor")
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.make_default(&id_default, window, cx)
                            }))
                            .into_any_element()
                    })
                    .child(div().flex_1())
                    .child(
                        Button::new("test")
                            .small()
                            .outline()
                            .label(if card.testing {
                                "Probando…"
                            } else {
                                "Probar conexión"
                            })
                            .disabled(card.testing)
                            .on_click(cx.listener(move |this, _, _, cx| this.test(&id_test, cx))),
                    ),
            );
            match &card.test {
                Some(Ok(msg)) => body = body.child(ui::callout(Tone::Success, msg.clone())),
                Some(Err(e)) => body = body.child(ui::callout(Tone::Danger, e.clone())),
                None => {}
            }
        }

        v_flex()
            .w_full()
            .rounded_xl()
            .overflow_hidden()
            .border_1()
            .border_color(if open { ui::accent_line() } else { ui::line() })
            .bg(ui::surface())
            .when(open, |el| el.shadow_sm())
            .child(header)
            .when(open, |el| el.child(body))
            .into_any_element()
    }
}

/// "Sonnet (el más reciente) · ve imágenes".
pub(super) fn model_label(m: &ModelInfo) -> String {
    match m.vision {
        Some(true) => format!("{} · ve imágenes", m.name),
        _ => m.name.clone(),
    }
}

impl SettingsView {
    fn render_providers(&self, cx: &mut Context<Self>) -> AnyElement {
        let cards: Vec<AnyElement> = (0..self.cards.len())
            .map(|i| self.render_card(i, cx))
            .collect();
        v_flex()
            .gap_4()
            .child(ui::section(
                "Proveedores",
                Some(
                    "Con Claude Code, Codex, OpenCode o Antigravity se usa tu suscripción: \
                     Inkora ejecuta el programa instalado con tu sesión, sin claves. Abre uno \
                     para iniciar sesión, elegir su modelo o probarlo.",
                ),
            ))
            .when(self.settings.text.is_none(), |el| {
                el.child(ui::callout(
                    Tone::Warning,
                    "Todavía no hay un proveedor predeterminado: abre uno de los que dicen                      «Listo» y pulsa «Usar como predeterminado».",
                ))
            })
            .child(v_flex().gap_2().children(cards))
            .into_any_element()
    }

    fn render_privacy(&self, cx: &mut Context<Self>) -> AnyElement {
        let ocr = self.settings.ocr_language.clone();
        let ocr_item = |label: &'static str, value: Option<&'static str>| {
            ui::Segment::new(
                label,
                ocr.as_deref() == value,
                cx.listener(move |this, _, _, cx| {
                    this.settings.ocr_language = value.map(Into::into);
                    this.save(cx);
                }),
            )
        };
        let ocr_items = vec![
            ocr_item("El de Windows", None),
            ocr_item("Español", Some("es")),
            ocr_item("Inglés", Some("en-US")),
        ];
        v_flex()
            .gap_4()
            .child(ui::section(
                "Privacidad y lectura de pantalla",
                Some("Qué sale del equipo y cómo se lee el texto de las capturas."),
            ))
            .child(
                ui::card().child(
                    h_flex()
                        .gap_4()
                        .items_center()
                        .child(ui::card_title(
                            "Solo local (experimental)",
                            Some(
                                "Nada sale del equipo: solo se usan modelos locales \
                                 (proveedor «Compatible con OpenAI» con una dirección local). \
                                 Las tareas con un proveedor en la nube esperan.",
                            ),
                        ))
                        .child(
                            Switch::new("local-only")
                                .checked(self.settings.local_only)
                                .on_click(cx.listener(|this, checked: &bool, _, cx| {
                                    this.settings.local_only = *checked;
                                    this.save(cx);
                                })),
                        ),
                ),
            )
            .child(
                ui::card().child(
                    h_flex()
                        .gap_4()
                        .items_center()
                        .child(ui::card_title(
                            "Idioma del texto en pantalla",
                            Some(
                                "Inkora lee el texto de las capturas (OCR) para saber qué \
                                 cambió en cada momento. Elige el idioma de lo que se ve.",
                            ),
                        ))
                        .child(ui::segmented("ocr", ocr_items)),
                ),
            )
            .into_any_element()
    }
}

impl Render for SettingsView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let content = match self.page {
            Page::Tasks => self.render_tasks(cx),
            Page::Providers => self.render_providers(cx),
            Page::Privacy => self.render_privacy(cx),
        };
        let page = self.page;
        let tab = |label: &'static str, icon: IconName, which: Page| {
            ui::TabItem::new(
                label,
                page == which,
                cx.listener(move |this, _, _, cx| this.show_page(which, cx)),
            )
            .icon(icon)
        };
        let tabs = ui::tabs(
            "settings-tabs",
            vec![
                tab(
                    "Qué modelo hace qué",
                    IconName::LayoutDashboard,
                    Page::Tasks,
                ),
                tab("Proveedores", IconName::Bot, Page::Providers),
                tab("Privacidad", IconName::Eye, Page::Privacy),
            ],
        );

        v_flex()
            .size_full()
            .bg(ui::canvas())
            .child(
                v_flex()
                    .bg(ui::surface())
                    .child(
                        h_flex()
                            .gap_3()
                            .items_center()
                            .px_4()
                            .pt_3()
                            .child(
                                Button::new("close-settings")
                                    .ghost()
                                    .small()
                                    .icon(IconName::ArrowLeft)
                                    .label("Volver")
                                    .on_click(cx.listener(|this, _, _, cx| this.close(cx))),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .text_lg()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .child("Ajustes de IA"),
                            )
                            .child(
                                h_flex()
                                    .gap_1()
                                    .items_center()
                                    .child(ui::icon(IconName::Check, ui::text_faint()))
                                    .child(ui::help("Los cambios se guardan solos")),
                            ),
                    )
                    .child(div().mt_2().child(tabs)),
            )
            .child(
                v_flex()
                    .id("ai-settings")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .track_scroll(&self.scroll)
                    .child(
                        v_flex()
                            .w_full()
                            .max_w(px(860.))
                            .mx_auto()
                            .gap_4()
                            .px_6()
                            .py_6()
                            .children(self.error.clone().map(|e| ui::callout(Tone::Danger, e)))
                            .child(content),
                    ),
            )
    }
}
