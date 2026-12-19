//! Width changes at the tree's stored integer sizes.
//!
//! A value that does not fit saturates. The previous `as` cast wrapped, which
//! aliased a huge length back to a small index.

/// `usize` length or slot index stored as `u32`.
pub fn u32_from_usize(value: usize) -> u32 {
    u32::try_from(value).unwrap_or(u32::MAX)
}

/// `usize` index stored as `i32`, including the sticky-row sentinel domain.
pub fn i32_from_usize(value: usize) -> i32 {
    i32::try_from(value).unwrap_or(i32::MAX)
}

/// Sample an `f64` clock or ratio into the `f32` motion and velocity state.
pub fn f32_from_f64(value: f64) -> f32 {
    let clamped = if value.is_finite() {
        value.clamp(f64::from(-f32::MAX), f64::from(f32::MAX))
    } else {
        value
    };
    #[expect(
        clippy::cast_possible_truncation,
        reason = "motion samples and pointer velocity are stored as f32"
    )]
    {
        clamped as f32
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn f32_from_f64_clamps_finite_overflow_instead_of_producing_infinity() {
        assert_eq!(f32_from_f64(f64::MAX), f32::MAX);
        assert_eq!(f32_from_f64(f64::MIN), -f32::MAX);
        assert!(f32_from_f64(1.0e50).is_finite());
        assert!(f32_from_f64(-1.0e50).is_finite());
        assert!(f32_from_f64(f64::NAN).is_nan());
        assert_eq!(f32_from_f64(f64::INFINITY), f32::INFINITY);
        assert_eq!(f32_from_f64(f64::NEG_INFINITY), f32::NEG_INFINITY);
        assert_eq!(f32_from_f64(3.5), 3.5);
    }
}
