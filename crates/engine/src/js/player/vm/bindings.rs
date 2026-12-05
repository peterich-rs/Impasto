//! JavaScript argument decoding. Tree writes continue through player::mutation.
use super::super::mutation::{self, Mutation};
use super::*;

mod scene;

use crate::tree::{DragClaim, NodeId};
use rquickjs::{Array, Coerced, FromJs, function::Rest};

pub(super) const POINTER_ENTER: i32 = 75;
pub(super) const POINTER_LEAVE: i32 = 76;
pub(super) const INPUT_UPDATE: i32 = 80;

pub(super) fn pointer_alias(kind: i32) -> Option<i32> {
    match kind {
        11 => Some(POINTER_ENTER),
        12 => Some(POINTER_LEAVE),
        _ => None,
    }
}

pub(super) const GESTURES: &[(&str, i32)] = &[
    ("onClick", 0),
    ("onPress", 1),
    ("onRelease", 2),
    ("onDragBegin", 3),
    ("onDragBy", 4),
    ("onDragEnd", 5),
    ("onFocus", 6),
    ("onBlur", 7),
    ("onKey", 8),
    ("onText", 9),
    ("onComposing", 10),
    ("onHover", 11),
    ("onPointerEnter", POINTER_ENTER),
    ("onPointerLeave", POINTER_LEAVE),
    ("onPointerDown", 24),
    ("onPointerMove", 25),
    ("onPointerUp", 26),
    ("onPointerCancel", 27),
    ("onKeyDown", 28),
    ("onClickCapture", 32),
    ("onPointerEnterCapture", 43),
    ("onPointerLeaveCapture", 44),
    ("onSecondaryClickCapture", 46),
    ("onWheelCapture", 45),
    ("onPointerDownCapture", 56),
    ("onPointerMoveCapture", 57),
    ("onPointerUpCapture", 58),
    ("onPointerCancelCapture", 59),
    ("onKeyDownCapture", 60),
    ("onKeyUpCapture", 55),
    ("onLeave", 12),
    ("onWheel", 13),
    ("onSecondaryClick", 14),
    ("onScroll", 15),
    ("onTextReplaced", 16),
    ("inputUpdate", INPUT_UPDATE),
    ("onLink", 17),
    ("onLongPress", 18),
    ("onDoubleTap", 19),
    ("onZoom", 20),
    ("observeScrollOffset", 22),
    ("onKeyUp", 23),
    ("onSwipe", 29),
    ("onRotate", 30),
    ("onImeAction", 31),
];
pub(super) fn value<'js>(ctx: &Ctx<'js>, args: &[Value<'js>], index: usize) -> Value<'js> {
    args.get(index)
        .cloned()
        .unwrap_or_else(|| Value::new_undefined(ctx.clone()))
}
pub(super) fn num<'js>(ctx: &Ctx<'js>, args: &[Value<'js>], index: usize) -> rquickjs::Result<f64> {
    Coerced::<f64>::from_js(ctx, value(ctx, args, index)).map(|v| v.0)
}
fn optional_num<'js>(ctx: &Ctx<'js>, args: &[Value<'js>], index: usize) -> rquickjs::Result<f64> {
    if args.get(index).is_none_or(Value::is_undefined) {
        Ok(0.0)
    } else {
        num(ctx, args, index)
    }
}
pub(super) fn handle<'js>(
    ctx: &Ctx<'js>,
    args: &[Value<'js>],
    index: usize,
) -> rquickjs::Result<u64> {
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
fn decode_handle(ctx: &Ctx<'_>, number: f64) -> rquickjs::Result<u64> {
    if !(0.0..9007199254740992.0).contains(&number) || number.fract() != 0.0 {
        return Err(type_error(ctx, "bad handle"));
    }
    Ok(number as u64)
}
pub(super) fn string<'js>(
    ctx: &Ctx<'js>,
    args: &[Value<'js>],
    index: usize,
) -> rquickjs::Result<String> {
    Coerced::<String>::from_js(ctx, value(ctx, args, index)).map(|v| v.0)
}
pub(super) fn boolean<'js>(
    ctx: &Ctx<'js>,
    args: &[Value<'js>],
    index: usize,
) -> rquickjs::Result<bool> {
    Coerced::<bool>::from_js(ctx, value(ctx, args, index)).map(|v| v.0)
}
pub(super) fn node_id<'js>(
    ctx: &Ctx<'js>,
    args: &[Value<'js>],
    index: usize,
) -> rquickjs::Result<NodeId> {
    Ok(NodeId::from_raw(handle(ctx, args, index)?))
}

pub(super) fn apply(host: &Host, ctx: &Ctx<'_>, mutation: Mutation) -> rquickjs::Result<u64> {
    mutation::mutate(host, mutation).map_err(|_| type_error(ctx, "invalid scene mutation"))
}

type NativeCall =
    for<'js> fn(&Host, &Ctx<'js>, &str, &[Value<'js>]) -> rquickjs::Result<Value<'js>>;

fn dispatch_call<'js>(
    host: &Host,
    ctx: &Ctx<'js>,
    name: &str,
    args: &[Value<'js>],
    call: NativeCall,
) -> rquickjs::Result<Value<'js>> {
    super::super::frame::bump(&host.inner().marks.ffi_calls);
    canvas::check_side_effect(host, ctx)?;
    call(host, ctx, name, args)
}

pub(super) fn dispatch<'js>(
    host: &Host,
    ctx: &Ctx<'js>,
    name: &str,
    args: &[Value<'js>],
) -> rquickjs::Result<Value<'js>> {
    if scene::NAMES.contains(&name) {
        return dispatch_call(host, ctx, name, args, scene::call);
    }
    dispatch_call(host, ctx, name, args, native)
}

fn bind<'js>(
    ctx: &Ctx<'js>,
    object: &Object<'js>,
    name: &'static str,
    call: NativeCall,
) -> rquickjs::Result<()> {
    let function = Function::new(ctx.clone(), move |ctx: Ctx<'js>, args: Rest<Value<'js>>| {
        let host = host_from_ctx(&ctx)?;
        host.with_current(&ctx, || dispatch_call(&host, &ctx, name, &args.0, call))
    })?;
    function.set_name(name)?;
    object.set(name, function)
}

