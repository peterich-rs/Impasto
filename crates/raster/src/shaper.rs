//! Parley-backed [`Shaper`] for the UI queue.
//!
//! One instance lives on the UI thread. It shapes with Parley, freezes the
//! glyphs into [`engine::scene::ShapedParagraph`], and keeps a two-level
//! cache: the shaping result (independent of width and color) and the
//! broken, frozen result (per width). A color change reuses both.
//!
//! Impasto's truncation rules (`max_lines`, a custom ellipsis, and no soft
//! wrap) are applied here rather than by Parley: the shaper decides which
//! source prefix stays visible, then shapes that prefix with the same span
//! styles. Line boxes, carets, and glyphs all come from the visible layout.

use std::cell::OnceCell;
use std::hash::BuildHasher;
use std::sync::{Arc, Mutex, PoisonError};

use engine::scene::{TextAlign, TextOverflow, TextStyle};
use engine::text::{
    Affinity, CanvasMetrics, CanvasTextLayout, Caret, InlineAlign, InlineBoxKey, MetricsKey,
    ParagraphMetrics, Shaper, SpanMetrics, TextSize,
};
use parley::style::{FontFamily, FontFamilyName, FontStyle, FontWeight, GenericFamily};
use parley::{
    Alignment, AlignmentOptions, BaseDirection, FontContext, Layout, LayoutContext, LineHeight,
    StyleProperty, TextWrapMode,
};

use rustc_hash::{FxBuildHasher, FxHashMap};

use crate::cache::BudgetCache;
use crate::fonts::{FontLibrary, ShapeStats};
use crate::text_index::Utf8ToUtf16;

mod fast_ascii;
mod freeze;

use fast_ascii::{AsciiFaceCache, AsciiParagraph, FaceKey};
use freeze::{freeze_paragraph, read_lines, size_of};

/// Brush: the logical span whose paint colors a run. `None` is the default.
type SpanBrush = Option<u32>;

const SHAPE_CAP: usize = 2048;
const SHAPE_BYTES: usize = 12 * 1024 * 1024;
const FROZEN_BYTES: usize = 16 * 1024 * 1024;
const ASCII_FROZEN_BYTES: usize = 2 * 1024 * 1024;
const CANVAS_BYTES: usize = 2 * 1024 * 1024;
const MAX_CACHEABLE_TEXT: usize = 4096;
const CANVAS_SHAPE_CAP: usize = 1024;
const CANVAS_SHAPE_MAX_BYTES: usize = 256;

#[derive(PartialEq, Eq, Hash)]
struct CanvasShapeKey {
    text: Box<str>,
    revision: u64,
    style: TextStyle,
    size: u32,
}

/// Geometry a shaping cache entry depends on. Width and color are excluded.
#[derive(Clone, PartialEq, Eq, Hash)]
struct ShapeId {
    revision: u64,
    text: Arc<str>,
    style: Arc<TextStyle>,
    spans: Arc<[SpanMetrics]>,
    font_size: u32,
    inline_boxes: Arc<[InlineBoxKey]>,
}

/// Width-independent shaping and the most recent line break.
struct ShapedText {
    layout: Layout<SpanBrush>,
    broken: Option<BrokenText>,
    intrinsic_width: Option<f32>,
}

struct BrokenText {
    width: u32,
    truncated: Option<TruncatedText>,
    map: OnceCell<Utf8ToUtf16>,
}

struct TruncatedText {
    layout: Option<Layout<SpanBrush>>,
    visible: Arc<str>,
    spans: Arc<[SpanMetrics]>,
    source_end: usize,
}

struct VisibleText<'a> {
    layout: &'a Layout<SpanBrush>,
    visible: &'a str,
    spans: &'a [SpanMetrics],
    source_end: usize,
    map: &'a OnceCell<Utf8ToUtf16>,
}

impl VisibleText<'_> {
    fn source_map(&self) -> (&Utf8ToUtf16, u32) {
        let map = self.map.get_or_init(|| Utf8ToUtf16::new(self.visible));
        (map, map.unit_at(self.source_end))
    }
}

impl ShapedText {
    fn intrinsic_width(shaped: &Mutex<Self>, text: &str) -> f32 {
        let mut shaped = shaped.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(width) = shaped.intrinsic_width {
            return width;
        }
        let width = if text
            .chars()
            .any(|ch| matches!(ch as u32, 0x0590..=0x08ff | 0xfb1d..=0xfeff))
        {
            // Parley's intrinsic-width calculation does not handle mixed bidi runs.
            shaped.layout.break_all_lines(Some(0.0));
            shaped.broken = None;
            shaped.layout.width()
        } else {
            shaped.layout.calculate_content_widths().min
        };
        shaped.intrinsic_width = Some(width);
        width
    }
}

#[derive(PartialEq, Eq, Hash)]
struct MarkKey {
    revision: u64,
    style: Arc<TextStyle>,
    font_size: u32,
}

#[derive(PartialEq, Eq, Hash)]
struct FrozenKey {
    shape: ShapeId,
    width: u32,
}

struct FrozenAscii {
    revision: u64,
    text: Arc<str>,
    style: Arc<TextStyle>,
    font_size: u32,
    width: u32,
    metrics: Arc<ParagraphMetrics>,
}

impl FrozenAscii {
    fn matches(&self, revision: u64, key: &MetricsKey) -> bool {
        self.revision == revision
            && self.width == key.max_width
            && self.font_size == key.font_size
            && (Arc::ptr_eq(&self.style, &key.style) || self.style == key.style)
            && (Arc::ptr_eq(&self.text, &key.text) || self.text == key.text)
    }
}

fn style_bytes(style: &TextStyle) -> usize {
    style
        .family
        .as_ref()
        .map_or(0, String::capacity)
        .saturating_add(style.ellipsis.as_ref().map_or(0, String::capacity))
}

fn estimate_shape_bytes(text: &str, style: &TextStyle, spans: &[SpanMetrics]) -> usize {
    // Parley layouts also retain runs, clusters and font handles.
    512usize
        .saturating_add(text.len().saturating_mul(96))
        .saturating_add(spans.len().saturating_mul(192))
        .saturating_add(style_bytes(style))
}

