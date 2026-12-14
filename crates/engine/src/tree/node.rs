//! Node identity, gesture names, and the private node payload.

use std::cell::Cell;
use std::num::NonZeroU32;
use std::rc::Rc;
use std::sync::Arc;

use rustc_hash::FxHashMap;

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

pub(super) struct CanvasContent {
    pub(super) list: crate::scene::CanvasList,
    pub(super) underlying: Option<Box<Content>>,
}

pub(super) struct ExternalContent {
    pub(super) spec: super::platform_view::PlatformViewSpec,
    pub(super) fallback: Content,
}
pub(super) enum Content {
    External(Box<ExternalContent>),
    Container,
    Scroll(Box<ScrollGeom>),
    Canvas(Box<CanvasContent>),
    Text(Box<TextPayload>),
    Image(Box<ImagePayload>),
}

pub(super) struct TextPayload {
    pub(super) utf8: Arc<str>,
    pub(super) paragraph: bool,
    pub(super) input_value_set: bool,
    placeholder: Arc<str>,
    secure: bool,
    masked: Arc<str>,
    pub(super) font_size: f32,
    pub(super) color: [u8; 4],
    pub(super) shadow: Option<crate::scene::TextShadow>,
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
            paragraph: false,
            input_value_set: false,
            placeholder: Arc::from(""),
            secure: false,
            masked: Arc::from(""),
            font_size,
            color,
            shadow: None,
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
    pub(super) outline_style: crate::scene::StrokeLineStyle,
    pub(super) outline_offset: f32,
    pub(super) gradient: Option<crate::scene::Gradient>,
    pub(super) shadow: Option<crate::scene::Shadow>,
    pub(super) box_shadows: Arc<[crate::scene::BoxShadow]>,
    pub(super) drop_shadows: Arc<[crate::scene::DropShadow]>,
    pub(super) clip_shape: Option<style::effects::ClipShape>,
    pub(super) mask_images: Arc<[crate::scene::Gradient]>,
    pub(super) blur: f32,
    pub(super) backdrop: f32,
    pub(super) backdrop_material: Option<Arc<crate::scene::BackdropMaterial>>,
    pub(super) color_filter: Option<Arc<crate::scene::ColorMatrix>>,
    pub(super) blend: crate::scene::BlendMode,
    pub(super) alpha: Option<u8>,
}

impl PaintProps {
    pub(super) fn is_plain(&self) -> bool {
        self.fill.is_none()
            && self.tint.is_none()
            && self.corner_radius == 0.0
            && self.corner_radii.is_none()
            && self.corner_curve == 2.0
            && self.borders.is_empty()
            && !(self.outline_width.is_finite() && self.outline_width > 0.0)
            && self.outline_style == crate::scene::StrokeLineStyle::Solid
            && self.outline_offset == 0.0
            && self.gradient.is_none()
            && self.shadow.is_none()
            && self.box_shadows.is_empty()
            && self.drop_shadows.is_empty()
            && self.clip_shape.is_none()
            && self.mask_images.is_empty()
            && !(self.blur.is_finite() && self.blur > 0.0)
            && !(self.backdrop.is_finite() && self.backdrop > 0.0)
            && self.backdrop_material.is_none()
            && self.color_filter.is_none()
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
            outline_style: crate::scene::StrokeLineStyle::Solid,
            outline_offset: 0.0,
            gradient: None,
            shadow: None,
            box_shadows: Arc::from([]),
            drop_shadows: Arc::from([]),
            clip_shape: None,
            mask_images: Arc::from([]),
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
    /// Row-vector 4x4 local transform around the pivot when skew, 3D rotation, or perspective is used.
    pub(super) matrix4: Option<[f32; 16]>,
    pub(super) backface_hidden: bool,
    pub(super) child_perspective: Option<f32>,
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
            matrix4: None,
            backface_hidden: false,
            child_perspective: None,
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

    /// Scene-space row-vector 4x4 matrix if this node requires 3D/skew/perspective rendering.
    pub(super) fn placed_matrix4(
        &self,
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        parent_perspective: Option<(f32, f32, f32)>,
    ) -> Option<[f32; 16]> {
        if self.matrix4.is_none()
            && !self.backface_hidden
            && (parent_perspective.is_none() || self.is_identity())
        {
            return None;
        }
        let (px, py) = self.pivot.map_or((x, y), |(ox, oy, rx, ry)| {
            (x + ox + rx * w, y + oy + ry * h)
        });
        let local = self.matrix4.unwrap_or_else(|| {
            use crate::cast::f32_from_f64;
            let (sin, cos) = f64::from(self.rotate_rad).sin_cos();
            let (sx, sy) = (f64::from(self.scale_x), f64::from(self.scale_y));
            let (tx, ty) = (f64::from(self.translate_x), f64::from(self.translate_y));
            [
                f32_from_f64(sx * cos),
                f32_from_f64(sx * sin),
                0.0,
                0.0,
                f32_from_f64(-sy * sin),
                f32_from_f64(sy * cos),
                0.0,
                0.0,
                0.0,
                0.0,
                1.0,
                0.0,
                f32_from_f64(tx),
                f32_from_f64(ty),
                0.0,
                1.0,
            ]
        });
        let m = mul_row4(
            &mul_row4(&translate4(-px, -py), &local),
            &translate4(px, py),
        );
        let m = if let Some((d, pcx, pcy)) = parent_perspective
            && d.is_finite()
            && d > 0.0
        {
            let p = [
                1.0,
                0.0,
                0.0,
                0.0,
                0.0,
                1.0,
                0.0,
                0.0,
                0.0,
                0.0,
                1.0,
                -1.0 / d,
                0.0,
                0.0,
                0.0,
                1.0,
            ];
            let persp = mul_row4(
                &mul_row4(&translate4(-pcx, -pcy), &p),
                &translate4(pcx, pcy),
            );
            mul_row4(&m, &persp)
        } else {
            m
        };
        Some(m)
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
        self.matrix4.is_none()
            && !self.backface_hidden
            && self.translate_x == 0.0
            && self.translate_y == 0.0
            && self.rotate_rad == 0.0
            && self.scale_x == 1.0
            && self.scale_y == 1.0
    }
}

fn translate4(tx: f32, ty: f32) -> [f32; 16] {
    [
        1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, tx, ty, 0.0, 1.0,
    ]
}

fn mul_row4(a: &[f32; 16], b: &[f32; 16]) -> [f32; 16] {
    let mut out = [0.0_f32; 16];
    for r in 0..4 {
        for c in 0..4 {
            out[r * 4 + c] = (0..4).map(|k| a[r * 4 + k] * b[k * 4 + c]).sum();
        }
    }
    out
}

/// Compact 1-based slot index so `Option<SlotIdx>` occupies 4 bytes.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(super) struct SlotIdx(NonZeroU32);

impl SlotIdx {
    #[inline]
    pub(super) fn try_from_index(index: u32) -> Option<Self> {
        index.checked_add(1).and_then(NonZeroU32::new).map(Self)
    }

