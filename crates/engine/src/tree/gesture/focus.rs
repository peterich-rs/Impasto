use super::{Error, FocusDirection, Gesture, HashMap, NodeId, NodeState, Tree};

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum FocusOrientation {
    Horizontal,
    Vertical,
    Both,
}

#[derive(Clone, Copy)]
pub(in crate::tree) struct FocusGroup {
    orientation: FocusOrientation,
    wrap: bool,
    last: Option<NodeId>,
}

impl Tree {
    /// Whether a primary tap on inert background dismisses the focused editor.
    pub fn set_blur_on_outside_tap(&mut self, enabled: bool) {
        self.interaction.blur_on_outside_tap = enabled;
    }

    /// Marks `id` as a tap-to-focus target. Any node may carry the flag.
    /// Clearing it on the focused node blurs.
    pub fn set_focusable(&mut self, id: NodeId, focusable: bool) -> Result<Vec<Gesture>, Error> {
        self.node_mut(id)?.set_focusable_flag(focusable);
        self.mark_semantics_text(id);
        if !focusable && self.interaction.focused() == Some(id) {
            Ok(self.move_focus(None))
        } else {
            Ok(Vec::new())
        }
    }

    pub fn focused(&self) -> Option<NodeId> {
        self.interaction.focused()
    }

    /// Whether `id` is marked focusable. Unknown ids are [`Error::UnknownNode`].
    pub fn is_focusable(&self, id: NodeId) -> Result<bool, Error> {
        Ok(self.node(id)?.is_focusable())
    }

    /// Moves focus to `id` when it is marked focusable. The returned transition
    /// is empty when `id` is already focused.
    pub fn focus(&mut self, id: NodeId) -> Result<Vec<Gesture>, Error> {
        if !self.node(id)?.is_focusable() {
            return Err(Error::NotFocusable);
        }
        if !self.hit_ctx().inside_scope(id) {
            return Ok(Vec::new());
        }
        Ok(self.move_focus(Some(id)))
    }

    pub fn blur(&mut self) -> Vec<Gesture> {
        self.move_focus(None)
    }

    pub(in crate::tree) fn move_focus(&mut self, next: Option<NodeId>) -> Vec<Gesture> {
        if next.is_some_and(|id| !self.hit_ctx().inside_scope(id)) {
            return Vec::new();
        }
        let visible = self.interaction.pointers.keyboard_modality
            || next.is_some_and(|id| {
                self.get(id)
                    .and_then(|node| node.text())
                    .is_some_and(|text| text.editor.is_some())
            });
        if let Some(id) = next {
            self.set_state_bit(id, NodeState::FOCUS_VISIBLE, visible);
        }
        if self.interaction.focused == next {
            return Vec::new();
        }
        let mut gestures = Vec::new();
        if let Some(old) = self.interaction.focused.take() {
            self.set_state_bit(old, NodeState::FOCUSED, false);
            self.set_state_bit(old, NodeState::FOCUS_VISIBLE, false);
            let mut current = Some(old);
            while let Some(node) = current {
                if next.is_some_and(|id| self.store.nodes.contains(node, id)) {
                    break;
                }
                self.set_state_bit(node, NodeState::FOCUS_WITHIN, false);
                current = self.get(node).and_then(|n| n.parent());
            }
            self.mark_semantics_text(old);
            gestures.push(Gesture::Blur(old));
        }
        if let Some(id) = next {
            self.interaction.focused = Some(id);
            if let Some(group) = self
                .focus_group_of(id)
                .and_then(|group| self.interaction.focus_groups.get_mut(&group))
            {
                group.last = Some(id);
            }
            self.set_state_bit(id, NodeState::FOCUSED, true);
            let mut current = Some(id);
            while let Some(node) = current {
                if self
                    .get(node)
                    .is_some_and(|n| n.state().contains(NodeState::FOCUS_WITHIN))
                {
                    break;
                }
                self.set_state_bit(node, NodeState::FOCUS_WITHIN, true);
                current = self.get(node).and_then(|n| n.parent());
            }
            self.mark_semantics_text(id);
            gestures.push(Gesture::Focus(id));
        }
        gestures
    }

