//! Public native application APIs and the host component fallbacks.

use super::js::{self, FromJs, Rest};
use super::kernel::bound_fn;
use super::*;
use crate::session::player::bridge;
use impasto::style::{AdaptiveColor, tokens::Token};

pub(in crate::session::player::vm) fn populate_public<'js>(
    ctx: &Ctx<'js>,
    api: &Object<'js>,
) -> js::Result<()> {
    for &name in crate::api::IMPASTO_EXPORTS {
        if api.contains_key(name)? {
            continue;
        }
        if name == "mount" {
            let func = Function::new(ctx.clone(), |ctx: Ctx<'js>, args: Rest<Value<'js>>| {
                let host = host_from_ctx(&ctx)?;
                host.with_current(&ctx, || {
                    let app = value(&ctx, &args.0, 0);
                    if !app.is_function() {
                        return Err(type_error(&ctx, "mount requires a function"));
                    }
                    mount_value(&host, &ctx, &app)
                })
            })?;
            func.set_name("mount")?;
            api.set(name, func)?;
            continue;
        }
        if let Some(&(_, tag)) = PRIMITIVES.iter().find(|&&(primitive, _)| primitive == name) {
            let func = Function::new(ctx.clone(), move |ctx: Ctx<'js>, args: Rest<Value<'js>>| {
                let host = host_from_ctx(&ctx)?;
                host.with_current(&ctx, || {
                    let node = create_element(&host, &ctx, tag)?;
                    let props = value(&ctx, &args.0, 0);
                    if props.is_object() {
                        let _spread = spread::create(
                            &host,
                            &ctx,
                            [
                                node.clone(),
                                props.clone(),
                                Value::new_bool(ctx.clone(), true),
                                Value::new_undefined(ctx.clone()),
                            ],
                        )?;
                        let children_atom = host.dom.fixed_atom(&ctx, "children")?;
                        if kernel::has_atom(&ctx, &props, &children_atom)? {
                            let read = spread::read_children_fn(&host, &ctx, &props)?;
                            insert(
                                &host,
                                &ctx,
                                node.clone(),
                                read.into_value(),
                                Value::new_undefined(ctx.clone()),
                            )?;
                        }
                    }
                    Ok::<Value<'_>, js::Error>(node)
                })
            })?;
            func.set_name(name)?;
            api.set(name, func)?;
            continue;
        }
        let direct = match name {
            "If" => Some({
                let f = Function::new(ctx.clone(), |ctx: Ctx<'js>, args: Rest<Value<'js>>| {
                    let host = host_from_ctx(&ctx)?;
                    host.with_current(&ctx, || {
                        let props = value(&ctx, &args.0, 0);
                        if !props.is_object() {
                            return Err(type_error(&ctx, "If expects a props object"));
                        }
                        let cond_fn =
                            Function::new(ctx.clone(), |ctx: Ctx<'js>, args: Rest<Value<'js>>| {
                                let host = host_from_ctx(&ctx)?;
                                host.with_current(&ctx, || flow::cond(&host, &ctx, &args.0))
                            })?;
                        let helper = cached_function(&ctx, &host.dom.if_helper, IF_FACTORY)?;
                        helper.call::<_, Value<'js>>((cond_fn, props))
                    })
                })?;
                f.set_name("If")?;
                f
            }),
            "Each" => Some({
                let f = Function::new(ctx.clone(), |ctx: Ctx<'js>, args: Rest<Value<'js>>| {
                    let host = host_from_ctx(&ctx)?;
                    host.with_current(&ctx, || {
                        let props = value(&ctx, &args.0, 0);
                        if !props.is_object() {
                            return Err(type_error(&ctx, "Each expects a props object"));
                        }
                        let each_fn =
                            Function::new(ctx.clone(), |ctx: Ctx<'js>, args: Rest<Value<'js>>| {
                                let host = host_from_ctx(&ctx)?;
                                host.with_current(&ctx, || flow::each(&host, &ctx, &args.0))
                            })?;
                        let helper = cached_function(&ctx, &host.dom.each_helper, EACH_FACTORY)?;
                        helper.call::<_, Value<'js>>((each_fn, props))
                    })
                })?;
                f.set_name("Each")?;
                f
            }),
            "List" => Some({
                let f = Function::new(ctx.clone(), |ctx: Ctx<'js>, args: Rest<Value<'js>>| {
                    let host = host_from_ctx(&ctx)?;
                    host.with_current(&ctx, || list(&host, &ctx, value(&ctx, &args.0, 0)))
                })?;
                f.set_name("List")?;
                f
            }),
            "focused" => Some({
                let f = Function::new(ctx.clone(), |ctx: Ctx<'js>| {
                    let host = host_from_ctx(&ctx)?;
                    host.with_current(&ctx, || {
                        host.commit_pending()
                            .map_err(|e| type_error(&ctx, &e.to_string()))?;
                        let focused = host.inner().tree.borrow().focused();
                        match focused {
                            Some(id) => lookup(&host, &ctx, id),
                            None => Ok(Value::new_null(ctx.clone())),
                        }
                    })
                })?;
                f.set_name("focused")?;
                f
            }),
            "dismissKeyboard" => Some({
                let f = Function::new(ctx.clone(), |ctx: Ctx<'js>| {
                    let host = host_from_ctx(&ctx)?;
                    host.with_current(&ctx, || {
                        bridge::hide_ime(host.inner());
                        Ok::<Value<'_>, js::Error>(Value::new_undefined(ctx.clone()))
                    })
                })?;
                f.set_name("dismissKeyboard")?;
                f
            }),
            "split" => Some({
                let f = Function::new(ctx.clone(), |ctx: Ctx<'js>, args: Rest<Value<'js>>| {
                    let host = host_from_ctx(&ctx)?;
                    host.with_current(&ctx, || {
                        let source = value(&ctx, &args.0, 0);
                        if !source.is_object() {
                            return Err(type_error(&ctx, "split expects a props object"));
                        }
                        let groups = Array::new(ctx.clone())?;
                        for (index, group) in args.0.iter().skip(1).enumerate() {
                            groups.set(index, group.clone())?;
                        }
                        let read = cached_function(&ctx, &host.dom.split, SPLIT_FACTORY)?;
                        read.call::<_, Value<'js>>((source, groups))
                    })
                })?;
                f.set_name("split")?;
                f
            }),
            _ => None,
        };
        if let Some(function) = direct {
            api.set(name, function)?;
            continue;
        }
        let function = Function::new(ctx.clone(), move |ctx: Ctx<'js>, args: Rest<Value<'js>>| {
            let host = host_from_ctx(&ctx)?;
            host.with_current(&ctx, || {
                if !matches!(
                    name,
                    "colorScheme" | "windowMetrics" | "platformSettings" | "token"
                ) {
                    canvas::check_side_effect(&host, &ctx)?;
                }
                call(&host, &ctx, name, &args.0)
            })
        })?;
        function.set_name(name)?;
        api.set(name, function)?;
    }
    Ok(())
}

