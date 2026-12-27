use std::cell::RefCell;
use std::num::NonZeroU32;
use std::rc::Rc;

use rustc_hash::FxHashMap;
use taffy::NodeId as TaffyId;
use taffy::prelude::*;

use super::geom::{ScrollGeom, TransformGeom};
#[cfg(test)]
use super::payload::{CanvasContent, ExternalContent, ImagePayload, TextPayload};
use super::payload::{Content, Kind, LayoutFlags, PaintFlags, PaintProps};
use super::types::DragClaim;
use super::view::{NodeMut, NodeRef};
use crate::geometry::NodeId;

/// Compact 1-based slot index so `Option<SlotIdx>` occupies 4 bytes.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(in crate::tree) struct SlotIdx(NonZeroU32);

impl SlotIdx {
    #[inline]
    pub(in crate::tree) fn try_from_index(index: u32) -> Option<Self> {
        index.checked_add(1).and_then(NonZeroU32::new).map(Self)
    }

    #[inline]
    pub(in crate::tree) fn from_node(id: NodeId) -> Option<Self> {
        Self::try_from_index(id.index)
    }

    #[inline]
    pub(in crate::tree) const fn index(self) -> u32 {
        self.0.get() - 1
    }

    #[inline]
    pub(in crate::tree) const fn slot(self) -> usize {
        (self.0.get() - 1) as usize
    }

    #[inline]
    pub(in crate::tree) fn to_taffy(self) -> TaffyId {
        TaffyId::new(u64::from(self.index()))
    }

    #[inline]
    pub(in crate::tree) fn from_taffy(id: TaffyId) -> Option<Self> {
        let raw: u64 = id.into();
        u32::try_from(raw).ok().and_then(Self::try_from_index)
    }
}

