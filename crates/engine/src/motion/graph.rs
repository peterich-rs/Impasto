//! Pure-data native scalar value and derived computation graph (`MotionGraph`).
//!
//! Zero dependency on `Tree` or QuickJS: UI and Raster share this exact evaluation kernel.

use rustc_hash::FxHashMap;

/// 21-bit generation cap so `(generation << 32) | index` fits losslessly in IEEE-754 `f64`
/// (exact JS integer handles `< 2^53`).
const MAX_VALUE_GENERATION: u32 = (1 << 21) - 1;

/// Sentinel invalid `ValueId` used when a remapped derived input is no longer live.
const INVALID_VALUE_ID: ValueId = ValueId {
    index: u32::MAX,
    generation: u32::MAX,
};

/// Generational handle to a scalar value or derived computation node in a [`MotionGraph`].
///
/// Releasing a value recycles its slot into the freelist with an incremented `generation`,
/// preventing ABA corruption when stale JS handles reference a reused slot.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ValueId {
    pub index: u32,
    pub generation: u32,
}

impl ValueId {
    #[inline]
    pub const fn new(index: u32, generation: u32) -> Self {
        Self { index, generation }
    }

    /// Packs `(index, generation)` into a 53-bit-safe raw `u64` for JS handle transport.
    #[inline]
    pub const fn to_raw(self) -> u64 {
        ((self.generation as u64) << 32) | (self.index as u64)
    }

    /// Unpacks a raw `u64` produced by [`Self::to_raw`].
    #[inline]
    pub const fn from_raw(raw: u64) -> Self {
        #[expect(
            clippy::cast_possible_truncation,
            reason = "low 32 bits store slot index and high bits store generation"
        )]
        Self {
            index: raw as u32,
            generation: (raw >> 32) as u32,
        }
    }
}

/// Behavior of [`DerivedOp::Interpolate`] outside `input_range`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Extrapolate {
    #[default]
    Extend,
    Clamp,
    Identity,
}

/// Pure native derived value operation.
#[derive(Clone, Debug, PartialEq)]
pub enum DerivedOp {
    Add(ValueId, ValueId),
    AddConst(ValueId, f32),
    Sub(ValueId, ValueId),
    SubConst(ValueId, f32),
    ConstSub(f32, ValueId),
    Mul(ValueId, ValueId),
    MulConst(ValueId, f32),
    Div(ValueId, ValueId),
    DivConst(ValueId, f32),
    ConstDiv(f32, ValueId),
    Mod(ValueId, f32),
    Clamp {
        input: ValueId,
        min: f32,
        max: f32,
    },
    Interpolate {
        input: ValueId,
        input_range: Vec<f32>,
        output_range: Vec<f32>,
        extrapolate_left: Extrapolate,
        extrapolate_right: Extrapolate,
    },
    DiffClamp {
        input: ValueId,
        min: f32,
        max: f32,
        state: f32,
        last_input: Option<f32>,
    },
}

impl DerivedOp {
    fn inputs(&self) -> [Option<ValueId>; 2] {
        match *self {
            Self::Add(a, b) | Self::Sub(a, b) | Self::Mul(a, b) | Self::Div(a, b) => {
                [Some(a), Some(b)]
            }
            Self::AddConst(a, _)
            | Self::SubConst(a, _)
            | Self::ConstSub(_, a)
            | Self::MulConst(a, _)
            | Self::DivConst(a, _)
            | Self::ConstDiv(_, a)
            | Self::Mod(a, _)
            | Self::Clamp { input: a, .. }
            | Self::Interpolate { input: a, .. }
            | Self::DiffClamp { input: a, .. } => [Some(a), None],
        }
    }

