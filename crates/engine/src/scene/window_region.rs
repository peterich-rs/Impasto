use crate::geometry::Rect;

/// Whether a projected window region starts a native window drag or blocks it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DragRegionKind {
    Drag,
    NoDrag,
}

/// One paint-ordered window drag/no-drag region in scene points.
///
/// Hosts hit-test these regions in reverse order (topmost painted entry wins).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct WindowDragRegion {
    pub bounds: Rect,
    pub kind: DragRegionKind,
}
