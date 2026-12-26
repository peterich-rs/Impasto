use super::{
    AnimProp, Gesture, MotionPhase, NodeId, Phase, PointerEvent, PointerId, ScrollPhase, Tree,
    VelocityRing,
};

#[derive(Clone, Copy)]
pub(super) struct TouchPoint {
    x: f32,
    y: f32,
    pub(super) target: Option<NodeId>,
}

#[derive(Clone, Copy)]
pub(super) struct RotateSession {
    pointer_a: PointerId,
    pub(super) pointer_b: PointerId,
    last_angle: f32,
    pub(super) cumulative: f32,
    pub(super) last_x: f32,
    pub(super) last_y: f32,
}

#[derive(Clone, Copy, Default)]
pub(super) enum WheelScroll {
    #[default]
    Idle,
    Dragging(NodeId),
    /// Only a release inside the scroll range may accept system momentum.
    Momentum {
        id: NodeId,
        sample_ms: f64,
    },
}

impl WheelScroll {
    pub(super) fn target(self) -> Option<NodeId> {
        match self {
            Self::Idle => None,
            Self::Dragging(id) | Self::Momentum { id, .. } => Some(id),
        }
    }
}

#[derive(Default)]
pub(super) struct WheelVelocity {
    x: f32,
    y: f32,
    samples: VelocityRing,
}

impl WheelVelocity {
    fn push(&mut self, dx: f32, dy: f32, time_ms: f64) {
        self.x += dx;
        self.y += dy;
        self.samples.push(self.x, self.y, time_ms);
    }
}

pub(super) fn pointer_zoom(tree: &mut Tree, event: PointerEvent) -> Vec<Gesture> {
    let Some(hit) = tree.hit_ctx().hit_root(event.x, event.y) else {
        return Vec::new();
    };
    let Some(id) = zoom_target(tree, hit) else {
        return Vec::new();
    };
    vec![Gesture::Zoom {
        id,
        scale: event.zoom,
        x: event.x,
        y: event.y,
    }]
}

fn zoom_target(tree: &Tree, mut id: NodeId) -> Option<NodeId> {
    let mut transform = None;
    while let Some(node) = tree.get(id) {
        if node.behavior().is_some_and(|b| b.zoom) {
            return Some(id);
        }
        if transform.is_none()
            && node
                .paint_flags()
                .contains(super::super::node::PaintFlags::TRANSFORM)
        {
            transform = Some(id);
        }
        let Some(parent) = node.parent() else {
            break;
        };
        id = parent;
    }
    transform
}

fn rotate_target(tree: &Tree, x: f32, y: f32) -> Option<NodeId> {
    let mut current = tree.hit_ctx().hit_root(x, y);
    while let Some(id) = current {
        let node = tree.get(id)?;
        if node.recognizers().rotate
            || node.has_listener(
                crate::input::EventKind::Rotate,
                crate::input::EventPhase::Bubble,
            )
        {
            return Some(id);
        }
        current = node.parent();
    }
    None
}

