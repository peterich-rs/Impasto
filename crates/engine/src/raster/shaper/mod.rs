//! SkParagraph-backed [`Shaper`] for the UI queue.

use std::collections::VecDeque;
use std::sync::Arc;

use crate::Rect as EngineRect;
use crate::scene::{
    DecorationLine, FontFaceId, FontSlant, PaintBounds, PositionedGlyph, ShapedParagraph,
    ShapedRun, TextAlign, TextDecorationStyle, TextOverflow, TextStyle,
};
use crate::text::{
    Affinity, CanvasMetrics, CanvasTextLayout, Caret, InlineAlign, InlineBoxKey, InlinePlacement,
    MetricsKey, ParagraphMetrics, Shaper, SpanMetrics, TextLine, TextSize, resolved_line_height,
};
use rustc_hash::{FxBuildHasher, FxHashMap};
use skia_safe::textlayout::{
    Affinity as SkAffinity, FontCollection, Paragraph, ParagraphBuilder, ParagraphStyle,
    PlaceholderAlignment, PlaceholderStyle, PositionWithAffinity, RectHeightStyle, RectWidthStyle,
    TextAlign as SkTextAlign, TextBaseline, TextDirection as SkTextDirection,
    TextStyle as SkTextStyle, TypefaceFontProvider,
};
use skia_safe::{
    Data, FontMgr, FontStyle, font_style::Slant, font_style::Weight, font_style::Width,
};
use std::hash::BuildHasher as _;

use crate::raster::fonts::{FontLibrary, ShapeStats};
use crate::raster::lru::IndexedLru;

mod cache;
use cache::{
    CANVAS_MAX_TEXT, CachedCanvas, CachedParagraph, CachedProbe, ContentKey, ExtractedLines,
    MAX_CACHEABLE_TEXT, MAX_CANVAS_ENTRIES, MAX_FROZEN_BYTES, MAX_FROZEN_ENTRIES,
    MAX_PENDING_PARAGRAPHS, MAX_PROBE_ENTRIES, PendingParagraph, ProbeMetrics,
    UnwrappedFrozenEntry, UnwrappedProbeEntry, approx_metrics_bytes, remove_unwrapped_frozen,
    remove_unwrapped_probe,
};

fn resolve_face_id(
    library: &FontLibrary,
    cache: &mut FxHashMap<u32, Arc<FontFaceId>>,
    typeface: &skia_safe::Typeface,
) -> Arc<FontFaceId> {
    let unique_id = typeface.unique_id();
    if let Some(id) = cache.get(&unique_id) {
        return Arc::clone(id);
    }
    let id = library.intern_typeface(typeface, None, 0);
    cache.insert(unique_id, Arc::clone(&id));
    id
}

/// Skia SkParagraph text shaper owned by the UI thread.
pub struct SkiaShaper {
    library: FontLibrary,
    synced_revision: u64,
    registered_families: Vec<String>,
    default_families: Vec<String>,
    font_mgr: FontMgr,
    font_collection: FontCollection,
    /// Append-only typeface unique_id -> FontFaceId cache to avoid FontLibrary mutex locks.
    typeface_face_cache: FxHashMap<u32, Arc<FontFaceId>>,
    /// Reusable scratch buffer for `font.get_bounds` during `freeze_paragraph`.
    scratch_glyph_boxes: Vec<skia_safe::Rect>,
    metrics_cache: IndexedLru<u64, CachedParagraph>,
    probe_cache: IndexedLru<u64, CachedProbe>,
    unwrapped_probe: FxHashMap<u64, UnwrappedProbeEntry>,
    unwrapped_frozen: FxHashMap<u64, UnwrappedFrozenEntry>,
    pending_slot: Option<PendingParagraph>,
    pending_ring: VecDeque<PendingParagraph>,
    canvas_cache: IndexedLru<u64, CachedCanvas>,
    stats: ShapeStats,
    #[cfg(test)]
    sync_count: u32,
}

impl SkiaShaper {
    pub fn new(library: FontLibrary) -> Self {
        Self {
            library,
            synced_revision: u64::MAX,
            registered_families: Vec::new(),
            default_families: Vec::new(),
            font_mgr: crate::raster::fonts::default_font_mgr(),
            font_collection: FontCollection::new(),
            typeface_face_cache: FxHashMap::default(),
            scratch_glyph_boxes: Vec::new(),
            metrics_cache: IndexedLru::new(MAX_FROZEN_ENTRIES, MAX_FROZEN_BYTES),
            probe_cache: IndexedLru::new(MAX_PROBE_ENTRIES, usize::MAX),
            unwrapped_probe: FxHashMap::default(),
            unwrapped_frozen: FxHashMap::default(),
            pending_slot: None,
            pending_ring: VecDeque::new(),
            canvas_cache: IndexedLru::new(MAX_CANVAS_ENTRIES, usize::MAX),
            stats: ShapeStats::default(),
            #[cfg(test)]
            sync_count: 0,
        }
    }

    pub fn library(&self) -> FontLibrary {
        self.library.clone()
    }

    pub fn take_shape_stats(&mut self) -> ShapeStats {
        std::mem::take(&mut self.stats)
    }

    #[cfg(any(test, feature = "test-support"))]
    #[doc(hidden)]
    pub fn has_pending_paragraphs(&self) -> bool {
        self.pending_slot.is_some() || !self.pending_ring.is_empty()
    }

    fn clear_caches(&mut self) -> u32 {
        let count = u32::try_from(
            self.metrics_cache.clear() + self.probe_cache.clear() + self.canvas_cache.clear(),
        )
        .unwrap_or(u32::MAX);
        self.unwrapped_probe.clear();
        self.unwrapped_frozen.clear();
        self.pending_slot = None;
        self.pending_ring.clear();
        count
    }

    pub fn trim(&mut self) {
        let evicted = self.clear_caches();
        self.stats.evicted = self.stats.evicted.saturating_add(evicted);
    }

    pub fn register_shared(&mut self, family: &str, bytes: Arc<[u8]>) -> bool {
        if family.is_empty() || bytes.is_empty() {
            tracing::warn!(target: "impasto::text", family, "rejected empty font registration");
            return false;
        }
        let data = Data::new_with_owner(Arc::clone(&bytes));
        let Some(typeface) = self.font_mgr.new_from_data(data, None) else {
            tracing::warn!(target: "impasto::text", family, "rejected invalid font face");
            return false;
        };
        if !self.library.register_typeface(family, bytes, typeface) {
            return false;
        }
        let invalidated = self.clear_caches().max(1);
        self.stats.registration_invalidated = self
            .stats
            .registration_invalidated
            .saturating_add(invalidated);
        true
    }

    pub fn register(&mut self, family: &str, bytes: &[u8]) -> bool {
        self.register_shared(family, Arc::from(bytes))
    }

    /// Registers an OS-installed typeface under `alias` without reading font files into memory.
    pub fn register_system_alias(&mut self, alias: &str, candidates: &[&str]) -> bool {
        if alias.is_empty() {
            return false;
        }
        let Some(typeface) = candidates
            .iter()
            .find_map(|name| self.font_mgr.match_family_style(name, FontStyle::normal()))
        else {
            return false;
        };
        if !self.library.register_system_typeface(alias, typeface) {
            return false;
        }
        let invalidated = self.clear_caches().max(1);
        self.stats.registration_invalidated = self
            .stats
            .registration_invalidated
            .saturating_add(invalidated);
        true
    }

    fn sync_fonts(&mut self) {
        let Some((revision, fonts)) = self.library.snapshot_if_changed(self.synced_revision) else {
            return;
        };
        let mut provider = TypefaceFontProvider::new();
        let mut families = Vec::with_capacity(fonts.len());
        for entry in &fonts {
            provider.register_typeface(entry.typeface.clone(), Some(entry.family.as_str()));
            if !families.contains(&entry.family) {
                families.push(entry.family.clone());
            }
        }
        let mut collection = FontCollection::new();
        collection.set_default_font_manager(self.font_mgr.clone(), None);
        collection.set_asset_font_manager(FontMgr::from(provider));
        let mut default_families = Vec::with_capacity(families.len());
        if families.iter().any(|name| name == "Sans") {
            default_families.push("Sans".to_owned());
        }
        for name in &families {
            if name != "Sans" {
                default_families.push(name.clone());
            }
        }
        self.font_collection = collection;
        self.registered_families = families;
        self.default_families = default_families;
        self.synced_revision = revision;
        #[cfg(test)]
        {
            self.sync_count = self.sync_count.saturating_add(1);
        }
    }

    fn build_paragraph(
        &mut self,
        key: &MetricsKey,
    ) -> (Paragraph, Vec<std::ops::Range<usize>>, f32) {
        self.sync_fonts();
        let font_size = clamp_font_size(f32::from_bits(key.font_size));
        let max_width = f32::from_bits(key.max_width);

        let mut p_style = ParagraphStyle::new();
        // Taffy feeds fractional advances back as constraints. Flooring them
        // would truncate a label even at its own measured width.
        p_style.set_apply_rounding_hack(false);
        p_style.set_text_align(map_align(key.style.align));
        p_style.set_text_direction(if key.style.direction_rtl {
            SkTextDirection::RTL
        } else {
            SkTextDirection::LTR
        });

        let ellipsis_lines = if !key.style.soft_wrap && key.style.overflow == TextOverflow::Ellipsis
        {
            Some(key.style.max_lines.unwrap_or(1).max(1))
        } else {
            key.style.max_lines
        };
        if key.style.overflow != TextOverflow::Visible
            && let Some(max_lines) = ellipsis_lines
            && max_lines > 0
        {
            p_style.set_max_lines(max_lines as usize);
            if key.style.overflow == TextOverflow::Ellipsis {
                let ellipsis = key.style.ellipsis_str().unwrap_or("\u{2026}");
                p_style.set_ellipsis(ellipsis);
            }
        }
        let base_style = make_sk_text_style(
            &key.style,
            font_size,
            &self.registered_families,
            &self.default_families,
        );
        p_style.set_text_style(&base_style);

        let mut builder = ParagraphBuilder::new(&p_style, self.font_collection.clone());
        let span_ranges = populate_builder(
            &mut builder,
            key,
            font_size,
            &self.registered_families,
            &self.default_families,
        );
        let mut paragraph = builder.build();
        let layout_width = effective_layout_width(&key.style, max_width);
        paragraph.layout(layout_width);
        self.stats.note_built();
        (paragraph, span_ranges, layout_width)
    }

