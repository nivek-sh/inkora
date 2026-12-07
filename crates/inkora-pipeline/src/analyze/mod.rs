//! The analysis stage. In order, saving after each step so a restart or a
//! usage-limit pause goes on where it stopped:
//!
//! 1. Visual index: one pass over the video finds where the screen changes
//!    (local, cached).
//! 2. Plan: the session instructions interpreted; the user confirms it.
//! 3. Map: chapters and moments from transcript, notes and changes.
//! 4. Screens: for each moment that needs the screen, screenshots before and
//!    after, OCR, and a vision model naming the control used; the control is
//!    highlighted on a copy of the screenshot.
//! 5. Summary, 6. guide, 7. outputs the instructions ask for (custom, or
//!    literal: a document shown on screen copied word by word, see
//!    [`literal`]).

mod ai;
mod answers;
mod literal;
mod material;
mod visual;

use std::fmt;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;

use anyhow::{Context, Result, bail};
use inkora_ai::{AiSettings, AiTask, Request};
use inkora_core::{
    Block, BriefPlan, Chapter, Document, Guide, GuideStep, JobStage, MediaTime, Moment, OutputKind,
    PlannedOutput, Session, SessionId, SessionMap, Summary, SummarySection, TimedText, Timestamp,
    TranscriptSegment, VisualFinding,
};
use inkora_store::Store;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use self::ai::Ai;
use self::answers::*;
use self::material::*;
use crate::transcribe::Outcome;
use crate::{Event, Shared, Step};

/// Bump when the analysis changes in a way the prompts' text does not show.
pub const PROMPTS_VERSION: u32 = 1;

/// Transcript text per map request.
const MAP_WINDOW_CHARS: usize = 60_000;
/// At most this many moments get screenshots and a vision call.
const MAX_VISUAL_MOMENTS: usize = 40;

/// What the analysis is doing, for the progress line.
#[derive(Debug, Clone, PartialEq)]
pub enum AnalyzeStep {
    /// Looking for changes on screen.
    Visual,
    /// Interpreting the session instructions.
    Plan,
    /// Chapters and moments, part `part` of `parts`.
    Map {
        part: usize,
        parts: usize,
    },
    /// Screenshots, OCR and vision for moment `done` of `total`.
    Screens {
        done: usize,
        total: usize,
    },
    Summary,
    Guide,
    /// An output the instructions ask for.
    Output {
        title: String,
    },
    /// A document copied from the screen.
    Copy {
        title: String,
        phase: CopyPhase,
    },
}

/// Where the copy of a document shown on screen is.
#[derive(Debug, Clone, PartialEq)]
pub enum CopyPhase {
    /// Taking frames and reading them with the OCR.
    Frames { done: usize, total: usize },
    /// Finding the document on screen.
    Locate,
    /// Setting aside the captures that show something else, group `done`
    /// of `total`.
    Screen { done: usize, total: usize },
    /// Copying it, batch `done` of `total`.
    Read { done: usize, total: usize },
    /// Cleaning the copy, part `done` of `total`.
    Review { done: usize, total: usize },
    /// Checking doubts again on the captures.
    Verify { done: usize, total: usize },
}

/// Why the analysis stops before the end without failing.
#[derive(Debug)]
pub(crate) enum Stop {
    /// Usage limit or provider down: goes on by itself at `until`.
    Paused { until: Timestamp, reason: String },
    /// The user has to do something; the text says what.
    Waiting(String),
}

impl fmt::Display for Stop {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Paused { reason, .. } => write!(f, "{reason}"),
            Self::Waiting(reason) => write!(f, "{reason}"),
        }
    }
}

impl std::error::Error for Stop {}

pub fn load_ai_settings(store: &Store) -> AiSettings {
    store
        .setting_json::<AiSettings>(inkora_ai::settings::SETTINGS_KEY)
        .ok()
        .flatten()
        .map(AiSettings::with_builtins)
        .unwrap_or_default()
}

pub fn save_ai_settings(store: &Store, settings: &AiSettings) -> Result<()> {
    Ok(store.set_setting_json(inkora_ai::settings::SETTINGS_KEY, settings)?)
}

