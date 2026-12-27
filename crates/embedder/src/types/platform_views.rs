//! Path verbs, platform-view placement, and window drag region primitives.

pub use super::platform_view::{PlatformViewClip, PlatformViewGeometry, PlatformViewPlacement};
pub use super::platform_views_json::platform_views_value;
pub use super::window_region::{DragRegionKind, WindowDragRegion};

/// One verb in a 2D vector path.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum PathVerb {
    Move(f32, f32),
    Line(f32, f32),
    Quad(f32, f32, f32, f32),
    Cubic(f32, f32, f32, f32, f32, f32),
    Close,
}
