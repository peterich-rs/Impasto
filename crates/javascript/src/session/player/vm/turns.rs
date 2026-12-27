//! UI callback turns and animation frames.
use super::bindings::EventRoute;
use super::dom::node::{self, HandlerId};
use super::js::{self, Coerced, FromJs};
use super::routed_event::LiveRoutedEvent;
use super::*;
use impasto::ui::input::EventKind;

fn number<'js>(ctx: &Ctx<'js>, number: impl Into<f64>) -> Value<'js> {
    Value::new_float(ctx.clone(), number.into())
}

impl Host {
    pub(in crate::session::player) fn raw_pointer(
        &self,
        event: impasto::ui::input::PointerEvent,
    ) -> Result<bool, String> {
        use impasto::ui::input::Phase;
        self.check_exhausted()?;
        self.commit_pending().map_err(|e| e.to_string())?;
        let kind = match event.phase {
            Phase::Down => EventKind::PointerDown,
            Phase::Move => EventKind::PointerMove,
            Phase::Up => EventKind::PointerUp,
            Phase::Cancel => EventKind::PointerCancel,
            Phase::Wheel => EventKind::Wheel,
            _ => return Ok(false),
        };
        if event.phase == Phase::Down
            && dom::top_overlay_event(self, "onPressOutside", Some(event))?
        {
            return Ok(true);
        }
        if self.events.borrow().routed_counts[kind.as_index()] == 0 {
            return Ok(false);
        }
        let tree = self.inner().tree.borrow();
        let target = (event.phase != Phase::Wheel)
            .then(|| tree.pointer_capture(event.pointer))
            .flatten()
            .or_else(|| {
                (event.phase == Phase::Cancel)
                    .then(|| tree.pressed_target(event.pointer))
                    .flatten()
            })
            .or_else(|| {
                let mut path = impasto::ui::input::HitPath::default();
                tree.hit_path(event.x, event.y, &mut path);
                path.leaf()
            });
        drop(tree);
        if let Some(id) = target {
            return self.route_event(
                id,
                kind,
                Some(event),
                None,
                [event.dx.into(), event.dy.into()],
            );
        }
        Ok(false)
    }

    pub(in crate::session::player) fn route_event(
        &self,
        target: impasto::ui::tree::NodeId,
        kind: EventKind,
        pointer: Option<impasto::ui::input::PointerEvent>,
        key: Option<&str>,
        delta: [f64; 2],
    ) -> Result<bool, String> {
        self.check_exhausted()?;
        self.commit_pending().map_err(|e| e.to_string())?;
        if self.events.borrow().routed_counts[kind.as_index()] == 0 {
            return Ok(false);
        }
        let direct = matches!(
            kind,
            EventKind::DragBegin
                | EventKind::DragBy
                | EventKind::DragEnd
                | EventKind::Hover
                | EventKind::Leave
                | EventKind::LongPress
                | EventKind::DoubleTap
        );
        let _budget = self.budget(kind.name(), target.to_raw());
        self.with_turn(|ctx| {
            let (capture, bubble) = {
                let tree = self.inner().tree.borrow();
                let mut capture = Vec::new();
                let mut bubble = Vec::new();
                let mut current = Some(target);
                while let Some(id) = current {
                    let mut local = None;
                    let phases = [
                        (Some(EventRoute::capture(kind)), true),
                        (Some(EventRoute::bubble(kind)), false),
                        (bindings::pointer_alias(kind), false),
                    ];
                    for (route, capturing) in phases {
                        let Some(callback) = route.and_then(|route| {
                            node::handler(self, &ctx, id, HandlerId::Route(route))
                        }) else {
                            continue;
                        };
                        let coords = *local.get_or_insert_with(|| {
                            pointer
                                .and_then(|p| tree.pointer_local(id, p.x, p.y))
                                .unwrap_or_default()
                        });
                        let route = if capturing { &mut capture } else { &mut bubble };
                        route.push((id, coords, callback));
                    }
                    current = if direct {
                        None
                    } else {
                        tree.parent(id).ok().flatten()
                    };
                }
                (capture, bubble)
            };
            if capture.is_empty() && bubble.is_empty() {
                return Ok(false);
            }
            let run = || -> js::Result<bool> {
                let (event, event_handle) =
                    LiveRoutedEvent::instantiate(&ctx, target.to_raw(), pointer, key)?;
                for (id, (x, y), callback) in capture.into_iter().rev().chain(bubble) {
                    event_handle.set_current(&ctx, id.to_raw(), x, y)?;
                    let mut args = match kind {
                        EventKind::DragBy | EventKind::DragEnd | EventKind::Wheel => {
                            vec![number(&ctx, delta[0]), number(&ctx, delta[1])]
                        }
                        EventKind::KeyUp => vec![key.unwrap_or_default().into_js(&ctx)?],
                        _ => vec![],
                    };
                    args.push(event.clone());
                    self.call_node_listener(&ctx, &callback, args)?;
                    if event_handle.is_stopped(&ctx)? {
                        break;
                    }
                }
                event_handle.is_prevented(&ctx)
            };
            match run() {
                Ok(prevented) => Ok(prevented),
                Err(e) => self
                    .listener_result(&ctx, Err(e), "listener")
                    .map(|()| false),
            }
        })
    }

    pub(in crate::session::player) fn observes_frame(&self) -> bool {
        self.nav.borrow().hooks.contains_key("frame")
    }

    pub(in crate::session::player) fn focus_changed(&self) -> Result<(), String> {
        self.check_exhausted()?;
        let _budget = self.budget("focusChange", 0);
        self.with_turn(|ctx| self.finish(&ctx, "focus", protocol::update_ime(self, &ctx)))
    }

