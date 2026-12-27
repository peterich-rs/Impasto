//! Paint-ordered placement geometry for a platform-owned view.

use std::sync::Arc;

use super::geometry::{NodeId, Rect};
use super::platform_views::PathVerb;

#[derive(Clone, Debug, PartialEq)]
pub struct PlatformViewPlacement {
    pub node: NodeId,
    pub kind: Arc<str>,
    pub rect: Rect,
    pub clip: Rect,
    pub paint_order: u32,
    pub geometry: PlatformViewGeometry,
    pub occluders: Vec<Rect>,
    pub input_occluders: Vec<Rect>,
    pub interactive: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct PlatformViewGeometry {
    pub width: f32,
    pub height: f32,
    /// Local points to scene points. Order matches CGAffineTransform.
    pub transform: [f32; 6],
    pub opacity: f32,
    pub clips: Vec<PlatformViewClip>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct PlatformViewClip {
    pub width: f32,
    pub height: f32,
    pub radius: f32,
    pub transform: [f32; 6],
    pub path: Option<Arc<[PathVerb]>>,
}

impl PlatformViewPlacement {
    pub fn supports_rectangular_overlay(&self) -> bool {
        self.supports_rounded_overlay()
            && self.geometry.transform[..4] == [1.0, 0.0, 0.0, 1.0]
            && self
                .geometry
                .clips
                .iter()
                .all(|clip| clip.radius == 0.0 && clip.transform[..4] == [1.0, 0.0, 0.0, 1.0])
    }

    pub fn supports_rounded_overlay(&self) -> bool {
        let axis_aligned =
            |[a, b, c, d, _, _]: &[f32; 6]| *a > 0.0 && *d > 0.0 && *b == 0.0 && *c == 0.0;
        self.geometry.opacity == 1.0
            && axis_aligned(&self.geometry.transform)
            && self
                .geometry
                .clips
                .iter()
                .all(|clip| clip.path.is_none() && axis_aligned(&clip.transform))
    }
}
