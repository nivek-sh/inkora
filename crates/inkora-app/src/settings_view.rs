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
use gpui_kit::component::{ActiveTheme, Disableable, Selectable, Sizable, h_flex, v_flex};
use gpui_kit::prelude::*;
use gpui_kit::{
    AnyElement, Context, Entity, EventEmitter, FontWeight, IntoElement, Render, SharedString,
    Subscription, Window, div, px,
};
use inkora_ai::detect::CliStatus;
use inkora_ai::{AiSettings, ModelInfo, ProviderConfig, ProviderKind, Request};

use crate::SharedStore;
use crate::jobs::Jobs;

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
}

pub struct SettingsView {
    store: SharedStore,
    jobs: Entity<Jobs>,
    settings: AiSettings,
    page: Page,
    tasks: tasks::TaskPage,
    cards: Vec<Card>,
    open: Option<String>,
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

impl SettingsView {
    fn status_line(&self, config: &ProviderConfig, card: &Card) -> (String, Option<bool>) {
        if config.kind.is_subscription() {
            if card.detecting && card.detected.is_none() {
                return ("Buscando…".into(), None);
            }
            let Some(s) = &card.detected else {
                return (String::new(), None);
            };
            if s.program.is_none() {
                return ("No está instalado".into(), Some(false));
            }
            let mut parts = vec![match &s.version {
                Some(v) => format!("Instalado {v}"),
                None => "Instalado".into(),
            }];
            match s.signed_in {
                Some(true) => parts.push(match &s.account {
                    Some(a) => format!("sesión iniciada ({a})"),
                    None => "sesión iniciada".into(),
                }),
                Some(false) => parts.push("sin sesión".into()),
                None => {}
            }
            (parts.join(" · "), Some(s.ready()))
        } else if config.kind == ProviderKind::OpenAiCompatible {
            match &config.base_url {
                Some(url) if inkora_ai::settings::is_local(config) => {
                    (format!("Local · {url}"), Some(config.model.is_some()))
                }
                Some(url) => (url.clone(), Some(config.model.is_some())),
                None => ("Sin configurar".into(), Some(false)),
            }
        } else if card.has_key {
            ("Clave guardada".into(), Some(true))
        } else {
            ("Sin clave".into(), Some(false))
        }
    }

