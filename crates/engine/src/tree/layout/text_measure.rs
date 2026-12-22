use super::super::node::{Content, SlotIdx, TopoSlot};
use super::super::store::NodeStore;
use super::super::viewport::ViewportState;
use super::{
    Arc, AvailableSpace, Cell, Error, FxHashMap, Instant, LayoutCause, LayoutEngine, LayoutFlags,
    NodeId, SINGLE_LINE_MAX, Shaper, Size, Style, TextSize, Tree,
};

type ProbeKey = (u32, bool);
type ProbeOutput = (Size<f32>, Option<f32>);
type ProvisionalMap = FxHashMap<usize, (f32, TextSize, f32, bool)>;

const SCRATCH_NODE_CAP: usize = 1024;
const SCRATCH_PROBE_CAP: usize = 64;
const SCRATCH_PROVISIONAL_CAP: usize = 1024;

/// Reusable scratch buffers for text-change probing and layout measurement passes.
#[derive(Default)]
pub(super) struct TextProbeScratch {
    pub(super) changed_text_work: Vec<NodeId>,
    pub(super) measurements: Vec<(ProbeKey, ProbeOutput)>,
    pub(super) provisional: ProvisionalMap,
    pub(super) scratch_measured: Vec<NodeId>,
    pub(super) invalidated: Vec<NodeId>,
    pub(super) flow_measured: Vec<NodeId>,
}

impl TextProbeScratch {
    pub(super) fn restore_provisional(&mut self, mut map: ProvisionalMap) {
        clear_and_cap_map(&mut map, SCRATCH_PROVISIONAL_CAP);
        self.provisional = map;
    }

    pub(super) fn restore_flow_measured(&mut self, mut buf: Vec<NodeId>) {
        clear_and_cap_vec(&mut buf, SCRATCH_NODE_CAP);
        self.flow_measured = buf;
    }
}

fn clear_and_cap_vec<T>(buf: &mut Vec<T>, cap: usize) {
    buf.clear();
    if buf.capacity() > cap {
        buf.shrink_to(cap);
    }
}

fn clear_and_cap_map<K: Eq + std::hash::Hash, V>(map: &mut FxHashMap<K, V>, cap: usize) {
    map.clear();
    if map.capacity() > cap {
        map.shrink_to(cap);
    }
}

/// Outcome of re-probing a changed text node against its saved Taffy constraints.
enum TextChangeOutcome {
    Reused(NodeId),
    Invalidated(NodeId),
}

/// Narrow context for pure text-change probing without cross-subsystem invalidation.
struct TextProbeCtx<'a> {
    store: &'a NodeStore,
    layout: &'a mut LayoutEngine,
    viewport: &'a ViewportState,
}