    fn stash_pending(&mut self, pending: PendingParagraph) {
        if let Some(slot) = self.pending_slot.as_mut()
            && slot.revision == pending.revision
            && slot.content == pending.content
        {
            *slot = pending;
            return;
        }
        if let Some(existing) = self
            .pending_ring
            .iter_mut()
            .rev()
            .find(|p| p.revision == pending.revision && p.content == pending.content)
        {
            *existing = pending;
            return;
        }
        if let Some(old) = self.pending_slot.replace(pending) {
            if self.pending_ring.len() >= MAX_PENDING_PARAGRAPHS {
                self.pending_ring.pop_front();
            }
            self.pending_ring.push_back(old);
        }
    }

    fn take_pending_matching(
        &mut self,
        revision: u64,
        content: &ContentKey,
    ) -> Option<PendingParagraph> {
        if self
            .pending_slot
            .as_ref()
            .is_some_and(|p| p.revision == revision && p.content == *content)
        {
            return self.pending_slot.take();
        }
        let pos = self
            .pending_ring
            .iter()
            .rposition(|p| p.revision == revision && p.content == *content)?;
        self.pending_ring.remove(pos)
    }

    fn insert_probe_cache(
        &mut self,
        revision: u64,
        key: &MetricsKey,
        content: &ContentKey,
        probe: ProbeMetrics,
    ) {
        if key.text.len() > MAX_CACHEABLE_TEXT {
            return;
        }
        let hash = metrics_hash(revision, key);
        let ch = probe
            .single_unwrapped
            .then(|| content_hash(revision, content));
        let entry = CachedProbe {
            revision,
            key: key.clone(),
            probe,
            content_hash: ch,
        };
        let unwrapped = &mut self.unwrapped_probe;
        let Some(evicted) = self.probe_cache.insert(hash, entry, 1, |old_hash, old| {
            remove_unwrapped_probe(unwrapped, old_hash, old);
        }) else {
            return;
        };
        self.stats.evicted = self.stats.evicted.saturating_add(evicted);
        if let Some(ch) = ch {
            self.unwrapped_probe.insert(
                ch,
                UnwrappedProbeEntry {
                    revision,
                    metrics_hash: hash,
                    content: content.clone(),
                    old_max_bits: key.max_width,
                    probe,
                },
            );
        }
    }

    fn lookup_probe_exact(&mut self, revision: u64, key: &MetricsKey) -> Option<ProbeMetrics> {
        if key.text.len() > MAX_CACHEABLE_TEXT {
            return None;
        }
        let hash = metrics_hash(revision, key);
        if let Some(entry) = self.probe_cache.get(&hash)
            && entry.revision == revision
            && entry.key == *key
        {
            return Some(entry.probe);
        }
        None
    }

    fn lookup_intrinsic_cached(
        &mut self,
        revision: u64,
        content: &ContentKey,
        key: &MetricsKey,
    ) -> Option<f32> {
        let ch = content_hash(revision, content);
        if let Some(entry) = self.unwrapped_probe.get(&ch)
            && entry.revision == revision
            && entry.content == *content
            && entry.probe.min_intrinsic_width.is_finite()
        {
            let mh = entry.metrics_hash;
            let min_w = entry.probe.min_intrinsic_width;
            self.probe_cache.touch(&mh);
            return Some(min_w);
        }
        let hash = metrics_hash(revision, key);
        if let Some(entry) = self.probe_cache.get(&hash)
            && entry.revision == revision
            && entry.key == *key
            && entry.probe.min_intrinsic_width.is_finite()
        {
            return Some(entry.probe.min_intrinsic_width);
        }
        None
    }

    /// Reuses a pending laid-out `Paragraph` from `pending_slot`/`pending_ring` (or builds
    /// and stashes one) for interactive text queries (`caret_at_point`, `caret_at_unit`,
    /// `selection_rects`, `word_range`) so back-to-back queries avoid duplicate paragraph builds.
    fn with_laid_out_paragraph<R>(
        &mut self,
        key: &MetricsKey,
        f: impl FnOnce(&Paragraph) -> R,
    ) -> R {
        self.sync_fonts();
        let revision = self.synced_revision;
        let content = ContentKey::from_metrics(key);
        let target_width = effective_layout_width(&key.style, f32::from_bits(key.max_width));
        let pending = if let Some(mut p) = self.take_pending_matching(revision, &content) {
            self.stats.note_pending_paragraph_hit();
            if target_width.to_bits() != p.laid_out_width_bits {
                p.paragraph.layout(target_width);
                self.stats.note_layout();
                p.laid_out_width_bits = target_width.to_bits();
                p.extracted = None;
                p.probe = None;
            }
            p
        } else {
            let (paragraph, span_ranges, layout_width) = self.build_paragraph(key);
            PendingParagraph {
                revision,
                content,
                laid_out_width_bits: layout_width.to_bits(),
                paragraph,
                span_ranges,
                probe: None,
                extracted: None,
            }
        };
        let result = f(&pending.paragraph);
        self.stash_pending(pending);
        result
    }

    fn take_or_build_pending(&mut self, key: &MetricsKey, content: &ContentKey) -> PendingReused {
        self.sync_fonts();
        let revision = self.synced_revision;
        let target_width = effective_layout_width(&key.style, f32::from_bits(key.max_width));
        if let Some(mut pending) = self.take_pending_matching(revision, content) {
            self.stats.note_pending_paragraph_hit();
            let old_width = f32::from_bits(pending.laid_out_width_bits);
            let can_skip_relayout = target_width.to_bits() == pending.laid_out_width_bits
                || pending.probe.is_some_and(|probe| {
                    crate::text::can_reuse_frozen(
                        &key.style,
                        probe.single_unwrapped,
                        probe.raw_width,
                        old_width,
                        target_width,
                    )
                });
            if !can_skip_relayout {
                pending.paragraph.layout(target_width);
                self.stats.note_layout();
                pending.laid_out_width_bits = target_width.to_bits();
                pending.extracted = None;
                pending.probe = None;
            }
            return PendingReused {
                paragraph: pending.paragraph,
                span_ranges: pending.span_ranges,
                reused_pending: true,
                extracted: pending.extracted,
                probe: pending.probe,
            };
        }
        let (paragraph, span_ranges, _) = self.build_paragraph(key);
        PendingReused {
            paragraph,
            span_ranges,
            reused_pending: false,
            extracted: None,
            probe: None,
        }
    }

    fn freeze_from_paragraph(
        &mut self,
        key: &MetricsKey,
        mut paragraph: Paragraph,
        span_ranges: Vec<std::ops::Range<usize>>,
        extracted: Option<ExtractedLines>,
        cached_probe: Option<ProbeMetrics>,
    ) -> (Arc<ParagraphMetrics>, ProbeMetrics) {
        let (lines, sk_line_y, probe, inline_placements) = match (extracted, cached_probe) {
            (Some((lines, sk_line_y)), Some(probe)) if key.inline_boxes.is_empty() => {
                (lines, sk_line_y, probe, Arc::from([]))
            }
            _ => {
                let font_size = clamp_font_size(f32::from_bits(key.font_size));
                let max_width = f32::from_bits(key.max_width);
                let line_metrics = paragraph.get_line_metrics();
                let (lines, sk_line_y, probe) = extract_lines_and_probe(
                    key,
                    &paragraph,
                    &line_metrics,
                    font_size,
                    max_width,
                    false,
                );
                let inline_placements = extract_inline_placements(
                    &key.text,
                    &paragraph,
                    &line_metrics,
                    &key.inline_boxes,
                    &lines,
                    &sk_line_y,
                );
                (lines, sk_line_y, probe, inline_placements)
            }
        };
        let shaped = (!key.text.is_empty()).then(|| {
            freeze_paragraph(
                &mut paragraph,
                &self.library,
                &mut self.typeface_face_cache,
                &mut self.scratch_glyph_boxes,
                &key.style,
                &key.spans,
                &span_ranges,
                &key.inline_boxes,
                &sk_line_y,
                [probe.size.width, probe.size.height],
                &mut self.stats,
            )
        });
        let shaped = shaped.flatten();
        let mut metrics = match shaped {
            Some(shaped) => {
                ParagraphMetrics::shaped(probe.size, Arc::from(lines), probe.first_baseline, shaped)
            }
            None => {
                ParagraphMetrics::with_baseline(probe.size, Arc::from(lines), probe.first_baseline)
            }
        };
        metrics.inline_placements = inline_placements;
        metrics.single_unwrapped = probe.single_unwrapped;
        (Arc::new(metrics), probe)
    }

    fn insert_metrics_cache(
        &mut self,
        revision: u64,
        key: &MetricsKey,
        content: &ContentKey,
        metrics: &Arc<ParagraphMetrics>,
    ) {
        if key.text.len() > MAX_CACHEABLE_TEXT {
            return;
        }
        let hash = metrics_hash(revision, key);
        let eligible_unwrapped = metrics.single_unwrapped
            && key.style.align == TextAlign::Left
            && !key.style.direction_rtl;
        let ch = eligible_unwrapped.then(|| content_hash(revision, content));
        let entry_bytes = approx_metrics_bytes(key, metrics);
        let entry = CachedParagraph {
            revision,
            key: key.clone(),
            metrics: Arc::clone(metrics),
            content_hash: ch,
        };
        let unwrapped = &mut self.unwrapped_frozen;
        let Some(evicted) = self
            .metrics_cache
            .insert(hash, entry, entry_bytes, |old_hash, old| {
                remove_unwrapped_frozen(unwrapped, old_hash, old);
            })
        else {
            return;
        };
        self.stats.evicted = self.stats.evicted.saturating_add(evicted);
        if let Some(ch) = ch {
            self.unwrapped_frozen.insert(
                ch,
                UnwrappedFrozenEntry {
                    revision,
                    metrics_hash: hash,
                    key: key.clone(),
                    metrics: Arc::clone(metrics),
                },
            );
        }
    }