    fn render_card(&self, index: usize, cx: &mut Context<Self>) -> AnyElement {
        let card = &self.cards[index];
        let Some(config) = self.settings.get(&card.id).cloned() else {
            return div().into_any_element();
        };
        let theme = cx.theme();
        let (muted, danger, success, border, primary) = (
            theme.muted_foreground,
            theme.danger,
            theme.success,
            theme.border,
            theme.primary,
        );
        let id = card.id.clone();
        let open = self.open.as_deref() == Some(id.as_str());
        let is_default = self.settings.text.as_deref() == Some(id.as_str());
        let (status, ok) = self.status_line(&config, card);
        let mut roles = Vec::new();
        if is_default {
            roles.push("Predeterminado".to_string());
        }
        match self.tasks_using(&id) {
            0 => {}
            1 => roles.push("1 tarea".into()),
            n => roles.push(format!("{n} tareas")),
        }

        let header = {
            let id = id.clone();
            h_flex()
                .id(("provider", index))
                .gap_3()
                .items_center()
                .cursor_pointer()
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.open = if this.open.as_deref() == Some(id.as_str()) {
                        None
                    } else {
                        Some(id.clone())
                    };
                    cx.notify();
                }))
                .child(div().size(px(8.)).rounded_full().flex_none().bg(match ok {
                    Some(true) => success,
                    Some(false) => muted,
                    None => border,
                }))
                .child(
                    v_flex()
                        .flex_1()
                        .min_w_0()
                        .child(
                            div()
                                .text_sm()
                                .font_weight(FontWeight::SEMIBOLD)
                                .child(config.name.clone()),
                        )
                        .child(
                            div()
                                .text_xs()
                                .text_color(muted)
                                .child(format!("{} · {status}", config.kind.plan_hint())),
                        ),
                )
                .when(config.kind == ProviderKind::OpenAiCompatible, |el| {
                    el.child(
                        div()
                            .px_2()
                            .rounded_md()
                            .text_xs()
                            .text_color(muted)
                            .border_1()
                            .border_color(muted)
                            .child("Experimental"),
                    )
                })
                .children(roles.into_iter().map(|r| {
                    div()
                        .px_2()
                        .rounded_md()
                        .text_xs()
                        .text_color(primary)
                        .border_1()
                        .border_color(primary)
                        .child(r)
                }))
        };

        let mut body = v_flex().gap_3().pt_2();
        if open {
            let kind = config.kind;
            // Install and sign-in for the subscription CLIs.
            if kind.is_subscription() {
                let detected = card.detected.clone();
                let mut row = h_flex().gap_2().items_center().flex_wrap();
                if let Some(warning) = detected.as_ref().and_then(|d| d.warning.clone()) {
                    row = row.child(div().w_full().text_xs().text_color(danger).child(warning));
                }
                if detected.as_ref().is_some_and(|d| d.program.is_none()) {
                    if let Some(url) = kind.install_url() {
                        row = row.child(
                            Button::new("install")
                                .small()
                                .primary()
                                .label("Cómo instalarlo")
                                .on_click(move |_, _, cx| cx.open_url(url)),
                        );
                    }
                } else if let Some(command) = kind.sign_in_command() {
                    row = row.child(
                        Button::new("sign-in")
                            .small()
                            .when(
                                detected
                                    .as_ref()
                                    .is_some_and(|d| d.signed_in == Some(false)),
                                |b| b.primary(),
                            )
                            .label("Iniciar sesión")
                            .tooltip(format!("Abre una terminal con «{command}»"))
                            .on_click(cx.listener(move |this, _, _, _| this.sign_in(kind))),
                    );
                }
                let id2 = id.clone();
                row = row.child(
                    Button::new("detect")
                        .small()
                        .ghost()
                        .label(if card.detecting {
                            "Buscando…"
                        } else {
                            "Detectar de nuevo"
                        })
                        .disabled(card.detecting)
                        .on_click(cx.listener(move |this, _, _, cx| this.detect(&id2, cx))),
                );
                body = body.child(row);
            }

            if url_placeholder(kind).is_some() {
                body = body.child(field("Dirección", Input::new(&card.base_url).small()));
            }
            if takes_key(kind) {
                let label = if card.has_key {
                    "Clave (guardada en el almacén de Windows; pega otra para cambiarla)"
                } else if kind == ProviderKind::OpenAiCompatible {
                    "Clave (si el servicio la pide; los modelos locales no)"
                } else {
                    "Clave"
                };
                body = body.child(field(label, Input::new(&card.api_key).small()));
            }

            // Model, with the provider's list when it has one.
            let id2 = id.clone();
            body = body.child(field(
                "Modelo predeterminado (cada tarea puede usar otro)",
                h_flex()
                    .gap_2()
                    .child(div().flex_1().child(Input::new(&card.model).small()))
                    .child(
                        Button::new("models")
                            .small()
                            .ghost()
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
            ));
            match &card.models {
                Some(Ok(models)) if models.is_empty() => {
                    body = body.child(
                        div()
                            .text_xs()
                            .text_color(muted)
                            .child("No ofrece una lista; escribe el nombre del modelo."),
                    );
                }
                Some(Ok(models)) => {
                    let current = config.model.clone();
                    body = body.child(h_flex().flex_wrap().gap_1().children(
                        models.iter().take(MAX_MODELS).enumerate().map(|(i, m)| {
                            let id = id.clone();
                            let model = m.id.clone();
                            let label = match m.vision {
                                Some(true) => format!("{} · imágenes", m.name),
                                _ => m.name.clone(),
                            };
                            Button::new(("model", i))
                                .small()
                                .ghost()
                                .label(label)
                                .selected(current.as_deref() == Some(m.id.as_str()))
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    this.pick_model(&id, model.clone(), window, cx)
                                }))
                        }),
                    ));
                }
                Some(Err(e)) => {
                    body = body.child(
                        div()
                            .text_xs()
                            .text_color(danger)
                            .child(format!("No se pudo leer la lista: {e}")),
                    );
                }
                None => {}
            }

            let levels = efforts(kind);
            if !levels.is_empty() {
                let current = config.effort.clone();
                let mut row = h_flex().gap_1().child({
                    let id = id.clone();
                    Button::new("effort-default")
                        .small()
                        .ghost()
                        .label("Predeterminado")
                        .selected(current.is_none())
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.update(&id, cx, |c| c.effort = None)
                        }))
                });
                for (value, label) in levels {
                    let id = id.clone();
                    row = row.child(
                        Button::new(*value)
                            .small()
                            .ghost()
                            .label(*label)
                            .selected(current.as_deref() == Some(*value))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.update(&id, cx, |c| c.effort = Some((*value).into()))
                            })),
                    );
                }
                body = body.child(field("Esfuerzo predeterminado", row));
            }

            if kind == ProviderKind::OpenAiCompatible {
                body = body.child(div().text_xs().text_color(muted).child(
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
                    .gap_2()
                    .flex_wrap()
                    .child(
                        Button::new("use-default")
                            .small()
                            .label("Usar como predeterminado")
                            .tooltip("Hace todas las tareas a las que no les elijas otro proveedor")
                            .selected(is_default)
                            .when(!is_default, |b| b.primary())
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.make_default(&id_default, window, cx)
                            })),
                    )
                    .child(div().flex_1())
                    .child(
                        Button::new("test")
                            .small()
                            .ghost()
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
                Some(Ok(msg)) => {
                    body = body.child(div().text_xs().text_color(success).child(msg.clone()))
                }
                Some(Err(e)) => {
                    body = body.child(div().text_xs().text_color(danger).child(e.clone()))
                }
                None => {}
            }
        }

        v_flex()
            .p_3()
            .rounded_lg()
            .border_1()
            .border_color(if open { primary } else { border })
            .child(header)
            .when(open, |el| el.child(body))
            .into_any_element()
    }
}