impl TextProbeCtx<'_> {
    fn can_probe_changed_text(&self, idx: SlotIdx) -> bool {
        self.store.nodes.contents[idx.slot()]
            .text()
            .is_some_and(|text| {
                self.layout.laid_out
                    && text.inline_anchors.is_empty()
                    && self.layout.arena.can_probe_text(&self.store.nodes, idx)
            })
    }

    fn probe_changed_text_node(
        &mut self,
        id: NodeId,
        started: Option<Instant>,
        measurements: &mut Vec<(ProbeKey, ProbeOutput)>,
        provisional: &mut ProvisionalMap,
        scratch_measured: &mut Vec<NodeId>,
    ) -> Option<TextChangeOutcome> {
        let idx = self.store.nodes.opt_idx(id)?;
        if !self.store.nodes.topo[idx.slot()].is_layout_active() {
            return None;
        }
        let reuse = if self.can_probe_changed_text(idx) {
            let text = self.store.nodes.contents[idx.slot()].text()?;
            let width = text.max_width.get();
            provisional.clear();
            let mut env = MeasureEnv {
                topo: &self.store.nodes.topo,
                contents: &self.store.nodes.contents,
                shaper: &mut *self.layout.shaper,
                text_scale: self.viewport.text_scale(),
                text_reused: &self.layout.metrics.text_reused,
                text_shaped: &self.layout.metrics.text_shaped,
                provisional: std::mem::take(provisional),
            };
            measurements.clear();
            let trace = &mut self.layout.metrics.text_probes;
            let same = self.layout.arena.text_outputs_match(
                &self.store.nodes,
                idx,
                |inputs, context, style, needs_baseline, inline| {
                    leaf_output(inputs, style, |known, available| {
                        let intrinsic = matches!(available.width, AvailableSpace::MinContent);
                        let limit = line_limit(available.width);
                        let key = (limit.to_bits(), intrinsic);
                        if started.is_some() {
                            trace.queries = trace.queries.saturating_add(1);
                            if intrinsic {
                                trace.intrinsic = trace.intrinsic.saturating_add(1);
                            }
                        }
                        // Only share the raw measurement of this node at the exact
                        // width and mode. Taffy still applies each query's own box.
                        let (size, baseline) = if let Some((_, output)) =
                            measurements.iter().find(|(old, _)| *old == key)
                        {
                            if started.is_some() {
                                trace.repeated = trace.repeated.saturating_add(1);
                            }
                            *output
                        } else {
                            let measure_started = started.map(|_| Instant::now());
                            scratch_measured.clear();
                            let output = measure_leaf(
                                &mut env,
                                Size::NONE,
                                available,
                                context,
                                scratch_measured,
                                needs_baseline,
                                inline,
                            );
                            if let Some(started) = measure_started {
                                trace.measure_time += started.elapsed();
                            }
                            measurements.push((key, output));
                            output
                        };
                        (
                            Size {
                                width: known.width.unwrap_or(size.width),
                                height: known.height.unwrap_or(size.height),
                            },
                            baseline,
                        )
                    })
                },
            );
            *provisional = env.provisional;
            if let Some(text) = self.store.nodes.contents[idx.slot()].text() {
                text.max_width.set(width);
            }
            same
        } else {
            false
        };
        if reuse {
            self.layout.metrics.record_same_text_layout();
            Some(TextChangeOutcome::Reused(id))
        } else {
            self.layout
                .arena
                .invalidate_node(&self.store.nodes, idx, "text");
            Some(TextChangeOutcome::Invalidated(id))
        }
    }

    fn finish_text_probe_trace(&mut self, started: Option<Instant>, before: Option<(u32, u32)>) {
        if let (Some(started), Some((old_hits, old_misses))) = (started, before) {
            let (hits, misses) = self.layout.shaper.measure_cache_counts();
            self.layout.metrics.text_probes.check_time += started.elapsed();
            let trace = &mut self.layout.metrics.text_probes;
            trace.cache_hits = trace
                .cache_hits
                .saturating_add(hits.saturating_sub(old_hits));
            trace.cache_misses = trace
                .cache_misses
                .saturating_add(misses.saturating_sub(old_misses));
        }
    }
}

pub(in crate::tree) fn queue_text_measure(tree: &mut Tree, id: NodeId) {
    tree.note_layout(LayoutCause::Text);
    if tree
        .get(id)
        .and_then(|node| node.text())
        .is_some_and(|text| !text.inline_anchors.is_empty())
    {
        let _ = tree.refresh_inline_layout(id);
    }
    tree.note_text(id);
    if let Ok(mut node) = tree.node_mut(id) {
        let flags = node.layout_flags_mut();
        if !flags.contains(LayoutFlags::CHANGED_TEXT) {
            flags.insert(LayoutFlags::CHANGED_TEXT);
            tree.layout.changed_text.push(id);
        }
    }
    if tree.list_cell_ancestor(id).is_none() {
        super::invalidation::mark_text_layout(tree);
    }
    super::invalidation::mark_repaint(tree, id);
}