    #[inline]
    pub(super) fn from_node(id: NodeId) -> Option<Self> {
        Self::try_from_index(id.index)
    }

    #[inline]
    pub(super) const fn index(self) -> u32 {
        self.0.get() - 1
    }

    #[inline]
    pub(super) const fn slot(self) -> usize {
        (self.0.get() - 1) as usize
    }

    #[inline]
    pub(super) fn to_taffy(self) -> TaffyId {
        TaffyId::new(u64::from(self.index()))
    }

    #[inline]
    pub(super) fn from_taffy(id: TaffyId) -> Option<Self> {
        let raw: u64 = id.into();
        u32::try_from(raw).ok().and_then(Self::try_from_index)
    }
}

bitflags::bitflags! {
    #[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
    pub(super) struct TopoFlags: u8 {
        const LIVE = 1 << 0;
        const LAYOUT_ACTIVE = 1 << 1;
        const SEMANTICS_DIRTY = 1 << 2;
        const READS_PARENT_W = 1 << 3;
        const READS_PARENT_H = 1 << 4;
        const INDEPENDENT_ROOT = 1 << 5;
    }
}

/// Dense SoA topology + flags slot (48 bytes).
#[derive(Clone, Copy)]
pub(super) struct TopoSlot {
    pub(super) generation: u32,
    pub(super) parent: Option<SlotIdx>,
    pub(super) first_child: Option<SlotIdx>,
    pub(super) last_child: Option<SlotIdx>,
    pub(super) prev: Option<SlotIdx>,
    pub(super) next: Option<SlotIdx>,
    pub(super) child_count: u32,
    pub(super) flow_child_count: u32,
    pub(super) subtree_hit_slop: u32,
    pub(super) z_index: i32,
    pub(super) state: super::NodeState,
    pub(super) layout_flags: LayoutFlags,
    pub(super) paint_flags: PaintFlags,
    meta: u16,
}

impl TopoSlot {
    const KIND_MASK: u16 = 0b0000_0111;
    const POINTER_SHIFT: u32 = 3;
    const POINTER_MASK: u16 = 0b0011_1000;
    const FLAGS_SHIFT: u32 = 8;

    fn pack_meta(kind: Kind, pointer: style::PointerEvents, flags: TopoFlags) -> u16 {
        let kind_bits = match kind {
            Kind::View => 0,
            Kind::Stack => 1,
            Kind::Scroll => 2,
            Kind::Text => 3,
            Kind::Image => 4,
        };
        let ptr_bits = match pointer {
            style::PointerEvents::Auto => 0,
            style::PointerEvents::None => 1,
            style::PointerEvents::BoxNone => 2,
            style::PointerEvents::BoxOnly => 3,
            style::PointerEvents::Opaque => 4,
        };
        kind_bits
            | (ptr_bits << Self::POINTER_SHIFT)
            | (u16::from(flags.bits()) << Self::FLAGS_SHIFT)
    }

    pub(super) fn vacant(generation: u32) -> Self {
        Self {
            generation,
            parent: None,
            first_child: None,
            last_child: None,
            prev: None,
            next: None,
            child_count: 0,
            flow_child_count: 0,
            subtree_hit_slop: 0,
            z_index: 0,
            state: super::NodeState::empty(),
            layout_flags: LayoutFlags::empty(),
            paint_flags: PaintFlags::empty(),
            meta: 0,
        }
    }

    pub(super) fn live(
        generation: u32,
        kind: Kind,
        layout_flags: LayoutFlags,
        paint_flags: PaintFlags,
        reads_parent: Size<bool>,
    ) -> Self {
        let mut flags = TopoFlags::LIVE | TopoFlags::LAYOUT_ACTIVE;
        flags.set(TopoFlags::READS_PARENT_W, reads_parent.width);
        flags.set(TopoFlags::READS_PARENT_H, reads_parent.height);
        Self {
            generation,
            parent: None,
            first_child: None,
            last_child: None,
            prev: None,
            next: None,
            child_count: 0,
            flow_child_count: 0,
            subtree_hit_slop: 0,
            z_index: 0,
            state: super::NodeState::empty(),
            layout_flags,
            paint_flags,
            meta: Self::pack_meta(kind, style::PointerEvents::Auto, flags),
        }
    }