/// Parley shaper owned by the UI queue.
pub struct ParleyShaper {
    library: FontLibrary,
    layout: LayoutContext<SpanBrush>,
    fonts: FontContext,
    shapes: BudgetCache<ShapeId, Arc<Mutex<ShapedText>>>,
    frozen_shapes: BudgetCache<FrozenKey, Arc<ParagraphMetrics>>,
    frozen_ascii: BudgetCache<u64, FrozenAscii>,
    mark_widths: FxHashMap<MarkKey, f32>,
    ascii_faces: FxHashMap<FaceKey, Option<Arc<AsciiFaceCache>>>,
    last_ascii_face: Option<(FaceKey, Option<Arc<AsciiFaceCache>>)>,
    #[cfg(test)]
    force_parley: bool,
    canvas_shapes: BudgetCache<CanvasShapeKey, CanvasTextLayout>,
    stats: ShapeStats,
}

impl std::fmt::Debug for ParleyShaper {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("ParleyShaper")
            .field("shapes", &self.shapes.len())
            .finish_non_exhaustive()
    }
}

impl ParleyShaper {
    pub fn new(library: FontLibrary) -> Self {
        Self {
            library,
            layout: LayoutContext::new(),
            fonts: FontContext::new(),
            shapes: BudgetCache::new(SHAPE_CAP, SHAPE_BYTES),
            frozen_shapes: BudgetCache::new(SHAPE_CAP, FROZEN_BYTES),
            frozen_ascii: BudgetCache::new(SHAPE_CAP, ASCII_FROZEN_BYTES),
            mark_widths: FxHashMap::default(),
            ascii_faces: FxHashMap::default(),
            last_ascii_face: None,
            #[cfg(test)]
            force_parley: false,
            canvas_shapes: BudgetCache::new(CANVAS_SHAPE_CAP, CANVAS_BYTES),
            stats: ShapeStats::default(),
        }
    }

    /// The library this shaper resolves faces through. Share it with the
    /// raster so a frozen run's face ID finds its bytes on that queue.
    pub fn library(&self) -> FontLibrary {
        self.library.clone()
    }

    /// Counters since the last take.
    pub fn take_shape_stats(&mut self) -> ShapeStats {
        std::mem::take(&mut self.stats)
    }

    /// Releases cached layouts after a host memory-pressure notification.
    pub fn trim(&mut self) {
        self.shapes.clear();
        self.frozen_shapes.clear();
        self.frozen_ascii.clear();
        self.canvas_shapes.clear();
        self.mark_widths.clear();
        self.ascii_faces.clear();
        self.last_ascii_face = None;
    }

    /// Registers a face under `family`. Returns `false` when the bytes are
    /// not a font. A changed mapping clears every cached layout.
    pub fn register_shared(&mut self, family: &str, bytes: Arc<[u8]>) -> bool {
        match self.library.register(&mut self.fonts, bytes, family) {
            Ok(_) => {
                self.mark_widths.clear();
                self.ascii_faces.clear();
                self.last_ascii_face = None;
                let invalidated = self.shapes.clear()
                    + self.frozen_shapes.clear()
                    + self.frozen_ascii.clear()
                    + self.canvas_shapes.clear();
                self.stats.registration_invalidated = self
                    .stats
                    .registration_invalidated
                    .saturating_add(u32::try_from(invalidated).unwrap_or(u32::MAX));
                true
            }
            Err(status) => {
                tracing::warn!(target: "impasto::text", %family, %status, "font registration failed");
                false
            }
        }
    }

    pub fn register(&mut self, family: &str, bytes: &[u8]) -> bool {
        self.register_shared(family, Arc::from(bytes))
    }

    fn ascii_face(&mut self, key: &MetricsKey) -> Option<Arc<AsciiFaceCache>> {
        #[cfg(test)]
        if self.force_parley {
            return None;
        }
        if !fast_ascii::eligible(key) {
            return None;
        }
        let revision = self.library.revision();
        if let Some((last, face)) = &self.last_ascii_face
            && last.matches(revision, key)
        {
            return face.clone();
        }
        let face_key = FaceKey::new(revision, key);
        let face = if let Some(face) = self.ascii_faces.get(&face_key) {
            face.clone()
        } else {
            let face = self.calibrate_ascii_face(key);
            if self.ascii_faces.len() == 64 {
                self.ascii_faces.clear();
            }
            self.ascii_faces
                .insert(FaceKey::new(revision, key), face.clone());
            face
        };
        self.last_ascii_face = Some((face_key, face.clone()));
        face
    }

    fn calibrate_ascii_face(&mut self, key: &MetricsKey) -> Option<Arc<AsciiFaceCache>> {
        let family = key.style.family.as_deref().unwrap_or("Sans").trim();
        let family = if family.is_empty() { "Sans" } else { family };
        let mut parsed = FontFamilyName::parse_css_list(family);
        if !matches!(parsed.next(), Some(Ok(FontFamilyName::Named(name))) if name == family)
            || parsed.next().is_some()
        {
            return None;
        }
        let candidate = {
            let mut query = self.fonts.collection.query(&mut self.fonts.source_cache);
            query.set_families([fontique::QueryFamily::Named(family)]);
            query.set_attributes(fontique::Attributes {
                weight: font_weight(&key.style),
                style: font_style(&key.style),
                ..fontique::Attributes::default()
            });
            query.first_available_font()?
        };
        let data = parley::FontData {
            data: candidate.blob,
            index: candidate.index,
        };
        if !self.library.is_registered_face(&data, family) {
            return None;
        }
        let face = AsciiFaceCache::new(
            &data,
            self.library.resolve(&data),
            candidate.synthesis,
            f32::from_bits(key.font_size),
            |size| {
                let style = TextStyle {
                    family: key.style.family.clone(),
                    weight: key.style.weight,
                    slant: key.style.slant,
                    ..TextStyle::default()
                };
                let mut probe = self.shape(fast_ascii::CALIBRATION_TEXT, &style, &[], &[], size);
                probe.break_all_lines(None);
                probe
            },
        )?;
        self.stats.note_shape(false);
        Some(face)
    }

