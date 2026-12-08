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

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum FocusOrientation {
    Horizontal,
    Vertical,
    Both,
}

#[derive(Clone, Copy)]
pub(super) struct FocusGroup {
    orientation: FocusOrientation,
    wrap: bool,
    last: Option<NodeId>,
}

#[derive(Clone, Copy)]
struct TouchPoint {
    x: f32,
    y: f32,
    target: Option<NodeId>,
}

#[derive(Clone, Copy)]
struct RotateSession {
    pointer_a: PointerId,
    pointer_b: PointerId,
    last_angle: f32,
    cumulative: f32,
    last_x: f32,
    last_y: f32,
}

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
    #[cfg(feature = "js")]
    pub(crate) dispatch_pointer: Option<PointerEvent>,
}

impl Default for PointerTable {
    fn default() -> Self {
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
            #[cfg(feature = "js")]
            dispatch_pointer: None,
        }
    }
}

#[derive(Clone, Copy, Default)]
enum WheelScroll {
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
    fn target(self) -> Option<NodeId> {
        match self {
            Self::Idle => None,
            Self::Dragging(id) | Self::Momentum { id, .. } => Some(id),
        }
    }
}

#[derive(Default)]
struct WheelVelocity {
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
    /// Whether a primary tap on inert background dismisses the focused editor.
    pub fn set_blur_on_outside_tap(&mut self, enabled: bool) {
        self.blur_on_outside_tap = enabled;
    }

    /// Marks `id` as a tap-to-focus target. Any node may carry the flag.
    /// Clearing it on the focused node blurs.
    pub fn set_focusable(&mut self, id: NodeId, focusable: bool) -> Result<Vec<Gesture>, Error> {
        self.node_mut(id)?.set_focusable_flag(focusable);
        self.mark_semantics_text(id);
        if !focusable && self.focused == Some(id) {
            Ok(self.move_focus(None))
        } else {
            Ok(Vec::new())
        }
    }

    pub fn focused(&self) -> Option<NodeId> {
        self.focused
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
        if !self.inside_scope(id) {
            return Ok(Vec::new());
        }
        Ok(self.move_focus(Some(id)))
    }