/// The resume state without output `index` of the plan, so the next run
/// makes it again.
pub(crate) fn forget_output(state: Option<&str>, index: usize) -> String {
    let mut state: ResumeState = state
        .and_then(|s| serde_json::from_str(s).ok())
        .unwrap_or_default();
    let prefix = format!("output:{index}");
    state
        .done
        .retain(|k| k != &prefix && !k.starts_with(&format!("{prefix}:")));
    state.keep = true;
    serde_json::to_string(&state).unwrap_or_default()
}

/// Saved in the job row: the steps already finished.
#[derive(Debug, Default, Serialize, Deserialize)]
struct ResumeState {
    done: Vec<String>,
    /// Asked to redo one output only: the next run keeps the other steps
    /// even if the inputs changed meanwhile, instead of starting over.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    keep: bool,
}

#[derive(Default)]
pub(crate) struct AnalyzeStage;

/// Everything a run needs, loaded once.
struct Run<'a> {
    shared: &'a Shared,
    id: SessionId,
    cancel: &'a AtomicBool,
    session: Session,
    session_dir: PathBuf,
    segments: Vec<TranscriptSegment>,
    notes: Vec<inkora_core::Note>,
    settings: AiSettings,
    ai: Ai,
    state: ResumeState,
}

impl AnalyzeStage {
    pub(crate) fn run(
        &mut self,
        shared: &Shared,
        id: SessionId,
        cancel: &Arc<AtomicBool>,
    ) -> Result<Outcome> {
        // The transcript comes first when it is still being made.
        {
            let q = shared.queue.lock().unwrap();
            if q.pending.contains(&(id, JobStage::Transcribe)) {
                return Ok(Outcome::Deferred);
            }
        }
        let (session, segments, notes, brief, settings) = {
            let store = shared.store();
            let Some(session) = store.session(id)? else {
                return Ok(Outcome::Skipped);
            };
            (
                session,
                store.transcript_with_words(id)?,
                store.notes(id)?,
                store.brief(id)?,
                load_ai_settings(&store),
            )
        };
        if !session.media.path.is_file() {
            bail!("no se encuentra el video: {}", session.media.path.display());
        }
        let session_dir = shared.root.join("sessions").join(id.to_string());
        let ai = Ai::from_settings(&settings, &session_dir.join("work").join("ai"))?;
        let input_hash = input_hash(&session, &segments, &notes, brief.as_ref(), &ai, &settings);
        let state: ResumeState = {
            let store = shared.store();
            let saved = |store: &Store| -> Result<ResumeState> {
                Ok(store
                    .job(id, JobStage::Analyze)?
                    .and_then(|j| j.state)
                    .and_then(|s| serde_json::from_str(&s).ok())
                    .unwrap_or_default())
            };
            if saved(&store)?.keep {
                store.adopt_input_hash(id, JobStage::Analyze, &input_hash)?;
            }
            store.start_job(id, JobStage::Analyze, &input_hash)?;
            let mut state = saved(&store)?;
            state.keep = false;
            state
        };
        let mut run = Run {
            shared,
            id,
            cancel,
            session,
            session_dir,
            segments,
            notes,
            settings,
            ai,
            state,
        };
        run.go(brief)?;
        Ok(Outcome::Done)
    }
}