    pub(in crate::session::player) fn observes_scroll(&self, id: u64) -> bool {
        bindings::has_route(self, id, EventRoute::bubble(EventKind::Scroll))
            || bindings::has_route(self, id, EventRoute::bubble(EventKind::ScrollOffset))
    }

    pub(in crate::session::player) fn dispatch_scroll_phase(
        &self,
        id: u64,
        phase: impasto::ui::motion::ScrollPhase,
        vx: f32,
        vy: f32,
    ) -> Result<(), String> {
        self.check_exhausted()?;
        let node_id = impasto::ui::NodeId::from_raw(id);
        let has_route = bindings::has_route(self, id, EventRoute::bubble(EventKind::ScrollPhase));
        let has_controller = self.dom.scroll_controllers.borrow().contains(&node_id);
        if !has_route && !has_controller {
            return Ok(());
        }
        let _budget = self.budget("scrollPhase", id);
        self.with_turn(|ctx| {
            let route_cb = has_route
                .then(|| {
                    node::handler(
                        self,
                        &ctx,
                        node_id,
                        HandlerId::Route(EventRoute::bubble(EventKind::ScrollPhase)),
                    )
                })
                .flatten();
            let (controller_handle, controller_cbs) = if has_controller {
                drivers::snapshot_phase_listeners(self, &ctx, node_id)
            } else {
                (None, Vec::new())
            };
            if route_cb.is_none() && controller_cbs.is_empty() {
                return Ok(());
            }
            let phase_name = phase.name();
            let vx_per_sec = f64::from(vx) * 1000.0;
            let vy_per_sec = f64::from(vy) * 1000.0;
            fn make_args<'js>(
                ctx: &Ctx<'js>,
                phase_name: &str,
                vx_per_sec: f64,
                vy_per_sec: f64,
            ) -> js::Result<Vec<Value<'js>>> {
                let info = Object::new(ctx.clone())?;
                info.set("vx", vx_per_sec)?;
                info.set("vy", vy_per_sec)?;
                Ok(vec![phase_name.into_js(ctx)?, info.into_value()])
            }
            let mut first_err: Option<String> = None;
            if let Some(callback) = route_cb {
                let res = make_args(&ctx, phase_name, vx_per_sec, vy_per_sec)
                    .and_then(|args| self.call_node_listener(&ctx, &callback, args));
                if let Err(err) = self.listener_result(&ctx, res, "scroll phase") {
                    first_err.get_or_insert(err);
                }
            }
            for (listener_id, callback) in controller_cbs {
                if let Some(ctrl) = controller_handle.as_ref()
                    && !drivers::has_phase_listener(&ctx, ctrl, listener_id)
                {
                    continue;
                }
                let res = make_args(&ctx, phase_name, vx_per_sec, vy_per_sec)
                    .and_then(|args| self.call_node_listener(&ctx, &callback, args));
                if let Err(err) = self.listener_result(&ctx, res, "scroll phase") {
                    first_err.get_or_insert(err);
                }
            }
            match first_err {
                Some(err) => Err(err),
                None => Ok(()),
            }
        })
    }

    pub(in crate::session::player) fn dispatch(
        &self,
        id: u64,
        kind: EventKind,
        a: f64,
        b: f64,
    ) -> Result<(), String> {
        self.check_exhausted()?;
        if matches!(
            kind,
            EventKind::DragBegin
                | EventKind::DragBy
                | EventKind::DragEnd
                | EventKind::LongPress
                | EventKind::DoubleTap
        ) {
            let sample = self.inner().tree.borrow().pointer_sample();
            return self
                .route_event(
                    impasto::ui::NodeId::from_raw(id),
                    kind,
                    sample,
                    None,
                    [a, b],
                )
                .map(|_| ());
        }
        if matches!(
            kind,
            EventKind::Click
                | EventKind::Hover
                | EventKind::Leave
                | EventKind::Wheel
                | EventKind::SecondaryClick
        ) {
            return self
                .route_event(
                    impasto::ui::tree::NodeId::from_raw(id),
                    kind,
                    self.inner().last_pointer.get(),
                    None,
                    [a, b],
                )
                .map(|_| ());
        }
        if kind == EventKind::Scroll {
            self.dispatch(id, EventKind::ScrollOffset, a, b)?;
        }
        let _budget = self.budget(kind.name(), id);
        self.with_turn(|ctx| {
            let Some(callback) = node::handler(
                self,
                &ctx,
                impasto::ui::NodeId::from_raw(id),
                HandlerId::Route(EventRoute::bubble(kind)),
            ) else {
                return Ok(());
            };
            let args = match kind {
                EventKind::Scroll | EventKind::ScrollOffset => {
                    vec![number(&ctx, a), number(&ctx, b)]
                }
                EventKind::Link | EventKind::Zoom => vec![number(&ctx, a)],
                _ => vec![],
            };
            self.listener_result(
                &ctx,
                self.call_node_listener(&ctx, &callback, args),
                "listener",
            )
        })
    }

    pub(in crate::session::player) fn dispatch_zoom(
        &self,
        id: u64,
        scale: f32,
        x: f32,
        y: f32,
    ) -> Result<(), String> {
        let _budget = self.budget("zoom", id);
        self.with_turn(|ctx| {
            let Some(callback) = node::handler(
                self,
                &ctx,
                impasto::ui::NodeId::from_raw(id),
                HandlerId::Route(EventRoute::bubble(EventKind::Zoom)),
            ) else {
                return Ok(());
            };
            let args = [scale, x, y].map(|value| number(&ctx, value)).to_vec();
            self.listener_result(
                &ctx,
                self.call_node_listener(&ctx, &callback, args),
                "listener",
            )
        })
    }

    pub(in crate::session::player) fn dispatch_swipe(
        &self,
        id: u64,
        direction: impasto::ui::input::SwipeDirection,
        vx: f32,
        vy: f32,
        pointer: impasto::ui::input::PointerEvent,
    ) -> Result<(), String> {
        let _budget = self.budget("swipe", id);
        let (local_x, local_y) = self
            .inner()
            .tree
            .borrow()
            .pointer_local(impasto::ui::NodeId::from_raw(id), pointer.x, pointer.y)
            .unwrap_or_default();
        self.with_turn(|ctx| {
            let Some(callback) = node::handler(
                self,
                &ctx,
                impasto::ui::NodeId::from_raw(id),
                HandlerId::Route(EventRoute::bubble(EventKind::Swipe)),
            ) else {
                return Ok(());
            };
            let run = || -> js::Result<Value<'_>> {
                let event = Object::new(ctx.clone())?;
                event.set("target", id as f64)?;
                event.set("currentTarget", id as f64)?;
                event.set("pointerId", pointer.pointer.0 as f64)?;
                event.set(
                    "pointerType",
                    match pointer.kind {
                        impasto::ui::input::PointerKind::Mouse => "mouse",
                        impasto::ui::input::PointerKind::Touch => "touch",
                        impasto::ui::input::PointerKind::Pen => "pen",
                        impasto::ui::input::PointerKind::Trackpad => "trackpad",
                    },
                )?;
                event.set("sceneX", pointer.x)?;
                event.set("sceneY", pointer.y)?;
                event.set("localX", local_x)?;
                event.set("localY", local_y)?;
                event.set("direction", direction.name())?;
                event.set("vx", vx)?;
                event.set("vy", vy)?;
                event.set(
                    "cancelled",
                    pointer.phase == impasto::ui::input::Phase::Cancel,
                )?;
                self.call_node_listener(&ctx, &callback, vec![event.into_value()])
            };
            self.listener_result(&ctx, run(), "listener")
        })
    }

    #[expect(clippy::too_many_arguments, reason = "rotate gesture fields")]
    pub(in crate::session::player) fn dispatch_rotate(
        &self,
        id: u64,
        angle: f32,
        delta: f32,
        x: f32,
        y: f32,
        phase: impasto::ui::input::Phase,
        pointer: impasto::ui::input::PointerEvent,
    ) -> Result<(), String> {
        let _budget = self.budget("rotate", id);
        let (local_x, local_y) = self
            .inner()
            .tree
            .borrow()
            .pointer_local(impasto::ui::NodeId::from_raw(id), x, y)
            .unwrap_or_default();
        self.with_turn(|ctx| {
            let Some(callback) = node::handler(
                self,
                &ctx,
                impasto::ui::NodeId::from_raw(id),
                HandlerId::Route(EventRoute::bubble(EventKind::Rotate)),
            ) else {
                return Ok(());
            };
            let run = || -> js::Result<Value<'_>> {
                let event = Object::new(ctx.clone())?;
                event.set("target", id as f64)?;
                event.set("currentTarget", id as f64)?;
                event.set("pointerId", pointer.pointer.0 as f64)?;
                event.set("pointerType", "touch")?;
                event.set("angle", angle)?;
                event.set("delta", delta)?;
                event.set("sceneX", x)?;
                event.set("sceneY", y)?;
                event.set("localX", local_x)?;
                event.set("localY", local_y)?;
                event.set(
                    "phase",
                    match phase {
                        impasto::ui::input::Phase::Down => "begin",
                        impasto::ui::input::Phase::Move => "change",
                        impasto::ui::input::Phase::Up => "end",
                        impasto::ui::input::Phase::Cancel => "cancel",
                        _ => "change",
                    },
                )?;
                event.set("cancelled", phase == impasto::ui::input::Phase::Cancel)?;
                self.call_node_listener(&ctx, &callback, vec![event.into_value()])
            };
            self.listener_result(&ctx, run(), "listener")
        })
    }

    pub(in crate::session::player) fn edit_shortcut(
        &self,
        node: Option<u64>,
        action: &str,
        shortcut: &str,
    ) -> Result<(), String> {
        if let Some(id) = node {
            let _budget = self.budget("input", id);
            let handled = self.with_turn(|ctx| {
                let Some(callback) = node::handler(
                    self,
                    &ctx,
                    impasto::ui::NodeId::from_raw(id),
                    HandlerId::Route(EventRoute::bubble(EventKind::Key)),
                ) else {
                    return Ok(false);
                };
                let result = action
                    .into_js(&ctx)
                    .and_then(|key| self.call_node_listener(&ctx, &callback, vec![key]));
                match result {
                    Ok(result) => Ok(result.as_bool() == Some(true)),
                    Err(error) => self
                        .listener_result(&ctx, Err(error), "input")
                        .map(|()| true),
                }
            })?;
            if handled {
                return Ok(());
            }
        }
        self.try_shortcut(shortcut).map(|_| ())
    }

    pub(in crate::session::player) fn ime_action(
        &self,
        node: u64,
        action: impasto::session::TextInputAction,
    ) -> Result<bool, String> {
        let _budget = self.budget("imeAction", node);
        self.with_turn(|ctx| {
            let node = impasto::ui::NodeId::from_raw(node);
            let result = (|| {
                let route = node::handler(
                    self,
                    &ctx,
                    node,
                    HandlerId::Route(EventRoute::bubble(EventKind::ImeAction)),
                );
                if let Some(route) = route {
                    let value = action.name().into_js(&ctx)?;
                    return self.call_node_listener(&ctx, &route, vec![value]);
                }
                if node::lookup_tag(self, node) != Some(node::Tag::Input) {
                    return Ok(Value::new_bool(ctx.clone(), false));
                }
                let ime = node::handler(
                    self,
                    &ctx,
                    node,
                    HandlerId::Prop(protocol::PropId::OnImeAction),
                );
                let submit = node::handler(
                    self,
                    &ctx,
                    node,
                    HandlerId::Prop(protocol::PropId::OnSubmit),
                );
                if let Some(ime) = ime {
                    let value = action.name().into_js(&ctx)?;
                    let handled = self.call_node_listener(&ctx, &ime, vec![value])?;
                    if handled.as_bool() == Some(true) {
                        return Ok(handled);
                    }
                }
                if let Some(submit) = submit
                    && matches!(action.name(), "done" | "go" | "search" | "send")
                {
                    self.call_node_listener(&ctx, &submit, Vec::new())?;
                    return Ok(Value::new_bool(ctx.clone(), true));
                }
                Ok(Value::new_bool(ctx.clone(), false))
            })();
            match result {
                Ok(value) => Ok(value.as_bool() == Some(true)),
                Err(error) => self
                    .listener_result(&ctx, Err(error), "input")
                    .map(|()| true),
            }
        })
    }

    pub(in crate::session::player) fn dispatch_input(
        &self,
        id: u64,
        kind: EventKind,
        text: Option<&str>,
        span: Option<(i32, i32, i32, i32)>,
    ) -> Result<(), String> {
        let _budget = self.budget(kind.name(), id);
        self.with_turn(|ctx| {
            let id = impasto::ui::NodeId::from_raw(id);
            let callback =
                node::handler(self, &ctx, id, HandlerId::Route(EventRoute::bubble(kind)));
            let updated = if kind == EventKind::TextReplaced {
                let result = self.deliver_input_update(&ctx, id);
                self.listener_result(&ctx, result, "input")
            } else {
                Ok(())
            };
            let delivered = if let Some(callback) = callback {
                let result = (|| {
                    let value =
                        text.map_or_else(|| Ok(Value::new_null(ctx.clone())), |s| s.into_js(&ctx))?;
                    let mut args = vec![value];
                    if let Some((start, end, compose_start, compose_end)) = span {
                        args.extend(
                            [start, end, compose_start, compose_end].map(|v| number(&ctx, v)),
                        );
                    }
                    self.call_node_listener(&ctx, &callback, args)
                })();
                self.listener_result(&ctx, result, "input")
            } else {
                Ok(())
            };
            updated.and(delivered)
        })
    }

    fn deliver_input_update<'js>(
        &self,
        ctx: &Ctx<'js>,
        id: impasto::ui::NodeId,
    ) -> js::Result<Value<'js>> {
        if node::lookup_tag(self, id) != Some(node::Tag::Input) {
            return Ok(Value::new_undefined(ctx.clone()));
        }
        let change = node::handler(self, ctx, id, HandlerId::Prop(protocol::PropId::OnChange));
        let selection = node::handler(
            self,
            ctx,
            id,
            HandlerId::Prop(protocol::PropId::OnSelectionChange),
        );
        if change.is_none() && selection.is_none() {
            return Ok(Value::new_undefined(ctx.clone()));
        }
        bindings::commit_read(self, ctx)?;
        let snapshot = self.inner().tree.borrow().editor_snapshot(id);
        if let Some((_, snapshot)) = snapshot {
            let previous = node::input_last_text(self, id);
            if previous.as_deref() != Some(&snapshot.text) {
                node::set_input_last_text(self, id, snapshot.text.clone());
                if let Some(change) = change {
                    let text = snapshot.text.into_js(ctx)?;
                    self.call_node_listener(ctx, &change, vec![text])?;
                }
            }
            if let Some(selection) = selection {
                self.call_node_listener(
                    ctx,
                    &selection,
                    vec![
                        snapshot.selection.base.into_js(ctx)?,
                        snapshot.selection.extent.into_js(ctx)?,
                    ],
                )?;
            }
        }
        Ok(Value::new_undefined(ctx.clone()))
    }

    fn hook_turn(
        &self,
        name: &'static str,
        values: impl for<'js> FnOnce(&Ctx<'js>) -> Vec<Value<'js>>,
    ) -> Result<(), String> {
        self.check_exhausted()?;
        let _budget = self.budget(name, 0);
        let hook = self.nav.borrow().hooks.get(name).cloned();
        let Some(hook) = hook else {
            return Ok(());
        };
        self.with_turn(|ctx| {
            self.finish(&ctx, name, self.call(&ctx, &hook, values(&ctx)))
                .map(|_| ())
        })
    }

    pub(in crate::session::player) fn frame(
        &self,
        target: f64,
        interval: f64,
    ) -> Result<(), String> {
        self.hook_turn("frame", |ctx| {
            vec![number(ctx, target), number(ctx, interval)]
        })
    }

    pub(in crate::session::player) fn observes_layout(&self) -> bool {
        self.nav.borrow().hooks.contains_key("layout")
    }

    pub(in crate::session::player) fn rect_changes(
        &self,
        changes: &[(
            impasto::ui::tree::NodeId,
            impasto::ui::tree::ObservationMask,
            impasto::ui::tree::NodeRectChange,
        )],
    ) -> Result<(), String> {
        use impasto::ui::tree::ObservationMask;

        let _budget = self.budget("rectChanges", 0);
        self.with_turn(|ctx| {
            let result = (|| {
                for &(id, changed_mask, rect) in changes {
                    if changed_mask.intersects(ObservationMask::LAYOUT_SIZE)
                        && let Some(listener) = node::handler(
                            self,
                            &ctx,
                            id,
                            HandlerId::Prop(protocol::PropId::OnSizeChange),
                        )
                    {
                        let item = Object::new(ctx.clone())?;
                        item.set("node", id.to_raw() as f64)?;
                        item.set("width", rect.w)?;
                        item.set("height", rect.h)?;
                        self.call_node_listener(&ctx, &listener, vec![item.into_value()])?;
                    }
                    if changed_mask.intersects(ObservationMask::FULL_LAYOUT)
                        && let Some(listener) = node::handler(
                            self,
                            &ctx,
                            id,
                            HandlerId::Prop(protocol::PropId::OnLayout),
                        )
                    {
                        let item = Object::new(ctx.clone())?;
                        item.set("node", id.to_raw() as f64)?;
                        for (key, value) in [
                            ("x", rect.x),
                            ("y", rect.y),
                            ("w", rect.w),
                            ("h", rect.h),
                            ("sceneX", rect.scene_x),
                            ("sceneY", rect.scene_y),
                            ("contentW", rect.content_w),
                            ("contentH", rect.content_h),
                        ] {
                            item.set(key, value)?;
                        }
                        item.set("width", rect.w)?;
                        item.set("height", rect.h)?;
                        self.call_node_listener(&ctx, &listener, vec![item.into_value()])?;
                    }
                }
                Ok(Value::new_undefined(ctx.clone()))
            })();
            self.listener_result(&ctx, result, "rectChanges")
        })
    }

    pub(in crate::session::player) fn layout(&self) -> Result<(), String> {
        self.hook_turn("layout", |_| vec![])
    }

    pub(in crate::session::player) fn memory_pressure(&self) -> Result<(), String> {
        self.with_turn(|ctx| {
            self.finish(&ctx, "memoryPressure", reactive::collect_and_compact(&ctx))
        })
    }

    pub(in crate::session::player) fn run_idle_gc(&self) -> Result<(), String> {
        self.with_turn(|ctx| self.finish(&ctx, "idleGc", reactive::collect_and_compact(&ctx)))
    }

    pub(in crate::session::player) fn scroll_threshold(
        &self,
        id: u32,
        active: bool,
    ) -> Result<(), String> {
        let node = self.events.borrow().scroll_thresholds.get(&id).copied();
        let Some(node) = node else { return Ok(()) };
        let _budget = self.budget("scroll threshold", u64::from(id));
        self.with_turn(|ctx| {
            let Some(callback) = node::handler(self, &ctx, node, HandlerId::Threshold(id)) else {
                return Ok(());
            };
            self.listener_result(
                &ctx,
                self.call_node_listener(
                    &ctx,
                    &callback,
                    vec![Value::new_bool(ctx.clone(), active)],
                ),
                "scroll threshold",
            )
        })
    }

    pub(in crate::session::player) fn driver_batch(
        &self,
        events: &[impasto::ui::tree::list::DriverEvent],
    ) -> Result<(), String> {
        if events.is_empty() {
            return Ok(());
        }
        let _budget = self.budget("driver", 0);
        self.with_turn(|ctx| self.finish(&ctx, "driver", dom::list::events(self, &ctx, events)))
    }

    pub(in crate::session::player) fn bind_lists(
        &self,
        batches: &[impasto::ui::tree::list::ListBindBatch],
    ) -> Result<(), String> {
        let _budget = self.budget("list", 0);
        self.with_turn(|ctx| self.finish(&ctx, "list", dom::list::bind_lists(self, &ctx, batches)))
    }

    pub(in crate::session::player) fn run_updates(&self) -> Result<(), String> {
        self.check_exhausted()?;
        if !self.has_pending_reactive() {
            return Ok(());
        }
        let _budget = self.budget("reactive", 0);
        self.with_turn(|ctx| self.finish(&ctx, "reactive", reactive::flush(&ctx)))
    }

    pub(in crate::session::player) fn drain_jobs(&self) -> Result<(), String> {
        match self.drain() {
            Ok(()) => Ok(()),
            Err(_) if self.is_halted() => self.check_exhausted(),
            Err(_) => Err(self.record_fault("jobs", None)),
        }
    }

    pub(in crate::session::player) fn jobs_pending(&self) -> bool {
        !self.is_halted() && self.runtime.jobs_pending()
    }

    pub(in crate::session::player) fn tap_count(&self) -> usize {
        self.events.borrow().routes.len()
    }

    pub(in crate::session::player) fn forget_ids(&self, ids: &[u64]) {
        let retired = RetiredIds::new(ids);
        for &id in ids {
            drivers::forget_node(self, impasto::ui::NodeId::from_raw(id));
        }
        {
            let mut events = self.events.borrow_mut();
            let mut images = self.images.borrow_mut();
            for &id in ids {
                self.dom.forget(impasto::ui::NodeId::from_raw(id));
                images
                    .observations
                    .remove(&impasto::ui::NodeId::from_raw(id));
                if let Some(mask) = events.routes.remove(&id) {
                    for &(_, route) in bindings::GESTURES {
                        if mask & route.bit() != 0 {
                            events.routed_counts[route.kind.as_index()] -= 1;
                        }
                    }
                }
            }
            events
                .keymaps
                .retain(|map| !retired.contains(map.node.to_raw()));
            events
                .scroll_thresholds
                .retain(|_, node| !retired.contains(node.to_raw()));
        }
        canvas::forget_nodes(self, &retired);
    }

    pub(in crate::session::player) fn image_observations(
        &self,
    ) -> Vec<impasto::session::ImageObservation> {
        self.images
            .borrow()
            .observations
            .values()
            .cloned()
            .collect()
    }

    pub(in crate::session::player) fn image_status(
        &self,
        observation: impasto::session::ImageObservation,
        status: impasto::session::ImageLoadStatus,
    ) -> Result<(), String> {
        use impasto::session::ImageLoadStatus;
        let mut images = self.images.borrow_mut();
        let Some(current) = images.observations.get(&observation.node) else {
            return Ok(());
        };
        if current.generation != observation.generation || current.source != observation.source {
            return Ok(());
        }
        images.observations.remove(&observation.node);
        drop(images);
        let _budget = self.budget("image", observation.node.to_raw());
        self.with_turn(|ctx| {
            let result = (|| {
                use protocol::PropId;
                let (primary, alias) = if matches!(status, ImageLoadStatus::Loaded { .. }) {
                    (PropId::OnLoad, PropId::OnImageLoad)
                } else {
                    (PropId::OnError, PropId::OnImageError)
                };
                let Some(callback) =
                    node::handler(self, &ctx, observation.node, HandlerId::Prop(primary)).or_else(
                        || node::handler(self, &ctx, observation.node, HandlerId::Prop(alias)),
                    )
                else {
                    return Ok(Value::new_undefined(ctx.clone()));
                };
                let event = Object::new(ctx.clone())?;
                event.set("source", observation.source.as_ref())?;
                match status {
                    ImageLoadStatus::Loaded { width, height } => {
                        event.set("width", width)?;
                        event.set("height", height)?;
                    }
                    ImageLoadStatus::Missing => {
                        event.set("code", "missing")?;
                        event.set("message", "Image was not found")?;
                    }
                    ImageLoadStatus::Failed { code, message } => {
                        event.set("code", code.as_str())?;
                        event.set("message", message.as_str())?;
                    }
                }
                self.call_node_listener(&ctx, &callback, vec![event.into_value()])
            })();
            self.listener_result(&ctx, result, "image")
        })
    }

    pub(in crate::session::player) fn image_prefetch_done(
        &self,
        source: &str,
        status: Result<(), (impasto::session::ImageErrorCode, String)>,
    ) -> Result<(), String> {
        let Some(callbacks) = self.images.borrow_mut().prefetches.remove(source) else {
            return Ok(());
        };
        let _budget = self.budget("prefetchImage", 0);
        self.with_turn(|ctx| {
            let mut err = None;
            for (_, callback) in callbacks {
                if self.past_deadline() {
                    break;
                }
                let result = (|| {
                    let args = match &status {
                        Ok(()) => vec![Value::new_bool(ctx.clone(), true)],
                        Err((code, message)) => vec![
                            Value::new_bool(ctx.clone(), false),
                            js::String::from_str(ctx.clone(), code.as_str())?.into_value(),
                            js::String::from_str(ctx.clone(), message)?.into_value(),
                        ],
                    };
                    self.call(&ctx, &callback, args)
                })();
                if let Err(msg) = self.listener_result(&ctx, result, "prefetchImage") {
                    self.check_exhausted()?;
                    err = Some(msg);
                }
            }
            if let Some(msg) = err {
                Err(msg)
            } else {
                Ok(())
            }
        })
    }

    pub(in crate::session::player) fn image_cache_cleared(
        &self,
        scope: impasto::session::ImageCacheScope,
    ) -> Result<(), String> {
        let callback = {
            let mut images = self.images.borrow_mut();
            images
                .cache_clears
                .iter()
                .position(|(item, _)| *item == scope)
                .map(|index| images.cache_clears.remove(index).1)
        };
        let Some(callback) = callback else {
            return Ok(());
        };
        let _budget = self.budget("clearImageCache", 0);
        self.with_turn(|ctx| {
            let result = self.call(&ctx, &callback, Vec::new());
            self.listener_result(&ctx, result, "clearImageCache")
        })
    }

    pub(in crate::session::player) fn has_frame_request(&self) -> bool {
        self.wants_frame.get()
    }

    pub(in crate::session::player) fn take_wants_frame(&self) -> bool {
        self.wants_frame.replace(false)
    }

    pub(in crate::session::player) fn take_back_enabled(&self) -> Option<bool> {
        self.back_enabled.take()
    }

    pub(in crate::session::player) fn effective_frame_rate_policy(
        &self,
    ) -> Option<impasto::session::FrameRatePolicy> {
        use impasto::session::FrameRatePolicy;
        let timeline_policy = self
            .inner()
            .tree
            .borrow()
            .active_timeline_frame_rate_hz()
            .map(|hz| {
                if hz <= 24.0 {
                    FrameRatePolicy::Hz24
                } else if hz <= 30.0 {
                    FrameRatePolicy::Hz30
                } else if hz <= 60.0 {
                    FrameRatePolicy::Hz60
                } else {
                    FrameRatePolicy::High
                }
            });
        let requests = self.frame_rate_requests.borrow();
        if let Some(policy) = requests
            .iter()
            .map(|(_, policy)| *policy)
            .chain(timeline_policy)
            .max_by_key(|policy| policy.priority())
        {
            Some(policy)
        } else {
            self.frame_rate_policy.get()
        }
    }

    pub(in crate::session::player) fn settle_timelines(&self) -> Result<(), String> {
        if !self.inner().tree.borrow().has_timeline_end_events() {
            return Ok(());
        }
        self.check_exhausted()?;
        let _budget = self.budget("motion", 0);
        self.with_turn(|ctx| {
            let result = dom::motion::settle_timelines(self, &ctx);
            self.finish(&ctx, "motion", result)
        })
    }

    pub(in crate::session::player) fn back_gesture(
        &self,
        event: impasto::session::BackGesture,
    ) -> Result<bool, String> {
        use impasto::session::BackGesture;
        let hook = self.nav.borrow().hooks.get("backGesture").cloned();
        let Some(hook) = hook else {
            return if event == BackGesture::Committed {
                self.dispatch_back("backGesture")
            } else {
                Ok(true)
            };
        };
        let _budget = self.budget("backGesture", 0);
        self.with_turn(|ctx| {
            let (phase, value) = match event {
                BackGesture::Started { from_right } => ("start", f64::from(u8::from(from_right))),
                BackGesture::Progress(value) => ("progress", f64::from(value)),
                BackGesture::Cancelled => ("cancel", 0.0),
                BackGesture::Committed => ("commit", 1.0),
            };
            let result = phase
                .into_js(&ctx)
                .and_then(|phase| self.call(&ctx, &hook, vec![phase, number(&ctx, value)]));
            self.finish(&ctx, "backGesture", result)
                .map(|value| event != BackGesture::Committed || value.as_bool() != Some(false))
        })
    }

    pub(in crate::session::player) fn dispatch_back(
        &self,
        source: &'static str,
    ) -> Result<bool, String> {
        self.check_exhausted()?;
        if dom::top_overlay_event(self, "onCancel", None)? {
            return Ok(true);
        }
        let _budget = self.budget("back", 0);
        let callbacks = self.nav.borrow().backs.clone();
        self.with_turn(|ctx| {
            for (_, callback) in callbacks.iter().rev() {
                let result = self
                    .call(&ctx, callback, vec![])
                    .and_then(|v| Coerced::<bool>::from_js(&ctx, v));
                if self.finish(&ctx, source, result)?.0 {
                    return Ok(true);
                }
            }
            Ok(false)
        })
    }

    pub(in crate::session::player) fn try_shortcut(&self, spec: &str) -> Result<bool, String> {
        self.commit_pending().map_err(|e| e.to_string())?;
        let _budget = self.budget("shortcut", 0);
        self.with_turn(|ctx| {
            let mut matches = Vec::new();
            {
                let events = self.events.borrow();
                let tree = self.inner().tree.borrow();
                let scope = tree.active_focus_scope();
                let mut current = tree.focused().or(scope);
                while !events.keymaps.is_empty()
                    && let Some(node) = current
                {
                    for map in events.keymaps.iter().rev().filter(|map| map.node == node) {
                        if let Some(action) = map.bindings.get(spec)
                            && let Some(callback) =
                                node::handler(self, &ctx, node, HandlerId::Keymap(map.id))
                        {
                            matches.push((callback, action.clone()));
                        }
                    }
                    if Some(node) == scope {
                        break;
                    }
                    current = tree.parent(node).ok().flatten();
                }
            }
            for (callback, action) in matches {
                let result = action
                    .into_js(&ctx)
                    .and_then(|arg| self.call_node_listener(&ctx, &callback, vec![arg]));
                let handled = match result {
                    Ok(value) => value.as_bool() != Some(false),
                    Err(error) => {
                        self.listener_result(&ctx, Err(error), "keymap")?;
                        true
                    }
                };
                if handled {
                    return Ok(true);
                }
            }
            Ok(false)
        })
    }

    pub(in crate::session::player) fn effective_dark(&self) -> bool {
        self.dom.dark.get().unwrap_or_else(|| {
            self.inner().platform.borrow().brightness == impasto::session::Brightness::Dark
        })
    }

    pub(in crate::session::player) fn apply_settings(&self) -> Result<(), String> {
        let _budget = self.budget("settings", 0);
        self.with_turn(|ctx| self.finish(&ctx, "settings", self.refresh_platform_settings(&ctx)))
    }

    pub(in crate::session::player) fn apply_window_metrics(&self) -> Result<(), String> {
        let _budget = self.budget("window metrics", 0);
        self.with_turn(|ctx| self.finish(&ctx, "window metrics", self.refresh_window_metrics(&ctx)))
    }

    pub(in crate::session::player) fn set_clock(&self, mono: i64) {
        self.runtime.set_clock(mono);
        self.runtime.begin_timer_turn();
    }

    /// Updates the runtime monotonic clock without advancing `timer_turn` (for pre-frame input delivery).
    pub(in crate::session::player) fn sync_clock_only_f64(&self, mono_ms: f64) {
        if let Some(mono) = clamp_mono_ms(mono_ms) {
            self.runtime.set_clock(mono);
        }
    }

    /// Checks `mono_ms.is_finite()`, rounds via `.round().clamp(0.0, i64::MAX as f64) as i64`,
    /// sets the runtime clock, and advances `begin_timer_turn()`.
    pub(in crate::session::player) fn set_clock_f64(&self, mono_ms: f64) {
        if let Some(mono) = clamp_mono_ms(mono_ms) {
            self.runtime.set_clock(mono);
        }
        self.runtime.begin_timer_turn();
    }

    fn keep_first_error(
        &self,
        ctx: &Ctx<'_>,
        source: &'static str,
        error: js::Error,
        result: &mut Result<(), String>,
    ) {
        if self.runtime.extension().exhausted() {
            *result = self.finish(ctx, source, Err(error));
        } else if result.is_ok() {
            *result = Err(self.stash_fault(ctx, source, error));
        } else if ctx.has_exception() {
            drop(ctx.catch());
        }
    }

    pub(in crate::session::player) fn fire_timers(&self) -> Result<(), String> {
        self.check_exhausted()?;
        if self.is_paused() {
            return Ok(());
        }
        let mut result = Ok(());
        let guard = self.enter_turn();
        let due = self.runtime.run_due_timers(|ctx, error| {
            self.keep_first_error(ctx, "timer", error, &mut result);
            !self.is_halted() && !self.runtime.extension().exhausted()
        });
        guard.finish()?;
        self.check_exhausted()?;
        if let Err(error) = due
            && result.is_ok()
        {
            self.runtime
                .extension()
                .record_error(error.message, String::new());
            result = Err(self.record_fault("timer", None));
        }
        if self.runtime.due_timer_next_turn() {
            self.wants_frame.set(true);
        }
        result
    }

    pub(in crate::session::player) fn fire_raf(&self) -> Result<(), String> {
        self.check_exhausted()?;
        if self.is_paused() {
            return Ok(());
        }
        if !self.raf.borrow().has_active() {
            return Ok(());
        }
        let _budget = self.budget("raf", 0);
        let mut output = Ok(());
        let turn = self.runtime.timer_turn();
        let now_ms = self.runtime.performance_now();
        let guard = self.enter_turn();
        self.raf.borrow_mut().begin_drain();
        let result = (|| -> Result<(), String> {
            loop {
                let callback = self.raf.borrow_mut().poll_due(turn);
                let Some(function) = callback else {
                    break;
                };
                self.with_turn(|ctx| {
                    let result = now_ms
                        .into_js(&ctx)
                        .and_then(|timestamp| self.call(&ctx, &function, vec![timestamp]));
                    if let Err(error) = result {
                        self.keep_first_error(&ctx, "timer", error, &mut output);
                    }
                    Ok(())
                })?;
            }
            Ok(())
        })();
        self.raf.borrow_mut().compact();
        guard.finish()?;
        result?;
        output
    }

    pub(in crate::session::player) fn needs_frame(&self) -> bool {
        !self.is_halted()
            && !self.is_paused()
            && (self.raf.borrow().has_active()
                || self.runtime.due_timer_next_turn()
                || self.has_deferred())
    }

    pub(in crate::session::player) fn next_deadline(&self) -> Option<i64> {
        if self.is_halted() || self.is_paused() {
            return None;
        }
        let deadline = if matches!(
            self.inner.config.script_execution,
            impasto::session::ScriptExecution::HeadlessTest
        ) {
            self.runtime.next_timer_ms()
        } else {
            self.runtime.next_deadline_ms()
        };
        deadline.filter(|deadline| *deadline > self.runtime.clock_ms())
    }
}

