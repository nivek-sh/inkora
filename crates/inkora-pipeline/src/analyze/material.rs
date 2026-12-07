//! The session's material as text for the prompts, and the prompt
//! templates themselves (`prompts/*.md`).

use inkora_core::{MediaTime, Note, SessionMap, TranscriptSegment};
use inkora_vision::VisualChange;

pub(crate) const SYSTEM: &str = include_str!("../../prompts/sistema.md");
pub(crate) const PLAN: &str = include_str!("../../prompts/plan.md");
pub(crate) const MAP: &str = include_str!("../../prompts/mapa.md");
pub(crate) const VISION: &str = include_str!("../../prompts/vision.md");
pub(crate) const SUMMARY: &str = include_str!("../../prompts/resumen.md");
pub(crate) const GUIDE: &str = include_str!("../../prompts/guia.md");
pub(crate) const CUSTOM: &str = include_str!("../../prompts/personalizado.md");

pub(crate) const ALL_PROMPTS: [&str; 7] = [SYSTEM, PLAN, MAP, VISION, SUMMARY, GUIDE, CUSTOM];

/// Fills `{{name}}` placeholders.
pub(crate) fn render(template: &str, vars: &[(&str, &str)]) -> String {
    let mut out = template.to_string();
    for (k, v) in vars {
        out = out.replace(&format!("{{{{{k}}}}}"), v);
    }
    out
}

fn in_range(t: MediaTime, range: Option<(MediaTime, MediaTime)>) -> bool {
    range.is_none_or(|(s, e)| t >= s && t <= e)
}

/// `[mm:ss] text` per segment, split into windows of at most `max_chars`.
/// Always at least one window (possibly empty).
pub(crate) fn transcript_windows(
    segments: &[TranscriptSegment],
    range: Option<(MediaTime, MediaTime)>,
    max_chars: usize,
) -> Vec<(String, MediaTime, MediaTime)> {
    let mut windows = Vec::new();
    let mut current = String::new();
    let mut start: Option<MediaTime> = None;
    let mut end = MediaTime::ZERO;
    for s in segments.iter().filter(|s| in_range(s.start, range)) {
        let line = format!("[{}] {}\n", s.start, s.text.trim());
        if !current.is_empty() && current.len() + line.len() > max_chars {
            windows.push((
                std::mem::take(&mut current),
                start.unwrap_or(MediaTime::ZERO),
                end,
            ));
            start = None;
        }
        start.get_or_insert(s.start);
        end = s.end;
        current.push_str(&line);
    }
    if !current.is_empty() || windows.is_empty() {
        windows.push((current, start.unwrap_or(MediaTime::ZERO), end));
    }
    windows
}

/// The whole transcript (in range) as one text, cut to `max_chars` by
/// keeping evenly spread lines.
pub(crate) fn transcript_text(
    segments: &[TranscriptSegment],
    range: Option<(MediaTime, MediaTime)>,
    max_chars: usize,
) -> String {
    let lines: Vec<String> = segments
        .iter()
        .filter(|s| in_range(s.start, range))
        .map(|s| format!("[{}] {}", s.start, s.text.trim()))
        .collect();
    let total: usize = lines.iter().map(|l| l.len() + 1).sum();
    if lines.is_empty() {
        return "(sin transcripción)".into();
    }
    if total <= max_chars {
        return lines.join("\n");
    }
    let keep = (lines.len() * max_chars / total).max(1);
    let step = lines.len() as f64 / keep as f64;
    let mut out = Vec::with_capacity(keep + 1);
    out.push("(transcripción recortada: se muestran líneas repartidas)".to_string());
    for i in 0..keep {
        out.push(lines[(i as f64 * step) as usize].clone());
    }
    out.join("\n")
}

/// Transcript around `t`, `before`/`after` wide.
pub(crate) fn transcript_around(
    segments: &[TranscriptSegment],
    t: MediaTime,
    before: MediaTime,
    after: MediaTime,
) -> String {
    let range = (
        t.saturating_sub(before),
        MediaTime::from_millis(t.as_millis() + after.as_millis()),
    );
    let text: Vec<String> = segments
        .iter()
        .filter(|s| s.end >= range.0 && s.start <= range.1)
        .map(|s| format!("[{}] {}", s.start, s.text.trim()))
        .collect();
    if text.is_empty() {
        "(nada dicho)".into()
    } else {
        text.join("\n")
    }
}

pub(crate) fn notes_text(notes: &[Note], range: Option<(MediaTime, MediaTime)>) -> String {
    let lines: Vec<String> = notes
        .iter()
        .filter(|n| in_range(n.t, range))
        .map(|n| format!("[{}] {}", n.t, n.text.trim()))
        .collect();
    if lines.is_empty() {
        "(sin notas)".into()
    } else {
        lines.join("\n")
    }
}

