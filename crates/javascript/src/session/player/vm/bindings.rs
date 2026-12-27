//! JavaScript argument decoding and scene admission.
use super::*;
use impasto::ui::tree::ops::Op;

mod scene;

use super::js::{self, Array, Coerced, FromJs, Rest};
use impasto::ui::input::{EventKind, EventPhase};
use impasto::ui::tree::{DragClaim, NodeId};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(in crate::session::player::vm) enum RouteVariant {
    Bubble,
    Capture,
    /// `onPointerEnter` / `onPointerLeave` alias sharing `Hover` / `Leave` in the engine.
    PointerAlias,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(in crate::session::player::vm) struct EventRoute {
    pub(in crate::session::player::vm) kind: EventKind,
    pub(in crate::session::player::vm) variant: RouteVariant,
}

impl EventRoute {
    pub(in crate::session::player::vm) const fn bubble(kind: EventKind) -> Self {
        Self {
            kind,
            variant: RouteVariant::Bubble,
        }
    }

    pub(in crate::session::player::vm) const fn capture(kind: EventKind) -> Self {
        Self {
            kind,
            variant: RouteVariant::Capture,
        }
    }

    pub(in crate::session::player::vm) const fn pointer_alias(kind: EventKind) -> Self {
        Self {
            kind,
            variant: RouteVariant::PointerAlias,
        }
    }

    pub(in crate::session::player::vm) const fn engine_phase(self) -> EventPhase {
        match self.variant {
            RouteVariant::Capture => EventPhase::Capture,
            RouteVariant::Bubble | RouteVariant::PointerAlias => EventPhase::Bubble,
        }
    }

    pub(in crate::session::player::vm) const fn bit(self) -> u128 {
        let offset = match self.variant {
            RouteVariant::Bubble => 0,
            RouteVariant::Capture => 32,
            RouteVariant::PointerAlias => 64,
        };
        1_u128 << (offset + self.kind as u32)
    }

    pub(in crate::session::player::vm) const fn alternate_pointer_route(self) -> Option<Self> {
        match (self.kind, self.variant) {
            (EventKind::Hover | EventKind::Leave, RouteVariant::Bubble) => {
                Some(Self::pointer_alias(self.kind))
            }
            (EventKind::Hover | EventKind::Leave, RouteVariant::PointerAlias) => {
                Some(Self::bubble(self.kind))
            }
            _ => None,
        }
    }
}

pub(super) const fn pointer_alias(kind: EventKind) -> Option<EventRoute> {
    match kind {
        EventKind::Hover | EventKind::Leave => Some(EventRoute::pointer_alias(kind)),
        _ => None,
    }
}

pub(super) const GESTURES: &[(&str, EventRoute)] = &[
    ("onClick", EventRoute::bubble(EventKind::Click)),
    ("onPress", EventRoute::bubble(EventKind::Press)),
    ("onRelease", EventRoute::bubble(EventKind::Release)),
    ("onDragBegin", EventRoute::bubble(EventKind::DragBegin)),
    ("onDragBy", EventRoute::bubble(EventKind::DragBy)),
    ("onDragEnd", EventRoute::bubble(EventKind::DragEnd)),
    ("onFocus", EventRoute::bubble(EventKind::Focus)),
    ("onBlur", EventRoute::bubble(EventKind::Blur)),
    ("onKey", EventRoute::bubble(EventKind::Key)),
    ("onText", EventRoute::bubble(EventKind::Text)),
    ("onComposing", EventRoute::bubble(EventKind::Composing)),
    ("onHover", EventRoute::bubble(EventKind::Hover)),
    (
        "onPointerEnter",
        EventRoute::pointer_alias(EventKind::Hover),
    ),
    (
        "onPointerLeave",
        EventRoute::pointer_alias(EventKind::Leave),
    ),
    ("onPointerDown", EventRoute::bubble(EventKind::PointerDown)),
    ("onPointerMove", EventRoute::bubble(EventKind::PointerMove)),
    ("onPointerUp", EventRoute::bubble(EventKind::PointerUp)),
    (
        "onPointerCancel",
        EventRoute::bubble(EventKind::PointerCancel),
    ),
    ("onKeyDown", EventRoute::bubble(EventKind::KeyDown)),
    ("onClickCapture", EventRoute::capture(EventKind::Click)),
    (
        "onPointerEnterCapture",
        EventRoute::capture(EventKind::Hover),
    ),
    (
        "onPointerLeaveCapture",
        EventRoute::capture(EventKind::Leave),
    ),
    (
        "onSecondaryClickCapture",
        EventRoute::capture(EventKind::SecondaryClick),
    ),
    ("onWheelCapture", EventRoute::capture(EventKind::Wheel)),
    (
        "onPointerDownCapture",
        EventRoute::capture(EventKind::PointerDown),
    ),
    (
        "onPointerMoveCapture",
        EventRoute::capture(EventKind::PointerMove),
    ),
    (
        "onPointerUpCapture",
        EventRoute::capture(EventKind::PointerUp),
    ),
    (
        "onPointerCancelCapture",
        EventRoute::capture(EventKind::PointerCancel),
    ),
    ("onKeyDownCapture", EventRoute::capture(EventKind::KeyDown)),
    ("onKeyUpCapture", EventRoute::capture(EventKind::KeyUp)),
    ("onLeave", EventRoute::bubble(EventKind::Leave)),
    ("onWheel", EventRoute::bubble(EventKind::Wheel)),
    (
        "onSecondaryClick",
        EventRoute::bubble(EventKind::SecondaryClick),
    ),
    ("onScroll", EventRoute::bubble(EventKind::Scroll)),
    (
        "onTextReplaced",
        EventRoute::bubble(EventKind::TextReplaced),
    ),
    ("onLink", EventRoute::bubble(EventKind::Link)),
    ("onLongPress", EventRoute::bubble(EventKind::LongPress)),
    ("onDoubleTap", EventRoute::bubble(EventKind::DoubleTap)),
    ("onZoom", EventRoute::bubble(EventKind::Zoom)),
    (
        "observeScrollOffset",
        EventRoute::bubble(EventKind::ScrollOffset),
    ),
    ("onKeyUp", EventRoute::bubble(EventKind::KeyUp)),
    ("onSwipe", EventRoute::bubble(EventKind::Swipe)),
    ("onRotate", EventRoute::bubble(EventKind::Rotate)),
    ("onImeAction", EventRoute::bubble(EventKind::ImeAction)),
    (
        "onScrollPhaseChange",
        EventRoute::bubble(EventKind::ScrollPhase),
    ),
];
pub(super) fn value<'js>(ctx: &Ctx<'js>, args: &[Value<'js>], index: usize) -> Value<'js> {
    args.get(index)
        .cloned()
        .unwrap_or_else(|| Value::new_undefined(ctx.clone()))
}
pub(super) fn num<'js>(ctx: &Ctx<'js>, args: &[Value<'js>], index: usize) -> js::Result<f64> {
    Coerced::<f64>::from_js(ctx, value(ctx, args, index)).map(|v| v.0)
}
fn optional_num<'js>(ctx: &Ctx<'js>, args: &[Value<'js>], index: usize) -> js::Result<f64> {
    if args.get(index).is_none_or(Value::is_undefined) {
        Ok(0.0)
    } else {
        num(ctx, args, index)
    }
}
pub(super) fn handle<'js>(ctx: &Ctx<'js>, args: &[Value<'js>], index: usize) -> js::Result<u64> {
    let val = value(ctx, args, index);
    if val.is_null() || val.is_undefined() {
        return Ok(0);
    }
    decode_handle(ctx, num(ctx, args, index)?)
}

#[expect(
    clippy::cast_possible_truncation,
    reason = "validated exact JavaScript handle"
)]
fn decode_handle(ctx: &Ctx<'_>, number: f64) -> js::Result<u64> {
    if !(0.0..9007199254740992.0).contains(&number) || number.fract() != 0.0 {
        return Err(type_error(ctx, "bad handle"));
    }
    Ok(number as u64)
}
pub(super) fn string<'js>(ctx: &Ctx<'js>, args: &[Value<'js>], index: usize) -> js::Result<String> {
    Coerced::<String>::from_js(ctx, value(ctx, args, index)).map(|v| v.0)
}
pub(super) fn boolean<'js>(ctx: &Ctx<'js>, args: &[Value<'js>], index: usize) -> js::Result<bool> {
    Coerced::<bool>::from_js(ctx, value(ctx, args, index)).map(|v| v.0)
}
fn parse_frame_rate_policy<'js>(
    ctx: &Ctx<'js>,
    args: &[Value<'js>],
    index: usize,
) -> js::Result<impasto::session::FrameRatePolicy> {
    value(ctx, args, index)
        .as_string()
        .and_then(|s| s.to_string().ok())
        .and_then(|raw| impasto::session::FrameRatePolicy::parse(&raw))
        .ok_or_else(|| {
            type_error(
                ctx,
                "expected FrameRatePolicy (\"high\" | \"adaptive\" | \"60\" | \"30\" | \"24\")",
            )
        })
}
pub(super) fn node_id<'js>(
    ctx: &Ctx<'js>,
    args: &[Value<'js>],
    index: usize,
) -> js::Result<NodeId> {
    Ok(NodeId::from_raw(handle(ctx, args, index)?))
}

