use crate::geometry::NodeId;

/// How a pointer event changed a [`crate::tree::Tree::pointer_region`], a scroll, or focus.
///
/// `DragBy` is a scene-point delta. `DragEnd`'s pair is velocity in scene points
/// per millisecond. A locked drag emits `Release` for the pressed region, then
/// `DragBegin`, then `DragBy` samples, then `DragEnd`. A click moves focus:
/// `Blur` of the previous node, then `Focus` of the focusable ancestor, when
/// that pair actually changes. A drag that locks the scroll does not.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Gesture {
    Press(NodeId),
    Release(NodeId),
    Click(NodeId),
    DragBegin(NodeId),
    DragBy(NodeId, f32, f32),
    DragEnd(NodeId, f32, f32),
    Focus(NodeId),
    Blur(NodeId),
    Hover(NodeId),
    Leave(NodeId),
    /// Wheel deltas in scene points. The id is the nearest scroll ancestor.
    Wheel(NodeId, f32, f32),
    /// Right click on a pointer region. No focus change.
    SecondaryClick(NodeId),
    /// A scroll offset changed in core. The pair is the new offset in scene points.
    Scroll(NodeId, f32, f32),
    /// Accessibility loaded a new editor string. The text stays on the editor.
    TextReplaced(NodeId),
    /// A span link was activated. `link` is the UTF-16 range's id.
    ActivateLink {
        id: NodeId,
        link: u32,
    },
    /// The long-press recognizer won. A later lift is `Release` and not `Click`.
    LongPress(NodeId, crate::input::PointerEvent),
    /// Second tap inside the double-tap window. The id is the pressed node.
    DoubleTap(NodeId),
    /// Magnification routed to the deepest transform. Core does not change the matrix.
    Zoom {
        id: NodeId,
        scale: f32,
        x: f32,
        y: f32,
    },
    /// A scroll's phase changed. Velocity is points per millisecond; positive increases offset.
    ScrollPhaseChanged {
        id: NodeId,
        phase: crate::motion::ScrollPhase,
        vx: f32,
        vy: f32,
        ox: f32,
        oy: f32,
    },
    /// Directional swipe recognized on release with displacement and velocity above threshold.
    Swipe {
        id: NodeId,
        direction: crate::input::SwipeDirection,
        vx: f32,
        vy: f32,
        pointer: crate::input::PointerEvent,
    },
    /// Two-finger touch rotation around centroid `(x, y)`.
    Rotate {
        id: NodeId,
        angle: f32,
        delta: f32,
        x: f32,
        y: f32,
        phase: crate::input::Phase,
        pointer: crate::input::PointerEvent,
    },
}

/// Which drags a pointer region takes before a scroll does.
///
/// `Horizontal` is a single-line field: a vertical move still scrolls.
/// `Free` is a multi-line field.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum DragClaim {
    #[default]
    None,
    Horizontal,
    Free,
}

/// Where [`crate::tree::Tree::focus_step`] moves the text focus.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FocusDirection {
    Next,
    Previous,
    Left,
    Right,
    Up,
    Down,
}

/// Ids retired by [`crate::tree::Tree::discard`], children before their parent, plus any
/// focus gesture that retirement produced.
#[derive(Clone, Debug, PartialEq)]
pub struct Discarded {
    pub ids: Vec<NodeId>,
    pub gestures: Vec<Gesture>,
}

/// Main-axis distribution for a row or column. Matches CSS `justify-content`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Justify {
    Start,
    Center,
    End,
    SpaceBetween,
    SpaceAround,
    SpaceEvenly,
}
/// How a child sits inside an [`crate::tree::Tree::align`] node.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Alignment {
    Start,
    Center,
    End,
}

/// Cross-axis alignment of a row or column. Baseline applies to a row only.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RowCrossAlign {
    Start,
    Center,
    End,
    Stretch,
    Baseline,
}

/// Which edge [`crate::tree::Tree::scroll_into_view`] aligns to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ScrollEdge {
    Start,
    End,
    /// The smallest move that brings the node fully into the viewport.
    Nearest,
}

/// One side of a box. Used by the edge setters so a partial update does not need a second store.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BoxEdge {
    Top,
    Right,
    Bottom,
    Left,
}

/// Where [`crate::tree::Tree::place_panel`] puts a measured panel relative to its anchor.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PanelAlign {
    BelowStart,
    BelowEnd,
    BelowCenter,
    AboveStart,
}

/// Four edges in scene points. [`Edges::all`] is the uniform padding the older API writes.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Edges {
    pub top: f32,
    pub right: f32,
    pub bottom: f32,
    pub left: f32,
}

impl Edges {
    pub fn all(value: f32) -> Self {
        Self {
            top: value,
            right: value,
            bottom: value,
            left: value,
        }
    }
}

/// Available space for a subtree measurement, the panel flavor.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum SubtreeSpace {
    /// Natural size on both axes.
    MaxContent,
    /// Natural size, but when the width exceeds the cap, re-lay out with the
    /// cap as a definite width.
    CappedMax(f32),
    /// A definite width; the height may stay natural.
    Definite { width: f32, height: Option<f32> },
}

/// A main size written onto Taffy's `Style::size`.
///
/// `Fraction(0.5)` is 50% of the parent. Values above 1 are allowed.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum AxisSize {
    Auto,
    Points(f32),
    Fraction(f32),
}

/// Insets in scene points. `None` is the auto edge.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Inset {
    pub top: Option<f32>,
    pub right: Option<f32>,
    pub bottom: Option<f32>,
    pub left: Option<f32>,
}

/// One edge of a grid placement. `Line(0)` and `Span(0)` are rejected.
///
/// A negative line counts from the end, the same way Taffy does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GridLine {
    Auto,
    Line(i16),
    Span(u16),
}

/// One grid track. `Points` and `Fraction` must be finite and non-negative.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum TrackSize {
    MinContent,
    MaxContent,
    Points(f32),
    Fraction(f32),
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum ScrollChainMode {
    #[default]
    Default,
    None,
    PreScroll {
        min: f32,
        max: f32,
        axis: crate::motion::ScrollAxis,
    },
}