    fn build_and_stash_probe(
        &mut self,
        key: &MetricsKey,
        content: &ContentKey,
        read_intrinsic: bool,
    ) -> ProbeMetrics {
        self.sync_fonts();
        let revision = self.synced_revision;
        let font_size = clamp_font_size(f32::from_bits(key.font_size));
        let max_width = f32::from_bits(key.max_width);
        let target_width = effective_layout_width(&key.style, max_width);
        let (paragraph, span_ranges, layout_width) =
            if let Some(mut pending) = self.take_pending_matching(revision, content) {
                self.stats.note_pending_paragraph_hit();
                let old_width = f32::from_bits(pending.laid_out_width_bits);
                let can_skip = target_width.to_bits() == pending.laid_out_width_bits
                    || pending.probe.is_some_and(|probe| {
                        crate::text::can_reuse_measurement(
                            probe.single_unwrapped,
                            probe.raw_width,
                            old_width,
                            target_width,
                        )
                    });
                if !can_skip {
                    pending.paragraph.layout(target_width);
                    self.stats.note_layout();
                    pending.laid_out_width_bits = target_width.to_bits();
                }
                (
                    pending.paragraph,
                    pending.span_ranges,
                    f32::from_bits(pending.laid_out_width_bits),
                )
            } else {
                self.stats.note_size(key.text.len());
                self.build_paragraph(key)
            };
        let line_metrics = paragraph.get_line_metrics();
        let (lines, sk_line_y, probe) = extract_lines_and_probe(
            key,
            &paragraph,
            &line_metrics,
            font_size,
            max_width,
            read_intrinsic,
        );
        self.insert_probe_cache(revision, key, content, probe);
        let extracted = key.inline_boxes.is_empty().then_some((lines, sk_line_y));
        self.stash_pending(PendingParagraph {
            revision,
            content: content.clone(),
            laid_out_width_bits: layout_width.to_bits(),
            paragraph,
            span_ranges,
            probe: Some(probe),
            extracted,
        });
        probe
    }
}

struct PendingReused {
    paragraph: Paragraph,
    span_ranges: Vec<std::ops::Range<usize>>,
    reused_pending: bool,
    extracted: Option<ExtractedLines>,
    probe: Option<ProbeMetrics>,
}

