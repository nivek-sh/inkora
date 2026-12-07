//! What each AI step must answer: the JSON Schema sent to the provider (the
//! strict subset every provider accepts) and the type it is parsed into.
//! Instants come back as `mm:ss` text and are checked against the recording.

use std::str::FromStr;

use inkora_core::{MediaTime, MomentKind, OutputKind};
use serde::Deserialize;
use serde_json::{Value, json};

fn string() -> Value {
    json!({"type": "string"})
}

fn nullable_string() -> Value {
    json!({"type": ["string", "null"]})
}

fn strings() -> Value {
    json!({"type": "array", "items": string()})
}

/// Object with every property required and nothing else allowed.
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

fn timed_texts() -> Value {
    array(object(&[("text", string()), ("t", nullable_string())]))
}

/// Parses a `mm:ss` answer, clamped to the recording. `None` if unreadable.
pub(crate) fn time(s: &str, duration: Option<MediaTime>) -> Option<MediaTime> {
    let t = MediaTime::from_str(s.trim()).ok()?;
    Some(match duration {
        Some(d) if t > d => d,
        _ => t,
    })
}

pub(crate) fn opt_time(s: &Option<String>, duration: Option<MediaTime>) -> Option<MediaTime> {
    s.as_deref().and_then(|s| time(s, duration))
}

/// Empty or "null"-like strings as `None`.
pub(crate) fn clean(s: Option<String>) -> Option<String> {
    s.map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty() && s != "null" && s != "-")
}

#[derive(Debug, Deserialize)]
pub(crate) struct TimedTextAnswer {
    pub text: String,
    pub t: Option<String>,
}

// ----- plan ------------------------------------------------------------------

#[derive(Debug, Deserialize)]
pub(crate) struct PlanAnswer {
    pub understanding: String,
    pub focus: Vec<String>,
    pub ignore: Vec<String>,
    pub outputs: Vec<PlannedOutputAnswer>,
    pub questions: Vec<String>,
}

#[derive(Debug, Deserialize)]
pub(crate) struct PlannedOutputAnswer {
    pub kind: String,
    pub title: String,
    pub instructions: String,
    pub start: Option<String>,
    pub end: Option<String>,
}

impl PlannedOutputAnswer {
    pub fn kind(&self) -> OutputKind {
        if self.kind.trim() == "literal" {
            OutputKind::Literal
        } else {
            OutputKind::Custom
        }
    }
}

pub(crate) fn plan_schema() -> Value {
    object(&[
        ("understanding", string()),
        ("focus", strings()),
        ("ignore", strings()),
        (
            "outputs",
            array(object(&[
                (
                    "kind",
                    json!({"type": "string", "enum": ["custom", "literal"]}),
                ),
                ("title", string()),
                ("instructions", string()),
                ("start", nullable_string()),
                ("end", nullable_string()),
            ])),
        ),
        ("questions", strings()),
    ])
}

// ----- map -------------------------------------------------------------------

#[derive(Debug, Deserialize)]
pub(crate) struct MapAnswer {
    pub chapters: Vec<ChapterAnswer>,
    pub moments: Vec<MomentAnswer>,
}

#[derive(Debug, Deserialize)]
pub(crate) struct ChapterAnswer {
    pub start: String,
    pub end: String,
    pub title: String,
    pub summary: String,
}

#[derive(Debug, Deserialize)]
pub(crate) struct MomentAnswer {
    pub t: String,
    pub start: String,
    pub end: String,
    pub kind: String,
    pub title: String,
    pub detail: String,
    pub quote: Option<String>,
    pub on_screen: bool,
}

impl MomentAnswer {
    pub fn kind(&self) -> MomentKind {
        match self.kind.trim() {
            "action" => MomentKind::Action,
            "setting" => MomentKind::Setting,
            "decision" => MomentKind::Decision,
            "warning" => MomentKind::Warning,
            "tip" => MomentKind::Tip,
            _ => MomentKind::Explanation,
        }
    }
}

pub(crate) fn map_schema() -> Value {
    object(&[
        (
            "chapters",
            array(object(&[
                ("start", string()),
                ("end", string()),
                ("title", string()),
                ("summary", string()),
            ])),
        ),
        (
            "moments",
            array(object(&[
                ("t", string()),
                ("start", string()),
                ("end", string()),
                (
                    "kind",
                    json!({"type": "string", "enum": ["action", "setting", "decision", "warning", "tip", "explanation"]}),
                ),
                ("title", string()),
                ("detail", string()),
                ("quote", nullable_string()),
                ("on_screen", json!({"type": "boolean"})),
            ])),
        ),
    ])
}

// ----- vision ----------------------------------------------------------------

