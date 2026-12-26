use super::{
    Error, FocusDirection, FxHashMap, Gesture, InteractionState, NodeId, NodePresenceFlags,
    NodeState, Tree,
};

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

impl InteractionState {
    pub(super) fn pop_focus_scope(&mut self) -> bool {
        self.scopes.pop().is_some()
    }

    pub(super) fn remove_focus_scope(&mut self, id: NodeId) -> bool {
        let Some(index) = self.scopes.iter().rposition(|scope| *scope == id) else {
            return false;
        };
        let was_active = index + 1 == self.scopes.len();
        self.scopes.remove(index);
        was_active
    }

    pub(super) fn set_focus_group_spec(
        &mut self,
        id: NodeId,
        spec: Option<(FocusOrientation, bool)>,
    ) {
        if let Some((orientation, wrap)) = spec {
            let last = self.focus_groups.get(&id).and_then(|group| group.last);
            self.focus_groups.insert(
                id,
                FocusGroup {
                    orientation,
                    wrap,
                    last,
                },
            );
        } else {
            self.focus_groups.remove(&id);
        }
    }
}

/// Marks `id` as a tap-to-focus target. Clearing it on the focused node blurs.
pub(super) fn set_focusable(
    tree: &mut Tree,
    id: NodeId,
    focusable: bool,
) -> Result<Vec<Gesture>, Error> {
    tree.node_mut(id)?.set_focusable_flag(focusable);
    tree.mark_semantics_text(id);
    if !focusable && tree.interaction.focused() == Some(id) {
        Ok(move_focus(tree, None))
    } else {
        Ok(Vec::new())
    }
}

/// Moves focus to `id` when it is marked focusable.
pub(super) fn focus(tree: &mut Tree, id: NodeId) -> Result<Vec<Gesture>, Error> {
    if !tree.node(id)?.is_focusable() {
        return Err(Error::NotFocusable);
    }
    if !tree.hit_ctx().inside_scope(id) {
        return Ok(Vec::new());
    }
    Ok(move_focus(tree, Some(id)))
}

pub(in crate::tree) fn move_focus(tree: &mut Tree, next: Option<NodeId>) -> Vec<Gesture> {
    if next.is_some_and(|id| !tree.hit_ctx().inside_scope(id)) {
        return Vec::new();
    }
    let visible = tree.interaction.pointers.keyboard_modality
        || next.is_some_and(|id| {
            tree.get(id)
                .and_then(|node| node.text())
                .is_some_and(|text| text.editor.is_some())
        });
    if let Some(id) = next {
        tree.set_state_bit(id, NodeState::FOCUS_VISIBLE, visible);
    }
    if tree.interaction.focused == next {
        return Vec::new();
    }
    let mut gestures = Vec::new();
    if let Some(old) = tree.interaction.focused.take() {
        tree.set_state_bit(old, NodeState::FOCUSED, false);
        tree.set_state_bit(old, NodeState::FOCUS_VISIBLE, false);
        let mut current = Some(old);
        while let Some(node) = current {
            if next.is_some_and(|id| tree.store.nodes.contains(node, id)) {
                break;
            }
            tree.set_state_bit(node, NodeState::FOCUS_WITHIN, false);
            current = tree.get(node).and_then(|n| n.parent());
        }
        tree.mark_semantics_text(old);
        gestures.push(Gesture::Blur(old));
    }
    if let Some(id) = next {
        tree.store
            .nodes
            .add_presence(id.index, NodePresenceFlags::HAS_INTERACTION);
        tree.interaction.focused = Some(id);
        if let Some(group) =
            focus_group_of(tree, id).and_then(|group| tree.interaction.focus_groups.get_mut(&group))
        {
            group.last = Some(id);
        }
        tree.set_state_bit(id, NodeState::FOCUSED, true);
        let mut current = Some(id);
        while let Some(node) = current {
            if tree
                .get(node)
                .is_some_and(|n| n.state().contains(NodeState::FOCUS_WITHIN))
            {
                break;
            }
            tree.set_state_bit(node, NodeState::FOCUS_WITHIN, true);
            current = tree.get(node).and_then(|n| n.parent());
        }
        tree.mark_semantics_text(id);
        gestures.push(Gesture::Focus(id));
    }
    gestures
}

/// Restricts focus to `id` and its descendants. A focus outside the new scope is cleared.
pub(super) fn push_focus_scope(tree: &mut Tree, id: NodeId) -> Result<Vec<Gesture>, Error> {
    tree.node(id)?;
    tree.interaction.scopes.push(id);
    if tree
        .interaction
        .focused
        .is_some_and(|focused| !tree.hit_ctx().inside_scope(focused))
    {
        Ok(move_focus(tree, None))
    } else {
        Ok(Vec::new())
    }
}

pub(super) fn set_focus_group(
    tree: &mut Tree,
    id: NodeId,
    spec: Option<(FocusOrientation, bool)>,
) -> Result<(), Error> {
    tree.node(id)?;
    if spec.is_some() {
        tree.store
            .nodes
            .add_presence(id.index, NodePresenceFlags::HAS_INTERACTION);
    }
    tree.interaction.set_focus_group_spec(id, spec);
    Ok(())
}

