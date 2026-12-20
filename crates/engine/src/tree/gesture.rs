//! Press, drag, focus, hover, wheel, and the right button.
//!
//! The right button keeps its own press. It never writes [`Tree::pressed`] or [`Tree::drag`].

use std::collections::HashMap;

use super::NodeState;
use super::node::Kind;
use super::{FocusDirection, Gesture, NodeId, Tree};
use crate::{
    Error,
    input::{
        Button, GestureRecognizerKind, GestureRelation, Phase, PointerEvent, PointerId,
        PointerKind, PointerSample, RecognizerRef, ScrollPhase, SwipeConfig, SwipeDirection,
        VelocityRing, drag_slop,
    },
    motion::{AnimProp, ScrollPhase as MotionPhase},
};

mod focus;
mod press;
mod wheel;

pub(super) use focus::FocusGroup;
pub use focus::FocusOrientation;
use wheel::{RotateSession, TouchPoint, WheelScroll, WheelVelocity};

/// Per-pointer gesture contests and explicit capture targets.
/// A later structure change does not drop a route unless the target node itself is removed.
pub(super) struct PointerTable {
    captures: HashMap<PointerId, NodeId>,
    pub(super) routes: HashMap<PointerId, PointerRoute>,
    /// Scroll nodes that already have a locked pointer. A second finger does not join.
    pub(super) scroll_locks: HashMap<NodeId, PointerId>,
    pub(super) relations: HashMap<NodeId, Vec<GestureRelation>>,
    touches: HashMap<PointerId, TouchPoint>,
    active_rotations: HashMap<NodeId, RotateSession>,
    wheel_scroll: WheelScroll,
    wheel_velocity: WheelVelocity,
    pub(super) hover_path: crate::input::HitPath,
    pub(super) hit_dirty: bool,
    keyboard_modality: bool,
    /// Leave gestures produced by a structure change, delivered on the next pointer or remove.
    pub(super) pending: Vec<Gesture>,
    /// First tap of a double-tap pair. Survives the route being dropped on up.
    pub(super) pending_tap: Option<PendingTap>,
    /// Scene point of the pointer event currently being dispatched.
    pub(super) pointer: Option<PointerEvent>,
    pub(crate) dispatch_pointer: Option<PointerEvent>,
}

impl PointerTable {
    fn new() -> Self {
        Self {
            captures: HashMap::new(),
            routes: HashMap::new(),
            scroll_locks: HashMap::new(),
            relations: HashMap::new(),
            touches: HashMap::new(),
            active_rotations: HashMap::new(),
            wheel_scroll: WheelScroll::Idle,
            wheel_velocity: WheelVelocity::default(),
            hover_path: Default::default(),
            hit_dirty: false,
            keyboard_modality: false,
            pending: Vec::new(),
            pending_tap: None,
            pointer: None,
            dispatch_pointer: None,
        }
    }
}

/// Owned pointer routes, hit slop, focus, scopes, focus groups, and cursor state.
pub(super) struct InteractionState {
    pub(super) pointers: PointerTable,
    pub(super) hit_slop: HashMap<NodeId, [f32; 4]>,
    pub(super) focused: Option<NodeId>,
    pub(super) blur_on_outside_tap: bool,
    /// Innermost focus scope. Empty means the whole tree.
    pub(super) scopes: Vec<NodeId>,
    pub(super) focus_groups: HashMap<NodeId, FocusGroup>,
    pub(super) cursors: HashMap<NodeId, style::Cursor>,
    pub(super) app_regions: HashMap<NodeId, style::AppRegion>,
    pub(super) window_drag_regions_enabled: bool,
    pub(super) cursor_pointer: Option<(f32, f32)>,
    pub(super) cursor_hit: crate::input::HitPath,
    pub(super) cursor_sent: style::Cursor,
}

impl InteractionState {
    pub(super) fn new() -> Self {
        Self {
            pointers: PointerTable::new(),
            hit_slop: HashMap::new(),
            focused: None,
            blur_on_outside_tap: false,
            scopes: Vec::new(),
            focus_groups: HashMap::new(),
            cursors: HashMap::new(),
            app_regions: HashMap::new(),
            window_drag_regions_enabled: false,
            cursor_pointer: None,
            cursor_hit: crate::input::HitPath::default(),
            cursor_sent: style::Cursor::Default,
        }
    }

    pub(super) fn mark_hit_dirty(&mut self) {
        self.pointers.hit_dirty = true;
    }

    pub(super) fn push_pending(&mut self, gestures: impl IntoIterator<Item = Gesture>) {
        self.pointers.pending.extend(gestures);
    }

    pub(super) fn focused(&self) -> Option<NodeId> {
        self.focused
    }

    pub(super) fn active_scope(&self) -> Option<NodeId> {
        self.scopes.last().copied()
    }

    pub(super) fn set_cursor(&mut self, id: NodeId, cursor: Option<style::Cursor>) {
        let previous = match cursor {
            Some(cursor) => self.cursors.insert(id, cursor),
            None => self.cursors.remove(&id),
        };
        self.pointers.hit_dirty |= previous != cursor;
    }

    pub(super) fn set_app_region(&mut self, id: NodeId, region: Option<style::AppRegion>) {
        match region {
            Some(region) => {
                self.app_regions.insert(id, region);
            }
            None => {
                self.app_regions.remove(&id);
            }
        }
    }

    pub(super) fn remove_discarded_node(&mut self, id: &NodeId) {
        self.focus_groups.remove(id);
        self.hit_slop.remove(id);
    }

    pub(super) fn retire_slot(&mut self, id: NodeId, index: u32) {
        self.cursors.remove(&id);
        self.app_regions.remove(&id);
        self.pointers.clear_index(index);
        if self.focused.is_some_and(|focused| focused.index == index) {
            self.focused = None;
        }
    }
}

pub(super) struct PendingTap {
    node: NodeId,
    double_tap_node: Option<NodeId>,
    x: f32,
    y: f32,
    time_ms: f64,
    kind: PointerKind,
    /// `Some` schedules [`Gesture::Click`] when [`Tree::tick`] passes this time.
    deadline_ms: Option<f64>,
    focus: Option<NodeId>,
    window_ms: f64,
    slop: f32,
}