pub(super) fn install<'js>(host: &Host, ctx: &Ctx<'js>) -> rquickjs::Result<()> {
    let bind_intrinsic = Function::prototype(ctx.clone()).get::<_, Function>("bind")?;
    let globals = ctx.globals();
    let string = globals.get::<_, Function>("String")?;
    {
        let mut refs = host.refs.borrow_mut();
        refs.bind = Some(Persistent::save(ctx, bind_intrinsic));
        refs.string = Some(Persistent::save(ctx, string));
    }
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
        javascript::runtime::extension::ModuleBindings::new(
            config.registry.as_ref().clone(),
            Arc::clone(&config.exec),
        ),
        canvas::side_effect,
        Some(Arc::clone(&config.settle)),
        config.post_delivery.clone(),
    )?;
    Ok(())
}

fn saved_function<'js>(ctx: &Ctx<'js>, args: &[Value<'js>], i: usize) -> rquickjs::Result<Saved> {
    let value = value(ctx, args, i);
    if !value.is_function() {
        return Err(type_error(ctx, "callback must be a function"));
    }
    Ok(Persistent::save(ctx, value))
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
) -> rquickjs::Result<Value<'js>> {
    let undefined = || Value::new_undefined(ctx.clone());
    let minimum = match name {
        "offBack" | "observeScrollOffset" => 1,
        _ if GESTURES.iter().any(|(n, _)| *n == name) => 2,
        _ => 0,
    };
    if args.len() < minimum {
        return Err(type_error(ctx, name));
    }
    if let Some((_, kind)) = GESTURES.iter().find(|(n, _)| *n == name) {
        let id = handle(ctx, args, 0)?;
        let value = value(ctx, args, 1);
        let event = match *kind {
            POINTER_ENTER => 11,
            POINTER_LEAVE => 12,
            kind => kind,
        };
        let tracks_event = !matches!(*kind, 22 | INPUT_UPDATE);
        if value.is_null() || value.is_undefined() {
            if name == "onZoom" {
                apply(
                    host,
                    ctx,
                    Mutation::ZoomTarget {
                        id: NodeId::from_raw(id),
                        enabled: false,
                    },
                )?;
            }
            let also_listening = pointer_alias(event).is_some_and(|alias| {
                let alternate = if *kind == alias { event } else { alias };
                host.refs.borrow().callbacks.contains_key(&(id, alternate))
            });
            if tracks_event
                && !also_listening
                && host.inner().tree.borrow().has_node(NodeId::from_raw(id))
            {
                apply(
                    host,
                    ctx,
                    Mutation::EventListener(NodeId::from_raw(id), event as u32, false),
                )?;
            }
            let mut refs = host.refs.borrow_mut();
            if refs.callbacks.remove(&(id, *kind)).is_some() {
                refs.routed_counts[(*kind % 32) as usize] -= 1;
            }
            return Ok(undefined());
        }
        let callback = saved_function(ctx, args, 1)?;
        if name == "onZoom" {
            apply(
                host,
                ctx,
                Mutation::ZoomTarget {
                    id: NodeId::from_raw(id),
                    enabled: true,
                },
            )?;
        } else if tracks_event {
            apply(
                host,
                ctx,
                Mutation::EventListener(NodeId::from_raw(id), event as u32, true),
            )?;
        }
        let mut refs = host.refs.borrow_mut();
        if refs.callbacks.insert((id, *kind), callback).is_none() {
            refs.routed_counts[(*kind % 32) as usize] += 1;
        }
        return Ok(undefined());
    }
    match name {
        "observeImage" => {
            let node = node_id(ctx, args, 0)?;
            let source = value(ctx, args, 1);
            if source.is_null() || source.is_undefined() {
                host.refs.borrow_mut().images.remove(&node);
            } else {
                let source = String::from_js(ctx, source)?;
                let callback = saved_function(ctx, args, 2)?;
                if !host.inner().tree.borrow().has_node(node) {
                    return Err(type_error(ctx, "observeImage requires a live node"));
                }
                let generation = host.runtime.allocate_timer_id().ok_or_else(|| {
                    rquickjs::Exception::throw_range(ctx, "image observer IDs exhausted")
                })?;
                let observation = crate::session::ImageObservation {
                    node,
                    source: source.into(),
                    generation,
                };
                host.refs
                    .borrow_mut()
                    .images
                    .insert(node, (observation, callback));
                host.wants_frame.set(true);
            }
        }
        "prefetchImage" => {
            let source: Arc<str> = string(ctx, args, 0)?.into();
            if source.is_empty() {
                return Err(type_error(ctx, "prefetchImage requires a non-empty source"));
            }
            let token = handle(ctx, args, 1)?;
            let callback = saved_function(ctx, args, 2)?;
            let mut refs = host.refs.borrow_mut();
            let list = refs.prefetches.entry(Arc::clone(&source)).or_default();
            let first = list.is_empty();
            list.push((token, callback));
            drop(refs);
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
                "memory" => crate::session::ImageCacheScope::Memory,
                "disk" => crate::session::ImageCacheScope::Disk,
                "all" => crate::session::ImageCacheScope::All,
                _ => return Err(type_error(ctx, "unknown image cache scope")),
            };
            let callback = saved_function(ctx, args, 1)?;
            host.refs.borrow_mut().cache_clears.push((scope, callback));
            host.inner().cache_clears.borrow_mut().push(scope);
            host.wants_frame.set(true);
        }
        "setRepaintBoundary" => {
            let id = node_id(ctx, args, 0)?;
            let enabled = boolean(ctx, args, 1)?;
            apply(host, ctx, Mutation::RepaintBoundary { id, enabled })?;
        }
        "setFocusable" => {
            let id = node_id(ctx, args, 0)?;
            let enabled = boolean(ctx, args, 1)?;
            apply(host, ctx, Mutation::Focusable { id, enabled })?;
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
                crate::input::PointerMask::ALL
            } else {
                scene::pointer_mask(ctx, Some(&string(ctx, args, 2)?))?
            };
            apply(
                host,
                ctx,
                Mutation::DragClaim {
                    id,
                    claim,
                    pointers,
                },
            )?;
        }
        "onFrame" | "onLayout" | "onBackGesture" => {
            let key = match name {
                "onFrame" => "frame",
                "onLayout" => "layout",
                _ => "backGesture",
            };
            let callback = saved_function(ctx, args, 0)?;
            host.refs.borrow_mut().hooks.insert(key, callback);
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
        "onBack" => {
            let callback = saved_function(ctx, args, 0)?;
            let id = host
                .runtime
                .allocate_timer_id()
                .ok_or_else(|| rquickjs::Exception::throw_range(ctx, "callback IDs exhausted"))?;
            let mut refs = host.refs.borrow_mut();
            if !refs.hooks.contains_key("backGesture") {
                host.back_enabled.set(Some(true));
            }
            refs.backs.push((id, callback));
            return (id as f64).into_js(ctx);
        }
        "offBack" => {
            let id = num(ctx, args, 0)? as u64;
            let mut refs = host.refs.borrow_mut();
            refs.backs.retain(|(i, _)| *i != id);
            if refs.backs.is_empty() && !refs.hooks.contains_key("backGesture") {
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
            let callback = saved_function(ctx, args, 2)?;
            if !host.inner().tree.borrow().has_node(node) {
                return Err(type_error(ctx, "unknown keymap node"));
            }
            let id = host
                .runtime
                .allocate_timer_id()
                .ok_or_else(|| type_error(ctx, "keymap IDs exhausted"))?;
            host.refs.borrow_mut().keymaps.push(Keymap {
                id,
                node,
                bindings,
                callback,
            });
            return (id as f64).into_js(ctx);
        }
        "unbindKeymap" => {
            let id = handle(ctx, args, 0)?;
            host.refs.borrow_mut().keymaps.retain(|map| map.id != id);
        }
        "debugMemory" => {
            use rquickjs::qjs;
            let mut usage = std::mem::MaybeUninit::<qjs::JSMemoryUsage>::uninit();
            // SAFETY: the current context holds the runtime lock. QuickJS initializes
            // the usage struct and retains neither pointer.
            let usage = unsafe {
                qjs::JS_ComputeMemoryUsage(
                    qjs::JS_GetRuntime(ctx.as_raw().as_ptr()),
                    usage.as_mut_ptr(),
                );
                usage.assume_init()
            };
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
            super::super::vm_entry!((), {
                let mut tree = host.inner().tree.borrow_mut();
                match name {
                    "debugSetPointerTrace" => tree.set_pointer_trace(a, b),
                    _ => tree.set_debug_owned(NodeId::from_raw(id), b),
                }
            });
        }
        "requestAnimationFrame" => {
            let function = saved_function(ctx, args, 0)?;
            let _ = optional_num(ctx, args, 1)?;
            let id = host
                .runtime
                .allocate_timer_id()
                .ok_or_else(|| rquickjs::Exception::throw_range(ctx, "callback IDs exhausted"))?;
            let extra = args
                .iter()
                .skip(2)
                .take(8)
                .cloned()
                .map(|v| Persistent::save(ctx, v))
                .collect();
            host.raf.borrow_mut().push(Timer {
                id,
                due: 0,
                interval: 0,
                eligible_turn: host.runtime.timer_turn().saturating_add(1),
                kind: 2,
                function,
                extra,
                active: true,
            });
            host.wants_frame.set(true);
            return (id as f64).into_js(ctx);
        }
        "cancelAnimationFrame" => {
            let id = optional_num(ctx, args, 0).unwrap_or(0.0) as u64;
            let kind = 2;
            host.raf
                .borrow_mut()
                .retain(|timer| timer.id != id || timer.kind != kind);
            if ctx.has_exception() {
                drop(ctx.catch());
            }
        }
        _ => return Err(type_error(ctx, "unknown native operation")),
    }
    Ok(undefined())
}