pub(in crate::tree) fn check_changed_text(tree: &mut Tree) -> Result<(), Error> {
    if tree.layout.changed_text.is_empty() {
        return Ok(());
    }
    let mut scratch = std::mem::take(&mut tree.layout.probe_scratch);
    scratch.changed_text_work.clear();
    std::mem::swap(
        &mut tree.layout.changed_text,
        &mut scratch.changed_text_work,
    );
    scratch.invalidated.clear();
    let started = tree.layout.metrics.trace_text_probes.then(Instant::now);
    let before = started.map(|_| tree.layout.shaper.measure_cache_counts());
    for i in 0..scratch.changed_text_work.len() {
        let id = scratch.changed_text_work[i];
        if let Ok(mut node) = tree.node_mut(id) {
            node.layout_flags_mut().remove(LayoutFlags::CHANGED_TEXT);
        }
        let outcome = {
            let mut ctx = TextProbeCtx {
                store: &tree.store,
                layout: &mut tree.layout,
                viewport: &tree.viewport,
            };
            ctx.probe_changed_text_node(
                id,
                started,
                &mut scratch.measurements,
                &mut scratch.provisional,
                &mut scratch.scratch_measured,
            )
        };
        match outcome {
            Some(TextChangeOutcome::Reused(id)) => {
                // Immediately freeze while `pending_slot` still holds this node's Paragraph.
                if tree.sync_metrics_one(id)
                    && let Ok(mut node) = tree.node_mut(id)
                {
                    node.layout_flags_mut().remove(LayoutFlags::TEXT_DIRTY);
                }
            }
            Some(TextChangeOutcome::Invalidated(id)) => {
                scratch.invalidated.push(id);
            }
            None => {}
        }
    }
    let mut ctx = TextProbeCtx {
        store: &tree.store,
        layout: &mut tree.layout,
        viewport: &tree.viewport,
    };
    ctx.finish_text_probe_trace(started, before);
    let mut invalidated = std::mem::take(&mut scratch.invalidated);
    clear_and_cap_vec(&mut scratch.changed_text_work, SCRATCH_NODE_CAP);
    if tree.layout.changed_text.is_empty() {
        std::mem::swap(
            &mut tree.layout.changed_text,
            &mut scratch.changed_text_work,
        );
    }
    clear_and_cap_vec(&mut scratch.measurements, SCRATCH_PROBE_CAP);
    clear_and_cap_map(&mut scratch.provisional, SCRATCH_PROVISIONAL_CAP);
    clear_and_cap_vec(&mut scratch.scratch_measured, SCRATCH_NODE_CAP);
    tree.layout.probe_scratch = scratch;
    for &id in &invalidated {
        super::invalidation::mark_layout_from(tree, id);
    }
    clear_and_cap_vec(&mut invalidated, SCRATCH_NODE_CAP);
    tree.layout.probe_scratch.invalidated = invalidated;
    Ok(())
}

/// Size already laid out for this text, when `max_width` cannot change the lines.
///
/// Taffy asks once at max-content and again at the definite width. The max-content
/// pass uses a million-point constraint, which misses the frozen glyphs and builds a
/// paragraph that is thrown away. A result that already fits inside its old
/// constraint is the same at any wider limit, including that probe.
fn reusable_text_metrics(
    text: &super::super::node::TextPayload,
    font_size: f32,
    max_width: f32,
) -> Option<&crate::text::ParagraphMetrics> {
    let cached = text.cached.as_ref()?;
    let metrics = text.metrics.as_ref()?;
    let key = cached;
    if key.font_size != font_size.to_bits() || key.text.as_ref() != text.display_text().as_ref() {
        return None;
    }
    if key.style.as_ref() != text.style.as_ref() {
        return None;
    }
    if !spans_match(text, cached) {
        return None;
    }
    let old = f32::from_bits(key.max_width);
    if crate::text::can_reuse_measurement(
        metrics.single_unwrapped,
        metrics.size.width,
        old,
        max_width,
    ) {
        return Some(metrics);
    }
    None
}

fn spans_match(text: &super::super::node::TextPayload, cached: &crate::text::MetricsKey) -> bool {
    if text.spans.len() != cached.spans.len() {
        return false;
    }
    text.spans
        .iter()
        .zip(cached.spans.iter())
        .all(|(span, metric)| {
            span.utf8 == metric.utf8.as_ref()
                && span.weight == metric.weight
                && span.underline == metric.underline
                && span.line_through == metric.line_through
                && span.family.as_deref().unwrap_or("") == metric.family.as_ref()
        })
}