impl PendingTap {
    fn matches(&self, event: &PointerEvent) -> bool {
        event.kind == self.kind
            && (0.0..=self.window_ms).contains(&(event.time_ms - self.time_ms))
            && !beyond(self.x, self.y, event.x, event.y, self.slop)
    }
}

impl PointerTable {
    pub(super) fn clear_index(&mut self, index: u32) {
        self.captures.retain(|_, node| node.index != index);
        self.routes.retain(|_, route| {
            route.contenders.retain(|member| member.node.index != index);
            route.excluded.retain(|member| member.node.index != index);
            if route.outside_editor.is_some_and(|node| node.index == index) {
                route.outside_editor = None;
            }
            if route.pressed.is_some_and(|pressed| pressed.index == index) {
                route.pressed = None;
            }
            if route
                .secondary
                .as_ref()
                .is_some_and(|press| press.target.index == index)
            {
                route.secondary = None;
            }
            if route.drag.as_ref().is_some_and(|drag| {
                [drag.scroll, drag.hit]
                    .into_iter()
                    .flatten()
                    .any(|node| node.index == index)
            }) {
                route.drag = None;
            }
            if route
                .long_press
                .as_ref()
                .is_some_and(|watch| watch.target.index == index)
            {
                route.long_press = None;
            }
            route.simultaneous_drags.retain(|node| node.index != index);
            route
                .swipe_candidates
                .retain(|(node, _)| node.index != index);
            !route.is_empty()
        });
        self.scroll_locks.retain(|node, _| node.index != index);
        self.relations.retain(|scope, list| {
            if scope.index == index {
                return false;
            }
            list.retain(|rel| !match *rel {
                GestureRelation::Simultaneous(a, b) | GestureRelation::Exclusive(a, b) => {
                    a.node.index == index || b.node.index == index
                }
                GestureRelation::RequireFailure { dependent, target } => {
                    dependent.node.index == index || target.node.index == index
                }
            });
            !list.is_empty()
        });
        self.touches
            .retain(|_, t| t.target.is_none_or(|n| n.index != index));
        self.active_rotations.retain(|node, _| node.index != index);
        if self.pending_tap.as_ref().is_some_and(|tap| {
            tap.node.index == index
                || tap.double_tap_node.is_some_and(|n| n.index == index)
                || tap.focus.is_some_and(|n| n.index == index)
        }) {
            self.pending_tap = None;
        }
    }
}

pub(super) struct DragState {
    /// Deepest node under the pointer at press time.
    pub(super) hit: Option<NodeId>,
    /// Scroll or selection target after the gesture locks.
    pub(super) scroll: Option<NodeId>,
    pub(super) locked: bool,
    /// Unclamped content position for a locked scroll. Later samples continue from here.
    pub(super) desired_x: f32,
    pub(super) desired_y: f32,
    pub(super) origin_x: f32,
    pub(super) origin_y: f32,
    pub(super) origin_ms: f64,
    pub(super) last_x: f32,
    pub(super) last_y: f32,
    pub(super) last_kind: PointerKind,
    pub(super) velocity: VelocityRing,
    /// One "scroll not claimed" note per press. Later moves stay quiet.
    miss_noted: bool,
    /// Last time a locked drag logged an offset rebase.
    noted_ms: f64,
}

/// Ordered inner-to-outer contenders captured with the down hit path. A lock
/// consumes the contest and subsequent moves use only the winning route.
#[derive(Clone, Copy)]
enum Recognizer {
    Tap,
    DoubleTap(crate::input::DoubleTapConfig),
    LongPress,
    Drag(crate::input::DragAxis),
    Scroll,
}

impl Recognizer {
    fn kind(self) -> GestureRecognizerKind {
        match self {
            Self::Tap => GestureRecognizerKind::Tap,
            Self::DoubleTap(_) => GestureRecognizerKind::DoubleTap,
            Self::LongPress => GestureRecognizerKind::LongPress,
            Self::Drag(_) => GestureRecognizerKind::Drag,
            Self::Scroll => GestureRecognizerKind::Scroll,
        }
    }
}

#[derive(Clone, Copy)]
struct ArenaMember {
    node: NodeId,
    recognizer: Recognizer,
}

impl ArenaMember {
    fn as_ref(self) -> RecognizerRef {
        RecognizerRef {
            node: self.node,
            kind: self.recognizer.kind(),
        }
    }
}

/// Press, drag, and right button for one [`crate::input::PointerId`].
#[derive(Default)]
pub(super) struct PointerRoute {
    contenders: Vec<ArenaMember>,
    pub(super) simultaneous_drags: Vec<NodeId>,
    swipe_candidates: Vec<(NodeId, SwipeConfig)>,
    excluded: Vec<RecognizerRef>,
    pub(super) pressed: Option<NodeId>,
    pub(super) secondary: Option<SecondaryPress>,
    pub(super) drag: Option<DragState>,
    /// Still-finger long press. Cleared when the drag locks or the finger leaves the slop.
    pub(super) long_press: Option<LongPressWatch>,
    /// Release time of the first tap, if this press can complete a double tap.
    pub(super) first_tap_ms: Option<f64>,
    outside_editor: Option<NodeId>,
}

/// Time and slop for one long press. The duration is [`crate::input::LONG_PRESS_MS`].
pub(super) struct LongPressWatch {
    pub(super) target: NodeId,
    down: PointerEvent,
    pub(super) cancelled: bool,
    pub(super) fired: bool,
}

impl LongPressWatch {
    fn past_slop(&self, x: f32, y: f32, kind: PointerKind) -> bool {
        beyond(self.down.x, self.down.y, x, y, drag_slop(kind))
    }
}

impl PointerRoute {
    fn long_press_deadline(&self) -> Option<f64> {
        let watch = self.long_press.as_ref()?;
        (!watch.cancelled && !watch.fired && !self.drag.as_ref().is_some_and(|drag| drag.locked))
            .then_some(watch.down.time_ms + crate::input::LONG_PRESS_MS)
            .filter(|deadline| deadline.is_finite())
    }

