//! UI callback turns and animation frames.
use super::dom::{
    node::{self, HandlerId},
    raw,
};
use super::*;
use rquickjs::{FromJs, qjs};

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

#[expect(
    unsafe_code,
    reason = "borrows the event's private GC-traced flags from function data"
)]
unsafe extern "C" fn event_flag(
    cx: *mut qjs::JSContext,
    _this: qjs::JSValue,
    _argc: std::ffi::c_int,
    _args: *mut qjs::JSValue,
    magic: std::ffi::c_int,
    captures: *mut qjs::JSValue,
) -> qjs::JSValue {
    // SAFETY: the three flag methods all own a single null-prototype object.
    unsafe {
        raw::enter(cx, 0, std::ptr::null_mut(), |frame| {
            let context = frame.context;
            let atom = frame
                .host
                .dom
                .fixed_atom(if magic == 0 { "stopped" } else { "prevented" });
            if magic == 2 {
                let flag = context.get(*captures, atom)?;
                Ok(qjs::JS_MKVAL(
                    qjs::JS_TAG_BOOL,
                    i32::from(context.to_bool(flag.raw())?),
                ))
            } else {
                context.define(*captures, atom, qjs::JS_MKVAL(qjs::JS_TAG_BOOL, 1))?;
                Ok(qjs::JS_UNDEFINED)
            }
        })
    }
}

