//! Forge patch: colour sub-pixel ("ClearType-style") glyph coverage.
//!
//! A sub-pixel glyph stores one coverage per colour channel in `r`, `g` and `b` and leaves `a` at
//! zero. No other texel in the atlas looks like that (premultiplied colour has `rgb <= a`), so the
//! shader tells them apart from icons, emoji and plain white without any extra data.

use core::sync::atomic::{AtomicU8, Ordering};

use ecolor::Color32;

/// The order of the colour stripes inside one physical pixel, from left to right.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SubpixelOrder {
    /// Plain greyscale glyphs, as in the published crate.
    #[default]
    Off,
    Rgb,
    Bgr,
}

static ORDER: AtomicU8 = AtomicU8::new(0);

/// Choose how glyph outlines are rasterised from now on.
///
/// Call it before the first frame: glyphs that are already in the atlas are not redrawn. Only turn
/// it on when the renderer blends each colour channel with its own coverage.
pub fn set_subpixel_order(order: SubpixelOrder) {
    ORDER.store(order as u8, Ordering::Relaxed);
}

pub fn subpixel_order() -> SubpixelOrder {
    match ORDER.load(Ordering::Relaxed) {
        1 => SubpixelOrder::Rgb,
        2 => SubpixelOrder::Bgr,
        _ => SubpixelOrder::Off,
    }
}

/// Weights of the sub-pixels around a sample: one pixel wide, so strokes keep their full strength.
const FILTER: [u32; 3] = [85, 86, 85];

/// Samples per pixel across.
pub(crate) const SAMPLES: usize = 3;

/// Whole pixels the filter needs on each side of the glyph.
pub(crate) const MARGIN: usize = 1;

/// Turn a row-major alpha image that is [`SAMPLES`] times too wide into per-channel coverage.
///
/// `width` is the width of the result in pixels.
pub(crate) fn filter(
    alpha: &[u8],
    width: usize,
    height: usize,
    order: SubpixelOrder,
) -> Vec<Color32> {
    let stride = width * SAMPLES;
    let mut out = Vec::with_capacity(width * height);
    for row in alpha.chunks_exact(stride).take(height) {
        let coverage = |center: usize| {
            let sum: u32 = FILTER
                .iter()
                .enumerate()
                .map(|(tap, weight)| {
                    let sample = (center + tap)
                        .checked_sub(FILTER.len() / 2)
                        .and_then(|index| row.get(index))
                        .copied()
                        .unwrap_or(0);
                    weight * u32::from(sample)
                })
                .sum();
            (sum / 256).min(255) as u8
        };
        for x in 0..width {
            let left = coverage(x * SAMPLES);
            let middle = coverage(x * SAMPLES + 1);
            let right = coverage(x * SAMPLES + 2);
            out.push(match order {
                SubpixelOrder::Bgr => Color32::from_rgba_premultiplied(right, middle, left, 0),
                _ => Color32::from_rgba_premultiplied(left, middle, right, 0),
            });
        }
    }
    out
}
