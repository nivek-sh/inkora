//! What the AI stages produce from a session. Every result points into the
//! recording through [`MediaTime`] and is stored as JSON, versioned by the
//! output row that holds it.

use serde::{Deserialize, Serialize};

use crate::MediaTime;

/// A rectangle in a frame, as fractions of its width and height (0–1), so
/// it stays valid whatever size the screenshot is shown at.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl Rect {
    pub fn union(self, other: Rect) -> Rect {
        let x0 = self.x.min(other.x);
        let y0 = self.y.min(other.y);
        let x1 = (self.x + self.w).max(other.x + other.w);
        let y1 = (self.y + self.h).max(other.y + other.h);
        Rect {
            x: x0,
            y: y0,
            w: x1 - x0,
            h: y1 - y0,
        }
    }

    /// Grown by `by` on every side, kept inside the frame.
    pub fn padded(self, by: f32) -> Rect {
        let x = (self.x - by).max(0.0);
        let y = (self.y - by).max(0.0);
        Rect {
            x,
            y,
            w: (self.x + self.w + by).min(1.0) - x,
            h: (self.y + self.h + by).min(1.0) - y,
        }
    }
}

/// A screenshot taken from the video.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Frame {
    pub id: i64,
    pub t: MediaTime,
    /// Path relative to the session folder.
    pub file: String,
    pub width: u32,
    pub height: u32,
    pub ocr_text: Option<String>,
}

/// A chapter: a stretch of the recording about one topic.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Chapter {
    pub start: MediaTime,
    pub end: MediaTime,
    pub title: String,
    pub summary: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MomentKind {
    /// Something done on screen ("click Save").
    Action,
    /// An option or value changed.
    Setting,
    Decision,
    Warning,
    Tip,
    Explanation,
}

impl MomentKind {
    pub fn label(self) -> &'static str {
        match self {
            Self::Action => "Acción",
            Self::Setting => "Configuración",
            Self::Decision => "Decisión",
            Self::Warning => "Advertencia",
            Self::Tip => "Consejo",
            Self::Explanation => "Explicación",
        }
    }
}

/// What the screen showed at a moment, read by a vision model.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct VisualFinding {
    /// Frame after the action.
    pub frame_id: i64,
    /// Frame before it, when the action changed the screen.
    pub before_frame_id: Option<i64>,
    /// Name of the control or option involved, as shown on screen.
    pub element: Option<String>,
    /// Its value after the change, if any.
    pub value: Option<String>,
    pub description: String,
    pub highlight: Option<Rect>,
    /// Screenshot with the highlight drawn, relative to the session folder.
    pub annotated_file: Option<String>,
}

/// Something worth keeping: an action, a setting changed, a decision…
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Moment {
    /// The instant that matters (the click, the words "hacemos esto").
    pub t: MediaTime,
    pub start: MediaTime,
    pub end: MediaTime,
    pub kind: MomentKind,
    pub title: String,
    pub detail: String,
    /// Whether what happens can only be understood by looking at the screen.
    pub on_screen: bool,
    pub visual: Option<VisualFinding>,
}

/// Chapters and moments: the map of the session the other outputs use.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct SessionMap {
    pub chapters: Vec<Chapter>,
    pub moments: Vec<Moment>,
}

/// A sentence tied to an instant of the recording.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TimedText {
    pub text: String,
    pub t: Option<MediaTime>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SummarySection {
    pub title: String,
    pub t: Option<MediaTime>,
    pub body: String,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Summary {
    pub title: String,
    pub overview: String,
    pub key_points: Vec<TimedText>,
    pub decisions: Vec<TimedText>,
    pub action_items: Vec<TimedText>,
    pub sections: Vec<SummarySection>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct GuideStep {
    pub t: MediaTime,
    pub title: String,
    pub instruction: String,
    /// Control or option the step uses, as shown on screen.
    pub element: Option<String>,
    pub value: Option<String>,
    /// Screenshot (annotated when there is a highlight), relative to the
    /// session folder.
    pub image: Option<String>,
    pub frame_id: Option<i64>,
}

/// A step-by-step guide to repeat what the recording shows.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Guide {
    pub title: String,
    pub intro: String,
    pub steps: Vec<GuideStep>,
    pub notes: Vec<TimedText>,
}

/// A block of a custom output.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Block {
    Heading {
        level: u8,
        text: String,
        t: Option<MediaTime>,
    },
    Paragraph {
        text: String,
        t: Option<MediaTime>,
    },
    List {
        items: Vec<TimedText>,
        ordered: bool,
    },
    Image {
        file: String,
        caption: String,
        t: Option<MediaTime>,
    },
    /// Part of the source nobody could read (literal mode).
    Gap {
        t: Option<MediaTime>,
    },
    /// A table copied from the screen; the first row is the header.
    Table {
        rows: Vec<Vec<String>>,
        t: Option<MediaTime>,
    },
    /// Code or any text whose lines and spaces matter, shown as is.
    Code {
        language: Option<String>,
        text: String,
    },
}

