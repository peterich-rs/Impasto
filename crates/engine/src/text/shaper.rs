use std::sync::{Arc, OnceLock};

/// Text, size, width, color, and style that identify one measured paragraph.
#[derive(Clone, Copy)]
pub struct ParagraphQuery<'a> {
    pub utf8: &'a str,
    pub font_size: f32,
    pub max_width: f32,
    pub color: [u8; 4],
    pub style: &'a crate::scene::TextStyle,
}

/// Paragraph size in scene points.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TextSize {
    pub width: f32,
    pub height: f32,
}

/// Which side of a soft line break a collapsed caret occupies.
///
/// The same UTF-16 offset is the end of the previous line ([`Affinity::Upstream`])
/// and the start of the next line ([`Affinity::Downstream`]). Hard breaks have
/// distinct offsets, so affinity does not apply to them.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Affinity {
    #[default]
    Downstream,
    Upstream,
}

/// A caret in paragraph space. `unit` is a UTF-16 index, the same unit as
/// editing state. `x` and `y` are relative to the paragraph origin. `w` is the
/// caret thickness in scene points.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Caret {
    pub unit: u32,
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
    pub affinity: Affinity,
}

/// One laid-out line. Offsets are UTF-16 code units into the paragraph.
///
/// `end` excludes a trailing hard break. `end_with_break` includes it. A soft
/// wrap has `end == end_with_break` and `hard_break == false`, so the next
/// line starts at the same offset.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TextLine {
    pub start: u32,
    pub end: u32,
    pub end_with_break: u32,
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
    pub hard_break: bool,
    /// Distance from the top of the line box to the baseline.
    pub baseline: f32,
}

/// Line limit used when the parent does not set a width.
///
/// Measurement and the later text command both use this value, so a single
/// line is shaped the same way when it is drawn.
pub const SINGLE_LINE_MAX: f32 = 1_000_000.0;

/// Vertical alignment of an object within a paragraph line.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum InlineAlign {
    #[default]
    Baseline,
    Middle,
    Top,
    Bottom,
    TextTop,
    TextBottom,
}

/// A measured inline object, keyed by its byte offset and layout dimensions.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct InlineBoxKey {
    pub id: u64,
    pub byte_index: usize,
    pub width_bits: u32,
    pub height_bits: u32,
    pub baseline_bits: Option<u32>,
    pub align: InlineAlign,
}

/// Final object placement relative to the paragraph's content origin.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct InlinePlacement {
    pub id: u64,
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
    pub hidden: bool,
}

/// Color-free identity of one paragraph. `font_size` and `max_width` are the
/// IEEE bits of the scene-point values, so two widths that compare equal as
/// `f32` share a key.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct MetricsKey {
    pub text: Arc<str>,
    pub style: Arc<crate::scene::TextStyle>,
    pub spans: Arc<[SpanMetrics]>,
    pub font_size: u32,
    pub max_width: u32,
    pub inline_boxes: Arc<[InlineBoxKey]>,
}

/// One run, without its color. Underline and strike change the shaped run, so
/// they stay on this key even though the paint color does not.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct SpanMetrics {
    pub utf8: Arc<str>,
    pub family: Arc<str>,
    pub weight: u16,
    pub underline: bool,
    pub line_through: bool,
}

/// Width and font box for one canvas text run.
///
/// `ascent` and `descent` are the font bounding box around the alphabetic
/// baseline. An empty run still reports the box and a width of zero.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CanvasMetrics {
    pub width: f32,
    pub ascent: f32,
    pub descent: f32,
}

/// Returns true when a laid-out paragraph's size and baseline are unchanged at `new_max`.
///
/// Strict: never permits `new_max < raw_width` (no tolerance margin).
pub fn can_reuse_measurement(
    single_unwrapped: bool,
    raw_width: f32,
    old_max: f32,
    new_max: f32,
) -> bool {
    if old_max.to_bits() == new_max.to_bits() {
        return true;
    }
    single_unwrapped && raw_width < old_max && raw_width <= new_max
}