pub(in crate::session::player::vm) fn populate_motion<'js>(
    ctx: &Ctx<'js>,
    api: &Object<'js>,
) -> js::Result<()> {
    for &name in crate::api::IMPASTO_MOTION_EXPORTS {
        let function = Function::new(ctx.clone(), move |ctx: Ctx<'js>, args: Rest<Value<'js>>| {
            let host = host_from_ctx(&ctx)?;
            host.with_current(&ctx, || {
                canvas::check_side_effect(&host, &ctx)?;
                let motion = motion::motion_api(&host, &ctx)?;
                let func: Function = motion.get(name)?;
                let mut call_args = Args::new(ctx.clone(), args.0.len());
                call_args.push_args(args.0)?;
                func.call_arg::<Value<'js>>(call_args)
            })
        })?;
        function.set_name(name)?;
        api.set(name, function)?;
    }
    Ok(())
}

pub(in crate::session::player::vm) fn populate_canvas<'js>(
    ctx: &Ctx<'js>,
    api: &Object<'js>,
) -> js::Result<()> {
    let host = host_from_ctx(ctx)?;
    canvas::ensure_exports(&host, ctx)?;
    let path = host
        .dom
        .path_constructor
        .borrow()
        .clone()
        .ok_or_else(|| type_error(ctx, "Path2D constructor unavailable"))?;
    let offscreen = host
        .dom
        .offscreen_constructor
        .borrow()
        .clone()
        .ok_or_else(|| type_error(ctx, "createOffscreenCanvas unavailable"))?;
    api.set("Path2D", path.restore(ctx)?)?;
    api.set("createOffscreenCanvas", offscreen.restore(ctx)?)?;
    for &name in crate::api::IMPASTO_CANVAS_EXPORTS {
        if api.contains_key(name)? {
            continue;
        }
        let function = Function::new(ctx.clone(), move |ctx: Ctx<'js>, args: Rest<Value<'js>>| {
            let host = host_from_ctx(&ctx)?;
            host.with_current(&ctx, || {
                canvas::check_side_effect(&host, &ctx)?;
                call_canvas(&host, &ctx, name, &args.0)
            })
        })?;
        function.set_name(name)?;
        api.set(name, function)?;
    }
    Ok(())
}

