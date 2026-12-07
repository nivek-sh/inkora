//! The model selector, shared by the provider cards and the tasks: the
//! provider's own list in a dropdown, read once in the background, with
//! "Otro" to type a model the list does not have.

use std::collections::HashMap;

use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::component::select::{SearchableVec, Select, SelectEvent, SelectState};
use gpui_kit::component::{Disableable, IconName, Sizable, h_flex, v_flex};
use gpui_kit::prelude::*;
use gpui_kit::{
    AnyElement, App, Context, ElementId, Entity, Global, IntoElement, Subscription, Window,
};
use inkora_ai::{AiTask, ModelInfo, ProviderConfig, ProviderKind};

use super::{Choice, Field, SettingsView};
use crate::ui::{self, Tone};

/// The "Otro" entry; no model id starts with a control character.
const OTHER: &str = "\u{1}otro";

/// Most models in one list; the rest can be typed.
const MAX_MODELS: usize = 300;

/// A provider's model list.
#[derive(Clone)]
pub(super) enum Catalog {
    Loading,
    Ready(Vec<ModelInfo>),
    Failed(String),
}

/// Lists read during this run of the app, by provider id, so reopening the
/// settings does not start the programs again.
#[derive(Default)]
struct Catalogs(HashMap<String, Catalog>);

impl Global for Catalogs {}

/// Whose model a selector sets.
#[derive(Clone, PartialEq)]
pub(super) enum Target {
    /// The provider's default model.
    Provider(String),
    /// The model of one task.
    Task(AiTask),
}

type ModelSelect = Entity<SelectState<SearchableVec<Choice>>>;

pub(super) struct ModelPicker {
    select: ModelSelect,
    /// For a model the list lacks, or a provider without a list.
    pub(super) input: Entity<InputState>,
    pub(super) typing: bool,
}

impl ModelPicker {
    pub(super) fn new(
        target: Target,
        current: Option<String>,
        placeholder: &str,
        window: &mut Window,
        cx: &mut Context<SettingsView>,
        subscriptions: &mut Vec<Subscription>,
    ) -> Self {
        let select = cx.new(|cx| {
            SelectState::new(SearchableVec::new(Vec::<Choice>::new()), None, window, cx)
                .searchable(true)
        });
        let t = target;
        subscriptions.push(cx.subscribe_in(
            &select,
            window,
            move |this, _, event: &SelectEvent<SearchableVec<Choice>>, window, cx| {
                let SelectEvent::Confirm(Some(id)) = event else {
                    return;
                };
                this.pick(&t, id.clone(), window, cx);
            },
        ));
        let input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder(placeholder.to_string())
                .default_value(current.unwrap_or_default())
        });
        Self {
            select,
            input,
            typing: false,
        }
    }
}

impl SettingsView {
    /// The provider a selector lists and the model it has now.
    fn picker_state(&self, target: &Target) -> (Option<ProviderConfig>, Option<String>) {
        match target {
            Target::Provider(id) => {
                let config = self.config(id);
                let model = config.as_ref().and_then(|c| c.model.clone());
                (config, model)
            }
            Target::Task(task) => {
                let provider = self
                    .task_provider_id(*task)
                    .and_then(|id: String| self.config(&id));
                let model = self.settings.choice(*task).and_then(|c| c.model.clone());
                (provider, model)
            }
        }
    }

    fn picker_mut(&mut self, target: &Target) -> Option<&mut ModelPicker> {
        match target {
            Target::Provider(id) => self
                .cards
                .iter_mut()
                .find(|c| &c.id == id)
                .map(|c| &mut c.picker),
            Target::Task(task) => self.tasks.picker_mut(*task),
        }
    }

    pub(super) fn catalog(&self, id: &str, cx: &App) -> Option<Catalog> {
        cx.try_global::<Catalogs>()
            .and_then(|c| c.0.get(id))
            .cloned()
    }

    /// What "no model of its own" means for this selector.
    fn default_label(target: &Target, provider: &ProviderConfig) -> String {
        match target {
            // OpenCode has no model of its own: it needs one.
            Target::Provider(_)
                if provider.kind.is_subscription() && provider.kind != ProviderKind::OpenCode =>
            {
                "El del programa".into()
            }
            Target::Provider(_) => "Sin elegir".into(),
            Target::Task(_) => match &provider.model {
                Some(m) => format!("El del proveedor ({m})"),
                None => "El del proveedor".into(),
            },
        }
    }

    /// Puts the current list and choice in one selector.
    pub(super) fn refresh_picker(&mut self, target: &Target, window: &mut Window, cx: &mut App) {
        let (provider, current) = self.picker_state(target);
        let Some(provider) = provider else {
            return;
        };
        let mut items = vec![Choice {
            label: Self::default_label(target, &provider).into(),
            id: String::new(),
        }];
        if let Some(Catalog::Ready(models)) = self.catalog(&provider.id, cx) {
            // Marked only when some models of the list cannot see images.
            let mixed = models.iter().any(|m| m.vision != Some(true));
            items.extend(models.iter().take(MAX_MODELS).map(|m| Choice {
                label: if mixed && m.vision == Some(true) {
                    format!("{} · ve imágenes", m.name).into()
                } else {
                    m.name.clone().into()
                },
                id: m.id.clone(),
            }));
        }
        if let Some(c) = &current
            && !items.iter().any(|i| &i.id == c)
        {
            items.push(Choice {
                label: format!("{c} (escrito a mano)").into(),
                id: c.clone(),
            });
        }
        items.push(Choice {
            label: "Otro: escribir el nombre…".into(),
            id: OTHER.into(),
        });
        let Some(picker) = self.picker_mut(target) else {
            return;
        };
        let selected = if picker.typing {
            OTHER.to_string()
        } else {
            current.clone().unwrap_or_default()
        };
        picker.select.update(cx, |s, cx| {
            s.set_items(SearchableVec::new(items), window, cx);
            s.set_selected_value(&selected, window, cx);
        });
        if !picker.typing {
            let value = current.unwrap_or_default();
            picker.input.update(cx, |i, cx| {
                if i.value() != value.as_str() {
                    i.set_value(value, window, cx)
                }
            });
        }
    }

