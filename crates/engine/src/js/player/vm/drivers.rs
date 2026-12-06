//! Native scroll controllers and their attachment to live nodes.

use std::ffi::c_int;
use std::ptr::{self, NonNull};

use rquickjs::{FromJs, qjs};

use super::dom::{node, raw};
use super::*;
use crate::tree::NodeId;
use crate::tree::list::DriverId;
use crate::tree::ops::{Op, Reply, SyncOp};

struct ScrollControllerData {
    node: Cell<Option<NodeId>>,
    binding: Cell<Option<NodeId>>,
    releases: Weak<RefCell<Vec<DriverId>>>,
    id: DriverId,
}

#[allow(
    unsafe_code,
    reason = "consumes ScrollController state from its native class"
)]
unsafe extern "C" fn finalize(_runtime: *mut qjs::JSRuntime, value: qjs::JSValue) {
    // SAFETY: this callback belongs to the registered class and owns its opaque box.
    unsafe {
        let pointer: *mut ScrollControllerData =
            qjs::JS_GetOpaque(value, qjs::JS_GetClassID(value)).cast();
        if let Some(pointer) = NonNull::new(pointer) {
            let controller = Box::from_raw(pointer.as_ptr());
            if let Some(releases) = controller.releases.upgrade() {
                releases.borrow_mut().push(controller.id);
            }
        }
    }
}

#[allow(unsafe_code, reason = "reads class-checked ScrollController instances")]
fn controller(host: &Host, value: qjs::JSValue) -> Option<NonNull<ScrollControllerData>> {
    // SAFETY: value is rooted by the caller and the class ID comes from its context.
    NonNull::new(unsafe { qjs::JS_GetOpaque(value, host.dom.scroll_class.get()).cast() })
}

#[allow(
    unsafe_code,
    reason = "installs the runtime-local controller class and prototype"
)]
pub(super) fn install(host: &Host, ctx: &Ctx<'_>) -> rquickjs::Result<()> {
    let context = raw::Context::from_ctx(ctx);
    let prototype = Object::new_proto(ctx.clone(), None)?;
    for (magic, name) in [
        (0, "node"),
        (1, "offset"),
        (2, "scrollTo"),
        (3, "onThreshold"),
    ] {
        let function = context.function(method, magic, &mut [])?;
        prototype.set(name, context.wrap(ctx, function.raw()))?;
    }
    // SAFETY: installation holds the runtime lock and the prototype is rooted.
    unsafe {
        let runtime = qjs::JS_GetRuntime(context.cx);
        let mut class = 0;
        qjs::JS_NewClassID(runtime, &mut class);
        let definition = qjs::JSClassDef {
            class_name: c"ScrollController".as_ptr(),
            finalizer: Some(finalize),
            gc_mark: None,
            call: None,
            exotic: ptr::null_mut(),
        };
        if qjs::JS_NewClass(runtime, class, &definition) < 0 {
            return Err(rquickjs::Error::Allocation);
        }
        qjs::JS_SetClassProto(context.cx, class, context.dup(prototype.as_raw()));
        host.dom.scroll_class.set(class);
    }
    Ok(())
}

#[allow(
    unsafe_code,
    reason = "creates the native controller object and transfers its state"
)]
pub(super) fn scroll<'js>(host: &Host, ctx: &Ctx<'js>) -> rquickjs::Result<Value<'js>> {
    let context = raw::Context::from_ctx(ctx);
    // SAFETY: the class was installed on the live, locked context.
    let object = context
        .owned(unsafe { qjs::JS_NewObjectClass(context.cx, host.dom.scroll_class.get()) })?;
    let id = host.driver_ids.reserve_scroll();
    let controller = Box::new(ScrollControllerData {
        node: Cell::new(None),
        binding: Cell::new(None),
        releases: Rc::downgrade(&host.dom.scroll_releases),
        id,
    });
    let pointer = Box::into_raw(controller);
    // SAFETY: on success the object owns the box and releases it in the class finalizer.
    if unsafe { qjs::JS_SetOpaque(object.raw(), pointer.cast()) } < 0 {
        // SAFETY: the failed install leaves the box owned by this function.
        drop(unsafe { Box::from_raw(pointer) });
        host.driver_ids.cancel_scroll(id);
        return Err(rquickjs::Error::Allocation);
    }
    host.enqueue(Op::ScrollCreate(id));
    // SAFETY: the object reference is owned on this context.
    Ok(unsafe { Value::from_raw(ctx.clone(), object.take()) })
}