pub(in crate::session::player::vm) fn populate_debug<'js>(
    ctx: &Ctx<'js>,
    api: &Object<'js>,
) -> js::Result<()> {
    for &name in crate::api::IMPASTO_DEBUG_EXPORTS {
        if name == "debug" {
            api.set(name, debug(ctx)?)?;
        }
    }
    Ok(())
}

const PRIMITIVES: &[(&str, Tag)] = &[
    ("View", Tag::View),
    ("Stack", Tag::Stack),
    ("Text", Tag::Text),
    ("Scroll", Tag::Scroll),
    ("Image", Tag::Image),
    ("Overlay", Tag::Overlay),
    ("Input", Tag::Input),
    ("Canvas", Tag::Canvas),
    ("ShaderEffect", Tag::ShaderEffect),
    ("PlatformView", Tag::PlatformView),
];

const IF_FACTORY: &str = r#"(cond, props) => {
  const desc = Object.getOwnPropertyDescriptor(props, "children");
  if (desc && "value" in desc && typeof desc.value === "function") {
    const render = desc.value;
    const readWhen = () => props.when;
    return cond(
      readWhen,
      () => {
        let last;
        return render(() => {
          const current = readWhen();
          return current ? (last = current) : last;
        });
      },
      () => props.else,
    );
  }
  return cond(() => props.when, () => props.children, () => props.else);
}"#;

const EACH_FACTORY: &str = r#"(each, props) => each(() => props.of, props.children, props.key)"#;

const SPLIT_FACTORY: &str = r#"(source, groups) => {
              const result = groups.map(() => ({}));
              result.push({});
              const used = new Set();
              for (const [index, keys] of groups.entries()) {
                for (const key of keys) {
                  Object.defineProperty(result[index], key, { enumerable: true, get: () => source[key] });
                  used.add(key);
                }
              }
              for (const key of Reflect.ownKeys(source)) {
                if (!used.has(key)) Object.defineProperty(result.at(-1), key, {
                  enumerable: Object.prototype.propertyIsEnumerable.call(source, key), get: () => source[key],
                });
              }
              return result;
            }"#;

