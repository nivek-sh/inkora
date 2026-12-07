//! Documents copied from the screen ("literal" outputs), in four stages,
//! saved after each step so a pause goes on where it stopped:
//!
//! 1. Captures (local, plus short AI checks): frames where the screen shows
//!    text, read by the OCR, several at a time; a vision model says where
//!    the document is on screen (without the browser, rulers, call tiles or
//!    taskbar). Of the frames that show something new there, the ones with
//!    another window or document are set aside (on small copies, by groups,
//!    several groups at a time) and the rest are cropped to it. While the
//!    person scrolls, only the frame where the new lines are about to leave
//!    is kept.
//! 2. Reading, in branches: the captures are split into a few stretches of
//!    the recording, and each stretch is copied at the same time as the
//!    others, batch by batch, adding only what its copy lacks, as Markdown
//!    (headings, lists, tables, figures). The OCR goes along as a hint for
//!    exact figures and codes.
//! 3. Merge and review: a model reads every branch and returns the final
//!    order, the repeats and interface leftovers to drop, evident
//!    misreadings to fix and what is still doubtful. It answers with block
//!    numbers, not the text again.
//! 4. Doubts: each doubt is checked again on the captures it came from.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};

use anyhow::{Context, Result};
use inkora_ai::{AiTask, Request};
use inkora_core::{Block, Document, MediaTime, PlannedOutput, TimedText};
use inkora_vision::image_ops;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use super::material::{SYSTEM, render, transcript_text};
use super::{AnalyzeStep, CopyPhase, Run, visual};

const LOCATE: &str = include_str!("../../prompts/documento-zona.md");
const SCREEN: &str = include_str!("../../prompts/documento-filtrar.md");
const READ: &str = include_str!("../../prompts/documento-leer.md");
const REVIEW: &str = include_str!("../../prompts/documento-revisar.md");
const VERIFY: &str = include_str!("../../prompts/documento-verificar.md");

/// Bump when the stages change in a way the prompts do not show.
const LITERAL_VERSION: u32 = 3;
/// Captures per reading call.
const BATCH: usize = 4;
/// At most this many captures are read.
const MAX_CAPTURES: usize = 160;
/// Frames per call to set aside the ones without the document, and the
/// width they are shown at.
const SCREEN_BATCH: usize = 12;
const SCREEN_WIDTH: u32 = 960;
/// Frames shown to locate the document.
const LOCATE_FRAMES: usize = 4;
/// AI calls made at the same time (checks, branches, doubts).
const PARALLEL: usize = 4;
/// Frames extracted and read by the OCR at the same time.
const LOCAL_WORKERS: usize = 4;
/// A branch gets about this many captures, and there are at most
/// `MAX_BRANCHES`.
const BRANCH_CAPTURES: usize = 12;
const MAX_BRANCHES: usize = 4;
/// Up to this size a batch sees the whole copy of its branch; past it, the
/// headings and only the blocks near what its captures show.
const CONTEXT_CHARS: usize = 12_000;
const CONTEXT_AROUND: usize = 3;
const CONTEXT_TAIL: usize = 6;
/// The branches are merged in one call up to this size; past it, the copy
/// is reviewed by parts, in the order of the recording.
const MERGE_CHARS: usize = 180_000;
const REVIEW_CHARS: usize = 60_000;
/// Calls to check doubts, and doubts per call.
const MAX_DOUBT_CALLS: usize = 8;
const DOUBTS_PER_CALL: usize = 8;
/// OCR lines with fewer letters are noise for deciding what is new.
const MIN_LINE_LETTERS: usize = 10;
/// A frame counts when it shows at least this many new lines.
const MIN_NEW_LINES: usize = 2;

