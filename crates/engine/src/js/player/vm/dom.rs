//! QuickJS-owned nodes and the host operations used by compiled JSX.

mod flow;
pub(super) mod list;
pub(super) mod node;
mod props;
mod public;
pub(super) mod raw;
mod spread;
mod topology;

use std::ffi::c_int;
use std::ptr::{self, NonNull};

use rquickjs::{
    Array, FromJs,
    function::{Rest, This},
    qjs,
};
use rustc_hash::FxHashSet;

use super::bindings::{commit_read, dispatch, string, value};
use super::protocol::PropId;
use super::*;
use crate::tree::ops::{CreateKind, Op, RangeReconciliation, Reply, SyncOp};
use crate::tree::topology::{InsertPlan, RangePlan, Topology};

use node::Tag;
pub(super) use node::{Dom, id, lookup};
pub(super) use public::populate_public;

const MAX_DEPTH: usize = 64;
const MAX_VALUES: usize = 1 << 20;

struct ChildRangeData {
    parent: qjs::JSValue,
    parent_id: crate::NodeId,
    marker: qjs::JSValue,
    marker_id: Option<crate::NodeId>,
    previous: Vec<(crate::NodeId, qjs::JSValue)>,
    single_literal: Option<crate::NodeId>,
    revision: u64,
}

#[expect(
    unsafe_code,
    reason = "reads opaque slot against our registered `child_range_class` ID"
)]
fn child_range_ptr(host: &Host, value: qjs::JSValue) -> Option<*mut ChildRangeData> {
    // SAFETY: reads opaque slot against our registered `child_range_class` ID.
    let ptr: *mut ChildRangeData =
        unsafe { qjs::JS_GetOpaque(value, host.dom.child_range_class.get()).cast() };
    (!ptr.is_null()).then_some(ptr)
}

#[expect(
    unsafe_code,
    reason = "finalizer only runs for instances carrying our `ChildRangeData` box"
)]
unsafe extern "C" fn child_range_finalize(rt: *mut qjs::JSRuntime, value: qjs::JSValue) {
    // SAFETY: finalizer only runs for instances carrying our `ChildRangeData` box.
    let ptr: *mut ChildRangeData =
        unsafe { qjs::JS_GetOpaque(value, qjs::JS_GetClassID(value)).cast() };
    if !ptr.is_null() {
        // SAFETY: `ptr` was allocated with `Box::into_raw` when constructing the JS object.
        let boxed = unsafe { Box::from_raw(ptr) };
        let ChildRangeData {
            parent,
            marker,
            previous,
            ..
        } = *boxed;
        // SAFETY: `rt` owns these duplicated JSValues until this finalizer frees them.
        unsafe {
            qjs::JS_FreeValueRT(rt, parent);
            qjs::JS_FreeValueRT(rt, marker);
            for (_, v) in previous {
                qjs::JS_FreeValueRT(rt, v);
            }
        }
    }
}

#[expect(
    unsafe_code,
    reason = "mark callback only runs for instances carrying our `ChildRangeData` box"
)]
unsafe extern "C" fn child_range_mark(
    rt: *mut qjs::JSRuntime,
    value: qjs::JSValue,
    mark: qjs::JS_MarkFunc,
) {
    // SAFETY: mark callback only runs for instances carrying our `ChildRangeData` box.
    let ptr: *mut ChildRangeData =
        unsafe { qjs::JS_GetOpaque(value, qjs::JS_GetClassID(value)).cast() };
    if !ptr.is_null() {
        // SAFETY: `ptr` remains valid while the GC traces this live object.
        unsafe {
            let data = &*ptr;
            qjs::JS_MarkValue(rt, data.parent, mark);
            if !qjs::JS_IsUndefined(data.marker) {
                qjs::JS_MarkValue(rt, data.marker, mark);
            }
            for &(_, v) in &data.previous {
                qjs::JS_MarkValue(rt, v, mark);
            }
        }
    }
}

#[expect(
    unsafe_code,
    reason = "registers a per-runtime QuickJS class on the owning thread"
)]
pub(super) fn register_child_range_class(ctx: &Ctx<'_>) -> rquickjs::Result<qjs::JSClassID> {
    let mut class = 0;
    let raw = ctx.as_raw().as_ptr();
    // SAFETY: registers a per-runtime QuickJS class on the owning thread.
    unsafe {
        let rt = qjs::JS_GetRuntime(raw);
        qjs::JS_NewClassID(rt, &mut class);
        let definition = qjs::JSClassDef {
            class_name: c"ChildRange".as_ptr(),
            finalizer: Some(child_range_finalize),
            gc_mark: Some(child_range_mark),
            call: None,
            exotic: ptr::null_mut(),
        };
        if qjs::JS_NewClass(rt, class, &definition) < 0 {
            return Err(rquickjs::Error::Allocation);
        }
    }
    Ok(class)
}

#[expect(
    unsafe_code,
    reason = "`bound` always passes a 2-element data array `[callback, data]`"
)]
unsafe extern "C" fn bound_trampoline(
    cx: *mut qjs::JSContext,
    _this: qjs::JSValue,
    argc: c_int,
    argv: *mut qjs::JSValue,
    _magic: c_int,
    func_data: *mut qjs::JSValue,
) -> qjs::JSValue {
    // SAFETY: `bound` always passes a 2-element data array `[callback, data]`.
    unsafe { qjs::JS_Call(cx, *func_data, *func_data.add(1), argc, argv) }
}

#[expect(
    unsafe_code,
    reason = "`data` points to `len` valid JSValues on the current context"
)]
pub(super) fn new_cfunc_data<'js>(
    ctx: &Ctx<'js>,
    f: unsafe extern "C" fn(
        *mut qjs::JSContext,
        qjs::JSValue,
        c_int,
        *mut qjs::JSValue,
        c_int,
        *mut qjs::JSValue,
    ) -> qjs::JSValue,
    length: c_int,
    magic: c_int,
    data: &mut [qjs::JSValue],
) -> rquickjs::Result<Value<'js>> {
    let cx = ctx.as_raw().as_ptr();
    let len = c_int::try_from(data.len()).map_err(|_| rquickjs::Error::Allocation)?;
    // SAFETY: `data` points to `len` valid JSValues on the current context.
    let raw =
        unsafe { qjs::JS_NewCFunctionData(cx, Some(f), length, magic, len, data.as_mut_ptr()) };
    // SAFETY: checks exception tag on returned JSValue.
    let is_ex = unsafe { qjs::JS_IsException(raw) };
    if is_ex {
        return Err(rquickjs::Error::Exception);
    }
    // SAFETY: `raw` is a newly allocated owned JSValue.
    Ok(unsafe { Value::from_raw(ctx.clone(), raw) })
}

#[expect(
    unsafe_code,
    reason = "registers a static NUL-terminated C function on `cx`"
)]
fn new_cfunc<'js>(
    ctx: &Ctx<'js>,
    f: unsafe extern "C" fn(
        *mut qjs::JSContext,
        qjs::JSValue,
        c_int,
        *mut qjs::JSValue,
    ) -> qjs::JSValue,
    name: &'static std::ffi::CStr,
    length: c_int,
) -> rquickjs::Result<Function<'js>> {
    let cx = ctx.as_raw().as_ptr();
    // SAFETY: registers a static NUL-terminated C function on `cx`.
    let raw = unsafe {
        qjs::JS_NewCFunction2(
            cx,
            Some(f),
            name.as_ptr(),
            length,
            qjs::JSCFunctionEnum_JS_CFUNC_generic,
            0,
        )
    };
    // SAFETY: checks exception tag on returned JSValue.
    let is_ex = unsafe { qjs::JS_IsException(raw) };
    if is_ex {
        return Err(rquickjs::Error::Exception);
    }
    // SAFETY: `raw` is a newly allocated owned JSFunction value.
    let val = unsafe { Value::from_raw(ctx.clone(), raw) };
    Function::from_value(val)
}