fn call<'js>(
    host: &Host,
    ctx: &Ctx<'js>,
    name: &'static str,
    args: &[Value<'js>],
) -> js::Result<Value<'js>> {
    let arg = |i| value(ctx, args, i);
    let undefined = || Value::new_undefined(ctx.clone());
    match name {
        "setTheme" => {
            let theme = Object::from_js(ctx, arg(0))?;
            let mut tokens = host.dom.tokens.borrow().clone();
            for token in theme.props::<String, Value>() {
                let (key, value) = token?;
                if value.is_number() {
                    tokens.set_number(&key, f32::from_js(ctx, value)?);
                } else if let Some(value) = value.as_string() {
                    let value = value.to_string()?;
                    if let Some(color) = impasto::style::css::parse_color(&value) {
                        let color = color_hsla(color);
                        tokens.set_color(&key, AdaptiveColor::new(color, color));
                    } else {
                        tokens.set_font(&key, value);
                    }
                } else if let Some(pair) = value.as_object() {
                    let color = |key| -> js::Result<impasto::style::Hsla> {
                        let value: String = pair.get(key)?;
                        impasto::style::css::parse_color(&value)
                            .map(color_hsla)
                            .ok_or_else(|| type_error(ctx, "invalid theme color"))
                    };
                    tokens.set_color(&key, AdaptiveColor::new(color("light")?, color("dark")?));
                }
            }
            host.enqueue(Op::SetTheme {
                tokens: Arc::new(tokens.clone()),
            });
            *host.dom.tokens.borrow_mut() = tokens;
            host.refresh_theme_signals(ctx)?;
            Ok(undefined())
        }
        "setColorScheme" => {
            let dark = match string(ctx, args, 0)?.as_str() {
                "dark" => true,
                "light" => false,
                _ => return Err(type_error(ctx, "expected light or dark")),
            };
            host.dom.dark.set(Some(dark));
            host.enqueue(Op::SetDark { dark });
            host.refresh_platform_settings(ctx)?;
            host.refresh_theme_signals(ctx)?;
            Ok(undefined())
        }
        "windowMetrics" | "platformSettings" | "colorScheme" => {
            Function::from_value(signal(host, ctx, name.to_owned())?)?.call(())
        }
        "token" => signal(host, ctx, format!("token:{}", string(ctx, args, 0)?)),
        "onFrame" | "onLayout" | "onBackGesture" => {
            subscribe(host, ctx, name, Function::from_value(arg(0))?)
        }
        "onBack" | "bindKeymap" | "requestFrameRate" => {
            let native_args = if name == "bindKeymap" {
                vec![node::number(ctx, id(host, ctx, &arg(0))?), arg(1), arg(2)]
            } else {
                args.to_vec()
            };
            let token = dispatch(host, ctx, name, &native_args)?;
            let off = match name {
                "onBack" => "offBack",
                "bindKeymap" => "unbindKeymap",
                _ => "releaseFrameRate",
            };
            let dispose = bound_fn(ctx, &[token], move |ctx, _this, _args, data| {
                let host = host_from_ctx(ctx)?;
                let token = data.first().cloned().ok_or(js::Error::Unknown)?;
                dispatch(&host, ctx, off, &[token])
            })?;
            if reactive::owner_handle(ctx)?.is_some() {
                reactive::on_cleanup(ctx, &dispose)?;
            }
            Ok(dispose.into_value())
        }
        "createFrameClock" => {
            let api = frame_clock_api(host, ctx)?;
            let create: Function = api.get("createFrameClock")?;
            create.call((arg(0),))
        }
        "createAnimationLoop" => {
            let api = frame_clock_api(host, ctx)?;
            let create: Function = api.get("createAnimationLoop")?;
            let loop_obj: Object = create.call((arg(0), arg(1)))?;
            if reactive::owner_handle(ctx)?.is_some() {
                let stop: Function = loop_obj.get("stop")?;
                reactive::on_cleanup(ctx, &stop)?;
            }
            Ok(loop_obj.into_value())
        }
        "createScrollController" => drivers::scroll(host, ctx),
        "createListPool" => list::create_pool(host, ctx, args.first().cloned()),
        "createListStore" => list::create_store(host, ctx, Rest(args.to_vec())),
        "requestFrame"
        | "setBackEnabled"
        | "setFrameRatePolicy"
        | "pointerPosition"
        | "compositionCapabilities" => dispatch(host, ctx, name, args),
        "registerTopLayer" => {
            let host_root = host
                .dom
                .overlay
                .borrow()
                .clone()
                .ok_or_else(|| type_error(ctx, "mount the UI before registering a top layer"))?
                .restore(ctx)?;
            if arg(0).is_function() {
                let dispose = mount_range(
                    host,
                    ctx,
                    &host_root,
                    &Value::new_undefined(ctx.clone()),
                    &arg(0),
                )?;
                if reactive::owner_handle(ctx)?.is_some() {
                    reactive::on_cleanup_value(ctx, &dispose)?;
                }
                Ok(dispose)
            } else {
                let id = id(host, ctx, &arg(0))?;
                let node = lookup(host, ctx, id)?;
                reconcile(host, ctx, &host_root, &[], &[node], None)?;
                let dispose = Function::new(ctx.clone(), move |ctx: Ctx<'js>| {
                    let host = host_from_ctx(&ctx)?;
                    detach_overlay(&host, &ctx, id)
                })?;
                if reactive::owner_handle(ctx)?.is_some() {
                    reactive::on_cleanup(ctx, &dispose)?;
                }
                Ok(dispose.into_value())
            }
        }
        "prefetchImage" | "clearImageCache" => {
            let (promise, resolve, reject) = ctx.promise()?;
            let callback = bound_fn(
                ctx,
                &[resolve.into_value(), reject.into_value()],
                |ctx, _this, args, data| {
                    if value(ctx, args, 0).as_bool() == Some(false) {
                        let error = Object::new(ctx.clone())?;
                        error.set("code", value(ctx, args, 1))?;
                        error.set("message", value(ctx, args, 2))?;
                        Function::from_value(data[1].clone())?.call((error,))
                    } else {
                        Function::from_value(data[0].clone())?.call(())
                    }
                },
            )?;
            let mut args = vec![if name == "clearImageCache" && arg(0).is_undefined() {
                "all".into_js(ctx)?
            } else {
                arg(0)
            }];
            if name == "prefetchImage" {
                args.push(
                    host.runtime
                        .allocate_timer_id()
                        .ok_or_else(|| type_error(ctx, "prefetch IDs exhausted"))?
                        .into_js(ctx)?,
                );
            }
            args.push(callback.into_value());
            dispatch(host, ctx, name, &args)?;
            Ok(promise.into_value())
        }
        _ => Err(type_error(ctx, "unknown public export")),
    }
}

