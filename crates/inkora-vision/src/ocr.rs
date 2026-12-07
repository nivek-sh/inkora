//! Text on a frame with the OCR built into Windows (`Windows.Media.Ocr`):
//! no download, works offline, uses the languages installed in Windows.
//!
//! Small text reads badly, so frames narrower than [`UPSCALE_BELOW`] are
//! enlarged first; coordinates are always in the original image's pixels.

use std::path::Path;

use anyhow::Result;
use serde::{Deserialize, Serialize};

/// Frames narrower than this are upscaled ×2 before OCR.
pub const UPSCALE_BELOW: u32 = 1600;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct OcrLine {
    pub text: String,
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl OcrLine {
    pub fn center(&self) -> (f32, f32) {
        (self.x + self.w / 2.0, self.y + self.h / 2.0)
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct OcrText {
    /// Lines in reading order.
    pub lines: Vec<OcrLine>,
    pub width: u32,
    pub height: u32,
}

impl OcrText {
    pub fn text(&self) -> String {
        self.lines
            .iter()
            .map(|l| l.text.as_str())
            .collect::<Vec<_>>()
            .join("\n")
    }

    pub fn is_empty(&self) -> bool {
        self.lines.iter().all(|l| l.text.trim().is_empty())
    }
}

/// Recognizes the text in an image file. `lang` is a BCP-47 tag (`"es"`,
/// `"en-US"`); when Windows has no OCR for it, the user's languages are used.
pub fn recognize(path: &Path, lang: Option<&str>) -> Result<OcrText> {
    let (width, height) = image::image_dimensions(path)?;
    if width < UPSCALE_BELOW {
        let factor = if width * 2 <= 10_000 { 2 } else { 1 };
        if factor > 1 {
            let tmp = tempfile_path(path);
            crate::image_ops::upscaled(path, factor, &tmp)?;
            let result = platform::recognize(&tmp, lang);
            let _ = std::fs::remove_file(&tmp);
            let mut text = result?;
            let f = factor as f32;
            for line in &mut text.lines {
                line.x /= f;
                line.y /= f;
                line.w /= f;
                line.h /= f;
            }
            text.width = width;
            text.height = height;
            return Ok(text);
        }
    }
    let mut text = platform::recognize(path, lang)?;
    text.width = width;
    text.height = height;
    Ok(text)
}

/// Whether OCR can run here (Windows with at least one OCR language).
pub fn available() -> bool {
    platform::available()
}

fn tempfile_path(path: &Path) -> std::path::PathBuf {
    let stem = path
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default();
    let unique = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or_default();
    std::env::temp_dir().join(format!(
        "inkora-ocr-{stem}-{}-{unique}.png",
        std::process::id()
    ))
}

#[cfg(windows)]
mod platform {
    use std::path::Path;

    use anyhow::{Context, Result, anyhow};
    use windows::Globalization::Language;
    use windows::Graphics::Imaging::{BitmapDecoder, BitmapPixelFormat, SoftwareBitmap};
    use windows::Media::Ocr::OcrEngine;
    use windows::Storage::{FileAccessMode, StorageFile};
    use windows::Win32::System::WinRT::{RO_INIT_MULTITHREADED, RoInitialize};
    use windows::core::HSTRING;

    use super::{OcrLine, OcrText};

    fn init() {
        // Already initialized (either apartment) is fine.
        let _ = unsafe { RoInitialize(RO_INIT_MULTITHREADED) };
    }

    fn engine(lang: Option<&str>) -> Result<OcrEngine> {
        if let Some(tag) = lang
            && let Ok(language) = Language::CreateLanguage(&HSTRING::from(tag))
            && OcrEngine::IsLanguageSupported(&language).unwrap_or(false)
            && let Ok(engine) = OcrEngine::TryCreateFromLanguage(&language)
        {
            return Ok(engine);
        }
        OcrEngine::TryCreateFromUserProfileLanguages()
            .context("Windows no tiene OCR para ningún idioma instalado")
    }

    pub fn available() -> bool {
        init();
        OcrEngine::AvailableRecognizerLanguages()
            .and_then(|l| l.Size())
            .map(|n| n > 0)
            .unwrap_or(false)
    }

    pub fn recognize(path: &Path, lang: Option<&str>) -> Result<OcrText> {
        init();
        let path = std::path::absolute(path)?;
        let file = StorageFile::GetFileFromPathAsync(&HSTRING::from(path.as_os_str()))?
            .get()
            .with_context(|| format!("abriendo {}", path.display()))?;
        let stream = file.OpenAsync(FileAccessMode::Read)?.get()?;
        let decoder = BitmapDecoder::CreateAsync(&stream)?.get()?;
        let bitmap = decoder.GetSoftwareBitmapAsync()?.get()?;
        let bitmap = if bitmap.BitmapPixelFormat()? == BitmapPixelFormat::Bgra8 {
            bitmap
        } else {
            SoftwareBitmap::Convert(&bitmap, BitmapPixelFormat::Bgra8)?
        };
        let max = OcrEngine::MaxImageDimension()?;
        if bitmap.PixelWidth()? as u32 > max || bitmap.PixelHeight()? as u32 > max {
            return Err(anyhow!("la imagen supera {max} px, el máximo del OCR"));
        }
        let result = engine(lang)?.RecognizeAsync(&bitmap)?.get()?;
        let mut lines = Vec::new();
        for line in result.Lines()? {
            let text = line.Text()?.to_string_lossy();
            let (mut x0, mut y0, mut x1, mut y1) = (f32::MAX, f32::MAX, f32::MIN, f32::MIN);
            for word in line.Words()? {
                let r = word.BoundingRect()?;
                x0 = x0.min(r.X);
                y0 = y0.min(r.Y);
                x1 = x1.max(r.X + r.Width);
                y1 = y1.max(r.Y + r.Height);
            }
            if x0 > x1 {
                continue;
            }
            lines.push(OcrLine {
                text,
                x: x0,
                y: y0,
                w: x1 - x0,
                h: y1 - y0,
            });
        }
        let _ = stream.Close();
        Ok(OcrText {
            lines,
            width: 0,
            height: 0,
        })
    }
}

#[cfg(not(windows))]
mod platform {
    use std::path::Path;

    use anyhow::{Result, bail};

    use super::OcrText;

    pub fn available() -> bool {
        false
    }

    pub fn recognize(_path: &Path, _lang: Option<&str>) -> Result<OcrText> {
        bail!("el OCR solo está disponible en Windows por ahora")
    }
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;

    #[test]
    fn reads_the_fixture() {
        if !available() {
            eprintln!("sin OCR en este Windows; se omite");
            return;
        }
        let fixture =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../inkora-ai/tests/fixtures/puerto.png");
        let text = recognize(&fixture, Some("es")).unwrap();
        let all = text.text();
        assert!(all.contains("8443"), "OCR: {all:?}");
        assert!(text.lines.iter().all(|l| l.w > 0.0 && l.h > 0.0));
        assert!(text.width > 0);
    }
}