fn line_limit(space: AvailableSpace) -> f32 {
    match space {
        AvailableSpace::Definite(width) if width > 0.0 => width,
        AvailableSpace::Definite(_) => 0.0,
        AvailableSpace::MinContent | AvailableSpace::MaxContent => SINGLE_LINE_MAX,
    }
}

pub(super) struct MeasureEnv<'a> {
    pub(super) topo: &'a [TopoSlot],
    pub(super) contents: &'a [Content],
    pub(super) shaper: &'a mut dyn Shaper,
    pub(super) text_scale: f32,
    pub(super) text_reused: &'a Cell<u32>,
    pub(super) text_shaped: &'a Cell<u32>,
    /// Width, size, first baseline, and `single_unwrapped` flag already measured in this Taffy pass.
    pub(super) provisional: FxHashMap<usize, (f32, TextSize, f32, bool)>,
}

pub(super) fn leaf_output(
    inputs: taffy::LayoutInput,
    style: &Style,
    measure: impl FnOnce(Size<Option<f32>>, Size<AvailableSpace>) -> (Size<f32>, Option<f32>),
) -> taffy::LayoutOutput {
    let found = Cell::new(None);
    let mut output = taffy::compute_leaf_layout(
        inputs,
        style,
        |_, _| 0.0,
        |known, available| {
            let (size, baseline) = measure(known, available);
            found.set(baseline);
            size
        },
    );
    if let Some(baseline) = found.get() {
        use taffy::util::ResolveOrZero;
        let width = inputs.parent_size.width;
        let padding = style.padding.resolve_or_zero(width, |_, _| 0.0);
        let border = style.border.resolve_or_zero(width, |_, _| 0.0);
        output.baselines.first = Some(baseline + padding.top + border.top);
    }
    output
}

