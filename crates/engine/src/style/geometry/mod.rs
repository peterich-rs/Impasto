//! Units and geometry, typed as GPUI's `gpui::geometry`: a length is
//! [`Points`] (GPUI's `Pixels`), [`Rems`], a [`Percentage`] (a fraction:
//! `0.5` is 50%) or one of the lengths styles give
//! ([`AbsoluteLength`], [`DefiniteLength`], [`Length`]); an angle is
//! [`Radians`]; shapes are generic over their unit ([`Point`], [`Size`],
//! [`Bounds`], [`Edges`], [`Corners`]). The public API uses these types
//! for lengths, angles, and fractions.
//!
//! Impasto lays out in points. [`DevicePixels`] and [`ScaledPixels`]
//! represent pixels at platform boundaries. Conversions happen in
//! `taffy.rs` for layout, in the embedders for platform toolkit values,
//! and in `crates/engine` when decoding JavaScript numbers.
//!
//! Units are `#[repr(transparent)]` newtypes and shapes are `#[repr(C)]`
//! structs. The types expose the underlying `.0` values, use `f32`
//! comparisons, and provide constructors for CSS angles.

mod length;
mod shapes;
mod taffy;
mod units;

pub use length::{AbsoluteLength, DefiniteLength, Length, auto, relative};
pub use shapes::{Along, Axis, Bounds, Corners, Edges, Point, Size, bounds, point, size};
pub use units::{
    DevicePixels, Half, IsZero, Percentage, Points, REM_SIZE, Radians, Rems, ScaledPixels, deg,
    grad, percentage, px, radians, rems, turn,
};

/// Bounds at `x`, `y` of `width` × `height` points, for the core's
/// layout code, which computes in taffy's `f32`.
#[inline]
pub const fn rect(x: f32, y: f32, width: f32, height: f32) -> Bounds<Points> {
    Bounds::new(
        Point::new(Points(x), Points(y)),
        Size::new(Points(width), Points(height)),
    )
}

/// A size of `width` × `height` points, for the core's layout code.
#[inline]
pub const fn size_pt(width: f32, height: f32) -> Size<Points> {
    Size::new(Points(width), Points(height))
}

#[cfg(test)]
mod tests;