pub(super) fn install(host: &Host, ctx: &Ctx<'_>) -> rquickjs::Result<()> {
    node::install(host, ctx)?;
    drivers::install(host, ctx)?;
    flow::install(host, raw::Context::from_ctx(ctx))?;
    spread::install(host, raw::Context::from_ctx(ctx))?;
    let invoke = new_cfunc(ctx, hot_invoke, c"invoke", 2)?;
    host.dom
        .hot_invoke
        .replace(Some(Persistent::save(ctx, invoke.into_value())));
    Ok(())
}

/// Bind native closures through QuickJS C function data so the collector sees their inputs
/// without calling `Function.prototype.bind`.
pub(super) fn bound<'js>(
    _host: &Host,
    ctx: &Ctx<'js>,
    data: impl IntoJs<'js>,
    run: impl Fn(Ctx<'js>, This<Value<'js>>, Rest<Value<'js>>) -> rquickjs::Result<Value<'js>> + 'js,
) -> rquickjs::Result<Function<'js>> {
    let callback = Function::new(
        ctx.clone(),
        move |ctx: Ctx<'js>, data: This<Value<'js>>, args: Rest<Value<'js>>| {
            let host = host_from_ctx(&ctx)?;
            host.with_current(&ctx, || run(ctx.clone(), data, args))
        },
    )?;
    let data = data.into_js(ctx)?;
    let val = new_cfunc_data(
        ctx,
        bound_trampoline,
        0,
        0,
        &mut [callback.as_value().as_raw(), data.as_raw()],
    )?;
    Function::from_value(val)
}

#[expect(
    unsafe_code,
    reason = "QuickJS lends this context and argument array for the callback"
)]
unsafe extern "C" fn rt_element(
    cx: *mut qjs::JSContext,
    _this: qjs::JSValue,
    argc: c_int,
    argv: *mut qjs::JSValue,
) -> qjs::JSValue {
    // SAFETY: QuickJS lends this context and argument array for the callback.
    unsafe {
        raw::enter(cx, argc, argv, |frame| {
            let tag = frame.context.with_string(frame.arg(0), Tag::parse)?;
            let Some(tag) = tag else {
                return Ok(frame.context.throw_type(c"unknown JSX host element"));
            };
            let node = frame
                .context
                .owned(create_element(frame.host, frame.context, tag)?)?;
            for &[name, value] in frame.args().get(1..).unwrap_or_default().as_chunks::<2>().0 {
                if frame.host.should_abort() {
                    return Err(frame
                        .context
                        .local(|ctx| frame.host.runtime.extension().throw_interrupted(ctx)));
                }
                let name = frame.context.atom(name)?;
                props::set_atom(frame.host, frame.context, node.raw(), name.raw(), value)?;
            }
            Ok(node.take())
        })
    }
}

fn create_element(
    host: &Host,
    context: raw::Context<'_>,
    tag: Tag,
) -> rquickjs::Result<qjs::JSValue> {
    if matches!(tag, Tag::Input | Tag::Overlay) {
        return context.local(|ctx| {
            node::create(host, ctx, tag, String::new()).map(|node| context.dup(node.as_raw()))
        });
    }
    node::create_raw(host, context, tag, String::new())
}

#[expect(
    unsafe_code,
    reason = "QuickJS lends this context and argument array for the callback"
)]
unsafe extern "C" fn rt_text(
    cx: *mut qjs::JSContext,
    _this: qjs::JSValue,
    argc: c_int,
    argv: *mut qjs::JSValue,
) -> qjs::JSValue {
    // SAFETY: QuickJS lends this context and argument array for the callback.
    unsafe {
        raw::enter(cx, argc, argv, |frame| {
            let text = frame.context.with_string(frame.arg(0), str::to_owned)?;
            node::create_raw(frame.host, frame.context, Tag::Literal, text)
        })
    }
}

#[expect(
    unsafe_code,
    reason = "QuickJS lends this context and argument array for the callback"
)]
unsafe extern "C" fn rt_append(
    cx: *mut qjs::JSContext,
    _this: qjs::JSValue,
    argc: c_int,
    argv: *mut qjs::JSValue,
) -> qjs::JSValue {
    // SAFETY: QuickJS lends this context and argument array for the callback.
    unsafe {
        raw::enter(cx, argc, argv, |frame| {
            append_one(frame.host, frame.context, frame.arg(0), frame.arg(1))?;
            for &child in frame.args().get(2..).unwrap_or_default() {
                if frame.host.should_abort() {
                    return Err(frame
                        .context
                        .local(|ctx| frame.host.runtime.extension().throw_interrupted(ctx)));
                }
                append_one(frame.host, frame.context, frame.arg(0), child)?;
            }
            Ok(frame.context.dup(frame.arg(0)))
        })
    }
}

pub(super) fn set_node_text(
    host: &Host,
    context: raw::Context<'_>,
    id: crate::NodeId,
    text: Arc<str>,
) -> rquickjs::Result<()> {
    if !matches!(
        node::lookup_tag(host, id),
        Some(Tag::Text | Tag::Literal | Tag::Input)
    ) {
        return Err(context.type_error("node is not text"));
    }
    host.enqueue(Op::SetText { id, text });
    Ok(())
}

pub(super) fn set_focusable(
    host: &Host,
    context: raw::Context<'_>,
    id: crate::NodeId,
    enabled: bool,
    notice: crate::tree::ops::FocusNotice,
) -> rquickjs::Result<()> {
    let fence = !enabled && host.interaction.get().focus == Some(id);
    host.enqueue(Op::Focusable {
        id,
        enabled,
        notice,
    });
    finish_fence(host, context, fence)
}

fn finish_fence(host: &Host, context: raw::Context<'_>, fence: bool) -> rquickjs::Result<()> {
    if fence {
        host.commit_pending()
            .map_err(|e| context.type_error(&e.to_string()))?;
    }
    Ok(())
}

pub(super) fn insert_node(
    host: &Host,
    context: raw::Context<'_>,
    parent: crate::NodeId,
    child: crate::NodeId,
    before: Option<crate::NodeId>,
) -> rquickjs::Result<()> {
    let plan = host
        .dom
        .mirror
        .borrow()
        .plan_insert(parent, child, before)
        .map_err(|_| context.type_error("invalid scene mutation"))?;
    if let InsertPlan::Place { before } = plan {
        node::reserve_child(host, parent)?;
        let old = node::parent(host, child);
        if node::lookup_tag(host, parent) == Some(Tag::Text) && old != Some(parent) {
            node::queue_inline_object(host, context, child)?;
        }
        host.dom.mirror.borrow_mut().insert(parent, child, before);
        node::retain_insert(host, context, parent, child, before, old);
        host.enqueue(Op::Insert {
            parent,
            child,
            before,
        });
    }
    Ok(())
}

pub(super) fn detach_node(
    host: &Host,
    context: raw::Context<'_>,
    parent: crate::NodeId,
    child: crate::NodeId,
) -> rquickjs::Result<()> {
    let fence = queue_detach(host, context, parent, child)?;
    finish_fence(host, context, fence)
}