/// An output shaped by the session instructions.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Document {
    pub title: String,
    pub blocks: Vec<Block>,
}

/// Where documents show the instant of the recording each part comes from.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TimeMarks {
    /// Only on headings: one per section, as a detail.
    #[default]
    Headings,
    /// On every heading, paragraph, item and figure that has one.
    Everywhere,
    None,
}

/// Rows of a Markdown table (`| a | b |` lines), without the separator
/// row; empty when `text` is not one.
pub fn markdown_table(text: &str) -> Vec<Vec<String>> {
    let lines: Vec<&str> = text
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .collect();
    if lines.is_empty() || !lines.iter().all(|l| l.starts_with('|')) {
        return Vec::new();
    }
    lines
        .into_iter()
        .filter(|l| !l.chars().all(|c| matches!(c, '|' | '-' | ':' | ' ')))
        .map(|l| {
            l.trim_start_matches('|')
                .trim_end_matches('|')
                .split('|')
                .map(|c| c.trim().to_string())
                .collect()
        })
        .collect()
}

impl Document {
    /// Fixes how older or sloppy outputs are put together: code written as
    /// a paragraph with ``` becomes a code block, tables written as text
    /// become tables, and empty blocks go.
    pub fn tidy(mut self) -> Self {
        let mut out: Vec<Block> = Vec::with_capacity(self.blocks.len());
        for block in self.blocks.drain(..) {
            match block {
                Block::Paragraph { text, t } => {
                    let trimmed = text.trim();
                    if trimmed.is_empty() {
                        continue;
                    }
                    if let Some(rest) = trimmed.strip_prefix("```") {
                        let (first, body) = rest.split_once('\n').unwrap_or((rest, ""));
                        let body = body.trim_end();
                        let body = body
                            .strip_suffix("```")
                            .unwrap_or(body)
                            .trim_end_matches('\n');
                        let language = first.trim();
                        out.push(Block::Code {
                            language: (!language.is_empty()).then(|| language.to_string()),
                            text: body.to_string(),
                        });
                        continue;
                    }
                    let rows = markdown_table(trimmed);
                    if rows.len() > 1 && trimmed.contains('\n') {
                        out.push(Block::Table { rows, t });
                        continue;
                    }
                    // Lines that all start with a dash are a list.
                    let lines: Vec<&str> = trimmed.lines().map(str::trim).collect();
                    let bullets: Vec<&str> = lines
                        .iter()
                        .filter_map(|l| l.strip_prefix("- ").or_else(|| l.strip_prefix("* ")))
                        .collect();
                    if lines.len() > 1 && bullets.len() == lines.len() {
                        let items = bullets
                            .into_iter()
                            .map(|b| TimedText {
                                text: b.trim().to_string(),
                                t: None,
                            })
                            .collect();
                        out.push(Block::List {
                            items,
                            ordered: false,
                        });
                        continue;
                    }
                    out.push(Block::Paragraph { text, t });
                }
                Block::List { items, ordered } => {
                    let items: Vec<TimedText> = items
                        .into_iter()
                        .filter(|i| !i.text.trim().is_empty())
                        .collect();
                    if items.is_empty() {
                        continue;
                    }
                    match out.last_mut() {
                        Some(Block::List {
                            items: prev,
                            ordered: o,
                        }) if *o == ordered => prev.extend(items),
                        _ => out.push(Block::List { items, ordered }),
                    }
                }
                other => out.push(other),
            }
        }
        self.blocks = out;
        self
    }