fn focus_group_of(tree: &Tree, id: NodeId) -> Option<NodeId> {
    if tree.interaction.focus_groups.is_empty() {
        return None;
    }
    let mut parent = tree.get(id)?.parent();
    while let Some(id) = parent {
        if !tree.hit_ctx().inside_scope(id) {
            return None;
        }
        if tree.interaction.focus_groups.contains_key(&id) {
            return Some(id);
        }
        parent = tree.get(id)?.parent();
    }
    None
}

pub(super) fn focus_group_key(tree: &mut Tree, key: crate::session::Key) -> Option<Vec<Gesture>> {
    use crate::session::Key;
    let focused = tree.interaction.focused()?;
    let id = focus_group_of(tree, focused)?;
    let group = tree.interaction.focus_groups.get(&id)?;
    let horizontal = group.orientation != FocusOrientation::Vertical;
    let vertical = group.orientation != FocusOrientation::Horizontal;
    let mut nodes = Vec::new();
    collect_focusable(tree, id, &mut nodes);
    nodes.retain(|&node| focus_group_of(tree, node) == Some(id));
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
    tree.interaction.pointers.keyboard_modality = true;
    Some(move_focus(tree, Some(nodes[next])))
}

/// Moves focus by tree order or by geometry, inside the active scope.
pub(super) fn focus_step(tree: &mut Tree, direction: FocusDirection) -> Vec<Gesture> {
    tree.interaction.pointers.keyboard_modality = true;
    let Some(root) = tree.interaction.active_scope().or(tree.store.root) else {
        return Vec::new();
    };
    let mut nodes = Vec::new();
    collect_focusable(tree, root, &mut nodes);
    if nodes.is_empty() {
        return Vec::new();
    }
    if matches!(direction, FocusDirection::Next | FocusDirection::Previous)
        && nodes.iter().any(|id| focus_order(tree, *id).is_some())
    {
        let mut keyed: Vec<(usize, NodeId)> = nodes.iter().copied().enumerate().collect();
        keyed.sort_by(|left, right| {
            let left_order = focus_order(tree, left.1).unwrap_or(i32::MAX);
            let right_order = focus_order(tree, right.1).unwrap_or(i32::MAX);
            left_order.cmp(&right_order).then(left.0.cmp(&right.0))
        });
        nodes = keyed.into_iter().map(|(_, id)| id).collect();
    }
    let tabbing = matches!(direction, FocusDirection::Next | FocusDirection::Previous);
    let mut current_stop = tree.interaction.focused();
    if tabbing && !tree.interaction.focus_groups.is_empty() {
        let mut stops = Vec::new();
        let mut group_indices = FxHashMap::default();
        for node in nodes {
            if let Some(id) = focus_group_of(tree, node) {
                let index = *group_indices.entry(id).or_insert_with(|| {
                    stops.push(node);
                    stops.len() - 1
                });
                let selected = |n| {
                    tree.node_state(n)
                        .unwrap_or_default()
                        .contains(NodeState::SELECTED)
                };
                if selected(node)
                    || (!selected(stops[index])
                        && tree.interaction.focus_groups[&id].last == Some(node))
                {
                    stops[index] = node;
                }
            } else {
                stops.push(node);
            }
        }
        if let Some(group) = tree
            .interaction
            .focused()
            .and_then(|id| focus_group_of(tree, id))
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
            | FocusDirection::Down => {
                geometric_focus(tree, &nodes, current, direction).unwrap_or(current)
            }
        },
    };
    move_focus(tree, Some(next))
}

fn collect_focusable(tree: &Tree, id: NodeId, out: &mut Vec<NodeId>) {
    if !tree.hit_ctx().inside_scope(id) {
        return;
    }
    let Some(node) = tree.get(id) else {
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
    tree.for_each_logical_child(id, |child| collect_focusable(tree, child, out));
}

fn focus_order(tree: &Tree, id: NodeId) -> Option<i32> {
    tree.get(id)?.semantics()?.order
}

fn geometric_focus(
    tree: &Tree,
    nodes: &[NodeId],
    current: NodeId,
    direction: FocusDirection,
) -> Option<NodeId> {
    let origin = tree.scene_rect(current).ok()?;
    let band_h = (origin.h * 0.5).max(1.0);
    let origin_mid_y = origin.y + origin.h * 0.5;
    let band_of = |rect: crate::tree::Rect| -> i32 {
        let mid = rect.y + rect.h * 0.5;
        let band = ((mid - origin_mid_y) / band_h).round();
        #[expect(
            clippy::cast_possible_truncation,
            reason = "a focus band is a small signed row distance"
        )]
        {
            band as i32
        }
    };
    let others: Vec<(NodeId, crate::tree::Rect)> = nodes
        .iter()
        .copied()
        .filter(|id| *id != current)
        .filter_map(|id| Some((id, tree.scene_rect(id).ok()?)))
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
pub(in crate::tree) fn conceal(tree: &mut Tree, id: NodeId) -> Vec<Gesture> {
    let mut gestures = blur_contained(tree, id);
    gestures.extend(tree.cancel_routes_in(id));
    gestures
}

pub(in crate::tree) fn blur_contained(tree: &mut Tree, root: NodeId) -> Vec<Gesture> {
    let Some(focused) = tree.interaction.focused() else {
        return Vec::new();
    };
    match tree.is_under(focused, root) {
        Ok(true) => move_focus(tree, None),
        _ => Vec::new(),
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