fn queue_detach(
    host: &Host,
    context: raw::Context<'_>,
    parent: crate::NodeId,
    child: crate::NodeId,
) -> rquickjs::Result<bool> {
    let links = host
        .dom
        .mirror
        .borrow()
        .links(child)
        .map_err(|_| context.type_error("invalid scene mutation"))?;
    match links.parent {
        None => return Ok(false),
        Some(owner) if owner != parent => return Err(context.type_error("invalid scene mutation")),
        Some(_) => {}
    }
    let fence = affects_interaction(host, child);
    host.dom.mirror.borrow_mut().detach(child);
    node::retain_detach(host, context, parent, child);
    host.enqueue(Op::Detach { parent, child });
    Ok(fence)
}

fn affects_interaction(host: &Host, root: crate::NodeId) -> bool {
    let mirror = host.dom.mirror.borrow();
    host.interaction
        .get()
        .touches(|id| mirror.under(id, root).unwrap_or(false))
}

fn queue_range(
    host: &Host,
    context: raw::Context<'_>,
    parent: crate::NodeId,
    previous: &[crate::NodeId],
    next: &[crate::NodeId],
    before: Option<crate::NodeId>,
) -> rquickjs::Result<bool> {
    let plan = host
        .dom
        .mirror
        .borrow()
        .plan_range(parent, previous, next, before)
        .map_err(|_| context.type_error("invalid scene mutation"))?;
    match plan {
        RangePlan::AlreadyHere => Ok(false),
        RangePlan::Fallback { removed } => {
            let mut fence = false;
            let result = (|| {
                for child in removed {
                    fence |= queue_detach(host, context, parent, child)?;
                }
                let mut anchor = before;
                for &child in next.iter().rev() {
                    insert_node(host, context, parent, child, anchor)?;
                    anchor = Some(child);
                }
                Ok(())
            })();
            if result.is_err() {
                finish_fence(host, context, fence)?;
            }
            result.map(|()| fence)
        }
        RangePlan::Replace {
            desired,
            removed,
            attached,
        } => {
            if node::lookup_tag(host, parent) == Some(Tag::Text) {
                for child in attached {
                    node::queue_inline_object(host, context, child)?;
                }
            }
            let fence = removed
                .iter()
                .any(|&child| affects_interaction(host, child));
            {
                let mut mirror = host.dom.mirror.borrow_mut();
                for child in removed {
                    mirror.detach(child);
                }
                let mut anchor = None;
                for &child in desired.iter().rev() {
                    mirror.insert(parent, child, anchor);
                    anchor = Some(child);
                }
            }
            node::retain_range(host, context, parent, &desired);
            host.enqueue(Op::ReconcileRange(Box::new(RangeReconciliation {
                parent,
                previous: previous.to_vec(),
                next: next.to_vec(),
                before,
            })));
            Ok(fence)
        }
    }
}

fn append_one(
    host: &Host,
    context: raw::Context<'_>,
    parent: qjs::JSValue,
    child: qjs::JSValue,
) -> rquickjs::Result<()> {
    if node::tag_raw(host, child) == Some(Tag::Overlay) && host.dom.overlay.borrow().is_some() {
        let parent = node::raw_id(host, context, parent)?;
        let child = node::raw_id(host, context, child)?;
        return reconcile_raw(host, context, parent, &[], &[child], None);
    }
    let parent_id = node::raw_id(host, context, parent)?;
    let child_id = node::raw_id(host, context, child)?;
    let old_parent = node::parent(host, child_id);
    insert_node(host, context, parent_id, child_id, None)?;
    if old_parent.is_none() && !host.dom.scroll_controllers.borrow().is_empty() {
        context.local(|ctx| drivers::set_attached(host, ctx, &[child_id], true))?;
    }
    if let Some(old) = old_parent.filter(|&old| old != parent_id) {
        refresh_text_parent(host, old);
    }
    refresh_text_parent(host, parent_id);
    Ok(())
}

#[expect(
    unsafe_code,
    reason = "QuickJS lends this context and argument array for the callback"
)]
unsafe extern "C" fn rt_insert(
    cx: *mut qjs::JSContext,
    _this: qjs::JSValue,
    argc: c_int,
    argv: *mut qjs::JSValue,
) -> qjs::JSValue {
    // SAFETY: QuickJS lends this context and argument array for the callback.
    unsafe {
        raw::enter(cx, argc, argv, |frame| {
            insert_raw(
                frame.host,
                frame.context,
                &frame.renderer,
                frame.arg(0),
                frame.arg(1),
                frame.arg(2),
            )?;
            Ok(qjs::JS_UNDEFINED)
        })
    }
}

#[expect(
    unsafe_code,
    reason = "QuickJS lends this context and argument array for the callback"
)]
unsafe extern "C" fn rt_component(
    cx: *mut qjs::JSContext,
    _this: qjs::JSValue,
    argc: c_int,
    argv: *mut qjs::JSValue,
) -> qjs::JSValue {
    // SAFETY: QuickJS lends this context and argument array for the callback.
    unsafe {
        raw::enter(cx, argc, argv, |frame| {
            let context = frame.context;
            let component = frame.arg(0);
            if !context.is_function(component) {
                return Ok(context.throw_type(c"expected a component function"));
            }
            let global = context.global()?;
            let hot = context.get(global.raw(), frame.host.dom.fixed_atom("__impasto_hot"))?;
            if qjs::JS_IsNull(hot.raw()) || qjs::JS_IsUndefined(hot.raw()) {
                return invoke_component(&frame);
            }
            if !qjs::JS_IsObject(hot.raw()) {
                return Ok(context.throw_type(c"expected a hot reload object"));
            }
            let render = context.get(hot.raw(), frame.host.dom.fixed_atom("render"))?;
            let invoke = frame.host.dom.hot_invoke.borrow().clone();
            context.local(|ctx| {
                let invoke = invoke.ok_or(rquickjs::Error::Unknown)?.restore(ctx)?;
                context
                    .call(
                        render.raw(),
                        qjs::JS_UNDEFINED,
                        &mut [invoke.as_raw(), component, frame.arg(1)],
                    )
                    .map(raw::Owned::take)
            })
        })
    }
}

fn invoke_component(frame: &raw::Frame<'_>) -> rquickjs::Result<qjs::JSValue> {
    frame.renderer.untracked(|| {
        frame
            .context
            .call(frame.arg(0), qjs::JS_UNDEFINED, &mut [frame.arg(1)])
            .map(raw::Owned::take)
    })
}

#[expect(
    unsafe_code,
    reason = "QuickJS lends this context and argument array for the callback"
)]
unsafe extern "C" fn hot_invoke(
    cx: *mut qjs::JSContext,
    _this: qjs::JSValue,
    argc: c_int,
    argv: *mut qjs::JSValue,
) -> qjs::JSValue {
    // SAFETY: QuickJS lends this context and argument array for the callback.
    unsafe { raw::enter(cx, argc, argv, |frame| invoke_component(&frame)) }
}

#[expect(
    unsafe_code,
    reason = "QuickJS lends this context and argument array for the callback"
)]
unsafe extern "C" fn rt_cond(
    cx: *mut qjs::JSContext,
    _this: qjs::JSValue,
    argc: c_int,
    argv: *mut qjs::JSValue,
) -> qjs::JSValue {
    // SAFETY: QuickJS lends this context and argument array for the callback.
    unsafe { raw::enter(cx, argc, argv, |frame| flow::cond(&frame)) }
}

#[expect(
    unsafe_code,
    reason = "QuickJS lends this context and argument array for the callback"
)]
unsafe extern "C" fn rt_each(
    cx: *mut qjs::JSContext,
    _this: qjs::JSValue,
    argc: c_int,
    argv: *mut qjs::JSValue,
) -> qjs::JSValue {
    // SAFETY: QuickJS lends this context and argument array for the callback.
    unsafe { raw::enter(cx, argc, argv, |frame| flow::each(&frame)) }
}

