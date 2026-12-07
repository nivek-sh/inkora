//! "Qué modelo hace qué": provider, model and effort for each part of the
//! analysis. Tasks without a choice of their own use the default provider.

use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::searchable_list::SearchableListItem;
use gpui_kit::component::select::{SearchableVec, Select, SelectEvent, SelectState};
use gpui_kit::component::{Disableable, IconName, IndexPath, Sizable, h_flex, v_flex};
use gpui_kit::prelude::*;
use gpui_kit::{
    AnyElement, Context, Entity, FontWeight, IntoElement, SharedString, Subscription, Window, div,
    px,
};

use crate::ui::{self, Tone};
use inkora_ai::{AiSettings, AiTask, ModelInfo, ProviderConfig, ProviderKind, TaskChoice};

use super::{MAX_MODELS, SettingsView, efforts, model_label};

/// A provider in a selector. An empty id is "the default provider".
#[derive(Clone)]
pub(super) struct Choice {
    label: SharedString,
    id: String,
}

impl SearchableListItem for Choice {
    type Value = String;

    fn title(&self) -> SharedString {
        self.label.clone()
    }

    fn value(&self) -> &String {
        &self.id
    }
}

type ProviderSelect = Entity<SelectState<SearchableVec<Choice>>>;

pub(super) struct TaskRow {
    task: AiTask,
    provider: ProviderSelect,
    model: Entity<InputState>,
    models: Option<Result<Vec<ModelInfo>, String>>,
    loading: bool,
}

pub(super) struct TaskPage {
    default: ProviderSelect,
    rows: Vec<TaskRow>,
}

fn choices(settings: &AiSettings, with_default: bool) -> Vec<Choice> {
    let mut out = Vec::new();
    if with_default {
        out.push(Choice {
            label: "El predeterminado".into(),
            id: String::new(),
        });
    }
    out.extend(settings.providers.iter().map(|p| Choice {
        label: p.name.clone().into(),
        id: p.id.clone(),
    }));
    out
}

fn index_of(items: &[Choice], id: &str) -> Option<IndexPath> {
    items.iter().position(|c| c.id == id).map(IndexPath::new)
}

impl TaskPage {
    pub(super) fn new(
        settings: &AiSettings,
        window: &mut Window,
        cx: &mut Context<SettingsView>,
        subscriptions: &mut Vec<Subscription>,
    ) -> Self {
        let items = choices(settings, false);
        let selected = settings.text.as_deref().and_then(|id| index_of(&items, id));
        let default =
            cx.new(|cx| SelectState::new(SearchableVec::new(items), selected, window, cx));
        subscriptions.push(cx.subscribe_in(
            &default,
            window,
            |this, _, event: &SelectEvent<SearchableVec<Choice>>, _, cx| {
                let SelectEvent::Confirm(Some(id)) = event else {
                    return;
                };
                this.settings.text = Some(id.clone());
                this.save(cx);
            },
        ));

        let rows = AiTask::ALL
            .into_iter()
            .map(|task| {
                let items = choices(settings, true);
                let selected = index_of(
                    &items,
                    settings.choice(task).map_or("", |c| c.provider.as_str()),
                );
                let provider =
                    cx.new(|cx| SelectState::new(SearchableVec::new(items), selected, window, cx));
                subscriptions.push(cx.subscribe_in(
                    &provider,
                    window,
                    move |this, _, event: &SelectEvent<SearchableVec<Choice>>, window, cx| {
                        let SelectEvent::Confirm(id) = event;
                        let id = id.clone().filter(|id| !id.is_empty());
                        this.set_task_provider(task, id, window, cx);
                    },
                ));
                let model = cx.new(|cx| {
                    InputState::new(window, cx)
                        .placeholder("El del proveedor")
                        .default_value(
                            settings
                                .choice(task)
                                .and_then(|c| c.model.clone())
                                .unwrap_or_default(),
                        )
                });
                subscriptions.push(cx.subscribe_in(
                    &model,
                    window,
                    move |this, input, event: &InputEvent, window, cx| {
                        if matches!(event, InputEvent::Change) {
                            let value = input.read(cx).value().trim().to_string();
                            this.set_task_model(task, value, window, cx);
                        }
                    },
                ));
                TaskRow {
                    task,
                    provider,
                    model,
                    models: None,
                    loading: false,
                }
            })
            .collect();
        Self { default, rows }
    }