    pub fn blur(&mut self) -> Vec<Gesture> {
        self.move_focus(None)
    }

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
        event: PointerEvent,
        history: &[PointerSample],
    ) -> Vec<Gesture> {
        if event.kind == PointerKind::Mouse {
            self.cursor_pointer = (event.phase != Phase::Cancel).then_some((event.x, event.y));
        }
        #[cfg(debug_assertions)]
        if self.dev_error_pointer(event) {
            return Vec::new();
        }
        if self.pick_remote_pointer(event) {
            return Vec::new();
        }
        self.arena.pointer = Some(event);
        let mut gestures = self.drain_pending();
        if self.debug.pointer_trace {
            self.note_pointer(event.x, event.y, phase_name(event.phase));
        }
        if !self.laid_out {
            return self.finish_pointer(gestures);
        }
        let mut route = self.arena.routes.remove(&event.pointer).unwrap_or_default();
        let pressed = route.pressed;
        if event.phase == Phase::Down {
            self.arena.keyboard_modality = false;
            for route in self.arena.routes.values_mut() {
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
            self.arena.routes.insert(event.pointer, route);
        }
        if pressed != next_pressed {
            for id in pressed.into_iter().chain(next_pressed) {
                self.refresh_active_chain(id);
            }
        }
        if matches!(event.phase, Phase::Up | Phase::Cancel) {
            self.arena.captures.remove(&event.pointer);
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

    /// Primary press only. Callers keep other buttons out of this path.
    pub(super) fn pointer_down(
        &mut self,
        route: &mut PointerRoute,
        event: PointerEvent,
    ) -> Vec<Gesture> {
        route.drag = None;
        route.pressed = None;
        route.long_press = None;
        route.first_tap_ms = None;
        route.simultaneous_drags.clear();
        route.swipe_candidates.clear();
        route.excluded.clear();
        let hit = self.hit_root(event.x, event.y);
        route.contenders.clear();
        let mut ancestor = hit;
        let mut scroll = None;
        while let Some(id) = ancestor {
            let Some(node) = self.get(id) else {
                break;
            };
            let mut enter = |recognizer| {
                route.contenders.push(ArenaMember {
                    node: id,
                    recognizer,
                })
            };
            let set = node.recognizers();
            if node.pointer_events != super::PointerEvents::BoxNone
                && (node.accepts_press() || self.has_pointer_style(id, NodeState::ACTIVE))
            {
                enter(Recognizer::Tap);
            }
            if let Some(config) = set.double_tap {
                enter(Recognizer::DoubleTap(config));
            }
            if set.long_press && set.long_press_pointers.matches(event.kind) {
                enter(Recognizer::LongPress);
            }
            if let Some(axis) = node.drag_axis()
                && set.drag_pointers.matches(event.kind)
            {
                enter(Recognizer::Drag(axis));
            }
            if let Some(swipe) = set
                .swipe
                .or_else(|| node.has_listener(29).then(SwipeConfig::default))
            {
                route.swipe_candidates.push((id, swipe));
            }
            if node.is_scroll() {
                scroll.get_or_insert(id);
                enter(Recognizer::Scroll);
            }
            ancestor = node.parent;
        }
        let pressed = route
            .contenders
            .iter()
            .find_map(|member| matches!(member.recognizer, Recognizer::Tap).then_some(member.node));
        let mut early = self.check_second_tap(route, &event, pressed);
        route.pressed = pressed;
        route.outside_editor = self.focused.filter(|&focused| {
            self.blur_on_outside_tap
                && pressed.is_none()
                && self.arena.captures.is_empty()
                && self.arena.routes.is_empty()
                && self.get(focused).is_some_and(|node| {
                    node.semantics()
                        .is_some_and(|hint| hint.editable == Some(true))
                })
                && self.outside_editor_at(focused, hit, event)
        });
        if pressed.is_some()
            || !route.contenders.is_empty()
            || !route.swipe_candidates.is_empty()
            || route.outside_editor.is_some()
        {
            let mut velocity = VelocityRing::new();
            velocity.push(event.x, event.y, event.time_ms);
            route.drag = Some(DragState {
                hit,
                scroll,
                locked: false,
                desired_x: 0.0,
                desired_y: 0.0,
                origin_x: event.x,
                origin_y: event.y,
                origin_ms: event.time_ms,
                last_x: event.x,
                last_y: event.y,
                last_kind: event.kind,
                velocity,
                miss_noted: false,
                noted_ms: f64::NEG_INFINITY,
            });
        }
        if let Some(scroll) = scroll {
            let phase = self
                .scroll_phase(scroll)
                .map(|phase| phase.name())
                .unwrap_or("none");
            let offset_y = self.scroll_offset(scroll).map(|pair| pair.1).unwrap_or(0.0);
            tracing::info!(
                target: "impasto::gesture",
                pointer = event.pointer.0,
                pressed = pressed.map(NodeId::to_raw).unwrap_or(0),
                scroll = scroll.to_raw(),
                phase,
                offset_y,
                "pointer down"
            );
        }
        route.long_press = route.contenders.iter().find_map(|member| {
            matches!(member.recognizer, Recognizer::LongPress).then_some(LongPressWatch {
                target: member.node,
                down: event,
                cancelled: false,
                fired: false,
            })
        });
        early.extend(pressed.into_iter().map(Gesture::Press));
        early
    }

    fn check_second_tap(
        &mut self,
        route: &mut PointerRoute,
        event: &PointerEvent,
        target: Option<NodeId>,
    ) -> Vec<Gesture> {
        let Some(pending) = self.arena.pending_tap.take() else {
            return Vec::new();
        };
        let dt_match = target == Some(pending.node)
            || pending.double_tap_node.is_some_and(|dt| {
                route.contenders.iter().any(|member| {
                    member.node == dt && matches!(member.recognizer, Recognizer::DoubleTap(_))
                })
            });
        if dt_match && pending.matches(event) {
            route.first_tap_ms = Some(pending.time_ms);
            self.arena.pending_tap = Some(pending);
            return Vec::new();
        }
        if pending.deadline_ms.is_some() {
            return self.finish_tap(pending);
        }
        Vec::new()
    }

    /// Click scheduled by a tap that was waiting for a double tap, and a still-finger long press.
    pub fn tick(&mut self, now_ms: f64) -> Vec<Gesture> {
        let mut gestures = self.tick_long_press(now_ms);
        let Some(pending) = self.arena.pending_tap.take() else {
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
        self.arena.pending_tap = Some(pending);
        gestures
    }

    fn finish_tap(&mut self, pending: PendingTap) -> Vec<Gesture> {
        let mut gestures = vec![Gesture::Click(pending.node)];
        gestures.extend(self.move_focus(pending.focus));
        gestures
    }

    /// Earliest gesture expiration on the pointer/display clock.
    pub fn next_gesture_deadline_ms(&self) -> Option<f64> {
        self.arena
            .routes
            .values()
            .filter_map(PointerRoute::long_press_deadline)
            .chain(
                self.arena
                    .pending_tap
                    .as_ref()
                    .and_then(|tap| tap.deadline_ms),
            )
            .filter(|deadline| deadline.is_finite())
            .min_by(f64::total_cmp)
    }

    fn pointer_zoom(&mut self, event: PointerEvent) -> Vec<Gesture> {
        let Some(hit) = self.hit_root(event.x, event.y) else {
            return Vec::new();
        };
        let Some(id) = self.zoom_target(hit) else {
            return Vec::new();
        };
        vec![Gesture::Zoom {
            id,
            scale: event.zoom,
            x: event.x,
            y: event.y,
        }]
    }

    fn zoom_target(&self, mut id: NodeId) -> Option<NodeId> {
        let mut transform = None;
        while let Some(node) = self.get(id) {
            if node.behavior.as_ref().is_some_and(|b| b.zoom) {
                return Some(id);
            }
            if transform.is_none()
                && node
                    .paint_flags
                    .contains(super::node::PaintFlags::TRANSFORM)
            {
                transform = Some(id);
            }
            let Some(parent) = node.parent else {
                break;
            };
            id = parent;
        }
        transform
    }

    fn tick_long_press(&mut self, now_ms: f64) -> Vec<Gesture> {
        let gestures: Vec<_> = self
            .arena
            .routes
            .values_mut()
            .flat_map(|route| claim_long_press(route, now_ms))
            .collect();
        for gesture in &gestures {
            if let Gesture::Release(node) = gesture {
                self.refresh_active_chain(*node);
            }
        }
        gestures
    }

    fn check_long_press_position(&self, route: &mut PointerRoute, event: PointerEvent) {
        if let Some(watch) = route.long_press.as_mut()
            && !watch.fired
            && !watch.cancelled
            && (watch.past_slop(event.x, event.y, event.kind)
                || !self.point_hits_node(watch.target, event.x, event.y))
        {
            watch.cancelled = true;
        }
    }

    pub fn set_recognizers(
        &mut self,
        id: NodeId,
        set: crate::input::RecognizerSet,
    ) -> Result<(), Error> {
        self.node_mut(id)?.behavior_mut().recognizers = set;
        Ok(())
    }

    /// Configures gesture arena composition relations scoped to `scope`.
    /// Passing an empty list clears any existing relations for `scope`.
    pub fn set_gesture_relations(
        &mut self,
        scope: NodeId,
        relations: Vec<GestureRelation>,
    ) -> Result<(), Error> {
        self.node(scope)?;
        for &relation in &relations {
            let (a, b) = match relation {
                GestureRelation::Simultaneous(a, b) | GestureRelation::Exclusive(a, b) => (a, b),
                GestureRelation::RequireFailure { dependent, target } => (dependent, target),
            };
            self.node(a.node)?;
            self.node(b.node)?;
            if a == b {
                return Err(Error::BadNumber);
            }
        }
        // Detect cycles in RequireFailure graph across all active scopes plus this candidate update.
        let mut adj: HashMap<RecognizerRef, Vec<RecognizerRef>> = HashMap::new();
        for (&existing_scope, list) in &self.arena.relations {
            if existing_scope == scope {
                continue;
            }
            for &rel in list {
                if let GestureRelation::RequireFailure { dependent, target } = rel {
                    adj.entry(dependent).or_default().push(target);
                }
            }
        }
        for &rel in &relations {
            if let GestureRelation::RequireFailure { dependent, target } = rel {
                adj.entry(dependent).or_default().push(target);
            }
        }
        let mut state: HashMap<RecognizerRef, u8> = HashMap::new();
        fn has_cycle(
            node: RecognizerRef,
            adj: &HashMap<RecognizerRef, Vec<RecognizerRef>>,
            state: &mut HashMap<RecognizerRef, u8>,
        ) -> bool {
            match state.get(&node).copied() {
                Some(1) => return true,
                Some(2) => return false,
                _ => {}
            }
            state.insert(node, 1);
            if let Some(nexts) = adj.get(&node) {
                for &next in nexts {
                    if has_cycle(next, adj, state) {
                        return true;
                    }
                }
            }
            state.insert(node, 2);
            false
        }
        for &node in adj.keys() {
            if has_cycle(node, &adj, &mut state) {
                return Err(Error::BadNumber);
            }
        }
        if relations.is_empty() {
            self.arena.relations.remove(&scope);
        } else {
            self.arena.relations.insert(scope, relations);
        }
        Ok(())
    }

    fn has_simultaneous(&self, a: RecognizerRef, b: RecognizerRef) -> bool {
        if a == b {
            return false;
        }
        self.arena.relations.values().flatten().any(|rel| {
            matches!(
                *rel,
                GestureRelation::Simultaneous(x, y) if (x == a && y == b) || (x == b && y == a)
            )
        })
    }

    fn has_exclusive(&self, a: RecognizerRef, b: RecognizerRef) -> bool {
        if a == b {
            return false;
        }
        self.arena.relations.values().flatten().any(|rel| {
            matches!(
                *rel,
                GestureRelation::Exclusive(x, y) if (x == a && y == b) || (x == b && y == a)
            )
        })
    }

    fn require_failure_targets(&self, dependent: RecognizerRef) -> Vec<RecognizerRef> {
        self.arena
            .relations
            .values()
            .flatten()
            .filter_map(|rel| match *rel {
                GestureRelation::RequireFailure {
                    dependent: dep,
                    target,
                } if dep == dependent => Some(target),
                _ => None,
            })
            .collect()
    }

    fn detect_swipe(&self, route: &PointerRoute, event: PointerEvent) -> Option<Gesture> {
        let drag = route.drag.as_ref()?;
        if route.swipe_candidates.is_empty() {
            return None;
        }
        let dx = event.x - drag.origin_x;
        let dy = event.y - drag.origin_y;
        let dist = dx.hypot(dy);
        if dist <= drag_slop(event.kind) {
            return None;
        }
        let mut velocity = drag.velocity.clone();
        velocity.push(event.x, event.y, event.time_ms);
        let (mut vx, mut vy) = velocity.velocity_at(event.time_ms);
        let speed = vx.hypot(vy);
        if speed == 0.0 && dist > 0.0 {
            #[allow(
                clippy::cast_possible_truncation,
                reason = "gesture delta time in ms fits in f32"
            )]
            let dt = (event.time_ms - drag.origin_ms).max(1.0) as f32;
            vx = dx / dt;
            vy = dy / dt;
        }
        let final_speed = vx.hypot(vy);
        let direction = SwipeDirection::from_delta(dx, dy);
        for &(id, cfg) in &route.swipe_candidates {
            if cfg.directions.contains(direction)
                && dist >= cfg.min_distance
                && final_speed >= cfg.min_velocity
            {
                return Some(Gesture::Swipe {
                    id,
                    direction,
                    vx,
                    vy,
                    pointer: event,
                });
            }
        }
        None
    }

    fn rotate_target(&self, x: f32, y: f32) -> Option<NodeId> {
        let mut current = self.hit_root(x, y);
        while let Some(id) = current {
            let node = self.get(id)?;
            if node.recognizers().rotate || node.has_listener(30) {
                return Some(id);
            }
            current = node.parent;
        }
        None
    }

    fn update_rotate(&mut self, event: PointerEvent, gestures: &mut Vec<Gesture>) {
        match event.phase {
            Phase::Down => {
                let target = self.rotate_target(event.x, event.y);
                self.arena.touches.insert(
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
                if self.arena.active_rotations.contains_key(&target) {
                    return;
                }
                let partner = self.arena.touches.iter().find_map(|(&pid, point)| {
                    (pid != event.pointer && point.target == Some(target)).then_some((pid, *point))
                });
                if let Some((pid_a, pa)) = partner {
                    let angle0 = (event.y - pa.y).atan2(event.x - pa.x);
                    let cx = (pa.x + event.x) * 0.5;
                    let cy = (pa.y + event.y) * 0.5;
                    self.arena.active_rotations.insert(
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
                if let Some(point) = self.arena.touches.get_mut(&event.pointer) {
                    point.x = event.x;
                    point.y = event.y;
                }
                let matching: Vec<(NodeId, PointerId, PointerId)> = self
                    .arena
                    .active_rotations
                    .iter()
                    .filter(|(_, s)| s.pointer_a == event.pointer || s.pointer_b == event.pointer)
                    .map(|(&id, s)| (id, s.pointer_a, s.pointer_b))
                    .collect();
                for (target, pa_id, pb_id) in matching {
                    let (Some(pa), Some(pb)) = (
                        self.arena.touches.get(&pa_id).copied(),
                        self.arena.touches.get(&pb_id).copied(),
                    ) else {
                        continue;
                    };
                    let new_angle = (pb.y - pa.y).atan2(pb.x - pa.x);
                    let cx = (pa.x + pb.x) * 0.5;
                    let cy = (pa.y + pb.y) * 0.5;
                    if let Some(session) = self.arena.active_rotations.get_mut(&target) {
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
                self.arena.touches.remove(&event.pointer);
                let ended: Vec<NodeId> = self
                    .arena
                    .active_rotations
                    .iter()
                    .filter(|(_, s)| s.pointer_a == event.pointer || s.pointer_b == event.pointer)
                    .map(|(&id, _)| id)
                    .collect();
                for target in ended {
                    if let Some(session) = self.arena.active_rotations.remove(&target) {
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
            self.scroll_for(id, axis_delta.0, axis_delta.1, Some(event.pointer), true)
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
                    .and_then(|id| self.scroll_for(id, dx, dy, Some(event.pointer), true))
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
                self.arena.scroll_locks.insert(target, event.pointer);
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
            let scroll = hit.and_then(|id| self.drag_of(id)).map(NodeId::to_raw);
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
        let Some(scroll) = self.drag_of(hit) else {
            return "no-scroll";
        };
        if crate::input::gesture::scroll_locked_by_other(
            &self.arena.scroll_locks,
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
            .is_some_and(|node| node.kind == Kind::Scroll);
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
        let still = self.point_hits_node(target, event.x, event.y);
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
        let keep = tracked.is_some_and(|scroll| self.point_hits_node(scroll, event.x, event.y));
        if let Some(drag) = route.drag.as_ref().filter(|drag| !drag.locked) {
            let dx = event.x - drag.origin_x;
            let dy = event.y - drag.origin_y;
            let dist = (dx * dx + dy * dy).sqrt();
            let scroll = tracked.or_else(|| self.drag_of(target));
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

    pub(super) fn pointer_up(
        &mut self,
        route: &mut PointerRoute,
        event: PointerEvent,
    ) -> Vec<Gesture> {
        let first_tap_ms = route.first_tap_ms.take();
        self.check_long_press_position(route, event);
        let claimed = claim_long_press(route, event.time_ms);
        if route.long_press.as_ref().is_some_and(|watch| watch.fired) {
            route.drag = None;
            route.long_press = None;
            return claimed;
        }
        if route.drag.as_ref().is_some_and(|drag| drag.locked) {
            let scroll = route.drag.as_ref().and_then(|drag| drag.scroll);
            let swipe = self.detect_swipe(route, event);
            let speed = route
                .drag
                .as_ref()
                .map(|drag| drag.velocity.velocity_at(event.time_ms))
                .unwrap_or((0.0, 0.0));
            let mut gestures: Vec<_> = route
                .pressed
                .take()
                .map(Gesture::Release)
                .into_iter()
                .collect();
            let sims = std::mem::take(&mut route.simultaneous_drags);
            route.drag = None;
            route.long_press = None;
            route.swipe_candidates.clear();
            self.unlock_pointer(event.pointer);
            if let Some(id) = scroll {
                let offset_y = self.scroll_offset(id).map(|pair| pair.1).unwrap_or(0.0);
                tracing::info!(
                    target: "impasto::gesture",
                    pointer = event.pointer.0,
                    scroll = id.to_raw(),
                    vx = speed.0,
                    vy = speed.1,
                    offset_y,
                    "pointer up"
                );
            }
            if let Some(id) = scroll {
                if self.get(id).is_some_and(|node| node.kind == Kind::Scroll) {
                    self.commit_edge_pull(id);
                    if self.overscroll_target(id).is_none() {
                        let _ = self.arm_fling(id, speed.0, speed.1);
                    }
                    self.arm_chained_overscroll_spring(id, speed.0, speed.1);
                }
                gestures.push(Gesture::DragEnd(id, speed.0, speed.1));
            }
            for sim in sims {
                gestures.push(Gesture::DragEnd(sim, speed.0, speed.1));
            }
            if let Some(swipe_gesture) = swipe {
                gestures.push(swipe_gesture);
            }
            return gestures;
        }
        let swipe = self.detect_swipe(route, event);
        let hit = route.drag.as_ref().and_then(|drag| drag.hit);
        let outside = route.outside_editor.take().filter(|&focused| {
            self.blur_on_outside_tap
                && self.focused == Some(focused)
                && !self.arena.captures.contains_key(&event.pointer)
                && self.arena.routes.is_empty()
                && self.hit_root(event.x, event.y) == hit
                && self.outside_editor_at(focused, hit, event)
                && route.drag.as_ref().is_some_and(|drag| {
                    !beyond(
                        drag.origin_x,
                        drag.origin_y,
                        event.x,
                        event.y,
                        drag_slop(event.kind),
                    )
                })
        });
        route.drag = None;
        route.long_press = None;
        route.swipe_candidates.clear();
        let Some(target) = route.pressed.take() else {
            let mut gestures = Vec::new();
            if let Some(s) = swipe {
                gestures.push(s);
                return gestures;
            }
            if outside.is_some() {
                return self.move_focus(None);
            }
            return gestures;
        };
        let mut gestures = vec![Gesture::Release(target)];
        if let Some(swipe_gesture) = swipe {
            let swipe_id = match swipe_gesture {
                Gesture::Swipe { id, .. } => id,
                _ => target,
            };
            gestures.push(swipe_gesture);
            let tap_ref = RecognizerRef {
                node: target,
                kind: GestureRecognizerKind::Tap,
            };
            let swipe_ref = RecognizerRef {
                node: swipe_id,
                kind: GestureRecognizerKind::Swipe,
            };
            if !self.has_simultaneous(tap_ref, swipe_ref) {
                return gestures;
            }
        }
        let inside = self.point_hits_node(target, event.x, event.y);
        if !inside {
            return gestures;
        }
        let tap_ref = RecognizerRef {
            node: target,
            kind: GestureRecognizerKind::Tap,
        };
        let dt_waits = self.require_failure_targets(tap_ref);
        let config_and_dt = route
            .contenders
            .iter()
            .find_map(|member| match member.recognizer {
                Recognizer::DoubleTap(config) if member.node == target => Some((target, config)),
                Recognizer::DoubleTap(config)
                    if dt_waits.contains(&RecognizerRef {
                        node: member.node,
                        kind: GestureRecognizerKind::DoubleTap,
                    }) =>
                {
                    Some((member.node, config))
                }
                _ => None,
            });
        if let Some(pending) = self.arena.pending_tap.take() {
            let dt_matches = target == pending.node
                || config_and_dt
                    .is_some_and(|(dt_node, _)| pending.double_tap_node == Some(dt_node));
            if first_tap_ms == Some(pending.time_ms) && dt_matches && pending.matches(&event) {
                let dt_node = config_and_dt.map_or(target, |(n, _)| n);
                gestures.push(Gesture::DoubleTap(dt_node));
                return gestures;
            }
            if config_and_dt.is_some() {
                if pending.deadline_ms.is_some() {
                    gestures.extend(self.finish_tap(pending));
                }
            } else {
                self.arena.pending_tap = Some(pending);
            }
        }
        if let Some((dt_node, config)) = config_and_dt {
            let waits = dt_node != target
                || self
                    .get(target)
                    .is_some_and(|node| node.recognizers().tap || node.is_pointer());
            self.arena.pending_tap = Some(PendingTap {
                node: target,
                double_tap_node: (dt_node != target).then_some(dt_node),
                x: event.x,
                y: event.y,
                time_ms: event.time_ms,
                kind: event.kind,
                deadline_ms: waits.then_some(event.time_ms + config.window_ms),
                focus: self.focusable_of(target),
                window_ms: config.window_ms,
                slop: config.slop,
            });
            return gestures;
        }
        gestures.push(Gesture::Click(target));
        if let Some(id) = hit
            && let Some(link) = self.link_at(id, event.x, event.y)
        {
            gestures.push(Gesture::ActivateLink { id, link });
        }
        let next = self.focusable_of(target);
        gestures.extend(self.move_focus(next));
        gestures
    }

    fn outside_editor_at(&self, focused: NodeId, hit: Option<NodeId>, event: PointerEvent) -> bool {
        let scope = self.active_focus_scope().or(self.root);
        scope.is_some_and(|scope| self.point_hits_node(scope, event.x, event.y))
            && !self.point_hits_node(focused, event.x, event.y)
            && hit.is_none_or(|node| self.inside_scope(node))
    }

    fn link_at(&mut self, id: NodeId, x: f32, y: f32) -> Option<u32> {
        let links = std::sync::Arc::clone(&self.get(id)?.text()?.links);
        if links.is_empty() {
            return None;
        }
        let unit = self.caret_at(id, x, y).ok()?.unit;
        links
            .iter()
            .find(|link| unit >= link.start && unit < link.end)
            .map(|link| link.id)
    }

    pub(super) fn pointer_secondary(
        &mut self,
        route: &mut PointerRoute,
        event: PointerEvent,
    ) -> Vec<Gesture> {
        match event.phase {
            Phase::Down => {
                let target = self
                    .hit_root(event.x, event.y)
                    .and_then(|id| self.region_of(id));
                route.secondary = target.map(|target| SecondaryPress {
                    target,
                    origin_x: event.x,
                    origin_y: event.y,
                    cancelled: false,
                });
                Vec::new()
            }
            Phase::Move => {
                if let Some(press) = route.secondary.as_mut()
                    && !press.cancelled
                    && beyond(
                        press.origin_x,
                        press.origin_y,
                        event.x,
                        event.y,
                        drag_slop(event.kind),
                    )
                {
                    press.cancelled = true;
                }
                Vec::new()
            }
            Phase::Up => {
                let Some(press) = route.secondary.take() else {
                    return Vec::new();
                };
                if press.cancelled {
                    return Vec::new();
                }
                if self.point_hits_node(press.target, event.x, event.y) {
                    vec![Gesture::SecondaryClick(press.target)]
                } else {
                    Vec::new()
                }
            }
            Phase::Cancel | Phase::Wheel | Phase::Zoom => Vec::new(),
        }
    }

    pub(super) fn pointer_cancel(
        &mut self,
        route: &mut PointerRoute,
        pointer: PointerId,
    ) -> Vec<Gesture> {
        if let Some(drag) = route.drag.as_ref() {
            tracing::info!(
                target: "impasto::gesture",
                pointer = pointer.0,
                scroll = drag.scroll.map(NodeId::to_raw).unwrap_or(0),
                locked = drag.locked,
                "pointer cancel"
            );
        }
        route.secondary = None;
        route.first_tap_ms = None;
        self.unlock_pointer(pointer);
        let mut gestures = Vec::new();
        if let Some(target) = route.pressed.take() {
            gestures.push(Gesture::Release(target));
        }
        if route.drag.as_ref().is_some_and(|drag| drag.locked)
            && let Some(scroll) = route.drag.as_ref().and_then(|drag| drag.scroll)
        {
            gestures.push(Gesture::DragEnd(scroll, 0.0, 0.0));
            for sim in std::mem::take(&mut route.simultaneous_drags) {
                gestures.push(Gesture::DragEnd(sim, 0.0, 0.0));
            }
            self.arm_chained_overscroll_spring(scroll, 0.0, 0.0);
        } else {
            route.simultaneous_drags.clear();
        }
        route.swipe_candidates.clear();
        route.excluded.clear();
        route.drag = None;
        route.long_press = None;
        gestures
    }

    pub(super) fn unlock_pointer(&mut self, pointer: PointerId) {
        self.arena.scroll_locks.retain(|_, owner| *owner != pointer);
    }

    pub(super) fn pointer_wheel(&mut self, event: PointerEvent) -> Vec<Gesture> {
        let wheel = match event.scroll_phase {
            ScrollPhase::MayBegin => None,
            ScrollPhase::Began => {
                self.finish_wheel_scroll();
                self.drag_wheel(event)
            }
            ScrollPhase::Changed => self.drag_wheel(event),
            ScrollPhase::Ended => self.release_wheel(event),
            ScrollPhase::Cancelled => {
                if matches!(self.arena.wheel_scroll, WheelScroll::Dragging(_)) {
                    self.finish_wheel_scroll();
                }
                None
            }
            ScrollPhase::MomentumBegan | ScrollPhase::MomentumChanged => self.coast_wheel(event),
            ScrollPhase::MomentumEnded => {
                if matches!(self.arena.wheel_scroll, WheelScroll::Momentum { .. }) {
                    self.finish_wheel_scroll();
                }
                None
            }
            ScrollPhase::Discrete => {
                self.finish_wheel_scroll();
                self.step_wheel(event)
            }
        };
        wheel.into_iter().collect()
    }

    fn drag_wheel(&mut self, event: PointerEvent) -> Option<Gesture> {
        let id = match self.arena.wheel_scroll {
            WheelScroll::Idle => {
                let hit = self.hit_root(event.x, event.y)?;
                let id = self.scroll_for(hit, -event.dx, -event.dy, None, true)?;
                self.arena.wheel_scroll = WheelScroll::Dragging(id);
                self.arena.wheel_velocity = WheelVelocity::default();
                self.cancel_chained_scroll_motion(id);
                self.note_scroll_phase(id, MotionPhase::Dragging, 0.0, 0.0);
                id
            }
            WheelScroll::Dragging(id) => id,
            WheelScroll::Momentum { .. } => return None,
        };
        let (dx, dy) = self.axis_of(id).filter(event.dx, event.dy);
        self.arena.wheel_velocity.push(dx, dy, event.time_ms);
        if dx == 0.0 && dy == 0.0 {
            return None;
        }
        if self.has_pre_scroll_ancestor(id) {
            let _ = self.apply_chained_delta(id, dx, dy);
        } else {
            self.resolve_wheel_drag(id, dx, dy);
        }
        Some(Gesture::Wheel(id, dx, dy))
    }

    fn release_wheel(&mut self, event: PointerEvent) -> Option<Gesture> {
        let WheelScroll::Dragging(id) = self.arena.wheel_scroll else {
            return None;
        };
        // Some devices deliver the last contact delta with the release.
        let wheel = self.drag_wheel(event);
        self.arena.wheel_scroll = WheelScroll::Idle;
        if self.overscroll_target(id).is_some() {
            let (vx, vy) = self.arena.wheel_velocity.samples.velocity_at(event.time_ms);
            self.arm_chained_wheel_return(id, vx, vy);
        } else {
            self.arena.wheel_scroll = WheelScroll::Momentum {
                id,
                sample_ms: event.time_ms,
            };
        }
        self.sync_scroll_phase(id);
        wheel
    }

    fn coast_wheel(&mut self, event: PointerEvent) -> Option<Gesture> {
        let WheelScroll::Momentum { id, sample_ms } = self.arena.wheel_scroll else {
            return None;
        };
        if self
            .chained_scroll_targets(id)
            .into_iter()
            .any(|target| self.has_overscroll_motion(target))
        {
            self.finish_wheel_scroll();
            return None;
        }
        if self.has_pre_scroll_ancestor(id) {
            let (dx, dy) = self.axis_of(id).filter(event.dx, event.dy);
            let dt = crate::cast::f32_from_f64((event.time_ms - sample_ms).max(1.0));
            let (vx, vy) = (dx / dt, dy / dt);
            let _ = self.apply_chained_delta(id, dx, dy);
            self.arena.wheel_scroll = WheelScroll::Momentum {
                id,
                sample_ms: event.time_ms,
            };
            if self.overscroll_target(id).is_some() {
                self.arena.wheel_scroll = WheelScroll::Idle;
                self.arm_chained_wheel_return(id, vx, vy);
            } else {
                self.note_scroll_phase(id, MotionPhase::Coasting, vx, vy);
            }
            return (dx != 0.0 || dy != 0.0).then_some(Gesture::Wheel(id, dx, dy));
        }
        let (x, y) = self.scroll_offset(id).ok()?;
        let (max_x, max_y) = self.scroll_limits(id);
        let (dx, dy) = self.axis_of(id).filter(event.dx, event.dy);
        let dx = if max_x > 0.5 { dx } else { 0.0 };
        let dy = if max_y > 0.5 { dy } else { 0.0 };
        self.arena.wheel_scroll = WheelScroll::Momentum {
            id,
            sample_ms: event.time_ms,
        };
        if dx == 0.0 && dy == 0.0 {
            return None;
        }
        let (next_x, next_y) = (x + dx, y + dy);
        let (nx, ny) = super::layout::rubber_band(next_x, next_y, max_x, max_y);
        let _ = self.resolve_scroll(id, nx, ny);

        // AppKit timestamps measure incoming deltas even when several arrive in
        // one UI frame. Bound very short intervals from coalesced samples.
        let dt = crate::cast::f32_from_f64((event.time_ms - sample_ms).max(1.0));
        let (vx, vy) = (dx / dt, dy / dt);
        if nx != next_x || ny != next_y {
            if nx != next_x {
                self.bounce_wheel(id, AnimProp::ScrollX, vx);
            }
            if ny != next_y {
                self.bounce_wheel(id, AnimProp::ScrollY, vy);
            }
            self.arena.wheel_scroll = WheelScroll::Idle;
            self.sync_scroll_phase(id);
        } else {
            self.note_scroll_phase(id, MotionPhase::Coasting, vx, vy);
        }
        Some(Gesture::Wheel(id, dx, dy))
    }

    fn finish_wheel_scroll(&mut self) {
        if let Some(id) = std::mem::take(&mut self.arena.wheel_scroll).target() {
            self.arm_chained_wheel_return(id, 0.0, 0.0);
        }
    }

    fn step_wheel(&mut self, event: PointerEvent) -> Option<Gesture> {
        let hit = self.hit_root(event.x, event.y)?;
        let id = self.scroll_for(hit, -event.dx, -event.dy, None, false)?;
        let (dx, dy) = self.axis_of(id).filter(event.dx, event.dy);
        let (x, y) = self.scroll_offset(id).ok()?;
        if self.has_pre_scroll_ancestor(id) {
            let _ = self.apply_chained_delta(id, dx, dy);
        } else {
            let (max_x, max_y) = self.scroll_limits(id);
            let (nx, ny) = super::layout::rubber_band(x + dx, y + dy, max_x, max_y);
            let _ = self.resolve_scroll(id, nx, ny);
        }
        self.merge_wheel(id, dx, dy);
        Some(Gesture::Wheel(id, dx, dy))
    }

    /// A programmatic write during a drag continues from the requested position.
    pub(super) fn rebase_drag_desired(&mut self, id: NodeId, x: f32, y: f32) {
        let now = self.clock_ms;
        for route in self.arena.routes.values_mut() {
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
        self.arena.pending.extend(gestures);
    }

    fn cancel_routes_in(&mut self, root: NodeId) -> Vec<Gesture> {
        let mut gestures = Vec::new();
        if let Some(first) = self
            .arena
            .hover_path
            .entries()
            .iter()
            .position(|entry| entry.id == root)
        {
            self.truncate_hover(first, &mut gestures);
        }
        if self
            .arena
            .wheel_scroll
            .target()
            .is_some_and(|id| self.contains(root, id))
        {
            self.finish_wheel_scroll();
        }
        if self
            .arena
            .pending_tap
            .as_ref()
            .is_some_and(|tap| self.contains(root, tap.node))
        {
            self.arena.pending_tap = None;
        }

        let mut captures = std::mem::take(&mut self.arena.captures);
        captures.retain(|_, id| !self.contains(root, *id));
        self.arena.captures = captures;
        let mut routes = std::mem::take(&mut self.arena.routes);
        let mut released = Vec::new();
        routes.retain(|&pointer, route| {
            route
                .contenders
                .retain(|member| !self.contains(root, member.node));
            let drag_target = route
                .drag
                .as_ref()
                .and_then(|drag| drag.scroll.or(drag.hit));
            let drop_drag = drag_target.is_some_and(|id| self.contains(root, id));
            if let Some(pressed) = route.pressed
                && (drop_drag || self.contains(root, pressed))
            {
                route.pressed = None;
                route.first_tap_ms = None;
                released.push(pressed);
                gestures.push(Gesture::Release(pressed));
            }
            if route
                .secondary
                .as_ref()
                .is_some_and(|press| self.contains(root, press.target))
            {
                route.secondary = None;
            }
            if drop_drag
                || route
                    .long_press
                    .as_ref()
                    .is_some_and(|watch| self.contains(root, watch.target))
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
                    self.arena.pointer = Some(sample);
                    gestures.push(Gesture::DragEnd(scroll, 0.0, 0.0));
                    for sim in sims {
                        gestures.push(Gesture::DragEnd(sim, 0.0, 0.0));
                    }
                    self.sync_scroll_phase(scroll);
                }
            } else if let Some(drag) = route.drag.as_mut()
                && drag.hit.is_some_and(|hit| self.contains(root, hit))
            {
                drag.hit = None;
            }
            !route.is_empty()
        });
        self.arena.routes = routes;
        for id in released {
            self.refresh_active_chain(id);
        }
        gestures
    }

    fn refresh_active_chain(&mut self, id: NodeId) {
        let mut current = Some(id);
        while let Some(node) = current {
            let active = self.arena.routes.values().any(|route| {
                route
                    .pressed
                    .is_some_and(|pressed| self.contains(node, pressed))
            });
            self.set_state_bit(node, NodeState::ACTIVE, active);
            current = self.get(node).and_then(|n| n.parent);
        }
    }

    fn truncate_hover(&mut self, keep: usize, gestures: &mut Vec<Gesture>) {
        while self.arena.hover_path.entries().len() > keep {
            if let Some(id) = self.arena.hover_path.leaf() {
                self.set_state_bit(id, NodeState::HOVERED, false);
                gestures.push(Gesture::Leave(id));
            }
            self.arena.hover_path.pop();
        }
    }

    pub fn set_pointer_capture(&mut self, id: NodeId, pointer: PointerId) -> Result<(), Error> {
        self.node(id)?;
        self.arena.captures.insert(pointer, id);
        Ok(())
    }

    pub fn release_pointer_capture(&mut self, id: NodeId, pointer: PointerId) {
        if self.arena.captures.get(&pointer) == Some(&id) {
            self.arena.captures.remove(&pointer);
        }
    }

    #[cfg(feature = "js")]
    pub(crate) fn pressed_target(&self, pointer: PointerId) -> Option<NodeId> {
        self.arena
            .routes
            .get(&pointer)
            .and_then(|route| route.pressed)
    }

    pub fn pointer_capture(&self, pointer: PointerId) -> Option<NodeId> {
        self.arena.captures.get(&pointer).copied()
    }

    #[cfg(feature = "js")]
    pub(crate) fn pointer_locked(&self, pointer: PointerId) -> bool {
        self.pointer_capture(pointer).is_some()
            || self
                .arena
                .routes
                .get(&pointer)
                .and_then(|route| route.drag.as_ref())
                .is_some_and(|drag| drag.locked)
    }

    pub fn clear_hover(&mut self) -> Vec<Gesture> {
        self.cursor_pointer = None;
        let mut gestures = Vec::new();
        self.truncate_hover(0, &mut gestures);
        gestures
    }

    pub fn cancel_all_pointers(&mut self) -> Vec<Gesture> {
        self.arena.captures.clear();
        self.cursor_pointer = None;
        let mut gestures = self.drain_pending();
        self.truncate_hover(0, &mut gestures);
        self.finish_wheel_scroll();
        self.arena.pending_tap = None;
        self.arena.touches.clear();
        for (target, session) in std::mem::take(&mut self.arena.active_rotations) {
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
        for (pointer, mut route) in std::mem::take(&mut self.arena.routes) {
            if let Some(drag) = route.drag.as_ref() {
                let mut sample = PointerEvent::new(Phase::Cancel, drag.last_x, drag.last_y, 0.0);
                sample.pointer = pointer;
                sample.kind = drag.last_kind;
                sample.buttons = crate::input::Buttons::empty();
                self.arena.pointer = Some(sample);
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
        let mut path = std::mem::take(&mut self.cursor_hit);
        self.hit_path(x, y, &mut path);
        self.arena.hit_dirty = false;
        let common = self
            .arena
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
        self.cursor_hit = std::mem::replace(&mut self.arena.hover_path, path);
        gestures
    }

    pub fn hover_needs_refresh(&self) -> bool {
        self.cursor_pointer.is_some() && self.arena.hit_dirty
    }

    pub fn refresh_hover(&mut self) -> Vec<Gesture> {
        let Some((x, y)) = self.cursor_pointer else {
            return Vec::new();
        };
        if !self.laid_out {
            return Vec::new();
        }
        let gestures = self.update_hover(x, y);
        self.finish_pointer(gestures)
    }

    pub(super) fn drain_pending(&mut self) -> Vec<Gesture> {
        std::mem::take(&mut self.arena.pending)
    }

    pub(super) fn move_focus(&mut self, next: Option<NodeId>) -> Vec<Gesture> {
        if next.is_some_and(|id| !self.inside_scope(id)) {
            return Vec::new();
        }
        let visible = self.arena.keyboard_modality
            || next.is_some_and(|id| {
                self.get(id)
                    .and_then(|node| node.text())
                    .is_some_and(|text| text.editor.is_some())
            });
        if let Some(id) = next {
            self.set_state_bit(id, NodeState::FOCUS_VISIBLE, visible);
        }
        if self.focused == next {
            return Vec::new();
        }
        let mut gestures = Vec::new();
        if let Some(old) = self.focused.take() {
            self.set_state_bit(old, NodeState::FOCUSED, false);
            self.set_state_bit(old, NodeState::FOCUS_VISIBLE, false);
            let mut current = Some(old);
            while let Some(node) = current {
                if next.is_some_and(|id| self.contains(node, id)) {
                    break;
                }
                self.set_state_bit(node, NodeState::FOCUS_WITHIN, false);
                current = self.get(node).and_then(|n| n.parent);
            }
            self.mark_semantics_text(old);
            gestures.push(Gesture::Blur(old));
        }
        if let Some(id) = next {
            self.focused = Some(id);
            if let Some(group) = self
                .focus_group_of(id)
                .and_then(|group| self.focus_groups.get_mut(&group))
            {
                group.last = Some(id);
            }
            self.set_state_bit(id, NodeState::FOCUSED, true);
            let mut current = Some(id);
            while let Some(node) = current {
                if self
                    .get(node)
                    .is_some_and(|n| n.state.contains(NodeState::FOCUS_WITHIN))
                {
                    break;
                }
                self.set_state_bit(node, NodeState::FOCUS_WITHIN, true);
                current = self.get(node).and_then(|n| n.parent);
            }
            self.mark_semantics_text(id);
            gestures.push(Gesture::Focus(id));
        }
        gestures
    }

    /// Scene point of the event [`Tree::pointer`] is handling.
    pub fn pointer_position(&self) -> (f32, f32) {
        self.pointer_sample()
            .map_or((0.0, 0.0), |sample| (sample.x, sample.y))
    }

    /// Physical pointer associated with the active gesture, or the latest input sample.
    pub fn pointer_sample(&self) -> Option<PointerEvent> {
        #[cfg(feature = "js")]
        if self.arena.dispatch_pointer.is_some() {
            return self.arena.dispatch_pointer;
        }
        self.arena.pointer
    }

    #[cfg(feature = "js")]
    pub(crate) fn set_dispatch_pointer(
        &mut self,
        sample: Option<PointerEvent>,
    ) -> Option<PointerEvent> {
        std::mem::replace(&mut self.arena.dispatch_pointer, sample)
    }

    /// Restricts focus to `id` and its descendants. A focus outside the new
    /// scope is cleared.
    pub fn push_focus_scope(&mut self, id: NodeId) -> Result<Vec<Gesture>, Error> {
        self.node(id)?;
        self.scopes.push(id);
        if self
            .focused
            .is_some_and(|focused| !self.inside_scope(focused))
        {
            Ok(self.move_focus(None))
        } else {
            Ok(Vec::new())
        }
    }

    /// Drops the innermost scope. An empty stack stays empty.
    pub fn pop_focus_scope(&mut self) -> bool {
        self.scopes.pop().is_some()
    }

    /// Removes this scope and reports whether it was the active scope.
    pub fn remove_focus_scope(&mut self, id: NodeId) -> bool {
        let Some(index) = self.scopes.iter().rposition(|scope| *scope == id) else {
            return false;
        };
        let was_active = index + 1 == self.scopes.len();
        self.scopes.remove(index);
        was_active
    }

    pub fn active_focus_scope(&self) -> Option<NodeId> {
        self.scopes.last().copied()
    }

    pub fn set_focus_group(
        &mut self,
        id: NodeId,
        spec: Option<(FocusOrientation, bool)>,
    ) -> Result<(), Error> {
        self.node(id)?;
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
        Ok(())
    }

    fn focus_group_of(&self, id: NodeId) -> Option<NodeId> {
        if self.focus_groups.is_empty() {
            return None;
        }
        let mut parent = self.get(id)?.parent;
        while let Some(id) = parent {
            if !self.inside_scope(id) {
                return None;
            }
            if self.focus_groups.contains_key(&id) {
                return Some(id);
            }
            parent = self.get(id)?.parent;
        }
        None
    }

    pub fn focus_group_key(&mut self, key: crate::session::Key) -> Option<Vec<Gesture>> {
        use crate::session::Key;
        let focused = self.focused?;
        let id = self.focus_group_of(focused)?;
        let group = self.focus_groups.get(&id)?;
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
        self.arena.keyboard_modality = true;
        Some(self.move_focus(Some(nodes[next])))
    }

    /// Moves focus by tree order or by geometry, inside the active scope.
    pub fn focus_step(&mut self, direction: FocusDirection) -> Vec<Gesture> {
        self.arena.keyboard_modality = true;
        let Some(root) = self.scopes.last().copied().or(self.root) else {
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
        let mut current_stop = self.focused;
        if tabbing && !self.focus_groups.is_empty() {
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
                        || (!selected(stops[index]) && self.focus_groups[&id].last == Some(node))
                    {
                        stops[index] = node;
                    }
                } else {
                    stops.push(node);
                }
            }
            if let Some(group) = self.focused.and_then(|id| self.focus_group_of(id))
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
        if !self.inside_scope(id) {
            return;
        }
        let Some(node) = self.get(id) else {
            return;
        };
        if node.layout_flags.intersects(
            super::node::LayoutFlags::HIDDEN
                | super::node::LayoutFlags::INLINE_HIDDEN
                | super::node::LayoutFlags::LIST_SPARE,
        ) || node
            .paint_flags
            .contains(super::node::PaintFlags::CULL_PAINT)
        {
            return;
        }
        if !node.state.contains(NodeState::DISABLED)
            && node.is_focusable()
            && node.w > 0.0
            && node.h > 0.0
        {
            out.push(id);
        }
        if node.paint_flags.contains(super::node::PaintFlags::CLIP)
            && (node.w == 0.0 || node.h == 0.0)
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
        let origin = self.rect(current).ok()?;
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
            .filter_map(|id| Some((id, self.rect(id).ok()?)))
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
    pub(super) fn conceal(&mut self, id: NodeId) -> Vec<Gesture> {
        let mut gestures = self.blur_contained(id);
        gestures.extend(self.cancel_routes_in(id));
        gestures
    }

    pub(super) fn blur_contained(&mut self, root: NodeId) -> Vec<Gesture> {
        let Some(focused) = self.focused else {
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

#[cfg(feature = "js")]
impl Tree {
    pub(crate) fn interaction_targets(&self) -> super::ops::InteractionTargets {
        let mut targets = super::ops::InteractionTargets::default();
        targets.focus = self.focused;
        for id in self
            .arena
            .hover_path
            .entries()
            .iter()
            .map(|entry| entry.id)
            .chain(self.arena.routes.values().flat_map(|route| {
                [
                    route.pressed,
                    route
                        .drag
                        .as_ref()
                        .and_then(|drag| drag.scroll.or(drag.hit)),
                ]
                .into_iter()
                .flatten()
            }))
        {
            targets.push(id);
        }
        targets
    }
}