#[expect(
    unsafe_code,
    reason = "QuickJS lends this context and argument array for the callback"
)]
unsafe extern "C" fn rt_list(
    cx: *mut qjs::JSContext,
    _this: qjs::JSValue,
    argc: c_int,
    argv: *mut qjs::JSValue,
) -> qjs::JSValue {
    // SAFETY: QuickJS lends this context and argument array for the callback.
    unsafe {
        raw::enter(cx, argc, argv, |frame| {
            frame.context.local(|ctx| {
                let value = public::list(frame.host, ctx, frame.context.wrap(ctx, frame.arg(0)))?;
                Ok(frame.context.dup(value.as_raw()))
            })
        })
    }
}

#[expect(
    unsafe_code,
    reason = "the native call frame lends the context and all source values"
)]
unsafe extern "C" fn rt_merge(
    cx: *mut qjs::JSContext,
    _this: qjs::JSValue,
    argc: c_int,
    argv: *mut qjs::JSValue,
) -> qjs::JSValue {
    // SAFETY: the native call frame lends the context and all source values.
    unsafe {
        raw::enter(cx, argc, argv, |frame| {
            node::copy_props(frame.context, frame.args())
        })
    }
}

#[expect(
    unsafe_code,
    reason = "the native call frame lends the context and its arguments"
)]
unsafe extern "C" fn rt_setup(
    cx: *mut qjs::JSContext,
    _this: qjs::JSValue,
    argc: c_int,
    argv: *mut qjs::JSValue,
) -> qjs::JSValue {
    // SAFETY: the native call frame lends the context and its arguments.
    unsafe {
        raw::enter(cx, argc, argv, |frame| {
            if frame.context.is_function(frame.arg(0)) {
                mount_raw(frame.host, frame.context, &frame.renderer, frame.arg(0))
            } else {
                Ok(qjs::JS_UNDEFINED)
            }
        })
    }
}

#[expect(
    unsafe_code,
    reason = "the native call frame lends the context and the path value"
)]
unsafe extern "C" fn rt_meta_url(
    cx: *mut qjs::JSContext,
    _this: qjs::JSValue,
    argc: c_int,
    argv: *mut qjs::JSValue,
) -> qjs::JSValue {
    // SAFETY: the native call frame lends the context and the path value.
    unsafe {
        raw::enter(cx, argc, argv, |frame| {
            let path = frame.context.with_string(frame.arg(0), |path| {
                format!("asset:/{}", path.trim_start_matches('/'))
            })?;
            frame.context.string(&path).map(raw::Owned::take)
        })
    }
}

pub(super) fn populate_runtime<'js>(ctx: &Ctx<'js>, api: &Object<'js>) -> rquickjs::Result<()> {
    for &name in impasto_api::IMPASTO_RT_EXPORTS {
        let function = match name {
            "element" => new_cfunc(ctx, rt_element, c"element", 1)?,
            "text" => new_cfunc(ctx, rt_text, c"text", 1)?,
            "append" => new_cfunc(ctx, rt_append, c"append", 2)?,
            "insert" => new_cfunc(ctx, rt_insert, c"insert", 3)?,
            "prop" => new_cfunc(ctx, props::set, c"prop", 3)?,
            "bindProp" => new_cfunc(ctx, props::bind, c"bindProp", 3)?,
            "component" => new_cfunc(ctx, rt_component, c"component", 2)?,
            "cond" => new_cfunc(ctx, rt_cond, c"cond", 3)?,
            "each" => new_cfunc(ctx, rt_each, c"each", 3)?,
            "list" => new_cfunc(ctx, rt_list, c"list", 1)?,
            "setup" => new_cfunc(ctx, rt_setup, c"setup", 1)?,
            "merge" => new_cfunc(ctx, rt_merge, c"merge", 0)?,
            "metaUrl" => new_cfunc(ctx, rt_meta_url, c"metaUrl", 1)?,
            "ref" => new_cfunc(ctx, props::reference, c"ref", 3)?,
            "spread" => new_cfunc(ctx, spread::entry, c"spread", 4)?,
            "font" => new_cfunc(ctx, rt_font, c"font", 2)?,
            "vector" => new_cfunc(ctx, rt_vector, c"vector", 3)?,
            "compileHotFactory" => new_cfunc(ctx, rt_compile_hot_factory, c"compileHotFactory", 2)?,
            _ => return Err(type_error(ctx, "unknown JSX helper")),
        };
        api.set(name, function)?;
    }
    Ok(())
}

#[expect(
    unsafe_code,
    reason = "the native call frame lends the context and its arguments"
)]
unsafe extern "C" fn rt_font(
    cx: *mut qjs::JSContext,
    _this: qjs::JSValue,
    argc: c_int,
    argv: *mut qjs::JSValue,
) -> qjs::JSValue {
    // SAFETY: the native call frame lends the context and its arguments.
    unsafe {
        raw::enter(cx, argc, argv, |frame| {
            frame.context.local(|ctx| {
                let args: Vec<_> = frame
                    .args()
                    .iter()
                    .take(2)
                    .map(|&arg| frame.context.wrap(ctx, arg))
                    .collect();
                dispatch(frame.host, ctx, "registerFontAsset", &args)
                    .map(|result| frame.context.dup(result.as_raw()))
            })
        })
    }
}

#[expect(
    unsafe_code,
    reason = "the native call frame lends the context and its arguments"
)]
unsafe extern "C" fn rt_vector(
    cx: *mut qjs::JSContext,
    _this: qjs::JSValue,
    argc: c_int,
    argv: *mut qjs::JSValue,
) -> qjs::JSValue {
    // SAFETY: the native call frame lends the context and its arguments.
    unsafe {
        raw::enter(cx, argc, argv, |frame| {
            frame.context.local(|ctx| {
                let args: Vec<_> = frame
                    .args()
                    .iter()
                    .take(5)
                    .map(|&arg| frame.context.wrap(ctx, arg))
                    .collect();
                public::vector(frame.host, ctx, &args)
                    .map(|result| frame.context.dup(result.as_raw()))
            })
        })
    }
}

#[expect(
    unsafe_code,
    reason = "the native call frame lends the context and its arguments"
)]
unsafe extern "C" fn rt_compile_hot_factory(
    cx: *mut qjs::JSContext,
    _this: qjs::JSValue,
    argc: c_int,
    argv: *mut qjs::JSValue,
) -> qjs::JSValue {
    // SAFETY: the native call frame lends the context and its arguments.
    unsafe {
        raw::enter(cx, argc, argv, |frame| {
            let mut options = rquickjs::context::EvalOptions::default();
            options.filename = Some(frame.context.with_string(frame.arg(0), str::to_owned)?);
            options.strict = false;
            let source = frame.context.with_string(frame.arg(1), |body| {
                format!("(function(module, exports, require) {{\n{body}\n}})")
            })?;
            frame.context.local(|ctx| {
                let value: Value = ctx.eval_with_options(source, options)?;
                Ok(frame.context.dup(value.as_raw()))
            })
        })
    }
}