fn call_canvas<'js>(
    host: &Host,
    ctx: &Ctx<'js>,
    name: &'static str,
    args: &[Value<'js>],
) -> js::Result<Value<'js>> {
    let arg = |i| value(ctx, args, i);
    match name {
        "invalidateCanvas" => {
            let node = id(host, ctx, &arg(0))?;
            canvas::invalidate_node(host, node.to_raw());
            Ok(Value::new_undefined(ctx.clone()))
        }
        "registerShaderProgram" => {
            let label = string(ctx, args, 0)?;
            let shader = dispatch(host, ctx, name, &[arg(1), arg(2)])?;
            host.dom
                .shaders
                .borrow_mut()
                .insert(label, GcRoot::new(ctx, shader.clone())?);
            Ok(shader)
        }
        _ => Err(type_error(ctx, "unknown canvas export")),
    }
}

fn subscribe<'js>(
    host: &Host,
    ctx: &Ctx<'js>,
    name: &'static str,
    callback: Function<'js>,
) -> js::Result<Value<'js>> {
    let token = host
        .runtime
        .allocate_timer_id()
        .ok_or_else(|| type_error(ctx, "subscription IDs exhausted"))?;
    if !host.dom.subscribers.borrow().contains_key(name) {
        let dispatcher =
            Function::new(ctx.clone(), move |ctx: Ctx<'js>, args: Rest<Value<'js>>| {
                let host = host_from_ctx(&ctx)?;
                let listeners = host
                    .dom
                    .subscribers
                    .borrow()
                    .get(name)
                    .cloned()
                    .unwrap_or_default();
                let mut result = Value::new_undefined(ctx.clone());
                let mut saw_false = false;
                for (_, listener) in listeners {
                    let call_args = if name == "onFrame" {
                        args.0.get(1).cloned().into_iter().collect()
                    } else {
                        args.0.clone()
                    };
                    let next = host.call(&ctx, &listener, call_args)?;
                    if name == "onBackGesture" {
                        if next.as_bool() == Some(true) {
                            return Ok::<_, js::Error>(Value::new_bool(ctx.clone(), true));
                        }
                        if next.as_bool() == Some(false) {
                            saw_false = true;
                        }
                        continue;
                    }
                    result = next;
                }
                if name == "onBackGesture" && saw_false {
                    return Ok::<_, js::Error>(Value::new_bool(ctx.clone(), false));
                }
                Ok::<_, js::Error>(result)
            })?;
        dispatch(host, ctx, name, &[dispatcher.into_value()])?;
    }
    host.dom
        .subscribers
        .borrow_mut()
        .entry(name)
        .or_default()
        .push((token, GcRoot::new(ctx, callback.into_value())?));
    let dispose = Function::new(ctx.clone(), move |ctx: Ctx<'js>| {
        let host = host_from_ctx(&ctx)?;
        let mut subscribers = host.dom.subscribers.borrow_mut();
        if let Some(items) = subscribers.get_mut(name) {
            items.retain(|(id, _)| *id != token);
            if items.is_empty() {
                subscribers.remove(name);
                let hook = match name {
                    "onFrame" => "frame",
                    "onLayout" => "layout",
                    _ => "backGesture",
                };
                host.nav.borrow_mut().hooks.remove(hook);
            }
        }
        Ok::<_, js::Error>(())
    })?;
    if reactive::owner_handle(ctx)?.is_some() {
        reactive::on_cleanup(ctx, &dispose)?;
    }
    Ok(dispose.into_value())
}