#[allow(
    unsafe_code,
    reason = "borrows the controller receiver on the native call frame"
)]
unsafe extern "C" fn method(
    cx: *mut qjs::JSContext,
    this: qjs::JSValue,
    argc: c_int,
    argv: *mut qjs::JSValue,
    method: c_int,
    _captures: *mut qjs::JSValue,
) -> qjs::JSValue {
    let enter = if matches!(method, 0 | 1) {
        raw::enter_query
    } else {
        raw::enter
    };
    // SAFETY: the C entrypoint lends the locked context, receiver and arguments.
    unsafe {
        enter(cx, argc, argv, |frame: raw::Frame<'_>| {
            let host = frame.host;
            let context = frame.context;
            let Some(controller) = controller(host, this) else {
                return Ok(context.throw_type(c"expected a ScrollController"));
            };
            let bound_node = controller.as_ref().node.get();
            match method {
                0 => Ok(bound_node.map_or(qjs::JS_NULL, |id| node::lookup_raw(host, context, id))),
                1 => {
                    host.commit_pending()
                        .map_err(|e| context.type_error(&e.to_string()))?;
                    let (x, y) = bound_node
                        .and_then(|node| host.inner().tree.borrow().scroll_offset(node).ok())
                        .unwrap_or_default();
                    context.local(|ctx| {
                        let output = Object::new(ctx.clone())?;
                        output.set("x", x)?;
                        output.set("y", y)?;
                        Ok(context.dup(output.as_raw()))
                    })
                }
                2 => {
                    let [x, y] = [frame.arg(0), frame.arg(1)];
                    let animated = frame.arg(2);
                    if !qjs::JS_IsNumber(x)
                        || !qjs::JS_IsNumber(y)
                        || (!context.is_nullish(animated) && !qjs::JS_IsBool(animated))
                    {
                        return Ok(
                            context.throw_type(c"invalid ScrollController.scrollTo arguments")
                        );
                    }
                    let x = crate::cast::f32_from_f64(context.number(x)?);
                    let y = crate::cast::f32_from_f64(context.number(y)?);
                    let animate = qjs::JS_IsBool(animated) && qjs::JS_VALUE_GET_BOOL(animated);
                    if let Some(node) = bound_node {
                        host.execute_sync(SyncOp::ScrollTo {
                            id: node,
                            target: [x, y],
                            stiffness: Some(if animate { 250.0 } else { 0.0 }),
                            damping: Some(if animate { 30.0 } else { 0.0 }),
                        })
                        .map_err(|error| context.type_error(&error.to_string()))?;
                        host.wants_frame.set(true);
                    }
                    Ok(qjs::JS_UNDEFINED)
                }
                3 => context.local(|ctx| {
                    let options = Object::from_js(ctx, context.wrap(ctx, frame.arg(0)))?;
                    let callback = Function::from_value(context.wrap(ctx, frame.arg(1)))?;
                    let dispose = on_threshold(host, ctx, bound_node, options, callback)?;
                    Ok(context.dup(dispose.as_raw()))
                }),
                _ => Ok(context.throw_type(c"invalid ScrollController method")),
            }
        })
    }
}

fn on_threshold<'js>(
    host: &Host,
    ctx: &Ctx<'js>,
    node: Option<NodeId>,
    options: Object<'js>,
    callback: Function<'js>,
) -> rquickjs::Result<Function<'js>> {
    let node = node.ok_or_else(|| type_error(ctx, "scroll controller is not bound"))?;
    let source = match options.get::<_, Option<String>>("axis")?.as_deref() {
        None | Some("y") => crate::scene::ScrollSource::Y,
        Some("x") => crate::scene::ScrollSource::X,
        _ => return Err(type_error(ctx, "unknown scroll threshold axis")),
    };
    let rule = crate::scene::ScrollThreshold {
        source,
        value: options.get("value")?,
        from_end: options.get::<_, Option<bool>>("fromEnd")?.unwrap_or(false),
        hysteresis: options
            .get::<_, Option<f32>>("hysteresis")?
            .unwrap_or_default(),
    };
    let Reply::Threshold(id) = host
        .execute_sync(SyncOp::AddScrollThreshold { id: node, rule })
        .map_err(|error| type_error(ctx, &error.to_string()))?
    else {
        return Err(type_error(ctx, "scroll threshold registration failed"));
    };
    let node_value = node::lookup(host, ctx, node)?;
    node::replace_handler(
        host,
        ctx,
        &node_value,
        node::HandlerId::Threshold(id),
        callback.as_value(),
    );
    host.refs.borrow_mut().scroll_thresholds.insert(id, node);
    host.wants_frame.set(true);
    let dispose = Function::new(ctx.clone(), move |ctx: Ctx<'js>| {
        let host = host_from_ctx(&ctx)?;
        let previous = host.refs.borrow_mut().scroll_thresholds.remove(&id);
        if let Some(previous) = previous {
            let node = node::lookup(&host, &ctx, previous)?;
            node::replace_handler(
                &host,
                &ctx,
                &node,
                node::HandlerId::Threshold(id),
                &Value::new_undefined(ctx.clone()),
            );
        }
        host.enqueue(Op::RemoveScrollThreshold { id });
        Ok::<_, rquickjs::Error>(())
    })?;
    if reactive::owner_handle(ctx)?.is_some() {
        reactive::on_cleanup(ctx, &dispose)?;
    }
    Ok(dispose)
}

