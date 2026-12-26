//! Slots, generations, and structural edits.

mod create;
mod mutate;
mod query;
pub(in crate::tree) use query::{ordered_children, transformed_offset, utf16_byte};
mod reconcile;
mod retire;

use rustc_hash::{FxHashMap, FxHashSet};
use std::collections::HashMap;
use std::sync::Arc;
use taffy::prelude::*;

use super::node::{EulerSpan, Kind, NodeArena, NodeMut, NodePresenceFlags, NodeRef, SlotIdx};
use super::ops::CreateKind;
use super::topology::{Links, Topology};
use super::{Alignment, Discarded, Gesture, NodeId, TrackSize, Tree, TreeConfig};
use crate::{Error, text::InlineAlign, text::Shaper};

fn is_flow_attachment(parent_text: bool, child_list_cell: bool, child_active: bool) -> bool {
    !parent_text && !child_list_cell && child_active
}

#[derive(Clone, Debug, PartialEq)]
pub(super) struct ListSeparatorCommands {
    pub(super) color: [u8; 4],
    pub(super) rects: Vec<[f32; 4]>,
}

/// Arena of live nodes, inline object metadata, free slots, root/discard queues,
/// list child orderings, platform views, image census, and structure epoch.
pub(super) struct NodeStore {
    pub(super) nodes: NodeArena,
    pub(super) inline_objects: FxHashMap<NodeId, (InlineAlign, Option<Arc<str>>)>,
    pub(super) free_slots: Vec<NodeId>,
    pub(super) root: Option<NodeId>,
    /// Subtrees [`Tree::remove`] detached. [`Tree::discard_detached`] retires
    /// the ones that are still parentless.
    pub(super) pending_discard: FxHashSet<NodeId>,
    pending_discard_order: Vec<NodeId>,
    pub(super) list_child_order: FxHashMap<NodeId, Vec<NodeId>>,
    pub(super) list_separators: FxHashMap<NodeId, ListSeparatorCommands>,
    pub(super) structure_epoch: u64,
    pub(super) platform_views: FxHashSet<NodeId>,
    /// Image sources still on the tree. Maintained on insert and removal.
    pub(super) image_counts: HashMap<Arc<str>, u32>,
    pub(super) image_generation: u64,
}

impl NodeStore {
    pub(super) fn new() -> Self {
        Self {
            nodes: NodeArena::default(),
            inline_objects: FxHashMap::default(),
            free_slots: Vec::new(),
            root: None,
            pending_discard: FxHashSet::default(),
            pending_discard_order: Vec::new(),
            list_child_order: FxHashMap::default(),
            list_separators: FxHashMap::default(),
            structure_epoch: 0,
            platform_views: FxHashSet::default(),
            image_counts: HashMap::new(),
            image_generation: 0,
        }
    }

    pub(super) fn queue_pending_discard(&mut self, id: NodeId) {
        if self.pending_discard.insert(id) {
            self.pending_discard_order.push(id);
        }
    }

    pub(super) fn unqueue_pending_discard(&mut self, id: NodeId) {
        self.pending_discard.remove(&id);
        if self.pending_discard.is_empty() {
            self.pending_discard_order.clear();
        }
    }

    pub(super) fn take_pending_discard(&mut self) -> Vec<NodeId> {
        let mut out = Vec::with_capacity(self.pending_discard.len());
        for id in self.pending_discard_order.drain(..) {
            if self.pending_discard.remove(&id) {
                out.push(id);
            }
        }
        self.pending_discard.clear();
        out
    }

    pub(super) fn bump_structure_epoch(&mut self) {
        self.structure_epoch = self.structure_epoch.wrapping_add(1);
    }

    pub(super) fn bump_image_generation(&mut self) {
        self.image_generation = self.image_generation.wrapping_add(1);
    }

