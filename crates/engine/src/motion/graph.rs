//! Pure-data native scalar value and derived computation graph (`MotionGraph`).
//!
//! Zero dependency on `Tree` or QuickJS: UI and Raster share this exact evaluation kernel.

/// Handle to a scalar value or derived computation node in a [`MotionGraph`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ValueId(pub u32);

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

/// Thread-agnostic native computation graph for animated values and derived expressions.
///
/// Derived nodes may only reference strictly earlier [`ValueId`]s, so node index order is
/// guaranteed acyclic and topologically sorted—enabling single-pass O(N) dirty propagation.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct MotionGraph {
    entries: Vec<Option<GraphEntry>>,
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

    pub fn is_live(&self, id: ValueId) -> bool {
        self.entries.get(id.0 as usize).is_some_and(Option::is_some)
    }

    /// Returns all live [`ValueId`]s equal to or transitively derived from `sources`.
    pub fn dependent_values(&self, sources: &[ValueId]) -> Vec<ValueId> {
        let len = self.entries.len();
        let mut reachable = vec![false; len];
        for &src in sources {
            if let Some(slot) = reachable.get_mut(src.0 as usize)
                && self.is_live(src)
            {
                *slot = true;
            }
        }
        let mut out = Vec::new();
        for (idx, entry) in self.entries.iter().enumerate() {
            let Some(entry) = entry.as_ref() else {
                continue;
            };
            if !reachable[idx]
                && let GraphNode::Derived { op, .. } = &entry.node
                && op
                    .inputs()
                    .into_iter()
                    .flatten()
                    .any(|input| reachable.get(input.0 as usize).copied().unwrap_or(false))
            {
                reachable[idx] = true;
            }
            if reachable[idx] {
                out.push(ValueId(crate::cast::u32_from_usize(idx)));
            }
        }
        out
    }

    /// Returns a compact clone containing only values reachable from `roots`
    /// (all upstream inputs and transitive downstream dependents), preserving [`ValueId`] indices.
    pub fn extract_subgraph(&self, roots: &[ValueId]) -> Self {
        let len = self.entries.len();
        let mut keep = vec![false; len];
        for &root in roots {
            if let Some(slot) = keep.get_mut(root.0 as usize)
                && self.is_live(root)
            {
                *slot = true;
            }
        }
        // Forward pass: keep all transitive dependents of `roots`.
        for (idx, entry) in self.entries.iter().enumerate() {
            let Some(entry) = entry.as_ref() else {
                continue;
            };
            if !keep[idx]
                && let GraphNode::Derived { op, .. } = &entry.node
                && op
                    .inputs()
                    .into_iter()
                    .flatten()
                    .any(|input| keep.get(input.0 as usize).copied().unwrap_or(false))
            {
                keep[idx] = true;
            }
        }
        // Backward pass: keep all upstream inputs required to evaluate kept derived nodes.
        for idx in (0..len).rev() {
            if !keep[idx] {
                continue;
            }
            if let Some(GraphEntry {
                node: GraphNode::Derived { op, .. },
                ..
            }) = self.entries[idx].as_ref()
            {
                for input in op.inputs().into_iter().flatten() {
                    if let Some(slot) = keep.get_mut(input.0 as usize)
                        && self.is_live(input)
                    {
                        *slot = true;
                    }
                }
            }
        }
        let mut entries: Vec<Option<GraphEntry>> = self
            .entries
            .iter()
            .enumerate()
            .map(|(idx, entry)| if keep[idx] { entry.clone() } else { None })
            .collect();
        while matches!(entries.last(), Some(None)) {
            entries.pop();
        }
        let live_count = entries.iter().filter(|e| e.is_some()).count();
        let any_dirty = entries.iter().flatten().any(|e| e.dirty);
        Self {
            entries,
            live_count,
            any_dirty,
            dirty_buf: ScratchMask::default(),
        }
    }

    /// Returns the input `ValueId`s of a live derived node, or `[None, None]` for sources/missing nodes.
    pub fn derived_inputs(&self, id: ValueId) -> [Option<ValueId>; 2] {
        match self
            .entries
            .get(id.0 as usize)
            .and_then(Option::as_ref)
            .map(|e| &e.node)
        {
            Some(GraphNode::Derived { op, .. }) => op.inputs(),
            _ => [None, None],
        }
    }

    /// Snapshots `(ValueId, state, last_input)` for every live `DiffClamp` node.
    pub fn diff_clamp_states_into(&self, out: &mut Vec<(ValueId, f32, Option<f32>)>) {
        out.clear();
        for (idx, entry) in self.entries.iter().enumerate() {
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
            }) = entry
            {
                out.push((
                    ValueId(crate::cast::u32_from_usize(idx)),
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
            let Some(Some(entry)) = self.entries.get_mut(id.0 as usize) else {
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
        let id = ValueId(crate::cast::u32_from_usize(self.entries.len()));
        self.entries.push(Some(GraphEntry {
            node: GraphNode::Source {
                base: initial,
                offset: 0.0,
                velocity_per_sec: 0.0,
            },
            dirty: false,
        }));
        self.live_count += 1;
        id
    }

    /// Creates a pure native `DerivedValue` node referencing existing earlier values.
    pub fn create_derived(&mut self, mut op: DerivedOp) -> Option<ValueId> {
        let next_idx = self.entries.len();
        for input in op.inputs().into_iter().flatten() {
            if (input.0 as usize) >= next_idx || !self.is_live(input) {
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
        let id = ValueId(crate::cast::u32_from_usize(next_idx));
        self.entries.push(Some(GraphEntry {
            node: GraphNode::Derived {
                op,
                cached: initial,
            },
            dirty: false,
        }));
        self.live_count += 1;
        Some(id)
    }

    /// Releases a value slot. Trailing tombstones are trimmed and full empty storage is cleared.
    pub fn release(&mut self, id: ValueId) -> bool {
        let Some(slot) = self.entries.get_mut(id.0 as usize) else {
            return false;
        };
        if slot.take().is_none() {
            return false;
        }
        self.live_count = self.live_count.saturating_sub(1);
        if self.live_count == 0 {
            self.entries.clear();
            self.any_dirty = false;
        } else {
            while matches!(self.entries.last(), Some(None)) {
                self.entries.pop();
            }
        }
        true
    }

    /// Reads the current evaluated scalar value (`base + offset` for sources, cached value for derived).
    pub fn get(&self, id: ValueId) -> Option<f32> {
        self.entries
            .get(id.0 as usize)
            .and_then(Option::as_ref)
            .map(GraphEntry::value)
    }

    /// Returns `true` when `id` refers to a live mutable source slot (not a derived node).
    pub fn is_source(&self, id: ValueId) -> bool {
        matches!(
            self.entries
                .get(id.0 as usize)
                .and_then(Option::as_ref)
                .map(|e| &e.node),
            Some(GraphNode::Source { .. })
        )
    }

    /// Reads the raw `base` component (excluding additive `offset`) of a mutable source slot.
    pub fn base(&self, id: ValueId) -> Option<f32> {
        match self
            .entries
            .get(id.0 as usize)
            .and_then(Option::as_ref)
            .map(|e| &e.node)
        {
            Some(GraphNode::Source { base, .. }) => Some(*base),
            _ => None,
        }
    }

    /// Reads the current instantaneous velocity in units/second (`0.0` for derived or missing nodes).
    pub fn velocity(&self, id: ValueId) -> f32 {
        match self
            .entries
            .get(id.0 as usize)
            .and_then(Option::as_ref)
            .map(|e| &e.node)
        {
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
        let Some(Some(entry)) = self.entries.get_mut(id.0 as usize) else {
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
        let Some(Some(entry)) = self.entries.get_mut(id.0 as usize) else {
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
        let Some(Some(entry)) = self.entries.get_mut(id.0 as usize) else {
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
        let Some(Some(entry)) = self.entries.get_mut(id.0 as usize) else {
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
        let len = self.entries.len();
        let mut dirty_mask = std::mem::take(&mut self.dirty_buf.0);
        dirty_mask.clear();
        dirty_mask.resize(len, false);
        for idx in 0..len {
            let Some(entry) = self.entries[idx].as_ref() else {
                continue;
            };
            match &entry.node {
                GraphNode::Source { .. } => {
                    if entry.dirty {
                        dirty_mask[idx] = true;
                        if let Some(entry_mut) = self.entries[idx].as_mut() {
                            entry_mut.dirty = false;
                        }
                    }
                }
                GraphNode::Derived { op, .. } => {
                    let input_dirty =
                        op.inputs().into_iter().flatten().any(|input| {
                            dirty_mask.get(input.0 as usize).copied().unwrap_or(false)
                        });
                    if !entry.dirty && !input_dirty {
                        continue;
                    }
                    let Some(mut extracted) = self.entries[idx].take() else {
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
                    self.entries[idx] = Some(extracted);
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
        let len = self.entries.len();
        let mut dirty_mask = std::mem::take(&mut self.dirty_buf.0);
        dirty_mask.clear();
        dirty_mask.resize(len, false);
        let mut changed = Vec::new();
        for idx in 0..len {
            let Some(entry) = self.entries[idx].as_ref() else {
                continue;
            };
            match &entry.node {
                GraphNode::Source { .. } => {
                    if entry.dirty {
                        dirty_mask[idx] = true;
                        changed.push(ValueId(crate::cast::u32_from_usize(idx)));
                        if let Some(entry_mut) = self.entries[idx].as_mut() {
                            entry_mut.dirty = false;
                        }
                    }
                }
                GraphNode::Derived { op, .. } => {
                    let input_dirty =
                        op.inputs().into_iter().flatten().any(|input| {
                            dirty_mask.get(input.0 as usize).copied().unwrap_or(false)
                        });
                    if !entry.dirty && !input_dirty {
                        continue;
                    }
                    // Temporarily extract op to evaluate without conflicting borrows.
                    let Some(mut extracted) = self.entries[idx].take() else {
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
                            changed.push(ValueId(crate::cast::u32_from_usize(idx)));
                        }
                    }
                    self.entries[idx] = Some(extracted);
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
}