#[expect(
    unsafe_code,
    reason = "the current context and both values are kept live by this caller"
)]
pub(super) fn set_ref<'js>(
    host: &Host,
    ctx: &Ctx<'js>,
    reference: Value<'js>,
    value: Value<'js>,
) -> rquickjs::Result<()> {
    if reference.is_null() || reference.is_undefined() {
        return Ok(());
    }
    let context = raw::Context::from_ctx(ctx);
    // SAFETY: the current context and both values are kept live by this caller.
    unsafe {
        reactive::with_raw_renderer(context.cx, |renderer| {
            props::apply_ref(
                host,
                context,
                &renderer,
                reference.as_raw(),
                value.as_raw(),
                Some("prop"),
            )
        })
    }
    .ok_or(rquickjs::Error::Unknown)??;
    Ok(())
}

fn mount_raw(
    host: &Host,
    context: raw::Context<'_>,
    renderer: &reactive::RawRenderer<'_>,
    app: qjs::JSValue,
) -> rquickjs::Result<qjs::JSValue> {
    let (root, marker) = context.local(|ctx| {
        let existing = host.dom.root.borrow().clone();
        let root = match existing {
            Some(root) => root.restore(ctx)?,
            None => {
                let root = node::create(host, ctx, Tag::View, String::new())?;
                let id = id(host, ctx, &root)?;
                host.enqueue(Op::SetFill { id });
                host.dom
                    .root
                    .replace(Some(Persistent::save(ctx, root.clone())));
                root
            }
        };
        let marker = overlay_root(host, ctx, &root)?;
        Ok::<_, rquickjs::Error>((context.dup(root.as_raw()), context.dup(marker.as_raw())))
    })?;
    let root = context.owned(root)?;
    let marker = context.owned(marker)?;
    mount_range(host, context, renderer, root.raw(), marker.raw(), app)
}

fn mount_range(
    host: &Host,
    context: raw::Context<'_>,
    renderer: &reactive::RawRenderer<'_>,
    parent: qjs::JSValue,
    marker: qjs::JSValue,
    app: qjs::JSValue,
) -> rquickjs::Result<qjs::JSValue> {
    let range = child_range_raw(host, context, parent, marker)?;
    let token = host
        .runtime
        .allocate_timer_id()
        .ok_or_else(|| context.type_error("mount IDs exhausted"))?;
    let token_value = qjs::JS_NewFloat64(token as f64);
    let dispose = context.function(unmount, 0, &mut [range.raw(), token_value])?;
    let mut created = None;
    let result = renderer
        .with_root(|| -> rquickjs::Result<()> {
            let owner = renderer
                .owner_handle()
                .ok_or_else(|| context.type_error("mount has no owner"))?;
            created = Some(owner);
            let view = renderer.untracked(|| context.call(app, qjs::JS_UNDEFINED, &mut []))?;
            insert_source_raw(host, context, renderer, range.raw(), view.raw(), 0)
        })
        .and_then(|(_, result)| result);
    if let Err(error) = result {
        let exception = context.exception();
        if let Some(owner) = created
            && renderer.is_owner_live(owner)
            && renderer.dispose_owner(owner).is_err()
        {
            drop(context.exception());
        }
        if show_range_raw(host, context, renderer, range.raw(), qjs::JS_UNDEFINED, 0).is_err() {
            drop(context.exception());
        }
        if let Some(exception) = exception {
            context.restore_exception(exception);
        }
        return Err(error);
    }
    let owner = created.ok_or_else(|| context.type_error("mount has no owner"))?;
    host.roots.borrow_mut().push((token, owner));
    Ok(dispose.take())
}

#[expect(
    unsafe_code,
    reason = "unmounts a rooted range through a native disposer"
)]
unsafe extern "C" fn unmount(
    cx: *mut qjs::JSContext,
    _this: qjs::JSValue,
    _argc: c_int,
    _argv: *mut qjs::JSValue,
    _magic: c_int,
    data: *mut qjs::JSValue,
) -> qjs::JSValue {
    // SAFETY: data owns [range, exact numeric root token] throughout this call.
    unsafe {
        raw::enter(cx, 0, ptr::null_mut(), |frame| {
            let context = frame.context;
            let token = context.number(*data.add(1))?;
            #[expect(
                clippy::cast_possible_truncation,
                reason = "the captured root token was an exact timer ID"
            )]
            let token = token as u64;
            let owner = {
                let mut roots = frame.host.roots.borrow_mut();
                roots
                    .iter()
                    .position(|&(id, _)| id == token)
                    .map(|index| roots.remove(index).1)
            };
            if let Some(owner) = owner {
                let cleanup = frame.renderer.dispose_owner(owner);
                let exception = if cleanup.is_err() {
                    context.exception()
                } else {
                    None
                };
                let detached = show_range_raw(
                    frame.host,
                    context,
                    &frame.renderer,
                    *data,
                    qjs::JS_UNDEFINED,
                    0,
                );
                if let Some(exception) = exception {
                    drop(context.exception());
                    context.restore_exception(exception);
                }
                cleanup.and(detached)?;
            }
            Ok(qjs::JS_UNDEFINED)
        })
    }
}

#[expect(
    unsafe_code,
    reason = "the wrapper keeps the live context and the three arguments rooted"
)]
pub(super) fn insert<'js>(
    host: &Host,
    ctx: &Ctx<'js>,
    parent: Value<'js>,
    source: Value<'js>,
    marker: Value<'js>,
) -> rquickjs::Result<()> {
    let context = raw::Context::from_ctx(ctx);
    // SAFETY: the wrapper keeps the live context and the three arguments rooted.
    unsafe {
        reactive::with_raw_renderer(context.cx, |renderer| {
            insert_raw(
                host,
                context,
                &renderer,
                parent.as_raw(),
                source.as_raw(),
                marker.as_raw(),
            )
        })
    }
    .ok_or(rquickjs::Error::Unknown)?
}

fn insert_raw(
    host: &Host,
    context: raw::Context<'_>,
    renderer: &reactive::RawRenderer<'_>,
    parent: qjs::JSValue,
    source: qjs::JSValue,
    marker: qjs::JSValue,
) -> rquickjs::Result<()> {
    let parent_id = node::raw_id(host, context, parent)?;
    let marker_id = optional_node(host, context, marker)?;
    if context.is_function(source) {
        let range = new_range(host, context, parent, parent_id, marker, marker_id)?;
        return render_range(
            context,
            renderer,
            range.raw(),
            source,
            0,
            insert_effect_trampoline,
        );
    }
    let (normalized, dynamic) = normalize(host, context, renderer, source, &mut { MAX_VALUES }, 0)?;
    if dynamic {
        let range = new_range(host, context, parent, parent_id, marker, marker_id)?;
        render_range(
            context,
            renderer,
            range.raw(),
            normalized.raw(),
            0,
            show_range_trampoline,
        )
    } else {
        let children = materialize_range(host, context, normalized.raw(), &[], 0)?;
        let ids = children.iter().map(|(id, _)| *id).collect::<Vec<_>>();
        renderer.untracked(|| reconcile_raw(host, context, parent_id, &[], &ids, marker_id))
    }
}

fn child_range_raw<'frame>(
    host: &Host,
    context: raw::Context<'frame>,
    parent: qjs::JSValue,
    marker: qjs::JSValue,
) -> rquickjs::Result<raw::Owned<'frame>> {
    let parent_id = node::raw_id(host, context, parent)?;
    let marker_id = optional_node(host, context, marker)?;
    new_range(host, context, parent, parent_id, marker, marker_id)
}