fn color_hsla(color: impasto::style::Color) -> impasto::style::Hsla {
    impasto::style::color::Rgba::from(color).to_hsla()
}

fn is_rtl_locale(locale: &str) -> bool {
    let Some(primary) = locale.split(['-', '_']).next() else {
        return false;
    };
    ["ar", "fa", "he", "ur", "yi", "ps", "sd", "dv", "ug", "ckb"]
        .iter()
        .any(|prefix| primary.eq_ignore_ascii_case(prefix))
}

fn scheme(host: &Host) -> &'static str {
    if host.effective_dark() {
        "dark"
    } else {
        "light"
    }
}

fn read_signal<'js>(host: &Host, ctx: &Ctx<'js>, name: &str) -> js::Result<Value<'js>> {
    match name {
        "windowMetrics" => bindings::window_metrics(host, ctx),
        "platformSettings" => {
            let settings = Object::from_js(ctx, bindings::settings(host, ctx)?)?;
            settings.set("colorScheme", scheme(host))?;
            settings.set(
                "direction",
                if is_rtl_locale(&host.inner().platform.borrow().locale) {
                    "rtl"
                } else {
                    "ltr"
                },
            )?;
            Ok(settings.into_value())
        }
        "colorScheme" => scheme(host).into_js(ctx),
        token => match host
            .dom
            .tokens
            .borrow()
            .get(token.trim_start_matches("token:"))
        {
            Some(Token::Number(number)) => number.into_js(ctx),
            Some(Token::Font(family)) => family.as_ref().into_js(ctx),
            Some(Token::Color(color)) => {
                let color = if scheme(host) == "dark" {
                    color.dark
                } else {
                    color.light
                };
                {
                    let color = impasto::style::color::Rgba::from(color);
                    format!("#{:#010x}", u32::from(color))
                        .replace("0x", "")
                        .into_js(ctx)
                }
            }
            None => ().into_js(ctx),
        },
    }
}

fn signal<'js>(host: &Host, ctx: &Ctx<'js>, name: String) -> js::Result<Value<'js>> {
    if let Some(saved) = host.dom.signals.borrow().get(&name).cloned() {
        return saved.restore(ctx);
    }
    let hash = signal_domain_hash(host, &name);
    let signal = reactive::signal(ctx, &read_signal(host, ctx, &name)?)?;
    host.dom
        .signals
        .borrow_mut()
        .insert(name.clone(), GcRoot::new(ctx, signal.clone())?);
    if let Some(hash) = hash {
        host.dom.signal_hashes.borrow_mut().insert(name, hash);
    }
    Ok(signal)
}

fn hash_f32(hasher: &mut rustc_hash::FxHasher, value: f32) {
    use std::hash::Hash;
    value.to_bits().hash(hasher);
}

fn hash_insets(hasher: &mut rustc_hash::FxHasher, insets: impasto::session::Insets) {
    hash_f32(hasher, insets.top);
    hash_f32(hasher, insets.right);
    hash_f32(hasher, insets.bottom);
    hash_f32(hasher, insets.left);
}

fn hash_rect_opt(hasher: &mut rustc_hash::FxHasher, rect: Option<impasto::ui::Rect>) {
    use std::hash::Hash;
    rect.is_some().hash(hasher);
    if let Some(r) = rect {
        hash_f32(hasher, r.x);
        hash_f32(hasher, r.y);
        hash_f32(hasher, r.w);
        hash_f32(hasher, r.h);
    }
}