/// Returns true when frozen glyph coordinates remain bit-identical at `new_max`.
///
/// Center/Right alignment and RTL paragraphs depend on container width.
pub fn can_reuse_frozen(
    style: &crate::scene::TextStyle,
    single_unwrapped: bool,
    raw_width: f32,
    old_max: f32,
    new_max: f32,
) -> bool {
    if old_max.to_bits() == new_max.to_bits() {
        return true;
    }
    style.align == crate::scene::TextAlign::Left
        && !style.direction_rtl
        && can_reuse_measurement(single_unwrapped, raw_width, old_max, new_max)
}

/// Laid-out size and lines. Shared by every color of the same [`MetricsKey`].
#[derive(Clone, Debug, PartialEq)]
pub struct ParagraphMetrics {
    pub size: TextSize,
    pub lines: Arc<[TextLine]>,
    /// Glyphs frozen at the final constraint. `None` for a shaper that only
    /// measures, or for empty text.
    pub shaped: Option<Arc<crate::scene::ShapedParagraph>>,
    /// Distance from the paragraph origin to the first line's baseline.
    /// Zero when the paragraph has no lines.
    first_baseline: f32,
    pub inline_placements: Arc<[InlinePlacement]>,
    /// True only when layout produced at most one unwrapped, non-truncated line
    /// covering the full UTF-16 text with no hard break and no inline boxes.
    pub single_unwrapped: bool,
}

impl ParagraphMetrics {
    fn empty_placements() -> Arc<[InlinePlacement]> {
        static EMPTY: OnceLock<Arc<[InlinePlacement]>> = OnceLock::new();
        Arc::clone(EMPTY.get_or_init(|| Arc::from([])))
    }

    pub fn first_baseline(&self) -> f32 {
        self.first_baseline
    }

    pub fn with_single_unwrapped(mut self, single_unwrapped: bool) -> Self {
        self.single_unwrapped = single_unwrapped;
        self
    }

    /// Metrics without frozen glyphs. A measuring-only shaper uses this.
    pub fn with_baseline(size: TextSize, lines: Arc<[TextLine]>, first_baseline: f32) -> Self {
        Self {
            size,
            lines,
            shaped: None,
            first_baseline,
            inline_placements: Self::empty_placements(),
            single_unwrapped: false,
        }
    }

    pub fn shaped(
        size: TextSize,
        lines: Arc<[TextLine]>,
        first_baseline: f32,
        shaped: Arc<crate::scene::ShapedParagraph>,
    ) -> Self {
        Self {
            size,
            lines,
            shaped: Some(shaped),
            first_baseline,
            inline_placements: Self::empty_placements(),
            single_unwrapped: false,
        }
    }
}

/// Width, font box, and glyphs for one canvas text run.
///
/// `shaped` is `None` for a shaper that cannot draw; the caller then has
/// metrics but the raster skips the glyphs.
#[derive(Clone, Debug, PartialEq)]
pub struct CanvasTextLayout {
    pub metrics: CanvasMetrics,
    pub shaped: Option<Arc<crate::scene::ShapedParagraph>>,
}

/// Line box height. A positive `style.height` is a multiple of `font_size`.
/// Otherwise the font's own line box (`font_line`) is used.
pub fn resolved_line_height(
    style: &crate::scene::TextStyle,
    font_size: f32,
    font_line: f32,
) -> f32 {
    if style.height.is_finite() && style.height > 0.0 {
        font_size * style.height
    } else {
        font_line
    }
}

/// Builds the keys a text node retains. Empty span slices are a single run.
#[cfg(any(test, feature = "test-support"))]
#[doc(hidden)]
pub mod test_support {
    use crate::scene::{Command, DrawList};

    /// Source text of one text command frozen by the [`super::MonoShaper`].
    pub fn mono_text(shaped: &crate::scene::ShapedParagraph) -> String {
        super::super::MonoShaper::text_of(shaped).unwrap_or_default()
    }