pub(super) fn commit_read(host: &Host, ctx: &Ctx<'_>) -> js::Result<()> {
    host.commit_pending()
        .map_err(|error| type_error(ctx, &error.to_string()))
}

pub(super) fn live_node(host: &Host, ctx: &Ctx<'_>, id: NodeId) -> js::Result<()> {
    if dom::node::lookup_tag(host, id).is_some() {
        Ok(())
    } else {
        Err(type_error(ctx, "node is not in this tree"))
    }
}

type NativeCall = for<'js> fn(&Host, &Ctx<'js>, &str, &[Value<'js>]) -> js::Result<Value<'js>>;

fn dispatch_call<'js>(
    host: &Host,
    ctx: &Ctx<'js>,
    name: &str,
    args: &[Value<'js>],
    call: NativeCall,
) -> js::Result<Value<'js>> {
    super::super::frame::bump(&host.inner().marks.ffi_calls);
    canvas::check_side_effect(host, ctx)?;
    call(host, ctx, name, args)
}

pub(super) fn dispatch<'js>(
    host: &Host,
    ctx: &Ctx<'js>,
    name: &str,
    args: &[Value<'js>],
) -> js::Result<Value<'js>> {
    if scene::NAMES.contains(&name) {
        return dispatch_call(host, ctx, name, args, scene::call);
    }
    dispatch_call(host, ctx, name, args, native)
}