#[expect(
    unsafe_code,
    reason = "installs the class-owned range and retains its parent and marker"
)]
fn new_range<'frame>(
    host: &Host,
    context: raw::Context<'frame>,
    parent: qjs::JSValue,
    parent_id: crate::NodeId,
    marker: qjs::JSValue,
    marker_id: Option<crate::NodeId>,
) -> rquickjs::Result<raw::Owned<'frame>> {
    let cx = context.cx;
    // SAFETY: installs the class-owned range and retains its parent and marker
    // acquires a reference to its parent and marker when its box is installed.
    unsafe {
        let object = context.owned(qjs::JS_NewObjectClass(cx, host.dom.child_range_class.get()))?;
        if qjs::JS_SetPrototype(cx, object.raw(), qjs::JS_NULL) < 0 {
            return Err(rquickjs::Error::Exception);
        }
        let data = Box::into_raw(Box::new(ChildRangeData {
            parent: context.dup(parent),
            parent_id,
            marker: context.dup(marker),
            marker_id,
            previous: Vec::new(),
            single_literal: None,
            revision: 0,
        }));
        if qjs::JS_SetOpaque(object.raw(), data.cast()) < 0 {
            let data = Box::from_raw(data);
            qjs::JS_FreeValue(cx, data.parent);
            qjs::JS_FreeValue(cx, data.marker);
            return Err(rquickjs::Error::Allocation);
        }
        Ok(object)
    }
}

#[expect(
    unsafe_code,
    reason = "QuickJS roots [range, source] throughout the callback"
)]
unsafe extern "C" fn insert_effect_trampoline(
    cx: *mut qjs::JSContext,
    _this: qjs::JSValue,
    _argc: c_int,
    _argv: *mut qjs::JSValue,
    depth: c_int,
    data: *mut qjs::JSValue,
) -> qjs::JSValue {
    // SAFETY: QuickJS roots [range, source] throughout the callback.
    unsafe {
        raw::enter(cx, 0, ptr::null_mut(), |frame| {
            let context = frame.context;
            let range = *data;
            let owner = frame.renderer.owner_handle();
            let range_revision =
                child_range_ptr(frame.host, range).map(|pointer| (*pointer).revision);
            let value = context.call(*data.add(1), qjs::JS_UNDEFINED, &mut [])?;
            if owner.is_some_and(|owner| !frame.renderer.is_owner_live(owner))
                || range_revision
                    != child_range_ptr(frame.host, range).map(|pointer| (*pointer).revision)
            {
                return Ok(qjs::JS_UNDEFINED);
            }
            if (qjs::JS_IsString(value.raw()) || qjs::JS_IsNumber(value.raw()))
                && let Some(pointer) = child_range_ptr(frame.host, range)
            {
                let (parent, literal) = ((*pointer).parent_id, (*pointer).single_literal);
                if let Some(literal) =
                    literal.filter(|&id| node::single_literal(frame.host, parent) == Some(id))
                {
                    let text = context.with_string(value.raw(), |text| Arc::from(text))?;
                    frame.host.enqueue(Op::SetSingleLiteralText {
                        parent,
                        literal,
                        text,
                    });
                    return Ok(qjs::JS_UNDEFINED);
                }
            }
            insert_source_raw(
                frame.host,
                context,
                &frame.renderer,
                range,
                value.raw(),
                depth as usize + 1,
            )?;
            Ok(qjs::JS_UNDEFINED)
        })
    }
}

#[expect(
    unsafe_code,
    reason = "the native function roots [range, normalized children] throughout the call"
)]
unsafe extern "C" fn show_range_trampoline(
    cx: *mut qjs::JSContext,
    _this: qjs::JSValue,
    _argc: c_int,
    _argv: *mut qjs::JSValue,
    depth: c_int,
    data: *mut qjs::JSValue,
) -> qjs::JSValue {
    // SAFETY: the native function roots [range, normalized children] throughout the call.
    unsafe {
        raw::enter(cx, 0, ptr::null_mut(), |frame| {
            show_range_raw(
                frame.host,
                frame.context,
                &frame.renderer,
                *data,
                *data.add(1),
                depth as usize,
            )?;
            Ok(qjs::JS_UNDEFINED)
        })
    }
}

#[expect(
    unsafe_code,
    reason = "data[0] is the live source owned by this native function"
)]
unsafe extern "C" fn item_memo_trampoline(
    cx: *mut qjs::JSContext,
    _this: qjs::JSValue,
    _argc: c_int,
    _argv: *mut qjs::JSValue,
    depth: c_int,
    data: *mut qjs::JSValue,
) -> qjs::JSValue {
    // SAFETY: data[0] is the live source owned by this native function.
    unsafe {
        raw::enter(cx, 0, ptr::null_mut(), |frame| {
            let value = frame.context.call(*data, qjs::JS_UNDEFINED, &mut [])?;
            let (value, _) = normalize(
                frame.host,
                frame.context,
                &frame.renderer,
                value.raw(),
                &mut { MAX_VALUES },
                depth as usize + 1,
            )?;
            Ok(value.take())
        })
    }
}

fn insert_source_raw(
    host: &Host,
    context: raw::Context<'_>,
    renderer: &reactive::RawRenderer<'_>,
    range: qjs::JSValue,
    source: qjs::JSValue,
    depth: usize,
) -> rquickjs::Result<()> {
    let mut remaining = MAX_VALUES;
    if context.is_function(source) {
        check_child(host, context, &mut remaining, depth)?;
        return render_range(
            context,
            renderer,
            range,
            source,
            depth,
            insert_effect_trampoline,
        );
    }
    let owner = renderer.owner_handle();
    let (source, dynamic) = normalize(host, context, renderer, source, &mut remaining, depth)?;
    if owner.is_some_and(|owner| !renderer.is_owner_live(owner)) {
        return Ok(());
    }
    if dynamic {
        render_range(
            context,
            renderer,
            range,
            source.raw(),
            depth,
            show_range_trampoline,
        )
    } else {
        show_range_raw(host, context, renderer, range, source.raw(), depth)
    }
}

#[expect(
    unsafe_code,
    reason = "run is a newly allocated callable rooted for initialization"
)]
fn render_range(
    context: raw::Context<'_>,
    renderer: &reactive::RawRenderer<'_>,
    range: qjs::JSValue,
    source: qjs::JSValue,
    depth: usize,
    trampoline: raw::DataCallback,
) -> rquickjs::Result<()> {
    let run = context.function(
        trampoline,
        c_int::try_from(depth).unwrap_or(c_int::MAX),
        &mut [range, source],
    )?;
    // SAFETY: run is a newly allocated callable rooted for initialization.
    context
        .owned(unsafe { renderer.render_effect(run.raw()) })
        .map(drop)
}

const CHILD_LIMIT: &std::ffi::CStr = c"JSX children exceed renderer limits";

#[expect(
    unsafe_code,
    reason = "the context is live and the error message is a static C string"
)]
fn check_child(
    host: &Host,
    context: raw::Context<'_>,
    remaining: &mut usize,
    depth: usize,
) -> rquickjs::Result<()> {
    if depth >= MAX_DEPTH || *remaining == 0 {
        // SAFETY: the context is live and the error message is a static C string.
        unsafe { qjs::JS_ThrowRangeError(context.cx, CHILD_LIMIT.as_ptr()) };
        return Err(rquickjs::Error::Exception);
    }
    if remaining.is_multiple_of(64) && host.past_deadline() {
        return Err(context.local(|ctx| host.runtime.extension().throw_interrupted(ctx)));
    }
    *remaining -= 1;
    Ok(())
}