fn field(label: &str, control: impl IntoElement) -> impl IntoElement {
    v_flex()
        .gap_1()
        .child(div().text_xs().child(label.to_string()))
        .child(control)
}

impl SettingsView {
    fn render_providers(&self, cx: &mut Context<Self>) -> AnyElement {
        let cards: Vec<AnyElement> = (0..self.cards.len())
            .map(|i| self.render_card(i, cx))
            .collect();
        let muted = cx.theme().muted_foreground;
        let ocr = self.settings.ocr_language.clone();
        let ocr_button = |id: &'static str, label: &'static str, value: Option<&'static str>| {
            Button::new(id)
                .small()
                .ghost()
                .label(label)
                .selected(ocr.as_deref() == value)
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.settings.ocr_language = value.map(Into::into);
                    this.save(cx);
                }))
        };
        v_flex()
            .gap_4()
            .child(div().text_sm().text_color(muted).child(
                "Con Claude Code, Codex, OpenCode o Antigravity se usa tu suscripción: \
                 Inkora ejecuta el programa instalado con tu sesión, sin claves. \
                 También puedes usar una API o un modelo local.",
            ))
            .child(v_flex().gap_2().children(cards))
            .child(
                v_flex()
                    .gap_2()
                    .child(
                        div()
                            .text_sm()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child("Privacidad y lectura de pantalla"),
                    )
                    .child(
                        Checkbox::new("local-only")
                            .label("Solo local (experimental): nada sale del equipo")
                            .checked(self.settings.local_only)
                            .on_click(cx.listener(|this, checked: &bool, _, cx| {
                                this.settings.local_only = *checked;
                                this.save(cx);
                            })),
                    )
                    .child(
                        h_flex()
                            .gap_1()
                            .items_center()
                            .child(
                                div()
                                    .text_sm()
                                    .mr_2()
                                    .child("Idioma del texto en pantalla (OCR):"),
                            )
                            .child(ocr_button("ocr-auto", "El de Windows", None))
                            .child(ocr_button("ocr-es", "Español", Some("es")))
                            .child(ocr_button("ocr-en", "Inglés", Some("en-US"))),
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
        };
        let page = self.page;
        let tab = |id: &'static str, label: &'static str, which: Page| {
            Button::new(id)
                .small()
                .ghost()
                .label(label)
                .selected(page == which)
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.page = which;
                    cx.notify();
                }))
        };
        let tabs = h_flex()
            .gap_1()
            .child(tab("page-tasks", "Qué modelo hace qué", Page::Tasks))
            .child(tab("page-providers", "Proveedores", Page::Providers));
        let theme = cx.theme();

        v_flex()
            .id("ai-settings")
            .size_full()
            .overflow_y_scroll()
            .child(
                v_flex()
                    .w_full()
                    .max_w(px(760.))
                    .mx_auto()
                    .gap_4()
                    .p_6()
                    .child(
                        h_flex()
                            .items_center()
                            .child(
                                div()
                                    .flex_1()
                                    .text_xl()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .child("Ajustes de IA"),
                            )
                            .child(
                                Button::new("close-settings")
                                    .primary()
                                    .label("Listo")
                                    .on_click(cx.listener(|this, _, _, cx| this.close(cx))),
                            ),
                    )
                    .child(tabs)
                    .children(
                        self.error
                            .clone()
                            .map(|e| div().text_sm().text_color(theme.danger).child(e)),
                    )
                    .child(content),
            )
    }
}