    /// Text of every text command in a recorded list, in order.
    pub fn texts(list: &DrawList) -> Vec<String> {
        list.commands
            .iter()
            .filter_map(|command| match command {
                Command::Text { shaped, .. } => shaped.as_deref().map(mono_text),
                _ => None,
            })
            .collect()
    }
}

/// Builds the geometry key a text node retains. Color is not part of the key:
/// a color change reuses the lines and the frozen glyphs.
pub fn metrics_key(
    text: Arc<str>,
    style: Arc<crate::scene::TextStyle>,
    spans: &[crate::scene::TextSpan],
    font_size: f32,
    max_width: f32,
) -> MetricsKey {
    static EMPTY_SPANS: OnceLock<Arc<[SpanMetrics]>> = OnceLock::new();
    static EMPTY_BOXES: OnceLock<Arc<[InlineBoxKey]>> = OnceLock::new();
    let span_metrics = if spans.is_empty() {
        Arc::clone(EMPTY_SPANS.get_or_init(|| Arc::from([])))
    } else {
        spans
            .iter()
            .map(|span| SpanMetrics {
                utf8: Arc::from(span.utf8.as_str()),
                family: Arc::from(span.family.as_deref().unwrap_or("")),
                weight: span.weight,
                underline: span.underline,
                line_through: span.line_through,
            })
            .collect()
    };
    MetricsKey {
        text,
        style,
        spans: span_metrics,
        font_size: font_size.to_bits(),
        max_width: max_width.to_bits(),
        inline_boxes: Arc::clone(EMPTY_BOXES.get_or_init(|| Arc::from([]))),
    }
}

/// Foreground paints of a paragraph's logical spans, in order.
pub fn span_paints(spans: &[crate::scene::TextSpan]) -> Arc<[crate::scene::SpanPaint]> {
    spans.iter().map(crate::scene::TextSpan::paint).collect()
}

/// Measures text for layout. One implementation is live per tree.
///
/// `metrics` ignores color. A color change keeps the lines and the frozen
/// glyphs. The trait is not `Send`: a typography context stays on the
/// thread that created it.
///
/// [`Shaper::begin_frame`] and [`Shaper::end_frame`] bracket every layout and
/// panel measure in one frame. The tree opens the bracket on the first call
/// and closes it when recording, so a second layout does not drop the cache.
pub trait Shaper {
    fn begin_frame(&mut self) {}
    fn end_frame(&mut self) {}
    /// Measurement-cache hits and misses in the current stats interval.
    fn measure_cache_counts(&self) -> (u32, u32) {
        (0, 0)
    }
    /// Register a face used by later measurements. The default ignores it.
    /// A window shares one font library, so drawing needs no second copy.
    fn register_font(&mut self, _family: &str, _bytes: &[u8]) -> bool {
        false
    }
    fn register_shared_font(&mut self, family: &str, bytes: Arc<[u8]>) -> bool {
        self.register_font(family, &bytes)
    }

    #[cfg(debug_assertions)]
    fn unregister_dev_font(&mut self, _family: &str) {}