    /// Lazily builds the paint-order Euler tour `[tin, tout]` for all nodes reachable from `root`.
    pub(in crate::tree) fn ensure_euler(&self) {
        if self.nodes.euler.borrow().valid {
            return;
        }
        let mut cache = self.nodes.euler.borrow_mut();
        if cache.valid {
            return;
        }
        let len = self.nodes.topo.len();
        cache.spans.clear();
        cache.spans.resize(len, EulerSpan::default());
        if let Some(root) = self.root {
            let mut timer = 0u32;
            let mut stack: Vec<(NodeId, bool)> = Vec::with_capacity(64);
            stack.push((root, false));
            while let Some((id, exited)) = stack.pop() {
                let Some(idx) = self.nodes.opt_idx(id) else {
                    continue;
                };
                if exited {
                    cache.spans[idx.slot()].tout = timer;
                    continue;
                }
                if cache.spans[idx.slot()].tin != 0 {
                    continue;
                }
                timer = timer.saturating_add(1);
                cache.spans[idx.slot()].tin = timer;
                stack.push((id, true));
                if let Some(children) = ordered_children(self, id, true) {
                    stack.extend(children.into_iter().map(|c| (c, false)));
                } else if let Some(order) = self.list_child_order.get(&id) {
                    stack.extend(order.iter().rev().copied().map(|c| (c, false)));
                } else if let Some(node) = self.nodes.get(id) {
                    let mut child = node.last_child();
                    while let Some(c) = child {
                        stack.push((c, false));
                        child = self.nodes.get(c).and_then(|n| n.prev());
                    }
                }
            }
        }
        cache.valid = true;
    }

    #[inline]
    pub(in crate::tree) fn euler_tin(&self, id: NodeId) -> Option<u32> {
        let idx = self.nodes.opt_idx(id)?;
        let cache = self.nodes.euler.borrow();
        debug_assert!(cache.valid);
        let tin = cache.spans.get(idx.slot())?.tin;
        (tin != 0).then_some(tin)
    }
}

impl Tree {
    pub fn new(shaper: impl Shaper + 'static) -> Self {
        Self::with_config(shaper, TreeConfig::default())
    }

    pub fn with_config(shaper: impl Shaper + 'static, config: TreeConfig) -> Self {
        Self {
            store: NodeStore::new(),
            drivers: super::list::DriverSet::new(),
            layout: super::layout::LayoutEngine::new(Box::new(shaper)),
            interaction: super::gesture::InteractionState::new(),
            motion: super::scroll::MotionScrollEngine::new(),
            scene: super::record::SceneState::new(),
            constraints: Default::default(),
            semantics: super::semantics::SemanticsEngine::new(),
            viewport: super::viewport::ViewportState::new(config.text_scale, config.pixel_scale),
            debug: super::debug::DebugState::default(),
            style: super::style::StyleEngine::new(config.tailwind, config.class_env),
        }
    }

    pub fn row(&mut self, gap: f32) -> Result<NodeId, Error> {
        create::row(self, gap)
    }

    pub fn column(&mut self, gap: f32) -> Result<NodeId, Error> {
        create::column(self, gap)
    }

    /// Column with min 0, shrink 0, and no parent max. Older constructors keep
    /// all constructors use the same sizing defaults.
    pub fn view(&mut self) -> Result<NodeId, Error> {
        create::view(self)
    }

    pub fn grid(&mut self, columns: u16) -> Result<NodeId, Error> {
        create::grid(self, columns)
    }

    /// Grid with explicit column and row tracks. An empty list is [`Error::BadNumber`].
    pub fn grid_tracks(
        &mut self,
        columns: &[TrackSize],
        rows: &[TrackSize],
        gap: f32,
    ) -> Result<NodeId, Error> {
        create::grid_tracks(self, columns, rows, gap)
    }

    /// Inset wrapper. A column, so several children stack and each one stretches
    /// to the inner width. A row here laid siblings out sideways and left the
    /// single child at its content width.
    pub fn padding(&mut self, edges: f32) -> Result<NodeId, Error> {
        create::padding(self, edges)
    }

    pub fn align(&mut self, alignment: Alignment) -> Result<NodeId, Error> {
        create::align(self, alignment)
    }

    pub fn create_list_cell(&mut self, axis: super::list::ListAxis) -> Result<NodeId, Error> {
        create::create_list_cell(self, axis)
    }

    pub(super) fn set_list_child_order(&mut self, parent: NodeId, order: Vec<NodeId>) {
        mutate::set_list_child_order(self, parent, order)
    }

    pub(super) fn set_list_separators(
        &mut self,
        parent: NodeId,
        separators: Option<ListSeparatorCommands>,
    ) {
        mutate::set_list_separators(self, parent, separators)
    }

    pub(super) fn has_nonzero_child_z_index(&self, parent: NodeId) -> bool {
        query::has_nonzero_child_z_index(self, parent)
    }

    pub(super) fn for_each_logical_child(&self, parent: NodeId, visit: impl FnMut(NodeId)) {
        query::for_each_logical_child(self, parent, visit)
    }