#[allow(
    unsafe_code,
    reason = "reads and updates class-checked controller state on the VM thread"
)]
pub(super) fn bind_node<'js>(
    host: &Host,
    ctx: &Ctx<'js>,
    value: &Value<'js>,
    node: NodeId,
) -> rquickjs::Result<()> {
    let context = raw::Context::from_ctx(ctx);
    let next = if value.is_null() || value.is_undefined() {
        None
    } else {
        canvas::side_effect(ctx)?;
        Some(
            controller(host, value.as_raw())
                .ok_or_else(|| type_error(ctx, "expected a ScrollController"))?,
        )
    };
    if let Some(old) = node::scroll_controller(host, ctx, node) {
        if &old == value {
            return Ok(());
        }
        if let Some(old_data) = controller(host, old.as_raw()) {
            // SAFETY: old is rooted until its binding and driver have been updated.
            let old_data = unsafe { old_data.as_ref() };
            old_data.binding.set(None);
            attach_controller(host, old_data, None);
        }
    }
    if let Some(next) = next {
        // SAFETY: value roots next through the update.
        let next = unsafe { next.as_ref() };
        if let Some(previous) = next.binding.replace(Some(node))
            && previous != node
        {
            host.dom.scroll_controllers.borrow_mut().remove(&previous);
            node::set_scroll_controller(host, context, previous, qjs::JS_UNDEFINED);
        }
        attach_controller(host, next, Some(node));
        host.dom.scroll_controllers.borrow_mut().insert(node);
        node::set_scroll_controller(host, context, node, value.as_raw());
    } else {
        host.dom.scroll_controllers.borrow_mut().remove(&node);
        node::set_scroll_controller(host, context, node, qjs::JS_UNDEFINED);
    }
    Ok(())
}

fn attach_controller(host: &Host, controller: &ScrollControllerData, node: Option<NodeId>) {
    if controller.node.replace(node) == node {
        return;
    }
    host.enqueue(Op::ScrollBind {
        id: controller.id,
        node,
    });
}

pub(super) fn set_attached(
    host: &Host,
    ctx: &Ctx<'_>,
    roots: &[NodeId],
    attached: bool,
) -> rquickjs::Result<()> {
    if roots.is_empty() {
        return Ok(());
    }
    let controllers = {
        let bindings = host.dom.scroll_controllers.borrow();
        bindings
            .iter()
            .filter_map(|&node| {
                let mut ancestor = Some(node);
                while let Some(id) = ancestor {
                    if roots.contains(&id) {
                        return Some(node);
                    }
                    ancestor = node::parent(host, id);
                }
                None
            })
            .collect::<Vec<_>>()
    };
    for node in controllers {
        if let Some(value) = node::scroll_controller(host, ctx, node)
            && let Some(controller) = controller(host, value.as_raw())
        {
            #[allow(
                unsafe_code,
                reason = "the local value roots the class data during attachment"
            )]
            // SAFETY: the controller is rooted by value and attach_controller does not call JS.
            unsafe {
                attach_controller(host, controller.as_ref(), attached.then_some(node))
            };
        }
    }
    Ok(())
}

pub(super) fn forget_node(host: &Host, node: NodeId) {
    if host.dom.scroll_controllers.borrow_mut().remove(&node) {
        host.with(|ctx| {
            if let Some(value) = node::scroll_controller(host, &ctx, node)
                && let Some(controller) = controller(host, value.as_raw())
            {
                #[allow(
                    unsafe_code,
                    reason = "the local value roots the class data during retirement"
                )]
                // SAFETY: the controller is rooted by value until the driver binding is cleared.
                unsafe {
                    let controller = controller.as_ref();
                    controller.binding.set(None);
                    attach_controller(host, controller, None);
                }
                node::set_scroll_controller(
                    host,
                    raw::Context::from_ctx(&ctx),
                    node,
                    qjs::JS_UNDEFINED,
                );
            }
        });
    }
}
