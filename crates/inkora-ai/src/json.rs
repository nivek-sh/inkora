//! Getting JSON out of answers from models without native structured output.

use serde::de::DeserializeOwned;
use serde_json::Value;

use crate::Response;

/// Extracts the JSON value from a model's text: the whole text when it parses,
/// otherwise the contents of a ```json fence, otherwise the outermost object
/// or array.
pub fn extract_json(text: &str) -> Option<Value> {
    let trimmed = text.trim();
    if let Ok(v) = serde_json::from_str(trimmed) {
        return Some(v);
    }
    if let Some(inner) = fenced(trimmed)
        && let Ok(v) = serde_json::from_str(inner.trim())
    {
        return Some(v);
    }
    for (open, close) in [('{', '}'), ('[', ']')] {
        if let (Some(start), Some(end)) = (trimmed.find(open), trimmed.rfind(close))
            && start < end
            && let Ok(v) = serde_json::from_str(&trimmed[start..=end])
        {
            return Some(v);
        }
    }
    None
}

fn fenced(text: &str) -> Option<&str> {
    let start = text.find("```")?;
    let after = &text[start + 3..];
    // Skip the language tag line (```json).
    let body_start = after.find('\n')? + 1;
    let body = &after[body_start..];
    let end = body.find("```")?;
    Some(&body[..end])
}

pub(crate) fn parse_answer<T: DeserializeOwned>(response: &Response) -> Result<T, String> {
    let value = match &response.structured {
        Some(v) => v.clone(),
        None => extract_json(&response.text).ok_or_else(|| {
            let preview: String = response.text.chars().take(200).collect();
            format!("no contiene JSON: «{preview}»")
        })?,
    };
    serde_json::from_value(value).map_err(|e| format!("no sigue el formato pedido: {e}"))
}

pub(crate) fn with_schema_instructions(prompt: &str, schema: &Value) -> String {
    format!(
        "{prompt}\n\n---\n\nResponde únicamente con un objeto JSON válido que cumpla este JSON Schema. \
         Sin texto antes ni después y sin bloques de código.\n\n{}",
        serde_json::to_string(schema).expect("schema serializes")
    )
}

pub(crate) fn with_correction(prompt: &str, answer: &str, error: &str) -> String {
    let answer: String = answer.chars().take(4_000).collect();
    format!(
        "{prompt}\n\n---\n\nTu respuesta anterior no se pudo usar ({error}). \
         Respuesta anterior:\n{answer}\n\nVuelve a responder solo con el JSON válido."
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn extracts_json_from_common_answer_shapes() {
        assert_eq!(extract_json(r#"{"a":1}"#), Some(json!({"a": 1})));
        assert_eq!(
            extract_json("Aquí está:\n```json\n{\"a\": [1, 2]}\n```\nListo."),
            Some(json!({"a": [1, 2]}))
        );
        assert_eq!(
            extract_json("Claro. {\"ok\": true} Espero que sirva."),
            Some(json!({"ok": true}))
        );
        assert_eq!(extract_json("[1, 2, 3]"), Some(json!([1, 2, 3])));
        assert_eq!(extract_json("sin json"), None);
    }

    #[test]
    fn structured_output_wins_over_text() {
        #[derive(serde::Deserialize, Debug, PartialEq)]
        struct A {
            n: u32,
        }
        let r = Response {
            text: "basura".into(),
            structured: Some(json!({"n": 3})),
            model: None,
        };
        assert_eq!(parse_answer::<A>(&r), Ok(A { n: 3 }));
        let r = Response {
            text: "{\"m\": 1}".into(),
            structured: None,
            model: None,
        };
        assert!(parse_answer::<A>(&r).unwrap_err().contains("formato"));
    }
}