    #[inline]
    pub(super) const fn kind(&self) -> Kind {
        match self.meta & Self::KIND_MASK {
            1 => Kind::Stack,
            2 => Kind::Scroll,
            3 => Kind::Text,
            4 => Kind::Image,
            _ => Kind::View,
        }
    }

    #[inline]
    pub(super) const fn pointer_events(&self) -> style::PointerEvents {
        match (self.meta & Self::POINTER_MASK) >> Self::POINTER_SHIFT {
            1 => style::PointerEvents::None,
            2 => style::PointerEvents::BoxNone,
            3 => style::PointerEvents::BoxOnly,
            4 => style::PointerEvents::Opaque,
            _ => style::PointerEvents::Auto,
        }
    }

    #[inline]
    pub(super) fn set_pointer_events(&mut self, value: style::PointerEvents) {
        self.meta = Self::pack_meta(self.kind(), value, self.flags());
    }

    #[inline]
    pub(super) const fn flags(&self) -> TopoFlags {
        TopoFlags::from_bits_truncate((self.meta >> Self::FLAGS_SHIFT) as u8)
    }

    #[inline]
    pub(super) fn set_flags(&mut self, flags: TopoFlags) {
        self.meta = (self.meta & 0x00FF) | (u16::from(flags.bits()) << Self::FLAGS_SHIFT);
    }

    #[inline]
    pub(super) fn insert_flags(&mut self, add: TopoFlags) {
        self.set_flags(self.flags() | add);
    }

    #[inline]
    pub(super) fn remove_flags(&mut self, remove: TopoFlags) {
        self.set_flags(self.flags() - remove);
    }

    #[inline]
    pub(super) fn set_flag(&mut self, flag: TopoFlags, on: bool) {
        let mut flags = self.flags();
        flags.set(flag, on);
        self.set_flags(flags);
    }

    #[inline]
    pub(super) const fn is_live(&self) -> bool {
        self.flags().contains(TopoFlags::LIVE)
    }

    #[inline]
    pub(super) const fn is_layout_active(&self) -> bool {
        self.flags().contains(TopoFlags::LAYOUT_ACTIVE)
    }

    #[inline]
    pub(super) const fn is_text(&self) -> bool {
        matches!(self.kind(), Kind::Text)
    }

    #[inline]
    pub(super) const fn is_measured(&self) -> bool {
        matches!(self.kind(), Kind::Text | Kind::Image)
    }
}

/// Dense SoA committed geometry slot (32 bytes).
#[derive(Clone, Copy, Default)]
pub(super) struct GeomSlot {
    pub(super) x: f32,
    pub(super) y: f32,
    pub(super) w: f32,
    pub(super) h: f32,
    pub(super) content_x: f32,
    pub(super) content_y: f32,
    pub(super) content_w: f32,
    pub(super) content_h: f32,
}

const _: () = assert!(size_of::<TopoSlot>() == 48);
const _: () = assert!(size_of::<GeomSlot>() == 32);
const _: () = assert!(size_of::<Content>() <= 16);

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

/// Unified SoA node storage indexed by [`SlotIdx`] (`NodeId.index`).
pub(super) struct NodeArena {
    pub(super) topo: Vec<TopoSlot>,
    pub(super) geom: Vec<GeomSlot>,
    pub(super) styles: Vec<Rc<Style>>,
    pub(super) contents: Vec<Content>,
    pub(super) paint: FxHashMap<SlotIdx, Box<PaintProps>>,
    pub(super) transform: FxHashMap<SlotIdx, TransformGeom>,
    pub(super) behavior: FxHashMap<SlotIdx, Box<BehaviorData>>,
    pub(super) layout_spec: FxHashMap<SlotIdx, super::LayoutSpec>,
    pub(super) default_style: Rc<Style>,
}

impl Default for NodeArena {
    fn default() -> Self {
        Self {
            topo: Vec::new(),
            geom: Vec::new(),
            styles: Vec::new(),
            contents: Vec::new(),
            paint: FxHashMap::default(),
            transform: FxHashMap::default(),
            behavior: FxHashMap::default(),
            layout_spec: FxHashMap::default(),
            default_style: Rc::new(Style::DEFAULT),
        }
    }
}

impl NodeArena {
    #[inline]
    pub(super) fn idx(&self, id: NodeId) -> Result<SlotIdx, crate::Error> {
        let slot = self.topo.get(id.slot()).ok_or(crate::Error::UnknownNode)?;
        if slot.generation != id.generation || !slot.is_live() {
            return Err(crate::Error::UnknownNode);
        }
        SlotIdx::try_from_index(id.index).ok_or(crate::Error::UnknownNode)
    }

    #[inline]
    pub(super) fn opt_idx(&self, id: NodeId) -> Option<SlotIdx> {
        self.idx(id).ok()
    }

    #[inline]
    pub(super) fn id_of(&self, idx: SlotIdx) -> NodeId {
        NodeId {
            index: idx.index(),
            generation: self.topo[idx.slot()].generation,
        }
    }