    pub(super) fn for_each_logical_child_mut(
        &mut self,
        parent: NodeId,
        visit: impl FnMut(&mut Self, NodeId),
    ) {
        query::for_each_logical_child_mut(self, parent, visit)
    }

    pub fn sized(&mut self, width: f32, height: f32) -> Result<NodeId, Error> {
        create::sized(self, width, height)
    }

    pub fn stack(&mut self) -> Result<NodeId, Error> {
        create::stack(self)
    }

    /// Clips descendants to this border box. A radius of zero is a rectangle.
    ///
    /// Hit testing uses the rounded outline. A point in the corner does not reach a child.
    pub fn clip(&mut self, corner_radius: f32) -> Result<NodeId, Error> {
        create::clip(self, corner_radius)
    }

    /// Composites descendants as one layer. `alpha` is 0–255.
    pub fn opacity(&mut self, alpha: u8) -> Result<NodeId, Error> {
        create::opacity(self, alpha)
    }

    /// A viewport. Children lay out at their full size and may overflow the box.
    ///
    /// The border box is the viewport. `set_scroll_offset` moves paint and hit
    /// testing only, so a scroll frame does not invalidate Taffy's layout cache.
    /// The axis is [`crate::motion::ScrollAxis::Both`].
    pub fn scroll(&mut self) -> Result<NodeId, Error> {
        create::scroll(self)
    }

    /// [`Tree::scroll`] locked to `axis` from the start.
    pub fn scroll_with(&mut self, axis: crate::motion::ScrollAxis) -> Result<NodeId, Error> {
        create::scroll_with(self, axis)
    }

    /// A paint transform around the current origin. Layout ignores it.
    ///
    /// Hit testing inverts the same translate, clockwise rotate, and uniform scale
    /// the recorder pushes.
    ///
    /// The initial transform is identity: no translation, no rotation, scale 1.
    pub fn transform(&mut self) -> Result<NodeId, Error> {
        create::transform(self)
    }

    pub fn text(
        &mut self,
        utf8: impl Into<String>,
        font_size: f32,
        color: [u8; 4],
    ) -> Result<NodeId, Error> {
        create::text(self, utf8, font_size, color)
    }

    pub fn image(
        &mut self,
        source: impl Into<String>,
        width: f32,
        height: f32,
    ) -> Result<NodeId, Error> {
        create::image(self, source, width, height)
    }

    /// Paints its border box and sizes itself to its children.
    ///
    /// `corner_radius` is in scene points. Zero paints a sharp rectangle and does not
    /// change hit testing.
    pub fn decorated(&mut self, color: [u8; 4], corner_radius: f32) -> Result<NodeId, Error> {
        create::decorated(self, color, corner_radius)
    }

    /// A view with pointer listeners participates in target selection.
    pub fn set_event_listener(
        &mut self,
        id: NodeId,
        kind: crate::input::EventKind,
        phase: crate::input::EventPhase,
        enabled: bool,
    ) -> Result<(), Error> {
        create::set_event_listener(self, id, kind, phase, enabled)
    }

    pub fn set_pointer_target(&mut self, id: NodeId) -> Result<(), Error> {
        create::set_pointer_target(self, id)
    }

    pub fn set_zoom_target(&mut self, id: NodeId, enabled: bool) -> Result<(), Error> {
        create::set_zoom_target(self, id, enabled)
    }

    pub fn pointer_region(&mut self) -> Result<NodeId, Error> {
        create::pointer_region(self)
    }

    /// Moves every child of `from` onto `to`. The placeholder stays put.
    pub fn reparent_children(&mut self, from: NodeId, to: NodeId) -> Result<(), Error> {
        mutate::reparent_children(self, from, to)
    }

    pub fn add_child(&mut self, parent: NodeId, child: NodeId) -> Result<(), Error> {
        mutate::add_child(self, parent, child)
    }

    /// Places `child` under `parent`, before `before` when that anchor is set.
    ///
    /// A child that already has a parent moves. Taffy nodes that are still
    /// attached to the scene node stay; `revive` runs only when they were released.
    pub fn insert(
        &mut self,
        parent: NodeId,
        child: NodeId,
        before: Option<NodeId>,
    ) -> Result<(), Error> {
        mutate::insert(self, parent, child, before)
    }