pub(super) fn update_rotate(tree: &mut Tree, event: PointerEvent, gestures: &mut Vec<Gesture>) {
    match event.phase {
        Phase::Down => {
            let target = rotate_target(tree, event.x, event.y);
            if let Some(target_id) = target {
                tree.store
                    .nodes
                    .add_presence(target_id.index, super::NodePresenceFlags::HAS_INTERACTION);
            }
            tree.interaction.pointers.touches.insert(
                event.pointer,
                TouchPoint {
                    x: event.x,
                    y: event.y,
                    target,
                },
            );
            let Some(target) = target else {
                return;
            };
            if tree
                .interaction
                .pointers
                .active_rotations
                .contains_key(&target)
            {
                return;
            }
            let partner = tree
                .interaction
                .pointers
                .touches
                .iter()
                .find_map(|(&pid, point)| {
                    (pid != event.pointer && point.target == Some(target)).then_some((pid, *point))
                });
            if let Some((pid_a, pa)) = partner {
                let angle0 = (event.y - pa.y).atan2(event.x - pa.x);
                let cx = (pa.x + event.x) * 0.5;
                let cy = (pa.y + event.y) * 0.5;
                tree.store
                    .nodes
                    .add_presence(target.index, super::NodePresenceFlags::HAS_INTERACTION);
                tree.interaction.pointers.active_rotations.insert(
                    target,
                    RotateSession {
                        pointer_a: pid_a,
                        pointer_b: event.pointer,
                        last_angle: angle0,
                        cumulative: 0.0,
                        last_x: cx,
                        last_y: cy,
                    },
                );
                gestures.push(Gesture::Rotate {
                    id: target,
                    angle: 0.0,
                    delta: 0.0,
                    x: cx,
                    y: cy,
                    phase: Phase::Down,
                    pointer: event,
                });
            }
        }
        Phase::Move => {
            if let Some(point) = tree.interaction.pointers.touches.get_mut(&event.pointer) {
                point.x = event.x;
                point.y = event.y;
            }
            let matching: Vec<(NodeId, PointerId, PointerId)> = tree
                .interaction
                .pointers
                .active_rotations
                .iter()
                .filter(|(_, s)| s.pointer_a == event.pointer || s.pointer_b == event.pointer)
                .map(|(&id, s)| (id, s.pointer_a, s.pointer_b))
                .collect();
            for (target, pa_id, pb_id) in matching {
                let (Some(pa), Some(pb)) = (
                    tree.interaction.pointers.touches.get(&pa_id).copied(),
                    tree.interaction.pointers.touches.get(&pb_id).copied(),
                ) else {
                    continue;
                };
                let new_angle = (pb.y - pa.y).atan2(pb.x - pa.x);
                let cx = (pa.x + pb.x) * 0.5;
                let cy = (pa.y + pb.y) * 0.5;
                if let Some(session) = tree.interaction.pointers.active_rotations.get_mut(&target) {
                    let mut delta = new_angle - session.last_angle;
                    while delta > std::f32::consts::PI {
                        delta -= std::f32::consts::TAU;
                    }
                    while delta < -std::f32::consts::PI {
                        delta += std::f32::consts::TAU;
                    }
                    session.last_angle = new_angle;
                    session.cumulative += delta;
                    session.last_x = cx;
                    session.last_y = cy;
                    gestures.push(Gesture::Rotate {
                        id: target,
                        angle: session.cumulative,
                        delta,
                        x: cx,
                        y: cy,
                        phase: Phase::Move,
                        pointer: event,
                    });
                }
            }
        }
        Phase::Up | Phase::Cancel => {
            tree.interaction.pointers.touches.remove(&event.pointer);
            let ended: Vec<NodeId> = tree
                .interaction
                .pointers
                .active_rotations
                .iter()
                .filter(|(_, s)| s.pointer_a == event.pointer || s.pointer_b == event.pointer)
                .map(|(&id, _)| id)
                .collect();
            for target in ended {
                if let Some(session) = tree.interaction.pointers.active_rotations.remove(&target) {
                    gestures.push(Gesture::Rotate {
                        id: target,
                        angle: session.cumulative,
                        delta: 0.0,
                        x: session.last_x,
                        y: session.last_y,
                        phase: event.phase,
                        pointer: event,
                    });
                }
            }
        }
        _ => {}
    }
}

