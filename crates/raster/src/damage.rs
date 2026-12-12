//! Conservative frame-to-frame damage in physical pixels.

use crate::PixelSize;

/// Pixels potentially modified by an installed scene.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum DamageRect {
    Empty,
    /// The minimum inclusive X/Y and maximum exclusive X/Y.
    Rect([i32; 4]),
    #[default]
    Full,
}

/// Maximum repaired fraction of a retained target.
pub const PARTIAL_REDRAW_MAX_FRACTION: f64 = 0.55;

impl DamageRect {
    /// Clips to the target and returns a physical-pixel scissor.
    pub fn to_u32_clamped(self, pixels: PixelSize) -> Option<[u32; 4]> {
        match self {
            Self::Empty => None,
            Self::Full => pixels
                .is_usable()
                .then_some([0, 0, pixels.width, pixels.height]),
            Self::Rect([x0, y0, x1, y1]) => {
                let x0 = u32::try_from(x0).unwrap_or(0).min(pixels.width);
                let y0 = u32::try_from(y0).unwrap_or(0).min(pixels.height);
                let x1 = u32::try_from(x1).unwrap_or(0).min(pixels.width);
                let y1 = u32::try_from(y1).unwrap_or(0).min(pixels.height);
                (x0 < x1 && y0 < y1).then_some([x0, y0, x1 - x0, y1 - y0])
            }
        }
    }

    /// Computes the fraction of the target touched by the damage.
    pub fn fraction(self, pixels: PixelSize) -> f64 {
        match self {
            Self::Empty => 0.0,
            Self::Full => 1.0,
            Self::Rect([x0, y0, x1, y1]) if pixels.is_usable() => {
                let [w, h] = [i64::from(pixels.width), i64::from(pixels.height)];
                let width = (i64::from(x1).min(w) - i64::from(x0).max(0)).max(0);
                let height = (i64::from(y1).min(h) - i64::from(y0).max(0)).max(0);
                (width as f64 * height as f64) / (w as f64 * h as f64)
            }
            Self::Rect(_) => 0.0,
        }
    }
}