    /// Size, lines, and frozen glyphs at the key's constraint.
    fn metrics(&mut self, key: &MetricsKey) -> Arc<ParagraphMetrics>;
    /// Size and first baseline for a layout probe.
    fn measure_size(&mut self, key: &MetricsKey) -> (TextSize, f32) {
        let metrics = self.metrics(key);
        (metrics.size, metrics.first_baseline())
    }
    /// Size, first baseline, and `single_unwrapped` flag for a layout probe.
    fn measure_size_probe(&mut self, key: &MetricsKey) -> (TextSize, f32, bool) {
        let metrics = self.metrics(key);
        (
            metrics.size,
            metrics.first_baseline(),
            metrics.single_unwrapped,
        )
    }
    /// Intrinsic width, unbounded size, and first baseline for a layout probe.
    fn measure_min_content(&mut self, key: &MetricsKey) -> (f32, TextSize, f32) {
        let (width, metrics) = self.min_content_metrics(key);
        (width, metrics.size, metrics.first_baseline())
    }
    /// Intrinsic width, unbounded size, first baseline, and `single_unwrapped` flag for a layout probe.
    fn measure_min_content_probe(&mut self, key: &MetricsKey) -> (f32, TextSize, f32, bool) {
        let (width, metrics) = self.min_content_metrics(key);
        (
            width,
            metrics.size,
            metrics.first_baseline(),
            metrics.single_unwrapped,
        )
    }
    /// Intrinsic width for this geometry.
    fn intrinsic_width(&mut self, key: &MetricsKey) -> f32 {
        self.min_content_width(&key.text, f32::from_bits(key.font_size))
    }
    /// Width of the widest unbreakable word. Prefer [`Shaper::intrinsic_width`].
    fn min_content_width(&mut self, utf8: &str, font_size: f32) -> f32 {
        let word = utf8
            .split_whitespace()
            .map(|word| self.measure_word(word, font_size))
            .fold(0.0_f32, f32::max);
        // An empty or whitespace-only text still reserves one cluster so a
        // min-content column does not collapse to zero.
        word.max(self.measure_word(" ", font_size))
    }
    /// Width of one unbounded word at `font_size`. Shared by the
    /// min-content default; not part of the typesetting contract.
    #[doc(hidden)]
    fn measure_word(&mut self, word: &str, font_size: f32) -> f32 {
        let key = MetricsKey {
            text: Arc::from(word),
            style: Arc::new(crate::scene::TextStyle::default()),
            spans: Arc::from([]),
            font_size: font_size.to_bits(),
            max_width: f32::MAX.to_bits(),
            inline_boxes: Arc::from([]),
        };
        self.metrics(&key).size.width
    }
    /// Intrinsic width and the metrics of the unbounded paragraph.
    fn min_content_metrics(&mut self, key: &MetricsKey) -> (f32, Arc<ParagraphMetrics>) {
        (self.intrinsic_width(key), self.metrics(key))
    }
    /// The node still displays this key. Default does nothing.
    fn touch(&mut self, _key: &MetricsKey) {}
    fn caret_at_unit(&mut self, key: &MetricsKey, unit: u32, affinity: Affinity) -> Caret;
    fn caret_at_point(&mut self, key: &MetricsKey, x: f32, y: f32) -> Caret;
    fn word_range(&mut self, key: &MetricsKey, unit: u32) -> (u32, u32);
    /// Visual rectangles for a UTF-16 selection. Each line may have several.
    fn selection_rects(
        &mut self,
        key: &MetricsKey,
        start: u32,
        end: u32,
    ) -> Vec<crate::geometry::Rect> {
        let metrics = self.metrics(key);
        metrics
            .lines
            .iter()
            .filter_map(|line| {
                let from = start.max(line.start);
                let to = end.min(line.end);
                if from >= to {
                    return None;
                }
                let left = self.caret_at_unit(key, from, Affinity::Downstream);
                let right = self.caret_at_unit(key, to, Affinity::Upstream);
                Some(crate::geometry::Rect {
                    x: left.x.min(right.x),
                    y: line.y,
                    w: (left.x - right.x).abs().max(1.0),
                    h: line.h,
                })
            })
            .collect()
    }

    /// Single-line canvas metrics. The default reports that this shaper has
    /// no font box, so canvas text fails instead of inventing a zero box.
    fn canvas_metrics(
        &mut self,
        _text: &str,
        _style: &crate::scene::TextStyle,
        _font_size: f32,
    ) -> Option<CanvasMetrics> {
        None
    }
    /// Single-line canvas metrics plus frozen glyphs. The default wraps
    /// [`Shaper::canvas_metrics`] with no glyphs, for shapers that only measure.
    fn shape_canvas(
        &mut self,
        text: &str,
        style: &crate::scene::TextStyle,
        size: f32,
    ) -> Option<CanvasTextLayout> {
        self.canvas_metrics(text, style, size)
            .map(|metrics| CanvasTextLayout {
                metrics,
                shaped: None,
            })
    }
}