impl Run<'_> {
    fn progress(&self, step: AnalyzeStep, fraction: f32) {
        self.shared.emit(Event::Progress {
            session: self.id,
            stage: JobStage::Analyze,
            step: Step::Analyze(step),
            fraction,
        });
    }

    fn is_done(&self, step: &str) -> bool {
        self.state.done.iter().any(|s| s == step)
    }

    fn mark_done(&mut self, step: &str, fraction: f32) -> Result<()> {
        self.state.done.push(step.to_string());
        self.shared.store().update_job_progress(
            self.id,
            JobStage::Analyze,
            fraction,
            Some(&serde_json::to_string(&self.state)?),
        )?;
        Ok(())
    }

    fn duration(&self) -> Option<MediaTime> {
        self.session.duration
    }

    fn duration_text(&self) -> String {
        self.duration()
            .map_or_else(|| "desconocida".into(), |d| d.to_string())
    }

    fn request(&self, step: &str, prompt: String) -> Result<Request> {
        Ok(Request::new(SYSTEM, prompt, &self.ai.work_dir(step)?))
    }

    fn save<T: Serialize>(
        &self,
        kind: OutputKind,
        title: &str,
        body: &T,
        brief: Option<inkora_core::BriefId>,
        task: AiTask,
    ) -> Result<()> {
        let config = self.ai.for_task(task).config();
        self.shared.store().save_output(
            self.id,
            kind,
            title,
            body,
            brief,
            Some(&config.name),
            config.model.as_deref(),
        )?;
        self.shared.emit(Event::OutputsUpdated(self.id));
        Ok(())
    }

    fn go(&mut self, brief: Option<inkora_core::Brief>) -> Result<()> {
        // 1. Where the screen changes.
        self.progress(AnalyzeStep::Visual, 0.0);
        let index = visual::visual_index(
            &self.session.media.path,
            self.duration(),
            &self.session_dir.join("work").join("visual.json"),
            &media_key(&self.session),
            self.cancel,
            |p| self.progress(AnalyzeStep::Visual, 0.1 * p),
        )?;

        // 2. The instructions, as a plan the user confirms.
        let plan = match &brief {
            Some(brief) => {
                let saved: Option<BriefPlan> = self
                    .shared
                    .store()
                    .brief_plan(brief.id)?
                    .and_then(|j| serde_json::from_str(&j).ok());
                let plan = match saved {
                    Some(plan) => plan,
                    None => {
                        self.progress(AnalyzeStep::Plan, 0.1);
                        let plan = self.make_plan(&brief.text)?;
                        self.shared
                            .store()
                            .set_brief_plan(brief.id, Some(&serde_json::to_string(&plan)?))?;
                        self.shared.emit(Event::OutputsUpdated(self.id));
                        plan
                    }
                };
                if !plan.confirmed {
                    return Err(Stop::Waiting(
                        "Revisa cómo se entendieron las instrucciones y confírmalo para seguir."
                            .into(),
                    )
                    .into());
                }
                Some(plan)
            }
            None => None,
        };
        let brief_id = brief.as_ref().map(|b| b.id);
        let focus = plan
            .as_ref()
            .map(|p| focus_text(&p.focus, &p.ignore))
            .unwrap_or_default();

        // 3. Chapters and moments.
        let mut map = if self.is_done("map") {
            self.latest::<SessionMap>(OutputKind::Map)?
        } else {
            let map = self.make_map(&index, &focus)?;
            self.save(OutputKind::Map, "Mapa", &map, brief_id, AiTask::Map)?;
            self.mark_done("map", 0.3)?;
            map
        };

        // 4. Screens.
        if !self.is_done("screens") {
            self.screens(&mut map, &index, brief_id)?;
            self.mark_done("screens", 0.75)?;
        }

        // 5. Summary.
        if !self.is_done("summary") {
            self.progress(AnalyzeStep::Summary, 0.75);
            let summary = self.make_summary(&map, &focus)?;
            let title = summary.title.clone();
            self.save(
                OutputKind::Summary,
                &title,
                &summary,
                brief_id,
                AiTask::Summary,
            )?;
            self.mark_done("summary", 0.83)?;
        }

        // 6. Guide, when something is done on screen.
        let has_actions = map.moments.iter().any(visual::wants_frames);
        if has_actions && !self.is_done("guide") {
            self.progress(AnalyzeStep::Guide, 0.83);
            let guide = self.make_guide(&map, &focus)?;
            let title = guide.title.clone();
            self.save(OutputKind::Guide, &title, &guide, brief_id, AiTask::Guide)?;
            self.mark_done("guide", 0.9)?;
        }

        // 7. What the instructions ask for.
        if let Some(plan) = &plan {
            let count = plan.outputs.len();
            for (i, out) in plan.outputs.iter().enumerate() {
                // A copied document also depends on who reads and reviews it
                // and on its own prompts: changing them redoes only it.
                let literal = (out.kind == OutputKind::Literal).then(|| {
                    literal::literal_key(
                        out,
                        &self.ai.literal_fingerprint(),
                        self.settings.ocr_language.as_deref(),
                    )
                });
                let key = match &literal {
                    Some(k) => format!("output:{i}:{k}"),
                    None => format!("output:{i}"),
                };
                if self.is_done(&key) {
                    continue;
                }
                let fraction = 0.9 + 0.1 * i as f32 / count as f32;
                let span = 0.1 / count as f32;
                self.progress(
                    AnalyzeStep::Output {
                        title: out.title.clone(),
                    },
                    fraction,
                );
                let (doc, task) = match &literal {
                    Some(k) => (
                        self.make_literal_document(i, out, k, &index, fraction, span)?,
                        AiTask::ReadScreen,
                    ),
                    None => (self.make_custom(out, &map, &focus)?, AiTask::Custom),
                };
                self.save(out.kind, &out.title, &doc, brief_id, task)?;
                // A redone output replaces the mark of the previous one.
                let prefix = format!("output:{i}");
                self.state
                    .done
                    .retain(|k| k != &prefix && !k.starts_with(&format!("{prefix}:")));
                self.mark_done(&key, fraction + span)?;
            }
        }
        Ok(())
    }

    fn latest<T: serde::de::DeserializeOwned>(&self, kind: OutputKind) -> Result<T> {
        self.shared
            .store()
            .latest_output(self.id, kind)?
            .and_then(|o| o.parse())
            .with_context(|| format!("falta el resultado «{}»", kind.as_str()))
    }

    fn make_plan(&self, brief: &str) -> Result<BriefPlan> {
        let prompt = render(
            PLAN,
            &[
                ("title", &self.session.title),
                ("brief", brief),
                ("duration", &self.duration_text()),
            ],
        );
        let request = self
            .request("plan", prompt)?
            .with_schema("plan", plan_schema());
        let (a, _) = self.ai.json::<PlanAnswer>(
            self.shared,
            self.id,
            "plan",
            self.ai.for_task(AiTask::Plan),
            request,
            self.cancel,
        )?;
        let d = self.duration();
        Ok(BriefPlan {
            understanding: a.understanding,
            focus: a.focus,
            ignore: a.ignore,
            outputs: a
                .outputs
                .into_iter()
                .filter(|o| !o.title.trim().is_empty())
                .map(|o| PlannedOutput {
                    kind: o.kind(),
                    start: opt_time(&o.start, d),
                    end: opt_time(&o.end, d),
                    title: o.title.trim().to_string(),
                    instructions: o.instructions,
                })
                .collect(),
            questions: a.questions,
            confirmed: false,
        })
    }

    fn make_map(&self, index: &visual::VisualIndex, focus: &str) -> Result<SessionMap> {
        let windows = transcript_windows(&self.segments, None, MAP_WINDOW_CHARS);
        let parts = windows.len();
        let d = self.duration();
        let mut map = SessionMap::default();
        for (i, (text, start, end)) in windows.iter().enumerate() {
            self.progress(
                AnalyzeStep::Map { part: i, parts },
                0.12 + 0.18 * i as f32 / parts as f32,
            );
            // The last window runs to the end of the video (screen-only tails).
            let range = if parts == 1 {
                None
            } else if i + 1 == parts {
                Some((*start, d.unwrap_or(*end)))
            } else {
                Some((*start, *end))
            };
            let part = if parts > 1 {
                format!(
                    " (parte {} de {parts}: {}–{})",
                    i + 1,
                    start,
                    range.map_or(*end, |r| r.1)
                )
            } else {
                String::new()
            };
            let prompt = render(
                MAP,
                &[
                    ("title", &self.session.title),
                    ("duration", &self.duration_text()),
                    ("part", &part),
                    ("focus", focus),
                    (
                        "transcript",
                        if text.is_empty() {
                            "(sin transcripción)"
                        } else {
                            text
                        },
                    ),
                    ("notes", &notes_text(&self.notes, range)),
                    ("changes", &changes_text(&index.changes, range, 300)),
                ],
            );
            let request = self
                .request("mapa", prompt)?
                .with_schema("map", map_schema());
            let (a, _) = self.ai.json::<MapAnswer>(
                self.shared,
                self.id,
                "mapa",
                self.ai.for_task(AiTask::Map),
                request,
                self.cancel,
            )?;
            for c in a.chapters {
                if let (Some(s), Some(e)) = (time(&c.start, d), time(&c.end, d)) {
                    map.chapters.push(Chapter {
                        start: s,
                        end: e.max(s),
                        title: c.title,
                        summary: c.summary,
                    });
                }
            }
            for m in a.moments {
                let Some(t) = time(&m.t, d) else { continue };
                let t = refine_time(&self.segments, t, m.quote.as_deref());
                let start = time(&m.start, d).unwrap_or(t).min(t);
                let end = time(&m.end, d).unwrap_or(t).max(t);
                map.moments.push(Moment {
                    t,
                    start,
                    end,
                    kind: m.kind(),
                    title: m.title,
                    detail: m.detail,
                    on_screen: m.on_screen,
                    visual: None,
                });
            }
        }
        map.chapters.sort_by_key(|c| c.start);
        map.moments.sort_by_key(|m| m.t);
        map.moments
            .dedup_by(|a, b| a.t == b.t && a.title == b.title);
        Ok(map)
    }

    fn screens(
        &mut self,
        map: &mut SessionMap,
        index: &visual::VisualIndex,
        brief: Option<inkora_core::BriefId>,
    ) -> Result<()> {
        let mut wanted: Vec<usize> = (0..map.moments.len())
            .filter(|&i| visual::wants_frames(&map.moments[i]))
            .collect();
        // Moments that can only be understood on screen go first.
        wanted.sort_by_key(|&i| (!map.moments[i].on_screen, i));
        wanted.truncate(MAX_VISUAL_MOMENTS);
        wanted.sort_unstable();
        let total = wanted.len();
        let lang = self
            .settings
            .ocr_language
            .clone()
            .or_else(|| Some("es".into()));
        // Each change on screen belongs to one moment: the first to use it.
        let mut claimed: Vec<MediaTime> = map
            .moments
            .iter()
            .filter_map(|m| m.visual.as_ref().and(Some(m.t)))
            .collect();
        for (done, &i) in wanted.iter().enumerate() {
            self.progress(
                AnalyzeStep::Screens { done, total },
                0.3 + 0.45 * done as f32 / total.max(1) as f32,
            );
            if map.moments[i].visual.is_some() {
                continue;
            }
            let free: Vec<inkora_vision::VisualChange> = index
                .changes
                .iter()
                .filter(|c| {
                    !claimed
                        .iter()
                        .any(|t| c.t.as_millis().abs_diff(t.as_millis()) < 1000)
                })
                .copied()
                .collect();
            let (finding, acted_at) = self.look_at(&map.moments[i], &free, lang.as_deref())?;
            // When the screen changed, the action is right then: links
            // open just before it, whatever the words said.
            if let Some((t, used)) = acted_at {
                claimed.extend(used);
                let m = &mut map.moments[i];
                m.t = t;
                m.start = m.start.min(t);
                m.end = m.end.max(t);
            }
            map.moments[i].visual = finding;
            // Saved after each moment: a pause loses nothing.
            self.save(OutputKind::Map, "Mapa", map, brief, AiTask::Vision)?;
        }
        Ok(())
    }

    /// Screenshots, OCR and the vision model for one moment, using the
    /// changes no other moment took. Also returns the instant just before
    /// the screen changed, if it did, and the changes used.
    #[allow(clippy::type_complexity)]
    fn look_at(
        &self,
        m: &Moment,
        changes: &[inkora_vision::VisualChange],
        lang: Option<&str>,
    ) -> Result<(Option<VisualFinding>, Option<(MediaTime, Vec<MediaTime>)>)> {
        let media = &self.session.media.path;
        let (before_t, after_t, used) = visual::moment_instants(m, changes);
        let (after_id, after_path) = {
            let store = self.shared.store();
            visual::frame_at(&store, self.id, &self.session_dir, media, after_t)?
        };
        // A before instant only exists when the screen changed, even if
        // just one word did (too little for the perceptual hash to see).
        let before = match before_t {
            Some(t) => {
                let store = self.shared.store();
                Some(visual::frame_at(
                    &store,
                    self.id,
                    &self.session_dir,
                    media,
                    t,
                )?)
            }
            None => None,
        };
        let ocr = {
            let store = self.shared.store();
            visual::ocr_frame(&store, after_id, &after_path, lang)?
        };
        let changed = match &before {
            Some((_, b)) => inkora_vision::image_ops::changed_region(b, &after_path)?,
            None => None,
        };
        let changed_rect = changed.map(|[x, y, w, h]| inkora_core::Rect { x, y, w, h });

        let mut images = Vec::new();
        let images_text = if let Some((_, b)) = &before {
            images.push(b.clone());
            images.push(after_path.clone());
            "Se adjuntan dos capturas: la primera justo antes del cambio y la segunda después."
        } else {
            images.push(after_path.clone());
            "Se adjunta una captura de la pantalla en ese momento."
        };
        let changed_text = match changed_rect {
            Some(r) => format!(
                "\nZona que cambió entre las dos capturas: x {:.0} %, y {:.0} %, ancho {:.0} %, alto {:.0} %.\n",
                r.x * 100.0,
                r.y * 100.0,
                r.w * 100.0,
                r.h * 100.0
            ),
            None => String::new(),
        };
        let prompt = render(
            VISION,
            &[
                ("title", &self.session.title),
                ("time", &m.t.to_string()),
                ("kind", m.kind.label()),
                ("moment_title", &m.title),
                ("moment_detail", &m.detail),
                (
                    "transcript",
                    &transcript_around(
                        &self.segments,
                        m.t,
                        MediaTime::from_millis(20_000),
                        MediaTime::from_millis(15_000),
                    ),
                ),
                ("images", images_text),
                ("ocr", &visual::ocr_listing(&ocr)),
                ("changed", &changed_text),
            ],
        );
        let request = self
            .request("vision", prompt)?
            .with_schema("screen", vision_schema())
            .with_images(images);
        let (a, _) = self.ai.json::<VisionAnswer>(
            self.shared,
            self.id,
            "vision",
            self.ai.for_task(AiTask::Vision),
            request,
            self.cancel,
        )?;
        let highlight = if a.found {
            visual::lines_rect(&ocr, &a.lines)
                .map(|r| r.padded(0.004))
                .or(changed_rect)
        } else {
            changed_rect
        };
        let frame_file = format!("frames/{}.jpg", after_t.as_millis());
        let annotated_file = match highlight {
            Some(r) => Some(visual::annotate(&self.session_dir, &frame_file, r)?),
            None => None,
        };
        let finding = VisualFinding {
            frame_id: after_id,
            before_frame_id: before.map(|(id, _)| id),
            element: clean(a.element),
            value: clean(a.value),
            description: a.description,
            highlight,
            annotated_file,
        };
        Ok((Some(finding), before_t.map(|t| (t, used))))
    }

    fn make_summary(&self, map: &SessionMap, focus: &str) -> Result<Summary> {
        let prompt = render(
            SUMMARY,
            &[
                ("title", &self.session.title),
                ("duration", &self.duration_text()),
                ("focus", focus),
                (
                    "transcript",
                    &transcript_text(&self.segments, None, 150_000),
                ),
                ("notes", &notes_text(&self.notes, None)),
                ("map", &map_text(map)),
            ],
        );
        let request = self
            .request("resumen", prompt)?
            .with_schema("summary", summary_schema());
        let (a, _) = self.ai.json::<SummaryAnswer>(
            self.shared,
            self.id,
            "resumen",
            self.ai.for_task(AiTask::Summary),
            request,
            self.cancel,
        )?;
        let d = self.duration();
        let timed = |v: Vec<TimedTextAnswer>| {
            v.into_iter()
                .map(|x| TimedText {
                    t: opt_time(&x.t, d),
                    text: x.text,
                })
                .collect()
        };
        Ok(Summary {
            title: a.title,
            overview: a.overview,
            key_points: timed(a.key_points),
            decisions: timed(a.decisions),
            action_items: timed(a.action_items),
            sections: a
                .sections
                .into_iter()
                .map(|s| SummarySection {
                    t: opt_time(&s.t, d),
                    title: s.title,
                    body: s.body,
                })
                .collect(),
        })
    }

    fn make_guide(&self, map: &SessionMap, focus: &str) -> Result<Guide> {
        let prompt = render(
            GUIDE,
            &[
                ("title", &self.session.title),
                ("duration", &self.duration_text()),
                ("focus", focus),
                ("moments", &moments_text(map, None)),
                ("transcript", &transcript_text(&self.segments, None, 80_000)),
                ("notes", &notes_text(&self.notes, None)),
            ],
        );
        let request = self
            .request("guia", prompt)?
            .with_schema("guide", guide_schema());
        let (a, _) = self.ai.json::<GuideAnswer>(
            self.shared,
            self.id,
            "guia",
            self.ai.for_task(AiTask::Guide),
            request,
            self.cancel,
        )?;
        let d = self.duration();
        let steps = a
            .steps
            .into_iter()
            .map(|s| {
                let moment = s
                    .moment
                    .and_then(|i| usize::try_from(i).ok())
                    .and_then(|i| map.moments.get(i));
                let visual = moment.and_then(|m| m.visual.as_ref());
                // The moment's instant is the reliable one (refined with the
                // word timings); the model's is a fallback.
                let t = moment
                    .map(|m| m.t)
                    .or_else(|| time(&s.t, d))
                    .unwrap_or(MediaTime::ZERO);
                GuideStep {
                    t,
                    title: s.title,
                    instruction: s.instruction,
                    element: clean(s.element).or_else(|| visual.and_then(|v| v.element.clone())),
                    value: clean(s.value).or_else(|| visual.and_then(|v| v.value.clone())),
                    image: visual.map(|v| {
                        v.annotated_file
                            .clone()
                            .unwrap_or_else(|| self.frame_file(v.frame_id))
                    }),
                    frame_id: visual.map(|v| v.frame_id),
                }
            })
            .collect();
        Ok(Guide {
            title: a.title,
            intro: a.intro,
            steps,
            notes: a
                .notes
                .into_iter()
                .map(|n| TimedText {
                    t: opt_time(&n.t, d),
                    text: n.text,
                })
                .collect(),
        })
    }

    fn frame_file(&self, id: i64) -> String {
        self.shared
            .store()
            .frame(id)
            .ok()
            .flatten()
            .map(|f| f.file)
            .unwrap_or_default()
    }

    fn make_custom(&self, out: &PlannedOutput, map: &SessionMap, focus: &str) -> Result<Document> {
        let range = match (out.start, out.end) {
            (None, None) => None,
            (s, e) => Some((
                s.unwrap_or(MediaTime::ZERO),
                e.or(self.duration())
                    .unwrap_or(MediaTime::from_millis(u64::MAX / 2)),
            )),
        };
        let range_text = range
            .map(|(s, e)| format!(" (de {s} a {e})"))
            .unwrap_or_default();
        let screen: String = {
            let frames = self.shared.store().frames(self.id)?;
            let mut text = String::new();
            for f in frames
                .iter()
                .filter(|f| range.is_none_or(|(s, e)| f.t >= s && f.t <= e))
            {
                if let Some(ocr) = &f.ocr_text
                    && !ocr.trim().is_empty()
                    && text.len() < 30_000
                {
                    text.push_str(&format!("[{}]\n{}\n\n", f.t, ocr.trim()));
                }
            }
            if text.is_empty() {
                "(sin texto leído)".into()
            } else {
                text
            }
        };
        let prompt = render(
            CUSTOM,
            &[
                ("title", &self.session.title),
                ("duration", &self.duration_text()),
                ("output_title", &out.title),
                ("output_instructions", &out.instructions),
                ("focus", focus),
                ("range", &range_text),
                (
                    "transcript",
                    &transcript_text(&self.segments, range, 120_000),
                ),
                ("notes", &notes_text(&self.notes, range)),
                ("moments", &moments_text(map, range)),
                ("screen", &screen),
            ],
        );
        let request = self
            .request("personalizado", prompt)?
            .with_schema("document", custom_schema());
        let (a, _) = self.ai.json::<CustomAnswer>(
            self.shared,
            self.id,
            "personalizado",
            self.ai.for_task(AiTask::Custom),
            request,
            self.cancel,
        )?;
        Ok(Document {
            title: out.title.clone(),
            blocks: blocks_from_answer(a.blocks, map, self.duration(), |id| self.frame_file(id)),
        })
    }
}

