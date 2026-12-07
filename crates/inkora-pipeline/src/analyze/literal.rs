//! Documents copied from the screen ("literal" outputs), in four stages,
//! saved after each step so a pause goes on where it stopped:
//!
//! 1. Captures (local, plus one AI call): frames where the screen shows
//!    text, read by the OCR; a vision model says where the document is on
//!    screen (without the browser, rulers, call tiles or taskbar); of the
//!    frames that show something new there, the ones with another window or
//!    another document are set aside (AI, on small copies, by groups) and
//!    the rest are cropped to it.
//! 2. Reading: a vision model copies the document from the crops, in small
//!    batches and in order, adding only what is not copied yet, as Markdown
//!    (headings, lists, tables, figures). The OCR goes along as a hint for
//!    exact figures and codes.
//! 3. Review: a model reads the whole copy and removes repeats and interface
//!    leftovers, fixes evident misreadings, puts blocks in order and lists
//!    what is still doubtful.
//! 4. Doubts: each doubt is checked again on the captures it came from.

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use inkora_ai::AiTask;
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
const LITERAL_VERSION: u32 = 2;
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
/// The copy so far is shown whole up to this size; beyond, each block is
/// cut short (the numbering stays, so insertions still find their place).
const DOC_CHARS: usize = 40_000;
/// Copy reviewed per call.
const REVIEW_CHARS: usize = 60_000;
/// Calls to check doubts, and doubts per call.
const MAX_DOUBT_CALLS: usize = 8;
const DOUBTS_PER_CALL: usize = 8;
/// OCR lines with fewer letters are noise for deciding what is new.
const MIN_LINE_LETTERS: usize = 10;
/// A capture is kept when it shows at least this many new lines.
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
    batches_done: usize,
    pieces: Vec<Piece>,
    next_id: u32,
    figures: usize,
    reviewed: bool,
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
    order: Vec<i64>,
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
        ("order", array(json!({"type": "integer"}))),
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
                let g = from / SCREEN_BATCH;
                progress(
                    CopyPhase::Screen {
                        done: g,
                        total: groups,
                    },
                    0.26 + 0.04 * g as f32 / groups.max(1) as f32,
                );
                let part: Vec<usize> = candidates
                    [from..(from + SCREEN_BATCH).min(candidates.len())]
                    .iter()
                    .map(|&(f, _)| f)
                    .collect();
                let shown = self.screen(out, &frames, &part, &state.description, &work)?;
                state.shown.extend(shown);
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

        // 2. Reading, batch by batch.
        let batches: Vec<Vec<usize>> = (0..captures.len())
            .collect::<Vec<_>>()
            .chunks(BATCH)
            .map(<[usize]>::to_vec)
            .collect();
        let figures_dir = self.session_dir.join("documentos");
        while state.batches_done < batches.len() {
            let b = state.batches_done;
            progress(
                CopyPhase::Read {
                    done: b,
                    total: batches.len(),
                },
                0.3 + 0.45 * b as f32 / batches.len() as f32,
            );
            self.read_batch(
                out,
                &captures,
                &batches[b],
                &mut state,
                &figures_dir,
                index_in_plan,
            )?;
            state.batches_done += 1;
            save(&state)?;
        }

        // 3. Review.
        if !state.reviewed {
            self.review(out, range, &mut state, &progress)?;
            state.reviewed = true;
            save(&state)?;
        }

        // 4. Doubts.
        if !state.verified {
            self.verify(&captures, &mut state, &progress)?;
            state.verified = true;
            save(&state)?;
        }

        let blocks = to_blocks(&state.pieces);
        let _ = std::fs::remove_dir_all(&work);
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

    fn read_frames(
        &self,
        index: &visual::VisualIndex,
        range: (MediaTime, MediaTime),
        work: &Path,
        progress: &impl Fn(CopyPhase, f32),
    ) -> Result<Vec<Frame>> {
        let instants = visual::reading_instants(index, range);
        let lang = self
            .settings
            .ocr_language
            .clone()
            .or_else(|| Some("es".into()));
        let dir = work.join("fotogramas");
        std::fs::create_dir_all(&dir)?;
        let total = instants.len();
        let mut frames = Vec::new();
        let mut last_hash: Option<u64> = None;
        for (i, t) in instants.iter().enumerate() {
            if self.cancel.load(std::sync::atomic::Ordering::Relaxed) {
                anyhow::bail!("cancelado");
            }
            progress(
                CopyPhase::Frames { done: i, total },
                0.25 * i as f32 / total.max(1) as f32,
            );
            let path = dir.join(format!("{}.jpg", t.as_millis()));
            if !path.is_file() {
                inkora_media::frames::extract_jpeg(&self.session.media.path, *t, &path, 1920)?;
            }
            // Identical consecutive frames add nothing.
            let hash = image_ops::dhash(&path)?;
            let same = last_hash.is_some_and(|h| image_ops::hamming(h, hash) <= 1);
            last_hash = Some(hash);
            if same {
                let _ = std::fs::remove_file(&path);
                continue;
            }
            let ocr = inkora_vision::ocr::recognize(&path, lang.as_deref())?;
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
                continue;
            }
            frames.push(Frame {
                t_ms: t.as_millis(),
                file: path,
                lines,
            });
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
            .request("documento-zona", prompt)?
            .with_schema("document_area", locate_schema())
            .with_images(images);
        let (a, _) = self.ai.json::<LocateAnswer>(
            self.shared,
            self.id,
            "documento-zona",
            self.ai.for_task(AiTask::ReadScreen),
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
            .request("documento-filtrar", prompt)?
            .with_schema("document_frames", screen_schema())
            .with_images(images);
        let (a, _) = self.ai.json::<ScreenAnswer>(
            self.shared,
            self.id,
            "documento-filtrar",
            self.ai.for_task(AiTask::ReadScreen),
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

    fn read_batch(
        &self,
        out: &PlannedOutput,
        captures: &[Capture],
        batch: &[usize],
        state: &mut State,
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
                ("description", &state.description),
                ("count", &batch.len().to_string()),
                ("document", &numbered(&state.pieces, DOC_CHARS)),
                ("ocr", &ocr),
            ],
        );
        let images: Vec<PathBuf> = batch.iter().map(|&c| captures[c].crop.clone()).collect();
        let request = self
            .request("documento-leer", prompt)?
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
                    state.figures += 1;
                    let name = format!(
                        "{index_in_plan}-{}-{}.jpg",
                        captures[batch[k]].t_ms, state.figures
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
        let mut insertions: Vec<(usize, usize, Vec<String>)> = a
            .insertions
            .iter()
            .enumerate()
            .map(|(order, ins)| {
                let len = state.pieces.len();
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
        for (at, _, blocks) in insertions {
            let new: Vec<Piece> = blocks
                .into_iter()
                .map(|text| {
                    state.next_id += 1;
                    Piece {
                        id: state.next_id,
                        text,
                        t_ms,
                        sources: batch.to_vec(),
                    }
                })
                .collect();
            state.pieces.splice(at..at, new);
        }
        Ok(())
    }

    fn review(
        &self,
        out: &PlannedOutput,
        range: (MediaTime, MediaTime),
        state: &mut State,
        progress: &impl Fn(CopyPhase, f32),
    ) -> Result<()> {
        if state.pieces.is_empty() {
            return Ok(());
        }
        // Windows of whole blocks, numbered as in the full copy.
        let mut windows: Vec<(usize, usize)> = Vec::new();
        let mut start = 0;
        let mut size = 0;
        for (i, p) in state.pieces.iter().enumerate() {
            if size > 0 && size + p.text.len() > REVIEW_CHARS {
                windows.push((start, i));
                start = i;
                size = 0;
            }
            size += p.text.len() + 8;
        }
        windows.push((start, state.pieces.len()));
        let transcript = transcript_text(&self.segments, Some(range), 20_000);
        let ids: Vec<u32> = state.pieces.iter().map(|p| p.id).collect();
        let id_at = |n: i64| -> Option<u32> {
            usize::try_from(n - 1)
                .ok()
                .and_then(|i| ids.get(i))
                .copied()
        };
        let mut removed: HashSet<u32> = HashSet::new();
        let mut replaced: Vec<(u32, String)> = Vec::new();
        let mut order: Option<Vec<u32>> = None;
        let mut doubts: Vec<Doubt> = Vec::new();
        let parts = windows.len();
        for (w, &(s, e)) in windows.iter().enumerate() {
            progress(
                CopyPhase::Review {
                    done: w,
                    total: parts,
                },
                0.75 + 0.15 * w as f32 / parts as f32,
            );
            let part = if parts > 1 {
                format!(
                    "Esta es la parte {} de {parts} de la copia (bloques {} a {}).\n\n",
                    w + 1,
                    s + 1,
                    e
                )
            } else {
                String::new()
            };
            let listing = numbered_range(&state.pieces, s, e);
            let prompt = render(
                REVIEW,
                &[
                    ("title", &self.session.title),
                    ("output_title", &out.title),
                    ("output_instructions", &out.instructions),
                    ("part", &part),
                    ("document", &listing),
                    (
                        "transcript",
                        if transcript.trim().is_empty() {
                            "(sin transcripción)"
                        } else {
                            &transcript
                        },
                    ),
                ],
            );
            let request = self
                .request("documento-revisar", prompt)?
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
            if parts == 1 && !a.order.is_empty() {
                order = Some(a.order.iter().filter_map(|n| id_at(*n)).collect());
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
        apply_review(&mut state.pieces, &removed, replaced, order);
        state.doubts = doubts
            .into_iter()
            .filter(|d| {
                !d.fragment.trim().is_empty()
                    && state
                        .pieces
                        .iter()
                        .any(|p| p.id == d.piece && p.text.contains(d.fragment.as_str()))
            })
            .collect();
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
        let total = groups.len();
        for (g, (sources, list)) in groups.iter().enumerate() {
            progress(
                CopyPhase::Verify { done: g, total },
                0.9 + 0.1 * g as f32 / total.max(1) as f32,
            );
            let images: Vec<PathBuf> = sources
                .iter()
                .filter_map(|&c| captures.get(c).map(|c| c.crop.clone()))
                .collect();
            if images.is_empty() {
                continue;
            }
            let listing: String = list
                .iter()
                .enumerate()
                .map(|(k, &i)| {
                    let d = &state.doubts[i];
                    let text = state
                        .pieces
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
                .request("documento-verificar", prompt)?
                .with_schema("checked", verify_schema())
                .with_images(images);
            let (a, _) = self.ai.json::<VerifyAnswer>(
                self.shared,
                self.id,
                "documento-verificar",
                self.ai.for_task(AiTask::ReadScreen),
                request,
                self.cancel,
            )?;
            for c in a.answers {
                let Some(&i) = usize::try_from(c.doubt - 1).ok().and_then(|k| list.get(k)) else {
                    continue;
                };
                let d = state.doubts[i].clone();
                if let Some(p) = state.pieces.iter_mut().find(|p| p.id == d.piece) {
                    let fixed = if c.visible && !c.text.trim().is_empty() {
                        c.text.trim().to_string()
                    } else {
                        format!("{} [?]", d.fragment)
                    };
                    p.text = p.text.replacen(&d.fragment, &fixed, 1);
                }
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
/// how many lines are new.
fn novel_frames(frames: &[Frame], region: [f32; 4]) -> Vec<(usize, usize)> {
    let mut seen: HashSet<String> = HashSet::new();
    let mut picked: Vec<(usize, usize)> = Vec::new(); // (frame, new lines)
    for (i, f) in frames.iter().enumerate() {
        let mut new = 0;
        let mut total = 0;
        let mut keys = Vec::new();
        for l in f.lines_in(region) {
            let Some([head, tail]) = line_keys(&l.text) else {
                continue;
            };
            total += 1;
            if !seen.contains(&head) && !seen.contains(&tail) {
                new += 1;
            }
            keys.push(head);
            keys.push(tail);
        }
        if total >= 3 && new >= MIN_NEW_LINES.min(total) {
            seen.extend(keys);
            picked.push((i, new));
        }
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

/// The copy as `[n] block` lines; past `max` characters every block is cut
/// short, keeping its number.
fn numbered(pieces: &[Piece], max: usize) -> String {
    if pieces.is_empty() {
        return "(todavía nada)".into();
    }
    let total: usize = pieces.iter().map(|p| p.text.len()).sum();
    let cut = total > max;
    pieces
        .iter()
        .enumerate()
        .map(|(i, p)| {
            if cut && p.text.len() > 120 {
                format!("[{}] {}…", i + 1, short(&p.text, 120))
            } else {
                format!("[{}] {}", i + 1, p.text)
            }
        })
        .collect::<Vec<_>>()
        .join("\n\n")
}

fn numbered_range(pieces: &[Piece], start: usize, end: usize) -> String {
    pieces[start..end]
        .iter()
        .enumerate()
        .map(|(k, p)| format!("[{}] {}", start + k + 1, p.text))
        .collect::<Vec<_>>()
        .join("\n\n")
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

/// Splits Markdown into blocks: each heading, list item, image and table
/// is one; consecutive text lines make one paragraph.
fn split_blocks(markdown: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut para: Vec<&str> = Vec::new();
    let mut table: Vec<&str> = Vec::new();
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
        if t.is_empty() {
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
    flush(&mut para, &mut table, &mut out);
    out
}

fn apply_review(
    pieces: &mut Vec<Piece>,
    removed: &HashSet<u32>,
    replaced: Vec<(u32, String)>,
    order: Option<Vec<u32>>,
) {
    for (id, text) in replaced {
        if let Some(p) = pieces.iter_mut().find(|p| p.id == id)
            && !text.trim().is_empty()
        {
            p.text = text.trim().to_string();
        }
    }
    pieces.retain(|p| !removed.contains(&p.id));
    // A new order only counts if it has every block left, once.
    if let Some(order) = order {
        let mut wanted = order.clone();
        wanted.sort_unstable();
        wanted.dedup();
        let mut have: Vec<u32> = pieces.iter().map(|p| p.id).collect();
        have.sort_unstable();
        if wanted == have && order.len() == have.len() {
            let mut sorted = Vec::with_capacity(pieces.len());
            for id in order {
                if let Some(i) = pieces.iter().position(|p| p.id == id) {
                    sorted.push(pieces.remove(i));
                }
            }
            *pieces = sorted;
        }
    }
}

/// Table cells of a `| a | b |` row.
fn cells(row: &str) -> Vec<String> {
    let inner = row.trim().trim_start_matches('|').trim_end_matches('|');
    inner.split('|').map(|c| c.trim().to_string()).collect()
}

fn is_separator(row: &str) -> bool {
    row.chars().all(|c| matches!(c, '|' | '-' | ':' | ' '))
}

/// The copy as document blocks. A time goes on headings and on the first
/// block read from each batch of captures.
fn to_blocks(pieces: &[Piece]) -> Vec<Block> {
    let mut blocks: Vec<Block> = Vec::new();
    let mut last_t: Option<u64> = None;
    for p in pieces {
        let fresh = last_t != Some(p.t_ms);
        last_t = Some(p.t_ms);
        let t0 = Some(MediaTime::from_millis(p.t_ms));
        for (k, text) in split_blocks(&p.text).into_iter().enumerate() {
            let t = (fresh && k == 0).then_some(t0).flatten();
            let first = text.lines().next().unwrap_or_default().trim().to_string();
            if is_image(&first) {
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
                    t,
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
                    _ => blocks.push(Block::Table { rows, t }),
                }
            } else {
                blocks.push(Block::Paragraph { text, t });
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

    #[test]
    fn markdown_splits_into_blocks() {
        let md = "# Título\nUna línea\ncontinúa aquí.\n\n- uno\n- dos\n| A | B |\n| --- | --- |\n| 1 | 2 |\n[[imagen:documentos/x.jpg|Pie]]\nFinal";
        assert_eq!(
            split_blocks(md),
            [
                "# Título",
                "Una línea continúa aquí.",
                "- uno",
                "- dos",
                "| A | B |\n| --- | --- |\n| 1 | 2 |",
                "[[imagen:documentos/x.jpg|Pie]]",
                "Final"
            ]
        );
    }

    #[test]
    fn blocks_keep_lists_tables_and_figures() {
        let pieces = vec![
            piece(1, "## Proceso de enrolado", 1000),
            piece(2, "1. Ingresar al sistema", 1000),
            piece(3, "2. Seleccionar la empresa", 1000),
            piece(4, "| Campo | Valor |\n| --- | --- |\n| RUT | 1-9 |", 5000),
            piece(5, "| Nombre | Ana |", 9000),
            piece(6, "[[imagen:documentos/0-1-1.jpg|Asignar huella]]", 9000),
        ];
        let blocks = to_blocks(&pieces);
        assert!(
            matches!(&blocks[0], Block::Heading { level: 2, text, .. } if text == "Proceso de enrolado")
        );
        assert!(matches!(&blocks[1], Block::List { items, ordered: true } if items.len() == 2));
        match &blocks[2] {
            Block::Table { rows, .. } => assert_eq!(rows.len(), 3),
            other => panic!("{other:?}"),
        }
        assert!(matches!(&blocks[3], Block::Image { file, .. } if file == "documentos/0-1-1.jpg"));
    }

    #[test]
    fn review_removes_replaces_and_reorders() {
        let mut pieces = vec![piece(1, "B", 0), piece(2, "A", 0), piece(3, "A copia", 0)];
        let removed: HashSet<u32> = [3].into();
        apply_review(
            &mut pieces,
            &removed,
            vec![(1, "B bien".into())],
            Some(vec![2, 1]),
        );
        let texts: Vec<&str> = pieces.iter().map(|p| p.text.as_str()).collect();
        assert_eq!(texts, ["A", "B bien"]);
        // An order that loses a block is ignored.
        apply_review(&mut pieces, &HashSet::new(), vec![], Some(vec![1]));
        assert_eq!(pieces.len(), 2);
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