impl Shaper for Box<dyn Shaper> {
    fn begin_frame(&mut self) {
        (**self).begin_frame();
    }
    fn end_frame(&mut self) {
        (**self).end_frame();
    }
    fn measure_cache_counts(&self) -> (u32, u32) {
        (**self).measure_cache_counts()
    }
    fn register_font(&mut self, family: &str, bytes: &[u8]) -> bool {
        (**self).register_font(family, bytes)
    }

    #[cfg(debug_assertions)]
    fn unregister_dev_font(&mut self, family: &str) {
        (**self).unregister_dev_font(family);
    }

    fn register_shared_font(&mut self, family: &str, bytes: Arc<[u8]>) -> bool {
        (**self).register_shared_font(family, bytes)
    }
    fn metrics(&mut self, key: &MetricsKey) -> Arc<ParagraphMetrics> {
        (**self).metrics(key)
    }
    fn measure_size(&mut self, key: &MetricsKey) -> (TextSize, f32) {
        (**self).measure_size(key)
    }
    fn measure_size_probe(&mut self, key: &MetricsKey) -> (TextSize, f32, bool) {
        (**self).measure_size_probe(key)
    }
    fn measure_min_content(&mut self, key: &MetricsKey) -> (f32, TextSize, f32) {
        (**self).measure_min_content(key)
    }
    fn measure_min_content_probe(&mut self, key: &MetricsKey) -> (f32, TextSize, f32, bool) {
        (**self).measure_min_content_probe(key)
    }
    fn intrinsic_width(&mut self, key: &MetricsKey) -> f32 {
        (**self).intrinsic_width(key)
    }
    fn min_content_width(&mut self, utf8: &str, font_size: f32) -> f32 {
        (**self).min_content_width(utf8, font_size)
    }
    fn min_content_metrics(&mut self, key: &MetricsKey) -> (f32, Arc<ParagraphMetrics>) {
        (**self).min_content_metrics(key)
    }
    fn touch(&mut self, key: &MetricsKey) {
        (**self).touch(key);
    }
    fn caret_at_unit(&mut self, key: &MetricsKey, unit: u32, affinity: Affinity) -> Caret {
        (**self).caret_at_unit(key, unit, affinity)
    }
    fn caret_at_point(&mut self, key: &MetricsKey, x: f32, y: f32) -> Caret {
        (**self).caret_at_point(key, x, y)
    }
    fn word_range(&mut self, key: &MetricsKey, unit: u32) -> (u32, u32) {
        (**self).word_range(key, unit)
    }
    fn selection_rects(
        &mut self,
        key: &MetricsKey,
        start: u32,
        end: u32,
    ) -> Vec<crate::geometry::Rect> {
        (**self).selection_rects(key, start, end)
    }
    fn canvas_metrics(
        &mut self,
        text: &str,
        style: &crate::scene::TextStyle,
        font_size: f32,
    ) -> Option<CanvasMetrics> {
        (**self).canvas_metrics(text, style, font_size)
    }
    fn shape_canvas(
        &mut self,
        text: &str,
        style: &crate::scene::TextStyle,
        size: f32,
    ) -> Option<CanvasTextLayout> {
        (**self).shape_canvas(text, style, size)
    }
}

impl<S: Shaper> Shaper for std::rc::Rc<std::cell::RefCell<S>> {
    fn begin_frame(&mut self) {
        self.borrow_mut().begin_frame();
    }
    fn end_frame(&mut self) {
        self.borrow_mut().end_frame();
    }
    fn measure_cache_counts(&self) -> (u32, u32) {
        self.borrow().measure_cache_counts()
    }
    fn register_font(&mut self, family: &str, bytes: &[u8]) -> bool {
        self.borrow_mut().register_font(family, bytes)
    }

    #[cfg(debug_assertions)]
    fn unregister_dev_font(&mut self, family: &str) {
        self.borrow_mut().unregister_dev_font(family);
    }

