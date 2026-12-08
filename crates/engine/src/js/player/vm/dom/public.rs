//! Public native application APIs and the host component fallbacks.

use super::*;
use crate::js::player::bridge;
use style::{AdaptiveColor, tokens::Token};

pub(in crate::js::player::vm) fn populate_public<'js>(
    ctx: &Ctx<'js>,
    api: &Object<'js>,
) -> rquickjs::Result<()> {
    let host = host_from_ctx(ctx)?;
    let path = host.dom.path_constructor.borrow().clone();
    if let Some(path) = path {
        api.set("Path2D", path.restore(ctx)?)?;
    } else {
        canvas::install_exports(ctx, api)?;
        api.remove("bindCanvas")?;
        let path: Value = api.get("Path2D")?;
        *host.dom.path_constructor.borrow_mut() = Some(Persistent::save(ctx, path));
    }
    for &name in impasto_api::IMPASTO_EXPORTS {
        if api.contains_key(name)? {
            continue;
        }
        if name == "debug" {
            api.set(name, debug(ctx)?)?;
            continue;
        }
        if name == "mount" {
            api.set(name, new_cfunc(ctx, mount_entry, c"mount", 1)?)?;
            continue;
        }
        if let Some(index) = PRIMITIVES
            .iter()
            .position(|&(primitive, _)| primitive == name)
        {
            let context = raw::Context::from_ctx(ctx);
            let index = c_int::try_from(index).map_err(|_| rquickjs::Error::Allocation)?;
            let raw = context.function(primitive, index, &mut [])?;
            let function = Function::from_value(context.wrap(ctx, raw.raw()))?;
            function.set_name(name)?;
            api.set(name, function)?;
            continue;
        }
        let direct = match name {
            "List" => Some(new_cfunc(ctx, rt_list, c"List", 1)?),
            "focused" => Some(new_cfunc(ctx, focused, c"focused", 0)?),
            "dismissKeyboard" => Some(new_cfunc(ctx, dismiss_keyboard, c"dismissKeyboard", 0)?),
            "split" => Some(new_cfunc(ctx, split, c"split", 1)?),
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

#[expect(
    unsafe_code,
    reason = "the native call frame lends the context and its arguments"
)]
unsafe extern "C" fn mount_entry(
    cx: *mut qjs::JSContext,
    _this: qjs::JSValue,
    argc: c_int,
    argv: *mut qjs::JSValue,
) -> qjs::JSValue {
    // SAFETY: the native call frame lends the context and its arguments.
    unsafe {
        raw::enter(cx, argc, argv, |frame| {
            if !frame.context.is_function(frame.arg(0)) {
                return Err(frame.context.type_error("mount requires a function"));
            }
            mount_raw(frame.host, frame.context, &frame.renderer, frame.arg(0))
        })
    }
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

#[expect(
    unsafe_code,
    reason = "QuickJS lends its frame and props while the native component runs"
)]
unsafe extern "C" fn primitive(
    cx: *mut qjs::JSContext,
    _this: qjs::JSValue,
    argc: c_int,
    argv: *mut qjs::JSValue,
    magic: c_int,
    _captures: *mut qjs::JSValue,
) -> qjs::JSValue {
    // SAFETY: QuickJS lends its frame and props while the native component runs.
    unsafe {
        raw::enter(cx, argc, argv, |frame| {
            let &(_, tag) = PRIMITIVES
                .get(magic as usize)
                .ok_or(rquickjs::Error::Unknown)?;
            let context = frame.context;
            let node = context.owned(create_element(frame.host, context, tag)?)?;
            let props = frame.arg(0);
            if qjs::JS_IsObject(props) {
                let _spread = context.owned(spread::create(
                    frame.host,
                    context,
                    &frame.renderer,
                    [
                        node.raw(),
                        props,
                        qjs::JS_MKVAL(qjs::JS_TAG_BOOL, 1),
                        qjs::JS_UNDEFINED,
                    ],
                )?)?;
                if context.has(props, frame.host.dom.fixed_atom("children"))? {
                    let read = context.function(spread::read_children, 0, &mut [props])?;
                    insert_raw(
                        frame.host,
                        context,
                        &frame.renderer,
                        node.raw(),
                        read.raw(),
                        qjs::JS_UNDEFINED,
                    )?;
                }
            }
            Ok(node.take())
        })
    }
}