    pub(super) fn is_empty(&self) -> bool {
        self.pressed.is_none()
            && self.secondary.is_none()
            && self.drag.is_none()
            && self.long_press.is_none()
    }
}

/// Right button press. Independent of the primary press on the same route.
pub(super) struct SecondaryPress {
    pub(super) target: NodeId,
    pub(super) origin_x: f32,
    pub(super) origin_y: f32,
    pub(super) cancelled: bool,
}

impl Tree {
    /// Hit-tests the previous layout and updates the press, drag, and focus gestures.
    ///
    /// A hit on the way down is [`Gesture::Press`]. A move that stays within
    /// the pointer’s slop keeps that press. Past the slop, a region that
    /// [`Tree::set_drag_claim`]s the dominant axis locks as a selection drag.
    /// Otherwise the scroll chain does: a scroll at its edge yields to an
    /// ancestor that can still move on that axis. One scroll keeps one locked
    /// pointer. A lift inside the pressed region, with no lock, is
    /// [`Gesture::Release`] then [`Gesture::Click`], and that click is what moves
    /// focus. A locked drag does not. Does not lay out.
    pub fn pointer(&mut self, event: PointerEvent) -> Vec<Gesture> {
        self.pointer_with_history(event, &[])
    }

    pub fn pointer_with_history(
        &mut self,
        mut event: PointerEvent,
        history: &[PointerSample],
    ) -> Vec<Gesture> {
        let coords_finite = event.x.is_finite() && event.y.is_finite();
        let all_finite = coords_finite
            && event.dx.is_finite()
            && event.dy.is_finite()
            && event.zoom.is_finite()
            && event.time_ms.is_finite();
        if !all_finite {
            if event.phase == Phase::Cancel {
                let (fx, fy) = if coords_finite {
                    (event.x, event.y)
                } else {
                    self.interaction
                        .pointers
                        .routes
                        .get(&event.pointer)
                        .and_then(|r| r.drag.as_ref().map(|d| (d.last_x, d.last_y)))
                        .unwrap_or((0.0, 0.0))
                };
                event.x = fx;
                event.y = fy;
                if !event.dx.is_finite() {
                    event.dx = 0.0;
                }
                if !event.dy.is_finite() {
                    event.dy = 0.0;
                }
                if !event.zoom.is_finite() {
                    event.zoom = 0.0;
                }
                if !event.time_ms.is_finite() {
                    event.time_ms = 0.0;
                }
            } else {
                return Vec::new();
            }
        }
        if event.kind == PointerKind::Mouse {
            self.interaction.cursor_pointer =
                (event.phase != Phase::Cancel).then_some((event.x, event.y));
        }
        #[cfg(debug_assertions)]
        if self.dev_error_pointer(event) {
            return Vec::new();
        }
        if self.pick_remote_pointer(event) {
            return Vec::new();
        }
        self.interaction.pointers.pointer = Some(event);
        let mut gestures = self.drain_pending();
        if self.debug.pointer_trace {
            self.note_pointer(event.x, event.y, phase_name(event.phase));
        }
        if !self.layout.laid_out {
            return self.finish_pointer(gestures);
        }
        let mut route = self
            .interaction
            .pointers
            .routes
            .remove(&event.pointer)
            .unwrap_or_default();
        let pressed = route.pressed;
        if event.phase == Phase::Down {
            self.interaction.pointers.keyboard_modality = false;
            for route in self.interaction.pointers.routes.values_mut() {
                route.outside_editor = None;
            }
        }
        if event.phase == Phase::Cancel && event.kind == PointerKind::Mouse {
            self.truncate_hover(0, &mut gestures);
        }
        if event.phase == Phase::Move {
            for sample in history {
                if sample.time_ms <= event.time_ms {
                    if let Some(drag) = route.drag.as_mut() {
                        drag.velocity.push(sample.x, sample.y, sample.time_ms);
                    }
                    if let Some(watch) = route.long_press.as_mut()
                        && watch.past_slop(sample.x, sample.y, event.kind)
                    {
                        watch.cancelled = true;
                    }
                }
            }
        }
        let produced = match event.phase {
            Phase::Wheel => self.pointer_wheel(event),
            Phase::Zoom => self.pointer_zoom(event),
            Phase::Cancel => self.pointer_cancel(&mut route, event.pointer),
            Phase::Down | Phase::Move | Phase::Up if event.button == Button::Secondary => {
                self.pointer_secondary(&mut route, event)
            }
            Phase::Down | Phase::Up if event.button != Button::Primary => Vec::new(),
            Phase::Move if event.button != Button::None && event.button != Button::Primary => {
                Vec::new()
            }
            Phase::Down => self.pointer_down(&mut route, event),
            Phase::Move => self.pointer_move(&mut route, event),
            Phase::Up => self.pointer_up(&mut route, event),
        };
        let next_pressed = route.pressed;
        if !route.is_empty() {
            self.interaction
                .pointers
                .routes
                .insert(event.pointer, route);
        }
        if pressed != next_pressed {
            for id in pressed.into_iter().chain(next_pressed) {
                self.refresh_active_chain(id);
            }
        }
        if matches!(event.phase, Phase::Up | Phase::Cancel) {
            self.interaction.pointers.captures.remove(&event.pointer);
        }
        gestures.extend(produced);
        if event.kind == PointerKind::Touch
            && matches!(
                event.phase,
                Phase::Down | Phase::Move | Phase::Up | Phase::Cancel
            )
        {
            self.update_rotate(event, &mut gestures);
        }
        self.finish_pointer(gestures)
    }

    /// The inspector's probe mode still runs hit-testing. Listeners must not
    /// see the gestures, or picking an element would click the app.
    fn finish_pointer(&self, gestures: Vec<Gesture>) -> Vec<Gesture> {
        if self.debug.suppress_dispatch {
            Vec::new()
        } else {
            gestures
        }
    }

