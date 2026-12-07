//! What Inkora sees in a recording, computed locally:
//!
//! - [`changes`]: where the picture changes (window switches, new screens),
//!   from the cheap thumbnail pass of `inkora_media::frames::sample_gray`.
//! - [`image_ops`]: perceptual hash (to drop repeated frames) and sharpness
//!   (to keep the crispest of similar frames).
//! - [`ocr`]: the text on a frame, with Windows' built-in OCR.
//! - [`select`]: which frames go to the model for each moment.

pub mod changes;
pub mod image_ops;
pub mod ocr;
pub mod select;
pub mod stitch;

pub use changes::{VisualChange, visual_changes};
pub use image_ops::{dhash, hamming, sharpness};
pub use ocr::{OcrLine, OcrText, recognize};