    /// Batch a range within one parent. Cross-parent moves use the general insertion path.
    pub fn reconcile_range(
        &mut self,
        parent: NodeId,
        previous: &[NodeId],
        next: &[NodeId],
        before: Option<NodeId>,
    ) -> Result<Vec<Gesture>, Error> {
        reconcile::reconcile_range(self, parent, previous, next, before)
    }

    /// Detaches `child` from `parent` and queues it for [`Tree::discard_detached`].
    ///
    /// Taffy nodes, paint paragraphs, and picture cache entries stay with the
    /// scene ids. A later [`Tree::insert`] drops the id from the queue and does
    /// not rebuild Taffy. A focused node in the subtree produces [`Gesture::Blur`].
    /// Focus scopes inside the subtree are popped. Handlers on a detached region
    /// are never hit.
    pub fn remove(&mut self, parent: NodeId, child: NodeId) -> Result<Vec<Gesture>, Error> {
        mutate::remove(self, parent, child)
    }

    /// Detaches `child` without queueing [`Tree::discard_detached`].
    ///
    /// The subtree keeps its Taffy nodes and ids across frames. [`Tree::discard`]
    /// is what retires it. A node already queued by [`Tree::remove`] is taken off
    /// that queue. A focused node still produces [`Gesture::Blur`].
    pub fn detach(&mut self, parent: NodeId, child: NodeId) -> Result<Vec<Gesture>, Error> {
        mutate::detach(self, parent, child)
    }

    /// Retires `id` and every descendant. The caller guarantees `id` has no parent.
    ///
    /// `remove` leaves the slots so the subtree can be inserted again. `discard`
    /// is the step that makes those ids unknown. The returned ids are the ones
    /// that were retired, children before their parent. A focused node in the
    /// subtree also produces [`Gesture::Blur`].
    pub fn discard(&mut self, id: NodeId) -> Result<Discarded, Error> {
        retire::discard(self, id)
    }

    pub fn has_pending_discard(&self) -> bool {
        retire::has_pending_discard(self)
    }

    /// Retires subtrees [`Tree::remove`] detached that were not inserted again.
    ///
    /// A child inserted before this call is left in place. Ids already retired
    /// by an earlier [`Tree::discard`] are skipped.
    pub fn discard_detached(&mut self) -> Discarded {
        retire::discard_detached(self)
    }

    /// Queues a parentless non-root node for retirement unless it is inserted again.
    pub fn discard_if_unattached(&mut self, id: NodeId) {
        retire::discard_if_unattached(self, id)
    }

    pub(super) fn retire_postorder(
        &mut self,
        id: NodeId,
        retired: &mut Vec<(NodeId, NodePresenceFlags)>,
    ) -> Result<(), Error> {
        retire::retire_postorder(self, id, retired)
    }

    pub fn parent(&self, id: NodeId) -> Result<Option<NodeId>, Error> {
        query::parent(self, id)
    }

    pub fn first_child(&self, id: NodeId) -> Result<Option<NodeId>, Error> {
        query::first_child(self, id)
    }

    #[doc(hidden)]
    pub fn live_node_count(&self) -> usize {
        query::live_node_count(self)
    }

    #[doc(hidden)]
    pub fn test_text_spans(&self) -> Vec<crate::scene::TextSpan> {
        query::test_text_spans(self)
    }

    pub fn next_sibling(&self, id: NodeId) -> Result<Option<NodeId>, Error> {
        query::next_sibling(self, id)
    }

    pub(super) fn container(&mut self, kind: Kind, style: Style) -> Result<NodeId, Error> {
        create::container(self, kind, style)
    }

    #[doc(hidden)]
    pub fn is_live(&self, id: NodeId) -> bool {
        query::is_live(self, id)
    }

    #[doc(hidden)]
    pub fn create_node(&mut self, kind: CreateKind) -> Result<NodeId, Error> {
        create::create_node(self, kind)
    }

    #[doc(hidden)]
    pub fn set_inline_object(
        &mut self,
        id: NodeId,
        align: InlineAlign,
        alt: Option<Arc<str>>,
    ) -> Result<(), Error> {
        mutate::set_inline_object(self, id, align, alt)
    }

    /// Drops whatever occupies `index` and recycles it until the generation cap.
    pub(super) fn retire(&mut self, index: u32) -> NodePresenceFlags {
        retire::retire(self, index)
    }

