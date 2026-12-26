//! Bounded O(1) indexed LRU cache and entry types for [`super::SkiaShaper`].

use std::sync::Arc;

use engine::scene::{DecorationLine, PositionedGlyph, ShapedParagraph, ShapedRun, TextStyle};
use engine::text::{
    CanvasTextLayout, InlineBoxKey, InlinePlacement, MetricsKey, ParagraphMetrics, SpanMetrics,
    TextLine, TextSize,
};
use rustc_hash::FxHashMap;
use skia_safe::textlayout::Paragraph;

pub(super) const MAX_PROBE_ENTRIES: usize = 4096;
pub(super) const MAX_FROZEN_ENTRIES: usize = 2048;
pub(super) const MAX_FROZEN_BYTES: usize = 16 * 1024 * 1024;
pub(super) const MAX_CANVAS_ENTRIES: usize = 1024;
pub(super) const MAX_CACHEABLE_TEXT: usize = 4096;
pub(super) const CANVAS_MAX_TEXT: usize = 2048;
pub(super) const MAX_PENDING_PARAGRAPHS: usize = 256;

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(super) struct ContentKey {
    pub(super) text: Arc<str>,
    pub(super) style: Arc<TextStyle>,
    pub(super) spans: Arc<[SpanMetrics]>,
    pub(super) font_size: u32,
    pub(super) inline_boxes: Arc<[InlineBoxKey]>,
}

impl ContentKey {
    pub(super) fn from_metrics(key: &MetricsKey) -> Self {
        Self {
            text: Arc::clone(&key.text),
            style: Arc::clone(&key.style),
            spans: Arc::clone(&key.spans),
            font_size: key.font_size,
            inline_boxes: Arc::clone(&key.inline_boxes),
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub(super) struct ProbeMetrics {
    pub(super) size: TextSize,
    pub(super) first_baseline: f32,
    /// `f32::NAN` until explicitly computed via `min_intrinsic_width()`.
    pub(super) min_intrinsic_width: f32,
    pub(super) raw_width: f32,
    #[expect(
        dead_code,
        reason = "retained probe metadata for line-count diagnostics"
    )]
    pub(super) line_count: u32,
    pub(super) single_unwrapped: bool,
}

pub(super) struct CachedProbe {
    pub(super) revision: u64,
    pub(super) key: MetricsKey,
    pub(super) probe: ProbeMetrics,
    pub(super) content_hash: Option<u64>,
}

pub(super) struct UnwrappedProbeEntry {
    pub(super) revision: u64,
    pub(super) metrics_hash: u64,
    pub(super) content: ContentKey,
    pub(super) old_max_bits: u32,
    pub(super) probe: ProbeMetrics,
}

pub(super) struct UnwrappedFrozenEntry {
    pub(super) revision: u64,
    pub(super) metrics_hash: u64,
    pub(super) key: MetricsKey,
    pub(super) metrics: Arc<ParagraphMetrics>,
}

pub(super) type ExtractedLines = (Vec<TextLine>, Vec<(f32, f32)>);

/// Built Skia Paragraph kept alive within one layout cycle to avoid probe -> freeze rebuilds.
pub(super) struct PendingParagraph {
    pub(super) revision: u64,
    pub(super) content: ContentKey,
    pub(super) laid_out_width_bits: u32,
    pub(super) paragraph: Paragraph,
    pub(super) span_ranges: Vec<std::ops::Range<usize>>,
    pub(super) probe: Option<ProbeMetrics>,
    /// Cached line metrics extracted during probe when `inline_boxes` is empty.
    /// Cleared whenever `paragraph.layout(...)` is re-invoked.
    pub(super) extracted: Option<ExtractedLines>,
}

pub(super) struct CachedParagraph {
    pub(super) revision: u64,
    pub(super) key: MetricsKey,
    pub(super) metrics: Arc<ParagraphMetrics>,
    pub(super) content_hash: Option<u64>,
}

pub(super) struct CachedCanvas {
    pub(super) revision: u64,
    pub(super) text: Arc<str>,
    pub(super) style: TextStyle,
    pub(super) font_size_bits: u32,
    pub(super) layout: CanvasTextLayout,
}

pub(super) fn remove_unwrapped_probe(
    unwrapped: &mut FxHashMap<u64, UnwrappedProbeEntry>,
    old_hash: u64,
    old: CachedProbe,
) {
    if let Some(ch) = old.content_hash
        && unwrapped
            .get(&ch)
            .is_some_and(|entry| entry.metrics_hash == old_hash)
    {
        unwrapped.remove(&ch);
    }
}

pub(super) fn remove_unwrapped_frozen(
    unwrapped: &mut FxHashMap<u64, UnwrappedFrozenEntry>,
    old_hash: u64,
    old: CachedParagraph,
) {
    if let Some(ch) = old.content_hash
        && unwrapped
            .get(&ch)
            .is_some_and(|entry| entry.metrics_hash == old_hash)
    {
        unwrapped.remove(&ch);
    }
}

pub(super) fn approx_metrics_bytes(key: &MetricsKey, metrics: &ParagraphMetrics) -> usize {
    let mut bytes = size_of::<CachedParagraph>()
        + key.text.len()
        + key.style.family.as_deref().map_or(0, str::len)
        + key.spans.len() * size_of::<SpanMetrics>()
        + key.inline_boxes.len() * size_of::<InlineBoxKey>()
        + metrics.lines.len() * size_of::<TextLine>()
        + metrics.inline_placements.len() * size_of::<InlinePlacement>();
    for span in key.spans.iter() {
        bytes += span.utf8.len() + span.family.len();
    }
    if let Some(shaped) = metrics.shaped.as_deref() {
        bytes += size_of::<ShapedParagraph>()
            + shaped.runs.len() * size_of::<ShapedRun>()
            + shaped.decorations.len() * size_of::<DecorationLine>();
        for run in shaped.runs.iter() {
            bytes += run.glyphs.len() * size_of::<PositionedGlyph>()
                + run.normalized_coords.len() * size_of::<f32>();
        }
    }
    bytes
}