pub(super) fn measure_leaf(
    env: &mut MeasureEnv<'_>,
    known: Size<Option<f32>>,
    available: Size<AvailableSpace>,
    context: Option<usize>,
    measured: &mut Vec<NodeId>,
    needs_baseline: bool,
    inline: &[crate::text::InlineBoxKey],
) -> (Size<f32>, Option<f32>) {
    let Some(index) = context else {
        return (Size::ZERO, None);
    };
    let Some(slot) = env.topo.get(index).filter(|t| t.is_live()) else {
        return (Size::ZERO, None);
    };
    let Some(content) = env.contents.get(index) else {
        return (Size::ZERO, None);
    };
    let mut baseline = None;
    let size = if let Some(text) = content.text() {
        // A min-content query uses the shaper's intrinsic width for the full
        // metrics key: family, weight, and runs, not a whitespace split alone.
        if !inline.is_empty() {
            let font_size = text.font_size * env.text_scale;
            let max_width = line_limit(available.width);
            let mut key = crate::text::metrics_key(
                Arc::clone(text.display_text()),
                Arc::clone(&text.style),
                &text.spans,
                font_size,
                max_width,
            );
            key.inline_boxes = Arc::from(inline);
            let (size, first_baseline) = if available.width == AvailableSpace::MinContent {
                let (width, mut size, first_baseline) = env.shaper.measure_min_content(&key);
                size.width = width;
                (size, first_baseline)
            } else {
                env.shaper.measure_size(&key)
            };
            baseline = needs_baseline.then_some(first_baseline);
            text.max_width.set(max_width);
            measured.push(NodeId {
                index: crate::cast::u32_from_usize(index),
                generation: slot.generation,
            });
            size
        } else if matches!(available.width, AvailableSpace::MinContent) {
            let font_size = text.font_size * env.text_scale;
            let key = crate::text::metrics_key(
                Arc::clone(text.display_text()),
                Arc::clone(&text.style),
                text.spans.as_ref(),
                font_size,
                SINGLE_LINE_MAX,
            );
            if let Some(&(_, size, first_baseline, _)) =
                env.provisional
                    .get(&index)
                    .filter(|(measured_width, size, _, single_unwrapped)| {
                        *single_unwrapped && size.width < *measured_width
                    })
            {
                let width = env.shaper.intrinsic_width(&key);
                baseline = needs_baseline.then_some(first_baseline);
                TextSize { width, ..size }
            } else {
                let (width, size, first_baseline, single_unwrapped) =
                    env.shaper.measure_min_content_probe(&key);
                baseline = needs_baseline.then_some(first_baseline);
                env.provisional.entry(index).or_insert((
                    SINGLE_LINE_MAX,
                    size,
                    first_baseline,
                    single_unwrapped,
                ));
                TextSize { width, ..size }
            }
        } else {
            let max_width = line_limit(available.width);
            let font_size = text.font_size * env.text_scale;
            let width_bits = max_width.to_bits();
            if let Some(metrics) = reusable_text_metrics(text, font_size, max_width) {
                env.text_reused.set(env.text_reused.get().saturating_add(1));
                let cached = text.cached.as_ref();
                let paints_at = cached.map(|key| key.max_width).unwrap_or(0);
                if max_width != SINGLE_LINE_MAX {
                    let old_max = f32::from_bits(paints_at);
                    if !crate::text::can_reuse_frozen(
                        &text.style,
                        metrics.single_unwrapped,
                        metrics.size.width,
                        old_max,
                        max_width,
                    ) {
                        text.max_width.set(max_width);
                        measured.push(NodeId {
                            index: crate::cast::u32_from_usize(index),
                            generation: slot.generation,
                        });
                    } else if paints_at == width_bits {
                        text.max_width.set(max_width);
                    }
                }
                if let Some(cached) = cached {
                    env.shaper.touch(cached);
                }
                baseline = needs_baseline.then(|| metrics.first_baseline());
                metrics.size
            } else if let Some(&(_, size, first_baseline, _)) =
                env.provisional
                    .get(&index)
                    .filter(|(width, size, _, single_unwrapped)| {
                        crate::text::can_reuse_measurement(
                            *single_unwrapped,
                            size.width,
                            *width,
                            max_width,
                        )
                    })
            {
                env.text_reused.set(env.text_reused.get().saturating_add(1));
                if max_width != SINGLE_LINE_MAX && text.max_width.replace(max_width) != max_width {
                    measured.push(NodeId {
                        index: crate::cast::u32_from_usize(index),
                        generation: slot.generation,
                    });
                }
                baseline = needs_baseline.then_some(first_baseline);
                size
            } else {
                let previous = text.max_width.get();
                text.max_width.set(max_width);
                if previous != max_width {
                    measured.push(NodeId {
                        index: crate::cast::u32_from_usize(index),
                        generation: slot.generation,
                    });
                }
                let key = crate::text::metrics_key(
                    Arc::clone(text.display_text()),
                    Arc::clone(&text.style),
                    text.spans.as_ref(),
                    font_size,
                    max_width,
                );
                env.text_shaped.set(env.text_shaped.get().saturating_add(1));
                let (size, first_baseline, single_unwrapped) = env.shaper.measure_size_probe(&key);
                baseline = needs_baseline.then_some(first_baseline);
                env.provisional
                    .insert(index, (max_width, size, first_baseline, single_unwrapped));
                size
            }
        }
    } else if let Some(image) = content.image() {
        TextSize {
            width: image.width,
            height: image.height,
        }
    } else {
        TextSize {
            width: 0.0,
            height: 0.0,
        }
    };
    (
        Size {
            width: known.width.unwrap_or(size.width),
            height: known.height.unwrap_or(size.height),
        },
        baseline,
    )
}