#[expect(
    unsafe_code,
    reason = "run is rooted and belongs to the renderer context"
)]
fn normalize<'frame>(
    host: &Host,
    context: raw::Context<'frame>,
    renderer: &reactive::RawRenderer<'_>,
    source: qjs::JSValue,
    remaining: &mut usize,
    depth: usize,
) -> rquickjs::Result<(raw::Owned<'frame>, bool)> {
    check_child(host, context, remaining, depth)?;
    if context.is_function(source) {
        let run = context.function(
            item_memo_trampoline,
            c_int::try_from(depth).unwrap_or(c_int::MAX),
            &mut [source],
        )?;
        // SAFETY: run is rooted and belongs to the renderer context.
        let memo = context.owned(unsafe { renderer.memo(run.raw(), false) })?;
        return Ok((memo, true));
    }
    // SAFETY: the caller roots the source for this call.
    if !unsafe { qjs::JS_IsArray(source) } {
        return Ok((context.owned(context.dup(source))?, false));
    }
    let len = context.array_length(
        source,
        host.dom.fixed_atom("length"),
        *remaining,
        CHILD_LIMIT,
    )?;
    let items = context.array()?;
    let mut dynamic = false;
    for index in 0..len {
        let child = context.index(source, index)?;
        let (child, child_dynamic) =
            normalize(host, context, renderer, child.raw(), remaining, depth + 1)?;
        context.define_index(items.raw(), index, child.raw())?;
        dynamic |= child_dynamic;
    }
    Ok((items, dynamic))
}

#[expect(
    unsafe_code,
    reason = "reads and replaces opaque child-range edges on the locked context"
)]
fn show_range_raw(
    host: &Host,
    context: raw::Context<'_>,
    renderer: &reactive::RawRenderer<'_>,
    range: qjs::JSValue,
    source: qjs::JSValue,
    depth: usize,
) -> rquickjs::Result<()> {
    let Some(pointer) = child_range_ptr(host, range) else {
        context.throw_type(c"expected a ChildRange");
        return Err(rquickjs::Error::Exception);
    };
    // SAFETY: reads and replaces opaque child-range edges on the locked context
    // survive user getters and callbacks during materialization and commit.
    let (parent, marker, revision, old) = unsafe {
        let data = &mut *pointer;
        data.revision = data.revision.wrapping_add(1);
        data.single_literal = None;
        let mut old = Vec::new();
        old.try_reserve(data.previous.len())
            .map_err(|_| rquickjs::Error::Allocation)?;
        for &(id, value) in &data.previous {
            old.push((id, context.owned(context.dup(value))?));
        }
        (data.parent_id, data.marker_id, data.revision, old)
    };
    let owner = renderer.owner_handle();
    let next = materialize_range(host, context, source, &old, depth)?;
    // SAFETY: the range is rooted, and this check holds no borrow across invocation.
    if unsafe { (*pointer).revision } != revision
        || owner.is_some_and(|owner| !renderer.is_owner_live(owner))
    {
        return Ok(());
    }
    let old_ids = old.iter().map(|(id, _)| *id).collect::<Vec<_>>();
    let next_ids = next.iter().map(|(id, _)| *id).collect::<Vec<_>>();
    let fence = renderer
        .untracked(|| queue_reconcile_raw(host, context, parent, &old_ids, &next_ids, marker))?;
    let single_literal = match next_ids.as_slice() {
        [id] if marker.is_none() && node::single_literal(host, parent) == Some(*id) => Some(*id),
        _ => None,
    };
    let next = next
        .into_iter()
        .map(|(id, value)| (id, value.take()))
        .collect();
    // SAFETY: the class owns the new edges before any previous value can run a finalizer.
    let previous = unsafe {
        let data = &mut *pointer;
        data.single_literal = single_literal;
        std::mem::replace(&mut data.previous, next)
    };
    for (_, value) in previous {
        let _owned = context.owned(value)?;
    }
    finish_fence(host, context, fence)
}

type Child<'frame> = (crate::NodeId, raw::Owned<'frame>);

fn materialize_range<'frame>(
    host: &Host,
    context: raw::Context<'frame>,
    source: qjs::JSValue,
    previous: &[Child<'frame>],
    depth: usize,
) -> rquickjs::Result<Vec<Child<'frame>>> {
    let mut next = Vec::new();
    let mut budget = MAX_VALUES;
    materialize(
        host,
        context,
        source,
        previous,
        &mut next,
        &mut budget,
        depth,
    )?;
    Ok(next)
}

#[expect(
    unsafe_code,
    reason = "the value lives on the frame's context for all tag tests and calls"
)]
fn materialize<'frame>(
    host: &Host,
    context: raw::Context<'frame>,
    value: qjs::JSValue,
    previous: &[Child<'frame>],
    next: &mut Vec<Child<'frame>>,
    remaining: &mut usize,
    depth: usize,
) -> rquickjs::Result<()> {
    check_child(host, context, remaining, depth)?;
    // SAFETY: the value lives on the frame's context for all tag tests and calls.
    unsafe {
        if qjs::JS_IsUndefined(value) || qjs::JS_IsNull(value) || qjs::JS_IsBool(value) {
            return Ok(());
        }
        if context.is_function(value) {
            let value = context.call(value, qjs::JS_UNDEFINED, &mut [])?;
            return materialize(
                host,
                context,
                value.raw(),
                previous,
                next,
                remaining,
                depth + 1,
            );
        }
        if qjs::JS_IsArray(value) {
            let len = context.array_length(
                value,
                host.dom.fixed_atom("length"),
                *remaining,
                CHILD_LIMIT,
            )?;
            for index in 0..len {
                let value = context.index(value, index)?;
                materialize(
                    host,
                    context,
                    value.raw(),
                    previous,
                    next,
                    remaining,
                    depth + 1,
                )?;
            }
            return Ok(());
        }
        next.try_reserve(1)
            .map_err(|_| rquickjs::Error::Allocation)?;
        let child = if qjs::JS_IsString(value) || qjs::JS_IsNumber(value) {
            let text = context.with_string(value, str::to_owned)?;
            if let Some((id, old)) = previous.get(next.len())
                && node::tag_raw(host, old.raw()) == Some(Tag::Literal)
            {
                set_node_text(host, context, *id, Arc::from(text))?;
                (*id, context.owned(context.dup(old.raw()))?)
            } else {
                let node = context.owned(node::create_raw(host, context, Tag::Literal, text)?)?;
                (node::raw_id(host, context, node.raw())?, node)
            }
        } else {
            (
                node::raw_id(host, context, value)?,
                context.owned(context.dup(value))?,
            )
        };
        next.push(child);
    }
    Ok(())
}

#[expect(unsafe_code, reason = "the value is live on the frame context")]
fn optional_node(
    host: &Host,
    context: raw::Context<'_>,
    value: qjs::JSValue,
) -> rquickjs::Result<Option<crate::NodeId>> {
    // SAFETY: the value is live on the frame context.
    if unsafe { qjs::JS_IsUndefined(value) || qjs::JS_IsNull(value) } {
        return Ok(None);
    }
    node::raw_id(host, context, value).map(Some)
}

fn overlay_root<'js>(
    host: &Host,
    ctx: &Ctx<'js>,
    root: &Value<'js>,
) -> rquickjs::Result<Value<'js>> {
    let overlay = host.dom.overlay.borrow().clone();
    if let Some(overlay) = overlay {
        return overlay.restore(ctx);
    }
    let overlay = node::create(host, ctx, Tag::Stack, String::new())?;
    let style = Object::new(ctx.clone())?;
    for (key, value) in [
        ("position", "absolute"),
        ("width", "100%"),
        ("height", "100%"),
        ("pointerEvents", "box-none"),
    ] {
        style.set(key, value)?;
    }
    protocol::set_prop(host, ctx, &overlay, "style", style.into_value())?;
    reconcile_nodes(host, ctx, root, &[], std::slice::from_ref(&overlay), None)?;
    host.dom.overlay_id.set(Some(id(host, ctx, &overlay)?));
    *host.dom.overlay.borrow_mut() = Some(Persistent::save(ctx, overlay.clone()));
    Ok(overlay)
}

