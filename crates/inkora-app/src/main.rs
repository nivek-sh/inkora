// Release builds are GUI apps: no console window behind them.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod ai_panel;
mod child_window;
mod import;
mod jobs;
mod session_view;
mod settings_view;
mod transcript_panel;
mod ui;
mod win;
mod workspace;

use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;

use gpui_kit::component::ActiveTheme;
use gpui_kit::*;
use inkora_store::Store;
use tracing_subscriber::EnvFilter;

/// The database lives on the UI thread; views share it.
pub type SharedStore = Rc<RefCell<Store>>;

fn open_store() -> Result<(PathBuf, Store), String> {
    let root = Store::default_root().map_err(|e| e.to_string())?;
    tracing::info!("data folder: {}", root.display());
    let store = Store::open(&root).map_err(|e| format!("{e} ({})", root.display()))?;
    Ok((root, store))
}

/// Shown instead of the workspace when the database cannot be opened.
struct FatalError(SharedString);

impl Render for FatalError {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .size_full()
            .flex()
            .items_center()
            .justify_center()
            .p_8()
            .bg(cx.theme().background)
            .text_color(cx.theme().danger)
            .child(format!("Inkora no pudo abrir su base de datos: {}", self.0))
    }
}

fn main() {
    tracing_subscriber::fmt()
        .with_env_filter(
            EnvFilter::try_from_default_env().unwrap_or_else(|_| "info,whisper_rs=warn".into()),
        )
        .init();

    let store = open_store();
    // `inkora <video>` opens the import form for that file.
    let import = std::env::args_os().nth(1).map(std::path::PathBuf::from);

    gpui_kit::application()
        .with_assets(gpui_kit::assets::Assets)
        .run(move |cx| {
            gpui_kit::init(cx);
            ui::apply_theme(cx);

            let options = WindowOptions {
                window_bounds: Some(WindowBounds::centered(None, size(px(1400.), px(860.)), cx)),
                ..Default::default()
            };
            let result = match store {
                Ok((root, store)) => {
                    // Background work lives as long as the app, not a window or a session.
                    let jobs = cx.new(|cx| jobs::Jobs::new(root, &store, cx));
                    let store = Rc::new(RefCell::new(store));
                    gpui_kit::open_window(options, cx, |window, cx| {
                        window.set_window_title("Inkora");
                        cx.new(|cx| workspace::Workspace::new(store, jobs, import, window, cx))
                    })
                    .map(|_| ())
                }
                Err(e) => {
                    tracing::error!("store: {e}");
                    gpui_kit::open_window(options, cx, |window, cx| {
                        window.set_window_title("Inkora");
                        cx.new(|_| FatalError(e.into()))
                    })
                    .map(|_| ())
                }
            };
            result.expect("failed to open the main window");
        });
}