pub(in crate::tree) fn pointer_wheel(tree: &mut Tree, event: PointerEvent) -> Vec<Gesture> {
    let wheel = match event.scroll_phase {
        ScrollPhase::MayBegin => None,
        ScrollPhase::Began => {
            finish_wheel_scroll(tree);
            drag_wheel(tree, event)
        }
        ScrollPhase::Changed => drag_wheel(tree, event),
        ScrollPhase::Ended => release_wheel(tree, event),
        ScrollPhase::Cancelled => {
            if matches!(
                tree.interaction.pointers.wheel_scroll,
                WheelScroll::Dragging(_)
            ) {
                finish_wheel_scroll(tree);
            }
            None
        }
        ScrollPhase::MomentumBegan | ScrollPhase::MomentumChanged => coast_wheel(tree, event),
        ScrollPhase::MomentumEnded => {
            if matches!(
                tree.interaction.pointers.wheel_scroll,
                WheelScroll::Momentum { .. }
            ) {
                finish_wheel_scroll(tree);
            }
            None
        }
        ScrollPhase::Discrete => {
            finish_wheel_scroll(tree);
            step_wheel(tree, event)
        }
    };
    wheel.into_iter().collect()
}

fn drag_wheel(tree: &mut Tree, event: PointerEvent) -> Option<Gesture> {
    let id = match tree.interaction.pointers.wheel_scroll {
        WheelScroll::Idle => {
            let hit = tree.hit_ctx().hit_root(event.x, event.y)?;
            let id = tree
                .hit_ctx()
                .scroll_for(hit, -event.dx, -event.dy, None, true)?;
            tree.interaction.pointers.wheel_scroll = WheelScroll::Dragging(id);
            tree.interaction.pointers.wheel_velocity = WheelVelocity::default();
            crate::tree::scroll::cancel_chained_scroll_motion(tree, id);
            crate::tree::scroll::note_scroll_phase(tree, id, MotionPhase::Dragging, 0.0, 0.0);
            id
        }
        WheelScroll::Dragging(id) => id,
        WheelScroll::Momentum { .. } => return None,
    };
    let (dx, dy) = crate::tree::scroll::axis_of(&tree.store, id).filter(event.dx, event.dy);
    tree.interaction
        .pointers
        .wheel_velocity
        .push(dx, dy, event.time_ms);
    if dx == 0.0 && dy == 0.0 {
        return None;
    }
    if crate::tree::scroll::has_pre_scroll_ancestor(tree, id) {
        let _ = tree.apply_chained_delta(id, dx, dy);
    } else {
        crate::tree::scroll::resolve_wheel_drag(tree, id, dx, dy);
    }
    Some(Gesture::Wheel(id, dx, dy))
}

fn release_wheel(tree: &mut Tree, event: PointerEvent) -> Option<Gesture> {
    let WheelScroll::Dragging(id) = tree.interaction.pointers.wheel_scroll else {
        return None;
    };
    // Some devices deliver the last contact delta with the release.
    let wheel = drag_wheel(tree, event);
    tree.interaction.pointers.wheel_scroll = WheelScroll::Idle;
    if crate::tree::scroll::overscroll_target(tree, id).is_some() {
        let (vx, vy) = tree
            .interaction
            .pointers
            .wheel_velocity
            .samples
            .velocity_at(event.time_ms);
        crate::tree::scroll::arm_chained_wheel_return(tree, id, vx, vy);
    } else {
        tree.interaction.pointers.wheel_scroll = WheelScroll::Momentum {
            id,
            sample_ms: event.time_ms,
        };
    }
    crate::tree::scroll::sync_scroll_phase(tree, id);
    wheel
}

