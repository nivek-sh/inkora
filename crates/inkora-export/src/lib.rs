//! Exports the AI outputs of a session: Markdown (with its screenshots in
//! a folder beside it), self-contained HTML (screenshots inside, opens in
//! any browser without Inkora) and DOCX.
//!
//! Every output is first turned into a [`Document`] of blocks, so the three
//! formats render the same thing. Instants become links
//! `inkora://sesion/<id>?t=<ms>` that open the recording there.

use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use base64::Engine as _;
use inkora_core::{Block, Document, Guide, MediaTime, SessionMap, Summary, TimedText};

/// What a block of text marks as unreadable or never shown (literal mode).
pub const GAP_TEXT: &str = "[no se vio en pantalla]";

/// Where the session's files are and how instants are linked.
pub struct ExportContext<'a> {
    pub session_id: &'a str,
    /// Session folder: screenshot paths in the outputs are relative to it.
    pub session_dir: &'a Path,
}

impl ExportContext<'_> {
    pub fn link(&self, t: MediaTime) -> String {
        format!("inkora://sesion/{}?t={}", self.session_id, t.as_millis())
    }
}

// ----- outputs as documents ----------------------------------------------------

pub fn summary_document(s: &Summary) -> Document {
    let mut blocks = vec![Block::Paragraph {
        text: s.overview.clone(),
        t: None,
    }];
    let mut list = |title: &str, items: &[TimedText]| {
        if !items.is_empty() {
            blocks.push(Block::Heading {
                level: 2,
                text: title.into(),
                t: None,
            });
            blocks.push(Block::List {
                items: items.to_vec(),
                ordered: false,
            });
        }
    };
    list("Puntos clave", &s.key_points);
    list("Decisiones", &s.decisions);
    list("Pendientes", &s.action_items);
    for section in &s.sections {
        blocks.push(Block::Heading {
            level: 2,
            text: section.title.clone(),
            t: section.t,
        });
        for para in section.body.split("\n\n").filter(|p| !p.trim().is_empty()) {
            blocks.push(Block::Paragraph {
                text: para.trim().to_string(),
                t: None,
            });
        }
    }
    Document {
        title: s.title.clone(),
        blocks,
    }
}

pub fn guide_document(g: &Guide) -> Document {
    let mut blocks = Vec::new();
    if !g.intro.trim().is_empty() {
        blocks.push(Block::Paragraph {
            text: g.intro.clone(),
            t: None,
        });
    }
    for (i, step) in g.steps.iter().enumerate() {
        blocks.push(Block::Heading {
            level: 2,
            text: format!("{}. {}", i + 1, step.title),
            t: Some(step.t),
        });
        blocks.push(Block::Paragraph {
            text: step.instruction.clone(),
            t: None,
        });
        if let Some(image) = &step.image {
            let caption = match (&step.element, &step.value) {
                (Some(e), Some(v)) => format!("{e}: {v}"),
                (Some(e), None) => e.clone(),
                _ => step.title.clone(),
            };
            blocks.push(Block::Image {
                file: image.clone(),
                caption,
                t: Some(step.t),
            });
        }
    }
    if !g.notes.is_empty() {
        blocks.push(Block::Heading {
            level: 2,
            text: "Notas".into(),
            t: None,
        });
        blocks.push(Block::List {
            items: g.notes.clone(),
            ordered: false,
        });
    }
    Document {
        title: g.title.clone(),
        blocks,
    }
}

pub fn map_document(title: &str, m: &SessionMap) -> Document {
    let mut blocks = vec![Block::Heading {
        level: 2,
        text: "Capítulos".into(),
        t: None,
    }];
    blocks.push(Block::List {
        items: m
            .chapters
            .iter()
            .map(|c| TimedText {
                text: format!("**{}**: {}", c.title, c.summary),
                t: Some(c.start),
            })
            .collect(),
        ordered: true,
    });
    blocks.push(Block::Heading {
        level: 2,
        text: "Momentos".into(),
        t: None,
    });
    blocks.push(Block::List {
        items: m
            .moments
            .iter()
            .map(|mo| TimedText {
                text: format!("{} · **{}**: {}", mo.kind.label(), mo.title, mo.detail),
                t: Some(mo.t),
            })
            .collect(),
        ordered: false,
    });
    Document {
        title: title.to_string(),
        blocks,
    }
}

// ----- inline formatting ---------------------------------------------------------

