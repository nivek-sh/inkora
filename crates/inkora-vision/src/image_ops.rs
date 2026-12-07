//! Small image measurements on frame files.

use std::path::Path;

use anyhow::{Context, Result};
use image::imageops::FilterType;
use image::{GrayImage, ImageReader};

pub fn load_gray(path: &Path) -> Result<GrayImage> {
    Ok(ImageReader::open(path)
        .with_context(|| format!("abriendo {}", path.display()))?
        .with_guessed_format()?
        .decode()
        .with_context(|| format!("decodificando {}", path.display()))?
        .to_luma8())
}

/// Width and height of an image file, without decoding it.
pub fn dimensions(path: &Path) -> Result<(u32, u32)> {
    image::image_dimensions(path).with_context(|| format!("leyendo {}", path.display()))
}

/// Difference hash: 64 bits from a 9×8 grayscale version. Similar frames
/// have hashes a few bits apart (see [`hamming`]).
pub fn dhash(path: &Path) -> Result<u64> {
    Ok(dhash_gray(&load_gray(path)?))
}

pub fn dhash_gray(img: &GrayImage) -> u64 {
    let small = image::imageops::resize(img, 9, 8, FilterType::Triangle);
    let mut hash = 0u64;
    for y in 0..8 {
        for x in 0..8 {
            let left = small.get_pixel(x, y)[0];
            let right = small.get_pixel(x + 1, y)[0];
            hash = (hash << 1) | u64::from(left > right);
        }
    }
    hash
}

pub fn hamming(a: u64, b: u64) -> u32 {
    (a ^ b).count_ones()
}

/// Variance of the Laplacian on a ≤960 px wide copy: higher is sharper.
/// Motion blur and fades score low.
pub fn sharpness(path: &Path) -> Result<f32> {
    let img = load_gray(path)?;
    let img = if img.width() > 960 {
        let h = img.height() * 960 / img.width();
        image::imageops::resize(&img, 960, h.max(1), FilterType::Triangle)
    } else {
        img
    };
    Ok(laplacian_variance(&img))
}

fn laplacian_variance(img: &GrayImage) -> f32 {
    let (w, h) = img.dimensions();
    if w < 3 || h < 3 {
        return 0.0;
    }
    let px = |x: u32, y: u32| f64::from(img.get_pixel(x, y)[0]);
    let mut sum = 0.0;
    let mut sum_sq = 0.0;
    let mut n = 0.0;
    for y in 1..h - 1 {
        for x in 1..w - 1 {
            let v = px(x - 1, y) + px(x + 1, y) + px(x, y - 1) + px(x, y + 1) - 4.0 * px(x, y);
            sum += v;
            sum_sq += v * v;
            n += 1.0;
        }
    }
    let mean = sum / n;
    (sum_sq / n - mean * mean) as f32
}

/// Copy of `path` scaled by `factor` (PNG), for OCR of small text.
pub fn upscaled(path: &Path, factor: u32, out: &Path) -> Result<()> {
    let img = ImageReader::open(path)?.with_guessed_format()?.decode()?;
    let big = img.resize(
        img.width() * factor,
        img.height() * factor,
        FilterType::CatmullRom,
    );
    big.save(out)
        .with_context(|| format!("guardando {}", out.display()))?;
    Ok(())
}

/// Area that differs between two frames of the same size, as fractions of
/// the frame (x, y, w, h). `None` when nothing changed or nearly the whole
/// screen did (a new window, not an option changing).
pub fn changed_region(before: &Path, after: &Path) -> Result<Option<[f32; 4]>> {
    const W: u32 = 480;
    let (a, b) = (load_gray(before)?, load_gray(after)?);
    if a.dimensions() != b.dimensions() || a.width() == 0 {
        return Ok(None);
    }
    let h = (a.height() * W / a.width()).max(1);
    let a = image::imageops::resize(&a, W, h, FilterType::Triangle);
    let b = image::imageops::resize(&b, W, h, FilterType::Triangle);
    let changed = |x: u32, y: u32| a.get_pixel(x, y)[0].abs_diff(b.get_pixel(x, y)[0]) > 30;
    // Rows and columns with at least two changed pixels (ignores noise).
    let rows: Vec<u32> = (0..h)
        .filter(|&y| (0..W).filter(|&x| changed(x, y)).count() >= 2)
        .collect();
    let cols: Vec<u32> = (0..W)
        .filter(|&x| (0..h).filter(|&y| changed(x, y)).count() >= 2)
        .collect();
    let (Some(&y0), Some(&y1), Some(&x0), Some(&x1)) =
        (rows.first(), rows.last(), cols.first(), cols.last())
    else {
        return Ok(None);
    };
    let (w, hh) = (
        (x1 - x0 + 1) as f32 / W as f32,
        (y1 - y0 + 1) as f32 / h as f32,
    );
    if w * hh > 0.6 {
        return Ok(None);
    }
    Ok(Some([x0 as f32 / W as f32, y0 as f32 / h as f32, w, hh]))
}

