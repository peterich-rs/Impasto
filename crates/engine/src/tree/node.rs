//! Node identity, gesture names, and the private node payload.

use std::cell::Cell;
use std::rc::Rc;
use std::sync::Arc;

use crate::geometry::NodeId;
use crate::scene::TextStyle;
use taffy::NodeId as TaffyId;
use taffy::prelude::*;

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

/// Layout identity. Row, column, padding, and the other old tags are presets
/// of [`Kind::View`]. Clip, opacity, and transform are a [`Kind::Stack`] plus
/// a [`Role`] flag or a paint field.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Kind {
    View,
    Stack,
    Scroll,
    Text,
    Image,
}

bitflags::bitflags! {
    #[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
    pub(super) struct LayoutFlags: u16 {
        const LAYOUT_DIRTY = 1 << 0;
        const BOUNDARY_DIRTY = 1 << 1;
        const RELAYOUT_BOUNDARY = 1 << 2;
        const HIDDEN = 1 << 3;
        const TEXT_DIRTY = 1 << 4;
        const GRID = 1 << 5;
        const INLINE_HIDDEN = 1 << 6;
        const POSITIONAL_DIRTY = 1 << 7;
        const LIST_CELL = 1 << 8;
        const LIST_SPARE = 1 << 9;
        const LIST_CONTENT = 1 << 10;
    }
}

bitflags::bitflags! {
    #[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
    pub(super) struct PaintFlags: u16 {
        const REPAINT_DIRTY = 1 << 0;
        const REPAINT_BOUNDARY = 1 << 1;
        const CULL_PAINT = 1 << 2;
        const PICTURE_OWNER = 1 << 3;
        const PICTURE_FROM_CANVAS = 1 << 4;
        const PICTURE_FROM_SHADER = 1 << 5;
        const PICTURE_FROM_BOUNDARY = 1 << 6;
        const TRANSITION_SNAPSHOT = 1 << 7;
        const CLIP = 1 << 8;
        const TRANSFORM = 1 << 9;
    }
}

pub(super) struct ExternalContent {
    pub(super) spec: super::platform_view::PlatformViewSpec,
    fallback: Content,
}
pub(super) enum Content {
    External(Box<ExternalContent>),
    Container,
    Scroll(Box<ScrollGeom>),
    Canvas {
        list: crate::scene::CanvasList,
        underlying: Option<Box<Content>>,
    },
    Text(Box<TextPayload>),
    Image(ImagePayload),
}

pub(super) struct TextPayload {
    pub(super) utf8: Arc<str>,
    #[cfg(feature = "js")]
    pub(super) paragraph: bool,
    #[cfg(feature = "js")]
    pub(super) input_value_set: bool,
    placeholder: Arc<str>,
    secure: bool,
    masked: Arc<str>,
    pub(super) font_size: f32,
    pub(super) color: [u8; 4],
    /// Paragraph constraint passed to [`crate::text::Shaper::metrics`] for this layout.
    pub(super) max_width: Cell<f32>,
    pub(super) style: Arc<TextStyle>,
    /// Empty means one run with `color` and `style`. Non-empty runs concatenate to `utf8`.
    pub(super) spans: Arc<[crate::scene::TextSpan]>,
    pub(super) inline_anchors: Arc<[super::InlineAnchor]>,
    /// UTF-16 ranges. A click whose caret falls in one emits `ActivateLink`.
    pub(super) links: Arc<[crate::tree::TextLink]>,
    /// Present while the node is being edited. The tree does not keep a second map.
    pub(super) editor: Option<crate::text::TextEditor>,
    /// Line boxes for the current metrics key. Color changes leave this in place.
    pub(super) metrics: Option<Arc<crate::text::ParagraphMetrics>>,
    /// Last geometry key measured for this node. Color is not part of the key.
    pub(super) cached: Option<crate::text::MetricsKey>,
    /// Foreground the frozen glyphs were last recorded with. A change repaints
    /// without a new shape.
    pub(super) painted: Option<PaintedForeground>,
}

/// The brushes a text node's current command carries.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct PaintedForeground {
    pub(super) color: [u8; 4],
    pub(super) span_paints: Arc<[crate::scene::SpanPaint]>,
}