pub(super) fn dispatch_node<'js>(
    host: &Host,
    ctx: &Ctx<'js>,
    name: &str,
    node: NodeId,
    args: &[Value<'js>],
) -> js::Result<Value<'js>> {
    super::super::frame::bump(&host.inner().marks.ffi_calls);
    scene::scene_call(host, ctx, name, Some(node), args)
}

fn bind<'js>(
    ctx: &Ctx<'js>,
    object: &Object<'js>,
    name: &'static str,
    call: NativeCall,
) -> js::Result<()> {
    let function = Function::new(ctx.clone(), move |ctx: Ctx<'js>, args: Rest<Value<'js>>| {
        let host = host_from_ctx(&ctx)?;
        host.with_current(&ctx, || dispatch_call(&host, &ctx, name, &args.0, call))
    })?;
    function.set_name(name)?;
    object.set(name, function)
}

pub(super) fn install<'js>(host: &Host, ctx: &Ctx<'js>) -> js::Result<()> {
    let weak = host.downgrade();
    host.runtime.install_standard_bindings(ctx, move || {
        if let Some(host) = weak.upgrade() {
            host.wants_frame.set(true);
        }
    })?;
    for name in ["requestAnimationFrame", "cancelAnimationFrame"] {
        bind(ctx, &ctx.globals(), name, native)?;
    }
    let config = &host.inner().config;
    host.runtime.install_modules(
        ctx,
        crate::runtime::extension::ModuleBindings::new(
            config.registry.as_ref().clone(),
            Arc::clone(&config.exec),
        ),
        canvas::side_effect,
        Some(Arc::clone(&config.settle)),
        config.post_delivery.clone(),
    )?;
    Ok(())
}