    pub(super) fn refresh_pickers(&mut self, window: &mut Window, cx: &mut App) {
        let mut targets: Vec<Target> = self
            .cards
            .iter()
            .map(|c| Target::Provider(c.id.clone()))
            .collect();
        targets.extend(AiTask::ALL.into_iter().map(Target::Task));
        for target in targets {
            self.refresh_picker(&target, window, cx);
        }
    }

    /// A choice in the dropdown.
    fn pick(&mut self, target: &Target, id: String, window: &mut Window, cx: &mut Context<Self>) {
        if id == OTHER {
            if let Some(picker) = self.picker_mut(target) {
                picker.typing = true;
                let input = picker.input.clone();
                input.update(cx, |i, cx| i.focus(window, cx));
            }
            cx.notify();
            return;
        }
        if let Some(picker) = self.picker_mut(target) {
            picker.typing = false;
        }
        match target {
            Target::Provider(p) => self.set_field(p, Field::Model, id, cx),
            Target::Task(task) => self.set_task_model(*task, id, window, cx),
        }
        // Tasks that follow this provider show its new model.
        self.refresh_pickers(window, cx);
    }

    /// Reads the lists of every provider not read yet in this run.
    pub(super) fn load_catalogs(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let ids: Vec<String> = self
            .settings
            .providers
            .iter()
            .filter(|p| {
                !matches!(
                    self.catalog(&p.id, cx),
                    Some(Catalog::Ready(_) | Catalog::Loading)
                )
            })
            .map(|p| p.id.clone())
            .collect();
        for id in ids {
            self.load_catalog(&id, window, cx);
        }
    }

    pub(super) fn load_catalog(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(config) = self.config(id) else {
            return;
        };
        let id = id.to_string();
        cx.default_global::<Catalogs>()
            .0
            .insert(id.clone(), Catalog::Loading);
        cx.spawn_in(window, async move |this, cx| {
            let result = cx
                .background_spawn(async move {
                    inkora_ai::provider(config)
                        .models()
                        .map_err(|e| e.to_string())
                })
                .await;
            this.update_in(cx, |this, window, cx| {
                let catalog = match result {
                    Ok(models) => Catalog::Ready(models),
                    Err(e) => Catalog::Failed(e),
                };
                cx.default_global::<Catalogs>().0.insert(id, catalog);
                this.refresh_pickers(window, cx);
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    /// The selector, the refresh button and, when needed, the text field.
    pub(super) fn render_picker(
        &self,
        picker: &ModelPicker,
        provider: &ProviderConfig,
        id: impl Into<ElementId>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let catalog = self.catalog(&provider.id, cx);
        let loading = matches!(catalog, Some(Catalog::Loading));
        let no_list = matches!(&catalog, Some(Catalog::Ready(m)) if m.is_empty());
        let failed = match &catalog {
            Some(Catalog::Failed(e)) => Some(e.clone()),
            _ => None,
        };
        let provider_id = provider.id.clone();
        let refresh = Button::new(id)
            .small()
            .ghost()
            .icon(IconName::RefreshCw)
            .tooltip("Volver a leer la lista de modelos")
            .disabled(loading)
            .on_click(
                cx.listener(move |this, _, window, cx| this.load_catalog(&provider_id, window, cx)),
            );

        // Without a list, the name is typed; "Otro" adds the field under
        // the list.
        let field = if no_list || failed.is_some() {
            v_flex().child(Input::new(&picker.input).small())
        } else {
            v_flex()
                .gap_1p5()
                .child(
                    Select::new(&picker.select)
                        .small()
                        .search_placeholder("Buscar modelo")
                        .placeholder(if loading {
                            "Cargando modelos…"
                        } else {
                            "Elige un modelo"
                        }),
                )
                .when(picker.typing, |el| {
                    el.child(Input::new(&picker.input).small())
                })
        };
        let mut out = v_flex().gap_1p5().child(
            h_flex()
                .gap_1()
                .items_start()
                .child(field.flex_1().min_w_0())
                .child(refresh),
        );
        if loading {
            out = out.child(ui::help(format!(
                "Leyendo los modelos de {}…",
                provider.name
            )));
        } else if no_list {
            out = out.child(ui::help(format!(
                "{} no ofrece una lista: escribe el nombre del modelo.",
                provider.name
            )));
        } else if let Some(e) = failed {
            out = out.child(ui::callout(
                Tone::Warning,
                format!("No se pudo leer la lista de modelos ({e}). Escribe el nombre o pulsa ↻."),
            ));
        }
        out.into_any_element()
    }
}
