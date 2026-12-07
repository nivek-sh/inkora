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
