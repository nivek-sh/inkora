//! Import form: shown after picking or dropping a file. Probes the media in
//! the background while the user names the session and, optionally, writes
//! instructions for the AI.

use std::path::{Path, PathBuf};

use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::input::{Input, InputState, Textarea, TextareaState};
use gpui_kit::component::switch::Switch;
use gpui_kit::component::{ActiveTheme, Disableable, IconName, h_flex, v_flex};
use gpui_kit::prelude::*;
use gpui_kit::{
    Context, Entity, EventEmitter, FontWeight, IntoElement, Render, SharedString, Task, Window,
    div, px,
};
use inkora_core::{
    MediaInfo, MediaRef, Session, SessionId, SessionSource, TrackKind, TranscribeOptions,
};
use inkora_media::{FileFingerprint, ProbeError};

use crate::SharedStore;
use crate::transcript_panel::LANGUAGES;
use crate::ui::{self, Tone};

pub enum ImportEvent {
    /// `transcribe`: queue the transcription with these options.
    Imported {
        id: SessionId,
        transcribe: Option<TranscribeOptions>,
    },
    Cancelled,
}

enum Analysis {
    Running,
    Done {
        probe: Result<MediaInfo, ProbeError>,
        fingerprint: Option<FileFingerprint>,
    },
}

pub struct ImportForm {
    store: SharedStore,
    path: PathBuf,
    title: Entity<InputState>,
    brief: Entity<TextareaState>,
    analysis: Analysis,
    /// Transcribe right after importing, in the background.
    transcribe: bool,
    language: Option<String>,
    error: Option<SharedString>,
    _analysis_task: Task<()>,
}

impl EventEmitter<ImportEvent> for ImportForm {}

impl ImportForm {
    pub fn new(
        store: SharedStore,
        path: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let stem = path
            .file_stem()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_default();
        let title = cx.new(|cx| InputState::new(window, cx).default_value(stem));
        let brief = cx.new(|cx| {
            TextareaState::new(window, cx)
                .auto_grow(4, 12)
                .placeholder("Opcional: qué hay en el video y qué esperas de la IA.")
        });

        let p = path.clone();
        let analysis_task = cx.spawn(async move |this, cx| {
            let (probe, fingerprint) = cx
                .background_executor()
                .spawn(async move { (inkora_media::probe(&p), inkora_media::fingerprint(&p)) })
                .await;
            if let Err(e) = &fingerprint {
                tracing::warn!("fingerprint failed: {e}");
            }
            this.update(cx, |this, cx| {
                this.analysis = Analysis::Done {
                    probe,
                    fingerprint: fingerprint.ok(),
                };
                cx.notify();
            })
            .ok();
        });

        Self {
            store,
            path,
            title,
            brief,
            analysis: Analysis::Running,
            transcribe: true,
            language: Some("es".into()),
            error: None,
            _analysis_task: analysis_task,
        }
    }

    /// Import is allowed once the probe finished, unless ffprobe positively
    /// rejected the file. Without ffprobe the player supplies the duration.
    fn can_import(&self) -> bool {
        matches!(
            &self.analysis,
            Analysis::Done { probe, .. } if !matches!(probe, Err(ProbeError::Failed(_) | ProbeError::Parse(_)))
        )
    }

    fn import(&mut self, cx: &mut Context<Self>) {
        let Analysis::Done { probe, fingerprint } = &self.analysis else {
            return;
        };
        let title = self.title.read(cx).value().trim().to_string();
        let title = if title.is_empty() {
            "Sin título".to_string()
        } else {
            title
        };
        let mut media = MediaRef::new(self.path.clone());
        if let Some(fp) = fingerprint {
            media.size = Some(fp.size);
            media.fingerprint = Some(fp.hash.clone());
        }
        let mut session = Session::new(title, SessionSource::Imported, media);
        let tracks = match probe {
            Ok(info) => {
                session.duration = info.duration;
                info.tracks.as_slice()
            }
            Err(_) => &[],
        };
        let brief = self.brief.read(cx).value().to_string();
        let result = self
            .store
            .borrow_mut()
            .create_session(&session, tracks, Some(&brief));
        match result {
            Ok(_) => cx.emit(ImportEvent::Imported {
                id: session.id,
                transcribe: self.transcribe.then(|| TranscribeOptions {
                    language: self.language.clone(),
                }),
            }),
            Err(e) => {
                self.error = Some(format!("No se pudo guardar la sesión: {e}").into());
                cx.notify();
            }
        }
    }

    fn render_analysis(&self, cx: &Context<Self>) -> impl IntoElement + use<> {
        let theme = cx.theme();
        let (text, color) = match &self.analysis {
            Analysis::Running => ("Analizando el archivo…".to_string(), theme.muted_foreground),
            Analysis::Done {
                probe: Ok(info), ..
            } => (describe(info), theme.muted_foreground),
            Analysis::Done {
                probe: Err(e @ (ProbeError::NotFound | ProbeError::Spawn(_))),
                ..
            } => (
                format!("{e}. Se puede importar; la duración la dará el reproductor."),
                theme.warning,
            ),
            Analysis::Done { probe: Err(e), .. } => (e.to_string(), theme.danger),
        };
        div().text_xs().text_color(color).child(text)
    }
}