fn saved_function<'js>(ctx: &Ctx<'js>, args: &[Value<'js>], i: usize) -> js::Result<Saved> {
    let value = value(ctx, args, i);
    if !value.is_function() {
        return Err(type_error(ctx, "callback must be a function"));
    }
    GcRoot::new(ctx, value)
}
pub(super) fn set_route<'js>(
    host: &Host,
    ctx: &Ctx<'js>,
    node: &Value<'js>,
    id: NodeId,
    route: EventRoute,
    value: &Value<'js>,
) -> js::Result<()> {
    let enabled = !value.is_null() && !value.is_undefined();
    if enabled && !value.is_function() {
        return Err(type_error(ctx, "expected an event callback"));
    }
    if node.is_null() || node.is_undefined() {
        return if enabled {
            Err(type_error(ctx, "expected a live Node"))
        } else {
            Ok(())
        };
    }
    if route == EventRoute::bubble(EventKind::Zoom) {
        host.enqueue(Op::ZoomTarget { id, enabled });
    }
    let alternate_enabled = route
        .alternate_pointer_route()
        .is_some_and(|alternate| has_route(host, id.to_raw(), alternate));
    if !matches!(route.kind, EventKind::Zoom | EventKind::ScrollOffset)
        && (enabled || !alternate_enabled)
        && dom::node::lookup_tag(host, id).is_some()
    {
        host.enqueue(Op::EventListener(
            id,
            route.kind,
            route.engine_phase(),
            enabled,
        ));
    }
    dom::node::replace_handler(host, ctx, node, dom::node::HandlerId::Route(route), value)?;
    let mut events = host.events.borrow_mut();
    let mask = events.routes.entry(id.to_raw()).or_default();
    let bit = route.bit();
    let previous = *mask & bit != 0;
    if enabled {
        *mask |= bit;
    } else {
        *mask &= !bit;
        if *mask == 0 {
            events.routes.remove(&id.to_raw());
        }
    }
    if enabled != previous {
        let count = &mut events.routed_counts[route.kind.as_index()];
        if enabled {
            *count += 1;
        } else {
            *count -= 1;
        }
    }
    Ok(())
}

pub(super) fn has_route(host: &Host, id: u64, route: EventRoute) -> bool {
    host.events
        .borrow()
        .routes
        .get(&id)
        .is_some_and(|mask| mask & route.bit() != 0)
}