    #[inline]
    pub(super) fn node(&self, id: NodeId) -> Result<NodeRef<'_>, crate::Error> {
        let idx = self.idx(id)?;
        Ok(NodeRef { arena: self, idx })
    }

    #[inline]
    pub(super) fn get(&self, id: NodeId) -> Option<NodeRef<'_>> {
        self.node(id).ok()
    }

    #[inline]
    pub(super) fn node_mut(&mut self, id: NodeId) -> Result<NodeMut<'_>, crate::Error> {
        let idx = self.idx(id)?;
        Ok(NodeMut { arena: self, idx })
    }

    #[inline]
    pub(super) fn mut_at(&mut self, idx: SlotIdx) -> NodeMut<'_> {
        NodeMut { arena: self, idx }
    }

    pub(super) fn contains(&self, target: NodeId, mut hit: NodeId) -> bool {
        loop {
            if hit == target {
                return true;
            }
            let Some(node) = self.get(hit) else {
                return false;
            };
            let Some(parent) = node.parent() else {
                return false;
            };
            hit = parent;
        }
    }

    pub(super) fn allocate_slot(&mut self) -> Result<SlotIdx, crate::Error> {
        let index = u32::try_from(self.topo.len()).map_err(|_| crate::Error::NodeIdsExhausted)?;
        let idx = SlotIdx::try_from_index(index).ok_or(crate::Error::NodeIdsExhausted)?;
        self.topo.push(TopoSlot::vacant(1));
        self.geom.push(GeomSlot::default());
        self.styles.push(Rc::clone(&self.default_style));
        self.contents.push(Content::Container);
        Ok(idx)
    }

    pub(super) fn init_slot(
        &mut self,
        idx: SlotIdx,
        kind: Kind,
        style: Rc<Style>,
        payload: Content,
        extra_layout: LayoutFlags,
        extra_paint: PaintFlags,
    ) {
        let slot = idx.slot();
        let generation = self.topo[slot].generation;
        let reads_parent = super::layout_arena::reads_parent(&style);
        let mut layout_flags = LayoutFlags::LAYOUT_DIRTY | extra_layout;
        let mut paint_flags = extra_paint;
        let content = if kind == Kind::Scroll {
            layout_flags.insert(LayoutFlags::RELAYOUT_BOUNDARY);
            paint_flags.insert(PaintFlags::REPAINT_BOUNDARY);
            Content::Scroll(Box::new(ScrollGeom::fresh(crate::motion::ScrollAxis::Both)))
        } else {
            payload
        };
        self.topo[slot] = TopoSlot::live(generation, kind, layout_flags, paint_flags, reads_parent);
        self.geom[slot] = GeomSlot::default();
        self.styles[slot] = style;
        self.contents[slot] = content;
    }

    pub(super) fn clear_slot(&mut self, idx: SlotIdx) {
        let slot = idx.slot();
        let generation = self.topo[slot].generation;
        self.topo[slot] = TopoSlot::vacant(generation);
        self.geom[slot] = GeomSlot::default();
        self.styles[slot] = Rc::clone(&self.default_style);
        self.contents[slot] = Content::Container;
        self.paint.remove(&idx);
        self.transform.remove(&idx);
        self.behavior.remove(&idx);
        self.layout_spec.remove(&idx);
    }

    #[cfg(test)]
    pub(super) fn memory_stats(&self) -> (usize, usize, usize, usize, usize, usize) {
        let dense = self.topo.capacity() * size_of::<TopoSlot>()
            + self.geom.capacity() * size_of::<GeomSlot>()
            + self.styles.capacity() * size_of::<Rc<Style>>()
            + self.contents.capacity() * size_of::<Content>();
        let paint_bytes = self.paint.capacity()
            * (size_of::<SlotIdx>() + size_of::<Box<PaintProps>>() + 1)
            + self.paint.len() * size_of::<PaintProps>();
        let transform_bytes =
            self.transform.capacity() * (size_of::<SlotIdx>() + size_of::<TransformGeom>() + 1);
        let behavior_bytes = self.behavior.capacity()
            * (size_of::<SlotIdx>() + size_of::<Box<BehaviorData>>() + 1)
            + self.behavior.len() * size_of::<BehaviorData>();
        let spec_bytes = self.layout_spec.capacity()
            * (size_of::<SlotIdx>() + size_of::<super::LayoutSpec>() + 1);
        let cold_maps = paint_bytes + transform_bytes + behavior_bytes + spec_bytes;

        let mut content_heap = 0usize;
        for content in &self.contents {
            let mut cur = Some(content);
            while let Some(c) = cur {
                cur = match c {
                    Content::Container => None,
                    Content::Scroll(_) => {
                        content_heap += size_of::<ScrollGeom>();
                        None
                    }
                    Content::Text(_) => {
                        content_heap += size_of::<TextPayload>();
                        None
                    }
                    Content::Image(_) => {
                        content_heap += size_of::<ImagePayload>();
                        None
                    }
                    Content::External(ext) => {
                        content_heap += size_of::<ExternalContent>();
                        Some(&ext.fallback)
                    }
                    Content::Canvas(canvas) => {
                        content_heap += size_of::<CanvasContent>();
                        canvas.underlying.as_deref()
                    }
                };
            }
        }
        (
            dense,
            cold_maps,
            content_heap,
            size_of::<TopoSlot>(),
            size_of::<GeomSlot>(),
            size_of::<Content>(),
        )
    }
}