    /// Restricts focus to `id` and its descendants. A focus outside the new
    /// scope is cleared.
    pub fn push_focus_scope(&mut self, id: NodeId) -> Result<Vec<Gesture>, Error> {
        self.node(id)?;
        self.interaction.scopes.push(id);
        if self
            .interaction
            .focused
            .is_some_and(|focused| !self.hit_ctx().inside_scope(focused))
        {
            Ok(self.move_focus(None))
        } else {
            Ok(Vec::new())
        }
    }

    /// Drops the innermost scope. An empty stack stays empty.
    pub fn pop_focus_scope(&mut self) -> bool {
        self.interaction.scopes.pop().is_some()
    }

    /// Removes this scope and reports whether it was the active scope.
    pub fn remove_focus_scope(&mut self, id: NodeId) -> bool {
        let Some(index) = self
            .interaction
            .scopes
            .iter()
            .rposition(|scope| *scope == id)
        else {
            return false;
        };
        let was_active = index + 1 == self.interaction.scopes.len();
        self.interaction.scopes.remove(index);
        was_active
    }

    pub fn active_focus_scope(&self) -> Option<NodeId> {
        self.interaction.active_scope()
    }

    pub fn set_focus_group(
        &mut self,
        id: NodeId,
        spec: Option<(FocusOrientation, bool)>,
    ) -> Result<(), Error> {
        self.node(id)?;
        if let Some((orientation, wrap)) = spec {
            let last = self
                .interaction
                .focus_groups
                .get(&id)
                .and_then(|group| group.last);
            self.interaction.focus_groups.insert(
                id,
                FocusGroup {
                    orientation,
                    wrap,
                    last,
                },
            );
        } else {
            self.interaction.focus_groups.remove(&id);
        }
        Ok(())
    }

    fn focus_group_of(&self, id: NodeId) -> Option<NodeId> {
        if self.interaction.focus_groups.is_empty() {
            return None;
        }
        let mut parent = self.get(id)?.parent();
        while let Some(id) = parent {
            if !self.hit_ctx().inside_scope(id) {
                return None;
            }
            if self.interaction.focus_groups.contains_key(&id) {
                return Some(id);
            }
            parent = self.get(id)?.parent();
        }
        None
    }

    pub fn focus_group_key(&mut self, key: crate::session::Key) -> Option<Vec<Gesture>> {
        use crate::session::Key;
        let focused = self.interaction.focused()?;
        let id = self.focus_group_of(focused)?;
        let group = self.interaction.focus_groups.get(&id)?;
        let horizontal = group.orientation != FocusOrientation::Vertical;
        let vertical = group.orientation != FocusOrientation::Horizontal;
        let mut nodes = Vec::new();
        self.collect_focusable(id, &mut nodes);
        nodes.retain(|&node| self.focus_group_of(node) == Some(id));
        let index = nodes.iter().position(|node| *node == focused)?;
        let last = nodes.len() - 1;
        let next = match key {
            Key::Home => 0,
            Key::End => last,
            Key::Left if horizontal => {
                if index == 0 && group.wrap {
                    last
                } else {
                    index.saturating_sub(1)
                }
            }
            Key::Up if vertical => {
                if index == 0 && group.wrap {
                    last
                } else {
                    index.saturating_sub(1)
                }
            }
            Key::Right if horizontal => {
                if index == last && group.wrap {
                    0
                } else {
                    (index + 1).min(last)
                }
            }
            Key::Down if vertical => {
                if index == last && group.wrap {
                    0
                } else {
                    (index + 1).min(last)
                }
            }
            _ => return None,
        };
        self.interaction.pointers.keyboard_modality = true;
        Some(self.move_focus(Some(nodes[next])))
    }