    pub(super) fn node(&self, id: NodeId) -> Result<NodeRef<'_>, Error> {
        query::node(self, id)
    }

    pub(super) fn node_mut(&mut self, id: NodeId) -> Result<NodeMut<'_>, Error> {
        query::node_mut(self, id)
    }

    pub(super) fn get(&self, id: NodeId) -> Option<NodeRef<'_>> {
        query::get(self, id)
    }

    /// Every image still attached to the tree, including children of a zero-size clip.
    pub fn image_source_counts(&self) -> HashMap<Arc<str>, u32> {
        query::image_source_counts(self)
    }

    pub fn image_generation(&self) -> u64 {
        query::image_generation(self)
    }

    pub fn image_census(&self) -> crate::semantics::ImageCensus {
        query::image_census(self)
    }

    pub fn layer_epoch(&self) -> u64 {
        query::layer_epoch(self)
    }

    pub fn layer_tree(&self) -> crate::scene::LayerTree {
        query::layer_tree(self)
    }

    pub(super) fn note_canvas_images(&mut self, list: &crate::scene::CanvasList, delta: i32) {
        query::note_canvas_images(self, list, delta)
    }

    pub(super) fn note_image(&mut self, source: &Arc<str>, delta: i32) {
        query::note_image(self, source, delta)
    }

    pub fn set_platform_view(&mut self, node: NodeId, kind: &str) -> Result<(), Error> {
        super::platform_view::set_platform_view(self, node, kind)
    }

    /// The optional SVG path clips a native slot in its local logical points.
    pub fn set_platform_view_with_path(
        &mut self,
        node: NodeId,
        kind: &str,
        svg: Option<&str>,
    ) -> Result<(), Error> {
        super::platform_view::set_platform_view_with_path(self, node, kind, svg)
    }

    pub fn platform_views(&self) -> Vec<super::PlatformViewPlacement> {
        let ctx =
            super::platform_view::PlatformViewCtx::new(&self.store, &self.layout, self.hit_ctx());
        super::platform_view::platform_views(ctx)
    }

    /// Siblings with a non-zero `z_index`, in paint order. `hit` reverses that
    /// order. `None` means every sibling is zero and the default order is enough.
    pub(super) fn ordered_children(&self, id: NodeId, hit: bool) -> Option<Vec<NodeId>> {
        ordered_children(&self.store, id, hit)
    }

    pub(super) fn is_under(&self, node: NodeId, ancestor: NodeId) -> Result<bool, Error> {
        query::is_under(self, node, ancestor)
    }

    pub fn child_count(&self, id: NodeId) -> Result<usize, Error> {
        query::child_count(self, id)
    }

    pub(super) fn child_index(&self, parent: NodeId, child: NodeId) -> Result<usize, Error> {
        query::child_index(self, parent, child)
    }

    pub(super) fn add_subtree_hit_slop(&mut self, start: SlotIdx, delta: u32) {
        query::add_subtree_hit_slop(self, start, delta)
    }

    pub(super) fn sub_subtree_hit_slop(&mut self, start: SlotIdx, delta: u32) {
        query::sub_subtree_hit_slop(self, start, delta)
    }

    pub(super) fn pin_stack_child(&mut self, parent: NodeId, child: NodeId) -> Result<(), Error> {
        mutate::pin_stack_child(self, parent, child)
    }

    pub(super) fn revive(&mut self, id: NodeId) -> Result<(), Error> {
        mutate::revive(self, id)
    }

    pub(super) fn release_taffy(&mut self, id: NodeId) -> Result<(), Error> {
        mutate::release_taffy(self, id)
    }

    pub(super) fn promote(&mut self, parent: NodeId) {
        mutate::promote(self, parent)
    }

    pub(super) fn top(&self, id: NodeId) -> NodeId {
        query::top(self, id)
    }
}

impl Drop for Tree {
    fn drop(&mut self) {
        self.finish_measure();
    }
}

impl Topology for Tree {
    fn links(&self, id: NodeId) -> Result<Links, Error> {
        let node = self.node(id)?;
        Ok(Links {
            parent: node.parent(),
            first: node.first_child(),
            last: node.last_child(),
            prev: node.prev(),
            next: node.next(),
        })
    }

    fn can_parent(&self, id: NodeId) -> Result<bool, Error> {
        Ok(can_parent(self.node(id)?.kind()))
    }

    fn pending_discard(&self, id: NodeId) -> bool {
        self.store.pending_discard.contains(&id)
    }
}

fn can_parent(kind: Kind) -> bool {
    kind != Kind::Image
}

pub(super) fn pins_children(kind: Kind) -> bool {
    matches!(kind, Kind::Stack | Kind::Scroll)
}