macro_rules! payload_accessors {
    ($lt:lifetime, $name:ident, $variant:ident, $ty:ty) => {
        pub(super) fn $name(self) -> Option<&$lt $ty> {
            match self.arena.contents[self.idx.slot()].base() {
                Content::$variant(value) => Some(value),
                _ => None,
            }
        }
    };
}

macro_rules! payload_mut_accessors {
    ($name:ident, $variant:ident, $ty:ty) => {
        pub(super) fn $name(&mut self) -> Option<&mut $ty> {
            match self.arena.contents[self.idx.slot()].$name() {
                Some(value) => Some(value),
                None => None,
            }
        }
    };
}

impl Content {
    pub(super) fn base(&self) -> &Self {
        match self {
            Self::External(external) => external.fallback.base(),
            Self::Canvas(canvas) => canvas.underlying.as_deref().unwrap_or(self),
            content => content,
        }
    }

    pub(super) fn text(&self) -> Option<&TextPayload> {
        match self.base() {
            Self::Text(value) => Some(value),
            _ => None,
        }
    }

    pub(super) fn text_mut(&mut self) -> Option<&mut TextPayload> {
        match self {
            Self::Text(value) => Some(value),
            Self::External(external) => external.fallback.text_mut(),
            Self::Canvas(canvas) => canvas.underlying.as_deref_mut()?.text_mut(),
            _ => None,
        }
    }

    pub(super) fn scroll_mut(&mut self) -> Option<&mut ScrollGeom> {
        match self {
            Self::Scroll(value) => Some(value),
            Self::External(external) => external.fallback.scroll_mut(),
            Self::Canvas(canvas) => canvas.underlying.as_deref_mut()?.scroll_mut(),
            _ => None,
        }
    }

    pub(super) fn image_mut(&mut self) -> Option<&mut ImagePayload> {
        match self {
            Self::Image(value) => Some(value),
            Self::External(external) => external.fallback.image_mut(),
            Self::Canvas(canvas) => canvas.underlying.as_deref_mut()?.image_mut(),
            _ => None,
        }
    }

    pub(super) fn image(&self) -> Option<&ImagePayload> {
        match self.base() {
            Self::Image(value) => Some(value),
            _ => None,
        }
    }

    pub(super) fn external(&self) -> Option<&super::platform_view::PlatformViewSpec> {
        if let Self::External(view) = self {
            Some(&view.spec)
        } else {
            None
        }
    }
}

#[derive(Clone, Copy)]
pub(super) struct NodeRef<'a> {
    pub(super) arena: &'a NodeArena,
    pub(super) idx: SlotIdx,
}