impl TextPayload {
    pub(super) fn display_text(&self) -> &Arc<str> {
        if self.utf8.is_empty() {
            &self.placeholder
        } else if self.secure {
            &self.masked
        } else {
            &self.utf8
        }
    }

    pub(super) fn update_mask(&mut self) {
        if self.secure {
            let len = self.utf8.encode_utf16().count();
            self.masked = Arc::from("•".repeat(len));
        }
    }

    #[cfg(feature = "js")]
    pub(super) fn set_input_presentation(&mut self, placeholder: Arc<str>, secure: bool) -> bool {
        if self.placeholder == placeholder && self.secure == secure {
            return false;
        }
        self.placeholder = placeholder;
        self.secure = secure;
        if !secure {
            self.masked = Arc::from("");
        }
        self.update_mask();
        true
    }

    pub(super) fn new(utf8: impl Into<Arc<str>>, font_size: f32, color: [u8; 4]) -> Self {
        Self {
            utf8: utf8.into(),
            #[cfg(feature = "js")]
            paragraph: false,
            #[cfg(feature = "js")]
            input_value_set: false,
            placeholder: Arc::from(""),
            secure: false,
            masked: Arc::from(""),
            font_size,
            color,
            max_width: Cell::new(0.0),
            style: Arc::new(TextStyle::default()),
            spans: Arc::from([]),
            inline_anchors: Arc::from([]),
            links: Arc::from([]),
            editor: None,
            metrics: None,
            cached: None,
            painted: None,
        }
    }

    pub(super) fn style_mut(&mut self) -> &mut TextStyle {
        Arc::make_mut(&mut self.style)
    }
}

pub(super) struct ImagePayload {
    pub(super) source: Arc<str>,
    pub(super) width: f32,
    pub(super) height: f32,
    pub(super) mode: crate::scene::ContentMode,
    /// Missing required images fail the frame. The three-argument constructor is optional.
    pub(super) required: bool,
}

/// Absent when the node has no fill, stroke, shadow, blur, radius, alpha, or blend.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct PaintProps {
    pub(super) fill: Option<[u8; 4]>,
    pub(super) tint: Option<[u8; 4]>,
    pub(super) corner_radius: f32,
    pub(super) corner_radii: Option<[f32; 4]>,
    pub(super) corner_curve: f32,
    pub(super) borders: crate::scene::EdgeBorders,
    pub(super) outline_width: f32,
    pub(super) outline_color: [u8; 4],
    pub(super) gradient: Option<crate::scene::Gradient>,
    pub(super) shadow: Option<crate::scene::Shadow>,
    pub(super) box_shadows: Arc<[crate::scene::BoxShadow]>,
    pub(super) blur: f32,
    pub(super) backdrop: f32,
    pub(super) backdrop_material: Option<Arc<crate::scene::BackdropMaterial>>,
    pub(super) color_filter: Option<Arc<crate::scene::ColorMatrix>>,
    pub(super) blend: crate::scene::BlendMode,
    pub(super) alpha: Option<u8>,
}

impl PaintProps {
    fn is_plain(&self) -> bool {
        self.fill.is_none()
            && self.tint.is_none()
            && self.corner_radius == 0.0
            && self.corner_radii.is_none()
            && self.corner_curve == 2.0
            && self.borders.is_empty()
            && self.outline_width <= 0.0
            && self.gradient.is_none()
            && self.shadow.is_none()
            && self.box_shadows.is_empty()
            && !(self.blur.is_finite() && self.blur > 0.0)
            && !(self.backdrop.is_finite() && self.backdrop > 0.0)
            && self.blend == crate::scene::BlendMode::SrcOver
            && self.alpha.is_none()
    }
}

