use std::path::PathBuf;

use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::{ActiveTheme, Disableable, v_flex};
use gpui_kit::prelude::*;
use gpui_kit::{
    Context, Entity, ExternalPaths, FontWeight, IntoElement, PathPromptOptions, PromptLevel,
    Render, SharedString, Subscription, Window, div, px,
};
use inkora_core::SessionId;
use inkora_store::SessionSummary;

use crate::SharedStore;
use crate::import::{ImportEvent, ImportForm};
use crate::jobs::{JobState, Jobs, JobsEvent, list_badge};
use crate::session_view::{SessionEvent, SessionView};
use crate::settings_view::{SettingsEvent, SettingsView};
use crate::win::{self, Taskbar};

enum Main {
    Welcome,
    Import(Entity<ImportForm>),
    Session(Entity<SessionView>),
    /// AI settings, and the session to go back to.
    Settings(Entity<SettingsView>, Option<SessionId>),
}

/// Main window: the session list on the left and, on the right, the import
/// form or the open session.
pub struct Workspace {
    store: SharedStore,
    jobs: Entity<Jobs>,
    taskbar: Taskbar,
    sessions: Vec<SessionSummary>,
    main: Main,
    error: Option<SharedString>,
    _main_subscription: Option<Subscription>,
    _subscriptions: Vec<Subscription>,
}

impl Workspace {
    /// `import` (a path given on the command line) opens the import form;
    /// otherwise the most recent session is reopened.
    pub fn new(
        store: SharedStore,
        jobs: Entity<Jobs>,
        import: Option<PathBuf>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let subscriptions = vec![
            cx.observe_in(&jobs, window, |this, _, window, cx| {
                this.update_taskbar(window, cx);
                cx.notify();
            }),
            cx.subscribe_in(&jobs, window, |_, _, event: &JobsEvent, window, _| {
                // Finished while the user was elsewhere: flash the taskbar button.
                if matches!(event, JobsEvent::Ended) && !window.is_window_active() {
                    win::flash(window);
                }
            }),
        ];
        confirm_close_while_working(jobs.clone(), window, cx);
        let mut this = Self {
            store,
            jobs,
            taskbar: Taskbar::new(),
            sessions: Vec::new(),
            main: Main::Welcome,
            error: None,
            _main_subscription: None,
            _subscriptions: subscriptions,
        };
        this.update_taskbar(window, cx);
        this.refresh_sessions();
        if let Some(path) = import {
            this.start_import(path, window, cx);
        } else if let Some(first) = this.sessions.first().map(|s| s.id) {
            this.open_session(first, window, cx);
        }
        this
    }

    /// Progress on the taskbar button, visible with the window minimized.
    fn update_taskbar(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let fraction = self.jobs.read(cx).running().map(|(_, f)| f);
        self.taskbar.set(window, fraction);
    }

    fn refresh_sessions(&mut self) {
        match self.store.borrow().list_sessions() {
            Ok(list) => self.sessions = list,
            Err(e) => self.error = Some(format!("No se pudo leer las sesiones: {e}").into()),
        }
    }

    fn active_session(&self, cx: &Context<Self>) -> Option<SessionId> {
        match &self.main {
            Main::Session(view) => Some(view.read(cx).session().id),
            Main::Settings(_, back) => *back,
            _ => None,
        }
    }

    fn set_main(&mut self, main: Main, subscription: Option<Subscription>, cx: &mut Context<Self>) {
        // The native video window must disappear now, not when GPUI drops the view.
        if let Main::Session(view) = &self.main {
            view.update(cx, |view, _| view.shutdown());
        }
        self.main = main;
        self._main_subscription = subscription;
        cx.notify();
    }