    fn remap_inputs(&mut self, remap: &FxHashMap<ValueId, ValueId>) {
        let map = |id: &mut ValueId| {
            *id = remap.get(id).copied().unwrap_or(INVALID_VALUE_ID);
        };
        match self {
            Self::Add(a, b) | Self::Sub(a, b) | Self::Mul(a, b) | Self::Div(a, b) => {
                map(a);
                map(b);
            }
            Self::AddConst(a, _)
            | Self::SubConst(a, _)
            | Self::ConstSub(_, a)
            | Self::MulConst(a, _)
            | Self::DivConst(a, _)
            | Self::ConstDiv(_, a)
            | Self::Mod(a, _)
            | Self::Clamp { input: a, .. }
            | Self::Interpolate { input: a, .. }
            | Self::DiffClamp { input: a, .. } => map(a),
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
enum GraphNode {
    Source {
        base: f32,
        offset: f32,
        velocity_per_sec: f32,
    },
    Derived {
        op: DerivedOp,
        cached: f32,
    },
}

#[derive(Clone, Debug, PartialEq)]
struct GraphEntry {
    node: GraphNode,
    dirty: bool,
}

#[derive(Clone, Debug, PartialEq)]
struct GraphSlot {
    generation: u32,
    entry: Option<GraphEntry>,
}

impl GraphEntry {
    fn value(&self) -> f32 {
        match &self.node {
            GraphNode::Source { base, offset, .. } => *base + *offset,
            GraphNode::Derived { cached, .. } => *cached,
        }
    }
}

/// Reusable scratch buffer ignored by `PartialEq` and not cloned across snapshots.
#[derive(Debug, Default)]
struct ScratchMask(Vec<bool>);

impl Clone for ScratchMask {
    fn clone(&self) -> Self {
        Self(Vec::new())
    }
}

impl PartialEq for ScratchMask {
    fn eq(&self, _other: &Self) -> bool {
        true
    }
}

/// Dense, hole-free compiled subgraph (`0..K` in topological order) shipped to Raster.
///
/// Maps dense `0..K` handles back to the UI `MotionGraph`'s generational [`ValueId`]s
/// via `original_ids` only during handoff export/restore.
#[derive(Clone, Debug, PartialEq)]
pub struct CompiledSubgraph {
    graph: MotionGraph,
    original_ids: Box<[ValueId]>,
}

impl CompiledSubgraph {
    #[inline]
    pub fn graph(&self) -> &MotionGraph {
        &self.graph
    }

    #[inline]
    pub fn graph_mut(&mut self) -> &mut MotionGraph {
        &mut self.graph
    }

    #[inline]
    pub fn original_ids(&self) -> &[ValueId] {
        &self.original_ids
    }

    /// Maps a dense `0..K` [`ValueId`] back to its UI [`ValueId`].
    #[inline]
    pub fn original_id(&self, dense_id: ValueId) -> ValueId {
        self.original_ids
            .get(dense_id.index as usize)
            .copied()
            .unwrap_or(dense_id)
    }

    /// Snapshots `(ui_value_id, state, last_input)` for every `DiffClamp` node in this subgraph.
    pub fn diff_clamp_states_original_into(&self, out: &mut Vec<(ValueId, f32, Option<f32>)>) {
        self.graph.diff_clamp_states_into(out);
        for (id, _, _) in out.iter_mut() {
            *id = self.original_id(*id);
        }
    }

    pub fn diff_clamp_states_original(&self) -> Vec<(ValueId, f32, Option<f32>)> {
        let mut out = Vec::new();
        self.diff_clamp_states_original_into(&mut out);
        out
    }

    /// Restores `DiffClamp` states keyed by original UI [`ValueId`]s into this dense subgraph.
    pub fn restore_diff_clamp_states_original(&mut self, states: &[(ValueId, f32, Option<f32>)]) {
        for &(orig_id, new_state, new_last_input) in states {
            if let Some(pos) = self.original_ids.iter().position(|&id| id == orig_id) {
                let dense_id = ValueId::new(crate::cast::u32_from_usize(pos), 0);
                self.graph
                    .restore_diff_clamp_states(&[(dense_id, new_state, new_last_input)]);
            }
        }
    }
}

/// Thread-agnostic native computation graph for animated values and derived expressions.
///
/// Released slots are recycled via `free_slots` with per-slot generations while `eval_order`
/// preserves strict topological order across arbitrary release/create cycles.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct MotionGraph {
    slots: Vec<GraphSlot>,
    free_slots: Vec<u32>,
    eval_order: Vec<u32>,
    live_count: usize,
    any_dirty: bool,
    dirty_buf: ScratchMask,
}

impl MotionGraph {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn live_count(&self) -> usize {
        self.live_count
    }

    pub fn slot_capacity(&self) -> usize {
        self.slots.len()
    }

    #[inline]
    pub fn is_live(&self, id: ValueId) -> bool {
        self.slots
            .get(id.index as usize)
            .is_some_and(|slot| slot.generation == id.generation && slot.entry.is_some())
    }

    #[inline]
    fn slot_entry(&self, id: ValueId) -> Option<&GraphEntry> {
        let slot = self.slots.get(id.index as usize)?;
        if slot.generation == id.generation {
            slot.entry.as_ref()
        } else {
            None
        }
    }

    #[inline]
    fn slot_entry_mut(&mut self, id: ValueId) -> Option<&mut GraphEntry> {
        let slot = self.slots.get_mut(id.index as usize)?;
        if slot.generation == id.generation {
            slot.entry.as_mut()
        } else {
            None
        }
    }

    fn alloc_slot(&mut self, entry: GraphEntry) -> ValueId {
        if let Some(idx) = self.free_slots.pop() {
            let slot = &mut self.slots[idx as usize];
            slot.entry = Some(entry);
            let id = ValueId::new(idx, slot.generation);
            self.eval_order.push(idx);
            self.live_count += 1;
            return id;
        }
        let idx = crate::cast::u32_from_usize(self.slots.len());
        self.slots.push(GraphSlot {
            generation: 0,
            entry: Some(entry),
        });
        self.eval_order.push(idx);
        self.live_count += 1;
        ValueId::new(idx, 0)
    }

    /// Returns all live [`ValueId`]s equal to or transitively derived from `sources`.
    pub fn dependent_values(&self, sources: &[ValueId]) -> Vec<ValueId> {
        let len = self.slots.len();
        let mut reachable = vec![false; len];
        for &src in sources {
            if self.is_live(src) {
                reachable[src.index as usize] = true;
            }
        }
        let mut out = Vec::new();
        for &idx_u32 in &self.eval_order {
            let idx = idx_u32 as usize;
            let Some(entry) = self.slots[idx].entry.as_ref() else {
                continue;
            };
            if !reachable[idx]
                && let GraphNode::Derived { op, .. } = &entry.node
                && op
                    .inputs()
                    .into_iter()
                    .flatten()
                    .any(|input| self.is_live(input) && reachable[input.index as usize])
            {
                reachable[idx] = true;
            }
            if reachable[idx] {
                out.push(ValueId::new(idx_u32, self.slots[idx].generation));
            }
        }
        out
    }

    /// Compiles all values reachable from `roots` (transitive downstream dependents plus all
    /// required upstream inputs) into a dense, hole-free `0..K` [`CompiledSubgraph`].
    pub fn compile_dense_subgraph(
        &self,
        roots: &[ValueId],
    ) -> (CompiledSubgraph, FxHashMap<ValueId, ValueId>) {
        let len = self.slots.len();
        let mut keep = vec![false; len];
        for &root in roots {
            if self.is_live(root) {
                keep[root.index as usize] = true;
            }
        }
        // Forward pass in topological order: keep all transitive dependents of `roots`.
        for &idx_u32 in &self.eval_order {
            let idx = idx_u32 as usize;
            let Some(entry) = self.slots[idx].entry.as_ref() else {
                continue;
            };
            if !keep[idx]
                && let GraphNode::Derived { op, .. } = &entry.node
                && op
                    .inputs()
                    .into_iter()
                    .flatten()
                    .any(|input| self.is_live(input) && keep[input.index as usize])
            {
                keep[idx] = true;
            }
        }
        // Backward pass in reverse topological order: keep all upstream inputs required to evaluate kept derived nodes.
        for &idx_u32 in self.eval_order.iter().rev() {
            let idx = idx_u32 as usize;
            if !keep[idx] {
                continue;
            }
            if let Some(GraphEntry {
                node: GraphNode::Derived { op, .. },
                ..
            }) = self.slots[idx].entry.as_ref()
            {
                for input in op.inputs().into_iter().flatten() {
                    if self.is_live(input) {
                        keep[input.index as usize] = true;
                    }
                }
            }
        }

        let mut remap = FxHashMap::default();
        let mut original_ids = Vec::new();
        for &idx_u32 in &self.eval_order {
            let idx = idx_u32 as usize;
            if !keep[idx] || self.slots[idx].entry.is_none() {
                continue;
            }
            let orig = ValueId::new(idx_u32, self.slots[idx].generation);
            let dense = ValueId::new(crate::cast::u32_from_usize(original_ids.len()), 0);
            remap.insert(orig, dense);
            original_ids.push(orig);
        }

        let mut slots = Vec::with_capacity(original_ids.len());
        let mut eval_order = Vec::with_capacity(original_ids.len());
        let mut any_dirty = false;
        for (dense_idx, &orig) in original_ids.iter().enumerate() {
            let mut entry = self.slots[orig.index as usize]
                .entry
                .clone()
                .expect("kept subgraph slot is live");
            if let GraphNode::Derived { op, .. } = &mut entry.node {
                op.remap_inputs(&remap);
            }
            any_dirty |= entry.dirty;
            slots.push(GraphSlot {
                generation: 0,
                entry: Some(entry),
            });
            eval_order.push(crate::cast::u32_from_usize(dense_idx));
        }

        let live_count = slots.len();
        let graph = Self {
            slots,
            free_slots: Vec::new(),
            eval_order,
            live_count,
            any_dirty,
            dirty_buf: ScratchMask::default(),
        };
        (
            CompiledSubgraph {
                graph,
                original_ids: original_ids.into_boxed_slice(),
            },
            remap,
        )
    }

    /// Returns the input `ValueId`s of a live derived node, or `[None, None]` for sources/missing nodes.
    pub fn derived_inputs(&self, id: ValueId) -> [Option<ValueId>; 2] {
        match self.slot_entry(id).map(|e| &e.node) {
            Some(GraphNode::Derived { op, .. }) => op.inputs(),
            _ => [None, None],
        }
    }

    /// Snapshots `(ValueId, state, last_input)` for every live `DiffClamp` node.
    pub fn diff_clamp_states_into(&self, out: &mut Vec<(ValueId, f32, Option<f32>)>) {
        out.clear();
        for &idx_u32 in &self.eval_order {
            let idx = idx_u32 as usize;
            if let Some(GraphEntry {
                node:
                    GraphNode::Derived {
                        op:
                            DerivedOp::DiffClamp {
                                state, last_input, ..
                            },
                        ..
                    },
                ..
            }) = self.slots[idx].entry.as_ref()
            {
                out.push((
                    ValueId::new(idx_u32, self.slots[idx].generation),
                    *state,
                    *last_input,
                ));
            }
        }
    }

    pub fn diff_clamp_states(&self) -> Vec<(ValueId, f32, Option<f32>)> {
        let mut out = Vec::new();
        self.diff_clamp_states_into(&mut out);
        out
    }

    /// Restores previously snapshotted `DiffClamp` states on handoff from Raster.
    pub fn restore_diff_clamp_states(&mut self, states: &[(ValueId, f32, Option<f32>)]) {
        for &(id, new_state, new_last_input) in states {
            if !new_state.is_finite() || new_last_input.is_some_and(|v| !v.is_finite()) {
                continue;
            }
            let Some(entry) = self.slot_entry_mut(id) else {
                continue;
            };
            if let GraphNode::Derived {
                op:
                    DerivedOp::DiffClamp {
                        state,
                        last_input,
                        min,
                        max,
                        ..
                    },
                cached,
            } = &mut entry.node
            {
                let clamped = clamp_finite(new_state, *min, *max);
                *state = clamped;
                *last_input = new_last_input;
                *cached = clamped;
                entry.dirty = true;
                self.any_dirty = true;
            }
        }
    }

    /// Creates a mutable scalar `MotionValue` slot initialized to `initial`.
    pub fn create_value(&mut self, initial: f32) -> ValueId {
        let initial = if initial.is_finite() { initial } else { 0.0 };
        self.alloc_slot(GraphEntry {
            node: GraphNode::Source {
                base: initial,
                offset: 0.0,
                velocity_per_sec: 0.0,
            },
            dirty: false,
        })
    }

    /// Creates a pure native `DerivedValue` node referencing existing live values.
    pub fn create_derived(&mut self, mut op: DerivedOp) -> Option<ValueId> {
        for input in op.inputs().into_iter().flatten() {
            if !self.is_live(input) {
                return None;
            }
        }
        match &op {
            DerivedOp::Interpolate {
                input_range,
                output_range,
                ..
            } if input_range.len() < 2
                || input_range.len() != output_range.len()
                || input_range.windows(2).any(|w| {
                    !matches!(w[0].partial_cmp(&w[1]), Some(std::cmp::Ordering::Less))
                }) =>
            {
                return None;
            }
            DerivedOp::Clamp { min, max, .. }
                if !min.is_finite() || !max.is_finite() || min > max =>
            {
                return None;
            }
            DerivedOp::DiffClamp {
                min,
                max,
                state,
                last_input,
                ..
            } if !min.is_finite()
                || !max.is_finite()
                || min > max
                || !state.is_finite()
                || last_input.is_some_and(|v| !v.is_finite()) =>
            {
                return None;
            }
            _ => {}
        }
        let initial = self.eval_op(&mut op);
        Some(self.alloc_slot(GraphEntry {
            node: GraphNode::Derived {
                op,
                cached: initial,
            },
            dirty: false,
        }))
    }

    /// Releases a value slot into the freelist and bumps its generation so stale handles cannot ABA-collide.
    pub fn release(&mut self, id: ValueId) -> bool {
        let Some(slot) = self.slots.get_mut(id.index as usize) else {
            return false;
        };
        if slot.generation != id.generation || slot.entry.take().is_none() {
            return false;
        }
        slot.generation = slot.generation.wrapping_add(1) & MAX_VALUE_GENERATION;
        self.free_slots.push(id.index);
        self.eval_order.retain(|&idx| idx != id.index);
        self.live_count = self.live_count.saturating_sub(1);
        if self.live_count == 0 {
            self.any_dirty = false;
        }
        true
    }

    /// Reads the current evaluated scalar value (`base + offset` for sources, cached value for derived).
    pub fn get(&self, id: ValueId) -> Option<f32> {
        self.slot_entry(id).map(GraphEntry::value)
    }

    /// Returns `true` when `id` refers to a live mutable source slot (not a derived node).
    pub fn is_source(&self, id: ValueId) -> bool {
        matches!(
            self.slot_entry(id).map(|e| &e.node),
            Some(GraphNode::Source { .. })
        )
    }

    /// Reads the raw `base` component (excluding additive `offset`) of a mutable source slot.
    pub fn base(&self, id: ValueId) -> Option<f32> {
        match self.slot_entry(id).map(|e| &e.node) {
            Some(GraphNode::Source { base, .. }) => Some(*base),
            _ => None,
        }
    }

    /// Reads the current instantaneous velocity in units/second (`0.0` for derived or missing nodes).
    pub fn velocity(&self, id: ValueId) -> f32 {
        match self.slot_entry(id).map(|e| &e.node) {
            Some(GraphNode::Source {
                velocity_per_sec, ..
            }) => *velocity_per_sec,
            _ => 0.0,
        }
    }

    /// Sets the base value of a mutable source slot and resets its velocity to `0.0`.
    pub fn set(&mut self, id: ValueId, value: f32) -> bool {
        self.set_with_velocity(id, value, 0.0)
    }

    /// Sets the base value and instantaneous velocity (units/s) of a mutable source slot.
    pub fn set_with_velocity(&mut self, id: ValueId, value: f32, velocity_per_sec: f32) -> bool {
        if !value.is_finite() {
            return false;
        }
        let vel = if velocity_per_sec.is_finite() {
            velocity_per_sec
        } else {
            0.0
        };
        let Some(entry) = self.slot_entry_mut(id) else {
            return false;
        };
        let GraphNode::Source {
            base,
            velocity_per_sec: stored_vel,
            ..
        } = &mut entry.node
        else {
            return false;
        };
        *stored_vel = vel;
        if (*base - value).abs() > f32::EPSILON {
            *base = value;
            entry.dirty = true;
            self.any_dirty = true;
            true
        } else {
            false
        }
    }

    /// Sets the additive offset on a mutable source slot (useful for drag/gesture continuation).
    pub fn set_offset(&mut self, id: ValueId, new_offset: f32) -> bool {
        if !new_offset.is_finite() {
            return false;
        }
        let Some(entry) = self.slot_entry_mut(id) else {
            return false;
        };
        let GraphNode::Source { offset, .. } = &mut entry.node else {
            return false;
        };
        if (*offset - new_offset).abs() > f32::EPSILON {
            *offset = new_offset;
            entry.dirty = true;
            self.any_dirty = true;
            true
        } else {
            false
        }
    }

    /// Merges `offset` into `base` and resets `offset = 0.0` without changing effective value.
    pub fn flatten_offset(&mut self, id: ValueId) -> bool {
        let Some(entry) = self.slot_entry_mut(id) else {
            return false;
        };
        let GraphNode::Source { base, offset, .. } = &mut entry.node else {
            return false;
        };
        *base += *offset;
        *offset = 0.0;
        true
    }

    /// Moves `base` into `offset` and resets `base = 0.0` without changing effective value.
    pub fn extract_offset(&mut self, id: ValueId) -> bool {
        let Some(entry) = self.slot_entry_mut(id) else {
            return false;
        };
        let GraphNode::Source { base, offset, .. } = &mut entry.node else {
            return false;
        };
        *offset += *base;
        *base = 0.0;
        true
    }

    /// Evaluates dirty derived nodes in topological order without allocating a return list.
    pub fn evaluate_dirty_quiet(&mut self) {
        if !self.any_dirty {
            return;
        }
        self.any_dirty = false;
        let len = self.slots.len();
        let mut dirty_mask = std::mem::take(&mut self.dirty_buf.0);
        dirty_mask.clear();
        dirty_mask.resize(len, false);
        for order_pos in 0..self.eval_order.len() {
            let idx = self.eval_order[order_pos] as usize;
            let Some(entry) = self.slots[idx].entry.as_ref() else {
                continue;
            };
            match &entry.node {
                GraphNode::Source { .. } => {
                    if entry.dirty {
                        dirty_mask[idx] = true;
                        if let Some(entry_mut) = self.slots[idx].entry.as_mut() {
                            entry_mut.dirty = false;
                        }
                    }
                }
                GraphNode::Derived { op, .. } => {
                    let input_dirty = op.inputs().into_iter().flatten().any(|input| {
                        self.is_live(input)
                            && dirty_mask
                                .get(input.index as usize)
                                .copied()
                                .unwrap_or(false)
                    });
                    if !entry.dirty && !input_dirty {
                        continue;
                    }
                    let Some(mut extracted) = self.slots[idx].entry.take() else {
                        continue;
                    };
                    if let GraphNode::Derived {
                        ref mut op,
                        ref mut cached,
                    } = extracted.node
                    {
                        let next = self.eval_op(op);
                        let moved = (*cached - next).abs() > f32::EPSILON || extracted.dirty;
                        *cached = next;
                        extracted.dirty = false;
                        if moved {
                            dirty_mask[idx] = true;
                        }
                    }
                    self.slots[idx].entry = Some(extracted);
                }
            }
        }
        self.dirty_buf.0 = dirty_mask;
    }

    /// Propagates dirty flags in topological order and returns every [`ValueId`] touched this pass.
    pub fn evaluate_dirty(&mut self) -> Vec<ValueId> {
        if !self.any_dirty {
            return Vec::new();
        }
        self.any_dirty = false;
        let len = self.slots.len();
        let mut dirty_mask = std::mem::take(&mut self.dirty_buf.0);
        dirty_mask.clear();
        dirty_mask.resize(len, false);
        let mut changed = Vec::new();
        for order_pos in 0..self.eval_order.len() {
            let idx_u32 = self.eval_order[order_pos];
            let idx = idx_u32 as usize;
            let generation = self.slots[idx].generation;
            let Some(entry) = self.slots[idx].entry.as_ref() else {
                continue;
            };
            match &entry.node {
                GraphNode::Source { .. } => {
                    if entry.dirty {
                        dirty_mask[idx] = true;
                        changed.push(ValueId::new(idx_u32, generation));
                        if let Some(entry_mut) = self.slots[idx].entry.as_mut() {
                            entry_mut.dirty = false;
                        }
                    }
                }
                GraphNode::Derived { op, .. } => {
                    let input_dirty = op.inputs().into_iter().flatten().any(|input| {
                        self.is_live(input)
                            && dirty_mask
                                .get(input.index as usize)
                                .copied()
                                .unwrap_or(false)
                    });
                    if !entry.dirty && !input_dirty {
                        continue;
                    }
                    // Temporarily extract op to evaluate without conflicting borrows.
                    let Some(mut extracted) = self.slots[idx].entry.take() else {
                        continue;
                    };
                    if let GraphNode::Derived {
                        ref mut op,
                        ref mut cached,
                    } = extracted.node
                    {
                        let next = self.eval_op(op);
                        let moved = (*cached - next).abs() > f32::EPSILON || extracted.dirty;
                        *cached = next;
                        extracted.dirty = false;
                        if moved {
                            dirty_mask[idx] = true;
                            changed.push(ValueId::new(idx_u32, generation));
                        }
                    }
                    self.slots[idx].entry = Some(extracted);
                }
            }
        }
        self.dirty_buf.0 = dirty_mask;
        changed
    }

    fn eval_op(&self, op: &mut DerivedOp) -> f32 {
        let read = |id: ValueId| self.get(id).unwrap_or(0.0);
        let raw = match op {
            DerivedOp::Add(a, b) => read(*a) + read(*b),
            DerivedOp::AddConst(a, c) => read(*a) + *c,
            DerivedOp::Sub(a, b) => read(*a) - read(*b),
            DerivedOp::SubConst(a, c) => read(*a) - *c,
            DerivedOp::ConstSub(c, a) => *c - read(*a),
            DerivedOp::Mul(a, b) => read(*a) * read(*b),
            DerivedOp::MulConst(a, c) => read(*a) * *c,
            DerivedOp::Div(a, b) => {
                let denom = read(*b);
                if denom.abs() > f32::EPSILON {
                    read(*a) / denom
                } else {
                    0.0
                }
            }
            DerivedOp::DivConst(a, c) => {
                if c.abs() > f32::EPSILON {
                    read(*a) / *c
                } else {
                    0.0
                }
            }
            DerivedOp::ConstDiv(c, a) => {
                let denom = read(*a);
                if denom.abs() > f32::EPSILON {
                    *c / denom
                } else {
                    0.0
                }
            }
            DerivedOp::Mod(a, m) => {
                if m.abs() > f32::EPSILON {
                    read(*a).rem_euclid(*m)
                } else {
                    0.0
                }
            }
            DerivedOp::Clamp { input, min, max } => clamp_finite(read(*input), *min, *max),
            DerivedOp::Interpolate {
                input,
                input_range,
                output_range,
                extrapolate_left,
                extrapolate_right,
            } => interpolate_scalar(
                read(*input),
                input_range,
                output_range,
                *extrapolate_left,
                *extrapolate_right,
            ),
            DerivedOp::DiffClamp {
                input,
                min,
                max,
                state,
                last_input,
            } => {
                let current = read(*input);
                match *last_input {
                    None => {
                        *last_input = Some(current);
                        *state = clamp_finite(current, *min, *max);
                    }
                    Some(prev) => {
                        let diff = current - prev;
                        *last_input = Some(current);
                        *state = clamp_finite(*state + diff, *min, *max);
                    }
                }
                *state
            }
        };
        if raw.is_finite() { raw } else { 0.0 }
    }
}

fn clamp_finite(value: f32, min: f32, max: f32) -> f32 {
    if !value.is_finite() || !min.is_finite() || !max.is_finite() || min > max {
        return 0.0;
    }
    value.max(min).min(max)
}

fn interpolate_scalar(
    x: f32,
    input_range: &[f32],
    output_range: &[f32],
    extrapolate_left: Extrapolate,
    extrapolate_right: Extrapolate,
) -> f32 {
    let last = input_range.len() - 1;
    if x < input_range[0] {
        return match extrapolate_left {
            Extrapolate::Clamp => output_range[0],
            Extrapolate::Identity => x,
            Extrapolate::Extend => {
                let t = (x - input_range[0]) / (input_range[1] - input_range[0]);
                output_range[0] + t * (output_range[1] - output_range[0])
            }
        };
    }
    if x > input_range[last] {
        return match extrapolate_right {
            Extrapolate::Clamp => output_range[last],
            Extrapolate::Identity => x,
            Extrapolate::Extend => {
                let t = (x - input_range[last - 1]) / (input_range[last] - input_range[last - 1]);
                output_range[last - 1] + t * (output_range[last] - output_range[last - 1])
            }
        };
    }
    for i in 0..last {
        if x <= input_range[i + 1] {
            let t = (x - input_range[i]) / (input_range[i + 1] - input_range[i]);
            return output_range[i] + t * (output_range[i + 1] - output_range[i]);
        }
    }
    output_range[last]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn squashy_derived_graph_evaluates_topologically() {
        let mut graph = MotionGraph::new();
        let squash = graph.create_value(1.0);
        let pop = graph.create_value(1.0);
        // sx = (1 + (1 - squash) * 0.55) * pop
        let one_minus_squash = graph
            .create_derived(DerivedOp::ConstSub(1.0, squash))
            .unwrap();
        let spread = graph
            .create_derived(DerivedOp::MulConst(one_minus_squash, 0.55))
            .unwrap();
        let widened = graph
            .create_derived(DerivedOp::AddConst(spread, 1.0))
            .unwrap();
        let sx = graph.create_derived(DerivedOp::Mul(widened, pop)).unwrap();
        // sy = squash * pop
        let sy = graph.create_derived(DerivedOp::Mul(squash, pop)).unwrap();

        assert!((graph.get(sx).unwrap() - 1.0).abs() < 1e-6);
        assert!((graph.get(sy).unwrap() - 1.0).abs() < 1e-6);

        graph.set(squash, 0.8);
        graph.set(pop, 1.1);
        let touched = graph.evaluate_dirty();
        assert!(touched.contains(&sx));
        assert!(touched.contains(&sy));
        let expected_sx = (1.0 + (1.0 - 0.8) * 0.55) * 1.1;
        let expected_sy = 0.8 * 1.1;
        assert!((graph.get(sx).unwrap() - expected_sx).abs() < 1e-5);
        assert!((graph.get(sy).unwrap() - expected_sy).abs() < 1e-5);
    }

    #[test]
    fn interpolate_and_diff_clamp_work() {
        let mut graph = MotionGraph::new();
        let scroll = graph.create_value(0.0);
        let opacity = graph
            .create_derived(DerivedOp::Interpolate {
                input: scroll,
                input_range: vec![0.0, 100.0, 200.0],
                output_range: vec![1.0, 0.5, 0.0],
                extrapolate_left: Extrapolate::Clamp,
                extrapolate_right: Extrapolate::Clamp,
            })
            .unwrap();
        let header = graph
            .create_derived(DerivedOp::DiffClamp {
                input: scroll,
                min: 0.0,
                max: 56.0,
                state: 0.0,
                last_input: None,
            })
            .unwrap();

        graph.set(scroll, 150.0);
        graph.evaluate_dirty();
        assert!((graph.get(opacity).unwrap() - 0.25).abs() < 1e-5);
        assert!((graph.get(header).unwrap() - 56.0).abs() < 1e-5);

        // Scroll back up by 20px -> diffClamp immediately reveals 20px (56 - 20 = 36).
        graph.set(scroll, 130.0);
        graph.evaluate_dirty();
        assert!((graph.get(header).unwrap() - 36.0).abs() < 1e-5);

        // Offset flatten/extract preserves effective value.
        graph.set_offset(scroll, 20.0);
        graph.evaluate_dirty();
        assert!((graph.get(scroll).unwrap() - 150.0).abs() < 1e-5);
        graph.flatten_offset(scroll);
        assert!((graph.get(scroll).unwrap() - 150.0).abs() < 1e-5);
        graph.extract_offset(scroll);
        assert!((graph.get(scroll).unwrap() - 150.0).abs() < 1e-5);
    }

    #[test]
    fn clamp_and_diff_clamp_reject_invalid_bounds_without_panicking() {
        let mut graph = MotionGraph::new();
        let src = graph.create_value(10.0);

        for (min, max) in [
            (100.0, 0.0),
            (f32::NAN, 10.0),
            (0.0, f32::NAN),
            (f32::NEG_INFINITY, 10.0),
            (0.0, f32::INFINITY),
        ] {
            assert_eq!(
                graph.create_derived(DerivedOp::Clamp {
                    input: src,
                    min,
                    max,
                }),
                None
            );
            assert_eq!(
                graph.create_derived(DerivedOp::DiffClamp {
                    input: src,
                    min,
                    max,
                    state: 0.0,
                    last_input: None,
                }),
                None
            );
        }

        assert_eq!(
            graph.create_derived(DerivedOp::DiffClamp {
                input: src,
                min: 0.0,
                max: 10.0,
                state: f32::NAN,
                last_input: None,
            }),
            None
        );
        assert_eq!(
            graph.create_derived(DerivedOp::DiffClamp {
                input: src,
                min: 0.0,
                max: 10.0,
                state: 0.0,
                last_input: Some(f32::INFINITY),
            }),
            None
        );
        assert_eq!(clamp_finite(10.0, 100.0, 0.0), 0.0);
        assert_eq!(clamp_finite(f32::NAN, 0.0, 10.0), 0.0);
    }

    #[test]
    fn freelist_reuses_slots_without_aba_and_preserves_topological_order() {
        let mut graph = MotionGraph::new();
        let a = graph.create_value(1.0);
        let b = graph.create_value(2.0);
        let c = graph.create_derived(DerivedOp::Add(a, b)).unwrap();

        // Release slot 0 (`a`), then allocate a derived node depending on `c` (slot 2).
        // It must reuse slot 0 with generation 1 while evaluating strictly after `c`.
        assert!(graph.release(a));
        assert!(!graph.is_live(a));
        assert!(!graph.set(a, 99.0));

        let d = graph.create_derived(DerivedOp::MulConst(c, 3.0)).unwrap();
        assert_eq!(d.index, a.index);
        assert_eq!(d.generation, a.generation + 1);
        assert_eq!(graph.slot_capacity(), 3);

        // Stale handle `a` must not mutate or read the reused slot `d`.
        assert_eq!(graph.get(a), None);
        assert!(!graph.set(a, 50.0));

        // Mutating `b` must propagate `b -> c -> d` even though `d.index < c.index`.
        graph.set(b, 5.0);
        let touched = graph.evaluate_dirty();
        assert!(touched.contains(&c));
        assert!(touched.contains(&d));
        // `a` is dead (reads 0.0), so c = 0 + 5 = 5, d = 5 * 3 = 15.
        assert!((graph.get(c).unwrap() - 5.0).abs() < 1e-6);
        assert!((graph.get(d).unwrap() - 15.0).abs() < 1e-6);

        // Repeated create/release cycles never grow `slots` unboundedly.
        for _ in 0..500 {
            let v = graph.create_value(42.0);
            assert!(graph.release(v));
        }
        assert!(graph.slot_capacity() <= 4);
    }

    #[test]
    fn compile_dense_subgraph_packs_sparse_graph_and_remaps_handoff() {
        let mut graph = MotionGraph::new();
        let mut junk = Vec::new();
        for i in 0..20 {
            junk.push(graph.create_value(i as f32));
        }
        let src = graph.create_value(10.0);
        let clamped = graph
            .create_derived(DerivedOp::DiffClamp {
                input: src,
                min: 0.0,
                max: 50.0,
                state: 0.0,
                last_input: None,
            })
            .unwrap();
        for id in junk {
            graph.release(id);
        }

        let (mut subgraph, remap) = graph.compile_dense_subgraph(&[src]);
        assert_eq!(subgraph.graph().live_count(), 2);
        assert_eq!(subgraph.graph().slot_capacity(), 2);
        let dense_src = remap[&src];
        let dense_clamped = remap[&clamped];
        assert_eq!(dense_src, ValueId::new(0, 0));
        assert_eq!(dense_clamped, ValueId::new(1, 0));
        assert_eq!(subgraph.original_id(dense_src), src);
        assert_eq!(subgraph.original_id(dense_clamped), clamped);

        subgraph.graph_mut().set(dense_src, 25.0);
        subgraph.graph_mut().evaluate_dirty_quiet();
        assert!((subgraph.graph().get(dense_clamped).unwrap() - 25.0).abs() < 1e-6);

        let handoff = subgraph.diff_clamp_states_original();
        assert_eq!(handoff.len(), 1);
        assert_eq!(handoff[0].0, clamped);
        assert!((handoff[0].1 - 25.0).abs() < 1e-6);
    }
}