impl LayoutEngine {
    pub(in crate::tree) fn refresh_inline_layout(
        &mut self,
        store: &NodeStore,
        id: NodeId,
    ) -> Result<(), Error> {
        let node = store.nodes.node(id)?;
        let Some(paragraph) = node.has_layout().then_some(node.idx) else {
            return Ok(());
        };
        let text = node.text().ok_or(Error::NotText)?;
        let transform = text.style.text_transform;
        let apply_transform =
            text.editor.is_none() && transform != crate::scene::TextTransform::None;
        let children = text
            .inline_anchors
            .iter()
            .filter_map(|anchor| {
                let child = store.nodes.get(anchor.node)?;
                let orig_byte = super::super::store::utf16_byte(&text.utf8, anchor.utf16_index)?;
                if child.parent() != Some(id)
                    || !text.utf8.get(orig_byte..)?.starts_with('\u{fffc}')
                {
                    return None;
                }
                let byte_index = if apply_transform {
                    super::super::store::transformed_offset(text, transform, anchor.utf16_index).1
                } else {
                    orig_byte
                };
                Some((
                    child.has_layout().then_some(child.idx)?,
                    crate::text::InlineBoxKey {
                        id: anchor.node.to_raw(),
                        byte_index,
                        align: anchor.align,
                        width_bits: 0,
                        height_bits: 0,
                        baseline_bits: None,
                    },
                ))
            })
            .collect();
        self.arena.set_inline(&store.nodes, paragraph, children);
        Ok(())
    }

    pub(in crate::tree) fn measure_text(
        &mut self,
        utf8: &str,
        font_size: f32,
        max_width: f32,
        text_scale: f32,
        style: &crate::scene::TextStyle,
    ) -> TextSize {
        let key = crate::text::metrics_key(
            Arc::from(utf8),
            Arc::new(style.clone()),
            &[],
            font_size * text_scale,
            max_width,
        );
        self.shaper.metrics(&key).size
    }

    pub(in crate::tree) fn text_key_for_editing(
        &self,
        store: &NodeStore,
        id: NodeId,
        text_scale: f32,
    ) -> Result<crate::text::MetricsKey, Error> {
        self.text_key_inner(store, id, text_scale, true)
    }

    pub(in crate::tree) fn text_key(
        &self,
        store: &NodeStore,
        id: NodeId,
        text_scale: f32,
    ) -> Result<crate::text::MetricsKey, Error> {
        self.text_key_inner(store, id, text_scale, false)
    }

    fn text_key_inner(
        &self,
        store: &NodeStore,
        id: NodeId,
        text_scale: f32,
        editing: bool,
    ) -> Result<crate::text::MetricsKey, Error> {
        let node = store.nodes.node(id)?;
        let text = node.text().ok_or(Error::NotText)?;
        let transform = text.style.text_transform;
        let apply_transform =
            text.editor.is_none() && transform != crate::scene::TextTransform::None;
        let transformed_spans: Option<Vec<crate::scene::TextSpan>> =
            (apply_transform && !text.spans.is_empty()).then(|| {
                text.spans
                    .iter()
                    .map(|span| {
                        let mut span = span.clone();
                        span.utf8 = transform.apply(&span.utf8).into_owned();
                        span
                    })
                    .collect()
            });
        let display: Arc<str> = if editing && text.editor.is_some() && text.utf8.is_empty() {
            Arc::from("")
        } else if let Some(ref spans) = transformed_spans {
            Arc::from(
                spans
                    .iter()
                    .map(|span| span.utf8.as_str())
                    .collect::<String>(),
            )
        } else if apply_transform {
            Arc::from(transform.apply(text.display_text()).as_ref())
        } else {
            Arc::clone(text.display_text())
        };
        let spans_slice = transformed_spans.as_deref().unwrap_or(text.spans.as_ref());
        let mut key = crate::text::metrics_key(
            display,
            Arc::clone(&text.style),
            spans_slice,
            text.font_size * text_scale,
            text.max_width.get(),
        );
        if !text.inline_anchors.is_empty() && node.has_layout() {
            key.inline_boxes = self.arena.inline_metrics(node.idx);
        }
        Ok(key)
    }

    pub(in crate::tree) fn sync_metrics(&mut self, store: &mut NodeStore, text_scale: f32) {
        let started = Instant::now();
        let ids = std::mem::take(&mut self.pending_text);
        for id in ids {
            let flagged = store.nodes.node_mut(id).ok().is_some_and(|mut node| {
                let flagged = node
                    .as_ref()
                    .layout_flags()
                    .contains(LayoutFlags::TEXT_DIRTY);
                node.layout_flags_mut().remove(LayoutFlags::TEXT_DIRTY);
                flagged && node.as_ref().text().is_some()
            });
            if !flagged {
                continue;
            }
            let synced = self.sync_metrics_one(store, id, text_scale);
            self.metrics.record_sync_visit(synced);
        }
        self.metrics
            .add_sync_ms(started.elapsed().as_secs_f64() * 1000.0);
    }