#[derive(Debug, Clone, PartialEq)]
pub struct Span {
    pub text: String,
    pub bold: bool,
    pub italic: bool,
    pub code: bool,
}

/// `**bold**`, `*italic*` and `` `code` `` in a line of text.
pub fn spans(text: &str) -> Vec<Span> {
    let mut out = Vec::new();
    let (mut bold, mut italic, mut code) = (false, false, false);
    let mut current = String::new();
    let mut chars = text.chars().peekable();
    let mut flush = |current: &mut String, bold, italic, code| {
        if !current.is_empty() {
            out.push(Span {
                text: std::mem::take(current),
                bold,
                italic,
                code,
            });
        }
    };
    while let Some(c) = chars.next() {
        match c {
            '`' => {
                flush(&mut current, bold, italic, code);
                code = !code;
            }
            '*' if !code && chars.peek() == Some(&'*') => {
                chars.next();
                flush(&mut current, bold, italic, code);
                bold = !bold;
            }
            '*' if !code => {
                flush(&mut current, bold, italic, code);
                italic = !italic;
            }
            _ => current.push(c),
        }
    }
    flush(&mut current, bold, italic, code);
    out
}

fn escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

fn html_inline(text: &str) -> String {
    spans(text)
        .into_iter()
        .map(|s| {
            let mut t = escape(&s.text);
            if s.code {
                t = format!("<code>{t}</code>");
            }
            if s.italic {
                t = format!("<em>{t}</em>");
            }
            if s.bold {
                t = format!("<strong>{t}</strong>");
            }
            t
        })
        .collect()
}

// ----- Markdown --------------------------------------------------------------------

/// Markdown text; screenshots are referenced as `<images_dir>/<name>`.
/// Returns the text and the screenshots to copy (source, name).
pub fn markdown(
    doc: &Document,
    ctx: &ExportContext,
    images_dir: &str,
) -> (String, Vec<(PathBuf, String)>) {
    let mut md = format!("# {}\n\n", doc.title);
    let mut images = Vec::new();
    // Times as reference links, defined at the end: the text stays clean
    // even read as plain text.
    let mut refs: Vec<(u64, String)> = Vec::new();
    let mut time = |t: Option<MediaTime>| {
        t.map(|t| {
            let ms = t.as_millis();
            let n = match refs.iter().position(|(m, _)| *m == ms) {
                Some(n) => n,
                None => {
                    refs.push((ms, ctx.link(t)));
                    refs.len() - 1
                }
            };
            format!(" ([{t}][t{}])", n + 1)
        })
        .unwrap_or_default()
    };
    for block in &doc.blocks {
        match block {
            Block::Heading { level, text, t } => {
                let hashes = "#".repeat(usize::from(*level).clamp(1, 3) + 1);
                let _ = writeln!(md, "{hashes} {text}{}\n", time(*t));
            }
            Block::Paragraph { text, t } => {
                let _ = writeln!(md, "{text}{}\n", time(*t));
            }
            Block::List { items, ordered } => {
                for (i, item) in items.iter().enumerate() {
                    let bullet = if *ordered {
                        format!("{}.", i + 1)
                    } else {
                        "-".into()
                    };
                    let _ = writeln!(md, "{bullet} {}{}", item.text, time(item.t));
                }
                md.push('\n');
            }
            Block::Image { file, caption, t } => {
                let src = ctx.session_dir.join(file);
                let name = Path::new(file)
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_else(|| file.clone());
                let _ = writeln!(md, "![{caption}]({images_dir}/{name})");
                let _ = writeln!(md, "*{caption}*{}\n", time(*t));
                images.push((src, name));
            }
            Block::Gap { t } => {
                let _ = writeln!(md, "*{GAP_TEXT}*{}\n", time(*t));
            }
            Block::Table { rows, t } => {
                let width = rows.iter().map(Vec::len).max().unwrap_or(0);
                for (i, row) in rows.iter().enumerate() {
                    let cells: Vec<String> = (0..width)
                        .map(|c| row.get(c).map_or(String::new(), |x| x.replace('|', "\\|")))
                        .collect();
                    let _ = writeln!(md, "| {} |", cells.join(" | "));
                    if i == 0 {
                        let _ = writeln!(md, "|{}", " --- |".repeat(width));
                    }
                }
                if t.is_some() {
                    let _ = writeln!(md, "{}", time(*t).trim_start());
                }
                md.push('\n');
            }
            Block::Code { language, text } => {
                let fence = if text.contains("```") { "````" } else { "```" };
                let _ = writeln!(
                    md,
                    "{fence}{}\n{text}\n{fence}\n",
                    language.as_deref().unwrap_or("")
                );
            }
        }
    }
    if !refs.is_empty() {
        for (n, (_, link)) in refs.iter().enumerate() {
            let _ = writeln!(md, "[t{}]: {link}", n + 1);
        }
    }
    (md, images)
}