impl Host {
    pub(in crate::js::player) fn raw_pointer(
        &self,
        event: crate::input::PointerEvent,
    ) -> Result<bool, String> {
        use crate::input::Phase;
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
                let mut path = crate::input::HitPath::default();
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

    #[expect(
        unsafe_code,
        reason = "the event and getter are live and the descriptor takes one owned getter"
    )]
    pub(in crate::js::player) fn route_event(
        &self,
        target: crate::tree::NodeId,
        kind: i32,
        pointer: Option<crate::input::PointerEvent>,
        key: Option<&str>,
        delta: [f64; 2],
    ) -> Result<bool, String> {
        use crate::input::{Button, Modifiers, PointerKind};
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
            let run = || -> rquickjs::Result<bool> {
                let event = Object::new(ctx.clone())?;
                let context = raw::Context::from_ctx(&ctx);
                let flags = context.null_object()?;
                let stopped = self.dom.fixed_atom("stopped");
                let prevented = self.dom.fixed_atom("prevented");
                for (name, action) in [("stopPropagation", 0), ("preventDefault", 1)] {
                    let method = context.function(event_flag, action, &mut [flags.raw()])?;
                    event.set(name, context.wrap(&ctx, method.raw()))?;
                }
                let getter = context.function(event_flag, 2, &mut [flags.raw()])?;
                // SAFETY: the event and getter are live and the descriptor takes one owned getter.
                let status = unsafe {
                    qjs::JS_DefinePropertyGetSet(
                        context.cx,
                        event.as_raw(),
                        self.dom.fixed_atom("defaultPrevented"),
                        getter.take(),
                        qjs::JS_UNDEFINED,
                        qjs::JS_PROP_ENUMERABLE as i32,
                    )
                };
                if status < 0 {
                    return Err(rquickjs::Error::Exception);
                }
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
                    event.set("cancelled", p.phase == crate::input::Phase::Cancel)?;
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
                    if context.to_bool(context.get(flags.raw(), stopped)?.raw())? {
                        break;
                    }
                }
                context.to_bool(context.get(flags.raw(), prevented)?.raw())
            };
            match run() {
                Ok(prevented) => Ok(prevented),
                Err(e) => self
                    .listener_result(&ctx, Err(e), "listener")
                    .map(|()| false),
            }
        })
    }

    pub(in crate::js::player) fn observes_frame(&self) -> bool {
        self.refs.borrow().hooks.contains_key("frame")
    }

    pub(in crate::js::player) fn focus_changed(&self) -> Result<(), String> {
        self.check_exhausted()?;
        let _budget = self.budget("focusChange", 0);
        self.with_turn(|ctx| self.finish(&ctx, "focus", protocol::update_ime(self, &ctx)))
    }

    pub(in crate::js::player) fn observes_scroll(&self, id: u64) -> bool {
        bindings::has_route(self, id, 15) || bindings::has_route(self, id, 22)
    }

    pub(in crate::js::player) fn dispatch(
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
                .route_event(crate::NodeId::from_raw(id), kind, sample, None, [a, b])
                .map(|_| ());
        }
        if matches!(kind, 0 | 11 | 12 | 13 | 14) {
            return self
                .route_event(
                    crate::tree::NodeId::from_raw(id),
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
                crate::NodeId::from_raw(id),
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

    pub(in crate::js::player) fn dispatch_zoom(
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
                crate::NodeId::from_raw(id),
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

    pub(in crate::js::player) fn dispatch_swipe(
        &self,
        id: u64,
        direction: crate::input::SwipeDirection,
        vx: f32,
        vy: f32,
        pointer: crate::input::PointerEvent,
    ) -> Result<(), String> {
        let _budget = self.budget("swipe", id);
        let (local_x, local_y) = self
            .inner()
            .tree
            .borrow()
            .pointer_local(crate::NodeId::from_raw(id), pointer.x, pointer.y)
            .unwrap_or_default();
        self.with_turn(|ctx| {
            let Some(callback) = node::handler(
                self,
                &ctx,
                crate::NodeId::from_raw(id),
                HandlerId::Route(29),
            ) else {
                return Ok(());
            };
            let run = || -> rquickjs::Result<Value<'_>> {
                let event = Object::new(ctx.clone())?;
                event.set("target", id as f64)?;
                event.set("currentTarget", id as f64)?;
                event.set("pointerId", pointer.pointer.0 as f64)?;
                event.set(
                    "pointerType",
                    match pointer.kind {
                        crate::input::PointerKind::Mouse => "mouse",
                        crate::input::PointerKind::Touch => "touch",
                        crate::input::PointerKind::Pen => "pen",
                        crate::input::PointerKind::Trackpad => "trackpad",
                    },
                )?;
                event.set("sceneX", pointer.x)?;
                event.set("sceneY", pointer.y)?;
                event.set("localX", local_x)?;
                event.set("localY", local_y)?;
                event.set("direction", direction.name())?;
                event.set("vx", vx)?;
                event.set("vy", vy)?;
                event.set("cancelled", pointer.phase == crate::input::Phase::Cancel)?;
                self.call_node_listener(&ctx, &callback, vec![event.into_value()])
            };
            self.listener_result(&ctx, run(), "listener")
        })
    }

    #[expect(clippy::too_many_arguments, reason = "rotate gesture fields")]
    pub(in crate::js::player) fn dispatch_rotate(
        &self,
        id: u64,
        angle: f32,
        delta: f32,
        x: f32,
        y: f32,
        phase: crate::input::Phase,
        pointer: crate::input::PointerEvent,
    ) -> Result<(), String> {
        let _budget = self.budget("rotate", id);
        let (local_x, local_y) = self
            .inner()
            .tree
            .borrow()
            .pointer_local(crate::NodeId::from_raw(id), x, y)
            .unwrap_or_default();
        self.with_turn(|ctx| {
            let Some(callback) = node::handler(
                self,
                &ctx,
                crate::NodeId::from_raw(id),
                HandlerId::Route(30),
            ) else {
                return Ok(());
            };
            let run = || -> rquickjs::Result<Value<'_>> {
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
                        crate::input::Phase::Down => "begin",
                        crate::input::Phase::Move => "change",
                        crate::input::Phase::Up => "end",
                        crate::input::Phase::Cancel => "cancel",
                        _ => "change",
                    },
                )?;
                event.set("cancelled", phase == crate::input::Phase::Cancel)?;
                self.call_node_listener(&ctx, &callback, vec![event.into_value()])
            };
            self.listener_result(&ctx, run(), "listener")
        })
    }

    pub(in crate::js::player) fn edit_shortcut(
        &self,
        node: Option<u64>,
        action: &str,
        shortcut: &str,
    ) -> Result<(), String> {
        if let Some(id) = node {
            let _budget = self.budget("input", id);
            let handled = self.with_turn(|ctx| {
                let Some(callback) =
                    node::handler(self, &ctx, crate::NodeId::from_raw(id), HandlerId::Route(8))
                else {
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

    pub(in crate::js::player) fn ime_action(
        &self,
        node: u64,
        action: crate::session::TextInputAction,
    ) -> Result<bool, String> {
        let _budget = self.budget("imeAction", node);
        self.with_turn(|ctx| {
            let node = crate::NodeId::from_raw(node);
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

    pub(in crate::js::player) fn dispatch_input(
        &self,
        id: u64,
        kind: i32,
        text: Option<&str>,
        span: Option<(i32, i32, i32, i32)>,
    ) -> Result<(), String> {
        let _budget = self.budget(dispatch_kind(kind), id);
        self.with_turn(|ctx| {
            let id = crate::NodeId::from_raw(id);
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
        id: crate::NodeId,
    ) -> rquickjs::Result<Value<'js>> {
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
            let input = node::lookup(self, ctx, id)?;
            let previous = node::input_last_text(self, &input);
            if previous.as_deref() != Some(&snapshot.text) {
                node::set_input_last_text(self, &input, snapshot.text.clone());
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

    pub(in crate::js::player) fn frame(&self, target: f64, interval: f64) -> Result<(), String> {
        self.hook_turn("frame", |ctx| {
            vec![number(ctx, target), number(ctx, interval)]
        })
    }

    pub(in crate::js::player) fn observes_layout(&self) -> bool {
        self.refs.borrow().hooks.contains_key("layout")
    }

    pub(in crate::js::player) fn rect_changes(
        &self,
        changes: &[(crate::tree::NodeId, crate::tree::NodeRectChange)],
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

    pub(in crate::js::player) fn layout(&self) -> Result<(), String> {
        self.hook_turn("layout", |_| vec![])
    }

    pub(in crate::js::player) fn memory_pressure(&self) -> Result<(), String> {
        self.with_turn(|ctx| {
            self.finish(&ctx, "memoryPressure", reactive::collect_and_compact(&ctx))
        })
    }

    pub(in crate::js::player) fn run_idle_gc(&self) -> Result<(), String> {
        self.with_turn(|ctx| self.finish(&ctx, "idleGc", reactive::collect_and_compact(&ctx)))
    }

    pub(in crate::js::player) fn scroll_threshold(
        &self,
        id: u32,
        active: bool,
    ) -> Result<(), String> {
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

    pub(in crate::js::player) fn driver_batch(
        &self,
        events: &[crate::tree::list::DriverEvent],
    ) -> Result<(), String> {
        if events.is_empty() {
            return Ok(());
        }
        let _budget = self.budget("driver", 0);
        self.with_turn(|ctx| self.finish(&ctx, "driver", dom::list::events(self, &ctx, events)))
    }

    pub(in crate::js::player) fn bind_lists(
        &self,
        batches: &[crate::tree::list::ListBindBatch],
    ) -> Result<(), String> {
        let _budget = self.budget("list", 0);
        self.with_turn(|ctx| self.finish(&ctx, "list", dom::list::bind_lists(self, &ctx, batches)))
    }

    pub(in crate::js::player) fn run_updates(&self) -> Result<(), String> {
        self.check_exhausted()?;
        if !self.has_pending_reactive() {
            return Ok(());
        }
        let _budget = self.budget("reactive", 0);
        self.with_turn(|ctx| self.finish(&ctx, "reactive", reactive::flush(&ctx)))
    }

    pub(in crate::js::player) fn drain_jobs(&self) -> Result<(), String> {
        match self.drain() {
            Ok(()) => Ok(()),
            Err(_) if self.is_halted() => self.check_exhausted(),
            Err(_) => Err(self.record_fault("jobs", None)),
        }
    }

    pub(in crate::js::player) fn jobs_pending(&self) -> bool {
        !self.is_halted() && self.runtime.jobs_pending()
    }

    pub(in crate::js::player) fn tap_count(&self) -> usize {
        self.refs.borrow().routes.len()
    }

    pub(in crate::js::player) fn forget_ids(&self, ids: &[u64]) {
        for &id in ids {
            drivers::forget_node(self, crate::NodeId::from_raw(id));
        }
        {
            let mut refs = self.refs.borrow_mut();
            for &id in ids {
                self.dom.forget(crate::NodeId::from_raw(id));
                refs.images.remove(&crate::NodeId::from_raw(id));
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

    pub(in crate::js::player) fn image_observations(
        &self,
    ) -> Vec<crate::session::ImageObservation> {
        self.refs.borrow().images.values().cloned().collect()
    }

    pub(in crate::js::player) fn image_status(
        &self,
        observation: crate::session::ImageObservation,
        status: crate::session::ImageLoadStatus,
    ) -> Result<(), String> {
        use crate::session::ImageLoadStatus;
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

    pub(in crate::js::player) fn image_prefetch_done(
        &self,
        source: &str,
        status: Result<(), (crate::session::ImageErrorCode, String)>,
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
                            rquickjs::String::from_str(ctx.clone(), code.as_str())?.into_value(),
                            rquickjs::String::from_str(ctx.clone(), message)?.into_value(),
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

    pub(in crate::js::player) fn image_cache_cleared(
        &self,
        scope: crate::session::ImageCacheScope,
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

    pub(in crate::js::player) fn has_frame_request(&self) -> bool {
        self.wants_frame.get()
    }

    pub(in crate::js::player) fn take_wants_frame(&self) -> bool {
        self.wants_frame.replace(false)
    }

    pub(in crate::js::player) fn take_back_enabled(&self) -> Option<bool> {
        self.back_enabled.take()
    }

    pub(in crate::js::player) fn back_gesture(
        &self,
        event: crate::session::BackGesture,
    ) -> Result<bool, String> {
        use crate::session::BackGesture;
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

    pub(in crate::js::player) fn dispatch_back(
        &self,
        source: &'static str,
    ) -> Result<bool, String> {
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
                    .and_then(|v| rquickjs::Coerced::<bool>::from_js(&ctx, v));
                if self.finish(&ctx, source, result)?.0 {
                    return Ok(true);
                }
            }
            Ok(false)
        })
    }

    pub(in crate::js::player) fn try_shortcut(&self, spec: &str) -> Result<bool, String> {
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

    pub(in crate::js::player) fn effective_dark(&self) -> bool {
        self.dom.dark.get().unwrap_or_else(|| {
            self.inner().platform.borrow().brightness == crate::session::Brightness::Dark
        })
    }

    pub(in crate::js::player) fn apply_settings(&self) -> Result<(), String> {
        let _budget = self.budget("settings", 0);
        self.with_turn(|ctx| self.finish(&ctx, "settings", self.refresh_native_signals(&ctx)))
    }

    pub(in crate::js::player) fn apply_window_metrics(&self) -> Result<(), String> {
        let _budget = self.budget("window metrics", 0);
        self.with_turn(|ctx| self.finish(&ctx, "window metrics", self.refresh_native_signals(&ctx)))
    }

    pub(in crate::js::player) fn set_clock(&self, mono: i64, paused: bool) {
        self.runtime.set_clock(mono);
        self.runtime.begin_timer_turn();
        self.paused.set(paused);
    }

    fn keep_first_error(
        &self,
        ctx: &Ctx<'_>,
        source: &'static str,
        error: rquickjs::Error,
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

    pub(in crate::js::player) fn fire_timers(&self) -> Result<(), String> {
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

    pub(in crate::js::player) fn fire_raf(&self) -> Result<(), String> {
        self.check_exhausted()?;
        if self.paused.get() {
            return Ok(());
        }
        let _budget = self.budget("raf", 0);
        let mut output = Ok(());
        let turn = self.runtime.timer_turn();
        self.enter_script();
        let result = (|| -> Result<(), String> {
            loop {
                let callback = javascript::runtime::extension::poll_timer(
                    &mut self.raf.borrow_mut(),
                    true,
                    turn,
                    0,
                );
                let Some((function, arguments)) = callback else {
                    break;
                };
                self.with_turn(|ctx| {
                    let result = arguments
                        .into_iter()
                        .map(|value| value.restore(&ctx))
                        .collect::<rquickjs::Result<Vec<_>>>()
                        .and_then(|values| self.call(&ctx, &function, values));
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

    pub(in crate::js::player) fn needs_frame(&self) -> bool {
        !self.is_halted()
            && !self.paused.get()
            && (self.raf.borrow().iter().any(|timer| timer.active)
                || self.runtime.due_timer_next_turn()
                || self.has_deferred())
    }

    pub(in crate::js::player) fn next_deadline(&self) -> Option<i64> {
        if self.is_halted() || self.paused.get() {
            return None;
        }
        let deadline = if matches!(
            self.inner.config.script_execution,
            crate::session::ScriptExecution::HeadlessTest
        ) {
            self.runtime.next_timer_ms()
        } else {
            self.runtime.next_deadline_ms()
        };
        deadline.filter(|deadline| *deadline > self.runtime.clock_ms())
    }
}