    fn pick_file(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let rx = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("Importar video".into()),
        });
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(paths))) = rx.await else {
                return;
            };
            if let Some(path) = paths.into_iter().next() {
                this.update_in(cx, |this, window, cx| this.start_import(path, window, cx))
                    .ok();
            }
        })
        .detach();
    }

    fn start_import(&mut self, path: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        if !path.is_file() {
            self.error = Some(format!("No es un archivo: {}", path.display()).into());
            cx.notify();
            return;
        }
        self.error = None;
        let store = self.store.clone();
        let form = cx.new(|cx| ImportForm::new(store, path, window, cx));
        let sub = cx.subscribe_in(&form, window, |this, _, event, window, cx| match event {
            ImportEvent::Imported { id, transcribe } => {
                if let Some(options) = transcribe {
                    let (id, options) = (*id, options.clone());
                    this.jobs
                        .update(cx, |jobs, cx| jobs.transcribe(id, options, false, cx));
                }
                this.refresh_sessions();
                this.open_session(*id, window, cx);
            }
            ImportEvent::Cancelled => this.back_to_last(window, cx),
        });
        window.set_window_title("Inkora · Importar");
        self.set_main(Main::Import(form), Some(sub), cx);
    }

    /// After cancelling an import: the most recent session, or the welcome.
    fn back_to_last(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        match self.sessions.first().map(|s| s.id) {
            Some(id) => self.open_session(id, window, cx),
            None => {
                window.set_window_title("Inkora");
                self.set_main(Main::Welcome, None, cx);
            }
        }
    }

    fn open_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let back = self.active_session(cx);
        window.set_window_title("Inkora · Ajustes de IA");
        let store = self.store.clone();
        let jobs = self.jobs.clone();
        let view = cx.new(|cx| SettingsView::new(store, jobs, window, cx));
        let sub = cx.subscribe_in(
            &view,
            window,
            move |this, _, event, window, cx| match event {
                SettingsEvent::Close => match back {
                    Some(id) => this.open_session(id, window, cx),
                    None => this.back_to_last(window, cx),
                },
            },
        );
        self.set_main(Main::Settings(view, back), Some(sub), cx);
    }

    fn open_session(&mut self, id: SessionId, window: &mut Window, cx: &mut Context<Self>) {
        let loaded = self.store.borrow().session(id);
        let session = match loaded {
            Ok(Some(session)) => session,
            Ok(None) => {
                self.error = Some("La sesión ya no existe.".into());
                self.refresh_sessions();
                cx.notify();
                return;
            }
            Err(e) => {
                self.error = Some(format!("No se pudo abrir la sesión: {e}").into());
                cx.notify();
                return;
            }
        };
        self.error = None;
        // Close the current player first so two never play at once.
        self.set_main(Main::Welcome, None, cx);
        window.set_window_title(&format!("Inkora · {}", session.title));
        let store = self.store.clone();
        let jobs = self.jobs.clone();
        let view = cx.new(|cx| SessionView::new(store, jobs, session, window, cx));
        let sub = cx.subscribe_in(&view, window, |this, _, event, window, cx| match event {
            SessionEvent::Changed => {
                this.refresh_sessions();
                cx.notify();
            }
            SessionEvent::Deleted => {
                this.refresh_sessions();
                this.back_to_last(window, cx);
            }
            SessionEvent::OpenSettings => this.open_settings(window, cx),
        });
        self.refresh_sessions();
        self.set_main(Main::Session(view), Some(sub), cx);
    }

    fn render_sidebar(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let theme = cx.theme();
        let active = self.active_session(cx);
        let jobs = self.jobs.read(cx);
        let rows = self.sessions.iter().enumerate().map(|(i, s)| {
            let id = s.id;
            let is_active = active == Some(id);
            let transcript = jobs.state(id);
            let analysis = jobs.analysis(id);
            let badge = list_badge(transcript, analysis);
            // The state the badge talks about.
            let shown = match transcript {
                Some(s) if list_badge(Some(s), None).is_some() => Some(s),
                _ => analysis,
            };
            let badge_color = match shown {
                Some(JobState::Failed(_)) => theme.danger,
                Some(JobState::Cancelled { .. } | JobState::Paused { .. }) => {
                    theme.muted_foreground
                }
                Some(JobState::Waiting(_)) => theme.warning,
                _ => theme.primary,
            };
            let mut meta = Vec::new();
            if let Some(d) = s.duration {
                meta.push(d.to_string());
            }
            meta.push(match s.note_count {
                1 => "1 nota".to_string(),
                n => format!("{n} notas"),
            });
            v_flex()
                .id(("session", i))
                .w_full()
                .min_w_0()
                .px_2()
                .py_1()
                .rounded_md()
                .cursor_pointer()
                .when(is_active, |el| el.bg(theme.sidebar_accent))
                .when(!is_active, |el| el.hover(|s| s.bg(theme.muted)))
                .on_click(cx.listener(move |this, _, window, cx| {
                    if this.active_session(cx) != Some(id) {
                        this.open_session(id, window, cx);
                    }
                }))
                .child(div().truncate().text_sm().child(s.title.clone()))
                .child(
                    div()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child(meta.join(" · ")),
                )
                .children(badge.map(|b| div().text_xs().text_color(badge_color).child(b)))
        });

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
                    .label("Grabar")
                    .disabled(true)
                    .tooltip("Grabación con libobs: fase 4"),
            )
            .child(
                Button::new("import")
                    .primary()
                    .label("Importar video")
                    .on_click(cx.listener(|this, _, window, cx| this.pick_file(window, cx))),
            )
            .child(
                Button::new("ai-settings")
                    .ghost()
                    .label("Ajustes de IA")
                    .on_click(cx.listener(|this, _, window, cx| this.open_settings(window, cx))),
            )
            .child(
                div()
                    .mt_4()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child("SESIONES"),
            )
            .child(
                v_flex()
                    .id("sessions")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .gap_1()
                    .when(self.sessions.is_empty(), |el| {
                        el.child(
                            div()
                                .text_sm()
                                .text_color(theme.muted_foreground)
                                .child("Todavía no hay sesiones."),
                        )
                    })
                    .children(rows),
            )
    }

    fn render_welcome(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let theme = cx.theme();
        v_flex()
            .size_full()
            .items_center()
            .justify_center()
            .gap_3()
            .child(
                div()
                    .text_lg()
                    .font_weight(FontWeight::MEDIUM)
                    .child("Importa un video para empezar"),
            )
            .child(
                div()
                    .text_sm()
                    .text_color(theme.muted_foreground)
                    .child("Usa «Importar video» o arrastra el archivo a esta ventana."),
            )
    }
}