    pub fn tick(&mut self, now_ms: f64) -> Vec<Gesture> {
        let mut gestures = self.tick_long_press(now_ms);
        let Some(pending) = self.interaction.pointers.pending_tap.take() else {
            return gestures;
        };
        if pending
            .deadline_ms
            .is_some_and(|deadline| now_ms >= deadline)
        {
            gestures.extend(self.finish_tap(pending));
            return gestures;
        }
        if pending.deadline_ms.is_none() && now_ms - pending.time_ms > pending.window_ms {
            return gestures;
        }
        self.interaction.pointers.pending_tap = Some(pending);
        gestures
    }

    fn finish_tap(&mut self, pending: PendingTap) -> Vec<Gesture> {
        let mut gestures = vec![Gesture::Click(pending.node)];
        gestures.extend(self.move_focus(pending.focus));
        gestures
    }

    /// Earliest gesture expiration on the pointer/display clock.
    pub fn next_gesture_deadline_ms(&self) -> Option<f64> {
        self.interaction
            .pointers
            .routes
            .values()
            .filter_map(PointerRoute::long_press_deadline)
            .chain(
                self.interaction
                    .pointers
                    .pending_tap
                    .as_ref()
                    .and_then(|tap| tap.deadline_ms),
            )
            .filter(|deadline| deadline.is_finite())
            .min_by(f64::total_cmp)
    }

    pub(super) fn pointer_move(
        &mut self,
        route: &mut PointerRoute,
        event: PointerEvent,
    ) -> Vec<Gesture> {
        if route.drag.as_ref().is_some_and(|drag| drag.locked) {
            return self.drag_by(route, event);
        }
        if route.long_press.as_ref().is_some_and(|watch| watch.fired) {
            return Vec::new();
        }
        self.check_long_press_position(route, event);
        let claimed = claim_long_press(route, event.time_ms);
        if !claimed.is_empty() {
            return claimed;
        }
        let Some((origin_x, origin_y, hit)) = route
            .drag
            .as_ref()
            .map(|drag| (drag.origin_x, drag.origin_y, drag.hit))
        else {
            return if event.kind == PointerKind::Touch {
                Vec::new()
            } else {
                self.update_hover(event.x, event.y)
            };
        };
        if beyond(origin_x, origin_y, event.x, event.y, drag_slop(event.kind)) {
            route.outside_editor = None;
        }
        if !beyond(origin_x, origin_y, event.x, event.y, drag_slop(event.kind)) {
            return self.move_pressed(route, event);
        }
        let dx = event.x - origin_x;
        let dy = event.y - origin_y;
        let first_scroll = route.contenders.iter().find_map(|member| {
            matches!(member.recognizer, Recognizer::Scroll).then_some(member.node)
        });
        let axis_delta = if dx.abs() >= dy.abs() {
            (dx, 0.)
        } else {
            (0., dy)
        };
        let scroll = first_scroll.and_then(|id| {
            self.hit_ctx()
                .scroll_for(id, axis_delta.0, axis_delta.1, Some(event.pointer), true)
        });
        let can_lock_now = |member: &ArenaMember| -> bool {
            let mref = member.as_ref();
            if route.excluded.contains(&mref) {
                return false;
            }
            for target in self.require_failure_targets(mref) {
                match target.kind {
                    GestureRecognizerKind::LongPress => {
                        if route.long_press.as_ref().is_some_and(|watch| {
                            watch.target == target.node && !watch.cancelled && !watch.fired
                        }) {
                            return false;
                        }
                    }
                    GestureRecognizerKind::Drag => {
                        let still_plausible = route.contenders.iter().any(|other| {
                            other.node == target.node
                                && matches!(other.recognizer, Recognizer::Drag(axis) if axis.matches(dx, dy))
                                && !route.excluded.contains(&other.as_ref())
                        });
                        if still_plausible {
                            return false;
                        }
                    }
                    GestureRecognizerKind::Scroll if scroll == Some(target.node) => {
                        return false;
                    }
                    _ => {}
                }
            }
            true
        };
        let winner = route
            .contenders
            .iter()
            .find_map(|member| {
                if !can_lock_now(member) {
                    return None;
                }
                match member.recognizer {
                    Recognizer::Drag(axis) if axis.matches(dx, dy) => Some((member.node, false)),
                    Recognizer::Scroll if Some(member.node) == scroll => Some((member.node, true)),
                    _ => None,
                }
            })
            .or_else(|| {
                first_scroll
                    .and_then(|id| {
                        self.hit_ctx()
                            .scroll_for(id, dx, dy, Some(event.pointer), true)
                    })
                    .filter(|&id| {
                        let m = ArenaMember {
                            node: id,
                            recognizer: Recognizer::Scroll,
                        };
                        can_lock_now(&m)
                    })
                    .map(|id| (id, true))
            });
        if let Some((mut target, mut is_scroll)) = winner {
            let mut winner_ref = RecognizerRef {
                node: target,
                kind: if is_scroll {
                    GestureRecognizerKind::Scroll
                } else {
                    GestureRecognizerKind::Drag
                },
            };
            let mut sim_drags = Vec::new();
            let mut cancel_long_press = false;
            let contenders = std::mem::take(&mut route.contenders);
            for other in contenders {
                let other_ref = other.as_ref();
                if other_ref == winner_ref {
                    continue;
                }
                if self.has_exclusive(winner_ref, other_ref) {
                    route.excluded.push(other_ref);
                    if other_ref.kind == GestureRecognizerKind::LongPress
                        && route
                            .long_press
                            .as_ref()
                            .is_some_and(|w| w.target == other.node)
                    {
                        cancel_long_press = true;
                    }
                    continue;
                }
                if self.has_simultaneous(winner_ref, other_ref) {
                    if !is_scroll
                        && other.recognizer.kind() == GestureRecognizerKind::Scroll
                        && scroll == Some(other.node)
                    {
                        // Scroll owns the native scroll offset while the simultaneous drag node still receives events.
                        sim_drags.push(target);
                        target = other.node;
                        is_scroll = true;
                        winner_ref = other_ref;
                    } else if matches!(other.recognizer, Recognizer::Drag(axis) if axis.matches(dx, dy))
                    {
                        sim_drags.push(other.node);
                    }
                }
            }
            route.swipe_candidates.retain(|(s_node, _)| {
                let s_ref = RecognizerRef {
                    node: *s_node,
                    kind: GestureRecognizerKind::Swipe,
                };
                if self.has_exclusive(winner_ref, s_ref) {
                    return false;
                }
                if is_scroll && *s_node != target && !self.has_simultaneous(winner_ref, s_ref) {
                    return false;
                }
                true
            });
            let mut gestures = if is_scroll {
                self.interaction
                    .pointers
                    .scroll_locks
                    .insert(target, event.pointer);
                self.lock_drag(route, event, target)
            } else {
                self.lock_select(route, event, target)
            };
            if cancel_long_press && let Some(watch) = route.long_press.as_mut() {
                watch.cancelled = true;
            }
            if !sim_drags.is_empty() {
                let (sdx, sdy) = route
                    .drag
                    .as_ref()
                    .map(|drag| drag_after_slop(drag, event))
                    .unwrap_or((dx, dy));
                for sim in sim_drags {
                    if sim != target && !route.simultaneous_drags.contains(&sim) {
                        route.simultaneous_drags.push(sim);
                        gestures.push(Gesture::DragBegin(sim));
                        gestures.push(Gesture::DragBy(sim, sdx, sdy));
                    }
                }
            }
            return gestures;
        }
        if route.drag.as_ref().is_some_and(|drag| !drag.miss_noted) {
            let reason = self.claim_miss_reason(hit, event.pointer);
            let scroll = hit
                .and_then(|id| self.hit_ctx().drag_of(id))
                .map(NodeId::to_raw);
            if let Some(drag) = route.drag.as_mut() {
                drag.miss_noted = true;
            }
            tracing::warn!(
                target: "impasto::gesture",
                reason,
                pointer = event.pointer.0,
                scroll = scroll.unwrap_or(0),
                dx,
                dy,
                "scroll not claimed"
            );
        }
        self.move_pressed(route, event)
    }