/// The strongest `max` changes in range, in time order.
pub(crate) fn changes_text(
    changes: &[VisualChange],
    range: Option<(MediaTime, MediaTime)>,
    max: usize,
) -> String {
    let mut picked: Vec<&VisualChange> = changes.iter().filter(|c| in_range(c.t, range)).collect();
    if picked.is_empty() {
        return "(sin cambios detectados)".into();
    }
    picked.sort_by(|a, b| b.score.total_cmp(&a.score));
    picked.truncate(max);
    picked.sort_by_key(|c| c.t);
    picked
        .iter()
        .map(|c| {
            let size = if c.score > 0.25 {
                "pantalla nueva"
            } else if c.score > 0.08 {
                "cambio grande"
            } else {
                "cambio pequeño"
            };
            format!("[{}] {size}", c.t)
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// Numbered moments with what was seen on screen, for the guide and custom
/// outputs.
pub(crate) fn moments_text(map: &SessionMap, range: Option<(MediaTime, MediaTime)>) -> String {
    let lines: Vec<String> = map
        .moments
        .iter()
        .enumerate()
        .filter(|(_, m)| in_range(m.t, range))
        .map(|(i, m)| {
            let mut line = format!(
                "{i}. [{}] {}: {} — {}",
                m.t,
                m.kind.label(),
                m.title,
                m.detail
            );
            if let Some(v) = &m.visual {
                line.push_str(&format!("\n   En pantalla: {}", v.description));
                if let Some(e) = &v.element {
                    line.push_str(&format!(" | elemento: «{e}»"));
                }
                if let Some(val) = &v.value {
                    line.push_str(&format!(" | valor: «{val}»"));
                }
                line.push_str(" | hay captura");
            }
            line
        })
        .collect();
    if lines.is_empty() {
        "(sin momentos)".into()
    } else {
        lines.join("\n")
    }
}

pub(crate) fn map_text(map: &SessionMap) -> String {
    let mut out = String::from("Capítulos:\n");
    for c in &map.chapters {
        out.push_str(&format!(
            "[{}–{}] {}: {}\n",
            c.start, c.end, c.title, c.summary
        ));
    }
    out.push_str("\nMomentos:\n");
    out.push_str(&moments_text(map, None));
    out
}

pub(crate) fn focus_text(focus: &[String], ignore: &[String]) -> String {
    let mut out = String::new();
    if !focus.is_empty() {
        out.push_str(&format!(
            "\nEl usuario pidió fijarse en: {}.\n",
            focus.join("; ")
        ));
    }
    if !ignore.is_empty() {
        out.push_str(&format!("Y dejar fuera: {}.\n", ignore.join("; ")));
    }
    out
}

fn words_of(s: &str) -> Vec<String> {
    s.split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .map(str::to_lowercase)
        .collect()
}

/// Equal, or close enough for a misheard word ("hacesmos" for "hacemos").
fn same_word(a: &str, b: &str) -> bool {
    a == b || (a.chars().count() >= 4 && inkora_vision::stitch::similarity(a, b) >= 0.7)
}

/// The instant the quoted words were said, searched in the word timings
/// within 20 s of `t`. `t` itself when they are not found.
pub(crate) fn refine_time(
    segments: &[TranscriptSegment],
    t: MediaTime,
    quote: Option<&str>,
) -> MediaTime {
    let Some(quote) = quote else { return t };
    let wanted = words_of(quote);
    if wanted.is_empty() {
        return t;
    }
    let window = 20_000;
    let words: Vec<(MediaTime, String)> = segments
        .iter()
        .filter(|s| {
            s.end.as_millis() + window >= t.as_millis()
                && s.start.as_millis() <= t.as_millis() + window
        })
        .flat_map(|s| {
            s.words
                .iter()
                .flat_map(|w| words_of(&w.text).into_iter().map(move |x| (w.start, x)))
        })
        .collect();
    let mut best: Option<(usize, MediaTime)> = None;
    for i in 0..words.len() {
        let matched = wanted
            .iter()
            .zip(&words[i..])
            .take_while(|(a, (_, b))| same_word(a, b))
            .count();
        if matched == 0 {
            continue;
        }
        let candidate = words[i].0;
        let better = match best {
            None => true,
            Some((m, bt)) => {
                matched > m
                    || (matched == m
                        && candidate.as_millis().abs_diff(t.as_millis())
                            < bt.as_millis().abs_diff(t.as_millis()))
            }
        };
        if better {
            best = Some((matched, candidate));
        }
    }
    match best {
        // Most of the quote, or all of a short one.
        Some((m, at)) if m * 2 > wanted.len() || m == wanted.len() => at,
        _ => t,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use inkora_core::Word;

    fn seg(start: u64, text: &str, words: &[(u64, &str)]) -> TranscriptSegment {
        TranscriptSegment {
            start: MediaTime::from_millis(start),
            end: MediaTime::from_millis(start + 4000),
            text: text.into(),
            confidence: None,
            words: words
                .iter()
                .map(|(t, w)| Word {
                    start: MediaTime::from_millis(*t),
                    end: MediaTime::from_millis(*t + 300),
                    text: (*w).into(),
                    prob: 0.9,
                })
                .collect(),
        }
    }

    #[test]
    fn quotes_pin_the_instant() {
        let segments = [
            seg(
                10_000,
                "Abrimos la configuración.",
                &[
                    (10_000, "Abrimos"),
                    (10_400, "la"),
                    (10_700, "configuración."),
                ],
            ),
            seg(
                14_000,
                "Y hacesmos esto, ¿ven?",
                &[
                    (14_000, "Y"),
                    (14_300, "hacesmos"),
                    (14_700, "esto,"),
                    (15_100, "¿ven?"),
                ],
            ),
        ];
        let t = MediaTime::from_millis(12_000);
        assert_eq!(
            refine_time(&segments, t, Some("hacemos esto")),
            MediaTime::from_millis(14_300)
        );
        assert_eq!(refine_time(&segments, t, Some("otra cosa")), t);
        assert_eq!(refine_time(&segments, t, None), t);
    }

    #[test]
    fn windows_split_long_transcripts() {
        let segments: Vec<TranscriptSegment> = (0..10)
            .map(|i| seg(i * 5000, "una frase de prueba bastante larga", &[]))
            .collect();
        let w = transcript_windows(&segments, None, 100);
        assert!(w.len() > 3);
        assert_eq!(w[0].1, MediaTime::ZERO);
        assert!(transcript_text(&segments, None, 120).starts_with("(transcripción recortada"));
        assert_eq!(render("a {{x}} b {{x}}", &[("x", "1")]), "a 1 b 1");
    }
}
