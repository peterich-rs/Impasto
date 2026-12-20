use super::{
    ArenaMember, DragState, Error, Gesture, GestureRecognizerKind, GestureRelation, HashMap, Kind,
    LongPressWatch, NodeId, NodeState, PendingTap, Phase, PointerEvent, PointerId, PointerRoute,
    Recognizer, RecognizerRef, SecondaryPress, SwipeConfig, SwipeDirection, Tree, VelocityRing,
    beyond, claim_long_press, drag_slop,
};

impl Tree {
    /// Primary press only. Callers keep other buttons out of this path.
    pub(in crate::tree) fn pointer_down(
        &mut self,
        route: &mut PointerRoute,
        event: PointerEvent,
    ) -> Vec<Gesture> {
        let mut prior = if route.is_empty() {
            Vec::new()
        } else {
            self.pointer_cancel(route, event.pointer)
        };
        route.drag = None;
        route.pressed = None;
        route.long_press = None;
        route.first_tap_ms = None;
        route.simultaneous_drags.clear();
        route.swipe_candidates.clear();
        route.excluded.clear();
        let hit = self.hit_ctx().hit_root(event.x, event.y);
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
            if node.pointer_events() != super::super::PointerEvents::BoxNone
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
            if let Some(swipe) = set.swipe.or_else(|| {
                node.has_listener(
                    crate::input::EventKind::Swipe,
                    crate::input::EventPhase::Bubble,
                )
                .then(SwipeConfig::default)
            }) {
                route.swipe_candidates.push((id, swipe));
            }
            if node.is_scroll() {
                scroll.get_or_insert(id);
                enter(Recognizer::Scroll);
            }
            ancestor = node.parent();
        }
        let pressed = route
            .contenders
            .iter()
            .find_map(|member| matches!(member.recognizer, Recognizer::Tap).then_some(member.node));
        let mut early = self.check_second_tap(route, &event, pressed);
        route.pressed = pressed;
        route.outside_editor = self.interaction.focused.filter(|&focused| {
            self.interaction.blur_on_outside_tap
                && pressed.is_none()
                && self.interaction.pointers.captures.is_empty()
                && self.interaction.pointers.routes.is_empty()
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
        if prior.is_empty() {
            early
        } else {
            prior.extend(early);
            prior
        }
    }

    fn check_second_tap(
        &mut self,
        route: &mut PointerRoute,
        event: &PointerEvent,
        target: Option<NodeId>,
    ) -> Vec<Gesture> {
        let Some(pending) = self.interaction.pointers.pending_tap.take() else {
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
            self.interaction.pointers.pending_tap = Some(pending);
            return Vec::new();
        }
        if pending.deadline_ms.is_some() {
            return self.finish_tap(pending);
        }
        Vec::new()
    }

    /// Click scheduled by a tap that was waiting for a double tap, and a still-finger long press.
    pub(super) fn tick_long_press(&mut self, now_ms: f64) -> Vec<Gesture> {
        let gestures: Vec<_> = self
            .interaction
            .pointers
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

    pub(super) fn check_long_press_position(&self, route: &mut PointerRoute, event: PointerEvent) {
        if let Some(watch) = route.long_press.as_mut()
            && !watch.fired
            && !watch.cancelled
            && (watch.past_slop(event.x, event.y, event.kind)
                || !self
                    .hit_ctx()
                    .point_hits_node(watch.target, event.x, event.y))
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
        for (&existing_scope, list) in &self.interaction.pointers.relations {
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
            self.interaction.pointers.relations.remove(&scope);
        } else {
            self.interaction.pointers.relations.insert(scope, relations);
        }
        Ok(())
    }

    pub(super) fn has_simultaneous(&self, a: RecognizerRef, b: RecognizerRef) -> bool {
        if a == b {
            return false;
        }
        self.interaction
            .pointers
            .relations
            .values()
            .flatten()
            .any(|rel| {
                matches!(
                    *rel,
                    GestureRelation::Simultaneous(x, y) if (x == a && y == b) || (x == b && y == a)
                )
            })
    }

    pub(super) fn has_exclusive(&self, a: RecognizerRef, b: RecognizerRef) -> bool {
        if a == b {
            return false;
        }
        self.interaction
            .pointers
            .relations
            .values()
            .flatten()
            .any(|rel| {
                matches!(
                    *rel,
                    GestureRelation::Exclusive(x, y) if (x == a && y == b) || (x == b && y == a)
                )
            })
    }

    pub(super) fn require_failure_targets(&self, dependent: RecognizerRef) -> Vec<RecognizerRef> {
        self.interaction
            .pointers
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

    pub(super) fn detect_swipe(
        &self,
        route: &PointerRoute,
        event: PointerEvent,
    ) -> Option<Gesture> {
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

    pub(in crate::tree) fn pointer_up(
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
                if self.get(id).is_some_and(|node| node.kind() == Kind::Scroll) {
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
            self.interaction.blur_on_outside_tap
                && self.interaction.focused == Some(focused)
                && !self
                    .interaction
                    .pointers
                    .captures
                    .contains_key(&event.pointer)
                && self.interaction.pointers.routes.is_empty()
                && self.hit_ctx().hit_root(event.x, event.y) == hit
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
        let inside = self.hit_ctx().point_hits_node(target, event.x, event.y);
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
        if let Some(pending) = self.interaction.pointers.pending_tap.take() {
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
                self.interaction.pointers.pending_tap = Some(pending);
            }
        }
        if let Some((dt_node, config)) = config_and_dt {
            let waits = dt_node != target
                || self
                    .get(target)
                    .is_some_and(|node| node.recognizers().tap || node.is_pointer());
            self.interaction.pointers.pending_tap = Some(PendingTap {
                node: target,
                double_tap_node: (dt_node != target).then_some(dt_node),
                x: event.x,
                y: event.y,
                time_ms: event.time_ms,
                kind: event.kind,
                deadline_ms: waits.then_some(event.time_ms + config.window_ms),
                focus: self.hit_ctx().focusable_of(target),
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
        let next = self.hit_ctx().focusable_of(target);
        gestures.extend(self.move_focus(next));
        gestures
    }

    pub(super) fn outside_editor_at(
        &self,
        focused: NodeId,
        hit: Option<NodeId>,
        event: PointerEvent,
    ) -> bool {
        let scope = self.active_focus_scope().or(self.store.root);
        scope.is_some_and(|scope| self.hit_ctx().point_hits_node(scope, event.x, event.y))
            && !self.hit_ctx().point_hits_node(focused, event.x, event.y)
            && hit.is_none_or(|node| self.hit_ctx().inside_scope(node))
    }

    pub(super) fn link_at(&mut self, id: NodeId, x: f32, y: f32) -> Option<u32> {
        let links = std::sync::Arc::clone(&self.get(id)?.text()?.links);
        if links.is_empty() {
            return None;
        }
        let unit = self.caret_at(id, x, y).ok()?.unit;
        links
            .iter()
            .find(|link| {
                let (start, end) = self.display_utf16_range(id, link.start, link.end);
                unit >= start && unit < end
            })
            .map(|link| link.id)
    }

    pub(in crate::tree) fn pointer_secondary(
        &mut self,
        route: &mut PointerRoute,
        event: PointerEvent,
    ) -> Vec<Gesture> {
        match event.phase {
            Phase::Down => {
                let target = self
                    .hit_ctx()
                    .hit_root(event.x, event.y)
                    .and_then(|id| self.hit_ctx().region_of(id));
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
                if self
                    .hit_ctx()
                    .point_hits_node(press.target, event.x, event.y)
                {
                    vec![Gesture::SecondaryClick(press.target)]
                } else {
                    Vec::new()
                }
            }
            Phase::Cancel | Phase::Wheel | Phase::Zoom => Vec::new(),
        }
    }

    pub(in crate::tree) fn pointer_cancel(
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
}