    pub(in crate::tree) fn sync_metrics_one(
        &mut self,
        store: &mut NodeStore,
        id: NodeId,
        text_scale: f32,
    ) -> bool {
        let Ok(key) = self.text_key(store, id, text_scale) else {
            return false;
        };
        if key.text.is_empty() {
            store.clear_metrics(id);
            return false;
        }
        let same = store
            .nodes
            .node(id)
            .ok()
            .and_then(|node| node.text())
            .is_some_and(|text| text.cached.as_ref().is_some_and(|cached| *cached == key));
        if same {
            self.shaper.touch(&key);
            return false;
        }
        // Shape at the node's final constraint so the frozen glyphs match the
        // lines Taffy committed to. A wider intrinsic or provisional probe
        // may have reused its size, but it did not shape at this width.
        let metrics = self.shaper.metrics(&key);
        let Ok(mut node) = store.nodes.node_mut(id) else {
            return false;
        };
        let Some(text) = node.text_mut() else {
            return false;
        };
        text.metrics = Some(metrics);
        text.cached = Some(key);
        true
    }

    pub(in crate::tree) fn note_text(&mut self, store: &mut NodeStore, id: NodeId) {
        let Ok(mut node) = store.nodes.node_mut(id) else {
            return;
        };
        if node.as_ref().text().is_none()
            || node
                .as_ref()
                .layout_flags()
                .contains(LayoutFlags::TEXT_DIRTY)
        {
            return;
        }
        node.layout_flags_mut().insert(LayoutFlags::TEXT_DIRTY);
        self.pending_text.push(id);
    }

    pub(in crate::tree) fn note_text_tree(&mut self, store: &mut NodeStore, id: NodeId) {
        let mut stack = Vec::new();
        let mut next = Some(id);
        while let Some(current) = next {
            self.note_text(store, current);
            let Some(node) = store.nodes.get(current) else {
                break;
            };
            if current != id
                && let Some(sibling) = node.next()
            {
                stack.push(sibling);
            }
            next = node.first_child().or_else(|| stack.pop());
        }
    }
}

#[cfg(test)]
#[test]
fn short_line_reuses_a_wider_constraint() {
    let mut text = super::super::node::TextPayload::new("Item 1", 16.0, [0, 0, 0, 255]);
    text.cached = Some(crate::text::metrics_key(
        Arc::clone(text.display_text()),
        Arc::clone(&text.style),
        &[],
        16.0,
        200.0,
    ));
    text.metrics = Some(Arc::new(
        crate::text::ParagraphMetrics::with_baseline(
            TextSize {
                width: 48.0,
                height: 16.0,
            },
            Arc::from([]),
            12.0,
        )
        .with_single_unwrapped(true),
    ));
    let exact = reusable_text_metrics(&text, 16.0, 200.0).expect("same width");
    assert_eq!(exact.size.width, 48.0);
    let wider = reusable_text_metrics(&text, 16.0, SINGLE_LINE_MAX).expect("max content");
    assert_eq!(wider.size.width, 48.0);
    assert!(reusable_text_metrics(&text, 16.0, 20.0).is_none());
    // Strict: narrowing by 0.25pt below raw width must NOT reuse.
    assert!(reusable_text_metrics(&text, 16.0, 47.75).is_none());

    text.metrics = Some(Arc::new(
        crate::text::ParagraphMetrics::with_baseline(
            TextSize {
                width: 200.0,
                height: 32.0,
            },
            Arc::from([]),
            12.0,
        )
        .with_single_unwrapped(false),
    ));
    assert!(reusable_text_metrics(&text, 16.0, SINGLE_LINE_MAX).is_none());
    assert!(reusable_text_metrics(&text, 16.0, 200.0).is_some());
}