    fn ascii_metrics(&mut self, key: &MetricsKey) -> Option<Arc<ParagraphMetrics>> {
        let revision = self.library.revision();
        let face = self.ascii_face(key)?;
        let hash = FxBuildHasher.hash_one((
            revision,
            &key.text,
            &key.style,
            key.font_size,
            key.max_width,
        ));
        if let Some(entry) = self.frozen_ascii.get(&hash)
            && entry.matches(revision, key)
        {
            self.stats.note_shape(true);
            self.stats.note_freeze(true);
            self.stats.note_ascii_fast();
            return Some(Arc::clone(&entry.metrics));
        }
        let metrics = AsciiParagraph::new(key, &face)?.metrics();
        self.note_text_size(key.text.len());
        self.stats.note_shape(true);
        self.stats.note_freeze(false);
        self.stats.note_ascii_fast();
        let bytes = 512usize
            .saturating_add(key.text.len().saturating_mul(16))
            .saturating_add(metrics.lines.len().saturating_mul(192))
            .saturating_add(style_bytes(&key.style));
        let evicted = self.frozen_ascii.insert(
            hash,
            FrozenAscii {
                revision,
                text: Arc::clone(&key.text),
                style: Arc::clone(&key.style),
                font_size: key.font_size,
                width: key.max_width,
                metrics: Arc::clone(&metrics),
            },
            bytes,
        );
        self.stats.evicted = self.stats.evicted.saturating_add(evicted);
        Some(metrics)
    }

    /// Retrieves or builds the width-independent layout.
    fn shaped(&mut self, id: &ShapeId) -> (Arc<Mutex<ShapedText>>, bool) {
        if let Some(shaped) = self.shapes.get(id) {
            return (Arc::clone(shaped), true);
        }
        self.note_text_size(id.text.len());
        let font_size = f32::from_bits(id.font_size);
        let mut layout = self.shape(&id.text, &id.style, &id.spans, &id.inline_boxes, font_size);
        set_alignment(&mut layout, &id.style);
        let shaped = Arc::new(Mutex::new(ShapedText {
            layout,
            broken: None,
            intrinsic_width: None,
        }));
        if id.text.len() <= MAX_CACHEABLE_TEXT {
            let evicted = self.shapes.insert(
                id.clone(),
                Arc::clone(&shaped),
                estimate_shape_bytes(&id.text, &id.style, &id.spans),
            );
            self.stats.evicted = self.stats.evicted.saturating_add(evicted);
        }
        (shaped, false)
    }

    fn note_text_size(&mut self, bytes: usize) {
        let bucket = match bytes {
            0..=64 => 0,
            65..=256 => 1,
            257..=4096 => 2,
            _ => 3,
        };
        self.stats.size_buckets[bucket] = self.stats.size_buckets[bucket].saturating_add(1);
    }

    /// Shapes without line breaks. Whitespace is preserved so the line
    /// breaker sees the original text.
    fn shape(
        &mut self,
        text: &str,
        style: &TextStyle,
        spans: &[SpanMetrics],
        inline_boxes: &[InlineBoxKey],
        font_size: f32,
    ) -> Layout<SpanBrush> {
        let family = style.family.as_deref().unwrap_or("Sans");
        // Layout units are scene points. The font size is a style property;
        // the raster applies the device pixel ratio when it scales glyphs.
        let mut builder = self
            .layout
            .ranged_builder(&mut self.fonts, text, 1.0, false);
        builder.set_base_direction(if style.direction_rtl {
            BaseDirection::Rtl
        } else {
            BaseDirection::Ltr
        });
        builder.push_default(StyleProperty::FontFamily(font_families(family)));
        builder.push_default(StyleProperty::FontSize(font_size));
        builder.push_default(StyleProperty::FontWeight(font_weight(style)));
        builder.push_default(StyleProperty::FontStyle(font_style(style)));
        builder.push_default(StyleProperty::LineHeight(
            if style.height.is_finite() && style.height > 0.0 {
                LineHeight::FontSizeRelative(style.height)
            } else {
                LineHeight::MetricsRelative(1.0)
            },
        ));
        builder.push_default(StyleProperty::Underline(style.underline));
        builder.push_default(StyleProperty::Strikethrough(style.line_through));
        builder.push_default(StyleProperty::TextWrapMode(if style.soft_wrap {
            TextWrapMode::Wrap
        } else {
            TextWrapMode::NoWrap
        }));
        builder.push_default(StyleProperty::Brush(SpanBrush::None));
        for (index, span) in spans.iter().enumerate() {
            let start = span_start(spans, index);
            let range = start..start + span.utf8.len();
            if !span.family.is_empty() {
                builder.push(
                    StyleProperty::FontFamily(font_families(&span.family)),
                    range.clone(),
                );
            }
            builder.push(
                StyleProperty::FontWeight(FontWeight::new(f32::from(span.weight))),
                range.clone(),
            );
            builder.push(StyleProperty::Underline(span.underline), range.clone());
            builder.push(
                StyleProperty::Strikethrough(span.line_through),
                range.clone(),
            );
            builder.push(StyleProperty::Brush(u32::try_from(index).ok()), range);
        }
        let mut last_index = None;
        for item in inline_boxes {
            if last_index.is_some_and(|last| last >= item.byte_index)
                || !text
                    .get(item.byte_index..)
                    .is_some_and(|tail| tail.starts_with('\u{fffc}'))
            {
                continue;
            }
            let width = f32::from_bits(item.width_bits);
            let height = f32::from_bits(item.height_bits);
            let baseline = item.baseline_bits.map(f32::from_bits);
            if !width.is_finite()
                || !height.is_finite()
                || width < 0.0
                || height < 0.0
                || baseline.is_some_and(|value| !value.is_finite())
            {
                continue;
            }
            last_index = Some(item.byte_index);
            builder.push_inline_box(parley::InlineBox {
                id: item.id,
                index: item.byte_index,
                kind: parley::InlineBoxKind::InFlow,
                width,
                height,
                baseline,
                vertical_align: match item.align {
                    InlineAlign::Baseline => parley::VerticalAlign::BASELINE,
                    InlineAlign::Middle => parley::VerticalAlign::MIDDLE,
                    InlineAlign::Top => parley::VerticalAlign::TOP,
                    InlineAlign::Bottom => parley::VerticalAlign::BOTTOM,
                    InlineAlign::TextTop => parley::VerticalAlign::TEXT_TOP,
                    InlineAlign::TextBottom => parley::VerticalAlign::TEXT_BOTTOM,
                },
            });
        }
        builder.build(text)
    }