#[expect(
    clippy::cast_possible_truncation,
    reason = "JavaScript f64 values convert to the existing fixed-width callback record and f32 geometry"
)]
fn native<'js>(
    host: &Host,
    ctx: &Ctx<'js>,
    name: &str,
    args: &[Value<'js>],
) -> js::Result<Value<'js>> {
    let undefined = || Value::new_undefined(ctx.clone());
    let minimum = match name {
        "offBack" | "observeScrollOffset" => 1,
        _ => 0,
    };
    if args.len() < minimum {
        return Err(type_error(ctx, name));
    }
    match name {
        "prefetchImage" => {
            let source: Arc<str> = string(ctx, args, 0)?.into();
            if source.is_empty() {
                return Err(type_error(ctx, "prefetchImage requires a non-empty source"));
            }
            let token = handle(ctx, args, 1)?;
            let callback = saved_function(ctx, args, 2)?;
            let mut images = host.images.borrow_mut();
            let list = images.prefetches.entry(Arc::clone(&source)).or_default();
            let first = list.is_empty();
            list.push((token, callback));
            drop(images);
            if first {
                host.inner()
                    .prefetches
                    .borrow_mut()
                    .push(source.to_string());
                host.wants_frame.set(true);
            }
        }
        "clearImageCache" => {
            let scope = match string(ctx, args, 0)?.as_str() {
                "memory" => impasto::session::ImageCacheScope::Memory,
                "disk" => impasto::session::ImageCacheScope::Disk,
                "all" => impasto::session::ImageCacheScope::All,
                _ => return Err(type_error(ctx, "unknown image cache scope")),
            };
            let callback = saved_function(ctx, args, 1)?;
            host.images
                .borrow_mut()
                .cache_clears
                .push((scope, callback));
            host.inner().cache_clears.borrow_mut().push(scope);
            host.wants_frame.set(true);
        }
        "setDragClaim" => {
            let id = node_id(ctx, args, 0)?;
            let claim = match Option::<String>::from_js(ctx, value(ctx, args, 1))?.as_deref() {
                None | Some("none") => DragClaim::None,
                Some("horizontal") => DragClaim::Horizontal,
                Some("free") => DragClaim::Free,
                _ => return Err(type_error(ctx, "unknown drag claim")),
            };
            let mask = value(ctx, args, 2);
            let pointers = if mask.is_undefined() {
                impasto::ui::input::PointerMask::ALL
            } else {
                scene::pointer_mask(ctx, Some(&string(ctx, args, 2)?))?
            };
            live_node(host, ctx, id)?;
            host.enqueue(Op::DragClaim {
                id,
                claim,
                pointers,
            });
        }
        "onFrame" | "onLayout" | "onBackGesture" => {
            let key = match name {
                "onFrame" => "frame",
                "onLayout" => "layout",
                _ => "backGesture",
            };
            let callback = saved_function(ctx, args, 0)?;
            host.nav.borrow_mut().hooks.insert(key, callback);
        }
        "requestFrame" => {
            host.wants_frame.set(true);
        }
        "setBackEnabled" => {
            let enabled = args
                .first()
                .and_then(Value::as_bool)
                .ok_or_else(|| type_error(ctx, "setBackEnabled(enabled)"))?;
            host.back_enabled.set(Some(enabled));
        }
        "setFrameRatePolicy" => {
            let policy = parse_frame_rate_policy(ctx, args, 0)?;
            host.frame_rate_policy.set(Some(policy));
        }
        "requestFrameRate" => {
            let policy = parse_frame_rate_policy(ctx, args, 0)?;
            let id = host
                .runtime
                .allocate_timer_id()
                .ok_or_else(|| Exception::throw_range(ctx, "frame rate request IDs exhausted"))?;
            host.frame_rate_requests.borrow_mut().push((id, policy));
            return (id as f64).into_js(ctx);
        }
        "releaseFrameRate" => {
            let id = handle(ctx, args, 0)?;
            host.frame_rate_requests
                .borrow_mut()
                .retain(|(entry, _)| *entry != id);
        }
        "onBack" => {
            let callback = saved_function(ctx, args, 0)?;
            let id = host
                .runtime
                .allocate_timer_id()
                .ok_or_else(|| Exception::throw_range(ctx, "callback IDs exhausted"))?;
            let mut nav = host.nav.borrow_mut();
            if !nav.hooks.contains_key("backGesture") {
                host.back_enabled.set(Some(true));
            }
            nav.backs.push((id, callback));
            return (id as f64).into_js(ctx);
        }
        "offBack" => {
            let id = num(ctx, args, 0)? as u64;
            let mut nav = host.nav.borrow_mut();
            nav.backs.retain(|(i, _)| *i != id);
            if nav.backs.is_empty() && !nav.hooks.contains_key("backGesture") {
                host.back_enabled.set(Some(false));
            }
        }
        "bindKeymap" => {
            let node = node_id(ctx, args, 0)?;
            let mut bindings = HashMap::new();
            let list = Array::from_js(ctx, value(ctx, args, 1))?;
            let len = array_len(ctx, &list, 4096, "keymap exceeds renderer limits")?;
            for index in 0..len {
                let item: Object = list.get(index)?;
                let key: String = item.get("key")?;
                bindings.insert(key.to_ascii_lowercase(), item.get::<_, String>("action")?);
            }
            let callback = value(ctx, args, 2);
            if !callback.is_function() {
                return Err(type_error(ctx, "expected a keymap callback"));
            }
            let node_value = dom::lookup(host, ctx, node)?;
            if node_value.is_null() || dom::node::lookup_tag(host, node).is_none() {
                return Err(type_error(ctx, "unknown keymap node"));
            }
            let id = host
                .runtime
                .allocate_timer_id()
                .ok_or_else(|| type_error(ctx, "keymap IDs exhausted"))?;
            dom::node::replace_handler(
                host,
                ctx,
                &node_value,
                dom::node::HandlerId::Keymap(id),
                &callback,
            )?;
            host.events
                .borrow_mut()
                .keymaps
                .push(Keymap { id, node, bindings });
            return (id as f64).into_js(ctx);
        }
        "unbindKeymap" => {
            let id = handle(ctx, args, 0)?;
            let removed = {
                let mut events = host.events.borrow_mut();
                events
                    .keymaps
                    .iter()
                    .position(|map| map.id == id)
                    .map(|index| events.keymaps.remove(index))
            };
            if let Some(map) = removed {
                let node = dom::lookup(host, ctx, map.node)?;
                dom::node::replace_handler(
                    host,
                    ctx,
                    &node,
                    dom::node::HandlerId::Keymap(id),
                    &undefined(),
                )?;
            }
        }
        "debugMemory" => {
            let usage = host
                .runtime
                .extension()
                .memory_detail(ctx)
                .ok_or_else(|| type_error(ctx, "memory usage unavailable"))?;
            let (malloc, objects, atoms, strings) = (
                usage.malloc_size,
                usage.memory_used_count,
                usage.atom_count,
                usage.str_count,
            );
            return format!("{{\"mallocBytes\":{malloc},\"objects\":{objects},\"atoms\":{atoms},\"strings\":{strings}}}").into_js(ctx);
        }
        "debugProbe" => {
            let x = optional_num(ctx, args, 0)? as f32;
            let y = optional_num(ctx, args, 1)? as f32;
            commit_read(host, ctx)?;
            let text = super::super::vm_entry!(None, {
                Some(host.inner().tree.borrow().debug_probe(x, y))
            });
            return text.into_js(ctx);
        }
        "debugLayoutIssues" | "debugSnapshot" | "debugLastPointer" => {
            let snapshot_limit = if name == "debugSnapshot" {
                match args.first() {
                    None => None,
                    Some(arg) if arg.is_undefined() => None,
                    Some(arg) => {
                        let parsed = if let Some(n) = arg.as_int() {
                            usize::try_from(n).ok()
                        } else if let Some(f) = arg.as_float()
                            && f.is_finite()
                            && f >= 0.0
                            && f.fract() == 0.0
                            && f <= 9_007_199_254_740_991.0
                        {
                            #[allow(
                                clippy::cast_possible_truncation,
                                clippy::cast_sign_loss,
                                reason = "checked finite non-negative integer within 2^53 - 1"
                            )]
                            let n = f as u64;
                            usize::try_from(n).ok()
                        } else {
                            None
                        };
                        let Some(limit) = parsed else {
                            return Err(type_error(ctx, "invalid snapshot limit"));
                        };
                        Some(limit)
                    }
                }
            } else {
                None
            };
            if name != "debugLastPointer" {
                commit_read(host, ctx)?;
            }
            let text = super::super::vm_entry!(None, {
                let mut tree = host.inner().tree.borrow_mut();
                Some(match name {
                    "debugLayoutIssues" => tree.inspect_layout_issues(),
                    "debugSnapshot" => snapshot_limit
                        .map_or_else(|| tree.debug_snapshot(), |n| tree.debug_snapshot_limited(n)),
                    _ => match tree.debug_last_pointer() {
                        Some((px, py, phase)) => {
                            format!("{{\"x\":{px:.2},\"y\":{py:.2},\"phase\":\"{phase}\"}}")
                        }
                        None => "null".to_owned(),
                    },
                })
            });
            return match text {
                Some(text) => text.into_js(ctx),
                None => Ok(Value::new_null(ctx.clone())),
            };
        }
        "debugSetPointerTrace" | "debugSetOwned" => {
            let a = boolean(ctx, args, 0)?;
            let b = boolean(ctx, args, 1)?;
            let id = if name == "debugSetOwned" {
                handle(ctx, args, 0)?
            } else {
                0
            };
            host.enqueue(if name == "debugSetPointerTrace" {
                Op::SetPointerTrace {
                    enabled: a,
                    suppress: b,
                }
            } else {
                Op::SetDebugOwned {
                    id: NodeId::from_raw(id),
                    enabled: b,
                }
            });
        }
        "requestAnimationFrame" => {
            let function = saved_function(ctx, args, 0)?;
            let id = host
                .runtime
                .allocate_timer_id()
                .ok_or_else(|| Exception::throw_range(ctx, "callback IDs exhausted"))?;
            host.raf.borrow_mut().schedule(
                id,
                host.runtime.timer_turn().saturating_add(1),
                function,
            );
            return (id as f64).into_js(ctx);
        }
        "cancelAnimationFrame" => {
            let id = optional_num(ctx, args, 0).unwrap_or(0.0) as u64;
            let canceled = host.raf.borrow_mut().cancel(id);
            drop(canceled);
            if ctx.has_exception() {
                drop(ctx.catch());
            }
        }
        _ => return Err(type_error(ctx, "unknown native operation")),
    }
    Ok(undefined())
}