fn signal_domain_hash(host: &Host, name: &str) -> Option<u64> {
    use std::hash::{Hash, Hasher};
    let mut h = rustc_hash::FxHasher::default();
    match name {
        "windowMetrics" => {
            let m = host.inner().window_metrics.get();
            let d = host.inner().window_display.borrow();
            hash_f32(&mut h, m.width);
            hash_f32(&mut h, m.height);
            hash_f32(&mut h, m.device_pixel_ratio);
            hash_insets(&mut h, m.padding);
            hash_insets(&mut h, m.view_insets);
            hash_insets(&mut h, m.system_gesture_insets);
            m.fullscreen.hash(&mut h);
            hash_f32(&mut h, m.titlebar_area.x);
            hash_f32(&mut h, m.titlebar_area.y);
            hash_f32(&mut h, m.titlebar_area.w);
            hash_f32(&mut h, m.titlebar_area.h);
            hash_rect_opt(&mut h, m.keyboard_occlusion);
            m.keyboard_animation.is_some().hash(&mut h);
            if let Some(anim) = m.keyboard_animation {
                anim.duration_ms.hash(&mut h);
                std::mem::discriminant(&anim.curve).hash(&mut h);
            }
            d.display_id.hash(&mut h);
            d.refresh_rate.is_some().hash(&mut h);
            if let Some(rr) = d.refresh_rate {
                hash_f32(&mut h, rr);
            }
            d.features.len().hash(&mut h);
            for f in &d.features {
                hash_f32(&mut h, f.bounds.x);
                hash_f32(&mut h, f.bounds.y);
                hash_f32(&mut h, f.bounds.w);
                hash_f32(&mut h, f.bounds.h);
                std::mem::discriminant(&f.kind).hash(&mut h);
                f.posture.map(|p| std::mem::discriminant(&p)).hash(&mut h);
                f.separating.hash(&mut h);
            }
            Some(h.finish())
        }
        "platformSettings" => {
            let s = host.inner().platform.borrow();
            s.locale.hash(&mut h);
            hash_f32(&mut h, s.text_scale);
            std::mem::discriminant(&s.brightness).hash(&mut h);
            s.reduce_motion.hash(&mut h);
            s.reduce_transparency.hash(&mut h);
            s.bold_text.hash(&mut h);
            s.high_contrast.hash(&mut h);
            scheme(host).hash(&mut h);
            Some(h.finish())
        }
        "colorScheme" => {
            scheme(host).hash(&mut h);
            Some(h.finish())
        }
        token => {
            let dark = scheme(host) == "dark";
            match host
                .dom
                .tokens
                .borrow()
                .get(token.trim_start_matches("token:"))
            {
                Some(Token::Number(n)) => {
                    0u8.hash(&mut h);
                    n.to_bits().hash(&mut h);
                }
                Some(Token::Font(f)) => {
                    1u8.hash(&mut h);
                    f.hash(&mut h);
                }
                Some(Token::Color(c)) => {
                    2u8.hash(&mut h);
                    let color =
                        impasto::style::color::Rgba::from(if dark { c.dark } else { c.light });
                    u32::from(color).hash(&mut h);
                }
                None => {
                    3u8.hash(&mut h);
                }
            }
            Some(h.finish())
        }
    }
}

impl Host {
    fn refresh_signal_if_changed(&self, ctx: &Ctx<'_>, name: &str) -> js::Result<()> {
        let saved = self.dom.signals.borrow().get(name).cloned();
        let Some(saved) = saved else {
            return Ok(());
        };
        let next_hash = signal_domain_hash(self, name);
        if let Some(h) = next_hash
            && self.dom.signal_hashes.borrow().get(name).copied() == Some(h)
        {
            return Ok(());
        }
        let value = read_signal(self, ctx, name)?;
        reactive::write(ctx, &saved.restore(ctx)?, &value)?;
        if let Some(h) = next_hash {
            self.dom
                .signal_hashes
                .borrow_mut()
                .insert(name.to_owned(), h);
        }
        Ok(())
    }

    pub(in crate::session::player::vm) fn refresh_window_metrics(
        &self,
        ctx: &Ctx<'_>,
    ) -> js::Result<()> {
        self.refresh_signal_if_changed(ctx, "windowMetrics")
    }

    pub(in crate::session::player::vm) fn refresh_platform_settings(
        &self,
        ctx: &Ctx<'_>,
    ) -> js::Result<()> {
        self.refresh_signal_if_changed(ctx, "platformSettings")?;
        self.refresh_signal_if_changed(ctx, "colorScheme")
    }

    pub(in crate::session::player::vm) fn refresh_theme_signals(
        &self,
        ctx: &Ctx<'_>,
    ) -> js::Result<()> {
        let names: Vec<String> = self
            .dom
            .signals
            .borrow()
            .keys()
            .filter(|k| k.as_str() == "colorScheme" || k.starts_with("token:"))
            .cloned()
            .collect();
        for name in names {
            self.refresh_signal_if_changed(ctx, &name)?;
        }
        Ok(())
    }
}