fn extract_lines_and_probe(
    key: &MetricsKey,
    paragraph: &Paragraph,
    line_metrics: &[skia_safe::textlayout::LineMetrics<'_>],
    font_size: f32,
    max_width: f32,
    read_intrinsic: bool,
) -> (Vec<TextLine>, Vec<(f32, f32)>, ProbeMetrics) {
    let mut lines = Vec::with_capacity(line_metrics.len());
    let mut sk_line_y = Vec::with_capacity(line_metrics.len());
    let mut cursor_y = 0.0_f32;
    for lm in line_metrics {
        let lm_height = f32_from_f64(lm.height);
        let line_h = if !key.inline_boxes.is_empty() {
            lm_height.max(resolved_line_height(&key.style, font_size, lm_height))
        } else {
            resolved_line_height(&key.style, font_size, lm_height)
        };
        let start = u32::try_from(lm.start_index).unwrap_or(u32::MAX);
        let end = u32::try_from(lm.end_index).unwrap_or(u32::MAX);
        let end_with_break = u32::try_from(lm.end_including_newline).unwrap_or(u32::MAX);
        let lm_ascent = f32_from_f64(lm.ascent);
        let sk_baseline = f32_from_f64(lm.baseline);
        let baseline = if lm_ascent > 0.0 {
            lm_ascent
        } else {
            (sk_baseline - cursor_y).max(0.0)
        };
        lines.push(TextLine {
            start,
            end,
            end_with_break,
            x: f32_from_f64(lm.left),
            y: cursor_y,
            w: f32_from_f64(lm.width),
            h: line_h,
            hard_break: lm.hard_break,
            baseline,
        });
        sk_line_y.push((sk_baseline, cursor_y + baseline));
        cursor_y += line_h;
    }

    let first_baseline = lines.first().map_or(0.0, |line| line.baseline);
    let raw_width = paragraph.longest_line().max(0.0);
    let width = match key.style.overflow {
        TextOverflow::Visible => raw_width,
        _ if lines.len() <= 1 => raw_width,
        _ => raw_width.min(max_width.max(0.0)),
    };
    let height = if lines.is_empty() {
        paragraph.height().max(0.0)
    } else {
        cursor_y
    };
    let total_utf16 = utf16_len(&key.text);
    let truncated = paragraph.did_exceed_max_lines()
        || (key.style.overflow == TextOverflow::Ellipsis
            && lines.last().is_some_and(|l| l.end_with_break < total_utf16));
    let trailing_hard_break = key.text.ends_with([
        '\n', '\r', '\u{000b}', '\u{000c}', '\u{0085}', '\u{2028}', '\u{2029}',
    ]);
    let single_unwrapped = lines.len() <= 1
        && !truncated
        && key.inline_boxes.is_empty()
        && lines.first().is_none_or(|l| {
            l.end_with_break >= total_utf16 && l.end_with_break == l.end && !trailing_hard_break
        });
    let min_intrinsic_width = if read_intrinsic {
        let min_w = paragraph.min_intrinsic_width();
        if min_w.is_finite() && min_w > 0.0 {
            min_w
        } else {
            raw_width
        }
    } else {
        f32::NAN
    };
    let probe = ProbeMetrics {
        size: TextSize { width, height },
        first_baseline,
        min_intrinsic_width,
        raw_width,
        line_count: u32::try_from(lines.len()).unwrap_or(u32::MAX),
        single_unwrapped,
    };
    (lines, sk_line_y, probe)
}

fn clamp_font_size(font_size: f32) -> f32 {
    if font_size.is_finite() && font_size > 0.0 {
        font_size.max(1.0)
    } else {
        1.0
    }
}

fn effective_layout_width(style: &TextStyle, max_width: f32) -> f32 {
    if !style.soft_wrap && style.overflow != TextOverflow::Ellipsis {
        f32::MAX
    } else if max_width.is_finite() && max_width >= 0.0 {
        max_width
    } else {
        f32::MAX
    }
}

fn map_align(align: TextAlign) -> SkTextAlign {
    match align {
        TextAlign::Left => SkTextAlign::Left,
        TextAlign::Center => SkTextAlign::Center,
        TextAlign::Right => SkTextAlign::Right,
    }
}

fn font_style(weight: u16, slant: FontSlant) -> FontStyle {
    let slant = match slant {
        FontSlant::Normal => Slant::Upright,
        FontSlant::Italic => Slant::Italic,
    };
    FontStyle::new(
        Weight::from(i32::from(weight.clamp(100, 900))),
        Width::NORMAL,
        slant,
    )
}

fn collect_families<'a>(requested: Option<&'a str>, registered: &'a [String]) -> Vec<&'a str> {
    let mut families = Vec::new();
    if let Some(requested) = requested {
        for part in requested
            .split(',')
            .map(|part| part.trim().trim_matches(|c| c == '"' || c == '\''))
            .filter(|part| !part.is_empty())
        {
            if !families.contains(&part) {
                families.push(part);
            }
        }
    }
    if registered.iter().any(|name| name == "Sans") && !families.contains(&"Sans") {
        families.push("Sans");
    }
    for name in registered {
        let name = name.as_str();
        if !families.contains(&name) {
            families.push(name);
        }
    }
    families
}

fn make_sk_text_style(
    style: &TextStyle,
    font_size: f32,
    registered_families: &[String],
    default_families: &[String],
) -> SkTextStyle {
    let mut ts = SkTextStyle::new();
    ts.set_font_size(font_size);
    ts.set_font_style(font_style(style.weight, style.slant));
    if let Some(requested) = style.family.as_deref() {
        let families = collect_families(Some(requested), registered_families);
        if !families.is_empty() {
            ts.set_font_families(&families);
        }
    } else if !default_families.is_empty() {
        ts.set_font_families(default_families);
    }
    if style.height.is_finite() && style.height > 0.0 {
        ts.set_height_override(true);
        ts.set_height(style.height);
    }
    if style.letter_spacing.is_finite() && style.letter_spacing != 0.0 {
        ts.set_letter_spacing(style.letter_spacing);
    }
    ts
}

fn placeholder_style(item: &InlineBoxKey) -> Option<PlaceholderStyle> {
    let width = f32::from_bits(item.width_bits);
    let height = f32::from_bits(item.height_bits);
    let baseline = item.baseline_bits.map(f32::from_bits);
    if !width.is_finite()
        || !height.is_finite()
        || width < 0.0
        || height < 0.0
        || baseline.is_some_and(|value| !value.is_finite())
    {
        return None;
    }
    let alignment = match item.align {
        InlineAlign::Baseline => PlaceholderAlignment::Baseline,
        InlineAlign::Middle => PlaceholderAlignment::Middle,
        InlineAlign::Top | InlineAlign::TextTop => PlaceholderAlignment::Top,
        InlineAlign::Bottom | InlineAlign::TextBottom => PlaceholderAlignment::Bottom,
    };
    let baseline_offset = baseline.unwrap_or(height);
    Some(PlaceholderStyle {
        width,
        height,
        alignment,
        baseline: TextBaseline::Alphabetic,
        baseline_offset,
    })
}

fn add_segment_with_placeholders(
    builder: &mut ParagraphBuilder,
    full_text: &str,
    range: std::ops::Range<usize>,
    boxes: &[InlineBoxKey],
    cursor_box: &mut usize,
) {
    let mut pos = range.start;
    while *cursor_box < boxes.len() {
        let item = &boxes[*cursor_box];
        if item.byte_index >= range.end {
            break;
        }
        if item.byte_index >= pos
            && full_text
                .get(item.byte_index..)
                .is_some_and(|rest| rest.starts_with('\u{fffc}'))
        {
            if item.byte_index > pos {
                builder.add_text(&full_text[pos..item.byte_index]);
            }
            if let Some(ph) = placeholder_style(item) {
                builder.add_placeholder(&ph);
            } else {
                builder.add_text("\u{fffc}");
            }
            pos = item.byte_index + '\u{fffc}'.len_utf8();
        }
        *cursor_box += 1;
    }
    if pos < range.end {
        builder.add_text(&full_text[pos..range.end]);
    }
}

fn populate_builder(
    builder: &mut ParagraphBuilder,
    key: &MetricsKey,
    font_size: f32,
    registered_families: &[String],
    default_families: &[String],
) -> Vec<std::ops::Range<usize>> {
    if key.inline_boxes.is_empty() && key.spans.is_empty() {
        builder.add_text(&key.text);
        return Vec::new();
    }

    let mut boxes: Vec<InlineBoxKey> = key.inline_boxes.iter().copied().collect();
    boxes.sort_by_key(|item| item.byte_index);
    let mut cursor_box = 0usize;

    if key.spans.is_empty() {
        add_segment_with_placeholders(
            builder,
            &key.text,
            0..key.text.len(),
            &boxes,
            &mut cursor_box,
        );
        return Vec::new();
    }

    let mut span_ranges = Vec::with_capacity(key.spans.len());
    let mut offset = 0usize;
    for span in key.spans.iter() {
        let end = offset.saturating_add(span.utf8.len()).min(key.text.len());
        span_ranges.push(offset..end);
        let mut span_style =
            make_sk_text_style(&key.style, font_size, registered_families, default_families);
        let span_family = (!span.family.is_empty()).then_some(span.family.as_ref());
        let requested = span_family.or(key.style.family.as_deref());
        if let Some(requested) = requested {
            let families = collect_families(Some(requested), registered_families);
            if !families.is_empty() {
                span_style.set_font_families(&families);
            }
        } else if !default_families.is_empty() {
            span_style.set_font_families(default_families);
        }
        span_style.set_font_style(font_style(span.weight, key.style.slant));
        builder.push_style(&span_style);
        add_segment_with_placeholders(builder, &key.text, offset..end, &boxes, &mut cursor_box);
        builder.pop();
        offset = end;
    }
    span_ranges
}

fn extract_inline_placements(
    full_text: &str,
    paragraph: &Paragraph,
    line_metrics: &[skia_safe::textlayout::LineMetrics<'_>],
    boxes: &[InlineBoxKey],
    lines: &[TextLine],
    sk_line_y: &[(f32, f32)],
) -> Arc<[InlinePlacement]> {
    if boxes.is_empty() {
        return Arc::from([]);
    }
    let rects = paragraph.get_rects_for_placeholders();
    let max_visible_utf16 = line_metrics.last().map_or(0, |lm| {
        u32::try_from(lm.end_including_newline.max(lm.end_index)).unwrap_or(u32::MAX)
    });

    // Collect boxes in insertion order matched to SkParagraph's placeholder rects.
    let mut placements = Vec::with_capacity(boxes.len());
    let mut rect_idx = 0usize;
    for item in boxes {
        let valid_item = placeholder_style(item).is_some();
        let on_visible_line = utf8_to_utf16_offset(full_text, item.byte_index) < max_visible_utf16;
        let rect = if valid_item {
            let found = rects.get(rect_idx).map(|tb| tb.rect);
            rect_idx += 1;
            found
        } else {
            None
        };
        if let Some(rect) = rect
            && on_visible_line
            && rect.width() > 0.0
            && rect.height() > 0.0
        {
            // Adjust Y if custom line height shifted the line relative to Skia's internal Y.
            let mut dy = 0.0_f32;
            let center_y = rect.center_y();
            for (line_idx, (sk_base, out_base)) in sk_line_y.iter().enumerate() {
                if let Some(lm) = line_metrics.get(line_idx) {
                    let top = f32_from_f64(lm.baseline - lm.ascent);
                    let bottom = f32_from_f64(lm.baseline + lm.descent);
                    if center_y >= top - 1.0 && center_y <= bottom + 1.0 {
                        let _ = lines.get(line_idx);
                        dy = out_base - sk_base;
                        break;
                    }
                }
            }
            placements.push(InlinePlacement {
                id: item.id,
                x: rect.left,
                y: rect.top + dy,
                w: rect.width(),
                h: rect.height(),
                hidden: false,
            });
        } else {
            placements.push(InlinePlacement {
                id: item.id,
                x: 0.0,
                y: 0.0,
                w: 0.0,
                h: 0.0,
                hidden: true,
            });
        }
    }
    Arc::from(placements)
}

#[expect(
    clippy::too_many_arguments,
    reason = "freezing SkParagraph runs combines line metrics, span ranges, inline boxes, and font caches"
)]
fn freeze_paragraph(
    paragraph: &mut Paragraph,
    library: &FontLibrary,
    face_cache: &mut FxHashMap<u32, Arc<FontFaceId>>,
    glyph_boxes: &mut Vec<skia_safe::Rect>,
    style: &TextStyle,
    spans: &[SpanMetrics],
    span_ranges: &[std::ops::Range<usize>],
    inline_boxes: &[InlineBoxKey],
    sk_line_y: &[(f32, f32)],
    size: [f32; 2],
    stats: &mut ShapeStats,
) -> Option<Arc<ShapedParagraph>> {
    stats.note_freeze_call();
    struct CollectedRun {
        line_index: usize,
        face: Arc<FontFaceId>,
        font_size: f32,
        embolden: bool,
        skew_degrees: Option<f32>,
        ascent: f32,
        descent: f32,
        underline_offset: f32,
        underline_thickness: f32,
        strike_offset: f32,
        strike_thickness: f32,
        span_index: Option<u32>,
        baseline: f32,
        min_x: f32,
        max_x: f32,
        glyphs: Vec<PositionedGlyph>,
    }

    let mut collected: Vec<CollectedRun> = Vec::new();
    let mut ink_bounds = PaintBounds::Empty;
    let placeholder_starts: Vec<u32> = inline_boxes
        .iter()
        .filter_map(|item| u32::try_from(item.byte_index).ok())
        .collect();

    paragraph.visit(|line_index, info| {
        let Some(info) = info else {
            return;
        };
        let count = info.count();
        if count == 0 {
            return;
        }
        let font = info.font();
        let typeface = font.typeface();
        let face = resolve_face_id(library, face_cache, &typeface);
        let font_size = font.size().max(1.0);
        let embolden = font.is_embolden();
        let skew_degrees =
            (font.skew_x().abs() > 1e-4).then(|| (-font.skew_x()).atan().to_degrees());
        let (_, fm) = font.metrics();
        let ascent = (-fm.ascent).max(font_size * 0.8);
        let descent = fm.descent.max(font_size * 0.2);
        let underline_thickness = fm
            .underline_thickness()
            .filter(|&v| v > 0.0)
            .unwrap_or((font_size * 0.075).max(1.0));
        let underline_offset = fm
            .underline_position()
            .filter(|v| v.is_finite() && *v != 0.0)
            .unwrap_or(font_size * 0.14);
        let strike_thickness = fm
            .strikeout_thickness()
            .filter(|&v| v > 0.0)
            .unwrap_or((font_size * 0.075).max(1.0));
        let strike_offset = fm
            .strikeout_position()
            .filter(|v| v.is_finite() && *v != 0.0)
            .unwrap_or(-font_size * 0.30);

        let origin = info.origin();
        let dy_adjust = sk_line_y
            .get(line_index)
            .map_or(0.0, |(sk_base, out_base)| out_base - sk_base);
        let baseline = origin.y + dy_adjust;
        let run_min_x = origin.x;
        let run_max_x = origin.x + info.advance_x();

        let glyphs = info.glyphs();
        let positions = info.positions();
        let utf8_starts = info.utf8_starts();
        if glyph_boxes.len() < count {
            glyph_boxes.resize(count, skia_safe::Rect::new_empty());
        }
        font.get_bounds(glyphs, &mut glyph_boxes[..count], None);
        let bold_pad = if embolden {
            (font_size * 0.08).max(1.0)
        } else {
            0.0
        };
        let oblique_pad = if skew_degrees.is_some() {
            (ascent.max(descent) * 0.35).max(1.0)
        } else {
            0.0
        };

        let last_visible_span = span_ranges.len().checked_sub(1);
        let mut active_span: Option<Option<u32>> = None;
        let mut active_glyphs: Vec<PositionedGlyph> = Vec::new();

        let flush_group = |collected: &mut Vec<CollectedRun>,
                           span_index: Option<u32>,
                           group_glyphs: &mut Vec<PositionedGlyph>| {
            if group_glyphs.is_empty() {
                return;
            }
            let min_x = group_glyphs
                .first()
                .map_or(run_min_x, |g| g.x)
                .min(run_min_x);
            let max_x = run_max_x.max(min_x);
            collected.push(CollectedRun {
                line_index,
                face: Arc::clone(&face),
                font_size,
                embolden,
                skew_degrees,
                ascent,
                descent,
                underline_offset,
                underline_thickness,
                strike_offset,
                strike_thickness,
                span_index,
                baseline,
                min_x,
                max_x,
                glyphs: std::mem::take(group_glyphs),
            });
        };

        for idx in 0..count {
            let utf8_byte = utf8_starts.get(idx).copied().unwrap_or(u32::MAX);
            if placeholder_starts.contains(&utf8_byte) {
                continue;
            }
            let span_index = if span_ranges.is_empty() {
                None
            } else {
                let b = usize::try_from(utf8_byte).unwrap_or(usize::MAX);
                let found = span_ranges
                    .iter()
                    .position(|range| b >= range.start && b < range.end)
                    .or(last_visible_span);
                found.and_then(|i| u32::try_from(i).ok())
            };

            if active_span != Some(span_index) {
                if let Some(prev_span) = active_span {
                    flush_group(&mut collected, prev_span, &mut active_glyphs);
                }
                active_span = Some(span_index);
            }
            let pos = positions[idx];
            let gx = origin.x + pos.x;
            let gy = origin.y + pos.y + dy_adjust;
            let gb = glyph_boxes[idx];
            if gb.width() > 0.0 && gb.height() > 0.0 {
                ink_bounds = ink_bounds.union(PaintBounds::from_minmax(
                    gx + gb.left - bold_pad - oblique_pad,
                    gy + gb.top - bold_pad,
                    gx + gb.right + bold_pad + oblique_pad,
                    gy + gb.bottom + bold_pad,
                ));
            }
            active_glyphs.push(PositionedGlyph {
                id: glyphs[idx],
                x: gx,
                y: gy,
            });
        }
        // Conservative run box fallback covers spaces, color emoji, and fallback faces
        // whose `font.get_bounds` can under-report or return empty bounds.
        if !collected.is_empty() || !active_glyphs.is_empty() {
            ink_bounds = ink_bounds.union(PaintBounds::from_minmax(
                run_min_x - bold_pad - oblique_pad,
                baseline - ascent - bold_pad,
                run_max_x + bold_pad + oblique_pad,
                baseline + descent + bold_pad,
            ));
        }
        if let Some(prev_span) = active_span {
            flush_group(&mut collected, prev_span, &mut active_glyphs);
        }
    });

    if collected.is_empty() {
        return None;
    }

    // Compute shared `(line_index, span_index)` bounds so gradients span fallback runs smoothly.
    // Skip the hash map allocation for the common single-run case.
    let line_span_extents = if collected.len() > 1 {
        let mut extents: FxHashMap<(usize, Option<u32>), [f32; 4]> = FxHashMap::default();
        for item in &collected {
            let entry = extents
                .entry((item.line_index, item.span_index))
                .or_insert([
                    item.min_x,
                    item.baseline - item.ascent,
                    item.max_x,
                    item.baseline + item.descent,
                ]);
            entry[0] = entry[0].min(item.min_x);
            entry[1] = entry[1].min(item.baseline - item.ascent);
            entry[2] = entry[2].max(item.max_x);
            entry[3] = entry[3].max(item.baseline + item.descent);
        }
        Some(extents)
    } else {
        None
    };

    let mut runs = Vec::with_capacity(collected.len());
    let mut decorations = Vec::new();
    for item in collected {
        let [bx0, by0, bx1, by1] = line_span_extents
            .as_ref()
            .and_then(|extents| extents.get(&(item.line_index, item.span_index)).copied())
            .unwrap_or([
                item.min_x,
                item.baseline - item.ascent,
                item.max_x,
                item.baseline + item.descent,
            ]);
        let span_bounds = [bx0, by0, (bx1 - bx0).max(0.0), (by1 - by0).max(0.0)];

        let (underline, line_through) = match item.span_index {
            Some(idx) => spans
                .get(idx as usize)
                .map_or((style.underline, style.line_through), |span| {
                    (span.underline, span.line_through)
                }),
            None => (style.underline, style.line_through),
        };
        let width = (item.max_x - item.min_x).max(0.0);
        let thickness = style
            .decoration_thickness
            .filter(|t| t.is_finite() && *t > 0.0);
        if underline && width > 0.0 {
            let h = thickness.unwrap_or(item.underline_thickness);
            let offset = style
                .underline_offset
                .filter(|v| v.is_finite())
                .unwrap_or(0.0);
            decorations.push(DecorationLine {
                rect: [
                    item.min_x,
                    item.baseline + item.underline_offset + offset - h * 0.5,
                    width,
                    h,
                ],
                span_index: item.span_index,
                span_bounds,
                style: style.decoration_style,
                color: style.decoration_color,
            });
        }
        if line_through && width > 0.0 {
            let h = thickness.unwrap_or(item.strike_thickness);
            decorations.push(DecorationLine {
                rect: [
                    item.min_x,
                    item.baseline + item.strike_offset - h * 0.5,
                    width,
                    h,
                ],
                span_index: item.span_index,
                span_bounds,
                style: if style.decoration_style == TextDecorationStyle::Wavy {
                    TextDecorationStyle::Solid
                } else {
                    style.decoration_style
                },
                color: style.decoration_color,
            });
        }

        runs.push(ShapedRun {
            face: item.face,
            font_size: item.font_size,
            normalized_coords: Box::new([]),
            embolden: item.embolden,
            skew_degrees: item.skew_degrees,
            span_index: item.span_index,
            span_bounds,
            glyphs: item.glyphs.into_boxed_slice(),
        });
    }

    for dec in &decorations {
        let base = PaintBounds::from_rect(dec.rect);
        let expanded = if dec.style == TextDecorationStyle::Wavy {
            base.expand(dec.rect[3].max(2.0))
        } else {
            base.expand(0.5)
        };
        ink_bounds = ink_bounds.union(expanded);
    }
    // 1.5pt conservative margin covers AA edges and device glyph snapping.
    let ink_bounds = ink_bounds.expand(1.5);

    Some(Arc::new(ShapedParagraph {
        id: ShapedParagraph::next_id(),
        size,
        ink_bounds,
        runs: runs.into_boxed_slice(),
        decorations: decorations.into_boxed_slice(),
    }))
}