bitflags::bitflags! {
    #[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
    pub(in crate::tree) struct TopoFlags: u8 {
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
pub(in crate::tree) struct TopoSlot {
    pub(in crate::tree) generation: u32,
    pub(in crate::tree) parent: Option<SlotIdx>,
    pub(in crate::tree) first_child: Option<SlotIdx>,
    pub(in crate::tree) last_child: Option<SlotIdx>,
    pub(in crate::tree) prev: Option<SlotIdx>,
    pub(in crate::tree) next: Option<SlotIdx>,
    pub(in crate::tree) child_count: u32,
    pub(in crate::tree) flow_child_count: u32,
    pub(in crate::tree) subtree_hit_slop: u32,
    pub(in crate::tree) z_index: i32,
    pub(in crate::tree) state: crate::tree::NodeState,
    pub(in crate::tree) layout_flags: LayoutFlags,
    pub(in crate::tree) paint_flags: PaintFlags,
    meta: u16,
}

impl TopoSlot {
    const KIND_MASK: u16 = 0b0000_0111;
    const POINTER_SHIFT: u32 = 3;
    const POINTER_MASK: u16 = 0b0011_1000;
    const FLAGS_SHIFT: u32 = 8;

    fn pack_meta(kind: Kind, pointer: crate::style::PointerEvents, flags: TopoFlags) -> u16 {
        let kind_bits = match kind {
            Kind::View => 0,
            Kind::Stack => 1,
            Kind::Scroll => 2,
            Kind::Text => 3,
            Kind::Image => 4,
        };
        let ptr_bits = match pointer {
            crate::style::PointerEvents::Auto => 0,
            crate::style::PointerEvents::None => 1,
            crate::style::PointerEvents::BoxNone => 2,
            crate::style::PointerEvents::BoxOnly => 3,
            crate::style::PointerEvents::Opaque => 4,
        };
        kind_bits
            | (ptr_bits << Self::POINTER_SHIFT)
            | (u16::from(flags.bits()) << Self::FLAGS_SHIFT)
    }

    pub(in crate::tree) fn vacant(generation: u32) -> Self {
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
            state: crate::tree::NodeState::empty(),
            layout_flags: LayoutFlags::empty(),
            paint_flags: PaintFlags::empty(),
            meta: 0,
        }
    }

    pub(in crate::tree) fn live(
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
            state: crate::tree::NodeState::empty(),
            layout_flags,
            paint_flags,
            meta: Self::pack_meta(kind, crate::style::PointerEvents::Auto, flags),
        }
    }

    #[inline]
    pub(in crate::tree) const fn kind(&self) -> Kind {
        match self.meta & Self::KIND_MASK {
            1 => Kind::Stack,
            2 => Kind::Scroll,
            3 => Kind::Text,
            4 => Kind::Image,
            _ => Kind::View,
        }
    }

    #[inline]
    pub(in crate::tree) const fn pointer_events(&self) -> crate::style::PointerEvents {
        match (self.meta & Self::POINTER_MASK) >> Self::POINTER_SHIFT {
            1 => crate::style::PointerEvents::None,
            2 => crate::style::PointerEvents::BoxNone,
            3 => crate::style::PointerEvents::BoxOnly,
            4 => crate::style::PointerEvents::Opaque,
            _ => crate::style::PointerEvents::Auto,
        }
    }

    #[inline]
    pub(in crate::tree) fn set_pointer_events(&mut self, value: crate::style::PointerEvents) {
        self.meta = Self::pack_meta(self.kind(), value, self.flags());
    }

    #[inline]
    pub(in crate::tree) const fn flags(&self) -> TopoFlags {
        TopoFlags::from_bits_truncate((self.meta >> Self::FLAGS_SHIFT) as u8)
    }

    #[inline]
    pub(in crate::tree) fn set_flags(&mut self, flags: TopoFlags) {
        self.meta = (self.meta & 0x00FF) | (u16::from(flags.bits()) << Self::FLAGS_SHIFT);
    }

    #[inline]
    pub(in crate::tree) fn insert_flags(&mut self, add: TopoFlags) {
        self.set_flags(self.flags() | add);
    }

    #[inline]
    pub(in crate::tree) fn remove_flags(&mut self, remove: TopoFlags) {
        self.set_flags(self.flags() - remove);
    }

    #[inline]
    pub(in crate::tree) fn set_flag(&mut self, flag: TopoFlags, on: bool) {
        let mut flags = self.flags();
        flags.set(flag, on);
        self.set_flags(flags);
    }

    #[inline]
    pub(in crate::tree) const fn is_live(&self) -> bool {
        self.flags().contains(TopoFlags::LIVE)
    }

    #[inline]
    pub(in crate::tree) const fn is_layout_active(&self) -> bool {
        self.flags().contains(TopoFlags::LAYOUT_ACTIVE)
    }

    #[inline]
    pub(in crate::tree) const fn is_text(&self) -> bool {
        matches!(self.kind(), Kind::Text)
    }

    #[inline]
    pub(in crate::tree) const fn is_measured(&self) -> bool {
        matches!(self.kind(), Kind::Text | Kind::Image)
    }
}

/// Dense SoA committed geometry slot (32 bytes).
#[derive(Clone, Copy, Default)]
pub(in crate::tree) struct GeomSlot {
    pub(in crate::tree) x: f32,
    pub(in crate::tree) y: f32,
    pub(in crate::tree) w: f32,
    pub(in crate::tree) h: f32,
    pub(in crate::tree) content_x: f32,
    pub(in crate::tree) content_y: f32,
    pub(in crate::tree) content_w: f32,
    pub(in crate::tree) content_h: f32,
}

const _: () = assert!(size_of::<TopoSlot>() == 48);
const _: () = assert!(size_of::<GeomSlot>() == 32);
const _: () = assert!(size_of::<Content>() <= 16);

#[derive(Default)]
pub(in crate::tree) struct BehaviorData {
    pub(in crate::tree) pointer: bool,
    pub(in crate::tree) zoom: bool,
    pub(in crate::tree) focusable: bool,
    pub(in crate::tree) semantics_hidden: bool,
    pub(in crate::tree) component_state: crate::tree::NodeState,
    pub(in crate::tree) event_mask: crate::input::EventMask,
    /// Wins a drag from this region before the scroll chain does.
    pub(in crate::tree) drag_claim: DragClaim,
    pub(in crate::tree) recognizers: crate::input::RecognizerSet,
    pub(in crate::tree) semantics: Option<crate::semantics::SemanticsHint>,
}