    /// Moves focus by tree order or by geometry, inside the active scope.
    pub fn focus_step(&mut self, direction: FocusDirection) -> Vec<Gesture> {
        self.interaction.pointers.keyboard_modality = true;
        let Some(root) = self.interaction.active_scope().or(self.store.root) else {
            return Vec::new();
        };
        let mut nodes = Vec::new();
        self.collect_focusable(root, &mut nodes);
        if nodes.is_empty() {
            return Vec::new();
        }
        if matches!(direction, FocusDirection::Next | FocusDirection::Previous)
            && nodes.iter().any(|id| self.focus_order(*id).is_some())
        {
            let mut keyed: Vec<(usize, NodeId)> = nodes.iter().copied().enumerate().collect();
            keyed.sort_by(|left, right| {
                let left_order = self.focus_order(left.1).unwrap_or(i32::MAX);
                let right_order = self.focus_order(right.1).unwrap_or(i32::MAX);
                left_order.cmp(&right_order).then(left.0.cmp(&right.0))
            });
            nodes = keyed.into_iter().map(|(_, id)| id).collect();
        }
        let tabbing = matches!(direction, FocusDirection::Next | FocusDirection::Previous);
        let mut current_stop = self.interaction.focused();
        if tabbing && !self.interaction.focus_groups.is_empty() {
            let mut stops = Vec::new();
            let mut group_indices = HashMap::new();
            for node in nodes {
                if let Some(id) = self.focus_group_of(node) {
                    let index = *group_indices.entry(id).or_insert_with(|| {
                        stops.push(node);
                        stops.len() - 1
                    });
                    let selected = |n| {
                        self.node_state(n)
                            .unwrap_or_default()
                            .contains(NodeState::SELECTED)
                    };
                    if selected(node)
                        || (!selected(stops[index])
                            && self.interaction.focus_groups[&id].last == Some(node))
                    {
                        stops[index] = node;
                    }
                } else {
                    stops.push(node);
                }
            }
            if let Some(group) = self
                .interaction
                .focused()
                .and_then(|id| self.focus_group_of(id))
                && let Some(index) = group_indices.get(&group)
            {
                current_stop = Some(stops[*index]);
            }
            nodes = stops;
        }
        let next = match current_stop {
            None => nodes[0],
            Some(current) => match direction {
                FocusDirection::Next => step_index(&nodes, current, 1),
                FocusDirection::Previous => step_index(&nodes, current, -1),
                FocusDirection::Left
                | FocusDirection::Right
                | FocusDirection::Up
                | FocusDirection::Down => self
                    .geometric_focus(&nodes, current, direction)
                    .unwrap_or(current),
            },
        };
        self.move_focus(Some(next))
    }

    fn collect_focusable(&self, id: NodeId, out: &mut Vec<NodeId>) {
        if !self.hit_ctx().inside_scope(id) {
            return;
        }
        let Some(node) = self.get(id) else {
            return;
        };
        if node.layout_flags().intersects(
            super::super::node::LayoutFlags::HIDDEN
                | super::super::node::LayoutFlags::INLINE_HIDDEN
                | super::super::node::LayoutFlags::LIST_SPARE,
        ) || node
            .paint_flags()
            .contains(super::super::node::PaintFlags::CULL_PAINT)
        {
            return;
        }
        if !node.state().contains(NodeState::DISABLED)
            && node.is_focusable()
            && node.w() > 0.0
            && node.h() > 0.0
        {
            out.push(id);
        }
        if node
            .paint_flags()
            .contains(super::super::node::PaintFlags::CLIP)
            && (node.w() == 0.0 || node.h() == 0.0)
        {
            return;
        }
        self.for_each_logical_child(id, |child| self.collect_focusable(child, out));
    }

    fn focus_order(&self, id: NodeId) -> Option<i32> {
        self.get(id)?.semantics()?.order
    }