fn detach_overlay(host: &Host, ctx: &Ctx<'_>, overlay_id: crate::NodeId) -> rquickjs::Result<()> {
    let root = host.dom.overlay.borrow().clone();
    if let Some(root) = root {
        let root = root.restore(ctx)?;
        let parent = id(host, ctx, &root)?;
        if node::parent(host, overlay_id) == Some(parent) {
            detach_node(host, raw::Context::from_ctx(ctx), parent, overlay_id)?;
            drivers::set_attached(host, ctx, &[overlay_id], false)?;
        }
    }
    Ok(())
}

pub(super) fn top_overlay_event(
    host: &Host,
    name: &str,
    pointer: Option<crate::input::PointerEvent>,
) -> Result<bool, String> {
    host.commit_pending().map_err(|e| e.to_string())?;
    let Some(root) = host.dom.overlay.borrow().clone() else {
        return Ok(false);
    };
    let _budget = host.budget("overlay", 0);
    host.with_turn(|ctx| {
        let result = (|| {
            let root = root.restore(&ctx)?;
            let root = id(host, &ctx, &root)?;
            let top = host
                .dom
                .mirror
                .borrow()
                .links(root)
                .ok()
                .and_then(|links| links.last);
            let Some(top) = top else { return Ok(false) };
            if let Some(pointer) = pointer
                && host
                    .inner()
                    .tree
                    .borrow()
                    .scene_rect(top)
                    .is_ok_and(|rect| {
                        pointer.x >= rect.x
                            && pointer.x <= rect.x + rect.w
                            && pointer.y >= rect.y
                            && pointer.y <= rect.y + rect.h
                    })
            {
                return Ok(false);
            }
            let node = lookup(host, &ctx, top)?;
            if node.is_null() {
                return Ok(false);
            }
            let Some(handler) = node::get_handler(host, &ctx, &node, name) else {
                return Ok(false);
            };
            if let Some(pointer) = pointer {
                let event = Object::new(ctx.clone())?;
                event.set("sceneX", pointer.x)?;
                event.set("sceneY", pointer.y)?;
                handler.call::<_, ()>((event,))?;
            } else {
                handler.call::<_, ()>(())?;
            }
            Ok(true)
        })();
        host.finish(&ctx, "overlay", result)
    })
}

pub(super) fn reconcile<'js>(
    host: &Host,
    ctx: &Ctx<'js>,
    parent: &Value<'js>,
    old: &[Value<'js>],
    next: &[Value<'js>],
    before: Option<crate::NodeId>,
) -> rquickjs::Result<()> {
    let context = raw::Context::from_ctx(ctx);
    let parent = id(host, ctx, parent)?;
    let old = old
        .iter()
        .map(|value| id(host, ctx, value))
        .collect::<rquickjs::Result<Vec<_>>>()?;
    let next = next
        .iter()
        .map(|value| id(host, ctx, value))
        .collect::<rquickjs::Result<Vec<_>>>()?;
    reconcile_raw(host, context, parent, &old, &next, before)
}

fn reconcile_raw(
    host: &Host,
    context: raw::Context<'_>,
    parent: crate::NodeId,
    old: &[crate::NodeId],
    next: &[crate::NodeId],
    before: Option<crate::NodeId>,
) -> rquickjs::Result<()> {
    let fence = queue_reconcile_raw(host, context, parent, old, next, before)?;
    finish_fence(host, context, fence)
}

fn queue_reconcile_raw(
    host: &Host,
    context: raw::Context<'_>,
    parent: crate::NodeId,
    old: &[crate::NodeId],
    next: &[crate::NodeId],
    before: Option<crate::NodeId>,
) -> rquickjs::Result<bool> {
    let overlay = host.dom.overlay_id.get();
    let is_overlay = |id| node::lookup_tag(host, id) == Some(Tag::Overlay);
    if let Some(overlay) = overlay
        && parent != overlay
        && old.iter().chain(next).copied().any(is_overlay)
    {
        let (old_overlay, old) = old
            .iter()
            .copied()
            .partition::<Vec<_>, _>(|&id| is_overlay(id));
        let (next_overlay, next) = next
            .iter()
            .copied()
            .partition::<Vec<_>, _>(|&id| is_overlay(id));
        let marker = before.filter(|&id| node::parent(host, id) == Some(parent));
        let fence = queue_reconcile_ids(host, context, parent, &old, &next, marker)?;
        return queue_reconcile_ids(host, context, overlay, &old_overlay, &next_overlay, None)
            .map(|overlay_fence| fence || overlay_fence);
    }
    queue_reconcile_ids(host, context, parent, old, next, before)
}

pub(super) fn reconcile_nodes<'js>(
    host: &Host,
    ctx: &Ctx<'js>,
    parent: &Value<'js>,
    old: &[Value<'js>],
    next: &[Value<'js>],
    before: Option<crate::NodeId>,
) -> rquickjs::Result<()> {
    let parent = id(host, ctx, parent)?;
    let old = old
        .iter()
        .map(|value| id(host, ctx, value))
        .collect::<rquickjs::Result<Vec<_>>>()?;
    let next = next
        .iter()
        .map(|value| id(host, ctx, value))
        .collect::<rquickjs::Result<Vec<_>>>()?;
    let context = raw::Context::from_ctx(ctx);
    let fence = queue_reconcile_ids(host, context, parent, &old, &next, before)?;
    finish_fence(host, context, fence)
}

fn queue_reconcile_ids(
    host: &Host,
    context: raw::Context<'_>,
    parent: crate::NodeId,
    old: &[crate::NodeId],
    next: &[crate::NodeId],
    before: Option<crate::NodeId>,
) -> rquickjs::Result<bool> {
    let already_attached = old == next
        && before.is_none()
        && next
            .iter()
            .all(|&child| node::parent(host, child) == Some(parent));
    let mut fence = false;
    if !already_attached {
        let mut moved_text_parents = FxHashSet::default();
        for old in next.iter().filter_map(|&child| node::parent(host, child)) {
            if old != parent && node::lookup_tag(host, old) == Some(Tag::Text) {
                moved_text_parents.insert(old);
            }
        }
        let (removed, added) = if host.dom.scroll_controllers.borrow().is_empty() {
            (Vec::new(), Vec::new())
        } else {
            let next_set = next.iter().copied().collect::<FxHashSet<_>>();
            let removed = old
                .iter()
                .copied()
                .filter(|id| !next_set.contains(id) && node::parent(host, *id) == Some(parent))
                .collect::<Vec<_>>();
            let added = next
                .iter()
                .copied()
                .filter(|id| node::parent(host, *id).is_none())
                .collect::<Vec<_>>();
            (removed, added)
        };
        fence = queue_range(host, context, parent, old, next, before)?;
        for old in moved_text_parents {
            refresh_text_parent(host, old);
        }
        if !removed.is_empty() || !added.is_empty() {
            context.local(|ctx| {
                drivers::set_attached(host, ctx, &removed, false)?;
                drivers::set_attached(host, ctx, &added, true)
            })?;
        }
    }
    refresh_text_parent(host, parent);
    Ok(fence)
}

fn refresh_text_parent(host: &Host, parent: crate::NodeId) {
    if node::lookup_tag(host, parent) == Some(Tag::Text) {
        host.enqueue(Op::RefreshParagraphs { from: parent });
    }
}