#[expect(
    unsafe_code,
    reason = "QuickJS lends the active context and argument array"
)]
unsafe extern "C" fn focused(
    cx: *mut qjs::JSContext,
    _this: qjs::JSValue,
    argc: c_int,
    argv: *mut qjs::JSValue,
) -> qjs::JSValue {
    // SAFETY: QuickJS lends the active context and argument array.
    unsafe {
        raw::enter_query(cx, argc, argv, |frame| {
            frame
                .host
                .commit_pending()
                .map_err(|e| frame.context.type_error(&e.to_string()))?;
            let focused = frame.host.inner().tree.borrow().focused();
            Ok(focused.map_or(qjs::JS_NULL, |id| {
                node::lookup_raw(frame.host, frame.context, id)
            }))
        })
    }
}

#[expect(
    unsafe_code,
    reason = "QuickJS lends the active context and argument array"
)]
unsafe extern "C" fn dismiss_keyboard(
    cx: *mut qjs::JSContext,
    _this: qjs::JSValue,
    argc: c_int,
    argv: *mut qjs::JSValue,
) -> qjs::JSValue {
    // SAFETY: QuickJS lends the active context and argument array.
    unsafe {
        raw::enter(cx, argc, argv, |frame| {
            bridge::hide_ime(frame.host.inner());
            Ok(qjs::JS_UNDEFINED)
        })
    }
}

#[expect(
    unsafe_code,
    reason = "QuickJS lends the active context and all group arguments"
)]
unsafe extern "C" fn split(
    cx: *mut qjs::JSContext,
    _this: qjs::JSValue,
    argc: c_int,
    argv: *mut qjs::JSValue,
) -> qjs::JSValue {
    // SAFETY: QuickJS lends the active context and all group arguments.
    unsafe {
        raw::enter(cx, argc, argv, |frame| {
            let context = frame.context;
            let source = frame.arg(0);
            if !qjs::JS_IsObject(source) {
                return Err(context.type_error("split expects a props object"));
            }
            let groups = context.array()?;
            for (index, &group) in frame.args().iter().skip(1).enumerate() {
                let index = u32::try_from(index).map_err(|_| rquickjs::Error::Allocation)?;
                context.define_index(groups.raw(), index, group)?;
            }
            context.local(|ctx| {
                let read = cached_function(ctx, &frame.host.dom.split, SPLIT_FACTORY)?;
                context
                    .call(
                        read.as_raw(),
                        qjs::JS_UNDEFINED,
                        &mut [source, groups.raw()],
                    )
                    .map(raw::Owned::take)
            })
        })
    }
}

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