    fn geometric_focus(
        &self,
        nodes: &[NodeId],
        current: NodeId,
        direction: FocusDirection,
    ) -> Option<NodeId> {
        let origin = self.scene_rect(current).ok()?;
        let band_h = (origin.h * 0.5).max(1.0);
        let origin_mid_y = origin.y + origin.h * 0.5;
        let band_of = |rect: crate::tree::Rect| -> i32 {
            let mid = rect.y + rect.h * 0.5;
            {
                let band = ((mid - origin_mid_y) / band_h).round();
                #[expect(
                    clippy::cast_possible_truncation,
                    reason = "a focus band is a small signed row distance"
                )]
                {
                    band as i32
                }
            }
        };
        let others: Vec<(NodeId, crate::tree::Rect)> = nodes
            .iter()
            .copied()
            .filter(|id| *id != current)
            .filter_map(|id| Some((id, self.scene_rect(id).ok()?)))
            .collect();
        match direction {
            FocusDirection::Left | FocusDirection::Right => {
                let mut band: Vec<(f32, NodeId)> = others
                    .iter()
                    .filter(|(_, rect)| band_of(*rect) == 0)
                    .map(|(id, rect)| (rect.x, *id))
                    .collect();
                band.sort_by(|left, right| {
                    left.0
                        .partial_cmp(&right.0)
                        .unwrap_or(std::cmp::Ordering::Equal)
                });
                if direction == FocusDirection::Right {
                    band.into_iter()
                        .find(|(x, _)| *x > origin.x + 0.5)
                        .map(|(_, id)| id)
                } else {
                    band.into_iter()
                        .rfind(|(x, _)| *x + 0.5 < origin.x)
                        .map(|(_, id)| id)
                }
            }
            FocusDirection::Up | FocusDirection::Down => {
                let step = if direction == FocusDirection::Up {
                    -1
                } else {
                    1
                };
                let mut best: Option<i32> = None;
                for (_, rect) in &others {
                    let delta = band_of(*rect);
                    if delta == 0 || delta.signum() != step {
                        continue;
                    }
                    best = Some(match best {
                        Some(current_best) if delta.abs() < current_best.abs() => delta,
                        Some(current_best) => current_best,
                        None => delta,
                    });
                }
                let band = best?;
                others
                    .iter()
                    .filter(|(_, rect)| band_of(*rect) == band)
                    .max_by(|left, right| {
                        overlap_x(origin, left.1)
                            .partial_cmp(&overlap_x(origin, right.1))
                            .unwrap_or(std::cmp::Ordering::Equal)
                            .then_with(|| {
                                center_distance(origin, right.1)
                                    .partial_cmp(&center_distance(origin, left.1))
                                    .unwrap_or(std::cmp::Ordering::Equal)
                            })
                    })
                    .map(|(id, _)| *id)
            }
            FocusDirection::Next | FocusDirection::Previous => None,
        }
    }

    /// Drop press, drag, hover, and focus inside a `display: none` subtree.
    pub(in crate::tree) fn conceal(&mut self, id: NodeId) -> Vec<Gesture> {
        let mut gestures = self.blur_contained(id);
        gestures.extend(self.cancel_routes_in(id));
        gestures
    }

    pub(in crate::tree) fn blur_contained(&mut self, root: NodeId) -> Vec<Gesture> {
        let Some(focused) = self.interaction.focused() else {
            return Vec::new();
        };
        match self.is_under(focused, root) {
            Ok(true) => self.move_focus(None),
            _ => Vec::new(),
        }
    }
}

fn step_index(nodes: &[NodeId], current: NodeId, delta: isize) -> NodeId {
    let Some(index) = nodes.iter().position(|id| *id == current) else {
        return nodes[0];
    };
    let len = nodes.len() as isize;
    let next = (index as isize + delta).rem_euclid(len) as usize;
    nodes[next]
}

fn overlap_x(current: crate::tree::Rect, other: crate::tree::Rect) -> f32 {
    let start = current.x.max(other.x);
    let end = (current.x + current.w).min(other.x + other.w);
    (end - start).max(0.0)
}

fn center_distance(current: crate::tree::Rect, other: crate::tree::Rect) -> f32 {
    let dx = (other.x + other.w * 0.5) - (current.x + current.w * 0.5);
    let dy = (other.y + other.h * 0.5) - (current.y + current.h * 0.5);
    dx * dx + dy * dy
}