    /// The same document with the times `marks` leaves.
    pub fn with_times(mut self, marks: TimeMarks) -> Self {
        if marks == TimeMarks::Everywhere {
            return self;
        }
        for block in &mut self.blocks {
            match block {
                Block::Heading { t, .. } => {
                    if marks == TimeMarks::None {
                        *t = None;
                    }
                }
                Block::Paragraph { t, .. }
                | Block::Image { t, .. }
                | Block::Gap { t }
                | Block::Table { t, .. } => *t = None,
                Block::List { items, .. } => items.iter_mut().for_each(|i| i.t = None),
                Block::Code { .. } => {}
            }
        }
        self
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OutputKind {
    /// [`SessionMap`].
    Map,
    Summary,
    Guide,
    /// [`Document`] written by the model following the instructions.
    Custom,
    /// [`Document`] copied from the screen word by word (literal mode).
    Literal,
}

impl OutputKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Map => "map",
            Self::Summary => "summary",
            Self::Guide => "guide",
            Self::Custom => "custom",
            Self::Literal => "literal",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        Some(match s {
            "map" => Self::Map,
            "summary" => Self::Summary,
            "guide" => Self::Guide,
            "custom" => Self::Custom,
            "literal" => Self::Literal,
            _ => return None,
        })
    }
}

/// An output the instructions ask for.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PlannedOutput {
    /// `custom` or `literal` (summary and guide are always made).
    pub kind: OutputKind,
    pub title: String,
    /// What to put in it, in the user's words made precise.
    pub instructions: String,
    /// Part of the recording it covers, when the instructions say so.
    pub start: Option<MediaTime>,
    pub end: Option<MediaTime>,
}

/// How the AI understood the session instructions. Shown to the user to
/// confirm before the outputs are made.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct BriefPlan {
    /// The instructions restated, so the user can check them.
    pub understanding: String,
    /// What to pay attention to.
    pub focus: Vec<String>,
    /// What to leave out.
    pub ignore: Vec<String>,
    pub outputs: Vec<PlannedOutput>,
    /// Doubts the user may want to clear before going on.
    pub questions: Vec<String>,
    pub confirmed: bool,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn t(s: u64) -> Option<MediaTime> {
        Some(MediaTime::from_millis(s * 1000))
    }

    #[test]
    fn times_stay_only_where_asked() {
        let doc = Document {
            title: "D".into(),
            blocks: vec![
                Block::Heading {
                    level: 2,
                    text: "A".into(),
                    t: t(1),
                },
                Block::Paragraph {
                    text: "p".into(),
                    t: t(2),
                },
                Block::List {
                    items: vec![TimedText {
                        text: "i".into(),
                        t: t(3),
                    }],
                    ordered: false,
                },
            ],
        };
        let h = doc.clone().with_times(TimeMarks::Headings);
        assert!(matches!(&h.blocks[0], Block::Heading { t: Some(_), .. }));
        assert!(matches!(&h.blocks[1], Block::Paragraph { t: None, .. }));
        assert!(matches!(&h.blocks[2], Block::List { items, .. } if items[0].t.is_none()));
        let none = doc.clone().with_times(TimeMarks::None);
        assert!(matches!(&none.blocks[0], Block::Heading { t: None, .. }));
        assert_eq!(doc.clone().with_times(TimeMarks::Everywhere), doc);
    }

    #[test]
    fn tidy_turns_fenced_text_into_code_and_joins_lists() {
        let item = |s: &str| TimedText {
            text: s.into(),
            t: None,
        };
        let doc = Document {
            title: "D".into(),
            blocks: vec![
                Block::Paragraph {
                    text: "```html\n<p>a</p>\n\n<p>b</p>\n```".into(),
                    t: None,
                },
                Block::Paragraph {
                    text: "| A | B |\n| --- | --- |\n| 1 | 2 |".into(),
                    t: None,
                },
                Block::Paragraph {
                    text: "  ".into(),
                    t: None,
                },
                Block::List {
                    items: vec![item("uno")],
                    ordered: false,
                },
                Block::List {
                    items: vec![item("dos"), item(" ")],
                    ordered: false,
                },
            ],
        }
        .tidy();
        assert_eq!(doc.blocks.len(), 3);
        assert!(
            matches!(&doc.blocks[0], Block::Code { language: Some(l), text } if l == "html" && text == "<p>a</p>\n\n<p>b</p>")
        );
        assert!(matches!(&doc.blocks[1], Block::Table { rows, .. } if rows.len() == 2));
        assert!(matches!(&doc.blocks[2], Block::List { items, .. } if items.len() == 2));
    }
}