fn utf8_to_utf16_offset(text: &str, byte_offset: usize) -> u32 {
    let clamped = text.floor_char_boundary(byte_offset.min(text.len()));
    u32::try_from(text[..clamped].encode_utf16().count()).unwrap_or(u32::MAX)
}

fn utf16_len(text: &str) -> u32 {
    u32::try_from(text.encode_utf16().count()).unwrap_or(u32::MAX)
}

fn f32_from_f64(value: f64) -> f32 {
    #[expect(
        clippy::cast_possible_truncation,
        reason = "Skia paragraph line metrics fit within f32 scene coordinates"
    )]
    {
        value as f32
    }
}

fn metrics_hash(revision: u64, key: &MetricsKey) -> u64 {
    FxBuildHasher.hash_one((revision, key))
}

fn content_hash(revision: u64, content: &ContentKey) -> u64 {
    FxBuildHasher.hash_one((revision, content))
}

fn canvas_hash(revision: u64, text: &str, style: &TextStyle, font_size_bits: u32) -> u64 {
    FxBuildHasher.hash_one((revision, text, style, font_size_bits))
}

impl Shaper for SkiaShaper {
    fn end_frame(&mut self) {
        self.pending_slot = None;
        self.pending_ring.clear();
    }

    fn touch(&mut self, key: &MetricsKey) {
        if key.text.len() > MAX_CACHEABLE_TEXT {
            return;
        }
        let revision = self.synced_revision;
        let hash = metrics_hash(revision, key);
        if self
            .metrics_cache
            .peek(&hash)
            .is_some_and(|entry| entry.revision == revision && entry.key == *key)
        {
            self.metrics_cache.touch(&hash);
        }
        if self
            .probe_cache
            .peek(&hash)
            .is_some_and(|entry| entry.revision == revision && entry.key == *key)
        {
            self.probe_cache.touch(&hash);
        }
    }

    fn measure_cache_counts(&self) -> (u32, u32) {
        (self.stats.measure_hit, self.stats.measure_miss)
    }

    fn register_font(&mut self, family: &str, bytes: &[u8]) -> bool {
        self.register(family, bytes)
    }

    #[cfg(debug_assertions)]
    fn unregister_dev_font(&mut self, family: &str) {
        self.library.unregister(family);
        let invalidated = self.clear_caches().max(1);
        self.stats.registration_invalidated = self
            .stats
            .registration_invalidated
            .saturating_add(invalidated);
    }

    fn register_shared_font(&mut self, family: &str, bytes: Arc<[u8]>) -> bool {
        self.register_shared(family, bytes)
    }

    fn metrics(&mut self, key: &MetricsKey) -> Arc<ParagraphMetrics> {
        self.sync_fonts();
        let revision = self.synced_revision;
        let cacheable = key.text.len() <= MAX_CACHEABLE_TEXT;
        if cacheable {
            let hash = metrics_hash(revision, key);
            if let Some(entry) = self.metrics_cache.get(&hash)
                && entry.revision == revision
                && entry.key == *key
            {
                self.stats.note_freeze(true);
                return Arc::clone(&entry.metrics);
            }
        }

        let content = ContentKey::from_metrics(key);
        if cacheable {
            let ch = content_hash(revision, &content);
            if let Some(entry) = self.unwrapped_frozen.get(&ch)
                && entry.revision == revision
                && entry.key.text == content.text
                && entry.key.style == content.style
                && entry.key.spans == content.spans
                && entry.key.font_size == content.font_size
                && entry.key.inline_boxes == content.inline_boxes
                && crate::text::can_reuse_frozen(
                    &key.style,
                    entry.metrics.single_unwrapped,
                    entry.metrics.size.width,
                    f32::from_bits(entry.key.max_width),
                    f32::from_bits(key.max_width),
                )
            {
                let metrics = Arc::clone(&entry.metrics);
                let mh = entry.metrics_hash;
                self.metrics_cache.touch(&mh);
                self.stats.note_freeze(true);
                self.stats.note_frozen_cross_width_hit();
                return metrics;
            }
        }

        self.stats.note_freeze(false);
        let reused = self.take_or_build_pending(key, &content);
        if !reused.reused_pending {
            self.stats.note_size(key.text.len());
        }
        let (metrics, probe) = self.freeze_from_paragraph(
            key,
            reused.paragraph,
            reused.span_ranges,
            reused.extracted,
            reused.probe,
        );
        if cacheable {
            self.insert_metrics_cache(revision, key, &content, &metrics);
            if !reused.reused_pending && self.lookup_probe_exact(revision, key).is_none() {
                self.insert_probe_cache(revision, key, &content, probe);
            }
        }
        metrics
    }

    fn measure_size(&mut self, key: &MetricsKey) -> (TextSize, f32) {
        let (size, baseline, _) = self.measure_size_probe(key);
        (size, baseline)
    }

    fn measure_size_probe(&mut self, key: &MetricsKey) -> (TextSize, f32, bool) {
        self.sync_fonts();
        let revision = self.synced_revision;
        let cacheable = key.text.len() <= MAX_CACHEABLE_TEXT;
        if cacheable {
            let hash = metrics_hash(revision, key);
            if let Some(entry) = self.metrics_cache.get(&hash)
                && entry.revision == revision
                && entry.key == *key
            {
                self.stats.note_shape(true);
                return (
                    entry.metrics.size,
                    entry.metrics.first_baseline(),
                    entry.metrics.single_unwrapped,
                );
            }
            if let Some(probe) = self.lookup_probe_exact(revision, key) {
                self.stats.note_shape(true);
                return (probe.size, probe.first_baseline, probe.single_unwrapped);
            }
        }

        let content = ContentKey::from_metrics(key);
        if cacheable {
            let ch = content_hash(revision, &content);
            let new_max = f32::from_bits(key.max_width);
            if let Some(entry) = self.unwrapped_probe.get(&ch)
                && entry.revision == revision
                && entry.content == content
                && crate::text::can_reuse_measurement(
                    entry.probe.single_unwrapped,
                    entry.probe.raw_width,
                    f32::from_bits(entry.old_max_bits),
                    new_max,
                )
            {
                let result = (
                    entry.probe.size,
                    entry.probe.first_baseline,
                    entry.probe.single_unwrapped,
                );
                let mh = entry.metrics_hash;
                self.probe_cache.touch(&mh);
                self.stats.note_shape(true);
                self.stats.note_probe_cross_width_hit();
                return result;
            }
            if let Some(entry) = self.unwrapped_frozen.get(&ch)
                && entry.revision == revision
                && entry.key.text == content.text
                && entry.key.style == content.style
                && entry.key.spans == content.spans
                && entry.key.font_size == content.font_size
                && entry.key.inline_boxes == content.inline_boxes
                && crate::text::can_reuse_measurement(
                    entry.metrics.single_unwrapped,
                    entry.metrics.size.width,
                    f32::from_bits(entry.key.max_width),
                    new_max,
                )
            {
                let result = (
                    entry.metrics.size,
                    entry.metrics.first_baseline(),
                    entry.metrics.single_unwrapped,
                );
                let mh = entry.metrics_hash;
                self.metrics_cache.touch(&mh);
                self.stats.note_shape(true);
                self.stats.note_probe_cross_width_hit();
                return result;
            }
        }

        self.stats.note_shape(false);
        let probe = self.build_and_stash_probe(key, &content, false);
        (probe.size, probe.first_baseline, probe.single_unwrapped)
    }