impl Default for PaintProps {
    fn default() -> Self {
        Self {
            fill: None,
            tint: None,
            corner_radius: 0.0,
            corner_radii: None,
            corner_curve: 2.0,
            borders: crate::scene::EdgeBorders::NONE,
            outline_width: 0.0,
            outline_color: [0, 0, 0, 0],
            gradient: None,
            shadow: None,
            box_shadows: Arc::from([]),
            blur: 0.0,
            backdrop: 0.0,
            backdrop_material: None,
            color_filter: None,
            blend: crate::scene::BlendMode::SrcOver,
            alpha: None,
        }
    }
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

#[derive(Clone, Copy, Debug)]
pub(super) struct ScrollGeom {
    pub(super) page_anchor: Option<u32>,
    pub(super) offset_x: f32,
    pub(super) offset_y: f32,
    pub(super) overscroll_x: f32,
    pub(super) overscroll_y: f32,
    pub(super) physics: crate::motion::ScrollPhysics,
    pub(super) chain: bool,
    pub(super) chain_mode: ScrollChainMode,
    pub(super) pre_scroll_child: Option<NodeId>,
    pub(super) phase: crate::motion::ScrollPhase,
    pub(super) axis: crate::motion::ScrollAxis,
    /// Floor added to the content height when computing limits.
    pub(super) content_min_x: f32,
    pub(super) content_min_y: f32,
    pub(super) pull_mode: crate::motion::PullMode,
    pub(super) pull_threshold: f32,
    /// Edge-mode accumulator. Overscroll mode uses [`ScrollGeom::pull_armed`].
    pub(super) pull: f32,
    pub(super) pull_armed: bool,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct TransformGeom {
    pub(super) translate_x: f32,
    pub(super) translate_y: f32,
    pub(super) rotate_rad: f32,
    pub(super) scale_x: f32,
    pub(super) scale_y: f32,
    /// Scene pivot. `None` keeps the constructor origin at the canvas origin.
    /// `Some((points_x, points_y, ratio_x, ratio_y))` is the node border box.
    pub(super) pivot: Option<(f32, f32, f32, f32)>,
}

impl ScrollGeom {
    pub(super) fn fresh(axis: crate::motion::ScrollAxis) -> Self {
        Self {
            page_anchor: None,
            offset_x: 0.0,
            offset_y: 0.0,
            overscroll_x: 0.0,
            overscroll_y: 0.0,
            physics: crate::motion::ScrollPhysics::default(),
            chain: true,
            chain_mode: ScrollChainMode::Default,
            pre_scroll_child: None,
            phase: crate::motion::ScrollPhase::Idle,
            axis,
            content_min_x: 0.0,
            content_min_y: 0.0,
            pull_mode: crate::motion::PullMode::Off,
            pull_threshold: 64.0,
            pull: 0.0,
            pull_armed: false,
        }
    }
}

impl TransformGeom {
    pub(super) fn centered() -> Self {
        Self {
            pivot: Some((0.0, 0.0, 0.5, 0.5)),
            ..Self::identity()
        }
    }

    pub(super) fn identity() -> Self {
        Self {
            translate_x: 0.0,
            translate_y: 0.0,
            rotate_rad: 0.0,
            scale_x: 1.0,
            scale_y: 1.0,
            pivot: None,
        }
    }

    /// Fold `pivot` into the single translate the draw command can carry.
    ///
    /// A missing pivot leaves the constructor matrix alone. Ratios are of this
    /// node's border box, whose top-left is `(x, y)` in the same space as the
    /// commands being transformed.
    pub(super) fn placed(&self, x: f32, y: f32, w: f32, h: f32) -> Self {
        let [translate_x, translate_y] = self.compositor_transform(x, y, w, h).placed();
        Self {
            translate_x,
            translate_y,
            pivot: None,
            ..*self
        }
    }

    pub(super) fn compositor_transform(
        &self,
        x: f32,
        y: f32,
        w: f32,
        h: f32,
    ) -> crate::scene::CompositorTransform {
        crate::scene::CompositorTransform {
            translate: [self.translate_x, self.translate_y],
            rotate_rad: self.rotate_rad,
            scale: [self.scale_x, self.scale_y],
            pivot: self
                .pivot
                .map(|(ox, oy, rx, ry)| [x + ox + rx * w, y + oy + ry * h]),
        }
    }