fn coast_wheel(tree: &mut Tree, event: PointerEvent) -> Option<Gesture> {
    let WheelScroll::Momentum { id, sample_ms } = tree.interaction.pointers.wheel_scroll else {
        return None;
    };
    if crate::tree::scroll::chained_scroll_targets(tree, id)
        .into_iter()
        .any(|target| crate::tree::scroll::has_overscroll_motion(tree, target))
    {
        finish_wheel_scroll(tree);
        return None;
    }
    if crate::tree::scroll::has_pre_scroll_ancestor(tree, id) {
        let (dx, dy) = crate::tree::scroll::axis_of(&tree.store, id).filter(event.dx, event.dy);
        let dt = crate::cast::f32_from_f64((event.time_ms - sample_ms).max(1.0));
        let (vx, vy) = (dx / dt, dy / dt);
        let _ = tree.apply_chained_delta(id, dx, dy);
        tree.interaction.pointers.wheel_scroll = WheelScroll::Momentum {
            id,
            sample_ms: event.time_ms,
        };
        if crate::tree::scroll::overscroll_target(tree, id).is_some() {
            tree.interaction.pointers.wheel_scroll = WheelScroll::Idle;
            crate::tree::scroll::arm_chained_wheel_return(tree, id, vx, vy);
        } else {
            crate::tree::scroll::note_scroll_phase(tree, id, MotionPhase::Coasting, vx, vy);
        }
        return (dx != 0.0 || dy != 0.0).then_some(Gesture::Wheel(id, dx, dy));
    }
    let (x, y) = tree.scroll_offset(id).ok()?;
    let (max_x, max_y) = tree.scroll_limits(id);
    let (dx, dy) = crate::tree::scroll::axis_of(&tree.store, id).filter(event.dx, event.dy);
    let dx = if max_x > 0.5 { dx } else { 0.0 };
    let dy = if max_y > 0.5 { dy } else { 0.0 };
    tree.interaction.pointers.wheel_scroll = WheelScroll::Momentum {
        id,
        sample_ms: event.time_ms,
    };
    if dx == 0.0 && dy == 0.0 {
        return None;
    }
    let (next_x, next_y) = (x + dx, y + dy);
    let (nx, ny) = super::super::layout::rubber_band(next_x, next_y, max_x, max_y);
    let _ = tree.resolve_scroll(id, nx, ny);

    // AppKit timestamps measure incoming deltas even when several arrive in
    // one UI frame. Bound very short intervals from coalesced samples.
    let dt = crate::cast::f32_from_f64((event.time_ms - sample_ms).max(1.0));
    let (vx, vy) = (dx / dt, dy / dt);
    if nx != next_x || ny != next_y {
        if nx != next_x {
            crate::tree::scroll::bounce_wheel(tree, id, AnimProp::ScrollX, vx);
        }
        if ny != next_y {
            crate::tree::scroll::bounce_wheel(tree, id, AnimProp::ScrollY, vy);
        }
        tree.interaction.pointers.wheel_scroll = WheelScroll::Idle;
        crate::tree::scroll::sync_scroll_phase(tree, id);
    } else {
        crate::tree::scroll::note_scroll_phase(tree, id, MotionPhase::Coasting, vx, vy);
    }
    Some(Gesture::Wheel(id, dx, dy))
}

pub(super) fn finish_wheel_scroll(tree: &mut Tree) {
    if let Some(id) = std::mem::take(&mut tree.interaction.pointers.wheel_scroll).target() {
        crate::tree::scroll::arm_chained_wheel_return(tree, id, 0.0, 0.0);
    }
}

fn step_wheel(tree: &mut Tree, event: PointerEvent) -> Option<Gesture> {
    let hit = tree.hit_ctx().hit_root(event.x, event.y)?;
    let id = tree
        .hit_ctx()
        .scroll_for(hit, -event.dx, -event.dy, None, false)?;
    let (dx, dy) = crate::tree::scroll::axis_of(&tree.store, id).filter(event.dx, event.dy);
    let (x, y) = tree.scroll_offset(id).ok()?;
    if crate::tree::scroll::has_pre_scroll_ancestor(tree, id) {
        let _ = tree.apply_chained_delta(id, dx, dy);
    } else {
        let (max_x, max_y) = tree.scroll_limits(id);
        let (nx, ny) = super::super::layout::rubber_band(x + dx, y + dy, max_x, max_y);
        let _ = tree.resolve_scroll(id, nx, ny);
    }
    crate::tree::scroll::merge_wheel(tree, id, dx, dy);
    Some(Gesture::Wheel(id, dx, dy))
}