#[derive(Debug, Deserialize)]
pub(crate) struct VisionAnswer {
    pub element: Option<String>,
    pub value: Option<String>,
    pub description: String,
    pub lines: Vec<i64>,
    pub found: bool,
}

pub(crate) fn vision_schema() -> Value {
    object(&[
        ("element", nullable_string()),
        ("value", nullable_string()),
        ("description", string()),
        ("lines", array(json!({"type": "integer"}))),
        ("found", json!({"type": "boolean"})),
    ])
}

// ----- summary ---------------------------------------------------------------

#[derive(Debug, Deserialize)]
pub(crate) struct SummaryAnswer {
    pub title: String,
    pub overview: String,
    pub key_points: Vec<TimedTextAnswer>,
    pub decisions: Vec<TimedTextAnswer>,
    pub action_items: Vec<TimedTextAnswer>,
    pub sections: Vec<SectionAnswer>,
}

#[derive(Debug, Deserialize)]
pub(crate) struct SectionAnswer {
    pub title: String,
    pub t: Option<String>,
    pub body: String,
}

pub(crate) fn summary_schema() -> Value {
    object(&[
        ("title", string()),
        ("overview", string()),
        ("key_points", timed_texts()),
        ("decisions", timed_texts()),
        ("action_items", timed_texts()),
        (
            "sections",
            array(object(&[
                ("title", string()),
                ("t", nullable_string()),
                ("body", string()),
            ])),
        ),
    ])
}

// ----- guide -----------------------------------------------------------------

#[derive(Debug, Deserialize)]
pub(crate) struct GuideAnswer {
    pub title: String,
    pub intro: String,
    pub steps: Vec<StepAnswer>,
    pub notes: Vec<TimedTextAnswer>,
}

#[derive(Debug, Deserialize)]
pub(crate) struct StepAnswer {
    pub moment: Option<i64>,
    pub t: String,
    pub title: String,
    pub instruction: String,
    pub element: Option<String>,
    pub value: Option<String>,
}

pub(crate) fn guide_schema() -> Value {
    object(&[
        ("title", string()),
        ("intro", string()),
        (
            "steps",
            array(object(&[
                ("moment", json!({"type": ["integer", "null"]})),
                ("t", string()),
                ("title", string()),
                ("instruction", string()),
                ("element", nullable_string()),
                ("value", nullable_string()),
            ])),
        ),
        ("notes", timed_texts()),
    ])
}

// ----- custom ----------------------------------------------------------------

#[derive(Debug, Deserialize)]
pub(crate) struct CustomAnswer {
    pub blocks: Vec<BlockAnswer>,
}

#[derive(Debug, Deserialize)]
pub(crate) struct BlockAnswer {
    #[serde(rename = "type")]
    pub kind: String,
    pub text: String,
    pub level: Option<i64>,
    pub t: Option<String>,
    pub moment: Option<i64>,
    /// For `code`: its language, if any.
    #[serde(default)]
    pub language: Option<String>,
}

pub(crate) fn custom_schema() -> Value {
    object(&[(
        "blocks",
        array(object(&[
            (
                "type",
                json!({"type": "string", "enum": ["heading", "paragraph", "bullet", "numbered", "table", "code", "image"]}),
            ),
            ("text", string()),
            ("level", json!({"type": ["integer", "null"]})),
            ("t", nullable_string()),
            ("moment", json!({"type": ["integer", "null"]})),
            ("language", nullable_string()),
        ])),
    )])
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every object must list all its properties as required and forbid
    /// others: the subset OpenAI's strict mode and Codex accept.
    fn check_strict(v: &Value) {
        if let Some(obj) = v.as_object() {
            if obj.get("type") == Some(&json!("object")) {
                let props = obj["properties"].as_object().unwrap();
                let required: Vec<&str> = obj["required"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|r| r.as_str().unwrap())
                    .collect();
                assert_eq!(props.len(), required.len());
                assert_eq!(obj["additionalProperties"], json!(false));
            }
            for value in obj.values() {
                check_strict(value);
            }
        } else if let Some(arr) = v.as_array() {
            arr.iter().for_each(check_strict);
        }
    }

    #[test]
    fn schemas_are_strict() {
        for s in [
            plan_schema(),
            map_schema(),
            vision_schema(),
            summary_schema(),
            guide_schema(),
            custom_schema(),
        ] {
            check_strict(&s);
        }
    }

    #[test]
    fn times_are_clamped() {
        let d = Some(MediaTime::from_millis(90_000));
        assert_eq!(time("01:05", d), Some(MediaTime::from_millis(65_000)));
        assert_eq!(time("05:00", d), d);
        assert_eq!(time("pronto", d), None);
        assert_eq!(clean(Some("  ".into())), None);
    }
}