    fn with_broken<R>(
        &mut self,
        key: &MetricsKey,
        shaped: &Mutex<ShapedText>,
        read: impl FnOnce(VisibleText<'_>) -> R,
    ) -> R {
        let mut shaped = shaped.lock().unwrap_or_else(PoisonError::into_inner);
        let ShapedText { layout, broken, .. } = &mut *shaped;
        let broken = match broken {
            Some(broken) if broken.width == key.max_width => broken,
            slot => slot.insert(self.break_text(layout, key)),
        };
        let map = &broken.map;
        let visible = match &broken.truncated {
            Some(narrowed) => VisibleText {
                layout: narrowed.layout.as_ref().unwrap_or(layout),
                visible: &narrowed.visible,
                spans: &narrowed.spans,
                source_end: narrowed.source_end,
                map,
            },
            None => VisibleText {
                layout,
                visible: &key.text,
                spans: &key.spans,
                source_end: key.text.len(),
                map,
            },
        };
        read(visible)
    }

    fn break_text(&mut self, layout: &mut Layout<SpanBrush>, key: &MetricsKey) -> BrokenText {
        let max_width = f32::from_bits(key.max_width);
        let constraint = width_constraint(max_width);
        layout.break_all_lines(constraint);
        let truncated = visible_prefix(layout, key, max_width, |mark| {
            self.cached_mark_width(key, mark)
        })
        .map(|(visible, spans, source_end)| {
            let visible_layout = if visible == key.text {
                None
            } else {
                let kept = key
                    .inline_boxes
                    .partition_point(|item| item.byte_index < source_end);
                let mut visible_layout = self.shape(
                    &visible,
                    &key.style,
                    &spans,
                    &key.inline_boxes[..kept],
                    f32::from_bits(key.font_size),
                );
                self.stats.built = self.stats.built.saturating_add(1);
                set_alignment(&mut visible_layout, &key.style);
                visible_layout.break_all_lines(constraint);
                Some(visible_layout)
            };
            TruncatedText {
                layout: visible_layout,
                visible,
                spans,
                source_end,
            }
        });
        BrokenText {
            width: key.max_width,
            truncated,
            map: OnceCell::new(),
        }
    }

    fn cached_mark_width(&mut self, key: &MetricsKey, mark: &str) -> f32 {
        let mark_key = MarkKey {
            revision: self.library.revision(),
            style: Arc::clone(&key.style),
            font_size: key.font_size,
        };
        if let Some(width) = self.mark_widths.get(&mark_key) {
            return *width;
        }
        let width = mark_width(
            mark,
            &key.style,
            f32::from_bits(key.font_size),
            &mut self.layout,
            &mut self.fonts,
        );
        if self.mark_widths.len() == 256 {
            self.mark_widths.clear();
        }
        self.mark_widths.insert(mark_key, width);
        width
    }

    /// Lines and frozen glyphs at the requested width.
    fn freeze_slow(
        &mut self,
        key: &MetricsKey,
        shaped: &Mutex<ShapedText>,
    ) -> Arc<ParagraphMetrics> {
        let library = self.library.clone();
        self.with_broken(key, shaped, |visible| {
            let layout = visible.layout;
            let (map, source_end) = visible.source_map();
            let lines = read_lines(layout, visible.visible, map, source_end);
            let glyphs = freeze_paragraph(layout, &library, visible.spans);
            let (size, baseline) = measured_geometry(layout, key);
            let mut metrics = match glyphs {
                Some(glyphs) => ParagraphMetrics::shaped(size, Arc::from(lines), baseline, glyphs),
                None => ParagraphMetrics::with_baseline(size, Arc::from(lines), baseline),
            };
            if !key.inline_boxes.is_empty() {
                metrics.inline_placements = freeze::inline_placements(layout, &key.inline_boxes);
            }
            Arc::new(metrics)
        })
    }

    fn cache_frozen(&mut self, key: FrozenKey, metrics: &Arc<ParagraphMetrics>, bytes: usize) {
        if key.shape.text.len() <= MAX_CACHEABLE_TEXT {
            let evicted = self.frozen_shapes.insert(key, Arc::clone(metrics), bytes);
            self.stats.evicted = self.stats.evicted.saturating_add(evicted);
        }
    }

    /// The broken layout for caret and word queries.
    fn with_layout<R>(
        &mut self,
        key: &MetricsKey,
        read: impl FnOnce(&Layout<SpanBrush>, &Utf8ToUtf16, u32) -> R,
    ) -> Option<R> {
        let (shaped, _) = self.shaped(&shape_id(&self.library, key));
        Some(self.with_broken(key, &shaped, |visible| {
            let (map, source_end) = visible.source_map();
            read(visible.layout, map, source_end)
        }))
    }
}

fn shape_id(library: &FontLibrary, key: &MetricsKey) -> ShapeId {
    ShapeId {
        revision: library.revision(),
        text: Arc::clone(&key.text),
        style: Arc::clone(&key.style),
        spans: Arc::clone(&key.spans),
        font_size: key.font_size,
        inline_boxes: Arc::clone(&key.inline_boxes),
    }
}

fn font_weight(style: &TextStyle) -> FontWeight {
    FontWeight::new(f32::from(style.weight))
}

fn font_style(style: &TextStyle) -> FontStyle {
    match style.slant {
        engine::scene::FontSlant::Normal => FontStyle::Normal,
        engine::scene::FontSlant::Italic => FontStyle::Italic,
    }
}

/// Byte offset where span `index` starts in the concatenated text.
fn span_start(spans: &[SpanMetrics], index: usize) -> usize {
    spans[..index].iter().map(|span| span.utf8.len()).sum()
}

fn measured_geometry(layout: &Layout<SpanBrush>, key: &MetricsKey) -> (TextSize, f32) {
    let max_width = f32::from_bits(key.max_width);
    let size = size_of(
        layout.width(),
        layout.height(),
        layout.len(),
        max_width,
        &key.style,
    );
    (size, layout.first_baseline().unwrap_or(0.0))
}

fn set_alignment(layout: &mut Layout<SpanBrush>, style: &TextStyle) {
    layout.set_alignment(
        physical_alignment(style.align),
        AlignmentOptions {
            align_when_overflowing: true,
            last_line_alignment: None,
        },
    );
}

fn physical_alignment(align: TextAlign) -> Alignment {
    match align {
        TextAlign::Left => Alignment::Left,
        TextAlign::Center => Alignment::Center,
        TextAlign::Right => Alignment::Right,
    }
}

fn font_families(family: &str) -> FontFamily<'_> {
    use std::borrow::Cow;
    static DEFAULT: [FontFamilyName<'static>; 3] = [
        FontFamilyName::Named(Cow::Borrowed("Sans")),
        FontFamilyName::Named(Cow::Borrowed("SansCJK")),
        FontFamilyName::Generic(GenericFamily::SansSerif),
    ];
    let family = family.trim();
    if family.is_empty() || family == "Sans" {
        return FontFamily::List(Cow::Borrowed(&DEFAULT));
    }
    let mut families = FontFamilyName::parse_css_list(family)
        .collect::<Result<Vec<_>, _>>()
        .unwrap_or_else(|_| vec![FontFamilyName::named(family)]);
    families.extend_from_slice(&DEFAULT[1..]);
    FontFamily::List(Cow::Owned(families))
}