/// The model's flat block list as document blocks: consecutive bullets or
/// numbered items become one list, images take the moment's screenshot.
fn blocks_from_answer(
    answer: Vec<BlockAnswer>,
    map: &SessionMap,
    d: Option<MediaTime>,
    frame_file: impl Fn(i64) -> String,
) -> Vec<Block> {
    let mut blocks: Vec<Block> = Vec::new();
    for b in answer {
        let t = opt_time(&b.t, d);
        match b.kind.as_str() {
            "heading" => blocks.push(Block::Heading {
                level: b.level.unwrap_or(2).clamp(1, 3) as u8,
                text: b.text,
                t,
            }),
            kind @ ("bullet" | "numbered") => {
                let ordered = kind == "numbered";
                let item = TimedText { text: b.text, t };
                match blocks.last_mut() {
                    Some(Block::List { items, ordered: o }) if *o == ordered => items.push(item),
                    _ => blocks.push(Block::List {
                        items: vec![item],
                        ordered,
                    }),
                }
            }
            "code" => blocks.push(Block::Code {
                language: b.language.filter(|l| !l.trim().is_empty()),
                text: strip_fences(&b.text),
            }),
            "table" => {
                let rows = inkora_core::markdown_table(&b.text);
                if rows.is_empty() {
                    blocks.push(Block::Paragraph { text: b.text, t });
                } else {
                    blocks.push(Block::Table { rows, t });
                }
            }
            "image" => {
                let visual = b
                    .moment
                    .and_then(|i| usize::try_from(i).ok())
                    .and_then(|i| map.moments.get(i))
                    .and_then(|m| m.visual.as_ref().map(|v| (m.t, v)));
                if let Some((mt, v)) = visual {
                    blocks.push(Block::Image {
                        file: v
                            .annotated_file
                            .clone()
                            .unwrap_or_else(|| frame_file(v.frame_id)),
                        caption: b.text,
                        t: t.or(Some(mt)),
                    });
                }
            }
            _ => blocks.push(Block::Paragraph { text: b.text, t }),
        }
    }
    blocks
}