/// Identifies a literal output and everything that shapes it.
pub(super) fn literal_key(out: &PlannedOutput, who: &str, ocr_language: Option<&str>) -> String {
    let mut h = Sha256::new();
    h.update(format!("v{LITERAL_VERSION}|{who}|{ocr_language:?}|"));
    for p in [SYSTEM, LOCATE, SCREEN, READ, REVIEW, VERIFY] {
        h.update(p.as_bytes());
    }
    h.update(format!(
        "{}|{}|{:?}|{:?}",
        out.title, out.instructions, out.start, out.end
    ));
    h.finalize()
        .iter()
        .take(6)
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// An OCR line, in fractions of the frame.
#[derive(Debug, Clone, Serialize, Deserialize)]
struct Line {
    text: String,
    cx: f32,
    cy: f32,
}

/// A frame that may show the document.
#[derive(Debug, Clone, Serialize, Deserialize)]
struct Frame {
    t_ms: u64,
    file: PathBuf,
    lines: Vec<Line>,
}

impl Frame {
    fn chars(&self) -> usize {
        self.lines.iter().map(|l| l.text.len()).sum()
    }

    fn lines_in(&self, r: [f32; 4]) -> impl Iterator<Item = &Line> {
        self.lines.iter().filter(move |l| {
            l.cx >= r[0] && l.cx <= r[0] + r[2] && l.cy >= r[1] && l.cy <= r[1] + r[3]
        })
    }
}

/// A frame cropped to the document, kept for reading.
#[derive(Debug, Clone, Serialize, Deserialize)]
struct Capture {
    t_ms: u64,
    crop: PathBuf,
    ocr: String,
}

/// A block of the copy (Markdown). `sources` are the captures it was read
/// from, to look at them again.
#[derive(Debug, Clone, Serialize, Deserialize)]
struct Piece {
    id: u32,
    text: String,
    t_ms: u64,
    sources: Vec<usize>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct Doubt {
    piece: u32,
    fragment: String,
    question: String,
}

/// A stretch of the captures, copied on its own.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct Branch {
    /// Captures `from..to`.
    from: usize,
    to: usize,
    batches_done: usize,
    pieces: Vec<Piece>,
    next_id: u32,
    figures: usize,
}

impl Branch {
    fn batches(&self) -> Vec<Vec<usize>> {
        (self.from..self.to)
            .collect::<Vec<_>>()
            .chunks(BATCH)
            .map(<[usize]>::to_vec)
            .collect()
    }

    fn done(&self) -> bool {
        self.batches_done >= self.batches().len()
    }
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct State {
    key: String,
    frames: Option<Vec<Frame>>,
    /// Where the document is on screen; `None` with `located`: not seen.
    region: Option<[f32; 4]>,
    located: bool,
    description: String,
    /// Frames that show new lines where the document is: (frame, new lines).
    candidates: Option<Vec<(usize, usize)>>,
    /// Whether each candidate shows the document, as far as checked.
    shown: Vec<bool>,
    captures: Option<Vec<Capture>>,
    branches: Option<Vec<Branch>>,
    merged: bool,
    /// The copy after merging the branches.
    pieces: Vec<Piece>,
    doubts: Vec<Doubt>,
    verified: bool,
}

// ----- answers ----------------------------------------------------------------

#[derive(Debug, Deserialize)]
struct LocateAnswer {
    frames: Vec<LocatedFrame>,
    description: String,
}

#[derive(Debug, Deserialize)]
struct LocatedFrame {
    #[allow(dead_code)]
    image: i64,
    document: bool,
    x: f64,
    y: f64,
    w: f64,
    h: f64,
}

#[derive(Debug, Deserialize)]
struct ScreenAnswer {
    frames: Vec<ScreenedFrame>,
}

#[derive(Debug, Deserialize)]
struct ScreenedFrame {
    image: i64,
    document: bool,
}

#[derive(Debug, Deserialize)]
struct ReadAnswer {
    insertions: Vec<Insertion>,
    figures: Vec<FigureAnswer>,
}

#[derive(Debug, Deserialize)]
struct Insertion {
    after: Option<i64>,
    markdown: String,
}

#[derive(Debug, Deserialize)]
struct FigureAnswer {
    image: i64,
    x: f64,
    y: f64,
    w: f64,
    h: f64,
    caption: String,
}

#[derive(Debug, Deserialize)]
struct ReviewAnswer {
    remove: Vec<i64>,
    replace: Vec<Replacement>,
    order: Vec<String>,
    doubts: Vec<DoubtAnswer>,
}

#[derive(Debug, Deserialize)]
struct Replacement {
    line: i64,
    markdown: String,
}

#[derive(Debug, Deserialize)]
struct DoubtAnswer {
    line: i64,
    fragment: String,
    question: String,
}

#[derive(Debug, Deserialize)]
struct VerifyAnswer {
    answers: Vec<Checked>,
}

#[derive(Debug, Deserialize)]
struct Checked {
    doubt: i64,
    visible: bool,
    text: String,
}

fn object(props: &[(&str, Value)]) -> Value {
    let properties: serde_json::Map<String, Value> = props
        .iter()
        .map(|(k, v)| ((*k).to_string(), v.clone()))
        .collect();
    let required: Vec<&str> = props.iter().map(|(k, _)| *k).collect();
    json!({
        "type": "object",
        "properties": properties,
        "required": required,
        "additionalProperties": false,
    })
}

fn array(items: Value) -> Value {
    json!({"type": "array", "items": items})
}

fn rect_props() -> Vec<(&'static str, Value)> {
    vec![
        ("x", json!({"type": "number"})),
        ("y", json!({"type": "number"})),
        ("w", json!({"type": "number"})),
        ("h", json!({"type": "number"})),
    ]
}

fn locate_schema() -> Value {
    let mut frame = vec![
        ("image", json!({"type": "integer"})),
        ("document", json!({"type": "boolean"})),
    ];
    frame.extend(rect_props());
    object(&[
        ("frames", array(object(&frame))),
        ("description", json!({"type": "string"})),
    ])
}

fn screen_schema() -> Value {
    object(&[(
        "frames",
        array(object(&[
            ("image", json!({"type": "integer"})),
            ("document", json!({"type": "boolean"})),
        ])),
    )])
}

fn read_schema() -> Value {
    let mut figure = vec![("image", json!({"type": "integer"}))];
    figure.extend(rect_props());
    figure.push(("caption", json!({"type": "string"})));
    object(&[
        (
            "insertions",
            array(object(&[
                ("after", json!({"type": ["integer", "null"]})),
                ("markdown", json!({"type": "string"})),
            ])),
        ),
        ("figures", array(object(&figure))),
    ])
}

fn review_schema() -> Value {
    object(&[
        ("remove", array(json!({"type": "integer"}))),
        (
            "replace",
            array(object(&[
                ("line", json!({"type": "integer"})),
                ("markdown", json!({"type": "string"})),
            ])),
        ),
        ("order", array(json!({"type": "string"}))),
        (
            "doubts",
            array(object(&[
                ("line", json!({"type": "integer"})),
                ("fragment", json!({"type": "string"})),
                ("question", json!({"type": "string"})),
            ])),
        ),
    ])
}

fn verify_schema() -> Value {
    object(&[(
        "answers",
        array(object(&[
            ("doubt", json!({"type": "integer"})),
            ("visible", json!({"type": "boolean"})),
            ("text", json!({"type": "string"})),
        ])),
    )])
}

/// Runs `f` on every item, `workers` at a time; the results keep the order
/// of the items. `f` also gets the item's position.
fn par_map<T: Sync, R: Send>(
    items: &[T],
    workers: usize,
    f: impl Fn(usize, &T) -> R + Sync,
) -> Vec<R> {
    let next = AtomicUsize::new(0);
    let results: Mutex<Vec<Option<R>>> = Mutex::new((0..items.len()).map(|_| None).collect());
    std::thread::scope(|s| {
        for _ in 0..workers.clamp(1, items.len().max(1)) {
            s.spawn(|| {
                loop {
                    let i = next.fetch_add(1, Ordering::Relaxed);
                    if i >= items.len() {
                        break;
                    }
                    let r = f(i, &items[i]);
                    results.lock().unwrap()[i] = Some(r);
                }
            });
        }
    });
    results
        .into_inner()
        .unwrap()
        .into_iter()
        .map(|r| r.expect("every item runs"))
        .collect()
}

// ----- the stages ---------------------------------------------------------------

impl Run<'_> {
    pub(super) fn make_literal_document(
        &self,
        index_in_plan: usize,
        out: &PlannedOutput,
        key: &str,
        index: &visual::VisualIndex,
        fraction: f32,
        span: f32,
    ) -> Result<Document> {
        let range = (
            out.start.unwrap_or(MediaTime::ZERO),
            out.end
                .or(self.duration())
                .unwrap_or(MediaTime::from_millis(
                    index.motion.len() as u64 * visual::SAMPLE_MS,
                )),
        );
        let work = self
            .session_dir
            .join("work")
            .join(format!("documento-{index_in_plan}"));
        std::fs::create_dir_all(&work)?;
        let state_path = work.join("estado.json");
        let mut state: State = std::fs::read_to_string(&state_path)
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
            .filter(|s: &State| s.key == key)
            .unwrap_or_else(|| State {
                key: key.to_string(),
                ..Default::default()
            });
        let save = |state: &State| -> Result<()> {
            std::fs::write(&state_path, serde_json::to_string(state)?)
                .with_context(|| format!("guardando {}", state_path.display()))
        };
        let progress = |phase: CopyPhase, f: f32| {
            self.progress(
                AnalyzeStep::Copy {
                    title: out.title.clone(),
                    phase,
                },
                fraction + span * 0.95 * f.clamp(0.0, 1.0),
            )
        };

        // 1. Frames with their OCR.
        if state.frames.is_none() {
            state.frames = Some(self.read_frames(index, range, &work, &progress)?);
            save(&state)?;
        }
        let frames = state.frames.clone().unwrap_or_default();

        // Where the document is.
        if !state.located {
            progress(CopyPhase::Locate, 0.25);
            let (region, description) = self.locate(out, &frames)?;
            state.region = region;
            state.description = description;
            state.located = true;
            save(&state)?;
        }
        let Some(region) = state.region else {
            let _ = std::fs::remove_dir_all(&work);
            return Ok(Document {
                title: out.title.clone(),
                blocks: vec![Block::Paragraph {
                    text: "No se vio ningún documento en la pantalla en esta parte de la \
                           grabación."
                        .into(),
                    t: Some(range.0),
                }],
            });
        };

        // Frames that show something new, without the ones where another
        // window or document is shown, cropped.
        if state.captures.is_none() {
            let candidates = match &state.candidates {
                Some(c) => c.clone(),
                None => {
                    let c = novel_frames(&frames, region);
                    state.candidates = Some(c.clone());
                    save(&state)?;
                    c
                }
            };
            let groups = candidates.len().div_ceil(SCREEN_BATCH);
            while state.shown.len() < candidates.len() {
                let from = state.shown.len();
                progress(
                    CopyPhase::Screen {
                        done: from / SCREEN_BATCH,
                        total: groups,
                    },
                    0.26 + 0.04 * from as f32 / candidates.len() as f32,
                );
                // A few groups at a time; saved after each round.
                let round: Vec<Vec<usize>> = candidates[from..]
                    .chunks(SCREEN_BATCH)
                    .take(PARALLEL)
                    .map(|c| c.iter().map(|&(f, _)| f).collect())
                    .collect();
                let answers = par_map(&round, PARALLEL, |k, part| {
                    self.screen(out, &frames, part, &state.description, &work, k)
                });
                for shown in answers {
                    state.shown.extend(shown?);
                }
                save(&state)?;
            }
            let mut picked: Vec<(usize, usize)> = candidates
                .iter()
                .zip(&state.shown)
                .filter(|(_, shown)| **shown)
                .map(|(c, _)| *c)
                .collect();
            // Nothing left is more likely a wrong answer than a document
            // never shown: the region was found on frames that show it.
            if picked.is_empty() {
                picked = candidates;
            }
            state.captures = Some(crop_captures(
                &frames,
                at_most(picked, MAX_CAPTURES),
                region,
                &work.join("recortes"),
            )?);
            save(&state)?;
        }
        let captures = state.captures.clone().unwrap_or_default();

        // 2. Reading, the branches at the same time.
        if state.branches.is_none() {
            state.branches = Some(split_branches(&captures));
            save(&state)?;
        }
        if state.branches.iter().flatten().any(|b| !b.done()) {
            let figures_dir = self.session_dir.join("documentos");
            self.read_branches(
                out,
                &captures,
                &mut state,
                &figures_dir,
                index_in_plan,
                &save,
                &progress,
            )?;
        }

        // 3. Merge and review.
        if !state.merged {
            self.merge(out, range, &captures, &mut state, &progress)?;
            state.merged = true;
            save(&state)?;
        }

        // 4. Doubts.
        if !state.verified {
            self.verify(&captures, &mut state, &progress)?;
            state.verified = true;
            save(&state)?;
        }

        let blocks = to_blocks(&state.pieces);
        // For trying changes on real data (see the `comparar_filtro` example).
        if std::env::var_os("INKORA_KEEP_WORK").is_none() {
            let _ = std::fs::remove_dir_all(&work);
        }
        Ok(Document {
            title: out.title.clone(),
            blocks: if blocks.is_empty() {
                vec![Block::Paragraph {
                    text: "No se pudo leer el documento en las capturas.".into(),
                    t: Some(range.0),
                }]
            } else {
                blocks
            },
        })
    }

    /// A request whose files go in their own folder, so calls made at the
    /// same time do not share one.
    fn request_in(&self, step: &str, slot: usize, prompt: String) -> Result<Request> {
        Ok(Request::new(
            SYSTEM,
            prompt,
            &self.ai.work_dir(&format!("{step}-{slot}"))?,
        ))
    }

    fn read_frames(
        &self,
        index: &visual::VisualIndex,
        range: (MediaTime, MediaTime),
        work: &Path,
        progress: &(impl Fn(CopyPhase, f32) + Sync),
    ) -> Result<Vec<Frame>> {
        let instants = visual::reading_instants(index, range);
        let lang = self
            .settings
            .ocr_language
            .clone()
            .or_else(|| Some("es".into()));
        let dir = work.join("fotogramas");
        std::fs::create_dir_all(&dir)?;
        let path_of = |t: &MediaTime| dir.join(format!("{}.jpg", t.as_millis()));

        // Extracted and fingerprinted a few at a time.
        let total = instants.len();
        let done = AtomicUsize::new(0);
        let hashes = par_map(&instants, LOCAL_WORKERS, |_, t| -> Result<u64> {
            if self.cancel.load(Ordering::Relaxed) {
                anyhow::bail!("cancelado");
            }
            let path = path_of(t);
            if !path.is_file() {
                inkora_media::frames::extract_jpeg(&self.session.media.path, *t, &path, 1920)?;
            }
            let hash = image_ops::dhash(&path)?;
            let d = done.fetch_add(1, Ordering::Relaxed) + 1;
            if d.is_multiple_of(10) || d == total {
                progress(
                    CopyPhase::Frames { done: d - 1, total },
                    0.15 * d as f32 / total.max(1) as f32,
                );
            }
            Ok(hash)
        });

        // Identical consecutive frames add nothing.
        let mut kept: Vec<MediaTime> = Vec::new();
        let mut last_hash: Option<u64> = None;
        for (t, hash) in instants.iter().zip(hashes) {
            let hash = hash?;
            let same = last_hash.is_some_and(|h| image_ops::hamming(h, hash) <= 1);
            last_hash = Some(hash);
            if same {
                let _ = std::fs::remove_file(path_of(t));
            } else {
                kept.push(*t);
            }
        }

        // The OCR, a few at a time.
        let total = kept.len();
        let done = AtomicUsize::new(0);
        let read = par_map(&kept, LOCAL_WORKERS, |_, t| -> Result<Option<Frame>> {
            if self.cancel.load(Ordering::Relaxed) {
                anyhow::bail!("cancelado");
            }
            let path = path_of(t);
            let ocr = inkora_vision::ocr::recognize(&path, lang.as_deref())?;
            let d = done.fetch_add(1, Ordering::Relaxed) + 1;
            if d.is_multiple_of(10) || d == total {
                progress(
                    CopyPhase::Frames { done: d - 1, total },
                    0.15 + 0.1 * d as f32 / total.max(1) as f32,
                );
            }
            let (w, h) = (ocr.width.max(1) as f32, ocr.height.max(1) as f32);
            let lines: Vec<Line> = ocr
                .lines
                .iter()
                .map(|l| {
                    let (cx, cy) = l.center();
                    Line {
                        text: l.text.clone(),
                        cx: cx / w,
                        cy: cy / h,
                    }
                })
                .collect();
            if lines.is_empty() {
                let _ = std::fs::remove_file(&path);
                return Ok(None);
            }
            Ok(Some(Frame {
                t_ms: t.as_millis(),
                file: path,
                lines,
            }))
        });
        let mut frames = Vec::new();
        for f in read {
            frames.extend(f?);
        }
        Ok(frames)
    }

    /// Asks where the document is on a few frames full of text.
    fn locate(&self, out: &PlannedOutput, frames: &[Frame]) -> Result<(Option<[f32; 4]>, String)> {
        let picks = locate_picks(frames);
        if picks.is_empty() {
            return Ok((None, String::new()));
        }
        let images: Vec<PathBuf> = picks.iter().map(|&i| frames[i].file.clone()).collect();
        let prompt = render(
            LOCATE,
            &[
                ("title", &self.session.title),
                ("output_title", &out.title),
                ("output_instructions", &out.instructions),
                ("count", &images.len().to_string()),
            ],
        );
        let request = self
            .request_in("documento-zona", 0, prompt)?
            .with_schema("document_area", locate_schema())
            .with_images(images);
        let (a, _) = self.ai.json::<LocateAnswer>(
            self.shared,
            self.id,
            "documento-zona",
            self.ai.for_task(AiTask::ScreenChecks),
            request,
            self.cancel,
        )?;
        let boxes: Vec<[f32; 4]> = a
            .frames
            .iter()
            .filter(|f| f.document && f.w >= 10.0 && f.h >= 10.0)
            .map(|f| {
                [
                    (f.x / 100.0) as f32,
                    (f.y / 100.0) as f32,
                    (f.w / 100.0) as f32,
                    (f.h / 100.0) as f32,
                ]
            })
            .collect();
        Ok((median_box(&boxes), a.description))
    }

    /// Which of `picks` show the document: one answer per frame, `true`
    /// when the answer is missing (the reading skips what is not it).
    fn screen(
        &self,
        out: &PlannedOutput,
        frames: &[Frame],
        picks: &[usize],
        description: &str,
        work: &Path,
        slot: usize,
    ) -> Result<Vec<bool>> {
        let dir = work.join("miniaturas");
        let mut images = Vec::new();
        for &i in picks {
            let small = dir.join(format!("{}.jpg", frames[i].t_ms));
            if !small.is_file() {
                image_ops::thumbnail(&frames[i].file, SCREEN_WIDTH, &small)?;
            }
            images.push(small);
        }
        let prompt = render(
            SCREEN,
            &[
                ("title", &self.session.title),
                ("output_title", &out.title),
                ("description", description),
                ("count", &images.len().to_string()),
            ],
        );
        let request = self
            .request_in("documento-filtrar", slot, prompt)?
            .with_schema("document_frames", screen_schema())
            .with_images(images);
        let (a, _) = self.ai.json::<ScreenAnswer>(
            self.shared,
            self.id,
            "documento-filtrar",
            self.ai.for_task(AiTask::ScreenChecks),
            request,
            self.cancel,
        )?;
        let mut shown = vec![true; picks.len()];
        for f in a.frames {
            if let Some(s) = usize::try_from(f.image - 1)
                .ok()
                .and_then(|k| shown.get_mut(k))
            {
                *s = f.document;
            }
        }
        Ok(shown)
    }

    /// Copies every branch, all at the same time, saving after each batch.
    #[allow(clippy::too_many_arguments)]
    fn read_branches(
        &self,
        out: &PlannedOutput,
        captures: &[Capture],
        state: &mut State,
        figures_dir: &Path,
        index_in_plan: usize,
        save: &(impl Fn(&State) -> Result<()> + Sync),
        progress: &(impl Fn(CopyPhase, f32) + Sync),
    ) -> Result<()> {
        let branches = state.branches.clone().unwrap_or_default();
        let total: usize = branches.iter().map(|b| b.batches().len()).sum();
        let description = state.description.clone();
        let shared = Mutex::new(std::mem::take(state));
        let failed: Mutex<Option<anyhow::Error>> = Mutex::new(None);
        let report = |st: &State| {
            let done: usize = st.branches.iter().flatten().map(|b| b.batches_done).sum();
            progress(
                CopyPhase::Read { done, total },
                0.3 + 0.45 * done as f32 / total.max(1) as f32,
            );
        };
        report(&shared.lock().unwrap());
        std::thread::scope(|s| {
            for (b, start) in branches.into_iter().enumerate() {
                let (shared, failed, description) = (&shared, &failed, &description);
                let report = &report;
                s.spawn(move || {
                    let mut branch = start;
                    let batches = branch.batches();
                    while branch.batches_done < batches.len() {
                        if failed.lock().unwrap().is_some() {
                            break;
                        }
                        let batch = &batches[branch.batches_done];
                        if let Err(e) = self.read_batch(
                            out,
                            captures,
                            batch,
                            &mut branch,
                            b,
                            description,
                            figures_dir,
                            index_in_plan,
                        ) {
                            failed.lock().unwrap().get_or_insert(e);
                            break;
                        }
                        branch.batches_done += 1;
                        let mut st = shared.lock().unwrap();
                        if let Some(all) = st.branches.as_mut() {
                            all[b] = branch.clone();
                        }
                        if let Err(e) = save(&st) {
                            failed.lock().unwrap().get_or_insert(e);
                            break;
                        }
                        report(&st);
                    }
                });
            }
        });
        *state = shared.into_inner().unwrap();
        match failed.into_inner().unwrap() {
            Some(e) => Err(e),
            None => Ok(()),
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn read_batch(
        &self,
        out: &PlannedOutput,
        captures: &[Capture],
        batch: &[usize],
        branch: &mut Branch,
        b: usize,
        description: &str,
        figures_dir: &Path,
        index_in_plan: usize,
    ) -> Result<()> {
        let ocr: String = batch
            .iter()
            .enumerate()
            .map(|(k, &c)| {
                let cap = &captures[c];
                format!(
                    "Imagen {} ({}):\n{}\n",
                    k + 1,
                    MediaTime::from_millis(cap.t_ms),
                    if cap.ocr.trim().is_empty() {
                        "(nada)"
                    } else {
                        cap.ocr.trim()
                    }
                )
            })
            .collect::<Vec<_>>()
            .join("\n");
        let prompt = render(
            READ,
            &[
                ("title", &self.session.title),
                ("output_title", &out.title),
                ("output_instructions", &out.instructions),
                ("description", description),
                ("count", &batch.len().to_string()),
                ("document", &context(&branch.pieces, captures, batch)),
                ("ocr", &ocr),
            ],
        );
        let images: Vec<PathBuf> = batch.iter().map(|&c| captures[c].crop.clone()).collect();
        let request = self
            .request_in("documento-leer", b, prompt)?
            .with_schema("document_part", read_schema())
            .with_images(images);
        let (a, _) = self.ai.json::<ReadAnswer>(
            self.shared,
            self.id,
            "documento-leer",
            self.ai.for_task(AiTask::ReadScreen),
            request,
            self.cancel,
        )?;

        // Figures become cropped images beside the session.
        let mut figure_refs: Vec<Option<String>> = Vec::new();
        for f in &a.figures {
            let k = usize::try_from(f.image - 1)
                .ok()
                .filter(|k| *k < batch.len());
            let saved = match k {
                Some(k) if f.w > 1.0 && f.h > 1.0 => {
                    branch.figures += 1;
                    let name = format!(
                        "{index_in_plan}-{}-{b}-{}.jpg",
                        captures[batch[k]].t_ms, branch.figures
                    );
                    let rect = [
                        (f.x / 100.0) as f32,
                        (f.y / 100.0) as f32,
                        (f.w / 100.0) as f32,
                        (f.h / 100.0) as f32,
                    ];
                    image_ops::crop(&captures[batch[k]].crop, rect, &figures_dir.join(&name))
                        .ok()
                        .map(|()| {
                            let caption = f.caption.replace(['|', ']'], " ");
                            format!("[[imagen:documentos/{name}|{}]]", caption.trim())
                        })
                }
                _ => None,
            };
            figure_refs.push(saved);
        }

        let t_ms = captures[batch[0]].t_ms;
        let len = branch.pieces.len();
        let mut insertions: Vec<(usize, usize, Vec<String>)> = a
            .insertions
            .iter()
            .enumerate()
            .map(|(order, ins)| {
                let at = match ins.after {
                    None => len,
                    Some(n) => usize::try_from(n).unwrap_or(0).min(len),
                };
                let text = with_figures(&ins.markdown, &figure_refs);
                (at, order, split_blocks(&text))
            })
            .collect();
        // From the end backwards, so earlier positions stay valid; answers
        // for the same place keep their order.
        insertions.sort_by(|a, b| b.0.cmp(&a.0).then(b.1.cmp(&a.1)));
        let base = (b as u32 + 1) * 100_000;
        for (at, _, blocks) in insertions {
            let new: Vec<Piece> = blocks
                .into_iter()
                .map(|text| {
                    branch.next_id += 1;
                    Piece {
                        id: base + branch.next_id,
                        text,
                        t_ms,
                        sources: batch.to_vec(),
                    }
                })
                .collect();
            branch.pieces.splice(at..at, new);
        }
        Ok(())
    }

    /// Joins the branches into one copy and cleans it.
    fn merge(
        &self,
        out: &PlannedOutput,
        range: (MediaTime, MediaTime),
        captures: &[Capture],
        state: &mut State,
        progress: &impl Fn(CopyPhase, f32),
    ) -> Result<()> {
        let branches: Vec<Branch> = state
            .branches
            .clone()
            .unwrap_or_default()
            .into_iter()
            .filter(|b| !b.pieces.is_empty())
            .collect();
        let mut pieces: Vec<Piece> = branches.iter().flat_map(|b| b.pieces.clone()).collect();
        if pieces.is_empty() {
            state.pieces = pieces;
            return Ok(());
        }
        let transcript = transcript_text(&self.segments, Some(range), 20_000);
        let transcript = if transcript.trim().is_empty() {
            "(sin transcripción)".to_string()
        } else {
            transcript
        };
        let ids: Vec<u32> = pieces.iter().map(|p| p.id).collect();
        let id_at = |n: i64| -> Option<u32> {
            usize::try_from(n - 1)
                .ok()
                .and_then(|i| ids.get(i))
                .copied()
        };
        let size: usize = pieces.iter().map(|p| p.text.len() + 8).sum();

        // Windows of blocks: the whole copy when it fits, which is what
        // lets the branches be put in order.
        let windows: Vec<(usize, usize)> = if size <= MERGE_CHARS {
            vec![(0, pieces.len())]
        } else {
            let mut w = Vec::new();
            let (mut start, mut acc) = (0, 0);
            for (i, p) in pieces.iter().enumerate() {
                if acc > 0 && acc + p.text.len() > REVIEW_CHARS {
                    w.push((start, i));
                    (start, acc) = (i, 0);
                }
                acc += p.text.len() + 8;
            }
            w.push((start, pieces.len()));
            w
        };
        let parts = windows.len();
        let mut removed: HashSet<u32> = HashSet::new();
        let mut replaced: Vec<(u32, String)> = Vec::new();
        let mut order: Vec<u32> = Vec::new();
        let mut doubts: Vec<Doubt> = Vec::new();
        for (w, &(s, e)) in windows.iter().enumerate() {
            progress(
                CopyPhase::Review {
                    done: w,
                    total: parts,
                },
                0.75 + 0.15 * w as f32 / parts as f32,
            );
            let (note, listing) = if parts == 1 {
                listing_by_branch(&branches, captures)
            } else {
                (
                    format!(
                        "Esta es la parte {} de {parts} de la copia (bloques {} a {}), en el \
                         orden de la grabación. Deja `order` vacío.\n\n",
                        w + 1,
                        s + 1,
                        e
                    ),
                    numbered_range(&pieces, s, e),
                )
            };
            let prompt = render(
                REVIEW,
                &[
                    ("title", &self.session.title),
                    ("output_title", &out.title),
                    ("output_instructions", &out.instructions),
                    ("part", &note),
                    ("document", &listing),
                    ("transcript", &transcript),
                ],
            );
            let request = self
                .request_in("documento-revisar", w, prompt)?
                .with_schema("review", review_schema());
            let (a, _) = self.ai.json::<ReviewAnswer>(
                self.shared,
                self.id,
                "documento-revisar",
                self.ai.for_task(AiTask::Review),
                request,
                self.cancel,
            )?;
            let in_window = |n: i64| n > s as i64 && n <= e as i64;
            removed.extend(
                a.remove
                    .iter()
                    .filter(|n| in_window(**n))
                    .filter_map(|n| id_at(*n)),
            );
            replaced.extend(
                a.replace
                    .into_iter()
                    .filter(|r| in_window(r.line))
                    .filter_map(|r| id_at(r.line).map(|id| (id, r.markdown))),
            );
            if parts == 1 {
                order = parse_order(&a.order, ids.len())
                    .into_iter()
                    .filter_map(|n| id_at(n as i64))
                    .collect();
            }
            doubts.extend(
                a.doubts
                    .into_iter()
                    .filter(|d| in_window(d.line))
                    .filter_map(|d| {
                        id_at(d.line).map(|piece| Doubt {
                            piece,
                            fragment: d.fragment,
                            question: d.question,
                        })
                    }),
            );
        }
        apply_review(&mut pieces, &removed, replaced, &order);
        state.doubts = doubts
            .into_iter()
            .filter(|d| {
                !d.fragment.trim().is_empty()
                    && pieces
                        .iter()
                        .any(|p| p.id == d.piece && p.text.contains(d.fragment.as_str()))
            })
            .collect();
        state.pieces = pieces;
        Ok(())
    }

    fn verify(
        &self,
        captures: &[Capture],
        state: &mut State,
        progress: &impl Fn(CopyPhase, f32),
    ) -> Result<()> {
        // Doubts read from the same captures go in one call.
        let mut groups: Vec<(Vec<usize>, Vec<usize>)> = Vec::new();
        for (i, d) in state.doubts.iter().enumerate() {
            let Some(p) = state.pieces.iter().find(|p| p.id == d.piece) else {
                continue;
            };
            match groups
                .iter_mut()
                .find(|(src, ds)| *src == p.sources && ds.len() < DOUBTS_PER_CALL)
            {
                Some((_, ds)) => ds.push(i),
                None => groups.push((p.sources.clone(), vec![i])),
            }
        }
        groups.truncate(MAX_DOUBT_CALLS);
        if groups.is_empty() {
            return Ok(());
        }
        progress(
            CopyPhase::Verify {
                done: 0,
                total: groups.len(),
            },
            0.9,
        );
        let doubts = &state.doubts;
        let pieces = &state.pieces;
        let answers = par_map(
            &groups,
            PARALLEL,
            |g, (sources, list)| -> Result<Vec<Checked>> {
                let images: Vec<PathBuf> = sources
                    .iter()
                    .filter_map(|&c| captures.get(c).map(|c| c.crop.clone()))
                    .collect();
                if images.is_empty() {
                    return Ok(Vec::new());
                }
                let listing: String = list
                    .iter()
                    .enumerate()
                    .map(|(k, &i)| {
                        let d = &doubts[i];
                        let text = pieces
                            .iter()
                            .find(|p| p.id == d.piece)
                            .map(|p| p.text.as_str())
                            .unwrap_or_default();
                        format!(
                            "{}. En el bloque «{}», el fragmento «{}»: {}",
                            k + 1,
                            short(text, 400),
                            d.fragment,
                            d.question
                        )
                    })
                    .collect::<Vec<_>>()
                    .join("\n");
                let prompt = render(
                    VERIFY,
                    &[
                        ("title", &self.session.title),
                        ("count", &images.len().to_string()),
                        ("doubts", &listing),
                    ],
                );
                let request = self
                    .request_in("documento-verificar", g, prompt)?
                    .with_schema("checked", verify_schema())
                    .with_images(images);
                let (a, _) = self.ai.json::<VerifyAnswer>(
                    self.shared,
                    self.id,
                    "documento-verificar",
                    self.ai.for_task(AiTask::ScreenChecks),
                    request,
                    self.cancel,
                )?;
                Ok(a.answers)
            },
        );
        let mut fixes: Vec<(usize, String)> = Vec::new();
        for ((_, list), answer) in groups.iter().zip(answers) {
            for c in answer? {
                let Some(&i) = usize::try_from(c.doubt - 1).ok().and_then(|k| list.get(k)) else {
                    continue;
                };
                let fixed = if c.visible && !c.text.trim().is_empty() {
                    c.text.trim().to_string()
                } else {
                    format!("{} [?]", state.doubts[i].fragment)
                };
                fixes.push((i, fixed));
            }
        }
        for (i, fixed) in fixes {
            let d = state.doubts[i].clone();
            if let Some(p) = state.pieces.iter_mut().find(|p| p.id == d.piece) {
                p.text = p.text.replacen(&d.fragment, &fixed, 1);
            }
        }
        Ok(())
    }
}

// ----- local helpers ------------------------------------------------------------

/// Letters of a line, lowercased: what stays the same across OCR passes.
fn letters(s: &str) -> String {
    s.chars()
        .filter(|c| c.is_alphabetic())
        .flat_map(char::to_lowercase)
        .collect()
}

/// Keys that recognise a line already seen even with a misread letter:
/// its first and its last twelve letters.
fn line_keys(s: &str) -> Option<[String; 2]> {
    let l: Vec<char> = letters(s).chars().collect();
    if l.len() < MIN_LINE_LETTERS {
        return None;
    }
    let head: String = l.iter().take(12).collect();
    let tail: String = l[l.len().saturating_sub(12)..].iter().collect();
    Some([head, tail])
}

/// Frames to locate the document on: the ones with the most text, spread
/// over the recording.
fn locate_picks(frames: &[Frame]) -> Vec<usize> {
    let mut by_text: Vec<usize> = (0..frames.len()).collect();
    by_text.sort_by_key(|&i| std::cmp::Reverse(frames[i].chars()));
    let span = frames
        .last()
        .zip(frames.first())
        .map_or(0, |(l, f)| l.t_ms - f.t_ms);
    let gap = span / (LOCATE_FRAMES as u64 * 2);
    let mut picks: Vec<usize> = Vec::new();
    for i in by_text {
        if picks.len() == LOCATE_FRAMES {
            break;
        }
        if picks
            .iter()
            .all(|&p| frames[p].t_ms.abs_diff(frames[i].t_ms) >= gap)
        {
            picks.push(i);
        }
    }
    picks.sort_unstable();
    picks
}

/// Median of each side, padded a little: one layout wins over a stray one.
fn median_box(boxes: &[[f32; 4]]) -> Option<[f32; 4]> {
    if boxes.is_empty() {
        return None;
    }
    let median = |f: fn(&[f32; 4]) -> f32| {
        let mut v: Vec<f32> = boxes.iter().map(f).collect();
        v.sort_by(f32::total_cmp);
        v[v.len() / 2]
    };
    let x0 = median(|b| b[0]);
    let y0 = median(|b| b[1]);
    let x1 = median(|b| b[0] + b[2]);
    let y1 = median(|b| b[1] + b[3]);
    let pad = 0.01;
    let x0 = (x0 - pad).max(0.0);
    let y0 = (y0 - pad).max(0.0);
    let x1 = (x1 + pad).min(1.0);
    let y1 = (y1 + pad).min(1.0);
    (x1 > x0 && y1 > y0).then_some([x0, y0, x1 - x0, y1 - y0])
}

/// Frames that show new lines where the document is, in time order, with
/// how many lines are new. While the person scrolls, a frame whose new
/// lines are all still on screen in the next one is skipped: the next one
/// shows them too, so about one frame per screenful is kept.
fn novel_frames(frames: &[Frame], region: [f32; 4]) -> Vec<(usize, usize)> {
    let keys: Vec<Vec<[String; 2]>> = frames
        .iter()
        .map(|f| {
            f.lines_in(region)
                .filter_map(|l| line_keys(&l.text))
                .collect()
        })
        .collect();
    let mut seen: HashSet<String> = HashSet::new();
    let mut picked: Vec<(usize, usize)> = Vec::new();
    for (i, k) in keys.iter().enumerate() {
        let total = k.len();
        if total < 3 {
            continue;
        }
        let new: Vec<&[String; 2]> = k
            .iter()
            .filter(|[h, t]| !seen.contains(h) && !seen.contains(t))
            .collect();
        if new.len() < MIN_NEW_LINES.min(total) {
            continue;
        }
        let carried = keys.get(i + 1).is_some_and(|next| {
            let there: HashSet<&String> = next.iter().flatten().collect();
            let missing = new
                .iter()
                .filter(|[h, t]| !there.contains(h) && !there.contains(t))
                .count();
            // A misread letter or two in the next frame do not count.
            missing <= new.len() / 10
        });
        if carried {
            continue;
        }
        seen.extend(k.iter().flatten().cloned());
        picked.push((i, new.len()));
    }
    picked
}

/// The `max` frames with the most new lines, still in time order.
fn at_most(mut picked: Vec<(usize, usize)>, max: usize) -> Vec<(usize, usize)> {
    if picked.len() > max {
        let mut by_new = picked.clone();
        by_new.sort_by_key(|&(_, n)| std::cmp::Reverse(n));
        let keep: HashSet<usize> = by_new.iter().take(max).map(|&(i, _)| i).collect();
        picked.retain(|(i, _)| keep.contains(i));
    }
    picked
}

/// Crops the picked frames to the document.
fn crop_captures(
    frames: &[Frame],
    picked: Vec<(usize, usize)>,
    region: [f32; 4],
    dir: &Path,
) -> Result<Vec<Capture>> {
    std::fs::create_dir_all(dir)?;
    let mut captures = Vec::new();
    for (i, _) in picked {
        let f = &frames[i];
        let crop = dir.join(format!("{}.jpg", f.t_ms));
        image_ops::crop(&f.file, region, &crop)?;
        let ocr = f
            .lines_in(region)
            .map(|l| l.text.as_str())
            .collect::<Vec<_>>()
            .join("\n");
        captures.push(Capture {
            t_ms: f.t_ms,
            crop,
            ocr: short(&ocr, 4000).to_string(),
        });
    }
    Ok(captures)
}

/// Stretches of captures to copy at the same time, cut where the
/// recording jumps the most near each even split (where the document was
/// put away or another version came up).
fn split_branches(captures: &[Capture]) -> Vec<Branch> {
    let len = captures.len();
    if len == 0 {
        return Vec::new();
    }
    let n = len.div_ceil(BRANCH_CAPTURES).clamp(1, MAX_BRANCHES);
    let mut cuts = vec![0];
    for k in 1..n {
        let last = *cuts.last().unwrap_or(&0);
        let ideal = k * len / n;
        let reach = (len / n / 3).max(1);
        let lo = ideal.saturating_sub(reach).max(last + 1);
        let hi = (ideal + reach).min(len - 1);
        let cut = (lo..=hi)
            .max_by_key(|&i| captures[i].t_ms.saturating_sub(captures[i - 1].t_ms))
            .unwrap_or(ideal);
        if cut > last && cut < len {
            cuts.push(cut);
        }
    }
    cuts.push(len);
    cuts.windows(2)
        .map(|w| Branch {
            from: w[0],
            to: w[1],
            ..Default::default()
        })
        .collect()
}

fn short(s: &str, max: usize) -> &str {
    if s.len() <= max {
        return s;
    }
    let mut end = max;
    while !s.is_char_boundary(end) {
        end -= 1;
    }
    &s[..end]
}

/// What a batch sees of its branch's copy: all of it while short; past
/// that, the headings and only the blocks near what its captures show,
/// with the last few blocks. Numbers stay those of the whole copy.
fn context(pieces: &[Piece], captures: &[Capture], batch: &[usize]) -> String {
    if pieces.is_empty() {
        return "(todavía nada)".into();
    }
    let len = pieces.len();
    let size: usize = pieces.iter().map(|p| p.text.len() + 8).sum();
    if size <= CONTEXT_CHARS {
        return numbered_range(pieces, 0, len);
    }
    let lettered: Vec<String> = pieces.iter().map(|p| letters(&p.text)).collect();
    let mut show = vec![false; len];
    let mut any = false;
    for [h, t] in batch
        .iter()
        .flat_map(|&c| captures[c].ocr.lines().filter_map(line_keys))
    {
        let hits: Vec<usize> = (0..len)
            .filter(|&i| lettered[i].contains(h.as_str()) || lettered[i].contains(t.as_str()))
            .collect();
        // Lines repeated all over the document say nothing about where.
        if hits.is_empty() || hits.len() > 3 {
            continue;
        }
        any = true;
        for i in hits {
            let from = i.saturating_sub(CONTEXT_AROUND);
            let to = (i + CONTEXT_AROUND).min(len - 1);
            show[from..=to].iter_mut().for_each(|s| *s = true);
        }
    }
    let tail = if any { CONTEXT_TAIL } else { 15 };
    show[len.saturating_sub(tail)..]
        .iter_mut()
        .for_each(|s| *s = true);
    let mut out = vec![
        "(La copia es larga: se muestran los títulos de todo y, completos, los bloques cercanos \
         a lo que se ve en estas capturas. «[…]» son bloques copiados que no se muestran.)"
            .to_string(),
    ];
    let mut skipping = false;
    for (i, p) in pieces.iter().enumerate() {
        if show[i] || is_heading(p.text.trim()) {
            out.push(format!("[{}] {}", i + 1, p.text));
            skipping = false;
        } else if !skipping {
            out.push("[…]".into());
            skipping = true;
        }
    }
    out.join("\n\n")
}

fn numbered_range(pieces: &[Piece], start: usize, end: usize) -> String {
    pieces[start..end]
        .iter()
        .enumerate()
        .map(|(k, p)| format!("[{}] {}", start + k + 1, p.text))
        .collect::<Vec<_>>()
        .join("\n\n")
}

/// Every branch numbered as one copy, under a line saying what part of the
/// recording it comes from, and the note that explains them.
fn listing_by_branch(branches: &[Branch], captures: &[Capture]) -> (String, String) {
    let at = |c: usize| {
        captures
            .get(c)
            .map(|c| MediaTime::from_millis(c.t_ms).to_string())
            .unwrap_or_default()
    };
    let mut n = 0;
    let mut out = Vec::new();
    for (k, b) in branches.iter().enumerate() {
        if branches.len() > 1 {
            out.push(format!(
                "=== Parte {} · capturas de {} a {} ===",
                k + 1,
                at(b.from),
                at(b.to.saturating_sub(1))
            ));
        }
        for p in &b.pieces {
            n += 1;
            out.push(format!("[{n}] {}", p.text));
        }
    }
    let note = if branches.len() > 1 {
        format!(
            "La copia se hizo en {} partes a la vez, cada una con un tramo de la grabación y \
             numeradas seguidas. Las partes pueden repetir páginas (la persona volvió a una \
             parte ya vista) o ser versiones distintas del mismo documento (por ejemplo, el \
             formulario en blanco y uno rellenado).\n\n",
            branches.len()
        )
    } else {
        String::new()
    };
    (note, out.join("\n\n"))
}

/// Block numbers from `order`: `"12"` or ranges `"12-40"`, each at most
/// once, within `1..=max`.
fn parse_order(order: &[String], max: usize) -> Vec<usize> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for item in order {
        let item = item.trim().replace(['–', '—'], "-");
        let (a, b) = match item.split_once('-') {
            Some((a, b)) => (a.trim().parse::<usize>(), b.trim().parse::<usize>()),
            None => (item.parse::<usize>(), item.parse::<usize>()),
        };
        let (Ok(a), Ok(b)) = (a, b) else { continue };
        if a == 0 || a > max || b == 0 {
            continue;
        }
        let range: Vec<usize> = if a <= b {
            (a..=b.min(max)).collect()
        } else {
            (b..=a).rev().collect()
        };
        for n in range {
            if seen.insert(n) {
                out.push(n);
            }
        }
    }
    out
}

/// `[[figura N]]` placeholders as saved images; unknown ones are dropped.
fn with_figures(markdown: &str, figures: &[Option<String>]) -> String {
    markdown
        .lines()
        .filter_map(|line| {
            let t = line.trim();
            let Some(n) = t
                .strip_prefix("[[figura")
                .and_then(|r| r.strip_suffix("]]"))
                .and_then(|n| n.trim().parse::<usize>().ok())
            else {
                return Some(line.to_string());
            };
            n.checked_sub(1)
                .and_then(|k| figures.get(k))
                .and_then(Clone::clone)
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn is_heading(t: &str) -> bool {
    t.starts_with('#')
}

fn list_item(t: &str) -> Option<(bool, &str)> {
    for p in ["- ", "* ", "• "] {
        if let Some(rest) = t.strip_prefix(p) {
            return Some((false, rest));
        }
    }
    let digits = t.chars().take_while(char::is_ascii_digit).count();
    if digits > 0 && digits < 4 {
        let rest = &t[digits..];
        if let Some(r) = rest.strip_prefix(". ").or_else(|| rest.strip_prefix(") ")) {
            return Some((true, r));
        }
    }
    None
}

fn is_table_row(t: &str) -> bool {
    t.starts_with('|') && t.len() > 1
}

fn is_image(t: &str) -> bool {
    t.starts_with("[[imagen:") && t.ends_with("]]")
}

fn is_fence(t: &str) -> bool {
    t.starts_with("```")
}

/// Splits Markdown into blocks: each heading, list item, image, table and
/// code block is one; consecutive text lines make one paragraph.
fn split_blocks(markdown: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut para: Vec<&str> = Vec::new();
    let mut table: Vec<&str> = Vec::new();
    let mut code: Option<Vec<&str>> = None;
    let flush = |para: &mut Vec<&str>, table: &mut Vec<&str>, out: &mut Vec<String>| {
        if !para.is_empty() {
            out.push(para.join(" "));
            para.clear();
        }
        if !table.is_empty() {
            out.push(table.join("\n"));
            table.clear();
        }
    };
    for line in markdown.lines() {
        let t = line.trim();
        if let Some(lines) = code.as_mut() {
            lines.push(line);
            if is_fence(t) && lines.len() > 1 {
                out.push(lines.join("\n"));
                code = None;
            }
            continue;
        }
        if is_fence(t) {
            flush(&mut para, &mut table, &mut out);
            code = Some(vec![t]);
        } else if t.is_empty() {
            flush(&mut para, &mut table, &mut out);
        } else if is_table_row(t) {
            if !para.is_empty() {
                out.push(para.join(" "));
                para.clear();
            }
            table.push(t);
        } else if is_heading(t) || list_item(t).is_some() || is_image(t) {
            flush(&mut para, &mut table, &mut out);
            out.push(t.to_string());
        } else {
            if !table.is_empty() {
                out.push(table.join("\n"));
                table.clear();
            }
            para.push(t);
        }
    }
    if let Some(lines) = code {
        out.push(lines.join("\n"));
    }
    flush(&mut para, &mut table, &mut out);
    out
}

/// Applies a review: fixes, removals and the new order. Blocks the order
/// forgets (and nobody removed) stay, right after the block that came
/// before them in the copy.
fn apply_review(
    pieces: &mut Vec<Piece>,
    removed: &HashSet<u32>,
    replaced: Vec<(u32, String)>,
    order: &[u32],
) {
    for (id, text) in replaced {
        if let Some(p) = pieces.iter_mut().find(|p| p.id == id)
            && !text.trim().is_empty()
        {
            p.text = text.trim().to_string();
        }
    }
    pieces.retain(|p| !removed.contains(&p.id));
    if order.is_empty() {
        return;
    }
    let mut by_id: HashMap<u32, Piece> = pieces.iter().map(|p| (p.id, p.clone())).collect();
    let mut sorted: Vec<u32> = order
        .iter()
        .filter(|id| by_id.contains_key(id))
        .copied()
        .collect::<Vec<_>>();
    let mut placed: HashSet<u32> = HashSet::new();
    sorted.retain(|id| placed.insert(*id));
    let original: Vec<u32> = pieces.iter().map(|p| p.id).collect();
    for (k, id) in original.iter().enumerate() {
        if placed.contains(id) {
            continue;
        }
        let at = original[..k]
            .iter()
            .rev()
            .find_map(|prev| sorted.iter().position(|s| s == prev))
            .map_or(0, |pos| pos + 1);
        sorted.insert(at, *id);
        placed.insert(*id);
    }
    *pieces = sorted
        .into_iter()
        .filter_map(|id| by_id.remove(&id))
        .collect();
}

/// Table cells of a `| a | b |` row.
fn cells(row: &str) -> Vec<String> {
    let inner = row.trim().trim_start_matches('|').trim_end_matches('|');
    inner.split('|').map(|c| c.trim().to_string()).collect()
}

fn is_separator(row: &str) -> bool {
    row.chars().all(|c| matches!(c, '|' | '-' | ':' | ' '))
}

/// The copy as document blocks. Headings and figures keep the time they
/// were seen at; the rest of the text goes without one.
fn to_blocks(pieces: &[Piece]) -> Vec<Block> {
    let mut blocks: Vec<Block> = Vec::new();
    for p in pieces {
        let t0 = Some(MediaTime::from_millis(p.t_ms));
        for text in split_blocks(&p.text) {
            let first = text.lines().next().unwrap_or_default().trim().to_string();
            if is_fence(&first) {
                let language = first.trim_start_matches('`').trim().to_string();
                let body: Vec<&str> = text.lines().skip(1).collect();
                let body = match body.last() {
                    Some(l) if is_fence(l.trim()) => &body[..body.len() - 1],
                    _ => &body[..],
                };
                blocks.push(Block::Code {
                    language: (!language.is_empty()).then_some(language),
                    text: body.join("\n"),
                });
            } else if is_image(&first) {
                let inner = &first["[[imagen:".len()..first.len() - 2];
                let (file, caption) = inner.split_once('|').unwrap_or((inner, ""));
                blocks.push(Block::Image {
                    file: file.to_string(),
                    caption: caption.to_string(),
                    t: t0,
                });
            } else if is_heading(&first) {
                let level = first.chars().take_while(|c| *c == '#').count().clamp(1, 3) as u8;
                blocks.push(Block::Heading {
                    level,
                    text: first.trim_start_matches('#').trim().to_string(),
                    t: t0,
                });
            } else if let Some((ordered, rest)) = list_item(&first) {
                let item = TimedText {
                    text: rest.to_string(),
                    t: None,
                };
                match blocks.last_mut() {
                    Some(Block::List { items, ordered: o }) if *o == ordered => items.push(item),
                    _ => blocks.push(Block::List {
                        items: vec![item],
                        ordered,
                    }),
                }
            } else if is_table_row(&first) {
                let rows: Vec<Vec<String>> = text
                    .lines()
                    .map(str::trim)
                    .filter(|l| is_table_row(l) && !is_separator(l))
                    .map(cells)
                    .collect();
                // A table split across two batches is one table.
                match blocks.last_mut() {
                    Some(Block::Table { rows: prev, .. })
                        if prev.first().map(Vec::len) == rows.first().map(Vec::len) =>
                    {
                        prev.extend(rows)
                    }
                    _ => blocks.push(Block::Table { rows, t: None }),
                }
            } else {
                blocks.push(Block::Paragraph { text, t: None });
            }
        }
    }
    blocks
}

#[cfg(test)]
mod tests {
    use super::*;

    fn piece(id: u32, text: &str, t_ms: u64) -> Piece {
        Piece {
            id,
            text: text.into(),
            t_ms,
            sources: vec![0],
        }
    }

    fn frame(t_ms: u64, lines: &[&str]) -> Frame {
        Frame {
            t_ms,
            file: PathBuf::new(),
            lines: lines
                .iter()
                .enumerate()
                .map(|(i, l)| Line {
                    text: (*l).into(),
                    cx: 0.5,
                    cy: (i as f32 + 0.5) / lines.len() as f32,
                })
                .collect(),
        }
    }

    fn capture(t_ms: u64) -> Capture {
        Capture {
            t_ms,
            crop: PathBuf::new(),
            ocr: String::new(),
        }
    }

    #[test]
    fn markdown_splits_into_blocks() {
        let md = "# Título\nUna línea\ncontinúa aquí.\n\n- uno\n- dos\n| A | B |\n| --- | --- |\n| 1 | 2 |\n[[imagen:documentos/x.jpg|Pie]]\n```html\n<p>a</p>\n\n<p>b</p>\n```\nFinal";
        assert_eq!(
            split_blocks(md),
            [
                "# Título",
                "Una línea continúa aquí.",
                "- uno",
                "- dos",
                "| A | B |\n| --- | --- |\n| 1 | 2 |",
                "[[imagen:documentos/x.jpg|Pie]]",
                "```html\n<p>a</p>\n\n<p>b</p>\n```",
                "Final"
            ]
        );
    }

    #[test]
    fn blocks_keep_lists_tables_figures_and_code() {
        let pieces = vec![
            piece(1, "## Proceso de enrolado", 1000),
            piece(2, "1. Ingresar al sistema", 1000),
            piece(3, "2. Seleccionar la empresa", 1000),
            piece(4, "| Campo | Valor |\n| --- | --- |\n| RUT | 1-9 |", 5000),
            piece(5, "| Nombre | Ana |", 9000),
            piece(6, "[[imagen:documentos/0-1-1.jpg|Asignar huella]]", 9000),
            piece(7, "```sql\nSELECT 1;\n```", 9000),
            piece(8, "Texto corrido.", 9000),
        ];
        let blocks = to_blocks(&pieces);
        assert!(
            matches!(&blocks[0], Block::Heading { level: 2, text, t: Some(_) } if text == "Proceso de enrolado")
        );
        assert!(matches!(&blocks[1], Block::List { items, ordered: true } if items.len() == 2));
        match &blocks[2] {
            Block::Table { rows, .. } => assert_eq!(rows.len(), 3),
            other => panic!("{other:?}"),
        }
        assert!(matches!(&blocks[3], Block::Image { file, .. } if file == "documentos/0-1-1.jpg"));
        assert!(
            matches!(&blocks[4], Block::Code { language: Some(l), text } if l == "sql" && text == "SELECT 1;")
        );
        // Plain text carries no time: it is a detail of headings and figures.
        assert!(matches!(&blocks[5], Block::Paragraph { t: None, .. }));
    }

    #[test]
    fn review_removes_replaces_and_reorders() {
        let mut pieces = vec![piece(1, "B", 0), piece(2, "A", 0), piece(3, "A copia", 0)];
        let removed: HashSet<u32> = [3].into();
        apply_review(&mut pieces, &removed, vec![(1, "B bien".into())], &[2, 1]);
        let texts: Vec<&str> = pieces.iter().map(|p| p.text.as_str()).collect();
        assert_eq!(texts, ["A", "B bien"]);
    }

    #[test]
    fn blocks_the_order_forgets_stay_after_their_neighbour() {
        let mut pieces = vec![
            piece(1, "a", 0),
            piece(2, "b", 0),
            piece(3, "c", 0),
            piece(4, "x", 0),
            piece(5, "y", 0),
        ];
        // The second branch (4, 5) goes first; 2 is forgotten.
        apply_review(&mut pieces, &HashSet::new(), vec![], &[4, 5, 1, 3]);
        let texts: Vec<&str> = pieces.iter().map(|p| p.text.as_str()).collect();
        assert_eq!(texts, ["x", "y", "a", "b", "c"]);
    }

    #[test]
    fn the_order_takes_numbers_and_ranges() {
        let order = ["3-5", "1", "2–2", "4", "9", "x", "7-6"].map(String::from);
        assert_eq!(parse_order(&order, 7), [3, 4, 5, 1, 2, 7, 6]);
    }

    #[test]
    fn figures_replace_their_placeholders() {
        let figs = vec![Some("[[imagen:documentos/a.jpg|A]]".to_string()), None];
        assert_eq!(
            with_figures("Antes\n[[figura 1]]\n[[figura 2]]\nDespués", &figs),
            "Antes\n[[imagen:documentos/a.jpg|A]]\nDespués"
        );
    }

    #[test]
    fn new_lines_are_recognised_despite_one_misread_letter() {
        let a = line_keys("Una vez ingresados los datos del trabajador presionamos guardar, este proceso genera el registro en el sistema.").unwrap();
        let b = line_keys("Una vez ingresados los datos del trabajador presionamos guardar, este proceso genera el registro en el ststema.").unwrap();
        assert_eq!(a[0], b[0]);
        assert!(line_keys("2 1 2 3 4 S 6").is_none());
    }

    #[test]
    fn while_scrolling_one_frame_per_screenful_is_kept() {
        // Twelve lines of a document, scrolled one line per frame with four
        // lines on screen, then a jump to another page.
        let doc: Vec<String> = (0..12)
            .map(|i| format!("Esta es la línea número {i} del documento de prueba"))
            .collect();
        let words = [
            "cero", "uno", "dos", "tres", "cuatro", "cinco", "seis", "siete", "ocho", "nueve",
            "diez", "once",
        ];
        let doc: Vec<String> = doc
            .iter()
            .zip(words)
            .map(|(l, w)| format!("{w} {l} {w}"))
            .collect();
        let mut frames: Vec<Frame> = (0..=8)
            .map(|s| {
                let lines: Vec<&str> = doc[s..s + 4].iter().map(String::as_str).collect();
                frame(s as u64 * 1000, &lines)
            })
            .collect();
        frames.push(frame(
            20_000,
            &[
                "Otra página completamente distinta primera",
                "Otra página completamente distinta segunda",
                "Otra página completamente distinta tercera",
            ],
        ));
        let picked = novel_frames(&frames, [0.0, 0.0, 1.0, 1.0]);
        let times: Vec<u64> = picked.iter().map(|&(i, _)| frames[i].t_ms).collect();
        // Every line is on some kept frame, with far fewer frames than nine.
        let mut covered: HashSet<&str> = HashSet::new();
        for &(i, _) in &picked {
            covered.extend(frames[i].lines.iter().map(|l| l.text.as_str()));
        }
        assert!(
            doc.iter().all(|l| covered.contains(l.as_str())),
            "{times:?}"
        );
        assert!(picked.len() <= 5, "{times:?}");
        assert_eq!(*times.last().unwrap(), 20_000);
    }

    #[test]
    fn branches_split_where_the_recording_jumps() {
        let mut caps: Vec<Capture> = (0..24).map(|i| capture(i * 1000)).collect();
        // Another version of the document comes up after a long gap.
        for c in caps.iter_mut().skip(10) {
            c.t_ms += 500_000;
        }
        let branches = split_branches(&caps);
        assert_eq!(branches.len(), 2);
        assert_eq!((branches[0].from, branches[0].to), (0, 10));
        assert_eq!((branches[1].from, branches[1].to), (10, 24));
        assert_eq!(split_branches(&caps[..5]).len(), 1);
        assert!(split_branches(&[]).is_empty());
    }

    #[test]
    fn long_copies_show_headings_and_the_part_near_the_captures() {
        let mut pieces = vec![piece(1, "# Artículo 1", 0)];
        for i in 2..200 {
            pieces.push(piece(i, &format!("Párrafo de relleno número {i} con texto suficiente para ocupar sitio en la copia larga"), 0));
        }
        pieces[100].text = "El sistema deberá enviar el comprobante de marcación por correo".into();
        let mut cap = capture(0);
        cap.ocr = "El sistema deberá enviar el comprobante de marcación por correo".into();
        let ctx = context(&pieces, &[cap], &[0]);
        assert!(ctx.contains("[1] # Artículo 1"));
        assert!(ctx.contains("[101] El sistema deberá"));
        assert!(ctx.contains("[199] "));
        assert!(!ctx.contains("[50] "));
        assert!(ctx.len() < 8_000);
    }

    #[test]
    fn par_map_keeps_the_order() {
        let items: Vec<u64> = (0..20).collect();
        let out = par_map(&items, 4, |i, x| {
            std::thread::sleep(std::time::Duration::from_millis(20 - *x));
            i as u64 * 10 + x
        });
        assert_eq!(out, (0..20).map(|x| x * 11).collect::<Vec<_>>());
    }

    #[test]
    fn the_median_box_ignores_a_stray_layout() {
        let b = median_box(&[
            [0.2, 0.2, 0.5, 0.6],
            [0.21, 0.19, 0.5, 0.6],
            [0.0, 0.0, 1.0, 1.0],
        ])
        .unwrap();
        assert!((b[0] - 0.19).abs() < 0.02 && (b[2] - 0.52).abs() < 0.03);
    }

    #[test]
    fn schemas_are_strict() {
        fn check(v: &Value) {
            if let Some(obj) = v.as_object() {
                if obj.get("type") == Some(&json!("object")) {
                    let props = obj["properties"].as_object().unwrap();
                    assert_eq!(props.len(), obj["required"].as_array().unwrap().len());
                    assert_eq!(obj["additionalProperties"], json!(false));
                }
                obj.values().for_each(check);
            } else if let Some(arr) = v.as_array() {
                arr.iter().for_each(check);
            }
        }
        for s in [
            locate_schema(),
            screen_schema(),
            read_schema(),
            review_schema(),
            verify_schema(),
        ] {
            check(&s);
        }
    }
}