fn width_constraint(max_width: f32) -> Option<f32> {
    (max_width.is_finite() && max_width < engine::text::SINGLE_LINE_MAX)
        .then_some(max_width.max(0.0))
}

fn visible_prefix(
    lines: &Layout<SpanBrush>,
    key: &MetricsKey,
    max_width: f32,
    measure_mark: impl FnOnce(&str) -> f32,
) -> Option<(Arc<str>, Arc<[SpanMetrics]>, usize)> {
    let text = &key.text;
    let spans = &key.spans;
    let style = &key.style;
    if style.overflow == TextOverflow::Visible || text.is_empty() {
        return None;
    }
    let limit = style.max_lines.filter(|&max| max > 0).unwrap_or(u32::MAX) as usize;
    let index = limit.min(lines.len()).saturating_sub(1);
    let last = lines.get(index)?;
    let mark = style.ellipsis_str();
    if lines.len() <= limit && (mark.is_none() || last.metrics().advance <= max_width) {
        return None;
    }

    let line_start = last.text_range().start;
    let mut end = last.text_range().end;
    if let Some(mark) = mark {
        let available = max_width - measure_mark(mark);
        let mut advance = last.metrics().advance;
        // Parley supplies clusters in visual order; cut at a source boundary
        // so RTL tails, ligatures and emoji sequences stay intact.
        let mut clusters: Vec<_> = last
            .runs()
            .flat_map(|run| run.visual_clusters())
            .map(|cluster| (cluster.text_range().start, cluster.advance()))
            .collect();
        clusters.extend(
            key.inline_boxes
                .iter()
                .filter(|item| (line_start..end).contains(&item.byte_index))
                .map(|item| (item.byte_index, f32::from_bits(item.width_bits))),
        );
        clusters.sort_unstable_by_key(|&(byte, _)| std::cmp::Reverse(byte));
        for (byte, width) in clusters {
            if advance <= available {
                break;
            }
            advance -= width;
            end = byte.max(line_start);
        }
    }
    Some(narrow(text, spans, end, mark))
}

fn narrow(
    text: &str,
    spans: &[SpanMetrics],
    end: usize,
    mark: Option<&str>,
) -> (Arc<str>, Arc<[SpanMetrics]>, usize) {
    let kept = text.get(..end).unwrap_or(text).trim_end();
    let cut = kept.len();
    let mut out = Vec::new();
    let mut remaining = cut;
    for span in spans {
        if remaining == 0 {
            break;
        }
        let take = remaining.min(span.utf8.len());
        let mut span = span.clone();
        if let Some(prefix) = span.utf8.get(..take) {
            span.utf8 = Arc::from(prefix);
        }
        remaining -= take;
        out.push(span);
    }
    let mut visible = kept.to_owned();
    if let Some(mark) = mark {
        visible.push_str(mark);
        if let Some(last) = out.last_mut() {
            let mut value = last.utf8.to_string();
            value.push_str(mark);
            last.utf8 = Arc::from(value);
        }
    }
    (Arc::from(visible), Arc::from(out), cut)
}

/// Width of the ellipsis mark shaped alone with the paragraph style.
fn mark_width(
    mark: &str,
    style: &TextStyle,
    font_size: f32,
    lcx: &mut LayoutContext<SpanBrush>,
    fcx: &mut FontContext,
) -> f32 {
    let family = style.family.as_deref().unwrap_or("Sans");
    let mut builder = lcx.ranged_builder(fcx, mark, 1.0, false);
    builder.push_default(StyleProperty::FontFamily(font_families(family)));
    builder.push_default(StyleProperty::FontSize(font_size));
    builder.push_default(StyleProperty::FontWeight(FontWeight::new(f32::from(
        style.weight,
    ))));
    builder.push_default(StyleProperty::FontStyle(match style.slant {
        engine::scene::FontSlant::Normal => FontStyle::Normal,
        engine::scene::FontSlant::Italic => FontStyle::Italic,
    }));
    builder.push_default(StyleProperty::Brush(SpanBrush::None));
    let mut layout = builder.build(mark);
    layout.break_all_lines(None);
    layout.width()
}

fn collapsed(key: &MetricsKey) -> bool {
    let width = f32::from_bits(key.max_width);
    key.text.is_empty() || !width.is_finite() || width <= 0.0
}

fn empty_size(style: &TextStyle, font_size: f32) -> TextSize {
    TextSize {
        width: 0.0,
        height: engine::text::resolved_line_height(style, font_size, font_size),
    }
}

fn empty_metrics(style: &TextStyle, font_size: f32) -> ParagraphMetrics {
    ParagraphMetrics::with_baseline(empty_size(style, font_size), Arc::from([]), 0.0)
}

fn empty_caret(font_size: f32, affinity: Affinity) -> Caret {
    Caret {
        unit: 0,
        x: 0.0,
        y: 0.0,
        w: 1.0,
        h: font_size.max(0.0),
        affinity,
    }
}

#[expect(
    clippy::cast_possible_truncation,
    reason = "the bounds originate from Parley f32 layout coordinates"
)]
fn caret_from(bounds: parley::BoundingBox, unit: u32, affinity: Affinity) -> Caret {
    Caret {
        unit,
        x: bounds.x0 as f32,
        y: bounds.y0 as f32,
        w: 1.0,
        h: (bounds.y1 - bounds.y0) as f32,
        affinity,
    }
}

impl Shaper for ParleyShaper {
    fn measure_cache_counts(&self) -> (u32, u32) {
        (self.stats.measure_hit, self.stats.measure_miss)
    }

    fn register_font(&mut self, family: &str, bytes: &[u8]) -> bool {
        ParleyShaper::register(self, family, bytes)
    }

    #[cfg(debug_assertions)]
    fn unregister_dev_font(&mut self, family: &str) {
        self.library.unregister(&mut self.fonts, family);
        self.trim();
    }

    fn register_shared_font(&mut self, family: &str, bytes: Arc<[u8]>) -> bool {
        ParleyShaper::register_shared(self, family, bytes)
    }