impl Render for Workspace {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let main = match &self.main {
            Main::Welcome => self.render_welcome(cx).into_any_element(),
            Main::Import(form) => form.clone().into_any_element(),
            Main::Session(view) => view.clone().into_any_element(),
            Main::Settings(view, _) => view.clone().into_any_element(),
        };
        let sidebar = self.render_sidebar(cx);
        let theme = cx.theme();
        let drop_target = theme.drop_target;

        div()
            .id("workspace")
            .size_full()
            .flex()
            .bg(theme.background)
            .text_color(theme.foreground)
            .drag_over::<ExternalPaths>(move |style, _, _, _| style.bg(drop_target))
            .on_drop(cx.listener(|this, paths: &ExternalPaths, window, cx| {
                if let Some(path) = paths.paths().first() {
                    this.start_import(path.clone(), window, cx);
                }
            }))
            .child(sidebar)
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .children(self.error.clone().map(|e| {
                        div()
                            .px_4()
                            .py_2()
                            .text_sm()
                            .bg(theme.danger)
                            .text_color(theme.danger_foreground)
                            .child(e)
                    }))
                    .child(div().flex_1().min_h_0().child(main)),
            )
    }
}

/// Closing the window stops the transcription (it resumes on the next
/// start). Offers to minimize instead, so it keeps going.
fn confirm_close_while_working(
    jobs: Entity<Jobs>,
    window: &mut Window,
    cx: &mut Context<Workspace>,
) {
    window.on_window_should_close(cx, move |window, cx| {
        if !jobs.read(cx).any_active() {
            return true;
        }
        let answer = window.prompt(
            PromptLevel::Warning,
            "Hay trabajo en segundo plano",
            Some(
                "Si cierras Inkora, la transcripción o el análisis se detiene y continúa \
                 donde quedó la próxima vez que lo abras. Minimizado sigue trabajando.",
            ),
            &["Minimizar", "Cerrar de todos modos", "Cancelar"],
            cx,
        );
        let jobs = jobs.clone();
        window
            .spawn(cx, async move |cx| match answer.await {
                Ok(0) => {
                    cx.update(|window, _| window.minimize_window()).ok();
                }
                Ok(1) => {
                    cx.update(|_, cx| {
                        // Stop the worker cleanly (it saves its state) before quitting.
                        jobs.update(cx, |jobs, _| jobs.shutdown());
                        cx.quit();
                    })
                    .ok();
                }
                _ => {}
            })
            .detach();
        false
    });
}
