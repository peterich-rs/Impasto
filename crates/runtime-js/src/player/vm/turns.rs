//! UI callback turns and animation frames.
use super::dom::node::{self, HandlerId};
use super::js::{self, Coerced, FromJs};
use super::*;

fn number<'js>(ctx: &Ctx<'js>, number: impl Into<f64>) -> Value<'js> {
    Value::new_float(ctx.clone(), number.into())
}

const KINDS: [&str; 32] = [
    "click",
    "press",
    "release",
    "dragBegin",
    "dragBy",
    "dragEnd",
    "focus",
    "blur",
    "key",
    "text",
    "composing",
    "hover",
    "leave",
    "wheel",
    "secondaryClick",
    "scroll",
    "textReplaced",
    "link",
    "longPress",
    "doubleTap",
    "zoom",
    "scrollPhase",
    "scrollOffset",
    "keyUp",
    "pointerDown",
    "pointerMove",
    "pointerUp",
    "pointerCancel",
    "keyDown",
    "swipe",
    "rotate",
    "imeAction",
];
fn dispatch_kind(kind: i32) -> &'static str {
    usize::try_from(kind)
        .ok()
        .and_then(|k| KINDS.get(k))
        .copied()
        .unwrap_or("tap")
}

impl Host {
    pub(in crate::player) fn raw_pointer(
        &self,
        event: engine::input::PointerEvent,
    ) -> Result<bool, String> {
        use engine::input::Phase;
        self.check_exhausted()?;
        self.commit_pending().map_err(|e| e.to_string())?;
        let kind: u8 = match event.phase {
            Phase::Down => 24,
            Phase::Move => 25,
            Phase::Up => 26,
            Phase::Cancel => 27,
            Phase::Wheel => 13,
            _ => return Ok(false),
        };
        if event.phase == Phase::Down
            && dom::top_overlay_event(self, "onPressOutside", Some(event))?
        {
            return Ok(true);
        }
        if self.refs.borrow().routed_counts[usize::from(kind)] == 0 {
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
                let mut path = engine::input::HitPath::default();
                tree.hit_path(event.x, event.y, &mut path);
                path.leaf()
            });
        drop(tree);
        if let Some(id) = target {
            return self.route_event(
                id,
                i32::from(kind),
                Some(event),
                None,
                [event.dx.into(), event.dy.into()],
            );
        }
        Ok(false)
    }

    pub(in crate::player) fn route_event(
        &self,
        target: engine::tree::NodeId,
        kind: i32,
        pointer: Option<engine::input::PointerEvent>,
        key: Option<&str>,
        delta: [f64; 2],
    ) -> Result<bool, String> {
        use engine::input::{Button, Modifiers, PointerKind};
        self.check_exhausted()?;
        self.commit_pending().map_err(|e| e.to_string())?;
        if self.refs.borrow().routed_counts[kind as usize] == 0 {
            return Ok(false);
        }
        let direct = matches!(kind, 3..=5 | 11 | 12 | 18 | 19);
        let _budget = self.budget(dispatch_kind(kind), target.to_raw());
        self.with_turn(|ctx| {
            let (capture, bubble) = {
                let tree = self.inner().tree.borrow();
                let mut capture = Vec::new();
                let mut bubble = Vec::new();
                let mut current = Some(target);
                while let Some(id) = current {
                    let mut local = None;
                    let phases = [
                        (Some(kind + 32), true),
                        (Some(kind), false),
                        (bindings::pointer_alias(kind), false),
                    ];
                    for (phase, capturing) in phases {
                        let Some(callback) = phase.and_then(|phase| {
                            node::handler(self, &ctx, id, HandlerId::Route(phase))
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
                let event = Object::new(ctx.clone())?;
                let flags = kernel::null_object(&ctx)?;
                let stopped = self.dom.fixed_atom(&ctx, "stopped")?;
                let prevented = self.dom.fixed_atom(&ctx, "prevented")?;
                let flags_val = flags.as_value();
                let stopped_set = stopped.clone();
                let stop_fn = kernel::bound_fn(
                    &ctx,
                    std::slice::from_ref(flags_val),
                    move |ctx, _this, _args, captures| {
                        let flags = captures.first().ok_or(js::Error::Unknown)?;
                        let truth = Value::new_bool(ctx.clone(), true);
                        kernel::define_atom(ctx, flags, &stopped_set, &truth)?;
                        Ok(Value::new_undefined(ctx.clone()))
                    },
                )?;
                event.set("stopPropagation", stop_fn)?;
                let prevented_set = prevented.clone();
                let prevent_fn = kernel::bound_fn(
                    &ctx,
                    std::slice::from_ref(flags_val),
                    move |ctx, _this, _args, captures| {
                        let flags = captures.first().ok_or(js::Error::Unknown)?;
                        let truth = Value::new_bool(ctx.clone(), true);
                        kernel::define_atom(ctx, flags, &prevented_set, &truth)?;
                        Ok(Value::new_undefined(ctx.clone()))
                    },
                )?;
                event.set("preventDefault", prevent_fn)?;
                let prevented_get = prevented.clone();
                let getter = kernel::bound_fn(
                    &ctx,
                    std::slice::from_ref(flags_val),
                    move |ctx, _this, _args, captures| {
                        let flags = captures.first().ok_or(js::Error::Unknown)?;
                        let flag = kernel::get_atom(ctx, flags, &prevented_get)?;
                        Ok(Value::new_bool(ctx.clone(), kernel::to_bool(ctx, &flag)?))
                    },
                )?;
                let default_prevented = self.dom.fixed_atom(&ctx, "defaultPrevented")?;
                kernel::define_readonly_getter(&ctx, &event, &default_prevented, getter)?;
                event.set("target", target.to_raw() as f64)?;
                if let Some(key) = key {
                    event.set("key", key)?;
                }
                if let Some(p) = pointer {
                    let kind = match p.kind {
                        PointerKind::Mouse => "mouse",
                        PointerKind::Touch => "touch",
                        PointerKind::Pen => "pen",
                        PointerKind::Trackpad => "trackpad",
                    };
                    let button = match p.button {
                        Button::None => -1,
                        Button::Primary => 0,
                        Button::Auxiliary => 1,
                        Button::Secondary => 2,
                    };
                    event.set("pointerId", p.pointer.0 as f64)?;
                    event.set("pointerType", kind)?;
                    event.set("button", button)?;
                    event.set("buttons", p.buttons.bits())?;
                    event.set("sceneX", p.x)?;
                    event.set("sceneY", p.y)?;
                    event.set("cancelled", p.phase == engine::input::Phase::Cancel)?;
                    for (name, flag) in [
                        ("shiftKey", Modifiers::SHIFT),
                        ("ctrlKey", Modifiers::CONTROL),
                        ("altKey", Modifiers::ALT),
                        ("metaKey", Modifiers::META),
                    ] {
                        event.set(name, p.modifiers.contains(flag))?;
                    }
                }
                for (id, (x, y), callback) in capture.into_iter().rev().chain(bubble) {
                    event.set("currentTarget", id.to_raw() as f64)?;
                    event.set("localX", x)?;
                    event.set("localY", y)?;
                    let mut args = match kind {
                        4 | 5 | 13 => vec![number(&ctx, delta[0]), number(&ctx, delta[1])],
                        23 => vec![key.unwrap_or_default().into_js(&ctx)?],
                        _ => vec![],
                    };
                    args.push(event.clone().into_value());
                    self.call_node_listener(&ctx, &callback, args)?;
                    let flag = kernel::get_atom(&ctx, flags.as_value(), &stopped)?;
                    if kernel::to_bool(&ctx, &flag)? {
                        break;
                    }
                }
                let flag = kernel::get_atom(&ctx, flags.as_value(), &prevented)?;
                kernel::to_bool(&ctx, &flag)
            };
            match run() {
                Ok(prevented) => Ok(prevented),
                Err(e) => self
                    .listener_result(&ctx, Err(e), "listener")
                    .map(|()| false),
            }
        })
    }

    pub(in crate::player) fn observes_frame(&self) -> bool {
        self.refs.borrow().hooks.contains_key("frame")
    }

    pub(in crate::player) fn focus_changed(&self) -> Result<(), String> {
        self.check_exhausted()?;
        let _budget = self.budget("focusChange", 0);
        self.with_turn(|ctx| self.finish(&ctx, "focus", protocol::update_ime(self, &ctx)))
    }

    pub(in crate::player) fn observes_scroll(&self, id: u64) -> bool {
        bindings::has_route(self, id, 15) || bindings::has_route(self, id, 22)
    }

    pub(in crate::player) fn dispatch(
        &self,
        id: u64,
        kind: i32,
        a: f64,
        b: f64,
    ) -> Result<(), String> {
        self.check_exhausted()?;
        if matches!(kind, 3..=5 | 18 | 19) {
            let sample = self.inner().tree.borrow().pointer_sample();
            return self
                .route_event(engine::NodeId::from_raw(id), kind, sample, None, [a, b])
                .map(|_| ());
        }
        if matches!(kind, 0 | 11 | 12 | 13 | 14) {
            return self
                .route_event(
                    engine::tree::NodeId::from_raw(id),
                    kind,
                    self.inner().last_pointer.get(),
                    None,
                    [a, b],
                )
                .map(|_| ());
        }
        if kind == 15 {
            self.dispatch(id, 22, a, b)?;
        }
        let _budget = self.budget(dispatch_kind(kind), id);
        self.with_turn(|ctx| {
            let Some(callback) = node::handler(
                self,
                &ctx,
                engine::NodeId::from_raw(id),
                HandlerId::Route(kind),
            ) else {
                return Ok(());
            };
            let args = match kind {
                15 | 22 => vec![number(&ctx, a), number(&ctx, b)],
                17 | 20 => vec![number(&ctx, a)],
                _ => vec![],
            };
            self.listener_result(
                &ctx,
                self.call_node_listener(&ctx, &callback, args),
                "listener",
            )
        })
    }

    pub(in crate::player) fn dispatch_zoom(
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
                engine::NodeId::from_raw(id),
                HandlerId::Route(20),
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

    pub(in crate::player) fn dispatch_swipe(
        &self,
        id: u64,
        direction: engine::input::SwipeDirection,
        vx: f32,
        vy: f32,
        pointer: engine::input::PointerEvent,
    ) -> Result<(), String> {
        let _budget = self.budget("swipe", id);
        let (local_x, local_y) = self
            .inner()
            .tree
            .borrow()
            .pointer_local(engine::NodeId::from_raw(id), pointer.x, pointer.y)
            .unwrap_or_default();
        self.with_turn(|ctx| {
            let Some(callback) = node::handler(
                self,
                &ctx,
                engine::NodeId::from_raw(id),
                HandlerId::Route(29),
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
                        engine::input::PointerKind::Mouse => "mouse",
                        engine::input::PointerKind::Touch => "touch",
                        engine::input::PointerKind::Pen => "pen",
                        engine::input::PointerKind::Trackpad => "trackpad",
                    },
                )?;
                event.set("sceneX", pointer.x)?;
                event.set("sceneY", pointer.y)?;
                event.set("localX", local_x)?;
                event.set("localY", local_y)?;
                event.set("direction", direction.name())?;
                event.set("vx", vx)?;
                event.set("vy", vy)?;
                event.set("cancelled", pointer.phase == engine::input::Phase::Cancel)?;
                self.call_node_listener(&ctx, &callback, vec![event.into_value()])
            };
            self.listener_result(&ctx, run(), "listener")
        })
    }

    #[expect(clippy::too_many_arguments, reason = "rotate gesture fields")]
    pub(in crate::player) fn dispatch_rotate(
        &self,
        id: u64,
        angle: f32,
        delta: f32,
        x: f32,
        y: f32,
        phase: engine::input::Phase,
        pointer: engine::input::PointerEvent,
    ) -> Result<(), String> {
        let _budget = self.budget("rotate", id);
        let (local_x, local_y) = self
            .inner()
            .tree
            .borrow()
            .pointer_local(engine::NodeId::from_raw(id), x, y)
            .unwrap_or_default();
        self.with_turn(|ctx| {
            let Some(callback) = node::handler(
                self,
                &ctx,
                engine::NodeId::from_raw(id),
                HandlerId::Route(30),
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
                        engine::input::Phase::Down => "begin",
                        engine::input::Phase::Move => "change",
                        engine::input::Phase::Up => "end",
                        engine::input::Phase::Cancel => "cancel",
                        _ => "change",
                    },
                )?;
                event.set("cancelled", phase == engine::input::Phase::Cancel)?;
                self.call_node_listener(&ctx, &callback, vec![event.into_value()])
            };
            self.listener_result(&ctx, run(), "listener")
        })
    }

    pub(in crate::player) fn edit_shortcut(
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
                    engine::NodeId::from_raw(id),
                    HandlerId::Route(8),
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

    pub(in crate::player) fn ime_action(
        &self,
        node: u64,
        action: engine::session::TextInputAction,
    ) -> Result<bool, String> {
        let _budget = self.budget("imeAction", node);
        self.with_turn(|ctx| {
            let node = engine::NodeId::from_raw(node);
            let result = (|| {
                let route = node::handler(self, &ctx, node, HandlerId::Route(31));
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

    pub(in crate::player) fn dispatch_input(
        &self,
        id: u64,
        kind: i32,
        text: Option<&str>,
        span: Option<(i32, i32, i32, i32)>,
    ) -> Result<(), String> {
        let _budget = self.budget(dispatch_kind(kind), id);
        self.with_turn(|ctx| {
            let id = engine::NodeId::from_raw(id);
            let callback = node::handler(self, &ctx, id, HandlerId::Route(kind));
            let updated = if kind == 16 {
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
        id: engine::NodeId,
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
        let hook = self.refs.borrow().hooks.get(name).cloned();
        let Some(hook) = hook else {
            return Ok(());
        };
        self.with_turn(|ctx| {
            self.finish(&ctx, name, self.call(&ctx, &hook, values(&ctx)))
                .map(|_| ())
        })
    }

    pub(in crate::player) fn frame(&self, target: f64, interval: f64) -> Result<(), String> {
        self.hook_turn("frame", |ctx| {
            vec![number(ctx, target), number(ctx, interval)]
        })
    }

    pub(in crate::player) fn observes_layout(&self) -> bool {
        self.refs.borrow().hooks.contains_key("layout")
    }

    pub(in crate::player) fn rect_changes(
        &self,
        changes: &[(engine::tree::NodeId, engine::tree::NodeRectChange)],
    ) -> Result<(), String> {
        let _budget = self.budget("rectChanges", 0);
        self.with_turn(|ctx| {
            let result = (|| {
                let listeners: Vec<_> = changes
                    .iter()
                    .filter_map(|(id, rect)| {
                        node::handler(self, &ctx, *id, HandlerId::Prop(protocol::PropId::OnLayout))
                            .map(|listener| (id, rect, listener))
                    })
                    .collect();
                for (id, rect, listener) in listeners {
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
                Ok(Value::new_undefined(ctx.clone()))
            })();
            self.listener_result(&ctx, result, "rectChanges")
        })
    }

    pub(in crate::player) fn layout(&self) -> Result<(), String> {
        self.hook_turn("layout", |_| vec![])
    }

    pub(in crate::player) fn memory_pressure(&self) -> Result<(), String> {
        self.with_turn(|ctx| {
            self.finish(&ctx, "memoryPressure", reactive::collect_and_compact(&ctx))
        })
    }

    pub(in crate::player) fn run_idle_gc(&self) -> Result<(), String> {
        self.with_turn(|ctx| self.finish(&ctx, "idleGc", reactive::collect_and_compact(&ctx)))
    }

    pub(in crate::player) fn scroll_threshold(&self, id: u32, active: bool) -> Result<(), String> {
        let node = self.refs.borrow().scroll_thresholds.get(&id).copied();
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

    pub(in crate::player) fn driver_batch(
        &self,
        events: &[engine::tree::list::DriverEvent],
    ) -> Result<(), String> {
        if events.is_empty() {
            return Ok(());
        }
        let _budget = self.budget("driver", 0);
        self.with_turn(|ctx| self.finish(&ctx, "driver", dom::list::events(self, &ctx, events)))
    }

    pub(in crate::player) fn bind_lists(
        &self,
        batches: &[engine::tree::list::ListBindBatch],
    ) -> Result<(), String> {
        let _budget = self.budget("list", 0);
        self.with_turn(|ctx| self.finish(&ctx, "list", dom::list::bind_lists(self, &ctx, batches)))
    }

    pub(in crate::player) fn run_updates(&self) -> Result<(), String> {
        self.check_exhausted()?;
        if !self.has_pending_reactive() {
            return Ok(());
        }
        let _budget = self.budget("reactive", 0);
        self.with_turn(|ctx| self.finish(&ctx, "reactive", reactive::flush(&ctx)))
    }

    pub(in crate::player) fn drain_jobs(&self) -> Result<(), String> {
        match self.drain() {
            Ok(()) => Ok(()),
            Err(_) if self.is_halted() => self.check_exhausted(),
            Err(_) => Err(self.record_fault("jobs", None)),
        }
    }

    pub(in crate::player) fn jobs_pending(&self) -> bool {
        !self.is_halted() && self.runtime.jobs_pending()
    }

    pub(in crate::player) fn tap_count(&self) -> usize {
        self.refs.borrow().routes.len()
    }

    pub(in crate::player) fn forget_ids(&self, ids: &[u64]) {
        for &id in ids {
            drivers::forget_node(self, engine::NodeId::from_raw(id));
        }
        {
            let mut refs = self.refs.borrow_mut();
            for &id in ids {
                self.dom.forget(engine::NodeId::from_raw(id));
                refs.images.remove(&engine::NodeId::from_raw(id));
                if let Some(mask) = refs.routes.remove(&id) {
                    for &(_, kind) in bindings::GESTURES {
                        if mask & (1_u128 << kind) != 0 {
                            refs.routed_counts[(kind % 32) as usize] -= 1;
                        }
                    }
                }
            }
            refs.keymaps.retain(|map| !ids.contains(&map.node.to_raw()));
            refs.scroll_thresholds
                .retain(|_, node| !ids.contains(&node.to_raw()));
        }
        canvas::forget_nodes(self, ids);
    }

    pub(in crate::player) fn image_observations(&self) -> Vec<engine::session::ImageObservation> {
        self.refs.borrow().images.values().cloned().collect()
    }

    pub(in crate::player) fn image_status(
        &self,
        observation: engine::session::ImageObservation,
        status: engine::session::ImageLoadStatus,
    ) -> Result<(), String> {
        use engine::session::ImageLoadStatus;
        let mut refs = self.refs.borrow_mut();
        let Some(current) = refs.images.get(&observation.node) else {
            return Ok(());
        };
        if current.generation != observation.generation || current.source != observation.source {
            return Ok(());
        }
        refs.images.remove(&observation.node);
        drop(refs);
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

    pub(in crate::player) fn image_prefetch_done(
        &self,
        source: &str,
        status: Result<(), (engine::session::ImageErrorCode, String)>,
    ) -> Result<(), String> {
        let Some(callbacks) = self.refs.borrow_mut().prefetches.remove(source) else {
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

    pub(in crate::player) fn image_cache_cleared(
        &self,
        scope: engine::session::ImageCacheScope,
    ) -> Result<(), String> {
        let callback = {
            let mut refs = self.refs.borrow_mut();
            refs.cache_clears
                .iter()
                .position(|(item, _)| *item == scope)
                .map(|index| refs.cache_clears.remove(index).1)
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

    pub(in crate::player) fn has_frame_request(&self) -> bool {
        self.wants_frame.get()
    }

    pub(in crate::player) fn take_wants_frame(&self) -> bool {
        self.wants_frame.replace(false)
    }

    pub(in crate::player) fn take_back_enabled(&self) -> Option<bool> {
        self.back_enabled.take()
    }

    pub(in crate::player) fn effective_frame_rate_policy(
        &self,
    ) -> Option<engine::session::FrameRatePolicy> {
        use engine::session::FrameRatePolicy;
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

    pub(in crate::player) fn settle_timelines(&self) -> Result<(), String> {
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

    pub(in crate::player) fn back_gesture(
        &self,
        event: engine::session::BackGesture,
    ) -> Result<bool, String> {
        use engine::session::BackGesture;
        let hook = self.refs.borrow().hooks.get("backGesture").cloned();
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

    pub(in crate::player) fn dispatch_back(&self, source: &'static str) -> Result<bool, String> {
        self.check_exhausted()?;
        if dom::top_overlay_event(self, "onCancel", None)? {
            return Ok(true);
        }
        let _budget = self.budget("back", 0);
        let callbacks = self.refs.borrow().backs.clone();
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

    pub(in crate::player) fn try_shortcut(&self, spec: &str) -> Result<bool, String> {
        self.commit_pending().map_err(|e| e.to_string())?;
        let _budget = self.budget("shortcut", 0);
        self.with_turn(|ctx| {
            let mut matches = Vec::new();
            {
                let refs = self.refs.borrow();
                let tree = self.inner().tree.borrow();
                let scope = tree.active_focus_scope();
                let mut current = tree.focused().or(scope);
                while !refs.keymaps.is_empty()
                    && let Some(node) = current
                {
                    for map in refs.keymaps.iter().rev().filter(|map| map.node == node) {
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

    pub(in crate::player) fn effective_dark(&self) -> bool {
        self.dom.dark.get().unwrap_or_else(|| {
            self.inner().platform.borrow().brightness == engine::session::Brightness::Dark
        })
    }

    pub(in crate::player) fn apply_settings(&self) -> Result<(), String> {
        let _budget = self.budget("settings", 0);
        self.with_turn(|ctx| self.finish(&ctx, "settings", self.refresh_native_signals(&ctx)))
    }

    pub(in crate::player) fn apply_window_metrics(&self) -> Result<(), String> {
        let _budget = self.budget("window metrics", 0);
        self.with_turn(|ctx| self.finish(&ctx, "window metrics", self.refresh_native_signals(&ctx)))
    }

    pub(in crate::player) fn set_clock(&self, mono: i64, paused: bool) {
        self.runtime.set_clock(mono);
        self.runtime.begin_timer_turn();
        self.paused.set(paused);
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

    pub(in crate::player) fn fire_timers(&self) -> Result<(), String> {
        self.check_exhausted()?;
        if self.paused.get() {
            return Ok(());
        }
        let mut result = Ok(());
        self.enter_script();
        let due = self.runtime.run_due_timers(|ctx, error| {
            self.keep_first_error(ctx, "timer", error, &mut result);
            !self.is_halted() && !self.runtime.extension().exhausted()
        });
        self.leave_script()?;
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

    pub(in crate::player) fn fire_raf(&self) -> Result<(), String> {
        self.check_exhausted()?;
        if self.paused.get() {
            return Ok(());
        }
        let _budget = self.budget("raf", 0);
        let mut output = Ok(());
        let turn = self.runtime.timer_turn();
        let now_ms = self.runtime.performance_now();
        self.enter_script();
        let result = (|| -> Result<(), String> {
            loop {
                let callback = poll_raf_timer(&mut self.raf.borrow_mut(), turn);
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
        self.leave_script()?;
        result?;
        self.raf.borrow_mut().retain(|timer| timer.active);
        output
    }

    pub(in crate::player) fn needs_frame(&self) -> bool {
        !self.is_halted()
            && !self.paused.get()
            && (self.raf.borrow().iter().any(|timer| timer.active)
                || self.runtime.due_timer_next_turn()
                || self.has_deferred())
    }

    pub(in crate::player) fn next_deadline(&self) -> Option<i64> {
        if self.is_halted() || self.paused.get() {
            return None;
        }
        let deadline = if matches!(
            self.inner.config.script_execution,
            engine::session::ScriptExecution::HeadlessTest
        ) {
            self.runtime.next_timer_ms()
        } else {
            self.runtime.next_deadline_ms()
        };
        deadline.filter(|deadline| *deadline > self.runtime.clock_ms())
    }
}