    pub(super) fn is_identity(&self) -> bool {
        self.translate_x == 0.0
            && self.translate_y == 0.0
            && self.rotate_rad == 0.0
            && self.scale_x == 1.0
            && self.scale_y == 1.0
    }
}

pub(super) struct Node {
    pub(super) state: super::NodeState,
    pub(super) pointer_events: style::PointerEvents,
    pub(super) kind: Kind,
    pub(super) layout_flags: LayoutFlags,
    pub(super) paint_flags: PaintFlags,
    content: Content,
    pub(super) paint: Option<Box<PaintProps>>,
    pub(super) transform: Option<Box<TransformGeom>>,
    /// Copied at creation. Revive and the setters read this, not the live Taffy style.
    pub(super) style: Rc<Style>,
    pub(super) layout_spec: Option<super::LayoutSpec>,
    /// `None` after the subtree's Taffy nodes were released. The scene node stays.
    pub(super) taffy: Option<TaffyId>,
    pub(super) parent: Option<NodeId>,
    pub(super) first_child: Option<NodeId>,
    pub(super) last_child: Option<NodeId>,
    pub(super) child_count: u32,
    pub(super) next: Option<NodeId>,
    pub(super) prev: Option<NodeId>,
    /// Parent-relative border position. `Tree::rect` adds the viewport origin.
    pub(super) x: f32,
    pub(super) y: f32,
    pub(super) w: f32,
    pub(super) h: f32,
    /// Border plus padding, so text and images share the content box.
    pub(super) content_x: f32,
    pub(super) content_y: f32,
    pub(super) content_w: f32,
    pub(super) content_h: f32,
    pub(super) semantics_dirty: bool,
    /// Paint and hit order among siblings. Zero keeps the tree order.
    pub(super) z_index: i32,
    pub(super) behavior: Option<Box<BehaviorData>>,
}

#[derive(Default)]
pub(super) struct BehaviorData {
    pub(super) pointer: bool,
    pub(super) zoom: bool,
    pub(super) focusable: bool,
    pub(super) semantics_hidden: bool,
    pub(super) component_state: super::NodeState,
    pub(super) event_mask: u64,
    /// Wins a drag from this region before the scroll chain does.
    pub(super) drag_claim: DragClaim,
    pub(super) recognizers: crate::input::RecognizerSet,
    pub(super) semantics: Option<crate::semantics::SemanticsHint>,
}

macro_rules! payload_accessors {
    ($name:ident, $name_mut:ident, $variant:ident, $ty:ty) => {
        pub(super) fn $name(&self) -> Option<&$ty> {
            match self.content.base() {
                Content::$variant(value) => Some(value),
                _ => None,
            }
        }

        pub(super) fn $name_mut(&mut self) -> Option<&mut $ty> {
            match self.content.base_mut() {
                Content::$variant(value) => Some(value),
                _ => None,
            }
        }
    };
}

impl Content {
    fn base(&self) -> &Self {
        match self {
            Self::External(external) => external.fallback.base(),
            Self::Canvas {
                underlying: Some(base),
                ..
            } => base,
            content => content,
        }
    }
    fn base_mut(&mut self) -> &mut Self {
        match self {
            Self::External(external) => external.fallback.base_mut(),
            Self::Canvas {
                underlying: Some(base),
                ..
            } => base,
            content => content,
        }
    }
}

impl Node {
    pub(super) fn canvas(&self) -> Option<&crate::scene::CanvasList> {
        let content = match &self.content {
            Content::External(external) => &external.fallback,
            content => content,
        };
        if let Content::Canvas { list, .. } = content {
            Some(list)
        } else {
            None
        }
    }

    pub(super) fn replace_canvas(
        &mut self,
        next: Option<crate::scene::CanvasList>,
    ) -> Option<crate::scene::CanvasList> {
        let content = match &mut self.content {
            Content::External(external) => &mut external.fallback,
            content => content,
        };
        let old = std::mem::replace(content, Content::Container);
        let (base, previous) = match old {
            Content::Canvas { list, underlying } => (underlying, Some(list)),
            Content::Container => (None, None),
            other => {
                if next.is_none() {
                    *content = other;
                    return None;
                }
                (Some(Box::new(other)), None)
            }
        };
        *content = match next {
            Some(list) => Content::Canvas {
                list,
                underlying: base,
            },
            None => base.map_or(Content::Container, |content| *content),
        };
        previous
    }

    pub(super) fn external(&self) -> Option<&super::platform_view::PlatformViewSpec> {
        if let Content::External(view) = &self.content {
            Some(&view.spec)
        } else {
            None
        }
    }
    pub(super) fn set_external(&mut self, spec: Option<super::platform_view::PlatformViewSpec>) {
        let old = std::mem::replace(&mut self.content, Content::Container);
        let fallback = match old {
            Content::External(view) => view.fallback,
            other => other,
        };
        self.content = match spec {
            Some(spec) => Content::External(Box::new(ExternalContent { spec, fallback })),
            None => fallback,
        };
    }