fn window_insets<'js>(ctx: &Ctx<'js>, value: impasto::session::Insets) -> js::Result<Object<'js>> {
    let insets = Object::new(ctx.clone())?;
    insets.set("left", value.left)?;
    insets.set("top", value.top)?;
    insets.set("right", value.right)?;
    insets.set("bottom", value.bottom)?;
    Ok(insets)
}

fn window_rect<'js>(ctx: &Ctx<'js>, rect: impasto::ui::Rect) -> js::Result<Object<'js>> {
    let value = Object::new(ctx.clone())?;
    value.set("x", rect.x)?;
    value.set("y", rect.y)?;
    value.set("width", rect.w)?;
    value.set("height", rect.h)?;
    value.set("w", rect.w)?;
    value.set("h", rect.h)?;
    Ok(value)
}

pub(super) fn window_metrics<'js>(host: &Host, ctx: &Ctx<'js>) -> js::Result<Value<'js>> {
    use impasto::session::{DisplayFeatureKind, FoldPosture, KeyboardCurve};

    let metrics = host.inner().window_metrics.get();
    let display = host.inner().window_display.borrow();
    let snapshot = Object::new(ctx.clone())?;
    snapshot.set("width", metrics.width)?;
    snapshot.set("height", metrics.height)?;
    snapshot.set(
        "pixelWidth",
        (metrics.width * metrics.device_pixel_ratio).round(),
    )?;
    snapshot.set(
        "pixelHeight",
        (metrics.height * metrics.device_pixel_ratio).round(),
    )?;
    snapshot.set("devicePixelRatio", metrics.device_pixel_ratio)?;
    snapshot.set("scale", metrics.device_pixel_ratio)?;
    snapshot.set("safeAreaInsets", window_insets(ctx, metrics.padding)?)?;
    if let Some(animation) = metrics.keyboard_animation {
        let value = Object::new(ctx.clone())?;
        value.set("durationMs", animation.duration_ms)?;
        value.set(
            "curve",
            match animation.curve {
                KeyboardCurve::Linear => "linear",
                KeyboardCurve::EaseInOut => "ease-in-out",
                KeyboardCurve::EaseIn => "ease-in",
                KeyboardCurve::EaseOut => "ease-out",
                KeyboardCurve::PlatformKeyboard => "ios-keyboard",
                KeyboardCurve::Unknown => "unknown",
            },
        )?;
        snapshot.set("keyboardAnimation", value)?;
    }
    snapshot.set("displayId", display.display_id)?;
    snapshot.set("refreshRate", display.refresh_rate)?;
    let features = Array::new(ctx.clone())?;
    for (index, feature) in display.features.iter().enumerate() {
        let value = Object::new(ctx.clone())?;
        value.set("x", feature.bounds.x)?;
        value.set("y", feature.bounds.y)?;
        value.set("width", feature.bounds.w)?;
        value.set("height", feature.bounds.h)?;
        value.set(
            "type",
            match feature.kind {
                DisplayFeatureKind::Fold => "fold",
                DisplayFeatureKind::Hinge => "hinge",
                DisplayFeatureKind::Cutout => "cutout",
            },
        )?;
        value.set(
            "posture",
            feature.posture.map(|posture| match posture {
                FoldPosture::Flat => "flat",
                FoldPosture::HalfOpened => "halfOpened",
            }),
        )?;
        value.set("separating", feature.separating)?;
        features.set(index, value)?;
    }
    snapshot.set("displayFeatures", features)?;
    snapshot.set("titlebarArea", window_rect(ctx, metrics.titlebar_area)?)?;
    snapshot.set("isFullscreen", metrics.fullscreen)?;
    if let Some(rect) = metrics.keyboard_occlusion {
        snapshot.set("keyboardOcclusion", window_rect(ctx, rect)?)?;
    }
    for (name, value) in [
        ("padding", metrics.padding),
        ("viewInsets", metrics.view_insets),
        ("systemGestureInsets", metrics.system_gesture_insets),
    ] {
        snapshot.set(name, window_insets(ctx, value)?)?;
    }
    Ok(snapshot.into_value())
}