    fn register_shared_font(&mut self, family: &str, bytes: Arc<[u8]>) -> bool {
        self.borrow_mut().register_shared_font(family, bytes)
    }
    fn metrics(&mut self, key: &MetricsKey) -> Arc<ParagraphMetrics> {
        self.borrow_mut().metrics(key)
    }
    fn measure_size(&mut self, key: &MetricsKey) -> (TextSize, f32) {
        self.borrow_mut().measure_size(key)
    }
    fn measure_size_probe(&mut self, key: &MetricsKey) -> (TextSize, f32, bool) {
        self.borrow_mut().measure_size_probe(key)
    }
    fn measure_min_content(&mut self, key: &MetricsKey) -> (f32, TextSize, f32) {
        self.borrow_mut().measure_min_content(key)
    }
    fn measure_min_content_probe(&mut self, key: &MetricsKey) -> (f32, TextSize, f32, bool) {
        self.borrow_mut().measure_min_content_probe(key)
    }
    fn intrinsic_width(&mut self, key: &MetricsKey) -> f32 {
        self.borrow_mut().intrinsic_width(key)
    }
    fn min_content_width(&mut self, utf8: &str, font_size: f32) -> f32 {
        self.borrow_mut().min_content_width(utf8, font_size)
    }
    fn min_content_metrics(&mut self, key: &MetricsKey) -> (f32, Arc<ParagraphMetrics>) {
        self.borrow_mut().min_content_metrics(key)
    }
    fn touch(&mut self, key: &MetricsKey) {
        self.borrow_mut().touch(key);
    }
    fn caret_at_unit(&mut self, key: &MetricsKey, unit: u32, affinity: Affinity) -> Caret {
        self.borrow_mut().caret_at_unit(key, unit, affinity)
    }
    fn caret_at_point(&mut self, key: &MetricsKey, x: f32, y: f32) -> Caret {
        self.borrow_mut().caret_at_point(key, x, y)
    }
    fn word_range(&mut self, key: &MetricsKey, unit: u32) -> (u32, u32) {
        self.borrow_mut().word_range(key, unit)
    }
    fn selection_rects(
        &mut self,
        key: &MetricsKey,
        start: u32,
        end: u32,
    ) -> Vec<crate::geometry::Rect> {
        self.borrow_mut().selection_rects(key, start, end)
    }
    fn canvas_metrics(
        &mut self,
        text: &str,
        style: &crate::scene::TextStyle,
        font_size: f32,
    ) -> Option<CanvasMetrics> {
        self.borrow_mut().canvas_metrics(text, style, font_size)
    }
    fn shape_canvas(
        &mut self,
        text: &str,
        style: &crate::scene::TextStyle,
        size: f32,
    ) -> Option<CanvasTextLayout> {
        self.borrow_mut().shape_canvas(text, style, size)
    }
}

pub fn whitespace_word(text: &str, unit: u32) -> (u32, u32) {
    let chars: Vec<char> = text.chars().collect();
    if chars.is_empty() {
        return (0, 0);
    }
    let mut index = index_for_unit(&chars, unit).min(chars.len().saturating_sub(1));
    if chars[index].is_whitespace() {
        let at = utf16_len(&chars[..index]);
        return (at, at);
    }
    while index > 0 && !chars[index - 1].is_whitespace() {
        index -= 1;
    }
    let start = index;
    while index < chars.len() && !chars[index].is_whitespace() {
        index += 1;
    }
    (utf16_len(&chars[..start]), utf16_len(&chars[..index]))
}

fn index_for_unit(chars: &[char], unit: u32) -> usize {
    let mut seen = 0u32;
    for (index, ch) in chars.iter().enumerate() {
        if seen >= unit {
            return index;
        }
        seen += u32::try_from(ch.len_utf16()).unwrap_or(1);
    }
    chars.len()
}

fn utf16_len(chars: &[char]) -> u32 {
    chars
        .iter()
        .map(|ch| u32::try_from(ch.len_utf16()).unwrap_or(1))
        .sum()
}