    pub(super) fn new(kind: Kind, style: Rc<Style>, taffy: TaffyId, payload: Content) -> Self {
        let mut layout_flags = LayoutFlags::LAYOUT_DIRTY;
        let mut paint_flags = PaintFlags::empty();
        let content = if kind == Kind::Scroll {
            layout_flags.insert(LayoutFlags::RELAYOUT_BOUNDARY);
            paint_flags.insert(PaintFlags::REPAINT_BOUNDARY);
            Content::Scroll(Box::new(ScrollGeom::fresh(crate::motion::ScrollAxis::Both)))
        } else {
            payload
        };
        Self {
            kind,
            state: super::NodeState::empty(),
            pointer_events: Default::default(),
            layout_flags,
            paint_flags,
            content,
            paint: None,
            transform: None,
            style,
            layout_spec: None,
            taffy: Some(taffy),
            parent: None,
            first_child: None,
            last_child: None,
            child_count: 0,
            next: None,
            prev: None,
            x: 0.0,
            y: 0.0,
            w: 0.0,
            h: 0.0,
            content_x: 0.0,
            content_y: 0.0,
            content_w: 0.0,
            content_h: 0.0,
            semantics_dirty: false,
            z_index: 0,
            behavior: None,
        }
    }

    pub(super) fn is_text(&self) -> bool {
        self.kind == Kind::Text
    }

    pub(super) fn is_image(&self) -> bool {
        self.kind == Kind::Image
    }

    pub(super) fn is_scroll(&self) -> bool {
        self.kind == Kind::Scroll
    }

    pub(super) fn is_stack(&self) -> bool {
        self.kind == Kind::Stack
    }

    pub(super) fn is_view(&self) -> bool {
        self.kind == Kind::View
    }

    /// Text and image measure themselves. Every other kind is a box.
    pub(super) fn is_box(&self) -> bool {
        self.is_view() || self.is_stack() || self.is_scroll()
    }

    pub(super) fn behavior_mut(&mut self) -> &mut BehaviorData {
        self.behavior.get_or_insert_with(Default::default)
    }

    pub(super) fn recognizers(&self) -> crate::input::RecognizerSet {
        self.behavior
            .as_ref()
            .map(|b| b.recognizers)
            .unwrap_or_default()
    }

    pub(super) fn semantics(&self) -> Option<&crate::semantics::SemanticsHint> {
        self.behavior.as_ref()?.semantics.as_ref()
    }

    pub(super) fn drag_axis(&self) -> Option<crate::input::DragAxis> {
        use crate::input::DragAxis;
        let behavior = self.behavior.as_deref()?;
        behavior.recognizers.drag.or(match behavior.drag_claim {
            DragClaim::None => None,
            DragClaim::Free => Some(DragAxis::Free),
            DragClaim::Horizontal => Some(DragAxis::Horizontal),
        })
    }

    pub(super) fn hidden_from_paint(&self) -> bool {
        self.layout_flags
            .intersects(LayoutFlags::HIDDEN | LayoutFlags::INLINE_HIDDEN | LayoutFlags::LIST_SPARE)
            || self.paint_flags.contains(PaintFlags::CULL_PAINT)
    }

    pub(super) fn hidden_from_semantics(&self) -> bool {
        self.hidden_from_paint() || self.behavior.as_ref().is_some_and(|b| b.semantics_hidden)
    }

    pub(super) fn is_pointer(&self) -> bool {
        const POINTER_KINDS: u64 = 0x3f | (0xf << 11) | (0x7 << 18) | (0xf << 24) | (0x3 << 29);
        self.behavior.as_ref().is_some_and(|b| b.pointer || b.zoom)
            || self
                .behavior
                .as_ref()
                .is_some_and(|b| b.event_mask & (POINTER_KINDS | POINTER_KINDS << 32) != 0)
    }

    pub(super) fn has_listener(&self, bit: u32) -> bool {
        bit < 64
            && self
                .behavior
                .as_ref()
                .is_some_and(|b| b.event_mask & (1u64 << bit) != 0)
    }

    pub(super) fn is_author_grid(&self) -> bool {
        self.layout_flags.contains(LayoutFlags::GRID)
    }