#[expect(
    unsafe_code,
    reason = "the primary context and arguments remain live through mount and cleanup registration"
)]
fn call<'js>(
    host: &Host,
    ctx: &Ctx<'js>,
    name: &'static str,
    args: &[Value<'js>],
) -> rquickjs::Result<Value<'js>> {
    let arg = |i| value(ctx, args, i);
    let undefined = || Value::new_undefined(ctx.clone());
    match name {
        "setTheme" => {
            let theme = Object::from_js(ctx, arg(0))?;
            let mut tokens = style::theme_vars::tokens_of(None)
                .map_err(|error| type_error(ctx, &error.to_string()))?;
            for token in theme.props::<String, Value>() {
                let (key, value) = token?;
                if value.is_number() {
                    tokens.set_number(&key, f32::from_js(ctx, value)?);
                } else if let Some(value) = value.as_string() {
                    let value = value.to_string()?;
                    if let Some(color) = style::css::parse_color(&value) {
                        let color = color_hsla(color);
                        tokens.set_color(&key, AdaptiveColor::new(color, color));
                    } else {
                        tokens.set_font(&key, value);
                    }
                } else if let Some(pair) = value.as_object() {
                    let color = |key| -> rquickjs::Result<style::Hsla> {
                        let value: String = pair.get(key)?;
                        style::css::parse_color(&value)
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
            host.refresh_native_signals(ctx)?;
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
            host.refresh_native_signals(ctx)?;
            Ok(undefined())
        }
        "windowMetrics" | "platformSettings" | "colorScheme" => {
            Function::from_value(signal(host, ctx, name.to_owned())?)?.call(())
        }
        "token" => signal(host, ctx, format!("token:{}", string(ctx, args, 0)?)),
        "onFrame" | "onLayout" | "onBackGesture" => {
            subscribe(host, ctx, name, Function::from_value(arg(0))?)
        }
        "onBack" | "bindKeymap" => {
            let native_args = if name == "bindKeymap" {
                vec![node::number(ctx, id(host, ctx, &arg(0))?), arg(1), arg(2)]
            } else {
                args.to_vec()
            };
            let token = dispatch(host, ctx, name, &native_args)?;
            let off = if name == "onBack" {
                "offBack"
            } else {
                "unbindKeymap"
            };
            let dispose = bound(host, ctx, token, move |ctx, This(token), _| {
                dispatch(host_from_ctx(&ctx)?.as_ref(), &ctx, off, &[token])
            })?;
            if reactive::owner_handle(ctx)?.is_some() {
                reactive::on_cleanup(ctx, &dispose)?;
            }
            Ok(dispose.into_value())
        }
        "createScrollController" => drivers::scroll(host, ctx),
        "requestFrame" | "setBackEnabled" | "pointerPosition" | "compositionCapabilities" => {
            dispatch(host, ctx, name, args)
        }
        "animate" => {
            let mut args = args.to_vec();
            let node = id(host, ctx, &arg(0))?;
            args[0] = node::number(ctx, node);
            dispatch(host, ctx, name, &args)
        }
        "stopAnimation" => {
            let raw = bindings::handle(ctx, args, 0)?;
            host.enqueue(Op::StopAnimation(crate::scene::CompositorTrackId(raw)));
            Ok(undefined())
        }
        "registerShaderProgram" => {
            let label = string(ctx, args, 0)?;
            let shader = dispatch(host, ctx, name, &[arg(1), arg(2)])?;
            host.dom
                .shaders
                .borrow_mut()
                .insert(label, Persistent::save(ctx, shader.clone()));
            Ok(shader)
        }
        "registerTopLayer" => {
            let host_root = host
                .dom
                .overlay
                .borrow()
                .clone()
                .ok_or_else(|| type_error(ctx, "mount the UI before registering a top layer"))?
                .restore(ctx)?;
            if let Some(layer) = arg(0).as_function().cloned() {
                let context = raw::Context::from_ctx(ctx);
                // SAFETY: the primary context and arguments remain live through mount and cleanup registration.
                let dispose = unsafe {
                    reactive::with_raw_renderer(context.cx, |renderer| {
                        let dispose = context.owned(mount_range(
                            host,
                            context,
                            &renderer,
                            host_root.as_raw(),
                            qjs::JS_UNDEFINED,
                            layer.as_raw(),
                        )?)?;
                        if renderer.owner_handle().is_some() {
                            renderer.on_cleanup(dispose.raw());
                        }
                        Ok::<_, rquickjs::Error>(Value::from_raw(ctx.clone(), dispose.take()))
                    })
                }
                .ok_or(rquickjs::Error::Unknown)??;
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
            let callback = bound(host, ctx, vec![resolve, reject], |ctx, This(data), args| {
                let data = Array::from_js(&ctx, data)?;
                if value(&ctx, &args.0, 0).as_bool() == Some(false) {
                    let error = Object::new(ctx.clone())?;
                    error.set("code", value(&ctx, &args.0, 1))?;
                    error.set("message", value(&ctx, &args.0, 2))?;
                    data.get::<Function>(1)?.call((error,))
                } else {
                    data.get::<Function>(0)?.call(())
                }
            })?;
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

fn subscribe<'js>(
    host: &Host,
    ctx: &Ctx<'js>,
    name: &'static str,
    callback: Function<'js>,
) -> rquickjs::Result<Value<'js>> {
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
                for (_, listener) in listeners {
                    let args = if name == "onFrame" {
                        args.0.get(1).cloned().into_iter().collect()
                    } else {
                        args.0.clone()
                    };
                    result = host.call(&ctx, &listener, args)?;
                }
                Ok::<_, rquickjs::Error>(result)
            })?;
        dispatch(host, ctx, name, &[dispatcher.into_value()])?;
    }
    host.dom
        .subscribers
        .borrow_mut()
        .entry(name)
        .or_default()
        .push((token, Persistent::save(ctx, callback.into_value())));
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
                host.refs.borrow_mut().hooks.remove(hook);
            }
        }
        Ok::<_, rquickjs::Error>(())
    })?;
    if reactive::owner_handle(ctx)?.is_some() {
        reactive::on_cleanup(ctx, &dispose)?;
    }
    Ok(dispose.into_value())
}