    /// Why [`Tree::scroll_for`] declined this drag. The innermost scroll is enough
    /// to tell a stuck lock from an edge or a miss.
    fn claim_miss_reason(&self, hit: Option<NodeId>, pointer: PointerId) -> &'static str {
        let Some(hit) = hit else {
            return "no-hit";
        };
        let Some(scroll) = self.hit_ctx().drag_of(hit) else {
            return "no-scroll";
        };
        if crate::input::gesture::scroll_locked_by_other(
            &self.interaction.pointers.scroll_locks,
            scroll,
            Some(pointer),
        ) {
            "locked-by-other"
        } else {
            "not-claimed"
        }
    }

    pub(super) fn drag_by(
        &mut self,
        route: &mut PointerRoute,
        event: PointerEvent,
    ) -> Vec<Gesture> {
        let Some(drag) = route.drag.as_mut() else {
            return Vec::new();
        };
        let Some(scroll) = drag.scroll else {
            return Vec::new();
        };
        let (dx, dy) = note_move(drag, event);
        let scroll_kind = self
            .get(scroll)
            .is_some_and(|node| node.kind() == Kind::Scroll);
        if scroll_kind {
            if self.has_pre_scroll_ancestor(scroll) {
                if let Ok(sample) = self.apply_chained_delta(scroll, -dx, -dy) {
                    let (ux, uy) = self.unclamped_scroll_offset(scroll);
                    if let Some(drag) = route.drag.as_mut() {
                        drag.desired_x = ux;
                        drag.desired_y = uy;
                    }
                    self.note_edge_pull(scroll, uy, sample.offset_y);
                    self.note_overscroll_pull(scroll);
                }
            } else {
                drag.desired_x -= dx;
                drag.desired_y -= dy;
                let desired_x = drag.desired_x;
                let desired_y = drag.desired_y;
                if let Ok(sample) = self.apply_drag_desired(scroll, desired_x, desired_y) {
                    self.note_edge_pull(scroll, desired_y, sample.offset_y);
                    self.note_overscroll_pull(scroll);
                }
            }
        }
        let mut gestures = vec![Gesture::DragBy(scroll, dx, dy)];
        for &sim in &route.simultaneous_drags {
            gestures.push(Gesture::DragBy(sim, dx, dy));
        }
        gestures
    }

    pub(super) fn lock_drag(
        &mut self,
        route: &mut PointerRoute,
        event: PointerEvent,
        scroll: NodeId,
    ) -> Vec<Gesture> {
        let Some(drag) = route.drag.as_mut() else {
            return Vec::new();
        };
        note_move(drag, event);
        let (dx, dy) = drag_after_slop(drag, event);
        drag.locked = true;
        drag.scroll = Some(scroll);
        if let Some(watch) = route.long_press.as_mut() {
            watch.cancelled = true;
        }
        let (_, oy) = self.scroll_offset(scroll).unwrap_or((0.0, 0.0));
        let (raw_x, raw_y) = self.unclamped_scroll_offset(scroll);
        let phase = self
            .scroll_phase(scroll)
            .map(|phase| phase.name())
            .unwrap_or("none");
        tracing::info!(
            target: "impasto::gesture",
            pointer = event.pointer.0,
            scroll = scroll.to_raw(),
            phase,
            dx,
            dy,
            offset_y = oy,
            "scroll locked"
        );
        if self.has_pre_scroll_ancestor(scroll) {
            if let Ok(sample) = self.apply_chained_delta(scroll, -dx, -dy) {
                let (ux, uy) = self.unclamped_scroll_offset(scroll);
                if let Some(drag) = route.drag.as_mut() {
                    drag.desired_x = ux;
                    drag.desired_y = uy;
                }
                self.note_edge_pull(scroll, uy, sample.offset_y);
                self.note_overscroll_pull(scroll);
            }
        } else {
            drag.desired_x = raw_x - dx;
            drag.desired_y = raw_y - dy;
            let desired_x = drag.desired_x;
            let desired_y = drag.desired_y;
            if let Ok(sample) = self.apply_drag_desired(scroll, desired_x, desired_y) {
                self.note_edge_pull(scroll, desired_y, sample.offset_y);
                self.note_overscroll_pull(scroll);
            }
        }
        self.cancel_chained_scroll_motion(scroll);
        self.note_scroll_phase(scroll, crate::motion::ScrollPhase::Dragging, 0.0, 0.0);
        let mut gestures = Vec::new();
        if let Some(target) = route.pressed.take() {
            gestures.push(Gesture::Release(target));
        }
        gestures.push(Gesture::DragBegin(scroll));
        gestures.push(Gesture::DragBy(scroll, dx, dy));
        gestures
    }

    /// A drag claim releases the tap candidate before delivering the first drag sample.
    pub(super) fn lock_select(
        &mut self,
        route: &mut PointerRoute,
        event: PointerEvent,
        target: NodeId,
    ) -> Vec<Gesture> {
        let Some(drag) = route.drag.as_mut() else {
            return Vec::new();
        };
        note_move(drag, event);
        let (dx, dy) = drag_after_slop(drag, event);
        drag.locked = true;
        drag.scroll = Some(target);
        if let Some(watch) = route.long_press.as_mut() {
            watch.cancelled = true;
        }
        route
            .pressed
            .take()
            .map(Gesture::Release)
            .into_iter()
            .chain([Gesture::DragBegin(target), Gesture::DragBy(target, dx, dy)])
            .collect()
    }

    pub(super) fn move_pressed(
        &mut self,
        route: &mut PointerRoute,
        event: PointerEvent,
    ) -> Vec<Gesture> {
        if let Some(drag) = route.drag.as_mut() {
            note_move(drag, event);
        }
        let Some(target) = route.pressed else {
            return Vec::new();
        };
        let still = self.hit_ctx().point_hits_node(target, event.x, event.y);
        if still {
            return Vec::new();
        }
        // The row can be shorter than the slop. Releasing it must not throw away
        // the scroll while the finger is still inside the scroller from pointer down.
        let tracked = route
            .drag
            .as_ref()
            .filter(|drag| !drag.locked)
            .and_then(|drag| drag.scroll);
        let keep =
            tracked.is_some_and(|scroll| self.hit_ctx().point_hits_node(scroll, event.x, event.y));
        if let Some(drag) = route.drag.as_ref().filter(|drag| !drag.locked) {
            let dx = event.x - drag.origin_x;
            let dy = event.y - drag.origin_y;
            let dist = (dx * dx + dy * dy).sqrt();
            let scroll = tracked.or_else(|| self.hit_ctx().drag_of(target));
            let phase = scroll
                .and_then(|id| self.scroll_phase(id).ok())
                .map(|phase| phase.name())
                .unwrap_or("none");
            let reason = if dist < drag_slop(event.kind) {
                "left-before-slop"
            } else {
                "left-after-miss"
            };
            if keep {
                tracing::info!(
                    target: "impasto::gesture",
                    reason,
                    pointer = event.pointer.0,
                    pressed = target.to_raw(),
                    scroll = scroll.map(NodeId::to_raw).unwrap_or(0),
                    phase,
                    dist,
                    dx,
                    dy,
                    "press released"
                );
            } else {
                tracing::warn!(
                    target: "impasto::gesture",
                    reason,
                    pointer = event.pointer.0,
                    pressed = target.to_raw(),
                    scroll = scroll.map(NodeId::to_raw).unwrap_or(0),
                    phase,
                    dist,
                    dx,
                    dy,
                    "gesture dropped"
                );
            }
        }
        route.pressed = None;
        if !keep {
            route.drag = None;
        }
        vec![Gesture::Release(target)]
    }

    pub(super) fn unlock_pointer(&mut self, pointer: PointerId) {
        self.interaction
            .pointers
            .scroll_locks
            .retain(|_, owner| *owner != pointer);
    }

    /// A programmatic write during a drag continues from the requested position.
    pub(super) fn rebase_drag_desired(&mut self, id: NodeId, x: f32, y: f32) {
        let now = self.motion.clock_ms;
        for route in self.interaction.pointers.routes.values_mut() {
            let Some(drag) = route.drag.as_mut() else {
                continue;
            };
            if drag.locked && drag.scroll == Some(id) {
                let jump_x = (drag.desired_x - x).abs();
                let jump_y = (drag.desired_y - y).abs();
                if (jump_x > 0.5 || jump_y > 0.5) && now - drag.noted_ms > 200.0 {
                    drag.noted_ms = now;
                    tracing::warn!(
                        target: "impasto::gesture",
                        reason = "offset-rebase",
                        scroll = id.to_raw(),
                        from_y = drag.desired_y,
                        to_y = y,
                        jump_y,
                        "drag desired overwritten"
                    );
                }
                drag.desired_x = x;
                drag.desired_y = y;
            }
        }
    }

    /// Drops pointer routes whose target sits in `root`'s subtree.
    ///
    /// Inserting a row must not cancel a drag on the surrounding scroll.
    /// Removing that scroll does. Removing the pressed row only cancels the
    /// click; the drag stays if the scroll is still in the tree.
    pub(super) fn drop_routes_in(&mut self, root: NodeId) {
        let gestures = self.cancel_routes_in(root);
        self.interaction.push_pending(gestures);
    }

    fn cancel_routes_in(&mut self, root: NodeId) -> Vec<Gesture> {
        let mut gestures = Vec::new();
        if let Some(first) = self
            .interaction
            .pointers
            .hover_path
            .entries()
            .iter()
            .position(|entry| entry.id == root)
        {
            self.truncate_hover(first, &mut gestures);
        }
        if self
            .interaction
            .pointers
            .wheel_scroll
            .target()
            .is_some_and(|id| self.store.nodes.contains(root, id))
        {
            self.finish_wheel_scroll();
        }
        if self
            .interaction
            .pointers
            .pending_tap
            .as_ref()
            .is_some_and(|tap| {
                self.store.nodes.contains(root, tap.node)
                    || tap
                        .double_tap_node
                        .is_some_and(|n| self.store.nodes.contains(root, n))
                    || tap
                        .focus
                        .is_some_and(|n| self.store.nodes.contains(root, n))
            })
        {
            self.interaction.pointers.pending_tap = None;
        }
        let mut touches = std::mem::take(&mut self.interaction.pointers.touches);
        touches.retain(|_, t| t.target.is_none_or(|n| !self.store.nodes.contains(root, n)));
        self.interaction.pointers.touches = touches;
        let mut active_rotations = std::mem::take(&mut self.interaction.pointers.active_rotations);
        active_rotations.retain(|&target, session| {
            if self.store.nodes.contains(root, target) {
                let mut sample =
                    PointerEvent::new(Phase::Cancel, session.last_x, session.last_y, 0.0);
                sample.kind = PointerKind::Touch;
                sample.pointer = session.pointer_b;
                sample.buttons = crate::input::Buttons::empty();
                gestures.push(Gesture::Rotate {
                    id: target,
                    angle: session.cumulative,
                    delta: 0.0,
                    x: session.last_x,
                    y: session.last_y,
                    phase: Phase::Cancel,
                    pointer: sample,
                });
                false
            } else {
                true
            }
        });
        self.interaction.pointers.active_rotations = active_rotations;

        let mut captures = std::mem::take(&mut self.interaction.pointers.captures);
        captures.retain(|_, id| !self.store.nodes.contains(root, *id));
        self.interaction.pointers.captures = captures;
        let mut routes = std::mem::take(&mut self.interaction.pointers.routes);
        let mut released = Vec::new();
        routes.retain(|&pointer, route| {
            route
                .contenders
                .retain(|member| !self.store.nodes.contains(root, member.node));
            let drag_target = route
                .drag
                .as_ref()
                .and_then(|drag| drag.scroll.or(drag.hit));
            let drop_drag = drag_target.is_some_and(|id| self.store.nodes.contains(root, id));
            if let Some(pressed) = route.pressed
                && (drop_drag || self.store.nodes.contains(root, pressed))
            {
                route.pressed = None;
                route.first_tap_ms = None;
                released.push(pressed);
                gestures.push(Gesture::Release(pressed));
            }
            if route
                .secondary
                .as_ref()
                .is_some_and(|press| self.store.nodes.contains(root, press.target))
            {
                route.secondary = None;
            }
            if drop_drag
                || route
                    .long_press
                    .as_ref()
                    .is_some_and(|watch| self.store.nodes.contains(root, watch.target))
            {
                route.long_press = None;
            }
            if drop_drag {
                self.unlock_pointer(pointer);
                let sims = std::mem::take(&mut route.simultaneous_drags);
                if let Some(drag) = route.drag.take()
                    && drag.locked
                    && let Some(scroll) = drag.scroll
                {
                    let mut sample =
                        PointerEvent::new(Phase::Cancel, drag.last_x, drag.last_y, 0.0);
                    sample.pointer = pointer;
                    sample.kind = drag.last_kind;
                    sample.buttons = crate::input::Buttons::empty();
                    self.interaction.pointers.pointer = Some(sample);
                    gestures.push(Gesture::DragEnd(scroll, 0.0, 0.0));
                    for sim in sims {
                        gestures.push(Gesture::DragEnd(sim, 0.0, 0.0));
                    }
                    self.sync_scroll_phase(scroll);
                }
            } else {
                if let Some(drag) = route.drag.as_mut()
                    && drag
                        .hit
                        .is_some_and(|hit| self.store.nodes.contains(root, hit))
                {
                    drag.hit = None;
                }
                let mut kept_sims = Vec::with_capacity(route.simultaneous_drags.len());
                for sim in std::mem::take(&mut route.simultaneous_drags) {
                    if self.store.nodes.contains(root, sim) {
                        gestures.push(Gesture::DragEnd(sim, 0.0, 0.0));
                    } else {
                        kept_sims.push(sim);
                    }
                }
                route.simultaneous_drags = kept_sims;
                route
                    .swipe_candidates
                    .retain(|(node, _)| !self.store.nodes.contains(root, *node));
            }
            !route.is_empty()
        });
        self.interaction.pointers.routes = routes;
        for id in released {
            self.refresh_active_chain(id);
        }
        gestures
    }

    fn refresh_active_chain(&mut self, id: NodeId) {
        let mut current = Some(id);
        while let Some(node) = current {
            let active = self.interaction.pointers.routes.values().any(|route| {
                route
                    .pressed
                    .is_some_and(|pressed| self.store.nodes.contains(node, pressed))
            });
            self.set_state_bit(node, NodeState::ACTIVE, active);
            current = self.get(node).and_then(|n| n.parent());
        }
    }

    fn truncate_hover(&mut self, keep: usize, gestures: &mut Vec<Gesture>) {
        while self.interaction.pointers.hover_path.entries().len() > keep {
            if let Some(id) = self.interaction.pointers.hover_path.leaf() {
                self.set_state_bit(id, NodeState::HOVERED, false);
                gestures.push(Gesture::Leave(id));
            }
            self.interaction.pointers.hover_path.pop();
        }
    }

    pub fn set_pointer_capture(&mut self, id: NodeId, pointer: PointerId) -> Result<(), Error> {
        self.node(id)?;
        self.interaction.pointers.captures.insert(pointer, id);
        Ok(())
    }

    pub fn release_pointer_capture(&mut self, id: NodeId, pointer: PointerId) {
        if self.interaction.pointers.captures.get(&pointer) == Some(&id) {
            self.interaction.pointers.captures.remove(&pointer);
        }
    }

    pub fn pressed_target(&self, pointer: PointerId) -> Option<NodeId> {
        self.interaction
            .pointers
            .routes
            .get(&pointer)
            .and_then(|route| route.pressed)
    }

    pub fn pointer_capture(&self, pointer: PointerId) -> Option<NodeId> {
        self.interaction.pointers.captures.get(&pointer).copied()
    }

    pub fn pointer_locked(&self, pointer: PointerId) -> bool {
        self.pointer_capture(pointer).is_some()
            || self
                .interaction
                .pointers
                .routes
                .get(&pointer)
                .and_then(|route| route.drag.as_ref())
                .is_some_and(|drag| drag.locked)
    }

    pub fn clear_hover(&mut self) -> Vec<Gesture> {
        self.interaction.cursor_pointer = None;
        let mut gestures = Vec::new();
        self.truncate_hover(0, &mut gestures);
        gestures
    }

    pub fn cancel_all_pointers(&mut self) -> Vec<Gesture> {
        self.interaction.pointers.captures.clear();
        self.interaction.cursor_pointer = None;
        let mut gestures = self.drain_pending();
        self.truncate_hover(0, &mut gestures);
        self.finish_wheel_scroll();
        self.interaction.pointers.pending_tap = None;
        self.interaction.pointers.touches.clear();
        for (target, session) in std::mem::take(&mut self.interaction.pointers.active_rotations) {
            let mut sample = PointerEvent::new(Phase::Cancel, session.last_x, session.last_y, 0.0);
            sample.kind = PointerKind::Touch;
            sample.pointer = session.pointer_b;
            sample.buttons = crate::input::Buttons::empty();
            gestures.push(Gesture::Rotate {
                id: target,
                angle: session.cumulative,
                delta: 0.0,
                x: session.last_x,
                y: session.last_y,
                phase: Phase::Cancel,
                pointer: sample,
            });
        }
        for (pointer, mut route) in std::mem::take(&mut self.interaction.pointers.routes) {
            if let Some(drag) = route.drag.as_ref() {
                let mut sample = PointerEvent::new(Phase::Cancel, drag.last_x, drag.last_y, 0.0);
                sample.pointer = pointer;
                sample.kind = drag.last_kind;
                sample.buttons = crate::input::Buttons::empty();
                self.interaction.pointers.pointer = Some(sample);
            }
            let pressed = route.pressed;
            gestures.extend(self.pointer_cancel(&mut route, pointer));
            if let Some(id) = pressed {
                self.refresh_active_chain(id);
            }
        }
        gestures
    }

    pub(super) fn update_hover(&mut self, x: f32, y: f32) -> Vec<Gesture> {
        let mut path = std::mem::take(&mut self.interaction.cursor_hit);
        self.hit_path(x, y, &mut path);
        self.interaction.pointers.hit_dirty = false;
        let common = self
            .interaction
            .pointers
            .hover_path
            .entries()
            .iter()
            .zip(path.entries())
            .take_while(|(a, b)| a.id == b.id)
            .count();
        let mut gestures = Vec::new();
        self.truncate_hover(common, &mut gestures);
        for entry in &path.entries()[common..] {
            self.set_state_bit(entry.id, NodeState::HOVERED, true);
            gestures.push(Gesture::Hover(entry.id));
        }
        self.interaction.cursor_hit =
            std::mem::replace(&mut self.interaction.pointers.hover_path, path);
        gestures
    }

    pub fn hover_needs_refresh(&self) -> bool {
        self.interaction.cursor_pointer.is_some() && self.interaction.pointers.hit_dirty
    }

    pub fn refresh_hover(&mut self) -> Vec<Gesture> {
        let Some((x, y)) = self.interaction.cursor_pointer else {
            return Vec::new();
        };
        if !self.layout.laid_out {
            return Vec::new();
        }
        let gestures = self.update_hover(x, y);
        self.finish_pointer(gestures)
    }

    pub(super) fn drain_pending(&mut self) -> Vec<Gesture> {
        std::mem::take(&mut self.interaction.pointers.pending)
    }

    /// Scene point of the event [`Tree::pointer`] is handling.
    pub fn pointer_position(&self) -> (f32, f32) {
        self.pointer_sample()
            .map_or((0.0, 0.0), |sample| (sample.x, sample.y))
    }

    /// Physical pointer associated with the active gesture, or the latest input sample.
    pub fn pointer_sample(&self) -> Option<PointerEvent> {
        if self.interaction.pointers.dispatch_pointer.is_some() {
            return self.interaction.pointers.dispatch_pointer;
        }
        self.interaction.pointers.pointer
    }

    pub fn set_dispatch_pointer(&mut self, sample: Option<PointerEvent>) -> Option<PointerEvent> {
        std::mem::replace(&mut self.interaction.pointers.dispatch_pointer, sample)
    }
}