    fn metrics(&mut self, key: &MetricsKey) -> Arc<ParagraphMetrics> {
        if collapsed(key) {
            return Arc::new(empty_metrics(&key.style, f32::from_bits(key.font_size)));
        }
        if let Some(metrics) = self.ascii_metrics(key) {
            return metrics;
        }
        let cache_key = FrozenKey {
            shape: shape_id(&self.library, key),
            width: key.max_width,
        };
        if let Some(metrics) = self.frozen_shapes.get(&cache_key) {
            self.stats.note_shape(true);
            self.stats.note_freeze(true);
            return Arc::clone(metrics);
        }
        self.stats.note_freeze(false);
        let (shaped, hit) = self.shaped(&cache_key.shape);
        self.stats.note_shape(hit);
        let metrics = self.freeze_slow(key, &shaped);
        self.cache_frozen(
            cache_key,
            &metrics,
            estimate_shape_bytes(&key.text, &key.style, &key.spans).saturating_mul(2),
        );
        metrics
    }

    fn measure_size(&mut self, key: &MetricsKey) -> (TextSize, f32) {
        if collapsed(key) {
            return (empty_size(&key.style, f32::from_bits(key.font_size)), 0.0);
        }
        if let Some(face) = self.ascii_face(key)
            && let Some(paragraph) = AsciiParagraph::new(key, &face)
        {
            self.stats.note_shape(true);
            self.stats.note_ascii_fast();
            return paragraph.measure();
        }
        let id = shape_id(&self.library, key);
        let (shaped, hit) = self.shaped(&id);
        self.stats.note_shape(hit);
        self.with_broken(key, &shaped, |visible| {
            measured_geometry(visible.layout, key)
        })
    }

    fn intrinsic_width(&mut self, key: &MetricsKey) -> f32 {
        if let Some(face) = self.ascii_face(key)
            && let Some(width) = AsciiParagraph::min_width(key, &face)
        {
            self.stats.note_shape(true);
            self.stats.note_ascii_fast();
            return width;
        }
        let (shaped, hit) = self.shaped(&shape_id(&self.library, key));
        self.stats.note_shape(hit);
        ShapedText::intrinsic_width(&shaped, &key.text)
    }

    fn measure_min_content(&mut self, key: &MetricsKey) -> (f32, TextSize, f32) {
        if !collapsed(key)
            && let Some(face) = self.ascii_face(key)
            && let Some(width) = AsciiParagraph::min_width(key, &face)
            && let Some(paragraph) = AsciiParagraph::new(key, &face)
        {
            self.stats.note_shape(true);
            self.stats.note_ascii_fast();
            let (size, baseline) = paragraph.measure();
            return (width, size, baseline);
        }
        let (shaped, hit) = self.shaped(&shape_id(&self.library, key));
        self.stats.note_shape(hit);
        let width = ShapedText::intrinsic_width(&shaped, &key.text);
        let (size, baseline) = self.with_broken(key, &shaped, |visible| {
            measured_geometry(visible.layout, key)
        });
        (width, size, baseline)
    }

    fn min_content_metrics(&mut self, key: &MetricsKey) -> (f32, Arc<ParagraphMetrics>) {
        let width = self.intrinsic_width(key);
        if !collapsed(key) {
            return (width, self.metrics(key));
        }
        // The existing intrinsic API also reports Parley's font box for empty
        // or collapsed paragraphs. The ordinary paint API can skip that work.
        let (shaped, _) = self.shaped(&shape_id(&self.library, key));
        (width, self.freeze_slow(key, &shaped))
    }

    fn touch(&mut self, _key: &MetricsKey) {}

    fn caret_at_unit(&mut self, key: &MetricsKey, unit: u32, affinity: Affinity) -> Caret {
        let font_size = f32::from_bits(key.font_size);
        if key.text.is_empty() {
            return empty_caret(font_size, affinity);
        }
        self.with_layout(key, |layout, map, source_end| {
            let unit = unit.min(source_end);
            let cursor = parley::Cursor::from_byte_index(
                layout,
                map.byte_at(unit),
                if affinity == Affinity::Upstream {
                    parley::Affinity::Upstream
                } else {
                    parley::Affinity::Downstream
                },
            );
            caret_from(cursor.geometry(layout, 1.0), unit, affinity)
        })
        .unwrap_or_else(|| empty_caret(font_size, affinity))
    }

    fn caret_at_point(&mut self, key: &MetricsKey, x: f32, y: f32) -> Caret {
        let font_size = f32::from_bits(key.font_size);
        if key.text.is_empty() {
            return empty_caret(font_size, Affinity::Downstream);
        }
        self.with_layout(key, |layout, map, source_end| {
            let cursor = parley::Cursor::from_point(layout, x, y);
            let unit = map.unit_at(cursor.index()).min(source_end);
            let affinity = if cursor.affinity() == parley::Affinity::Upstream {
                Affinity::Upstream
            } else {
                Affinity::Downstream
            };
            caret_from(cursor.geometry(layout, 1.0), unit, affinity)
        })
        .unwrap_or_else(|| empty_caret(font_size, Affinity::Downstream))
    }

    fn word_range(&mut self, key: &MetricsKey, unit: u32) -> (u32, u32) {
        if key.text.is_empty() {
            return (0, 0);
        }
        self.with_layout(key, |layout, map, source_end| {
            let unit = unit.min(source_end);
            let cursor = parley::Cursor::from_byte_index(
                layout,
                map.byte_at(unit),
                parley::Affinity::Downstream,
            );
            let Some(cluster) = cursor.downstream_cluster(layout) else {
                return (unit, unit);
            };
            let mut first = cluster;
            let mut last = cluster;
            if !last.is_space_or_nbsp() {
                while !first.is_word_boundary() {
                    let Some(previous) = first.previous_logical() else {
                        break;
                    };
                    first = previous;
                }
                while let Some(next) = last.next_logical() {
                    if next.is_word_boundary() {
                        break;
                    }
                    last = next;
                }
            }
            (
                map.unit_at(first.text_range().start).min(source_end),
                map.unit_at(last.text_range().end).min(source_end),
            )
        })
        .unwrap_or((0, 0))
    }