impl<'a> NodeRef<'a> {
    #[inline]
    pub(super) fn topo(self) -> &'a TopoSlot {
        &self.arena.topo[self.idx.slot()]
    }

    #[inline]
    pub(super) fn geom(self) -> &'a GeomSlot {
        &self.arena.geom[self.idx.slot()]
    }

    #[inline]
    pub(super) fn style(self) -> &'a Rc<Style> {
        &self.arena.styles[self.idx.slot()]
    }

    #[inline]
    pub(super) fn paint_props(self) -> Option<&'a PaintProps> {
        self.arena.paint.get(&self.idx).map(Box::as_ref)
    }

    #[inline]
    pub(super) fn transform_geom(self) -> Option<&'a TransformGeom> {
        self.arena.transform.get(&self.idx)
    }

    #[inline]
    pub(super) fn behavior(self) -> Option<&'a BehaviorData> {
        self.arena.behavior.get(&self.idx).map(Box::as_ref)
    }

    #[cfg(test)]
    #[inline]
    pub(super) fn id(self) -> NodeId {
        self.arena.id_of(self.idx)
    }

    #[inline]
    pub(super) fn parent(self) -> Option<NodeId> {
        self.topo().parent.map(|idx| self.arena.id_of(idx))
    }

    #[inline]
    pub(super) fn first_child(self) -> Option<NodeId> {
        self.topo().first_child.map(|idx| self.arena.id_of(idx))
    }

    #[inline]
    pub(super) fn last_child(self) -> Option<NodeId> {
        self.topo().last_child.map(|idx| self.arena.id_of(idx))
    }

    #[inline]
    pub(super) fn next(self) -> Option<NodeId> {
        self.topo().next.map(|idx| self.arena.id_of(idx))
    }

    #[inline]
    pub(super) fn prev(self) -> Option<NodeId> {
        self.topo().prev.map(|idx| self.arena.id_of(idx))
    }

    #[inline]
    pub(super) fn child_count(self) -> u32 {
        self.topo().child_count
    }

    #[inline]
    pub(super) fn z_index(self) -> i32 {
        self.topo().z_index
    }

    #[inline]
    pub(super) fn kind(self) -> Kind {
        self.topo().kind()
    }

    #[inline]
    pub(super) fn state(self) -> super::NodeState {
        self.topo().state
    }

    #[inline]
    pub(super) fn pointer_events(self) -> style::PointerEvents {
        self.topo().pointer_events()
    }

    #[inline]
    pub(super) fn layout_flags(self) -> LayoutFlags {
        self.topo().layout_flags
    }

    #[inline]
    pub(super) fn paint_flags(self) -> PaintFlags {
        self.topo().paint_flags
    }

    #[inline]
    pub(super) fn semantics_dirty(self) -> bool {
        self.topo().flags().contains(TopoFlags::SEMANTICS_DIRTY)
    }

    #[inline]
    pub(super) fn has_layout(self) -> bool {
        self.topo().is_layout_active()
    }

    #[inline]
    pub(super) fn x(self) -> f32 {
        self.geom().x
    }

    #[inline]
    pub(super) fn y(self) -> f32 {
        self.geom().y
    }

    #[inline]
    pub(super) fn w(self) -> f32 {
        self.geom().w
    }

    #[inline]
    pub(super) fn h(self) -> f32 {
        self.geom().h
    }

    #[inline]
    pub(super) fn content_x(self) -> f32 {
        self.geom().content_x
    }

    #[inline]
    pub(super) fn content_y(self) -> f32 {
        self.geom().content_y
    }

    #[inline]
    pub(super) fn content_w(self) -> f32 {
        self.geom().content_w
    }

    #[inline]
    pub(super) fn content_h(self) -> f32 {
        self.geom().content_h
    }

    pub(super) fn canvas(self) -> Option<&'a crate::scene::CanvasList> {
        let content = match &self.arena.contents[self.idx.slot()] {
            Content::External(external) => &external.fallback,
            content => content,
        };
        if let Content::Canvas(canvas) = content {
            Some(&canvas.list)
        } else {
            None
        }
    }

    pub(super) fn external(self) -> Option<&'a super::platform_view::PlatformViewSpec> {
        self.arena.contents[self.idx.slot()].external()
    }

    #[inline]
    pub(super) fn is_text(self) -> bool {
        self.kind() == Kind::Text
    }

    #[inline]
    pub(super) fn is_image(self) -> bool {
        self.kind() == Kind::Image
    }

    #[inline]
    pub(super) fn is_scroll(self) -> bool {
        self.kind() == Kind::Scroll
    }

    #[inline]
    pub(super) fn is_stack(self) -> bool {
        self.kind() == Kind::Stack
    }

    #[inline]
    pub(super) fn is_view(self) -> bool {
        self.kind() == Kind::View
    }

    /// Text and image measure themselves. Every other kind is a box.
    #[inline]
    pub(super) fn is_box(self) -> bool {
        self.is_view() || self.is_stack() || self.is_scroll()
    }

    pub(super) fn recognizers(self) -> crate::input::RecognizerSet {
        self.behavior().map(|b| b.recognizers).unwrap_or_default()
    }

    pub(super) fn semantics(self) -> Option<&'a crate::semantics::SemanticsHint> {
        self.behavior()?.semantics.as_ref()
    }

    pub(super) fn drag_axis(self) -> Option<crate::input::DragAxis> {
        use crate::input::DragAxis;
        let behavior = self.behavior()?;
        behavior.recognizers.drag.or(match behavior.drag_claim {
            DragClaim::None => None,
            DragClaim::Free => Some(DragAxis::Free),
            DragClaim::Horizontal => Some(DragAxis::Horizontal),
        })
    }

    pub(super) fn hidden_from_paint(self) -> bool {
        self.layout_flags()
            .intersects(LayoutFlags::HIDDEN | LayoutFlags::INLINE_HIDDEN | LayoutFlags::LIST_SPARE)
            || self.paint_flags().contains(PaintFlags::CULL_PAINT)
    }

    pub(super) fn hidden_from_semantics(self) -> bool {
        self.hidden_from_paint() || self.behavior().is_some_and(|b| b.semantics_hidden)
    }

    pub(super) fn is_pointer(self) -> bool {
        const POINTER_KINDS: u64 = 0x3f | (0xf << 11) | (0x7 << 18) | (0xf << 24) | (0x3 << 29);
        self.behavior().is_some_and(|b| b.pointer || b.zoom)
            || self
                .behavior()
                .is_some_and(|b| b.event_mask & (POINTER_KINDS | POINTER_KINDS << 32) != 0)
    }

    pub(super) fn has_listener(self, bit: u32) -> bool {
        bit < 64
            && self
                .behavior()
                .is_some_and(|b| b.event_mask & (1u64 << bit) != 0)
    }

    pub(super) fn is_author_grid(self) -> bool {
        self.layout_flags().contains(LayoutFlags::GRID)
    }

    pub(super) fn pushes_opacity(self) -> bool {
        self.alpha().is_some_and(|alpha| alpha != 255)
    }

    pub(super) fn paints_transform(self) -> bool {
        self.transform_geom()
            .is_some_and(|geom| !geom.is_identity())
    }

    pub(super) fn is_row_flex(self) -> bool {
        let style = self.style();
        style.display == Display::Flex
            && matches!(
                style.flex_direction,
                FlexDirection::Row | FlexDirection::RowReverse
            )
    }

    pub(super) fn is_column_flex(self) -> bool {
        let style = self.style();
        style.display == Display::Flex
            && matches!(
                style.flex_direction,
                FlexDirection::Column | FlexDirection::ColumnReverse
            )
    }

    pub(super) fn is_flex_line(self) -> bool {
        self.is_row_flex() || self.is_column_flex()
    }

    /// Debug label. Padding, align, and sized are views, so the name follows
    /// the computed flex direction rather than the constructor that made them.
    pub(super) fn kind_name(self) -> &'static str {
        match self.kind() {
            Kind::Text => "text",
            Kind::Image => "image",
            Kind::Scroll => "scroll",
            Kind::Stack if self.paint_flags().contains(PaintFlags::CLIP) => "clip",
            Kind::Stack if self.paint_flags().contains(PaintFlags::TRANSFORM) => "transform",
            Kind::Stack if self.alpha().is_some() => "opacity",
            Kind::Stack => "stack",
            Kind::View if self.is_author_grid() => "grid",
            Kind::View if self.is_pointer() => "pointer",
            Kind::View if self.is_row_flex() => "row",
            Kind::View if self.is_column_flex() => "column",
            Kind::View => "view",
        }
    }

    payload_accessors!('a, text, Text, TextPayload);
    payload_accessors!('a, image, Image, ImagePayload);
    payload_accessors!('a, scroll_geom, Scroll, ScrollGeom);

    pub(super) fn composites(self) -> bool {
        if self.is_scroll() || self.paints_transform() || self.pushes_opacity() {
            return true;
        }
        if self.paint_flags().contains(PaintFlags::CLIP) {
            return false;
        }
        self.paints_effect()
    }

    pub(super) fn paints_effect(self) -> bool {
        let live = |sigma: f32| sigma.is_finite() && sigma > 0.0;
        live(self.blur())
            || live(self.backdrop())
            || self.backdrop_material().is_some()
            || self.color_filter().is_some()
            || !self.drop_shadows().is_empty()
            || self.clip_shape().is_some()
            || !self.mask_images().is_empty()
            || self.blend() != crate::scene::BlendMode::SrcOver
    }

    pub(super) fn renders_layers(self, subtree: bool) -> bool {
        if self.alpha() == Some(0) {
            return false;
        }
        self.paints_effect()
            || self.composites()
            || (self.paint_flags().contains(PaintFlags::CLIP) && subtree)
    }

    pub(super) fn caches_picture(self) -> bool {
        self.kind() == Kind::Scroll
    }

    pub(super) fn accepts_press(self) -> bool {
        self.is_pointer()
            || self.is_focusable()
            || self.recognizers() != crate::input::RecognizerSet::default()
            || self
                .text()
                .is_some_and(|text| text.editor.is_some() || !text.links.is_empty())
    }

    pub(super) fn is_focusable(self) -> bool {
        self.behavior().is_some_and(|b| b.focusable)
    }

    pub(super) fn fill(self) -> Option<[u8; 4]> {
        self.paint_props().and_then(|paint| paint.fill)
    }

    pub(super) fn corners(self) -> Option<crate::scene::CornerShape> {
        let paint = self.paint_props()?;
        (paint.corner_radii.is_some() || paint.corner_curve != 2.0).then(|| {
            crate::scene::CornerShape {
                radii: paint.corner_radii.unwrap_or([paint.corner_radius; 4]),
                curve: paint.corner_curve,
            }
        })
    }

    pub(super) fn corner_radius(self) -> f32 {
        self.paint_props()
            .map(|paint| paint.corner_radius)
            .unwrap_or(0.0)
    }

    pub(super) fn alpha(self) -> Option<u8> {
        self.paint_props().and_then(|paint| paint.alpha)
    }

    pub(super) fn borders(self) -> crate::scene::EdgeBorders {
        self.paint_props()
            .map(|paint| paint.borders)
            .unwrap_or(crate::scene::EdgeBorders::NONE)
    }

    pub(super) fn has_border(self) -> bool {
        !self.borders().is_empty()
    }

    pub(super) fn gradient(self) -> Option<&'a crate::scene::Gradient> {
        self.paint_props().and_then(|paint| paint.gradient.as_ref())
    }

    pub(super) fn box_shadows(self) -> Arc<[crate::scene::BoxShadow]> {
        self.paint_props()
            .map(|paint| Arc::clone(&paint.box_shadows))
            .unwrap_or_else(|| Arc::from([]))
    }

    pub(super) fn drop_shadows(self) -> Arc<[crate::scene::DropShadow]> {
        self.paint_props()
            .map(|paint| Arc::clone(&paint.drop_shadows))
            .unwrap_or_else(|| Arc::from([]))
    }

    pub(super) fn clip_shape(self) -> Option<&'a style::effects::ClipShape> {
        self.paint_props()?.clip_shape.as_ref()
    }

    pub(super) fn mask_images(self) -> Arc<[crate::scene::Gradient]> {
        self.paint_props()
            .map(|paint| Arc::clone(&paint.mask_images))
            .unwrap_or_else(|| Arc::from([]))
    }

    pub(super) fn shadow(self) -> Option<crate::scene::Shadow> {
        self.paint_props().and_then(|paint| paint.shadow)
    }

    pub(super) fn blur(self) -> f32 {
        self.paint_props().map(|paint| paint.blur).unwrap_or(0.0)
    }

    pub(super) fn backdrop(self) -> f32 {
        self.paint_props()
            .map(|paint| paint.backdrop)
            .unwrap_or(0.0)
    }

    pub(super) fn color_filter(self) -> Option<&'a Arc<crate::scene::ColorMatrix>> {
        self.paint_props()?.color_filter.as_ref()
    }

    pub(super) fn backdrop_material(self) -> Option<&'a Arc<crate::scene::BackdropMaterial>> {
        self.paint_props()?.backdrop_material.as_ref()
    }

    pub(super) fn blend(self) -> crate::scene::BlendMode {
        self.paint_props()
            .map(|paint| paint.blend)
            .unwrap_or(crate::scene::BlendMode::SrcOver)
    }

    pub(super) fn scroll_offset(self) -> (f32, f32) {
        self.scroll_geom()
            .map(|geom| (geom.offset_x, geom.offset_y))
            .unwrap_or((0.0, 0.0))
    }

    /// Offset plus rubber-band. Record and hit testing use this pair.
    pub(super) fn scroll_paint(self) -> (f32, f32) {
        self.scroll_geom()
            .map(|geom| {
                (
                    geom.offset_x + geom.overscroll_x,
                    geom.offset_y + geom.overscroll_y,
                )
            })
            .unwrap_or((0.0, 0.0))
    }

    pub(super) fn overscroll(self) -> (f32, f32) {
        self.scroll_geom()
            .map(|geom| (geom.overscroll_x, geom.overscroll_y))
            .unwrap_or((0.0, 0.0))
    }

    pub(super) fn transform(self) -> TransformGeom {
        self.transform_geom()
            .copied()
            .unwrap_or_else(TransformGeom::identity)
    }
}