/// Writes `out` (a `.md`) and copies its screenshots into
/// `<name>_capturas/` beside it.
pub fn export_markdown(doc: &Document, ctx: &ExportContext, out: &Path) -> Result<()> {
    let stem = out
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| "export".into());
    let dir_name = format!("{stem}_capturas");
    let (md, images) = markdown(doc, ctx, &dir_name);
    if !images.is_empty() {
        let dir = out.with_file_name(&dir_name);
        std::fs::create_dir_all(&dir)?;
        for (src, name) in images {
            if let Err(e) = std::fs::copy(&src, dir.join(&name)) {
                // A missing screenshot should not lose the whole export.
                eprintln!("no se pudo copiar {}: {e}", src.display());
            }
        }
    }
    std::fs::write(out, md).with_context(|| format!("escribiendo {}", out.display()))
}

// ----- HTML ----------------------------------------------------------------------

const STYLE: &str = r#"
:root { color-scheme: light dark; --fg: #1d1d1f; --bg: #ffffff; --muted: #6e6e73; --accent: #0b5cad; --line: #e2e2e7; }
@media (prefers-color-scheme: dark) { :root { --fg: #f2f2f7; --bg: #18181b; --muted: #a1a1aa; --accent: #6aa8ff; --line: #2f2f36; } }
* { box-sizing: border-box; }
body { margin: 0; background: var(--bg); color: var(--fg); font: 16px/1.6 "Segoe UI", system-ui, sans-serif; }
main { max-width: 860px; margin: 0 auto; padding: 32px 16px 64px; }
h1 { font-size: 1.9rem; line-height: 1.25; margin: 0 0 24px; }
h2 { font-size: 1.35rem; margin: 32px 0 8px; }
h3, h4 { font-size: 1.1rem; margin: 24px 0 8px; }
a.t { color: var(--muted); font-size: .75rem; font-weight: 400; text-decoration: none; font-variant-numeric: tabular-nums; margin-left: .6em; white-space: nowrap; vertical-align: middle; }
a.t:hover { color: var(--accent); text-decoration: underline; }
pre { background: color-mix(in srgb, var(--fg) 6%, transparent); border: 1px solid var(--line); border-radius: 8px; padding: 12px 14px; overflow-x: auto; margin: 16px 0; }
pre code { background: none; padding: 0; font-size: .88em; line-height: 1.5; white-space: pre; }
figure { margin: 16px 0 24px; }
figure img { width: 100%; height: auto; border: 1px solid var(--line); border-radius: 8px; }
figcaption { color: var(--muted); font-size: .9em; margin-top: 6px; }
code { font-family: Consolas, ui-monospace, monospace; font-size: .92em; background: color-mix(in srgb, var(--fg) 8%, transparent); padding: .1em .35em; border-radius: 4px; }
.gap { color: var(--muted); font-style: italic; }
table { border-collapse: collapse; width: 100%; margin: 16px 0; font-size: .95em; }
th, td { border: 1px solid var(--line); padding: 6px 10px; text-align: left; vertical-align: top; }
th { background: color-mix(in srgb, var(--fg) 6%, transparent); }
footer { color: var(--muted); font-size: .85em; margin-top: 48px; border-top: 1px solid var(--line); padding-top: 12px; }
"#;

/// One HTML file with everything inside (screenshots as data URLs).
pub fn html(doc: &Document, ctx: &ExportContext) -> String {
    let time = |t: Option<MediaTime>| {
        t.map(|t| format!(r#"<a class="t" href="{}">{t}</a>"#, ctx.link(t)))
            .unwrap_or_default()
    };
    let mut body = format!("<h1>{}</h1>\n", escape(&doc.title));
    for block in &doc.blocks {
        match block {
            Block::Heading { level, text, t } => {
                let h = usize::from(*level).clamp(1, 3) + 1;
                let _ = writeln!(body, "<h{h}>{}{}</h{h}>", html_inline(text), time(*t));
            }
            Block::Paragraph { text, t } => {
                let _ = writeln!(body, "<p>{}{}</p>", html_inline(text), time(*t));
            }
            Block::List { items, ordered } => {
                let tag = if *ordered { "ol" } else { "ul" };
                let _ = writeln!(body, "<{tag}>");
                for item in items {
                    let _ = writeln!(body, "<li>{}{}</li>", html_inline(&item.text), time(item.t));
                }
                let _ = writeln!(body, "</{tag}>");
            }
            Block::Image { file, caption, t } => {
                let path = ctx.session_dir.join(file);
                match std::fs::read(&path) {
                    Ok(bytes) => {
                        let mime = if file.ends_with(".png") {
                            "image/png"
                        } else {
                            "image/jpeg"
                        };
                        let data = base64::engine::general_purpose::STANDARD.encode(bytes);
                        let _ = writeln!(
                            body,
                            r#"<figure><img src="data:{mime};base64,{data}" alt="{}"><figcaption>{}{}</figcaption></figure>"#,
                            escape(caption),
                            html_inline(caption),
                            time(*t)
                        );
                    }
                    Err(_) => {
                        let _ = writeln!(
                            body,
                            r#"<p class="gap">[captura no disponible: {}]</p>"#,
                            escape(caption)
                        );
                    }
                }
            }
            Block::Gap { t } => {
                let _ = writeln!(body, r#"<p class="gap">{GAP_TEXT}{}</p>"#, time(*t));
            }
            Block::Table { rows, t } => {
                let _ = writeln!(body, "<table>");
                for (i, row) in rows.iter().enumerate() {
                    let cell = if i == 0 { "th" } else { "td" };
                    let cells: String = row
                        .iter()
                        .map(|c| format!("<{cell}>{}</{cell}>", html_inline(c)))
                        .collect();
                    let _ = writeln!(body, "<tr>{cells}</tr>");
                }
                let _ = writeln!(body, "</table>");
                if t.is_some() {
                    let _ = writeln!(body, "<p>{}</p>", time(*t));
                }
            }
            Block::Code { language, text } => {
                let class = language
                    .as_deref()
                    .map(|l| format!(r#" class="language-{}""#, escape(l)))
                    .unwrap_or_default();
                let _ = writeln!(body, "<pre><code{class}>{}</code></pre>", escape(text));
            }
        }
    }
    format!(
        "<!doctype html>\n<html lang=\"es\">\n<head>\n<meta charset=\"utf-8\">\n<meta name=\"viewport\" content=\"width=device-width, initial-scale=1\">\n<title>{}</title>\n<style>{STYLE}</style>\n</head>\n<body>\n<main>\n{body}<footer>Exportado desde Inkora. Los enlaces de tiempo abren la grabación en Inkora.</footer>\n</main>\n</body>\n</html>\n",
        escape(&doc.title)
    )
}

pub fn export_html(doc: &Document, ctx: &ExportContext, out: &Path) -> Result<()> {
    std::fs::write(out, html(doc, ctx)).with_context(|| format!("escribiendo {}", out.display()))
}

// ----- DOCX ----------------------------------------------------------------------

/// Page width minus margins in EMU (A4/Letter with 2.5 cm margins ≈ 16 cm).
const IMAGE_WIDTH_EMU: u32 = 16 * 360_000;

fn docx_runs(text: &str) -> Vec<docx_rs::Run> {
    spans(text)
        .into_iter()
        .map(|s| {
            let mut run = docx_rs::Run::new().add_text(s.text);
            if s.bold {
                run = run.bold();
            }
            if s.italic {
                run = run.italic();
            }
            if s.code {
                run = run.fonts(
                    docx_rs::RunFonts::new()
                        .ascii("Consolas")
                        .hi_ansi("Consolas"),
                );
            }
            run
        })
        .collect()
}

fn docx_time(
    p: docx_rs::Paragraph,
    t: Option<MediaTime>,
    ctx: &ExportContext,
) -> docx_rs::Paragraph {
    match t {
        // Small and grey: a detail next to the text, not part of it.
        Some(t) => p
            .add_run(docx_rs::Run::new().add_text("   "))
            .add_hyperlink(
                docx_rs::Hyperlink::new(ctx.link(t), docx_rs::HyperlinkType::External).add_run(
                    docx_rs::Run::new()
                        .add_text(t.to_string())
                        .color("8E8E93")
                        .size(16)
                        .disable_bold(),
                ),
            ),
        None => p,
    }
}

fn picture(bytes: &[u8]) -> Option<docx_rs::Pic> {
    // docx-rs panics on images it cannot read; a bad file only loses itself.
    let pic = std::panic::catch_unwind(|| docx_rs::Pic::new(bytes)).ok()?;
    Some(pic)
}

pub fn docx(doc: &Document, ctx: &ExportContext) -> Result<Vec<u8>> {
    use docx_rs::{Docx, Paragraph, Run, Style, StyleType};
    let heading = |id: &str, name: &str, size: usize| {
        Style::new(id, StyleType::Paragraph)
            .name(name)
            .size(size)
            .bold()
            .color("1F3864")
    };
    let mut d = Docx::new()
        .add_style(heading("Title", "Title", 44))
        .add_style(heading("Heading1", "heading 1", 32))
        .add_style(heading("Heading2", "heading 2", 26))
        .add_style(heading("Heading3", "heading 3", 24));
    d = d.add_paragraph(
        Paragraph::new()
            .style("Title")
            .add_run(Run::new().add_text(&doc.title)),
    );
    for block in &doc.blocks {
        match block {
            Block::Heading { level, text, t } => {
                let style = format!("Heading{}", level.clamp(&1, &3));
                let mut p = Paragraph::new().style(&style);
                for r in docx_runs(text) {
                    p = p.add_run(r);
                }
                d = d.add_paragraph(docx_time(p, *t, ctx));
            }
            Block::Paragraph { text, t } => {
                let mut p = Paragraph::new();
                for r in docx_runs(text) {
                    p = p.add_run(r);
                }
                d = d.add_paragraph(docx_time(p, *t, ctx));
            }
            Block::List { items, ordered } => {
                for (i, item) in items.iter().enumerate() {
                    let bullet = if *ordered {
                        format!("{}.\t", i + 1)
                    } else {
                        "•\t".into()
                    };
                    let mut p = Paragraph::new()
                        .indent(
                            Some(720),
                            Some(docx_rs::SpecialIndentType::Hanging(360)),
                            None,
                            None,
                        )
                        .add_run(Run::new().add_text(bullet));
                    for r in docx_runs(&item.text) {
                        p = p.add_run(r);
                    }
                    d = d.add_paragraph(docx_time(p, item.t, ctx));
                }
            }
            Block::Image { file, caption, t } => {
                let path = ctx.session_dir.join(file);
                let pic = std::fs::read(&path).ok().and_then(|b| picture(&b));
                if let Some(pic) = pic {
                    let (w, h) = pic.size;
                    let scaled = if w > IMAGE_WIDTH_EMU {
                        pic.size(
                            IMAGE_WIDTH_EMU,
                            (u64::from(h) * u64::from(IMAGE_WIDTH_EMU) / u64::from(w.max(1)))
                                as u32,
                        )
                    } else {
                        pic
                    };
                    d = d.add_paragraph(Paragraph::new().add_run(Run::new().add_image(scaled)));
                }
                let p =
                    Paragraph::new().add_run(Run::new().add_text(caption).italic().color("6E6E73"));
                d = d.add_paragraph(docx_time(p, *t, ctx));
            }
            Block::Gap { t } => {
                let p = Paragraph::new()
                    .add_run(Run::new().add_text(GAP_TEXT).italic().color("6E6E73"));
                d = d.add_paragraph(docx_time(p, *t, ctx));
            }
            Block::Table { rows, t } => {
                use docx_rs::{Table, TableCell, TableRow};
                let width = rows.iter().map(Vec::len).max().unwrap_or(0);
                if width > 0 {
                    let table_rows: Vec<TableRow> = rows
                        .iter()
                        .enumerate()
                        .map(|(i, row)| {
                            TableRow::new(
                                (0..width)
                                    .map(|c| {
                                        let text = row.get(c).map_or("", String::as_str);
                                        let mut p = Paragraph::new();
                                        for r in docx_runs(text) {
                                            p = p.add_run(if i == 0 { r.bold() } else { r });
                                        }
                                        TableCell::new().add_paragraph(p)
                                    })
                                    .collect(),
                            )
                        })
                        .collect();
                    d = d.add_table(Table::new(table_rows));
                }
                if t.is_some() {
                    d = d.add_paragraph(docx_time(Paragraph::new(), *t, ctx));
                }
            }
            Block::Code { text, .. } => {
                // One paragraph per line, so the lines and spaces stay.
                for line in text.lines() {
                    let run = Run::new()
                        .add_text(if line.is_empty() { " " } else { line })
                        .fonts(
                            docx_rs::RunFonts::new()
                                .ascii("Consolas")
                                .hi_ansi("Consolas"),
                        )
                        .size(18)
                        .shading(docx_rs::Shading::new().fill("F2F2F4"));
                    d = d.add_paragraph(
                        Paragraph::new()
                            .line_spacing(docx_rs::LineSpacing::new().before(0).after(0))
                            .add_run(run),
                    );
                }
            }
        }
    }
    let mut buf = std::io::Cursor::new(Vec::new());
    d.build().pack(&mut buf).context("generando el DOCX")?;
    Ok(buf.into_inner())
}

pub fn export_docx(doc: &Document, ctx: &ExportContext, out: &Path) -> Result<()> {
    std::fs::write(out, docx(doc, ctx)?).with_context(|| format!("escribiendo {}", out.display()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use inkora_core::GuideStep;

    fn guide() -> Guide {
        Guide {
            title: "Cambiar la frecuencia".into(),
            intro: "Para que las copias sean **cada hora**.".into(),
            steps: vec![GuideStep {
                t: MediaTime::from_millis(7_400),
                title: "Cambiar la frecuencia de copia".into(),
                instruction: "Abre «Frecuencia de copia» y elige `Cada hora`.".into(),
                element: Some("Frecuencia de copia".into()),
                value: Some("Cada hora".into()),
                image: Some("frames/10200-marcado.jpg".into()),
                frame_id: Some(1),
            }],
            notes: vec![],
        }
    }

    #[test]
    fn spans_follow_markdown_marks() {
        let s = spans("a **b** *c* `d*e`");
        let bold: Vec<&str> = s
            .iter()
            .filter(|s| s.bold)
            .map(|s| s.text.as_str())
            .collect();
        assert_eq!(bold, ["b"]);
        assert!(s.iter().any(|s| s.code && s.text == "d*e"));
        assert!(s.iter().any(|s| s.italic && s.text == "c"));
    }

    #[test]
    fn exports_the_guide_in_every_format() {
        let dir = tempfile::tempdir().unwrap();
        let session_dir = dir.path().join("s");
        std::fs::create_dir_all(session_dir.join("frames")).unwrap();
        // A tiny valid JPEG made by hand would be long; a PNG works the same.
        let png = base64::engine::general_purpose::STANDARD
            .decode("iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8z8BQDwAEhQGAhKmMIQAAAABJRU5ErkJggg==")
            .unwrap();
        std::fs::write(session_dir.join("frames/10200-marcado.jpg"), &png).unwrap();
        let ctx = ExportContext {
            session_id: "abc",
            session_dir: &session_dir,
        };
        let doc = guide_document(&guide());

        let md_path = dir.path().join("guia.md");
        export_markdown(&doc, &ctx, &md_path).unwrap();
        let md = std::fs::read_to_string(&md_path).unwrap();
        assert!(md.contains("## 1. Cambiar la frecuencia de copia ([00:07][t1])"));
        assert!(md.contains("[t1]: inkora://sesion/abc?t=7400"));
        assert!(md.contains("![Frecuencia de copia: Cada hora](guia_capturas/10200-marcado.jpg)"));
        assert!(dir.path().join("guia_capturas/10200-marcado.jpg").is_file());

        let html = html(&doc, &ctx);
        assert!(html.contains("data:image/jpeg;base64,"));
        assert!(html.contains("<strong>cada hora</strong>"));
        assert!(html.contains(r#"href="inkora://sesion/abc?t=7400""#));

        let bytes = docx(&doc, &ctx).unwrap();
        assert!(bytes.starts_with(b"PK"));
        assert!(bytes.len() > 1000);
    }

    #[test]
    fn code_keeps_its_lines_in_every_format() {
        let dir = tempfile::tempdir().unwrap();
        let ctx = ExportContext {
            session_id: "abc",
            session_dir: dir.path(),
        };
        let doc = Document {
            title: "Página".into(),
            blocks: vec![Block::Code {
                language: Some("html".into()),
                text: "<ul>\n  <li>a & b</li>\n</ul>".into(),
            }],
        };
        let (md, _) = markdown(&doc, &ctx, "x");
        assert!(md.contains("```html\n<ul>\n  <li>a & b</li>\n</ul>\n```"));
        let html = html(&doc, &ctx);
        assert!(html.contains(
            r#"<pre><code class="language-html">&lt;ul&gt;
  &lt;li&gt;a &amp; b&lt;/li&gt;
&lt;/ul&gt;</code></pre>"#
        ));
        assert!(docx(&doc, &ctx).unwrap().starts_with(b"PK"));
    }
}