    #[expect(
        clippy::cast_possible_truncation,
        reason = "Parley returns bounds in f64 around a scene-point f32 layout"
    )]
    fn selection_rects(
        &mut self,
        key: &MetricsKey,
        start: u32,
        end: u32,
    ) -> Vec<engine::tree::Rect> {
        self.with_layout(key, |layout, map, source_end| {
            let anchor = parley::Cursor::from_byte_index(
                layout,
                map.byte_at(start.min(source_end)),
                parley::Affinity::Downstream,
            );
            let focus = parley::Cursor::from_byte_index(
                layout,
                map.byte_at(end.min(source_end)),
                parley::Affinity::Upstream,
            );
            if anchor.index() == focus.index() {
                return Vec::new();
            }
            parley::Selection::new(anchor, focus)
                .geometry(layout)
                .into_iter()
                .map(|(rect, _)| engine::tree::Rect {
                    x: rect.x0 as f32,
                    y: rect.y0 as f32,
                    w: rect.width() as f32,
                    h: rect.height() as f32,
                })
                .collect()
        })
        .unwrap_or_default()
    }

    fn canvas_metrics(
        &mut self,
        text: &str,
        style: &TextStyle,
        font_size: f32,
    ) -> Option<CanvasMetrics> {
        self.shape_canvas(text, style, font_size)
            .map(|layout| layout.metrics)
    }

    fn shape_canvas(
        &mut self,
        text: &str,
        style: &TextStyle,
        font_size: f32,
    ) -> Option<CanvasTextLayout> {
        if !font_size.is_finite() || font_size <= 0.0 {
            return None;
        }
        let key = (text.len() <= CANVAS_SHAPE_MAX_BYTES).then(|| CanvasShapeKey {
            text: text.into(),
            revision: self.library.revision(),
            style: style.clone(),
            size: font_size.to_bits(),
        });
        if let Some(cached) = key.as_ref().and_then(|key| self.canvas_shapes.get(key)) {
            self.stats.note_shape(true);
            self.stats.note_freeze(true);
            return Some(cached.clone());
        }
        self.note_text_size(text.len());
        self.stats.note_shape(false);
        self.stats.note_freeze(false);

        // Canvas text is one unbreakable line. An empty string still reports
        // the font box, measured on a space, and no glyphs.
        let probe = if text.is_empty() { " " } else { text };
        let mut layout = self.shape(probe, style, &[], &[], font_size);
        layout.break_all_lines(None);
        let line = layout.get(0)?;
        let metrics = line.metrics();
        // Parley's baseline is measured from the line top. The font box
        // around the alphabetic baseline is the ascent above and the
        // remainder of the line height below.
        let result = CanvasMetrics {
            width: if text.is_empty() {
                0.0
            } else {
                metrics.advance
            },
            ascent: metrics.baseline,
            descent: metrics.line_height - metrics.baseline,
        };
        let shaped = if text.is_empty() {
            None
        } else {
            freeze_paragraph(&layout, &self.library, &[])
        };
        let result = CanvasTextLayout {
            metrics: result,
            shaped,
        };
        if let Some(key) = key {
            let evicted = self
                .canvas_shapes
                .insert(key, result.clone(), 256 + text.len() * 40);
            self.stats.evicted = self.stats.evicted.saturating_add(evicted);
        }
        Some(result)
    }
}

#[cfg(test)]
mod tests {
    use super::{ParleyShaper, font_families};
    use engine::scene::TextStyle;
    use engine::text::{MetricsKey, Shaper};
    use parley::style::{FontFamily, FontFamilyName, GenericFamily};
    use std::sync::Arc;

    #[test]
    fn css_font_stack_keeps_named_and_generic_fallbacks_in_order() {
        use FontFamilyName::Generic;
        use GenericFamily::{Monospace, SansSerif, UiMonospace};

        let FontFamily::List(families) = font_families("ui-monospace, SFMono-Regular, monospace")
        else {
            panic!("expected the parsed font stack and Impasto defaults");
        };
        assert_eq!(
            families.as_ref(),
            [
                Generic(UiMonospace),
                FontFamilyName::named("SFMono-Regular"),
                Generic(Monospace),
                FontFamilyName::named("SansCJK"),
                Generic(SansSerif),
            ]
        );
    }

    #[test]
    fn css_font_stack_parses_quotes_and_case_insensitive_keywords() {
        use GenericFamily as G;

        let FontFamily::List(families) = font_families(
            r#" "ACME, Inc", 'SF Mono', 'monospace', SANS-SERIF, SERIF, SYSTEM-UI, ui-sans-serif, ui-serif, cursive, fantasy, emoji, math "#,
        ) else {
            panic!("expected the parsed font stack and Impasto defaults");
        };
        let requested = [
            FontFamilyName::named("ACME, Inc"),
            FontFamilyName::named("SF Mono"),
            FontFamilyName::named("monospace"),
            FontFamilyName::Generic(G::SansSerif),
            FontFamilyName::Generic(G::Serif),
            FontFamilyName::Generic(G::SystemUi),
            FontFamilyName::Generic(G::UiSansSerif),
            FontFamilyName::Generic(G::UiSerif),
            FontFamilyName::Generic(G::Cursive),
            FontFamilyName::Generic(G::Fantasy),
            FontFamilyName::Generic(G::Emoji),
            FontFamilyName::Generic(G::Math),
        ];
        assert!(families.starts_with(&requested), "{families:?}");
    }

    #[test]
    fn canvas_text_reuses_frozen_glyphs_and_separates_size_and_direction() {
        let mut shaper = ParleyShaper::new(crate::FontLibrary::new());
        let style = TextStyle::default();
        let first = shaper.shape_canvas("交易", &style, 12.0).unwrap();
        let cached = shaper.shape_canvas("交易", &style, 12.0).unwrap();
        assert_eq!(cached, first);
        let stats = shaper.take_shape_stats();
        assert_eq!(stats.built, 1);
        assert_eq!(stats.paint_hit, 1);

        shaper.shape_canvas("交易", &style, 13.0).unwrap();
        let rtl = TextStyle {
            direction_rtl: true,
            ..style
        };
        shaper.shape_canvas("交易", &rtl, 12.0).unwrap();
        assert_eq!(shaper.take_shape_stats().built, 2);
    }

    #[test]
    fn one_use_labels_evict_cold_entries_and_keep_recent_widths() {
        let mut shaper = ParleyShaper::new(crate::FontLibrary::new());
        assert!(shaper.register("Sans", crate::tests::ROBOTO));
        let narrow = key("Hot label", 14.0, 50.0, TextStyle::default());
        let wide = key("Hot label", 14.0, 150.0, TextStyle::default());
        let first = shaper.metrics(&narrow);
        let second = shaper.metrics(&wide);
        let ligature = key("office", 14.0, 150.0, TextStyle::default());
        let fallback = shaper.metrics(&ligature);
        for index in 0..=super::SHAPE_CAP {
            shaper.metrics(&key(
                &format!("Cold label {index}"),
                14.0,
                150.0,
                TextStyle::default(),
            ));
            assert!(Arc::ptr_eq(&first, &shaper.metrics(&narrow)));
            assert!(Arc::ptr_eq(&second, &shaper.metrics(&wide)));
        }
        assert!(Arc::ptr_eq(&fallback, &shaper.metrics(&ligature)));
        let stats = shaper.take_shape_stats();
        assert!(stats.evicted > 0);
        assert!(stats.paint_hit > stats.paint_miss);
        assert!(stats.size_buckets[0] > 0);
    }