pub(super) struct NodeMut<'a> {
    pub(super) arena: &'a mut NodeArena,
    pub(super) idx: SlotIdx,
}

impl NodeMut<'_> {
    #[inline]
    pub(super) fn as_ref(&self) -> NodeRef<'_> {
        NodeRef {
            arena: self.arena,
            idx: self.idx,
        }
    }

    #[inline]
    pub(super) fn geom_mut(&mut self) -> &mut GeomSlot {
        &mut self.arena.geom[self.idx.slot()]
    }

    #[inline]
    pub(super) fn layout_flags_mut(&mut self) -> &mut LayoutFlags {
        &mut self.arena.topo[self.idx.slot()].layout_flags
    }

    #[inline]
    pub(super) fn paint_flags_mut(&mut self) -> &mut PaintFlags {
        &mut self.arena.topo[self.idx.slot()].paint_flags
    }

    #[inline]
    pub(super) fn state_mut(&mut self) -> &mut super::NodeState {
        &mut self.arena.topo[self.idx.slot()].state
    }

    #[inline]
    pub(super) fn set_pointer_events(&mut self, value: style::PointerEvents) {
        self.arena.topo[self.idx.slot()].set_pointer_events(value);
    }

    #[inline]
    pub(super) fn set_z_index(&mut self, value: i32) {
        self.arena.topo[self.idx.slot()].z_index = value;
    }

    #[inline]
    pub(super) fn set_semantics_dirty(&mut self, dirty: bool) {
        self.arena.topo[self.idx.slot()].set_flag(TopoFlags::SEMANTICS_DIRTY, dirty);
    }

    #[inline]
    pub(super) fn set_layout_spec(&mut self, spec: Option<super::LayoutSpec>) {
        if let Some(spec) = spec {
            self.arena.layout_spec.insert(self.idx, spec);
        } else {
            self.arena.layout_spec.remove(&self.idx);
        }
    }

    pub(super) fn write_paint(&mut self, edit: impl FnOnce(&mut PaintProps)) {
        let entry = self
            .arena
            .paint
            .entry(self.idx)
            .or_insert_with(|| Box::new(PaintProps::default()));
        edit(entry);
        if entry.is_plain() {
            self.arena.paint.remove(&self.idx);
        }
    }

    pub(super) fn behavior_mut(&mut self) -> &mut BehaviorData {
        self.arena.behavior.entry(self.idx).or_default()
    }

    pub(super) fn set_focusable_flag(&mut self, focusable: bool) {
        if focusable || self.arena.behavior.contains_key(&self.idx) {
            self.behavior_mut().focusable = focusable;
        }
    }

    pub(super) fn set_transform(&mut self, geom: Option<TransformGeom>) {
        if let Some(geom) = geom {
            self.arena.transform.insert(self.idx, geom);
        } else {
            self.arena.transform.remove(&self.idx);
        }
    }

    pub(super) fn ensure_transform(
        &mut self,
        init: impl FnOnce() -> TransformGeom,
    ) -> &mut TransformGeom {
        self.arena.transform.entry(self.idx).or_insert_with(init)
    }

    pub(super) fn transform_mut(&mut self) -> Option<&mut TransformGeom> {
        self.arena.transform.get_mut(&self.idx)
    }

    pub(super) fn replace_canvas(
        &mut self,
        next: Option<crate::scene::CanvasList>,
    ) -> Option<crate::scene::CanvasList> {
        let slot = &mut self.arena.contents[self.idx.slot()];
        let content = match slot {
            Content::External(external) => &mut external.fallback,
            content => content,
        };
        let old = std::mem::replace(content, Content::Container);
        let (base, previous) = match old {
            Content::Canvas(canvas) => (canvas.underlying, Some(canvas.list)),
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
            Some(list) => Content::Canvas(Box::new(CanvasContent {
                list,
                underlying: base,
            })),
            None => base.map_or(Content::Container, |content| *content),
        };
        previous
    }

    pub(super) fn set_external(&mut self, spec: Option<super::platform_view::PlatformViewSpec>) {
        let slot = &mut self.arena.contents[self.idx.slot()];
        let old = std::mem::replace(slot, Content::Container);
        let fallback = match old {
            Content::External(view) => view.fallback,
            other => other,
        };
        *slot = match spec {
            Some(spec) => Content::External(Box::new(ExternalContent { spec, fallback })),
            None => fallback,
        };
    }

    payload_mut_accessors!(text_mut, Text, TextPayload);
    payload_mut_accessors!(image_mut, Image, ImagePayload);
    payload_mut_accessors!(scroll_mut, Scroll, ScrollGeom);
}

impl<'a> NodeMut<'a> {
    pub(super) fn into_scroll_mut(self) -> Option<&'a mut ScrollGeom> {
        self.arena.contents[self.idx.slot()].scroll_mut()
    }
}