/// Copy of `src` with a rectangle drawn around `rect` (fractions of the
/// frame), saved as JPEG.
pub fn draw_highlight(src: &Path, rect: [f32; 4], out: &Path) -> Result<()> {
    let mut img = ImageReader::open(src)?
        .with_guessed_format()?
        .decode()?
        .to_rgb8();
    let (w, h) = img.dimensions();
    let thick = (w / 400).max(3);
    let pad = thick * 2;
    let x0 = ((rect[0] * w as f32) as u32).saturating_sub(pad);
    let y0 = ((rect[1] * h as f32) as u32).saturating_sub(pad);
    let x1 = (((rect[0] + rect[2]) * w as f32) as u32 + pad).min(w - 1);
    let y1 = (((rect[1] + rect[3]) * h as f32) as u32 + pad).min(h - 1);
    let color = image::Rgb([255, 59, 48]);
    for y in y0..=y1 {
        for x in x0..=x1 {
            let edge = x < x0 + thick || x + thick > x1 || y < y0 + thick || y + thick > y1;
            if edge {
                img.put_pixel(x, y, color);
            }
        }
    }
    if let Some(dir) = out.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let file = std::io::BufWriter::new(std::fs::File::create(out)?);
    image::codecs::jpeg::JpegEncoder::new_with_quality(file, 90)
        .encode_image(&img)
        .with_context(|| format!("guardando {}", out.display()))?;
    Ok(())
}

/// Saves the part of `src` inside `rect` (fractions of the image: x, y,
/// width, height) as a JPEG. The rectangle is clamped to the image.
pub fn crop(src: &Path, rect: [f32; 4], out: &Path) -> Result<()> {
    let img = ImageReader::open(src)
        .with_context(|| format!("abriendo {}", src.display()))?
        .with_guessed_format()?
        .decode()
        .with_context(|| format!("decodificando {}", src.display()))?
        .to_rgb8();
    let (w, h) = img.dimensions();
    let x0 = ((rect[0].clamp(0.0, 1.0) * w as f32) as u32).min(w.saturating_sub(1));
    let y0 = ((rect[1].clamp(0.0, 1.0) * h as f32) as u32).min(h.saturating_sub(1));
    let x1 = (((rect[0] + rect[2]).clamp(0.0, 1.0) * w as f32) as u32).clamp(x0 + 1, w);
    let y1 = (((rect[1] + rect[3]).clamp(0.0, 1.0) * h as f32) as u32).clamp(y0 + 1, h);
    let part = image::imageops::crop_imm(&img, x0, y0, x1 - x0, y1 - y0).to_image();
    if let Some(dir) = out.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let file = std::io::BufWriter::new(std::fs::File::create(out)?);
    image::codecs::jpeg::JpegEncoder::new_with_quality(file, 92)
        .encode_image(&part)
        .with_context(|| format!("guardando {}", out.display()))?;
    Ok(())
}

/// Saves `src` scaled down to at most `max_width` pixels wide as a JPEG.
pub fn thumbnail(src: &Path, max_width: u32, out: &Path) -> Result<()> {
    let img = ImageReader::open(src)
        .with_context(|| format!("abriendo {}", src.display()))?
        .with_guessed_format()?
        .decode()
        .with_context(|| format!("decodificando {}", src.display()))?;
    let img = if img.width() > max_width {
        img.resize(max_width, u32::MAX, image::imageops::FilterType::Triangle)
    } else {
        img
    };
    if let Some(dir) = out.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let file = std::io::BufWriter::new(std::fs::File::create(out)?);
    image::codecs::jpeg::JpegEncoder::new_with_quality(file, 85)
        .encode_image(&img.to_rgb8())
        .with_context(|| format!("guardando {}", out.display()))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::Luma;

    #[test]
    fn sharp_edges_score_higher_than_flat_images() {
        let flat = GrayImage::from_pixel(64, 64, Luma([128]));
        let checker = GrayImage::from_fn(64, 64, |x, y| {
            Luma([if (x / 4 + y / 4) % 2 == 0 { 0 } else { 255 }])
        });
        assert!(laplacian_variance(&checker) > laplacian_variance(&flat) + 1000.0);
        assert_eq!(hamming(dhash_gray(&flat), dhash_gray(&flat)), 0);
    }
}

#[cfg(test)]
mod region_tests {
    use super::*;
    use image::{Luma, Rgb, RgbImage};

    #[test]
    fn finds_the_changed_option_and_draws_around_it() {
        let dir = tempfile::tempdir().unwrap();
        let before = dir.path().join("a.png");
        let after = dir.path().join("b.png");
        let base = GrayImage::from_pixel(960, 540, Luma([200]));
        base.save(&before).unwrap();
        let mut changed = base.clone();
        for y in 100..140 {
            for x in 480..600 {
                changed.put_pixel(x, y, Luma([20]));
            }
        }
        changed.save(&after).unwrap();
        let r = changed_region(&before, &after).unwrap().unwrap();
        assert!(
            (r[0] - 0.5).abs() < 0.01 && (r[1] - 100.0 / 540.0).abs() < 0.01,
            "{r:?}"
        );
        assert!((r[2] - 120.0 / 960.0).abs() < 0.01, "{r:?}");
        assert!(changed_region(&before, &before).unwrap().is_none());

        let out = dir.path().join("marcado.jpg");
        RgbImage::from_pixel(960, 540, Rgb([255, 255, 255]))
            .save(&after)
            .unwrap();
        draw_highlight(&after, r, &out).unwrap();
        let img = image::open(&out).unwrap().to_rgb8();
        let px = img.get_pixel(480 - 4, 120);
        assert!(px[0] > 200 && px[1] < 120, "{px:?}");
    }
}