    fn row_mut(&mut self, task: AiTask) -> Option<&mut TaskRow> {
        self.rows.iter_mut().find(|r| r.task == task)
    }
}

impl SettingsView {
    /// The provider id doing `task`: its own choice or the default.
    fn task_provider_id(&self, task: AiTask) -> Option<String> {
        self.settings
            .choice(task)
            .map(|c| c.provider.clone())
            .or_else(|| self.settings.text.clone())
    }

    /// The task's own choice, created from the default provider if needed.
    /// The selector then shows that provider: the task no longer follows
    /// the default.
    fn task_choice_mut(
        &mut self,
        task: AiTask,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<&mut TaskChoice> {
        if self.settings.choice(task).is_none() {
            let provider = self.settings.text.clone()?;
            if let Some(row) = self.tasks.row_mut(task) {
                let select = row.provider.clone();
                select.update(cx, |s, cx| s.set_selected_value(&provider, window, cx));
            }
            self.settings.tasks.insert(
                task,
                TaskChoice {
                    provider,
                    ..Default::default()
                },
            );
        }
        self.settings.tasks.get_mut(&task)
    }

    fn set_task_provider(
        &mut self,
        task: AiTask,
        id: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let before = self.task_provider_id(task);
        match id {
            None => {
                self.settings.tasks.remove(&task);
            }
            Some(id) => {
                let same = self.settings.choice(task).is_some_and(|c| c.provider == id);
                if !same {
                    self.settings.tasks.insert(
                        task,
                        TaskChoice {
                            provider: id,
                            ..Default::default()
                        },
                    );
                }
            }
        }
        // Another provider: its models are not the old one's.
        if self.task_provider_id(task) != before
            && let Some(row) = self.tasks.row_mut(task)
        {
            row.models = None;
            let input = row.model.clone();
            input.update(cx, |i, cx| i.set_value("", window, cx));
        }
        self.save(cx);
    }

    fn set_task_model(
        &mut self,
        task: AiTask,
        value: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if value.is_empty() {
            match self.settings.tasks.get_mut(&task) {
                Some(c) if c.model.is_some() => c.model = None,
                _ => return,
            }
        } else {
            let Some(choice) = self.task_choice_mut(task, window, cx) else {
                self.error = Some("Elige primero un proveedor predeterminado.".into());
                cx.notify();
                return;
            };
            if choice.model.as_deref() == Some(value.as_str()) {
                return;
            }
            choice.model = Some(value);
        }
        self.save(cx);
    }

    fn set_task_effort(
        &mut self,
        task: AiTask,
        effort: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match effort {
            None => {
                if let Some(c) = self.settings.tasks.get_mut(&task) {
                    c.effort = None;
                }
            }
            Some(e) => {
                let Some(choice) = self.task_choice_mut(task, window, cx) else {
                    return;
                };
                choice.effort = Some(e);
            }
        }
        self.save(cx);
    }

    fn load_task_models(&mut self, task: AiTask, cx: &mut Context<Self>) {
        let Some(config) = self.settings.for_task(task) else {
            return;
        };
        if let Some(row) = self.tasks.row_mut(task) {
            row.loading = true;
        }
        cx.spawn(async move |this, cx| {
            let models = cx
                .background_spawn(async move {
                    inkora_ai::provider(config)
                        .models()
                        .map_err(|e| e.to_string())
                })
                .await;
            this.update(cx, |this, cx| {
                if let Some(row) = this.tasks.row_mut(task) {
                    row.loading = false;
                    row.models = Some(models);
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    /// Every task back on the default provider and its settings.
    fn reset_tasks(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.settings.tasks.clear();
        for row in &mut self.tasks.rows {
            row.models = None;
            row.provider.update(cx, |s, cx| {
                s.set_selected_index(Some(IndexPath::new(0)), window, cx)
            });
            row.model.update(cx, |i, cx| i.set_value("", window, cx));
        }
        self.save(cx);
    }

    /// Makes `id` the default, also in the selector.
    pub(super) fn make_default(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.settings.text = Some(id.to_string());
        let id = id.to_string();
        self.tasks
            .default
            .update(cx, |s, cx| s.set_selected_value(&id, window, cx));
        self.save(cx);
    }

    /// How many tasks chose `id` explicitly.
    pub(super) fn tasks_using(&self, id: &str) -> usize {
        self.settings
            .tasks
            .values()
            .filter(|c| c.provider == id)
            .count()
    }

    fn describe(config: &ProviderConfig) -> String {
        let mut parts = vec![config.name.clone()];
        parts.push(
            config
                .model
                .clone()
                .unwrap_or_else(|| "su modelo predeterminado".into()),
        );
        if let Some(e) = &config.effort {
            let label = efforts(config.kind)
                .iter()
                .find(|(v, _)| v == e)
                .map_or(e.as_str(), |(_, l)| l);
            parts.push(format!("esfuerzo {}", label.to_lowercase()));
        }
        parts.join(" · ")
    }

    /// "Lo hará: Claude Code · opus", at the foot of a card.
    fn verdict(config: Option<ProviderConfig>, lead: &str) -> impl IntoElement {
        let (text, color) = match config {
            Some(c) => (Self::describe(&c), ui::text()),
            None => (
                "nadie todavía: elige un proveedor".to_string(),
                ui::text_faint(),
            ),
        };
        h_flex()
            .gap_2()
            .items_center()
            .px_3()
            .py_2()
            .rounded_lg()
            .bg(ui::canvas())
            .child(ui::icon(IconName::Bot, ui::accent()))
            .child(
                div()
                    .text_sm()
                    .text_color(ui::text_soft())
                    .child(lead.to_string()),
            )
            .child(
                div()
                    .text_sm()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(color)
                    .child(text),
            )
    }

    fn render_task(&self, index: usize, cx: &mut Context<Self>) -> AnyElement {
        let row = &self.tasks.rows[index];
        let task = row.task;
        let own = self.settings.choice(task).cloned();
        let provider = self
            .task_provider_id(task)
            .and_then(|id| self.settings.get(&id).cloned());
        let effective = self.settings.for_task(task);
        let customized = own.is_some();

        let header = h_flex()
            .gap_3()
            .items_start()
            .child(ui::step_number(index + 1))
            .child(ui::card_title(task.label(), Some(task.hint())))
            .child(if customized {
                ui::tag("Elección propia", Tone::Accent)
            } else {
                ui::tag("Usa el predeterminado", Tone::Neutral)
            });

        let provider_field = ui::field(
            "Proveedor",
            div().w(px(210.)).child(Select::new(&row.provider).small()),
            None,
        );

        let Some(provider) = provider else {
            return ui::card()
                .child(header)
                .child(provider_field)
                .child(ui::callout(
                    Tone::Warning,
                    "Sin proveedor: elige el predeterminado arriba o uno para esta tarea.",
                ))
                .into_any_element();
        };

        // Model of this task; empty keeps the provider's.
        let model_hint = match &provider.model {
            Some(m) => format!("Vacío: usa {m}, el de {}.", provider.name),
            None => format!("Vacío: usa el modelo predeterminado de {}.", provider.name),
        };
        let model_field = ui::field(
            "Modelo",
            h_flex()
                .gap_2()
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .child(Input::new(&row.model).small()),
                )
                .child(
                    Button::new(("task-models", index))
                        .small()
                        .outline()
                        .label(if row.loading {
                            "Cargando…"
                        } else {
                            "Ver modelos"
                        })
                        .disabled(row.loading)
                        .on_click(
                            cx.listener(move |this, _, _, cx| this.load_task_models(task, cx)),
                        ),
                ),
            Some(model_hint),
        )
        .flex_1();

        let levels = efforts(provider.kind);
        let effort_field = (!levels.is_empty()).then(|| {
            let current = own.as_ref().and_then(|c| c.effort.clone());
            let mut items = vec![ui::Segment::new(
                "Del proveedor",
                current.is_none(),
                cx.listener(move |this, _, window, cx| {
                    this.set_task_effort(task, None, window, cx)
                }),
            )];
            for (value, label) in levels {
                items.push(ui::Segment::new(
                    *label,
                    current.as_deref() == Some(*value),
                    cx.listener(move |this, _, window, cx| {
                        this.set_task_effort(task, Some((*value).into()), window, cx)
                    }),
                ));
            }
            ui::field(
                "Esfuerzo",
                ui::segmented(SharedString::from(format!("task-effort-{index}")), items),
                None,
            )
        });

        let mut card = ui::card()
            .child(header)
            .child(
                h_flex()
                    .gap_4()
                    .items_start()
                    .child(provider_field)
                    .child(div().flex_1().min_w_0().child(model_field)),
            )
            .children(effort_field);

        match &row.models {
            Some(Ok(models)) if models.is_empty() => {
                card = card.child(ui::help(
                    "Este proveedor no ofrece una lista: escribe el nombre del modelo.",
                ));
            }
            Some(Ok(models)) => {
                let current = own.as_ref().and_then(|c| c.model.clone());
                card = card.child(
                    v_flex()
                        .gap_2()
                        .p_3()
                        .rounded_lg()
                        .bg(ui::canvas())
                        .child(ui::label(format!(
                            "Modelos de {}: pulsa uno para elegirlo",
                            provider.name
                        )))
                        .child(h_flex().flex_wrap().gap_1p5().children(
                            models.iter().take(MAX_MODELS).enumerate().map(|(i, m)| {
                                let model = m.id.clone();
                                let input = row.model.clone();
                                ui::choice_chip(
                                    ("task-model", index * 100 + i),
                                    model_label(m),
                                    current.as_deref() == Some(m.id.as_str()),
                                    cx.listener(move |this, _, window, cx| {
                                        // `set_value` emits no Change event: save here.
                                        input.update(cx, |i, cx| {
                                            i.set_value(model.clone(), window, cx)
                                        });
                                        this.set_task_model(task, model.clone(), window, cx);
                                    }),
                                )
                            }),
                        )),
                );
            }
            Some(Err(e)) => {
                card = card.child(ui::callout(
                    Tone::Danger,
                    format!("No se pudo leer la lista: {e}"),
                ));
            }
            None => {}
        }

        if task == AiTask::Vision
            && provider.kind == ProviderKind::OpenAiCompatible
            && provider.vision != Some(true)
        {
            card = card.child(ui::callout(
                Tone::Warning,
                "Este modelo no está marcado como capaz de ver imágenes: solo recibirá el \
                 texto leído por el OCR.",
            ));
        }
        card.child(Self::verdict(effective, "Lo hará:"))
            .into_any_element()
    }

    pub(super) fn render_tasks(&self, cx: &mut Context<Self>) -> AnyElement {
        let rows: Vec<AnyElement> = (0..self.tasks.rows.len())
            .map(|i| self.render_task(i, cx))
            .collect();
        let custom = !self.settings.tasks.is_empty();
        let default = self
            .settings
            .text
            .as_deref()
            .and_then(|id| self.settings.get(id).cloned());
        let default_id = self.settings.text.clone();

        let default_card = ui::card()
            .border_color(ui::accent_line())
            .child(
                h_flex()
                    .gap_4()
                    .items_start()
                    .child(ui::card_title(
                        "Proveedor predeterminado",
                        Some(
                            "Hace todas las tareas que no tengan una elección propia. Con una \
                             sola suscripción, basta con elegirlo aquí.",
                        ),
                    ))
                    .child(
                        div().w(px(230.)).flex_none().child(
                            Select::new(&self.tasks.default)
                                .small()
                                .placeholder("Elige uno"),
                        ),
                    ),
            )
            .child(
                h_flex()
                    .gap_2()
                    .items_center()
                    .child(div().flex_1().child(Self::verdict(default, "Usa:")))
                    .children(default_id.map(|id| {
                        Button::new("default-model")
                            .small()
                            .ghost()
                            .label("Cambiar su modelo")
                            .on_click(
                                cx.listener(move |this, _, _, cx| this.show_provider(&id, cx)),
                            )
                    })),
            );

        v_flex()
            .gap_4()
            .child(ui::section(
                "Qué modelo hace qué",
                Some(
                    "El análisis se hace en varias tareas. Puedes dejar que el proveedor \
                     predeterminado las haga todas, o repartirlas: un modelo potente donde \
                     importa y uno rápido en lo repetitivo, o cada tarea con otra suscripción.",
                ),
            ))
            .child(default_card)
            .child(
                h_flex()
                    .pt_2()
                    .gap_3()
                    .items_end()
                    .child(div().flex_1().child(ui::section(
                        "Tareas del análisis",
                        Some("En el orden en que se hacen."),
                    )))
                    .when(custom, |el| {
                        el.child(
                            Button::new("reset-tasks")
                                .small()
                                .outline()
                                .icon(IconName::Undo2)
                                .label("Todas con el predeterminado")
                                .on_click(
                                    cx.listener(|this, _, window, cx| this.reset_tasks(window, cx)),
                                ),
                        )
                    }),
            )
            .children(rows)
            .into_any_element()
    }
}