    #[cfg(target_os = "macos")]
    fn macos_font(path: &str) -> Option<Arc<[u8]>> {
        std::fs::read(path).ok().map(Into::into)
    }

    fn key(text: &str, font_size: f32, max_width: f32, style: TextStyle) -> MetricsKey {
        engine::text::metrics_key(Arc::from(text), Arc::new(style), &[], font_size, max_width)
    }

    #[test]
    fn empty_text_keeps_the_font_box_and_italic_measures() {
        let mut shaper = ParleyShaper::new(crate::FontLibrary::new());
        assert!(shaper.register("Sans", crate::tests::ROBOTO));
        let style = TextStyle::default();
        let Some(empty) = shaper.canvas_metrics("", &style, 16.0) else {
            panic!("empty metrics");
        };
        let Some(letter) = shaper.canvas_metrics("M", &style, 16.0) else {
            panic!("letter metrics");
        };
        assert_eq!(empty.width, 0.0);
        assert!(empty.ascent > 0.0);
        assert!(letter.width > 0.0);
        assert!(shaper.canvas_metrics("M", &style, 0.0).is_none());
        assert!(shaper.canvas_metrics("M", &style, f32::NAN).is_none());
        let italic = TextStyle {
            slant: engine::scene::FontSlant::Italic,
            ..TextStyle::default()
        };
        let Some(slanted) = shaper.canvas_metrics("M", &italic, 16.0) else {
            panic!("italic metrics");
        };
        assert!(slanted.width > 0.0);
    }

    #[test]
    fn freezes_glyphs_once_and_reuses_them_for_a_color_change() {
        let mut shaper = ParleyShaper::new(crate::FontLibrary::new());
        assert!(shaper.register("Sans", crate::tests::ROBOTO));
        let first = shaper.metrics(&key("Hi", 16.0, 100.0, TextStyle::default()));
        let shaped = first.shaped.as_ref().expect("glyphs");
        assert!(!shaped.runs.is_empty());
        assert!(shaped.size[0] > 0.0 && shaped.size[1] > 0.0);
        // Every glyph names a face the library can read back.
        for run in &shaped.runs {
            assert!(
                shaper.library().has_face(&run.face),
                "face {} must be in the library",
                run.face.0
            );
        }
        let stats = shaper.take_shape_stats();
        assert!(stats.built >= 1);
        let again = shaper.metrics(&key("Hi", 16.0, 100.0, TextStyle::default()));
        let stats = shaper.take_shape_stats();
        assert_eq!(stats.built, 0, "the same geometry does not shape again");
        assert!(stats.measure_hit >= 1);
        assert!(stats.paint_hit >= 1);
        assert!(Arc::ptr_eq(&first, &again));
    }

    #[test]
    fn wider_width_reflows_without_reshaping() {
        let mut shaper = ParleyShaper::new(crate::FontLibrary::new());
        assert!(shaper.register("Sans", crate::tests::ROBOTO));
        let style = TextStyle::default();
        let narrow = shaper.metrics(&key("Hello World", 16.0, 40.0, style.clone()));
        let wide = shaper.metrics(&key("Hello World", 16.0, 400.0, style));
        assert!(narrow.size.height > wide.size.height, "narrow wraps");
        let stats = shaper.take_shape_stats();
        assert_eq!(stats.built, 1, "shaping is shared across widths");
        assert_eq!(stats.paint_miss, 2);
    }

    #[test]
    #[cfg(target_os = "macos")]
    fn carets_and_words_use_utf16_units() {
        let Some(font) = macos_font("/System/Library/Fonts/Hiragino Sans GB.ttc") else {
            return;
        };
        let mut shaper = ParleyShaper::new(crate::FontLibrary::new());
        assert!(shaper.register_shared("Sans", font));
        let key = key("a中b", 16.0, 400.0, TextStyle::default());
        let caret = shaper.caret_at_unit(&key, 3, engine::text::Affinity::Downstream);
        assert_eq!(caret.unit, 3);
        assert!(caret.x > 0.0 && caret.h > 0.0);
        let point = shaper.caret_at_point(&key, caret.x + 0.01, 2.0);
        assert_eq!(point.unit, 3);
        let (start, end) = shaper.word_range(&key, 1);
        assert!(start <= 1 && end >= 2, "{start}..{end}");
    }

    #[test]
    fn ellipsis_truncates_the_last_line_with_the_mark() {
        let mut shaper = ParleyShaper::new(crate::FontLibrary::new());
        assert!(shaper.register("Sans", crate::tests::ROBOTO));
        let style = TextStyle {
            max_lines: Some(1),
            overflow: engine::scene::TextOverflow::Ellipsis,
            ..TextStyle::default()
        };
        let metrics = shaper.metrics(&key("Hello World", 16.0, 50.0, style));
        assert_eq!(metrics.lines.len(), 1);
        assert!(metrics.size.width <= 50.5, "{:?}", metrics.size);
        let shaped = metrics.shaped.as_ref().expect("glyphs");
        let glyphs: usize = shaped.runs.iter().map(|run| run.glyphs.len()).sum();
        assert!(glyphs < 11, "{glyphs} glyphs");
        assert!(glyphs >= 2, "{glyphs} glyphs");
    }

    #[test]
    #[cfg(target_os = "macos")]
    fn cjk_and_emoji_fall_back_and_stay_in_the_library() {
        let Some(latin) = macos_font("/System/Library/Fonts/Supplemental/Arial.ttf") else {
            return;
        };
        let mut shaper = ParleyShaper::new(crate::FontLibrary::new());
        assert!(shaper.register_shared("Sans", latin));
        let metrics = shaper.metrics(&key("港股 12.4 😀", 16.0, 400.0, TextStyle::default()));
        let shaped = metrics.shaped.as_ref().expect("glyphs");
        assert!(shaped.runs.len() >= 2, "fallback splits runs");
        for run in &shaped.runs {
            assert!(shaper.library().has_face(&run.face));
        }
    }
}