    fn measure_min_content(&mut self, key: &MetricsKey) -> (f32, TextSize, f32) {
        let (min_w, size, baseline, _) = self.measure_min_content_probe(key);
        (min_w, size, baseline)
    }

    fn measure_min_content_probe(&mut self, key: &MetricsKey) -> (f32, TextSize, f32, bool) {
        self.sync_fonts();
        let revision = self.synced_revision;
        let content = ContentKey::from_metrics(key);
        if key.text.len() <= MAX_CACHEABLE_TEXT
            && let Some(probe) = self.lookup_probe_exact(revision, key)
            && probe.min_intrinsic_width.is_finite()
        {
            self.stats.note_shape(true);
            return (
                probe.min_intrinsic_width,
                probe.size,
                probe.first_baseline,
                probe.single_unwrapped,
            );
        }

        if key.style.soft_wrap {
            self.stats.note_shape(false);
            let probe = self.build_and_stash_probe(key, &content, true);
            return (
                probe.min_intrinsic_width,
                probe.size,
                probe.first_baseline,
                probe.single_unwrapped,
            );
        }

        let min_w = self.intrinsic_width(key);
        let (size, baseline, single_unwrapped) = self.measure_size_probe(key);
        if key.text.len() <= MAX_CACHEABLE_TEXT {
            let hash = metrics_hash(revision, key);
            if let Some(entry) = self.probe_cache.get_mut(&hash)
                && entry.revision == revision
                && entry.key == *key
            {
                entry.probe.min_intrinsic_width = min_w;
                if let Some(ch) = entry.content_hash
                    && let Some(u) = self.unwrapped_probe.get_mut(&ch)
                    && u.metrics_hash == hash
                {
                    u.probe.min_intrinsic_width = min_w;
                }
            }
        }
        (min_w, size, baseline, single_unwrapped)
    }

    fn intrinsic_width(&mut self, key: &MetricsKey) -> f32 {
        self.sync_fonts();
        let revision = self.synced_revision;
        let content = ContentKey::from_metrics(key);
        if key.text.len() <= MAX_CACHEABLE_TEXT
            && let Some(min_w) = self.lookup_intrinsic_cached(revision, &content, key)
        {
            self.stats.note_shape(true);
            return min_w;
        }
        self.stats.note_shape(false);
        if key.style.soft_wrap {
            let probe = self.build_and_stash_probe(key, &content, true);
            return probe.min_intrinsic_width;
        }
        let mut unbounded = key.clone();
        unbounded.max_width = f32::MAX.to_bits();
        unbounded.style = Arc::new(TextStyle {
            soft_wrap: true,
            ..(*key.style).clone()
        });
        let (paragraph, _, _) = self.build_paragraph(&unbounded);
        let min_w = paragraph.min_intrinsic_width();
        if min_w.is_finite() && min_w > 0.0 {
            min_w
        } else {
            paragraph.longest_line().max(0.0)
        }
    }

    fn min_content_metrics(&mut self, key: &MetricsKey) -> (f32, Arc<ParagraphMetrics>) {
        let width = self.intrinsic_width(key);
        let metrics = self.metrics(key);
        (width, metrics)
    }

    fn caret_at_unit(&mut self, key: &MetricsKey, unit: u32, affinity: Affinity) -> Caret {
        let font_size = clamp_font_size(f32::from_bits(key.font_size));
        let max_unit = utf16_len(&key.text);
        let unit = unit.min(max_unit);
        let metrics = self.metrics(key);

        if metrics.lines.is_empty() || key.text.is_empty() {
            let line = metrics.lines.first();
            let (x, y, h) = line.map_or((0.0, 0.0, font_size * 1.2), |l| (l.x, l.y, l.h));
            return Caret {
                unit: 0,
                x,
                y,
                w: 1.0,
                h,
                affinity,
            };
        }

        let line = metrics
            .lines
            .iter()
            .find(|line| {
                if affinity == Affinity::Upstream {
                    unit > line.start && unit <= line.end
                } else {
                    unit >= line.start && unit < line.end
                }
            })
            .or_else(|| {
                metrics
                    .lines
                    .iter()
                    .find(|line| unit >= line.start && unit <= line.end)
            })
            .unwrap_or(&metrics.lines[metrics.lines.len() - 1]);

        let clamped_unit = unit.clamp(line.start, line.end);
        let unit_usize = clamped_unit as usize;
        let line_start = line.start;
        let line_end = line.end;
        let line_x = line.x;
        let line_y = line.y;
        let line_w = line.w;
        let line_h = line.h;

        let x = if clamped_unit == line_start {
            if key.style.direction_rtl {
                line_x + line_w
            } else {
                line_x
            }
        } else {
            self.with_laid_out_paragraph(key, |paragraph| {
                if clamped_unit >= line_end {
                    let boxes = paragraph.get_rects_for_range(
                        unit_usize.saturating_sub(1)..unit_usize,
                        RectHeightStyle::Tight,
                        RectWidthStyle::Tight,
                    );
                    if let Some(tb) = boxes.last() {
                        if tb.direct == SkTextDirection::RTL {
                            tb.rect.left
                        } else {
                            tb.rect.right
                        }
                    } else if key.style.direction_rtl {
                        line_x
                    } else {
                        line_x + line_w
                    }
                } else {
                    let boxes = paragraph.get_rects_for_range(
                        unit_usize..unit_usize.saturating_add(1),
                        RectHeightStyle::Tight,
                        RectWidthStyle::Tight,
                    );
                    if let Some(tb) = boxes.first() {
                        if tb.direct == SkTextDirection::RTL {
                            tb.rect.right
                        } else {
                            tb.rect.left
                        }
                    } else {
                        let prev_boxes = paragraph.get_rects_for_range(
                            unit_usize.saturating_sub(1)..unit_usize,
                            RectHeightStyle::Tight,
                            RectWidthStyle::Tight,
                        );
                        prev_boxes.last().map_or(line_x, |tb| tb.rect.right)
                    }
                }
            })
        };

        Caret {
            unit: clamped_unit,
            x,
            y: line_y,
            w: 1.0,
            h: line_h.max(font_size * 1.2),
            affinity,
        }
    }

    fn caret_at_point(&mut self, key: &MetricsKey, x: f32, y: f32) -> Caret {
        if key.text.is_empty() {
            return self.caret_at_unit(key, 0, Affinity::Downstream);
        }
        let PositionWithAffinity { position, affinity } = self
            .with_laid_out_paragraph(key, |paragraph| {
                paragraph.get_glyph_position_at_coordinate((x, y))
            });
        let unit = u32::try_from(position.max(0))
            .unwrap_or(0)
            .min(utf16_len(&key.text));
        let affinity = match affinity {
            SkAffinity::Upstream => Affinity::Upstream,
            SkAffinity::Downstream => Affinity::Downstream,
        };
        self.caret_at_unit(key, unit, affinity)
    }

    fn selection_rects(&mut self, key: &MetricsKey, start: u32, end: u32) -> Vec<EngineRect> {
        let max_unit = utf16_len(&key.text);
        let start = start.min(max_unit);
        let end = end.min(max_unit);
        if start >= end || key.text.is_empty() {
            return Vec::new();
        }
        let boxes = self.with_laid_out_paragraph(key, |paragraph| {
            paragraph.get_rects_for_range(
                (start as usize)..(end as usize),
                RectHeightStyle::Max,
                RectWidthStyle::Tight,
            )
        });
        boxes
            .into_iter()
            .filter_map(|tb| {
                let w = tb.rect.width();
                let h = tb.rect.height();
                (h > 0.0).then_some(EngineRect {
                    x: tb.rect.left,
                    y: tb.rect.top,
                    w: w.max(1.0),
                    h,
                })
            })
            .collect()
    }

    fn word_range(&mut self, key: &MetricsKey, unit: u32) -> (u32, u32) {
        if key.text.is_empty() {
            return (0, 0);
        }
        let max_unit = utf16_len(&key.text);
        let clamped = unit.min(max_unit);
        let range =
            self.with_laid_out_paragraph(key, |paragraph| paragraph.get_word_boundary(clamped));
        (
            u32::try_from(range.start).unwrap_or(0).min(max_unit),
            u32::try_from(range.end).unwrap_or(max_unit).min(max_unit),
        )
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
        size: f32,
    ) -> Option<CanvasTextLayout> {
        if !size.is_finite() || size <= 0.0 {
            return None;
        }
        self.sync_fonts();
        let revision = self.synced_revision;
        let size_bits = size.to_bits();
        let cacheable = text.len() <= CANVAS_MAX_TEXT;
        if cacheable {
            let hash = canvas_hash(revision, text, style, size_bits);
            if let Some(entry) = self.canvas_cache.get(&hash)
                && entry.revision == revision
                && entry.font_size_bits == size_bits
                && entry.text.as_ref() == text
                && entry.style == *style
            {
                return Some(entry.layout.clone());
            }
        }

        let probe_style = Arc::new(TextStyle {
            max_lines: None,
            soft_wrap: false,
            overflow: TextOverflow::Visible,
            ..style.clone()
        });
        let measure_text: Arc<str> = if text.is_empty() {
            Arc::from(" ")
        } else {
            Arc::from(text)
        };
        let key = crate::text::metrics_key(measure_text, probe_style, &[], size, f32::MAX);
        let para_metrics = self.metrics(&key);
        let ascent = para_metrics
            .lines
            .first()
            .map_or(size * 0.8, |l| l.baseline)
            .max(0.0);
        let line_h = para_metrics
            .lines
            .first()
            .map_or(size * 1.2, |l| l.h)
            .max(ascent);
        let descent = (line_h - ascent).max(0.0);
        let layout = CanvasTextLayout {
            metrics: CanvasMetrics {
                width: if text.is_empty() {
                    0.0
                } else {
                    para_metrics.size.width
                },
                ascent,
                descent,
            },
            shaped: if text.is_empty() {
                None
            } else {
                para_metrics.shaped.clone()
            },
        };

        if cacheable {
            let hash = canvas_hash(revision, text, style, size_bits);
            if let Some(evicted) = self.canvas_cache.insert(
                hash,
                CachedCanvas {
                    revision,
                    text: Arc::from(text),
                    style: style.clone(),
                    font_size_bits: size_bits,
                    layout: layout.clone(),
                },
                1,
                |_, _| {},
            ) {
                self.stats.evicted = self.stats.evicted.saturating_add(evicted);
            }
        }
        Some(layout)
    }
}