/// Code without the ``` lines a model may put around it anyway.
fn strip_fences(text: &str) -> String {
    let lines: Vec<&str> = text.lines().collect();
    let from = usize::from(lines.first().is_some_and(|l| l.trim().starts_with("```")));
    let to = lines.len()
        - usize::from(lines.len() > from && lines.last().is_some_and(|l| l.trim() == "```"));
    lines[from..to].join("\n")
}

fn media_key(session: &Session) -> String {
    match &session.media.fingerprint {
        Some(fp) => fp.clone(),
        None => format!("{}|{:?}", session.media.path.display(), session.media.size),
    }
}

/// Everything that changes the outputs. Same hash → go on; different hash
/// → start over.
fn input_hash(
    session: &Session,
    segments: &[TranscriptSegment],
    notes: &[inkora_core::Note],
    brief: Option<&inkora_core::Brief>,
    ai: &Ai,
    settings: &AiSettings,
) -> String {
    let mut h = Sha256::new();
    h.update(format!("v{PROMPTS_VERSION}|{}|", media_key(session)));
    for p in ALL_PROMPTS {
        h.update(p.as_bytes());
    }
    for s in segments {
        h.update(format!(
            "{}|{}|{}\n",
            s.start.as_millis(),
            s.end.as_millis(),
            s.text
        ));
    }
    for n in notes {
        h.update(format!("{}|{}\n", n.t.as_millis(), n.text));
    }
    if let Some(b) = brief {
        h.update(format!("brief:{}", b.id.0));
    }
    h.update(ai.fingerprint());
    h.update(format!("{:?}", settings.ocr_language));
    h.finalize().iter().map(|b| format!("{b:02x}")).collect()
}