bitflags::bitflags! {
    #[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
    pub(in crate::tree) struct NodePresenceFlags: u8 {
        const HAS_MOTION          = 1 << 0;
        const HAS_CONSTRAINT      = 1 << 1;
        const HAS_SCROLL_RULE     = 1 << 2;
        const HAS_INTERACTION     = 1 << 3;
        const CONSTRAINT_ANCESTOR = 1 << 4;
    }
}

#[derive(Clone, Copy, Debug, Default)]
pub(in crate::tree) struct EulerSpan {
    pub(in crate::tree) tin: u32,
    pub(in crate::tree) tout: u32,
}

#[derive(Default)]
pub(in crate::tree) struct EulerCache {
    pub(in crate::tree) valid: bool,
    pub(in crate::tree) spans: Vec<EulerSpan>,
}

/// Unified SoA node storage indexed by [`SlotIdx`] (`NodeId.index`).
pub(in crate::tree) struct NodeArena {
    pub(in crate::tree) topo: Vec<TopoSlot>,
    pub(in crate::tree) geom: Vec<GeomSlot>,
    pub(in crate::tree) styles: Vec<Rc<Style>>,
    pub(in crate::tree) contents: Vec<Content>,
    pub(in crate::tree) presence: Vec<NodePresenceFlags>,
    pub(in crate::tree) euler: RefCell<EulerCache>,
    euler_version: u64,
    pub(in crate::tree) paint: FxHashMap<SlotIdx, Box<PaintProps>>,
    pub(in crate::tree) transform: FxHashMap<SlotIdx, TransformGeom>,
    pub(in crate::tree) behavior: FxHashMap<SlotIdx, Box<BehaviorData>>,
    pub(in crate::tree) layout_spec: FxHashMap<SlotIdx, crate::tree::LayoutSpec>,
    pub(in crate::tree) default_style: Rc<Style>,
}

impl Default for NodeArena {
    fn default() -> Self {
        Self {
            topo: Vec::new(),
            geom: Vec::new(),
            styles: Vec::new(),
            contents: Vec::new(),
            presence: Vec::new(),
            euler: RefCell::new(EulerCache::default()),
            euler_version: 0,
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
    pub(in crate::tree) fn idx(&self, id: NodeId) -> Result<SlotIdx, crate::Error> {
        let slot = self.topo.get(id.slot()).ok_or(crate::Error::UnknownNode)?;
        if slot.generation != id.generation || !slot.is_live() {
            return Err(crate::Error::UnknownNode);
        }
        SlotIdx::try_from_index(id.index).ok_or(crate::Error::UnknownNode)
    }

    #[inline]
    pub(in crate::tree) fn opt_idx(&self, id: NodeId) -> Option<SlotIdx> {
        self.idx(id).ok()
    }

    #[inline]
    pub(in crate::tree) fn id_of(&self, idx: SlotIdx) -> NodeId {
        NodeId {
            index: idx.index(),
            generation: self.topo[idx.slot()].generation,
        }
    }

    #[inline]
    pub(in crate::tree) fn node(&self, id: NodeId) -> Result<NodeRef<'_>, crate::Error> {
        let idx = self.idx(id)?;
        Ok(NodeRef { arena: self, idx })
    }

    #[inline]
    pub(in crate::tree) fn get(&self, id: NodeId) -> Option<NodeRef<'_>> {
        self.node(id).ok()
    }