fn color_hsla(color: style::Color) -> style::Hsla {
    style::color::Rgba::from(color).to_hsla()
}

fn scheme(host: &Host) -> &'static str {
    if host.effective_dark() {
        "dark"
    } else {
        "light"
    }
}

fn read_signal<'js>(host: &Host, ctx: &Ctx<'js>, name: &str) -> rquickjs::Result<Value<'js>> {
    match name {
        "windowMetrics" => bindings::window_metrics(host, ctx),
        "platformSettings" => {
            let settings = Object::from_js(ctx, bindings::settings(host, ctx)?)?;
            settings.set("colorScheme", scheme(host))?;
            settings.set(
                "direction",
                match host
                    .inner()
                    .platform
                    .borrow()
                    .locale
                    .split(['-', '_'])
                    .next()
                {
                    Some("ar" | "fa" | "he" | "ur") => "rtl",
                    _ => "ltr",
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
                    let color = style::color::Rgba::from(color);
                    format!("#{:#010x}", u32::from(color))
                        .replace("0x", "")
                        .into_js(ctx)
                }
            }
            None => ().into_js(ctx),
        },
    }
}

fn signal<'js>(host: &Host, ctx: &Ctx<'js>, name: String) -> rquickjs::Result<Value<'js>> {
    if let Some(saved) = host.dom.signals.borrow().get(&name).cloned() {
        return saved.restore(ctx);
    }
    let signal = reactive::signal(ctx, &read_signal(host, ctx, &name)?)?;
    host.dom
        .signals
        .borrow_mut()
        .insert(name, Persistent::save(ctx, signal.clone()));
    Ok(signal)
}

impl Host {
    pub(in crate::js::player::vm) fn refresh_native_signals(
        &self,
        ctx: &Ctx<'_>,
    ) -> rquickjs::Result<()> {
        let signals = self.dom.signals.borrow().clone();
        for (name, saved) in signals {
            reactive::write(ctx, &saved.restore(ctx)?, &read_signal(self, ctx, &name)?)?;
        }
        Ok(())
    }
}

fn debug<'js>(ctx: &Ctx<'js>) -> rquickjs::Result<Object<'js>> {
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

fn cached_function<'js>(
    ctx: &Ctx<'js>,
    cache: &RefCell<Option<Persistent<Function<'static>>>>,
    source: &str,
) -> rquickjs::Result<Function<'js>> {
    let saved = cache.borrow().clone();
    if let Some(saved) = saved {
        return saved.restore(ctx);
    }
    let function: Function = ctx.eval(source)?;
    *cache.borrow_mut() = Some(Persistent::save(ctx, function.clone()));
    Ok(function)
}

pub(super) fn vector<'js>(
    host: &Host,
    ctx: &Ctx<'js>,
    args: &[Value<'js>],
) -> rquickjs::Result<Value<'js>> {
    let factory = cached_function(ctx, &host.dom.vector_factory, include_str!("vector.js"))?;
    let path = host.dom.path_constructor.borrow().clone();
    let path = match path {
        Some(path) => path.restore(ctx)?,
        None => {
            let exports = Object::new(ctx.clone())?;
            canvas::install_exports(ctx, &exports)?;
            let path: Value = exports.get("Path2D")?;
            *host.dom.path_constructor.borrow_mut() = Some(Persistent::save(ctx, path.clone()));
            path
        }
    };
    factory.call((path, args.to_vec()))
}

pub(super) fn list<'js>(
    host: &Host,
    ctx: &Ctx<'js>,
    props: Value<'js>,
) -> rquickjs::Result<Value<'js>> {
    list::create(host, ctx, props)
}