fn beyond(x0: f32, y0: f32, x1: f32, y1: f32, slop: f32) -> bool {
    let dx = x1 - x0;
    let dy = y1 - y0;
    dx * dx + dy * dy > slop * slop
}

fn claim_long_press(route: &mut PointerRoute, now_ms: f64) -> Vec<Gesture> {
    let Some((target, sample)) = fire_long_press(route, now_ms) else {
        return Vec::new();
    };
    route
        .pressed
        .take()
        .map(Gesture::Release)
        .into_iter()
        .chain([Gesture::LongPress(target, sample)])
        .collect()
}

fn fire_long_press(route: &mut PointerRoute, now_ms: f64) -> Option<(NodeId, PointerEvent)> {
    if !now_ms.is_finite() || now_ms < route.long_press_deadline()? {
        return None;
    }
    let watch = route.long_press.as_mut()?;
    watch.fired = true;
    Some((watch.target, watch.down))
}

fn note_move(drag: &mut DragState, event: PointerEvent) -> (f32, f32) {
    let dx = event.x - drag.last_x;
    let dy = event.y - drag.last_y;
    drag.velocity.push(event.x, event.y, event.time_ms);
    drag.last_x = event.x;
    drag.last_y = event.y;
    (dx, dy)
}

fn drag_after_slop(drag: &DragState, event: PointerEvent) -> (f32, f32) {
    let x = event.x - drag.origin_x;
    let y = event.y - drag.origin_y;
    let distance = x.hypot(y);
    let remaining = (distance - drag_slop(event.kind)).max(0.0);
    (x / distance * remaining, y / distance * remaining)
}

/// Debug label for [`crate::input::PointerEvent::phase`].
fn phase_name(phase: Phase) -> &'static str {
    match phase {
        Phase::Down => "down",
        Phase::Move => "move",
        Phase::Up => "up",
        Phase::Cancel => "cancel",
        Phase::Wheel => "wheel",
        Phase::Zoom => "zoom",
    }
}