/// `30.0` → "30", `29.97…` → "29,97" (Spanish decimal comma).
fn format_fps(fps: f64) -> String {
    if (fps - fps.round()).abs() < 0.005 {
        format!("{fps:.0}")
    } else {
        format!("{fps:.2}").replace('.', ",")
    }
}

/// "1920×1080 · 29,97 fps · 2 pistas de audio · 12:03".
fn describe(info: &MediaInfo) -> String {
    let mut parts = Vec::new();
    if let Some(v) = info.tracks.iter().find(|t| t.kind == TrackKind::Video) {
        if let (Some(w), Some(h)) = (v.width, v.height) {
            parts.push(format!("{w}×{h}"));
        }
        if let Some(fps) = v.fps {
            parts.push(format!("{} fps", format_fps(fps)));
        }
    } else {
        parts.push("solo audio".into());
    }
    match info.audio_tracks().count() {
        0 => parts.push("sin audio".into()),
        1 => parts.push("1 pista de audio".into()),
        n => parts.push(format!("{n} pistas de audio")),
    }
    if let Some(d) = info.duration {
        parts.push(d.to_string());
    }
    parts.join(" · ")
}

fn file_name(path: &Path) -> String {
    path.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.display().to_string())
}

impl Render for ImportForm {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let languages = LANGUAGES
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

        div()
            .size_full()
            .flex()
            .justify_center()
            .overflow_hidden()
            .bg(ui::canvas())
            .child(
                v_flex()
                    .id("import-form")
                    .w_full()
                    .max_w(px(680.))
                    .h_full()
                    .overflow_y_scroll()
                    .gap_4()
                    .px_6()
                    .py_6()
                    .child(ui::section(
                        "Importar video",
                        Some("Revisa los datos y pulsa «Importar». Todo se puede cambiar después."),
                    ))
                    .child(
                        ui::card().child(
                            h_flex()
                                .gap_3()
                                .items_start()
                                .child(
                                    div()
                                        .size(px(36.))
                                        .flex_none()
                                        .rounded_lg()
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .bg(ui::accent_soft())
                                        .child(ui::icon(IconName::File, ui::accent())),
                                )
                                .child(
                                    v_flex()
                                        .flex_1()
                                        .min_w_0()
                                        .gap_0p5()
                                        .child(
                                            div()
                                                .truncate()
                                                .text_sm()
                                                .font_weight(FontWeight::SEMIBOLD)
                                                .child(file_name(&self.path)),
                                        )
                                        .child(self.render_analysis(cx))
                                        .child(ui::help(self.path.display().to_string()).truncate())
                                        .child(ui::help(
                                            "El video no se copia: Inkora guarda su ruta y una \
                                             huella para notar si se mueve o cambia.",
                                        )),
                                ),
                        ),
                    )
                    .child(
                        ui::card()
                            .gap_4()
                            .child(ui::field("Título", Input::new(&self.title), None))
                            .child(ui::field(
                                "Instrucciones para la IA (opcional)",
                                Textarea::new(&self.brief),
                                Some(
                                    "Ej.: «Se muestra un documento Word que me interesa literal, \
                                     sin resúmenes; recréalo a partir del video». Se pueden \
                                     cambiar desde la pestaña IA de la sesión."
                                        .into(),
                                ),
                            )),
                    )
                    .child(
                        ui::card()
                            .child(
                                h_flex()
                                    .gap_4()
                                    .items_center()
                                    .child(ui::card_title(
                                        "Transcribir al importar",
                                        Some(
                                            "En segundo plano y en este equipo: puedes seguir \
                                             tomando notas, abrir otra sesión o minimizar Inkora.",
                                        ),
                                    ))
                                    .child(
                                        Switch::new("transcribe")
                                            .checked(self.transcribe)
                                            .on_click(cx.listener(
                                                |this, checked: &bool, _, cx| {
                                                    this.transcribe = *checked;
                                                    cx.notify();
                                                },
                                            )),
                                    ),
                            )
                            .when(self.transcribe, |el| {
                                el.child(ui::field(
                                    "Idioma del audio",
                                    ui::segmented("import-lang", languages),
                                    None,
                                ))
                            }),
                    )
                    .children(self.error.clone().map(|e| ui::callout(Tone::Danger, e)))
                    .child(
                        h_flex()
                            .gap_2()
                            .justify_end()
                            .pb_4()
                            .child(Button::new("cancel").outline().label("Cancelar").on_click(
                                cx.listener(|_, _, _, cx| cx.emit(ImportEvent::Cancelled)),
                            ))
                            .child(
                                Button::new("import")
                                    .primary()
                                    .label("Importar")
                                    .disabled(!self.can_import())
                                    .on_click(cx.listener(|this, _, _, cx| this.import(cx))),
                            ),
                    ),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::format_fps;

    #[test]
    fn fps_reads_naturally() {
        assert_eq!(format_fps(30.0), "30");
        assert_eq!(format_fps(30_000.0 / 1001.0), "29,97");
        assert_eq!(format_fps(25.0), "25");
        assert_eq!(format_fps(59.94), "59,94");
    }
}