    #[inline]
    pub(in crate::tree) fn node_mut(&mut self, id: NodeId) -> Result<NodeMut<'_>, crate::Error> {
        let idx = self.idx(id)?;
        Ok(NodeMut { arena: self, idx })
    }

    #[inline]
    pub(in crate::tree) fn mut_at(&mut self, idx: SlotIdx) -> NodeMut<'_> {
        NodeMut { arena: self, idx }
    }

    #[inline]
    pub(in crate::tree) fn presence(&self, slot: u32) -> NodePresenceFlags {
        self.presence
            .get(slot as usize)
            .copied()
            .unwrap_or_default()
    }

    #[inline]
    pub(in crate::tree) fn add_presence(&mut self, slot: u32, flags: NodePresenceFlags) {
        if let Some(entry) = self.presence.get_mut(slot as usize) {
            entry.insert(flags);
        }
    }

    #[inline]
    #[allow(
        dead_code,
        reason = "symmetry with add_presence for targeted presence clears"
    )]
    pub(in crate::tree) fn remove_presence(&mut self, slot: u32, flags: NodePresenceFlags) {
        if let Some(entry) = self.presence.get_mut(slot as usize) {
            entry.remove(flags);
        }
    }

    pub(in crate::tree) fn mark_constraint_ancestors(&mut self, id: NodeId) {
        let mut cursor = self.opt_idx(id);
        while let Some(idx) = cursor {
            let slot = idx.slot();
            if self.presence[slot].contains(NodePresenceFlags::CONSTRAINT_ANCESTOR) {
                break;
            }
            self.presence[slot].insert(NodePresenceFlags::CONSTRAINT_ANCESTOR);
            cursor = self.topo[slot].parent;
        }
    }

    #[inline]
    pub(in crate::tree) fn invalidate_euler(&mut self) {
        self.euler.get_mut().valid = false;
        self.euler_version = self.euler_version.wrapping_add(1);
    }

    #[inline]
    pub(in crate::tree) fn euler_version(&self) -> u64 {
        self.euler_version
    }

    /// O(1) interval check whenever the paint-order Euler tour is fresh and both nodes are rooted;
    /// falls back to parent walk for detached or unlisted subtrees.
    pub(in crate::tree) fn contains(&self, target: NodeId, mut hit: NodeId) -> bool {
        if hit == target {
            return true;
        }
        {
            let euler = self.euler.borrow();
            if euler.valid {
                let Some(t_idx) = self.opt_idx(target) else {
                    return false;
                };
                let Some(h_idx) = self.opt_idx(hit) else {
                    return false;
                };
                if let (Some(&ts), Some(&hs)) =
                    (euler.spans.get(t_idx.slot()), euler.spans.get(h_idx.slot()))
                    && ts.tin != 0
                    && hs.tin != 0
                {
                    return ts.tin <= hs.tin && hs.tin <= ts.tout;
                }
            }
        }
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

    pub(in crate::tree) fn allocate_slot(&mut self) -> Result<SlotIdx, crate::Error> {
        let index = u32::try_from(self.topo.len()).map_err(|_| crate::Error::NodeIdsExhausted)?;
        let idx = SlotIdx::try_from_index(index).ok_or(crate::Error::NodeIdsExhausted)?;
        self.topo.push(TopoSlot::vacant(1));
        self.geom.push(GeomSlot::default());
        self.styles.push(Rc::clone(&self.default_style));
        self.contents.push(Content::Container);
        self.presence.push(NodePresenceFlags::empty());
        Ok(idx)
    }

    pub(in crate::tree) fn init_slot(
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
        let reads_parent = crate::tree::layout_arena::reads_parent(&style);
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
        self.presence[slot] = NodePresenceFlags::empty();
    }

    pub(in crate::tree) fn clear_slot(&mut self, idx: SlotIdx) {
        let slot = idx.slot();
        let generation = self.topo[slot].generation;
        self.topo[slot] = TopoSlot::vacant(generation);
        self.geom[slot] = GeomSlot::default();
        self.styles[slot] = Rc::clone(&self.default_style);
        self.contents[slot] = Content::Container;
        self.presence[slot] = NodePresenceFlags::empty();
        self.paint.remove(&idx);
        self.transform.remove(&idx);
        self.behavior.remove(&idx);
        self.layout_spec.remove(&idx);
        self.invalidate_euler();
    }

    #[cfg(test)]
    pub(in crate::tree) fn memory_stats(&self) -> (usize, usize, usize, usize, usize, usize) {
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
            * (size_of::<SlotIdx>() + size_of::<crate::tree::LayoutSpec>() + 1);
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