#[cfg(test)]
mod tests {
    use crate::text::{InlineAlign, InlineBoxKey, metrics_key};

    use super::*;
    use crate::raster::DEFAULT_SANS_FONT;

    fn test_shaper() -> SkiaShaper {
        let mut shaper = SkiaShaper::new(FontLibrary::new());
        assert!(shaper.register("Sans", DEFAULT_SANS_FONT));
        shaper
    }

    #[test]
    fn metrics_freeze_glyphs_decorations_and_cache() {
        let mut shaper = test_shaper();
        let style = Arc::new(TextStyle {
            family: Some("Sans".to_owned()),
            underline: true,
            line_through: true,
            slant: FontSlant::Italic,
            weight: 700,
            ..TextStyle::default()
        });
        let key = metrics_key(
            Arc::from("Hello Skia"),
            Arc::clone(&style),
            &[],
            18.0,
            300.0,
        );
        let first = shaper.metrics(&key);
        let shaped = first.shaped.as_ref();
        assert!(shaped.is_some());
        let Some(shaped) = shaped else {
            return;
        };
        assert!(!shaped.is_empty());
        assert!(!shaped.decorations.is_empty());
        assert_eq!((shaper.stats.paint_hit, shaper.stats.paint_miss), (0, 1));
        assert_eq!(shaper.stats.built, 1);
        assert_eq!(shaper.stats.freeze_calls, 1);

        let second = shaper.metrics(&key);
        assert_eq!(first, second);
        assert_eq!((shaper.stats.paint_hit, shaper.stats.paint_miss), (1, 1));
        assert_eq!(shaper.stats.built, 1);
        assert_eq!(shaper.stats.freeze_calls, 1);

        let (size, baseline, unwrapped) = shaper.measure_size_probe(&key);
        assert_eq!(size, first.size);
        assert_eq!(baseline, first.first_baseline());
        assert_eq!(unwrapped, first.single_unwrapped);
        assert_eq!(shaper.measure_cache_counts(), (1, 0));
    }

    #[test]
    fn caret_and_selection_work_with_multibyte_and_emoji_utf16() {
        let mut shaper = test_shaper();
        let style = Arc::new(TextStyle::default());
        // "A" (1) + "你" (1) + "👋" (2) + "Z" (1) => 5 UTF-16 units
        let key = metrics_key(Arc::from("A你👋Z"), style, &[], 16.0, 200.0);
        let c0 = shaper.caret_at_unit(&key, 0, Affinity::Downstream);
        let c1 = shaper.caret_at_unit(&key, 1, Affinity::Downstream);
        let c2 = shaper.caret_at_unit(&key, 2, Affinity::Downstream);
        let c4 = shaper.caret_at_unit(&key, 4, Affinity::Downstream);
        let c5 = shaper.caret_at_unit(&key, 5, Affinity::Downstream);
        assert!(c0.x < c1.x);
        assert!(c1.x <= c2.x);
        assert!(c2.x <= c4.x);
        assert!(c4.x < c5.x);

        let rects = shaper.selection_rects(&key, 0, 5);
        assert!(!rects.is_empty());
        assert!(rects[0].w > 5.0);

        let hit = shaper.caret_at_point(&key, c5.x + 10.0, c5.y + 4.0);
        assert_eq!(hit.unit, 5);
    }

    #[test]
    fn word_range_and_canvas_text_produce_real_geometry() {
        let mut shaper = test_shaper();
        let style = TextStyle {
            family: Some("Sans".to_owned()),
            ..TextStyle::default()
        };
        let key = metrics_key(
            Arc::from("alpha beta gamma"),
            Arc::new(style.clone()),
            &[],
            16.0,
            200.0,
        );
        assert_eq!(shaper.word_range(&key, 7), (6, 10));

        let canvas = shaper.shape_canvas("Canvas", &style, 20.0);
        assert!(canvas.is_some());
        if let Some(canvas) = canvas {
            assert!(canvas.metrics.width > 10.0);
            assert!(canvas.metrics.ascent > 0.0);
            assert!(canvas.shaped.is_some_and(|s| !s.is_empty()));
        }
    }

    #[test]
    fn single_line_labels_fit_their_measured_width() {
        let mut shaper = test_shaper();
        let style = Arc::new(TextStyle {
            max_lines: Some(1),
            overflow: TextOverflow::Ellipsis,
            ..TextStyle::default()
        });
        for label in ["Impasto", "Overview", "Go to Frames", "⌘K", "30s"] {
            let mut key = metrics_key(Arc::from(label), Arc::clone(&style), &[], 12.0, 800.0);
            let width = shaper.metrics(&key).size.width;
            key.max_width = width.to_bits();
            let (paragraph, _, _) = shaper.build_paragraph(&key);
            assert!(!paragraph.did_exceed_max_lines(), "{label} at {width}");
            key.max_width = (width * 0.5).to_bits();
            let (narrow, _, _) = shaper.build_paragraph(&key);
            assert!(narrow.did_exceed_max_lines(), "{label} at half width");
        }
    }

    #[test]
    fn inline_boxes_hide_when_truncated_by_ellipsis() {
        let mut shaper = test_shaper();
        let text = "Quote \u{fffc} updates\nMarket \u{fffc} report";
        let style = TextStyle {
            soft_wrap: true,
            max_lines: Some(1),
            overflow: TextOverflow::Ellipsis,
            ..TextStyle::default()
        };
        let mut key = metrics_key(Arc::from(text), Arc::new(style), &[], 17.0, 141.0);
        key.inline_boxes = text
            .match_indices('\u{fffc}')
            .zip([1, 2])
            .map(|((byte_index, _), id)| InlineBoxKey {
                id,
                byte_index,
                width_bits: 25.0_f32.to_bits(),
                height_bits: 19.0_f32.to_bits(),
                baseline_bits: Some(14.0_f32.to_bits()),
                align: InlineAlign::Baseline,
            })
            .collect();
        let metrics = shaper.metrics(&key);
        let visible: Vec<_> = metrics
            .inline_placements
            .iter()
            .filter(|item| !item.hidden)
            .collect();
        assert_eq!(metrics.inline_placements.len(), 2);
        assert_eq!(visible.len(), 1);
        assert_eq!(visible[0].id, 1);
    }

