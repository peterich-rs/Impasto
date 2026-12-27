//! Visual effects beyond React Native's classic view styles: layered and
//! inset box shadows, gradient backgrounds, filters, blend modes, outlines,
//! cursors, and the transitions / keyframe animations of class styles.

use std::sync::Arc;

use crate::style::{
    color::{Hsla, lerp_color},
    geometry::{
        AbsoluteLength, Bounds, Corners, DefiniteLength, Edges, Percentage, Point, Points,
        REM_SIZE, Radians, Size, deg, point, size,
    },
    style::{BorderStyle, Color, CornerRadii},
};

mod clip;
mod filters;
mod gradient;
mod motion;
#[cfg(test)]
mod tests;

pub use clip::{BoxShadow, ClipInset, ClipRadius, ClipShape};
pub use filters::{
    BackdropMaterial, BlendMode, Filter, GlassEffect, MacOsBackdrop, MacOsBackdropBlending,
    MacOsBackdropMaterial, MacOsBackdropState, Outline, blur_radius, compose_color_matrices,
    drop_shadows,
};
#[cfg(test)]
use gradient::repeat_stops;
pub use gradient::{ColorStop, Gradient, GradientKind, GradientSize, radial_radii};
pub(crate) use motion::shared;
pub use motion::{
    AppRegion, Cursor, Effects, KeyframeAnimation, Keyframes, Spring, TimingFunction, Transition,
    TransitionProps,
};
