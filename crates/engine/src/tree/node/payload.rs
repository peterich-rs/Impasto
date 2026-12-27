use std::cell::Cell;
use std::sync::Arc;

use super::geom::ScrollGeom;
use crate::scene::TextStyle;

/// Layout identity. Row, column, padding, and the other old tags are presets
/// of [`Kind::View`]. Clip, opacity, and transform are a [`Kind::Stack`] plus
/// a [`Role`] flag or a paint field.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::tree) enum Kind {
    View,
    Stack,
    Scroll,
    Text,
    Image,
}

bitflags::bitflags! {
    #[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
    pub(in crate::tree) struct LayoutFlags: u16 {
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
        const CHANGED_TEXT = 1 << 11;
    }
}

bitflags::bitflags! {
    #[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
    pub(in crate::tree) struct PaintFlags: u16 {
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

pub(in crate::tree) struct CanvasContent {
    pub(in crate::tree) list: crate::scene::CanvasList,
    pub(in crate::tree) underlying: Option<Box<Content>>,
}

pub(in crate::tree) struct ExternalContent {
    pub(in crate::tree) spec: crate::tree::platform_view::PlatformViewSpec,
    pub(in crate::tree) fallback: Content,
}
pub(in crate::tree) enum Content {
    External(Box<ExternalContent>),
    Container,
    Scroll(Box<ScrollGeom>),
    Canvas(Box<CanvasContent>),
    Text(Box<TextPayload>),
    Image(Box<ImagePayload>),
}

pub(in crate::tree) struct TextPayload {
    pub(in crate::tree) utf8: Arc<str>,
    pub(in crate::tree) paragraph: bool,
    pub(in crate::tree) input_value_set: bool,
    placeholder: Arc<str>,
    pub(in crate::tree) secure: bool,
    masked: Arc<str>,
    pub(in crate::tree) font_size: f32,
    pub(in crate::tree) color: [u8; 4],
    pub(in crate::tree) shadow: Option<crate::scene::TextShadow>,
    /// Paragraph constraint passed to [`crate::text::Shaper::metrics`] for this layout.
    pub(in crate::tree) max_width: Cell<f32>,
    pub(in crate::tree) style: Arc<TextStyle>,
    /// Empty means one run with `color` and `style`. Non-empty runs concatenate to `utf8`.
    pub(in crate::tree) spans: Arc<[crate::scene::TextSpan]>,
    pub(in crate::tree) inline_anchors: Arc<[crate::tree::InlineAnchor]>,
    /// UTF-16 ranges. A click whose caret falls in one emits `ActivateLink`.
    pub(in crate::tree) links: Arc<[crate::tree::TextLink]>,
    /// Present while the node is being edited. The tree does not keep a second map.
    pub(in crate::tree) editor: Option<crate::text::TextEditor>,
    /// Line boxes for the current metrics key. Color changes leave this in place.
    pub(in crate::tree) metrics: Option<Arc<crate::text::ParagraphMetrics>>,
    /// Last geometry key measured for this node. Color is not part of the key.
    pub(in crate::tree) cached: Option<crate::text::MetricsKey>,
    /// Foreground the frozen glyphs were last recorded with. A change repaints
    /// without a new shape.
    pub(in crate::tree) painted: Option<PaintedForeground>,
}

/// The brushes a text node's current command carries.
#[derive(Clone, Debug, PartialEq)]
pub(in crate::tree) struct PaintedForeground {
    pub(in crate::tree) color: [u8; 4],
    pub(in crate::tree) span_paints: Arc<[crate::scene::SpanPaint]>,
}

impl TextPayload {
    pub(in crate::tree) fn display_text(&self) -> &Arc<str> {
        if self.utf8.is_empty() {
            &self.placeholder
        } else if self.secure {
            &self.masked
        } else {
            &self.utf8
        }
    }

    pub(in crate::tree) fn update_mask(&mut self) {
        if self.secure {
            let len = crate::text::grapheme_count(&self.utf8) as usize;
            self.masked = Arc::from("•".repeat(len));
        }
    }

    pub(in crate::tree) fn set_input_presentation(
        &mut self,
        placeholder: Arc<str>,
        secure: bool,
    ) -> bool {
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

    pub(in crate::tree) fn new(utf8: impl Into<Arc<str>>, font_size: f32, color: [u8; 4]) -> Self {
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

    pub(in crate::tree) fn style_mut(&mut self) -> &mut TextStyle {
        Arc::make_mut(&mut self.style)
    }
}

pub(in crate::tree) struct ImagePayload {
    pub(in crate::tree) source: Arc<str>,
    pub(in crate::tree) width: f32,
    pub(in crate::tree) height: f32,
    pub(in crate::tree) mode: crate::scene::ContentMode,
    /// Missing required images fail the frame. The three-argument constructor is optional.
    pub(in crate::tree) required: bool,
}

/// Clip-path property with pre-parsed SVG geometry shared by hit testing and layer recording.
#[derive(Clone)]
pub(in crate::tree) struct CompiledClipPath {
    pub(in crate::tree) shape: crate::style::effects::ClipShape,
    /// Pre-parsed once on style/prop write; shared by both `hit/math.rs` and `record/layers.rs`.
    pub(in crate::tree) parsed_svg: Option<Arc<crate::canvas::Path2D>>,
}

impl CompiledClipPath {
    pub(in crate::tree) fn new(shape: crate::style::effects::ClipShape) -> Self {
        let parsed_svg = match &shape {
            crate::style::effects::ClipShape::Path { data, .. } => {
                Some(Arc::new(crate::canvas::Path2D::from_svg(data)))
            }
            _ => None,
        };
        Self { shape, parsed_svg }
    }
}

impl PartialEq for CompiledClipPath {
    fn eq(&self, other: &Self) -> bool {
        self.shape == other.shape
    }
}

impl std::fmt::Debug for CompiledClipPath {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CompiledClipPath")
            .field("shape", &self.shape)
            .field("parsed_svg", &self.parsed_svg.is_some())
            .finish()
    }
}

/// Absent when the node has no fill, stroke, shadow, blur, radius, alpha, or blend.
#[derive(Clone, Debug, PartialEq)]
pub(in crate::tree) struct PaintProps {
    pub(in crate::tree) fill: Option<[u8; 4]>,
    pub(in crate::tree) tint: Option<[u8; 4]>,
    pub(in crate::tree) corner_radius: f32,
    pub(in crate::tree) corner_radii: Option<[f32; 4]>,
    pub(in crate::tree) corner_curve: f32,
    pub(in crate::tree) borders: crate::scene::EdgeBorders,
    pub(in crate::tree) outline_width: f32,
    pub(in crate::tree) outline_color: [u8; 4],
    pub(in crate::tree) outline_style: crate::scene::StrokeLineStyle,
    pub(in crate::tree) outline_offset: f32,
    pub(in crate::tree) gradient: Option<crate::scene::Gradient>,
    pub(in crate::tree) shadow: Option<crate::scene::Shadow>,
    pub(in crate::tree) box_shadows: Arc<[crate::scene::BoxShadow]>,
    pub(in crate::tree) drop_shadows: Arc<[crate::scene::DropShadow]>,
    pub(in crate::tree) clip_shape: Option<CompiledClipPath>,
    pub(in crate::tree) mask_images: Arc<[crate::scene::Gradient]>,
    pub(in crate::tree) blur: f32,
    pub(in crate::tree) backdrop: f32,
    pub(in crate::tree) backdrop_material: Option<Arc<crate::scene::BackdropMaterial>>,
    pub(in crate::tree) color_filter: Option<Arc<crate::scene::ColorMatrix>>,
    pub(in crate::tree) blend: crate::scene::BlendMode,
    pub(in crate::tree) alpha: Option<u8>,
}

impl PaintProps {
    pub(in crate::tree) fn is_plain(&self) -> bool {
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

impl Content {
    pub(in crate::tree) fn base(&self) -> &Self {
        match self {
            Self::External(external) => external.fallback.base(),
            Self::Canvas(canvas) => canvas.underlying.as_deref().unwrap_or(self),
            content => content,
        }
    }

    pub(in crate::tree) fn text(&self) -> Option<&TextPayload> {
        match self.base() {
            Self::Text(value) => Some(value),
            _ => None,
        }
    }

    pub(in crate::tree) fn text_mut(&mut self) -> Option<&mut TextPayload> {
        match self {
            Self::Text(value) => Some(value),
            Self::External(external) => external.fallback.text_mut(),
            Self::Canvas(canvas) => canvas.underlying.as_deref_mut()?.text_mut(),
            _ => None,
        }
    }

    pub(in crate::tree) fn scroll_mut(&mut self) -> Option<&mut ScrollGeom> {
        match self {
            Self::Scroll(value) => Some(value),
            Self::External(external) => external.fallback.scroll_mut(),
            Self::Canvas(canvas) => canvas.underlying.as_deref_mut()?.scroll_mut(),
            _ => None,
        }
    }

    pub(in crate::tree) fn image_mut(&mut self) -> Option<&mut ImagePayload> {
        match self {
            Self::Image(value) => Some(value),
            Self::External(external) => external.fallback.image_mut(),
            Self::Canvas(canvas) => canvas.underlying.as_deref_mut()?.image_mut(),
            _ => None,
        }
    }

    pub(in crate::tree) fn image(&self) -> Option<&ImagePayload> {
        match self.base() {
            Self::Image(value) => Some(value),
            _ => None,
        }
    }

    pub(in crate::tree) fn external(
        &self,
    ) -> Option<&crate::tree::platform_view::PlatformViewSpec> {
        if let Self::External(view) = self {
            Some(&view.spec)
        } else {
            None
        }
    }
}