fn debug<'js>(ctx: &Ctx<'js>) -> js::Result<Object<'js>> {
    let debug = Object::new(ctx.clone())?;
    for (name, target) in [
        ("snapshot", "debugSnapshot"),
        ("layoutIssues", "debugLayoutIssues"),
        ("memory", "debugMemory"),
        ("sceneRect", "sceneRect"),
        ("rect", "rect"),
        ("setPointerTrace", "debugSetPointerTrace"),
        ("lastPointer", "debugLastPointer"),
        ("probe", "debugProbe"),
        ("setDebugOwned", "debugSetOwned"),
        ("nodeDetail", "debugNodeDetail"),
    ] {
        debug.set(
            name,
            Function::new(ctx.clone(), move |ctx: Ctx<'js>, args: Rest<Value<'js>>| {
                let host = host_from_ctx(&ctx)?;
                host.with_current(&ctx, || {
                    let mut args = args.0;
                    if matches!(name, "rect" | "setDebugOwned") {
                        let node = id(&host, &ctx, &value(&ctx, &args, 0))?;
                        args[0] = node::number(&ctx, node);
                    }
                    if name == "nodeDetail" {
                        let node = bindings::node_id(&ctx, &args, 0)?;
                        commit_read(&host, &ctx)?;
                        let tree = host.inner().tree.borrow();
                        return tree.debug_inspector_node(node).into_js(&ctx);
                    }
                    dispatch(&host, &ctx, target, &args)
                })
            })?,
        )?;
    }
    Ok(debug)
}

fn frame_clock_api<'js>(host: &Host, ctx: &Ctx<'js>) -> js::Result<Object<'js>> {
    if let Some(saved) = host.dom.frame_clock_api.borrow().clone() {
        return saved.restore(ctx).and_then(Object::from_value);
    }
    let factory: Function = ctx.eval(include_str!("frame_clock.js"))?;
    let acquire_frame_rate = Function::new(ctx.clone(), |ctx: Ctx<'js>, policy: Value<'js>| {
        let host = host_from_ctx(&ctx)?;
        let token = dispatch(&host, &ctx, "requestFrameRate", &[policy])?;
        let release = bound_fn(&ctx, &[token], |ctx, _this, _args, data| {
            let host = host_from_ctx(ctx)?;
            let token = data.first().cloned().ok_or(js::Error::Unknown)?;
            dispatch(&host, ctx, "releaseFrameRate", &[token])
        })?;
        Ok::<_, js::Error>(release)
    })?;
    let is_reduce_motion = Function::new(ctx.clone(), |ctx: Ctx<'js>| {
        let host = host_from_ctx(&ctx)?;
        Ok::<_, js::Error>(host.inner().reduce_motion.get())
    })?;
    let api: Object = factory.call((acquire_frame_rate, is_reduce_motion))?;
    *host.dom.frame_clock_api.borrow_mut() = Some(GcRoot::new(ctx, api.clone().into_value())?);
    Ok(api)
}

fn cached_function<'js>(
    ctx: &Ctx<'js>,
    cache: &RefCell<Option<Saved>>,
    source: &str,
) -> js::Result<Function<'js>> {
    let saved = cache.borrow().clone();
    if let Some(saved) = saved {
        return saved.restore(ctx).and_then(Function::from_value);
    }
    let function: Function = ctx.eval(source)?;
    *cache.borrow_mut() = Some(GcRoot::new(ctx, function.clone().into_value())?);
    Ok(function)
}

pub(super) fn vector<'js>(
    host: &Host,
    ctx: &Ctx<'js>,
    args: &[Value<'js>],
) -> js::Result<Value<'js>> {
    let factory = cached_function(ctx, &host.dom.vector_factory, include_str!("vector.js"))?;
    canvas::ensure_exports(host, ctx)?;
    let path = host
        .dom
        .path_constructor
        .borrow()
        .clone()
        .ok_or_else(|| type_error(ctx, "Path2D constructor unavailable"))?
        .restore(ctx)?;
    factory.call((path, args.to_vec()))
}

pub(super) fn list<'js>(host: &Host, ctx: &Ctx<'js>, props: Value<'js>) -> js::Result<Value<'js>> {
    list::create(host, ctx, props)
}