    pub(super) fn pushes_opacity(&self) -> bool {
        self.alpha().is_some_and(|alpha| alpha != 255)
    }

    pub(super) fn paints_transform(&self) -> bool {
        self.transform
            .as_ref()
            .is_some_and(|geom| !geom.is_identity())
    }

    pub(super) fn is_row_flex(&self) -> bool {
        self.style.display == Display::Flex
            && matches!(
                self.style.flex_direction,
                FlexDirection::Row | FlexDirection::RowReverse
            )
    }

    pub(super) fn is_column_flex(&self) -> bool {
        self.style.display == Display::Flex
            && matches!(
                self.style.flex_direction,
                FlexDirection::Column | FlexDirection::ColumnReverse
            )
    }

    pub(super) fn is_flex_line(&self) -> bool {
        self.is_row_flex() || self.is_column_flex()
    }

    /// Debug label. Padding, align, and sized are views, so the name follows
    /// the computed flex direction rather than the constructor that made them.
    pub(super) fn kind_name(&self) -> &'static str {
        match self.kind {
            Kind::Text => "text",
            Kind::Image => "image",
            Kind::Scroll => "scroll",
            Kind::Stack if self.paint_flags.contains(PaintFlags::CLIP) => "clip",
            Kind::Stack if self.paint_flags.contains(PaintFlags::TRANSFORM) => "transform",
            Kind::Stack if self.alpha().is_some() => "opacity",
            Kind::Stack => "stack",
            Kind::View if self.is_author_grid() => "grid",
            Kind::View if self.is_pointer() => "pointer",
            Kind::View if self.is_row_flex() => "row",
            Kind::View if self.is_column_flex() => "column",
            Kind::View => "view",
        }
    }

    payload_accessors!(text, text_mut, Text, TextPayload);
    payload_accessors!(image, image_mut, Image, ImagePayload);

    /// True when this node's subtree must composite through its own layer.
    ///
    /// A full-alpha opacity and an identity transform draw straight into the
    /// parent picture, the way a settled `FadeTransition` or a parked page does.
    pub(super) fn composites(&self) -> bool {
        if self.is_scroll() || self.paints_transform() || self.pushes_opacity() {
            return true;
        }
        if self.paint_flags.contains(PaintFlags::CLIP) {
            return false;
        }
        self.paints_effect()
    }

    /// Blur, backdrop blur, or a blend other than [`crate::scene::BlendMode::SrcOver`].
    pub(super) fn paints_effect(&self) -> bool {
        let live = |sigma: f32| sigma.is_finite() && sigma > 0.0;
        live(self.blur())
            || live(self.backdrop())
            || self.backdrop_material().is_some()
            || self.color_filter().is_some()
            || self.blend() != crate::scene::BlendMode::SrcOver
    }

    /// This node opens layers and owns the runs under it this frame.
    ///
    /// `subtree` is true when a strict descendant opens layers. A clip uses that
    /// to decide whether its bracket is a layer or commands inside the parent run.
    /// Alpha 0 and a full alpha do not open an opacity layer. An identity transform
    /// does not open a transform layer. Effects do, on any kind.
    pub(super) fn renders_layers(&self, subtree: bool) -> bool {
        if self.alpha() == Some(0) {
            return false;
        }
        self.paints_effect()
            || self.composites()
            || (self.paint_flags.contains(PaintFlags::CLIP) && subtree)
    }

    /// Scroll keeps one child picture. Other layers keep runs.
    pub(super) fn caches_picture(&self) -> bool {
        self.kind == Kind::Scroll
    }

    pub(super) fn accepts_press(&self) -> bool {
        self.is_pointer()
            || self.is_focusable()
            || self.recognizers() != crate::input::RecognizerSet::default()
            || self
                .text()
                .is_some_and(|text| text.editor.is_some() || !text.links.is_empty())
    }

    pub(super) fn is_focusable(&self) -> bool {
        self.behavior.as_ref().is_some_and(|b| b.focusable)
    }

    pub(super) fn set_focusable_flag(&mut self, focusable: bool) {
        if focusable || self.behavior.is_some() {
            self.behavior_mut().focusable = focusable;
        }
    }