pub(super) fn settings<'js>(host: &Host, ctx: &Ctx<'js>) -> js::Result<Value<'js>> {
    let settings = host.inner().platform.borrow();
    let object = Object::new(ctx.clone())?;
    object.set("locale", settings.locale.as_str())?;
    object.set("textScale", settings.text_scale)?;
    object.set(
        "brightness",
        if settings.brightness == impasto::session::Brightness::Dark {
            "dark"
        } else {
            "light"
        },
    )?;
    object.set("reduceMotion", settings.reduce_motion)?;
    object.set("reduceTransparency", settings.reduce_transparency)?;
    object.set("boldText", settings.bold_text)?;
    object.set("highContrast", settings.high_contrast)?;
    Ok(object.into_value())
}
pub(super) fn read_bytes_bounded<'js>(
    ctx: &Ctx<'js>,
    value: &Value<'js>,
    max_bytes: usize,
    limit_error: &str,
) -> js::Result<Option<Vec<u8>>> {
    if value.is_null() || value.is_undefined() {
        return Ok(None);
    }
    crate::runtime::extension::copy_buffer_or_typed_array_bounded(
        ctx,
        value,
        max_bytes,
        limit_error,
    )?
    .map(Some)
    .ok_or_else(|| type_error(ctx, "expected bytes"))
}
