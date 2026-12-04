//! UI callback turns and animation frames.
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
    pub(in crate::js::player) fn raw_pointer(
        &self,
        event: crate::input::PointerEvent,
    ) -> Result<bool, String> {
        use crate::input::Phase;
        let kind: u8 = match event.phase {
            Phase::Down => 24,
            Phase::Move => 25,
            Phase::Up => 26,
            Phase::Cancel => 27,
            Phase::Wheel => 13,
            _ => return Ok(false),
        };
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

    pub(in crate::js::player) fn route_event(
        &self,
        target: crate::tree::NodeId,
        kind: i32,
        pointer: Option<crate::input::PointerEvent>,
        key: Option<&str>,
        delta: [f64; 2],
    ) -> Result<bool, String> {
        use crate::input::{Button, Modifiers, PointerKind};
        if self.refs.borrow().routed_counts[kind as usize] == 0 {
            return Ok(false);
        }
        let direct = matches!(kind, 3..=5 | 11 | 12 | 18 | 19);
        let tree = self.inner().tree.borrow();
        let refs = self.refs.borrow();
        let mut capture = Vec::new();
        let mut bubble = Vec::new();
        let mut node = Some(target);
        while let Some(id) = node {
            let mut local = None;
            for (phase, listeners) in [(kind + 32, &mut capture), (kind, &mut bubble)] {
                if let Some(callback) = refs.callbacks.get(&(id.to_raw(), phase)) {
                    let coords = *local.get_or_insert_with(|| {
                        pointer
                            .and_then(|p| tree.pointer_local(id, p.x, p.y))
                            .unwrap_or_default()
                    });
                    listeners.push((id, coords, callback.clone()));
                }
            }
            node = if direct {
                None
            } else {
                tree.parent(id).ok().flatten()
            };
        }
        drop(refs);
        drop(tree);
        if capture.is_empty() && bubble.is_empty() {
            return Ok(false);
        }
        let _budget = self.budget(dispatch_kind(kind), target.to_raw());
        self.with(|ctx| {
            let run = || -> rquickjs::Result<bool> {
                let event = Object::new(ctx.clone())?;
                let stop = Rc::new(Cell::new(false));
                let prevent = Rc::new(Cell::new(false));
                for (name, flag) in [
                    ("stopPropagation", Rc::clone(&stop)),
                    ("preventDefault", Rc::clone(&prevent)),
                ] {
                    event.set(name, Function::new(ctx.clone(), move || flag.set(true))?)?;
                }
                let prevent_read = Rc::clone(&prevent);
                event.prop(
                    "defaultPrevented",
                    rquickjs::object::Accessor::new_get(move || prevent_read.get()).enumerable(),
                )?;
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
                    self.call(&ctx, &callback, args)?;
                    if stop.get() {
                        break;
                    }
                }
                Ok(prevent.get())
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
        let callbacks = self.refs.borrow().focus_changes.clone();
        if callbacks.is_empty() {
            return Ok(());
        }
        let _budget = self.budget("focusChange", 0);
        self.with(|ctx| {
            for (_, callback) in callbacks {
                self.listener_result(&ctx, self.call(&ctx, &callback, vec![]), "listener")?;
                if self.past_deadline() {
                    break;
                }
            }
            Ok(())
        })
    }

    pub(in crate::js::player) fn observes_scroll(&self, id: u64) -> bool {
        let refs = self.refs.borrow();
        refs.callbacks.contains_key(&(id, 15)) || refs.callbacks.contains_key(&(id, 22))
    }

    pub(in crate::js::player) fn dispatch(
        &self,
        id: u64,
        kind: i32,
        a: f64,
        b: f64,
    ) -> Result<(), String> {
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
        let callback = self.refs.borrow().callbacks.get(&(id, kind)).cloned();
        let Some(callback) = callback else {
            return Ok(());
        };
        self.with(|ctx| {
            let args = match kind {
                15 | 22 => vec![number(&ctx, a), number(&ctx, b)],
                17 | 20 => vec![number(&ctx, a)],
                _ => vec![],
            };
            self.listener_result(&ctx, self.call(&ctx, &callback, args), "listener")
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
        let callback = self.refs.borrow().callbacks.get(&(id, 20)).cloned();
        let Some(callback) = callback else {
            return Ok(());
        };
        self.with(|ctx| {
            let args = [scale, x, y].map(|value| number(&ctx, value)).to_vec();
            self.listener_result(&ctx, self.call(&ctx, &callback, args), "listener")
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
        let callback = self.refs.borrow().callbacks.get(&(id, 29)).cloned();
        let Some(callback) = callback else {
            return Ok(());
        };
        let (local_x, local_y) = self
            .inner()
            .tree
            .borrow()
            .pointer_local(crate::NodeId::from_raw(id), pointer.x, pointer.y)
            .unwrap_or_default();
        self.with(|ctx| {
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
                self.call(&ctx, &callback, vec![event.into_value()])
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
        let callback = self.refs.borrow().callbacks.get(&(id, 30)).cloned();
        let Some(callback) = callback else {
            return Ok(());
        };
        let (local_x, local_y) = self
            .inner()
            .tree
            .borrow()
            .pointer_local(crate::NodeId::from_raw(id), x, y)
            .unwrap_or_default();
        self.with(|ctx| {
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
                self.call(&ctx, &callback, vec![event.into_value()])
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
        let callback = node.and_then(|id| self.refs.borrow().callbacks.get(&(id, 8)).cloned());
        if let Some(callback) = callback {
            let _budget = self.budget("input", node.unwrap_or_default());
            let handled = self.with(|ctx| {
                let result = action
                    .into_js(&ctx)
                    .and_then(|key| self.call(&ctx, &callback, vec![key]));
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
        let callback = self.refs.borrow().callbacks.get(&(node, 31)).cloned();
        let Some(callback) = callback else {
            return Ok(false);
        };
        let _budget = self.budget("imeAction", node);
        self.with(|ctx| {
            let result = action
                .name()
                .into_js(&ctx)
                .and_then(|value| self.call(&ctx, &callback, vec![value]));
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
        let callback = self.refs.borrow().callbacks.get(&(id, kind)).cloned();
        let Some(callback) = callback else {
            return Ok(());
        };
        self.with(|ctx| {
            let value = text.map_or_else(|| Ok(Value::new_null(ctx.clone())), |s| s.into_js(&ctx));
            let result = value.and_then(|value| {
                let mut args = vec![value];
                if let Some((start, end, compose_start, compose_end)) = span {
                    args.extend([start, end, compose_start, compose_end].map(|v| number(&ctx, v)));
                }
                self.call(&ctx, &callback, args)
            });
            self.listener_result(&ctx, result, "input")
        })
    }

    fn hook_turn(
        &self,
        name: &'static str,
        values: impl for<'js> FnOnce(&Ctx<'js>) -> Vec<Value<'js>>,
    ) -> Result<(), String> {
        let _budget = self.budget(name, 0);
        let hook = self.refs.borrow().hooks.get(name).cloned();
        let Some(hook) = hook else {
            return Ok(());
        };
        self.with(|ctx| {
            self.finish(&ctx, name, self.call(&ctx, &hook, values(&ctx)))
                .map(|_| ())
        })
    }

    pub(in crate::js::player) fn frame(&self, target: f64, interval: f64) -> Result<(), String> {
        self.hook_turn("frame", |ctx| {
            vec![number(ctx, target), number(ctx, interval)]
        })
    }

    pub(in crate::js::player) fn layout_due(
        &self,
        tree: &crate::tree::Tree,
        changed: bool,
    ) -> bool {
        let mut refs = self.refs.borrow_mut();
        if !refs.hooks.contains_key("layout") {
            return false;
        }
        let Some(watch) = &mut refs.layout_watch else {
            return changed;
        };
        let viewport = Some(tree.viewport_size());
        let mut notify = watch.viewport != viewport;
        watch.viewport = viewport;
        for (node, previous) in &mut watch.nodes {
            let current = tree.rect(*node).ok();
            notify |= *previous != current;
            *previous = current;
        }
        notify
    }

    pub(in crate::js::player) fn rect_changes(
        &self,
        changes: &[(crate::tree::NodeId, crate::tree::NodeRectChange)],
    ) -> Result<(), String> {
        let Some(callback) = self.refs.borrow().hooks.get("rectChanges").cloned() else {
            return Ok(());
        };
        let _budget = self.budget("rectChanges", 0);
        self.with(|ctx| {
            let result = (|| {
                let entries = rquickjs::Array::new(ctx.clone())?;
                for (i, (id, rect)) in changes.iter().enumerate() {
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
                    entries.set(i, item)?;
                }
                self.call(&ctx, &callback, vec![entries.into_value()])
            })();
            self.listener_result(&ctx, result, "rectChanges")
        })
    }

    pub(in crate::js::player) fn layout(&self) -> Result<(), String> {
        self.hook_turn("layout", |_| vec![])
    }

    pub(in crate::js::player) fn memory_pressure(&self) -> Result<(), String> {
        self.hook_turn("memoryPressure", |_| vec![])
    }

    pub(in crate::js::player) fn scroll_threshold(
        &self,
        id: u32,
        active: bool,
    ) -> Result<(), String> {
        self.hook_turn("scrollThreshold", |ctx| {
            vec![number(ctx, id), Value::new_bool(ctx.clone(), active)]
        })
    }

    pub(in crate::js::player) fn scroll_state(
        &self,
        id: u64,
        phase: crate::motion::ScrollPhase,
        velocity: (f32, f32),
        offset: (f32, f32),
    ) -> Result<(), String> {
        self.hook_turn("scroll", |ctx| {
            vec![
                number(ctx, id as f64),
                number(ctx, phase.code()),
                number(ctx, velocity.0),
                number(ctx, velocity.1),
                number(ctx, offset.0),
                number(ctx, offset.1),
            ]
        })
    }

    pub(in crate::js::player) fn driver(
        &self,
        event: &crate::tree::list::DriverEvent,
    ) -> Result<(), String> {
        use crate::tree::list::{DriverEvent, ListOp};

        let _budget = self.budget("driver", 0);
        let Some(hook) = self.refs.borrow().hooks.get("driver").cloned() else {
            return Ok(());
        };
        let (kind, id, tag) = match event {
            DriverEvent::ListOp { id, .. } => (1, id, 1),
            DriverEvent::ListChrome { id, .. } => (1, id, 2),
            DriverEvent::EndReached { id } => (1, id, 3),
            DriverEvent::Refresh { id } => (2, id, 5),
        };
        let mut scalars = [0.0; 8];
        let (key, extra) = match event {
            DriverEvent::ListOp { op, .. } => match op {
                ListOp::Detach { key } => {
                    scalars[0] = 1.0;
                    (key.as_str(), "")
                }
                ListOp::Adopt { key, ty, index } => {
                    scalars[0] = 2.0;
                    scalars[1] = f64::from(i32::try_from(*index).unwrap_or(0));
                    (key.as_str(), ty.as_str())
                }
                ListOp::Set { key, index } => {
                    scalars[0] = 3.0;
                    scalars[1] = f64::from(i32::try_from(*index).unwrap_or(0));
                    (key.as_str(), "")
                }
                ListOp::Place { key, before } => {
                    scalars[0] = 4.0;
                    (key.as_str(), before.as_str())
                }
            },
            DriverEvent::ListChrome { chrome, .. } => {
                let flags = u8::from(chrome.thumb_on) | (u8::from(chrome.h_on) << 1);
                scalars = [
                    f64::from(flags),
                    f64::from(chrome.pin_index),
                    f64::from(chrome.thumb_len),
                    f64::from(chrome.thumb_off),
                    f64::from(chrome.h_len),
                    f64::from(chrome.h_off),
                    f64::from(chrome.pin_y),
                    f64::from(chrome.extent),
                ];
                (chrome.pin_key.as_str(), "")
            }
            DriverEvent::EndReached { .. } | DriverEvent::Refresh { .. } => ("", ""),
        };
        self.with(|ctx| {
            let result = (|| {
                let mut args = vec![
                    number(&ctx, kind),
                    number(&ctx, id.index),
                    number(&ctx, id.generation),
                    number(&ctx, tag),
                ];
                args.extend(scalars.map(|value| number(&ctx, value)));
                args.push(key.into_js(&ctx)?);
                args.push(extra.into_js(&ctx)?);
                self.call(&ctx, &hook, args)
            })();
            self.finish(&ctx, "driver", result).map(|_| ())
        })
    }

    pub(in crate::js::player) fn run_updates(&self) -> Result<(), String> {
        let _budget = self.budget("reactive", 0);
        self.reactive_failed.set(false);
        self.with(|ctx| {
            self.api(&ctx, false, "_beginMutationBatch", vec![])
                .map_err(|error| self.stash_fault(&ctx, "reactive", error))?;
            self.inner().graph.run_updates(reactive::JsEval);
            let limit_reached = self.inner().graph.take_cycle_exceeded();
            self.api(&ctx, false, "_endMutationBatch", vec![])
                .map_err(|error| self.stash_fault(&ctx, "reactive", error))?;
            if limit_reached {
                let error = rquickjs::Exception::throw_range(
                    &ctx,
                    "reactive flush exceeded execution limit",
                );
                return Err(self.stash_fault(&ctx, "reactive", error));
            }
            Ok::<_, String>(())
        })?;
        if self.reactive_failed.get() {
            Err(self.record_fault("reactive", None))
        } else {
            Ok(())
        }
    }

    pub(in crate::js::player) fn drain_jobs(&self) -> Result<(), String> {
        self.drain().map_err(|_| self.record_fault("jobs", None))
    }

    pub(in crate::js::player) fn jobs_pending(&self) -> bool {
        self.runtime.jobs_pending()
    }

    pub(in crate::js::player) fn tap_count(&self) -> usize {
        self.refs
            .borrow()
            .callbacks
            .keys()
            .map(|(id, _)| *id)
            .collect::<std::collections::HashSet<_>>()
            .len()
    }

    pub(in crate::js::player) fn forget_ids(&self, ids: &[u64]) {
        {
            let mut refs = self.refs.borrow_mut();
            for &id in ids {
                refs.images.remove(&crate::NodeId::from_raw(id));
                for &(_, kind) in bindings::GESTURES {
                    if refs.callbacks.remove(&(id, kind)).is_some() {
                        refs.routed_counts[(kind % 32) as usize] -= 1;
                    }
                }
            }
            refs.keymaps.retain(|map| !ids.contains(&map.node.to_raw()));
            refs.motions.retain(|(_, id, _, _)| !ids.contains(id));
        }
        canvas::forget_nodes(self, ids);
    }

    pub(in crate::js::player) fn image_observations(
        &self,
    ) -> Vec<crate::session::ImageObservation> {
        self.refs
            .borrow()
            .images
            .values()
            .map(|(entry, _)| entry.clone())
            .collect()
    }

    pub(in crate::js::player) fn image_status(
        &self,
        observation: crate::session::ImageObservation,
        status: crate::session::ImageLoadStatus,
    ) -> Result<(), String> {
        use crate::session::ImageLoadStatus;
        let mut refs = self.refs.borrow_mut();
        let Some((current, _)) = refs.images.get(&observation.node) else {
            return Ok(());
        };
        if current.generation != observation.generation || current.source != observation.source {
            return Ok(());
        }
        let Some((_, callback)) = refs.images.remove(&observation.node) else {
            return Ok(());
        };
        drop(refs);
        let _budget = self.budget("image", observation.node.to_raw());
        self.with(|ctx| {
            let result = (|| {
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
                self.call(&ctx, &callback, vec![event.into_value()])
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
        self.with(|ctx| {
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
        self.with(|ctx| {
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
        self.with(|ctx| {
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
        let _budget = self.budget("back", 0);
        let callbacks = self.refs.borrow().backs.clone();
        self.with(|ctx| {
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
        let _budget = self.budget("shortcut", 0);
        let mut matches = Vec::new();
        let scope = {
            let refs = self.refs.borrow();
            let tree = self.inner().tree.borrow();
            let scope = tree.active_focus_scope();
            let mut current = tree.focused().or(scope);
            while !refs.keymaps.is_empty()
                && let Some(node) = current
            {
                for map in refs.keymaps.iter().rev().filter(|map| map.node == node) {
                    if let Some(action) = map.bindings.get(spec) {
                        matches.push((map.callback.clone(), action.clone()));
                    }
                }
                if Some(node) == scope {
                    break;
                }
                current = tree.parent(node).ok().flatten();
            }
            scope
        };
        for (callback, action) in matches {
            let handled = self.with(|ctx| {
                let result = action
                    .into_js(&ctx)
                    .and_then(|arg| self.call(&ctx, &callback, vec![arg]));
                match result {
                    Ok(value) => Ok(value.as_bool() != Some(false)),
                    Err(e) => self.listener_result(&ctx, Err(e), "keymap").map(|()| true),
                }
            })?;
            if handled {
                return Ok(true);
            }
        }
        if scope.is_some() {
            return Ok(false);
        }
        let callback = self
            .refs
            .borrow()
            .shortcuts
            .iter()
            .find(|(s, _)| *s == spec)
            .map(|(_, f)| f.clone());
        let Some(callback) = callback else {
            return Ok(false);
        };
        self.with(|ctx| {
            self.listener_result(&ctx, self.call(&ctx, &callback, vec![]), "listener")?;
            Ok(true)
        })
    }

    pub(in crate::js::player) fn apply_settings(&self) -> Result<(), String> {
        let _budget = self.budget("settings", 0);
        let callbacks = self.refs.borrow().settings.clone();
        self.with(|ctx| {
            let result = bindings::settings(self, &ctx).and_then(|settings| {
                for (_, callback) in callbacks {
                    self.call(&ctx, &callback, vec![settings.clone()])?;
                }
                Ok(())
            });
            self.finish(&ctx, "input", result)
        })
    }

    pub(in crate::js::player) fn apply_window_metrics(
        &self,
        source: &'static str,
    ) -> Result<(), String> {
        let callbacks = self.refs.borrow().window_metrics.clone();
        if callbacks.is_empty() {
            return Ok(());
        }
        let _budget = self.budget("window metrics", 0);
        self.with(|ctx| {
            let result = bindings::window_metrics(self, &ctx).and_then(|metrics| {
                for (_, callback) in callbacks {
                    self.call(&ctx, &callback, vec![metrics.clone()])?;
                }
                Ok(())
            });
            self.finish(&ctx, source, result)
        })
    }

    pub(in crate::js::player) fn motion_end(&self, node: u64, prop: &str) -> Result<(), String> {
        let _budget = self.budget("motion", node);
        let callbacks: Vec<_> = self
            .refs
            .borrow()
            .motions
            .iter()
            .filter(|(_, n, p, _)| *n == node && *p == prop)
            .map(|(_, _, _, f)| f.clone())
            .collect();
        self.with(|ctx| {
            let mut result = Ok(());
            for callback in callbacks {
                if let Err(error) = self.call(&ctx, &callback, vec![]) {
                    self.keep_first_error(&ctx, "motion", error, &mut result);
                }
            }
            result
        })
    }

    pub(in crate::js::player) fn timing_ends(
        &self,
        ends: &[(
            crate::scene::CompositorTrackId,
            crate::NodeId,
            crate::motion::AnimProp,
        )],
    ) -> Result<(), String> {
        let mut callbacks = Vec::new();
        {
            let tree = self.inner().tree.borrow();
            self.refs
                .borrow_mut()
                .timing_end
                .retain(|(track, callback)| {
                    let finished = ends.iter().any(|(id, _, _)| id == track);
                    if finished || !tree.has_motion(*track) {
                        callbacks.push((callback.clone(), finished));
                        false
                    } else {
                        true
                    }
                });
        }
        if callbacks.is_empty() {
            return Ok(());
        }
        let _budget = self.budget("motion", 0);
        self.with(|ctx| {
            let mut first = Ok(());
            for (callback, finished) in callbacks {
                let status = if finished { "finished" } else { "cancelled" };
                if let Err(error) = status
                    .into_js(&ctx)
                    .and_then(|value| self.call(&ctx, &callback, vec![value]))
                {
                    self.keep_first_error(&ctx, "motion", error, &mut first);
                }
            }
            first
        })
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
        if result.is_ok() {
            *result = Err(self.stash_fault(ctx, source, error));
        } else if ctx.has_exception() {
            drop(ctx.catch());
        }
    }

    pub(in crate::js::player) fn fire_timers(&self) -> Result<(), String> {
        if self.paused.get() {
            return Ok(());
        }
        let mut result = Ok(());
        let due = self.runtime.run_due_timers(|ctx, error| {
            self.keep_first_error(ctx, "timer", error, &mut result);
            true
        });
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
        if self.paused.get() {
            return Ok(());
        }
        let _budget = self.budget("raf", 0);
        let mut output = Ok(());
        let turn = self.runtime.timer_turn();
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
            self.with(|ctx| {
                let result = arguments
                    .into_iter()
                    .map(|value| value.restore(&ctx))
                    .collect::<rquickjs::Result<Vec<_>>>()
                    .and_then(|values| self.call(&ctx, &function, values));
                if let Err(error) = result {
                    self.keep_first_error(&ctx, "timer", error, &mut output);
                }
            });
        }
        self.raf.borrow_mut().retain(|timer| timer.active);
        output
    }

    pub(in crate::js::player) fn needs_frame(&self) -> bool {
        !self.paused.get()
            && (self.raf.borrow().iter().any(|timer| timer.active)
                || self.runtime.due_timer_next_turn())
    }

    pub(in crate::js::player) fn next_deadline(&self) -> Option<i64> {
        if self.paused.get() {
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