    pub(super) fn write_paint(&mut self, edit: impl FnOnce(&mut PaintProps)) {
        let paint = self
            .paint
            .get_or_insert_with(|| Box::new(PaintProps::default()));
        edit(paint);
        if paint.is_plain() {
            self.paint = None;
        }
    }

    pub(super) fn fill(&self) -> Option<[u8; 4]> {
        self.paint.as_ref().and_then(|paint| paint.fill)
    }

    pub(super) fn corners(&self) -> Option<crate::scene::CornerShape> {
        let paint = self.paint.as_deref()?;
        (paint.corner_radii.is_some() || paint.corner_curve != 2.0).then(|| {
            crate::scene::CornerShape {
                radii: paint.corner_radii.unwrap_or([paint.corner_radius; 4]),
                curve: paint.corner_curve,
            }
        })
    }

    pub(super) fn corner_radius(&self) -> f32 {
        self.paint
            .as_ref()
            .map(|paint| paint.corner_radius)
            .unwrap_or(0.0)
    }

    pub(super) fn alpha(&self) -> Option<u8> {
        self.paint.as_ref().and_then(|paint| paint.alpha)
    }

    pub(super) fn borders(&self) -> crate::scene::EdgeBorders {
        self.paint
            .as_ref()
            .map(|paint| paint.borders)
            .unwrap_or(crate::scene::EdgeBorders::NONE)
    }

    pub(super) fn has_border(&self) -> bool {
        !self.borders().is_empty()
    }

    pub(super) fn gradient(&self) -> Option<&crate::scene::Gradient> {
        self.paint
            .as_ref()
            .and_then(|paint| paint.gradient.as_ref())
    }

    pub(super) fn box_shadows(&self) -> Arc<[crate::scene::BoxShadow]> {
        self.paint
            .as_ref()
            .map(|paint| Arc::clone(&paint.box_shadows))
            .unwrap_or_else(|| Arc::from([]))
    }

    pub(super) fn shadow(&self) -> Option<crate::scene::Shadow> {
        self.paint.as_ref().and_then(|paint| paint.shadow)
    }

    pub(super) fn blur(&self) -> f32 {
        self.paint.as_ref().map(|paint| paint.blur).unwrap_or(0.0)
    }

    pub(super) fn backdrop(&self) -> f32 {
        self.paint
            .as_ref()
            .map(|paint| paint.backdrop)
            .unwrap_or(0.0)
    }

    pub(super) fn color_filter(&self) -> Option<&Arc<crate::scene::ColorMatrix>> {
        self.paint.as_ref()?.color_filter.as_ref()
    }

    pub(super) fn backdrop_material(&self) -> Option<&Arc<crate::scene::BackdropMaterial>> {
        self.paint.as_ref()?.backdrop_material.as_ref()
    }

    pub(super) fn blend(&self) -> crate::scene::BlendMode {
        self.paint
            .as_ref()
            .map(|paint| paint.blend)
            .unwrap_or(crate::scene::BlendMode::SrcOver)
    }

    pub(super) fn scroll_offset(&self) -> (f32, f32) {
        self.scroll_geom()
            .map(|geom| (geom.offset_x, geom.offset_y))
            .unwrap_or((0.0, 0.0))
    }

    /// Offset plus rubber-band. Record and hit testing use this pair.
    pub(super) fn scroll_paint(&self) -> (f32, f32) {
        self.scroll_geom()
            .map(|geom| {
                (
                    geom.offset_x + geom.overscroll_x,
                    geom.offset_y + geom.overscroll_y,
                )
            })
            .unwrap_or((0.0, 0.0))
    }

    pub(super) fn overscroll(&self) -> (f32, f32) {
        self.scroll_geom()
            .map(|geom| (geom.overscroll_x, geom.overscroll_y))
            .unwrap_or((0.0, 0.0))
    }

    payload_accessors!(scroll_geom, scroll_mut, Scroll, ScrollGeom);

    pub(super) fn transform(&self) -> TransformGeom {
        self.transform
            .as_deref()
            .copied()
            .unwrap_or_else(TransformGeom::identity)
    }

    pub(super) fn transform_mut(&mut self) -> Option<&mut TransformGeom> {
        self.transform.as_deref_mut()
    }
}

pub(super) struct Slot {
    pub(super) generation: u32,
    pub(super) node: Option<Node>,
}
