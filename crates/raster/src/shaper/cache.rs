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
const LRU_NONE: usize = usize::MAX;

struct LruNode<V> {
    hash: u64,
    prev: usize,
    next: usize,
    bytes: usize,
    entry: Option<V>,
}

/// O(1) slot-index doubly linked LRU cache with entry-count and byte budgets.
pub(super) struct IndexedLru<V> {
    map: FxHashMap<u64, usize>,
    slots: Vec<LruNode<V>>,
    free: Vec<usize>,
    head: usize,
    tail: usize,
    max_entries: usize,
    max_bytes: usize,
    bytes: usize,
}

impl<V> IndexedLru<V> {
    pub(super) fn new(max_entries: usize, max_bytes: usize) -> Self {
        Self {
            map: FxHashMap::default(),
            slots: Vec::new(),
            free: Vec::new(),
            head: LRU_NONE,
            tail: LRU_NONE,
            max_entries,
            max_bytes,
            bytes: 0,
        }
    }

    #[cfg(test)]
    pub(super) fn len(&self) -> usize {
        self.map.len()
    }

    #[cfg(test)]
    pub(super) fn bytes(&self) -> usize {
        self.bytes
    }

    pub(super) fn clear(&mut self) -> usize {
        let count = self.map.len();
        self.map.clear();
        self.slots.clear();
        self.free.clear();
        self.head = LRU_NONE;
        self.tail = LRU_NONE;
        self.bytes = 0;
        count
    }

    fn unlink(&mut self, idx: usize) {
        let prev = self.slots[idx].prev;
        let next = self.slots[idx].next;
        if prev != LRU_NONE {
            self.slots[prev].next = next;
        } else {
            self.head = next;
        }
        if next != LRU_NONE {
            self.slots[next].prev = prev;
        } else {
            self.tail = prev;
        }
        self.slots[idx].prev = LRU_NONE;
        self.slots[idx].next = LRU_NONE;
    }

    fn push_front(&mut self, idx: usize) {
        self.slots[idx].prev = LRU_NONE;
        self.slots[idx].next = self.head;
        if self.head != LRU_NONE {
            self.slots[self.head].prev = idx;
        } else {
            self.tail = idx;
        }
        self.head = idx;
    }

    fn promote(&mut self, idx: usize) {
        if self.head == idx {
            return;
        }
        self.unlink(idx);
        self.push_front(idx);
    }

    pub(super) fn peek(&self, hash: u64) -> Option<&V> {
        let &idx = self.map.get(&hash)?;
        self.slots[idx].entry.as_ref()
    }

    pub(super) fn get(&mut self, hash: u64) -> Option<&V> {
        let &idx = self.map.get(&hash)?;
        self.promote(idx);
        self.slots[idx].entry.as_ref()
    }

    pub(super) fn get_mut(&mut self, hash: u64) -> Option<&mut V> {
        let &idx = self.map.get(&hash)?;
        self.promote(idx);
        self.slots[idx].entry.as_mut()
    }

    pub(super) fn touch(&mut self, hash: u64) {
        if let Some(&idx) = self.map.get(&hash) {
            self.promote(idx);
        }
    }

    fn evict_oldest(&mut self) -> Option<(u64, V)> {
        let idx = self.tail;
        if idx == LRU_NONE {
            return None;
        }
        let hash = self.slots[idx].hash;
        let old_bytes = self.slots[idx].bytes;
        let entry = self.slots[idx].entry.take();
        self.unlink(idx);
        self.map.remove(&hash);
        self.bytes = self.bytes.saturating_sub(old_bytes);
        self.free.push(idx);
        entry.map(|value| (hash, value))
    }

    /// Inserts `value` if it fits within entry-count and byte budgets.
    ///
    /// Returns `Some(evicted_count)` when accepted, or `None` if rejected due to budget limits.
    pub(super) fn insert(
        &mut self,
        hash: u64,
        value: V,
        entry_bytes: usize,
        mut on_evict: impl FnMut(u64, V),
    ) -> Option<u32> {
        if self.max_entries == 0 || entry_bytes > self.max_bytes {
            return None;
        }
        if let Some(idx) = self.map.remove(&hash) {
            let old_bytes = self.slots[idx].bytes;
            let old_entry = self.slots[idx].entry.take();
            self.unlink(idx);
            self.bytes = self.bytes.saturating_sub(old_bytes);
            self.free.push(idx);
            if let Some(old) = old_entry {
                on_evict(hash, old);
            }
        }
        let mut evicted = 0u32;
        while self.map.len() >= self.max_entries
            || self.bytes.saturating_add(entry_bytes) > self.max_bytes
        {
            let Some((old_hash, old_value)) = self.evict_oldest() else {
                break;
            };
            on_evict(old_hash, old_value);
            evicted = evicted.saturating_add(1);
        }
        let node = LruNode {
            hash,
            prev: LRU_NONE,
            next: LRU_NONE,
            bytes: entry_bytes,
            entry: Some(value),
        };
        let idx = if let Some(reused) = self.free.pop() {
            self.slots[reused] = node;
            reused
        } else {
            let idx = self.slots.len();
            self.slots.push(node);
            idx
        };
        self.push_front(idx);
        self.map.insert(hash, idx);
        self.bytes = self.bytes.saturating_add(entry_bytes);
        Some(evicted)
    }
}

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
    pub(super) probe: ProbeMetrics,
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