fn clamp_mono_ms(mono_ms: f64) -> Option<i64> {
    if !mono_ms.is_finite() {
        return None;
    }
    #[expect(
        clippy::cast_possible_truncation,
        reason = "mono_ms is verified finite and clamped to [0, i64::MAX] after rounding"
    )]
    Some(mono_ms.round().clamp(0.0, i64::MAX as f64) as i64)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session::JsSession;
    use impasto::session::{FrameTime, Metrics, Session};
    use impasto::ui::text::MonoShaper;

    #[test]
    fn retired_ids_small_and_large_match() {
        let small = [10u64, 20, 30, 40];
        let set_small = RetiredIds::new(&small);
        assert!(matches!(set_small, RetiredIds::Small(_)));
        assert!(set_small.contains(20));
        assert!(!set_small.contains(99));

        let large: Vec<u64> = (1..=32).collect();
        let set_large = RetiredIds::new(&large);
        assert!(matches!(set_large, RetiredIds::Large(_)));
        for id in 1..=32 {
            assert!(set_large.contains(id));
        }
        assert!(!set_large.contains(0));
        assert!(!set_large.contains(33));
    }

    #[test]
    fn raf_queue_nested_mid_drain_cancel_and_bulk_cancel() {
        let log: Rc<RefCell<Vec<String>>> = Rc::new(RefCell::new(Vec::new()));
        let log_sink = Rc::clone(&log);
        let mut session = JsSession::open(
            r#"
            import { mount } from "impasto";
            import { element } from "impasto:rt";
            mount(() => element("view"));
            let id2 = 0;
            let id3 = 0;
            requestAnimationFrame(() => {
                console.log("first");
                // Cancel a sibling queued for this same frame mid-drain.
                cancelAnimationFrame(id2);
                // Nested rAF must defer to the NEXT frame.
                requestAnimationFrame(() => {
                    console.log("nested");
                });
            });
            id2 = requestAnimationFrame(() => {
                console.log("canceled-mid-drain");
            });
            id3 = requestAnimationFrame(() => {
                console.log("third");
            });
            // Bulk schedule + cancel 500 callbacks before first frame.
            const bulk = [];
            for (let i = 0; i < 500; i++) {
                bulk.push(requestAnimationFrame(() => {
                    console.log("bulk-" + i);
                }));
            }
            for (let i = bulk.length - 1; i >= 0; i--) {
                cancelAnimationFrame(bulk[i]);
            }
            // Also verify canceling an already-canceled or unknown id is a no-op.
            cancelAnimationFrame(bulk[0]);
            cancelAnimationFrame(999999);
            void id3;
            "#,
            "raf-queue.js",
            MonoShaper::default(),
            Box::new(move |_, line| log_sink.borrow_mut().push(line.to_owned())),
        )
        .expect("open raf test session");
        session.metrics(&Metrics::new(320.0, 240.0, 1.0));

        // Frame 1: runs "first" and "third" (not "canceled-mid-drain", not "bulk-*", not "nested").
        let _ = session.frame(FrameTime::at(16.0));
        assert_eq!(*log.borrow(), vec!["first", "third"]);

        // Frame 2: runs "nested".
        let _ = session.frame(FrameTime::at(32.0));
        assert_eq!(*log.borrow(), vec!["first", "third", "nested"]);
        let faults = session.take_faults();
        assert!(faults.is_empty(), "unexpected faults: {faults:?}");
    }
}