fn window_insets<'js>(
    ctx: &Ctx<'js>,
    value: crate::session::Insets,
) -> rquickjs::Result<Object<'js>> {
    let insets = Object::new(ctx.clone())?;
    insets.set("left", value.left)?;
    insets.set("top", value.top)?;
    insets.set("right", value.right)?;
    insets.set("bottom", value.bottom)?;
    Ok(insets)
}

pub(super) fn window_metrics<'js>(host: &Host, ctx: &Ctx<'js>) -> rquickjs::Result<Value<'js>> {
    use crate::session::{DisplayFeatureKind, FoldPosture, KeyboardCurve};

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
    if let Some(rect) = metrics.keyboard_occlusion {
        let value = Object::new(ctx.clone())?;
        value.set("x", rect.x)?;
        value.set("y", rect.y)?;
        value.set("width", rect.w)?;
        value.set("height", rect.h)?;
        value.set("w", rect.w)?;
        value.set("h", rect.h)?;
        snapshot.set("keyboardOcclusion", value)?;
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

pub(super) fn settings<'js>(host: &Host, ctx: &Ctx<'js>) -> rquickjs::Result<Value<'js>> {
    let settings = host.inner().platform.borrow();
    let object = Object::new(ctx.clone())?;
    object.set("locale", settings.locale.as_str())?;
    object.set("textScale", settings.text_scale)?;
    object.set(
        "brightness",
        if settings.brightness == crate::session::Brightness::Dark {
            "dark"
        } else {
            "light"
        },
    )?;
    object.set("reduceMotion", settings.reduce_motion)?;
    object.set("boldText", settings.bold_text)?;
    object.set("highContrast", settings.high_contrast)?;
    Ok(object.into_value())
}
pub(super) fn read_bytes_bounded<'js>(
    ctx: &Ctx<'js>,
    value: &Value<'js>,
    max_bytes: usize,
    limit_error: &str,
) -> rquickjs::Result<Option<Vec<u8>>> {
    if value.is_null() || value.is_undefined() {
        return Ok(None);
    }
    javascript::runtime::extension::copy_buffer_or_typed_array_bounded(
        ctx,
        value,
        max_bytes,
        limit_error,
    )?
    .map(Some)
    .ok_or_else(|| type_error(ctx, "expected bytes"))
}