    #[test]
    fn lazy_sync_batches_registrations_and_skips_unchanged_revisions() {
        let library = FontLibrary::new();
        let mut shaper = SkiaShaper::new(library.clone());
        assert_eq!(shaper.sync_count, 0);
        assert!(shaper.register("Sans", DEFAULT_SANS_FONT));
        assert!(shaper.register("Display", DEFAULT_SANS_FONT));
        assert_eq!(shaper.sync_count, 0);

        let key = metrics_key(
            Arc::from("Hello"),
            Arc::new(TextStyle::default()),
            &[],
            16.0,
            200.0,
        );
        let first = shaper.metrics(&key);
        assert!(first.size.width > 0.0);
        assert_eq!(shaper.sync_count, 1);
        assert!(
            library
                .snapshot_if_changed(shaper.synced_revision)
                .is_none()
        );

        // Subsequent shaping calls must not trigger another FontCollection rebuild.
        let second = shaper.metrics(&key);
        assert_eq!(first.size, second.size);
        assert_eq!(shaper.sync_count, 1);
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn macos_system_aliases_preserve_cjk_and_monospace_metrics() {
        let Ok(arial) = std::fs::read("/System/Library/Fonts/Supplemental/Arial.ttf") else {
            panic!("macOS system Arial.ttf missing");
        };
        let Ok(hiragino) = std::fs::read("/System/Library/Fonts/Hiragino Sans GB.ttc") else {
            panic!("macOS system Hiragino Sans GB.ttc missing");
        };
        let Ok(sf_mono) = std::fs::read("/System/Library/Fonts/SFNSMono.ttf") else {
            panic!("macOS system SFNSMono.ttf missing");
        };

        let mut file_shaper = SkiaShaper::new(FontLibrary::new());
        assert!(file_shaper.register("Sans", &arial));
        assert!(file_shaper.register("SansCJK", &hiragino));
        assert!(file_shaper.register("Monospace", &sf_mono));

        let mut alias_shaper = SkiaShaper::new(FontLibrary::new());
        assert!(alias_shaper.register("Sans", &arial));
        assert!(
            alias_shaper.register_system_alias("SansCJK", &["Hiragino Sans GB", "PingFang SC"])
        );
        assert!(
            alias_shaper.register_system_alias(
                "Monospace",
                &[".SF NS Mono", "SF Mono", "Menlo", "Courier"]
            )
        );
        assert!(
            alias_shaper.register_system_alias(
                "monospace",
                &[".SF NS Mono", "SF Mono", "Menlo", "Courier"]
            )
        );

        let cjk_key = metrics_key(
            Arc::from("中文测试排版布局"),
            Arc::new(TextStyle::default()),
            &[],
            16.0,
            400.0,
        );
        let file_cjk = file_shaper.metrics(&cjk_key);
        let alias_cjk = alias_shaper.metrics(&cjk_key);
        assert_eq!(file_cjk.size.width, alias_cjk.size.width);
        assert_eq!(file_cjk.size.height, alias_cjk.size.height);
        assert_eq!(file_cjk.lines[0].baseline, alias_cjk.lines[0].baseline);

        let mono_upper = metrics_key(
            Arc::from("iiiiWWWW"),
            Arc::new(TextStyle {
                family: Some("Monospace".to_owned()),
                ..TextStyle::default()
            }),
            &[],
            16.0,
            400.0,
        );
        let mono_lower = metrics_key(
            Arc::from("iiiiWWWW"),
            Arc::new(TextStyle {
                family: Some("monospace".to_owned()),
                ..TextStyle::default()
            }),
            &[],
            16.0,
            400.0,
        );
        let file_mono = file_shaper.metrics(&mono_upper);
        let alias_mono_upper = alias_shaper.metrics(&mono_upper);
        let alias_mono_lower = alias_shaper.metrics(&mono_lower);
        assert_eq!(file_mono.size.width, alias_mono_upper.size.width);
        assert_eq!(alias_mono_upper.size.width, alias_mono_lower.size.width);
    }

    fn glyph_coords(shaped: &ShapedParagraph) -> Vec<(u16, f32, f32)> {
        shaped
            .runs
            .iter()
            .flat_map(|run| run.glyphs.iter().map(|g| (g.id, g.x, g.y)))
            .collect()
    }

    #[test]
    fn probe_does_not_freeze_and_matches_frozen_geometry() {
        let samples = [
            (
                "Latin 12345.67",
                TextAlign::Left,
                false,
                0.0,
                None,
                TextOverflow::Clip,
                true,
            ),
            (
                "中文测试排版",
                TextAlign::Left,
                false,
                1.5,
                None,
                TextOverflow::Clip,
                true,
            ),
            (
                "مرحبا بالعالم",
                TextAlign::Right,
                true,
                0.0,
                None,
                TextOverflow::Clip,
                true,
            ),
            (
                "BiDi مرحبا 123",
                TextAlign::Center,
                false,
                0.0,
                None,
                TextOverflow::Clip,
                true,
            ),
            (
                "Family 👨‍👩‍👧‍👦 ZWJ",
                TextAlign::Left,
                false,
                0.0,
                None,
                TextOverflow::Clip,
                true,
            ),
            (
                "Ellipsis long sample text",
                TextAlign::Left,
                false,
                0.0,
                Some(1),
                TextOverflow::Ellipsis,
                false,
            ),
            (
                "Trailing newline\n",
                TextAlign::Left,
                false,
                0.0,
                None,
                TextOverflow::Clip,
                false,
            ),
        ];
        for (text, align, rtl, height, max_lines, overflow, expected_unwrapped) in samples {
            let mut shaper = test_shaper();
            let style = Arc::new(TextStyle {
                align,
                direction_rtl: rtl,
                height,
                max_lines,
                overflow,
                ..TextStyle::default()
            });
            let key = metrics_key(Arc::from(text), style, &[], 16.0, 140.0);

            let (p_size, p_base, p_unwrapped) = shaper.measure_size_probe(&key);
            let probe_stats = shaper.take_shape_stats();
            assert_eq!(probe_stats.built, 1, "{text}");
            assert_eq!(probe_stats.freeze_calls, 0, "probe must not freeze: {text}");
            assert!(
                shaper.pending_slot.is_some(),
                "pending_slot populated: {text}"
            );
            assert_eq!(p_unwrapped, expected_unwrapped, "single_unwrapped: {text}");

            let frozen = shaper.metrics(&key);
            let freeze_stats = shaper.take_shape_stats();
            assert_eq!(freeze_stats.built, 0, "freeze must reuse pending: {text}");
            assert_eq!(freeze_stats.pending_paragraph_hits, 1, "{text}");
            assert_eq!(freeze_stats.freeze_calls, 1, "{text}");
            assert_eq!(p_size, frozen.size, "size mismatch: {text}");
            assert_eq!(p_base, frozen.first_baseline(), "baseline mismatch: {text}");
            assert_eq!(
                p_unwrapped, frozen.single_unwrapped,
                "unwrapped mismatch: {text}"
            );

            shaper.end_frame();
            assert!(shaper.pending_slot.is_none());
            assert!(shaper.pending_ring.is_empty());
        }
    }

    #[test]
    fn center_right_pending_reuse_relayouts_without_rebuild() {
        for align in [TextAlign::Center, TextAlign::Right] {
            let mut shaper = test_shaper();
            let style = Arc::new(TextStyle {
                align,
                ..TextStyle::default()
            });
            let wide_key = metrics_key(
                Arc::from("12345.67"),
                Arc::clone(&style),
                &[],
                16.0,
                crate::text::SINGLE_LINE_MAX,
            );
            let final_key = metrics_key(Arc::from("12345.67"), style, &[], 16.0, 200.0);

            let (_, _, _, single) = shaper.measure_min_content_probe(&wide_key);
            assert!(
                single,
                "{align:?}: expected single_unwrapped=true for wide single line"
            );
            let frozen = shaper.metrics(&final_key);
            let stats = shaper.take_shape_stats();
            assert_eq!(stats.built, 1, "{align:?}");
            assert_eq!(stats.layout_calls, 2, "{align:?}");
            assert_eq!(stats.freeze_calls, 1, "{align:?}");
            assert_eq!(stats.pending_paragraph_hits, 1, "{align:?}");

            // Confirm glyph positions match a fresh build directly at 200.0.
            let mut fresh_shaper = test_shaper();
            let fresh = fresh_shaper.metrics(&final_key);
            assert!(frozen.shaped.is_some() && fresh.shaped.is_some());
            if let (Some(f), Some(r)) = (frozen.shaped.as_deref(), fresh.shaped.as_deref()) {
                assert_eq!(glyph_coords(f), glyph_coords(r), "{align:?}");
            }
        }
    }

    #[test]
    fn unique_stream_10k_keeps_memory_and_secondary_indexes_bounded() {
        let mut shaper = test_shaper();
        let style = Arc::new(TextStyle::default());
        for i in 0..10_000u32 {
            let key = metrics_key(
                Arc::from(format!("{:08.2}", 10000.0 + f64::from(i) * 0.01)),
                Arc::clone(&style),
                &[],
                16.0,
                120.0,
            );
            let _ = shaper.measure_size_probe(&key);
            let _ = shaper.metrics(&key);
            shaper.end_frame();
        }
        assert!(shaper.metrics_cache.len() <= MAX_FROZEN_ENTRIES);
        assert!(shaper.metrics_cache.bytes() <= MAX_FROZEN_BYTES);
        assert!(shaper.probe_cache.len() <= MAX_PROBE_ENTRIES);
        assert!(shaper.unwrapped_frozen.len() <= shaper.metrics_cache.len());
        assert!(shaper.unwrapped_probe.len() <= shaper.probe_cache.len());
        assert!(shaper.pending_slot.is_none());
        assert!(shaper.pending_ring.is_empty());
    }

    #[test]
    fn over_budget_entry_does_not_leak_into_secondary_index() {
        let mut shaper = test_shaper();
        let oversized_style = Arc::new(TextStyle {
            family: Some(" ".repeat(MAX_FROZEN_BYTES)),
            ..TextStyle::default()
        });
        let key = metrics_key(Arc::from("A"), oversized_style, &[], 16.0, 200.0);
        let metrics = shaper.metrics(&key);
        assert!(metrics.single_unwrapped);
        let weak = Arc::downgrade(&metrics);
        drop(metrics);
        drop(key);
        shaper.end_frame();

        assert_eq!(shaper.metrics_cache.len(), 0);
        assert_eq!(shaper.unwrapped_frozen.len(), 0);
        assert_eq!(
            weak.strong_count(),
            0,
            "rejected over-budget metrics must not remain retained in unwrapped_frozen"
        );
    }

    #[test]
    fn pending_ring_retains_120_distinct_probes_and_deduplicates_in_place() {
        let mut shaper = test_shaper();
        let style = Arc::new(TextStyle::default());
        let keys: Vec<MetricsKey> = (0..120u32)
            .map(|i| {
                metrics_key(
                    Arc::from(format!("Item label #{i:03}")),
                    Arc::clone(&style),
                    &[],
                    15.0,
                    240.0,
                )
            })
            .collect();

        // Probe all 120 distinct single-line texts before freezing any of them.
        for key in &keys {
            let _ = shaper.measure_size_probe(key);
        }
        // Re-probing existing items at a different width must replace in-place rather than
        // pushing duplicates that evict sibling entries.
        for key in keys.iter().take(10) {
            let narrower = metrics_key(Arc::clone(&key.text), Arc::clone(&style), &[], 15.0, 180.0);
            let _ = shaper.measure_size_probe(&narrower);
        }
        assert!(
            shaper.pending_ring.len() < 120,
            "deduplicated pending_ring must not grow past 119 entries: {}",
            shaper.pending_ring.len()
        );

        // Freeze all 120 items; every single one must hit PendingParagraph with zero rebuilds.
        for key in &keys {
            let _ = shaper.metrics(key);
        }
        let stats = shaper.take_shape_stats();
        assert_eq!(stats.pending_paragraph_hits, 120);
        assert_eq!(stats.built, 120);
    }

    #[test]
    fn caret_and_selection_queries_reuse_pending_paragraph_without_rebuilding() {
        let mut shaper = test_shaper();
        let style = Arc::new(TextStyle::default());
        let key = metrics_key(
            Arc::from("Hello world from Impasto"),
            style,
            &[],
            16.0,
            240.0,
        );
        let _ = shaper.metrics(&key);
        let _ = shaper.take_shape_stats();

        let caret = shaper.caret_at_point(&key, 48.0, 8.0);
        assert!(caret.unit > 0);
        let rects = shaper.selection_rects(&key, 0, caret.unit);
        assert!(!rects.is_empty());
        let (ws, we) = shaper.word_range(&key, caret.unit);
        assert!(we >= ws);

        let stats = shaper.take_shape_stats();
        assert_eq!(
            stats.built, 1,
            "caret_at_point + caret_at_unit + selection_rects + word_range should build paragraph only once"
        );
        assert!(
            stats.pending_paragraph_hits >= 3,
            "expected >= 3 pending paragraph hits, got {}",
            stats.pending_paragraph_hits
        );
    }
}
