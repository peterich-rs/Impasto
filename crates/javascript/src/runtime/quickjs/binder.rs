//! Native module declarations and callable exports, shared by all runtime drivers.

use std::ffi::c_int;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::ptr::{NonNull, null_mut};
use std::rc::Rc;
use std::sync::Arc;

use crate::host::{
    HostEvent, Invoke, MethodExec, Module, ModuleRegistry, NativeResource, PluginValue, PromiseFn,
    Settle, StreamSink, SyncFn,
};
use rquickjs::function::Rest;
use rquickjs::module::{Declarations, Exports, ModuleDef};
use rquickjs::object::Property;
use rquickjs::{Ctx, Exception, Function, JsLifetime, Object, Persistent, Value, qjs};

use super::Saved;
use super::codec::{decode_args_with, encode};

#[derive(Clone)]
pub struct ModuleBindings {
    registry: ModuleRegistry,
    exec: Arc<dyn MethodExec>,
}

impl ModuleBindings {
    pub fn new(registry: ModuleRegistry, exec: Arc<dyn MethodExec>) -> Self {
        Self { registry, exec }
    }

    pub fn registry(&self) -> &ModuleRegistry {
        &self.registry
    }
}

/// Runtime operations used while a native module is on the JavaScript stack.
/// Implementations keep the runtime alive until its context releases this binder,
/// or use a weak handle to the runtime state.
pub(crate) trait ModuleRuntime {
    fn enter<'a>(&'a self, ctx: &Ctx<'_>) -> Option<super::vm::Active<'a>>;
    fn before(&self, ctx: &Ctx<'_>, removing_listener: bool) -> rquickjs::Result<()>;
    fn reserve_plugin<'js>(
        &self,
        ctx: &Ctx<'js>,
        awaits_user: bool,
    ) -> rquickjs::Result<(Value<'js>, Settle)>;
    fn open_resource<'js>(
        &self,
        ctx: &Ctx<'js>,
        create: &mut dyn FnMut() -> Result<Box<dyn NativeResource>, String>,
    ) -> rquickjs::Result<Value<'js>>;
    fn reserve_stream<'js>(
        &self,
        ctx: &Ctx<'js>,
        signal: Option<Object<'js>>,
    ) -> rquickjs::Result<(Value<'js>, StreamSink)>;
    fn add_listener(&self, module: &str, event: &str, callback: Saved);
    fn remove_listener(&self, module: &str, event: &str, callback: &Saved);
}

#[derive(Clone)]
struct Binder {
    bindings: ModuleBindings,
    runtime: Rc<dyn ModuleRuntime>,
    sync_class: qjs::JSClassID,
}

// SAFETY: the binder contains only native metadata, a runtime-scoped class ID,
// and the runtime provider. Its layout is independent of the context lifetime.
unsafe impl<'js> JsLifetime<'js> for Binder {
    type Changed<'to> = Self;
}

pub(crate) fn install(
    ctx: &Ctx<'_>,
    bindings: ModuleBindings,
    runtime: Rc<dyn ModuleRuntime>,
) -> rquickjs::Result<()> {
    let sync_class = register_sync_class(ctx)?;
    ctx.store_userdata(Binder {
        bindings,
        runtime,
        sync_class,
    })
    .map_err(|_| Exception::throw_type(ctx, "module binder is in use"))?;
    Ok(())
}

pub fn declare_host_module<'js>(
    ctx: &Ctx<'js>,
    name: &str,
) -> rquickjs::Result<rquickjs::Module<'js>> {
    let linked = ctx
        .userdata::<Binder>()
        .is_some_and(|binder| binder.bindings.registry.by_specifier(name).is_some());
    if !linked {
        return Err(Exception::throw_reference(
            ctx,
            &format!("module '{name}' is not linked"),
        ));
    }
    rquickjs::Module::declare_def::<BoundModule, _>(ctx.clone(), name)
}

struct BoundModule;

impl ModuleDef for BoundModule {
    fn declare(decl: &Declarations<'_>) -> rquickjs::Result<()> {
        let specifier: String = decl.module().name()?;
        let ctx = decl.module().ctx();
        let (module, _) = module_binder(ctx, &specifier)?;
        for name in module.export_names() {
            decl.declare(name)?;
        }
        Ok(())
    }

    fn evaluate<'js>(ctx: &Ctx<'js>, exports: &Exports<'js>) -> rquickjs::Result<()> {
        let specifier: String = exports.module().name()?;
        let (module, binder) = module_binder(ctx, &specifier)?;
        let object = module
            .exports
            .object
            .then(|| Object::new_proto(ctx.clone(), None))
            .transpose()?;
        for method in module.methods {
            let strict = method.strict_arguments;
            let function = match method.invoke {
                Invoke::Sync(invoke) => new_method_function(
                    ctx,
                    binder.sync_class,
                    Rc::clone(&binder.runtime),
                    MethodKind::Sync(invoke),
                    strict,
                )?,
                Invoke::Promise(invoke) => new_method_function(
                    ctx,
                    binder.sync_class,
                    Rc::clone(&binder.runtime),
                    MethodKind::Promise {
                        exec: Arc::clone(&binder.bindings.exec),
                        invoke,
                        awaits_user: method.awaits_user,
                    },
                    strict,
                )?,
                invoke => {
                    let exec = Arc::clone(&binder.bindings.exec);
                    let runtime = Rc::clone(&binder.runtime);
                    let awaits_user = method.awaits_user;
                    Function::new(ctx.clone(), move |ctx: Ctx<'js>, args: Rest<Value<'js>>| {
                        let _active = runtime.enter(&ctx);
                        runtime.before(&ctx, false)?;
                        let mut args = args.0;
                        let signal = matches!(&invoke, Invoke::Stream(_))
                            .then(|| crate::standard::native_stream::signal(&mut args))
                            .flatten();
                        let args = decode_args_with(&ctx, args, strict)?;
                        call(&ctx, &*runtime, &*exec, &invoke, args, signal, awaits_user)
                    })?
                }
            };
            export_function(exports, object.as_ref(), method.name, function)?;
        }
        let events = module.exports.events;
        if !events.is_empty() {
            for (name, remove) in [("addEventListener", false), ("removeEventListener", true)] {
                let runtime = Rc::clone(&binder.runtime);
                let module_name = module.name;
                let function = Function::new(
                    ctx.clone(),
                    move |ctx: Ctx<'js>, args: Rest<Value<'js>>| -> rquickjs::Result<()> {
                        let _active = runtime.enter(&ctx);
                        runtime.before(&ctx, remove)?;
                        let [event, callback, ..] = &args.0[..] else {
                            return Ok(());
                        };
                        let (Some(event), true) = (event.as_string(), callback.is_function())
                        else {
                            return Ok(());
                        };
                        let event = event.to_string()?;
                        if !events.iter().any(|entry| entry.name == event) {
                            return Ok(());
                        }
                        let callback = Persistent::save(&ctx, callback.clone());
                        if remove {
                            runtime.remove_listener(module_name, &event, &callback);
                        } else {
                            runtime.add_listener(module_name, &event, callback);
                        }
                        Ok(())
                    },
                )?;
                export_function(exports, object.as_ref(), name, function)?;
            }
        }
        if let Some(object) = object {
            exports.export(module.name, object)?;
        }
        Ok(())
    }
}

fn module_binder(ctx: &Ctx<'_>, specifier: &str) -> rquickjs::Result<(Module, Binder)> {
    let binder = ctx
        .userdata::<Binder>()
        .map(|binder| (*binder).clone())
        .ok_or_else(|| Exception::throw_type(ctx, "module binder is not installed"))?;
    let module = binder
        .bindings
        .registry
        .by_specifier(specifier)
        .cloned()
        .ok_or_else(|| {
            Exception::throw_type(ctx, &format!("module '{specifier}' is not linked"))
        })?;
    Ok((module, binder))
}

fn export_function<'js>(
    exports: &Exports<'js>,
    object: Option<&Object<'js>>,
    name: &str,
    function: Function<'js>,
) -> rquickjs::Result<()> {
    if let Some(object) = object {
        object.prop(name, Property::from(function.clone()).enumerable())?;
    }
    exports.export(name, function)?;
    Ok(())
}

pub(super) fn call_resource<'js>(
    ctx: &Ctx<'js>,
    method: crate::host::Method,
    mut args: Vec<Value<'js>>,
) -> rquickjs::Result<Value<'js>> {
    let binder = ctx
        .userdata::<Binder>()
        .map(|binder| (*binder).clone())
        .ok_or_else(|| Exception::throw_type(ctx, "module binder is not installed"))?;
    let runtime = &*binder.runtime;
    let _active = runtime.enter(ctx);
    runtime.before(ctx, false)?;
    let signal = matches!(&method.invoke, Invoke::Stream(_))
        .then(|| crate::standard::native_stream::signal(&mut args))
        .flatten();
    let args = decode_args_with(ctx, args, method.strict_arguments)?;
    call(
        ctx,
        runtime,
        &*binder.bindings.exec,
        &method.invoke,
        args,
        signal,
        method.awaits_user,
    )
}

fn call<'js>(
    ctx: &Ctx<'js>,
    runtime: &dyn ModuleRuntime,
    exec: &dyn MethodExec,
    invoke: &Invoke,
    args: Vec<PluginValue>,
    signal: Option<Object<'js>>,
    awaits_user: bool,
) -> rquickjs::Result<Value<'js>> {
    match invoke {
        Invoke::Sync(invoke) => {
            let value = catch_unwind(AssertUnwindSafe(|| invoke(&args)))
                .map_err(|_| Exception::throw_type(ctx, "host callback panicked"))?
                .map_err(|message| Exception::throw_type(ctx, &message))?;
            encode(ctx, &value)
        }
        Invoke::Resource(open) => runtime.open_resource(ctx, &mut || open(&args)),
        Invoke::Stream(start) => {
            let (stream, sink) = runtime.reserve_stream(ctx, signal)?;
            if !sink.cancellation().is_cancelled() {
                let _ = catch_unwind(AssertUnwindSafe(|| start(args, sink, exec)));
            }
            Ok(stream)
        }
        Invoke::Promise(invoke) => {
            let (promise, settle) = runtime.reserve_plugin(ctx, awaits_user)?;
            // The one-shot completion rejects on drop if the method unwinds.
            let _ = catch_unwind(AssertUnwindSafe(|| invoke(&args, settle, exec)));
            Ok(promise)
        }
    }
}

/// Deliver to the subscription snapshot. Encode a fresh payload per callback
/// so a listener cannot change the value observed by the rest of the snapshot.
pub(crate) fn deliver_event(
    ctx: &Ctx<'_>,
    callbacks: Vec<Saved>,
    event: &HostEvent,
    mut on_error: impl FnMut(&Ctx<'_>, rquickjs::Error) -> bool,
) -> usize {
    let mut delivered = 0;
    for callback in callbacks {
        let result = callback
            .restore(ctx)
            .and_then(Function::from_value)
            .and_then(|function| function.call::<_, ()>((encode(ctx, &event.payload)?,)));
        delivered += 1;
        if let Err(error) = result
            && !on_error(ctx, error)
        {
            break;
        }
    }
    delivered
}

enum MethodKind {
    Sync(SyncFn),
    Promise {
        exec: Arc<dyn MethodExec>,
        invoke: PromiseFn,
        awaits_user: bool,
    },
}

struct MethodSlot {
    runtime: Rc<dyn ModuleRuntime>,
    kind: MethodKind,
    strict: bool,
}

#[expect(
    unsafe_code,
    reason = "QuickJS class registration for zero-alloc sync/promise native calls"
)]
fn register_sync_class(ctx: &Ctx<'_>) -> rquickjs::Result<qjs::JSClassID> {
    // SAFETY: `ctx` is a live context on its owning thread.
    unsafe {
        let rt = qjs::JS_GetRuntime(ctx.as_raw().as_ptr());
        let mut id: qjs::JSClassID = 0;
        qjs::JS_NewClassID(rt, &mut id);
        let def = qjs::JSClassDef {
            class_name: c"NativeSyncMethod".as_ptr(),
            finalizer: Some(finalize_method_slot),
            gc_mark: None,
            call: None,
            exotic: null_mut(),
        };
        if qjs::JS_NewClass(rt, id, &def) < 0 {
            return Err(rquickjs::Error::Allocation);
        }
        Ok(id)
    }
}

#[expect(
    unsafe_code,
    reason = "QuickJS finalizer uniquely owns boxed MethodSlot"
)]
unsafe extern "C" fn finalize_method_slot(_rt: *mut qjs::JSRuntime, obj: qjs::JSValue) {
    // SAFETY: `obj` was initialized with `Box::into_raw(Box::new(MethodSlot { .. }))`.
    unsafe {
        let ptr = qjs::JS_GetOpaque(obj, qjs::JS_GetClassID(obj)).cast::<MethodSlot>();
        if !ptr.is_null() {
            drop(Box::from_raw(ptr));
        }
    }
}

#[expect(
    unsafe_code,
    reason = "QuickJS C function trampoline for zero-alloc sync/promise native calls"
)]
fn new_method_function<'js>(
    ctx: &Ctx<'js>,
    method_class: qjs::JSClassID,
    runtime: Rc<dyn ModuleRuntime>,
    kind: MethodKind,
    strict: bool,
) -> rquickjs::Result<Function<'js>> {
    // SAFETY: creates a class instance holding `MethodSlot` and binds it to `method_trampoline`.
    unsafe {
        let cx = ctx.as_raw().as_ptr();
        let mut data_obj = qjs::JS_NewObjectClass(cx, method_class);
        if qjs::JS_IsException(data_obj) {
            return Err(rquickjs::Error::Exception);
        }
        let ptr = Box::into_raw(Box::new(MethodSlot {
            runtime,
            kind,
            strict,
        }));
        if qjs::JS_SetOpaque(data_obj, ptr.cast()) < 0 {
            drop(Box::from_raw(ptr));
            qjs::JS_FreeValue(cx, data_obj);
            return Err(rquickjs::Error::Allocation);
        }
        let func = qjs::JS_NewCFunctionData(cx, Some(method_trampoline), 0, 0, 1, &mut data_obj);
        qjs::JS_FreeValue(cx, data_obj);
        if qjs::JS_IsException(func) {
            return Err(rquickjs::Error::Exception);
        }
        Function::from_value(Value::from_raw(ctx.clone(), func))
    }
}

fn throw_rquickjs(cx: *mut qjs::JSContext, ctx: &Ctx<'_>, err: rquickjs::Error) -> qjs::JSValue {
    #[expect(
        unsafe_code,
        reason = "Checks QuickJS pending exception before returning JS_EXCEPTION"
    )]
    // SAFETY: `cx` is a live context pointer for the current call frame.
    let has_exception = unsafe { qjs::JS_HasException(cx) };
    if !has_exception {
        let _ = Exception::throw_type(ctx, &err.to_string());
    }
    qjs::JS_EXCEPTION
}

#[expect(
    unsafe_code,
    reason = "QuickJS C function trampoline for zero-alloc sync/promise native calls"
)]
unsafe extern "C" fn method_trampoline(
    cx: *mut qjs::JSContext,
    _this: qjs::JSValue,
    argc: c_int,
    argv: *mut qjs::JSValue,
    _magic: c_int,
    func_data: *mut qjs::JSValue,
) -> qjs::JSValue {
    let Some(non_null_cx) = NonNull::new(cx) else {
        return qjs::JS_EXCEPTION;
    };
    // SAFETY: QuickJS roots `func_data[0]` for the call duration; it holds a live `MethodSlot`.
    let slot = unsafe {
        let data_obj = *func_data;
        qjs::JS_GetOpaque(data_obj, qjs::JS_GetClassID(data_obj))
            .cast::<MethodSlot>()
            .as_ref()
    };
    // SAFETY: `non_null_cx` is the live QuickJS context for this call frame.
    let ctx = unsafe { Ctx::from_raw(non_null_cx) };
    let Some(slot) = slot else {
        let _ = Exception::throw_internal(&ctx, "native method state is missing");
        return qjs::JS_EXCEPTION;
    };
    let _active = slot.runtime.enter(&ctx);
    if let Err(err) = slot.runtime.before(&ctx, false) {
        return throw_rquickjs(cx, &ctx, err);
    }
    let count = usize::try_from(argc).unwrap_or(0);
    let mut stack = [const { PluginValue::Null }; 4];
    let fast_ok = if count <= stack.len() {
        let mut ok = true;
        for (i, slot_arg) in stack[..count].iter_mut().enumerate() {
            // SAFETY: `i < argc`, so `argv.add(i)` is a valid call argument.
            let raw = unsafe { *argv.add(i) };
            // SAFETY: inline tag checks extract ints, floats, bools, and nullish values directly.
            unsafe {
                match qjs::JS_VALUE_GET_NORM_TAG(raw) {
                    qjs::JS_TAG_INT => {
                        *slot_arg = PluginValue::F64(f64::from(qjs::JS_VALUE_GET_INT(raw)));
                    }
                    qjs::JS_TAG_FLOAT64 => {
                        *slot_arg = PluginValue::F64(qjs::JS_VALUE_GET_FLOAT64(raw));
                    }
                    qjs::JS_TAG_BOOL => {
                        *slot_arg = PluginValue::Bool(qjs::JS_VALUE_GET_BOOL(raw));
                    }
                    qjs::JS_TAG_NULL | qjs::JS_TAG_UNDEFINED => {
                        *slot_arg = PluginValue::Null;
                    }
                    _ => {
                        ok = false;
                        break;
                    }
                }
            }
        }
        ok
    } else {
        false
    };
    let heap_args;
    let args_slice: &[PluginValue] = if fast_ok {
        &stack[..count]
    } else {
        let mut owned = Vec::with_capacity(count);
        for i in 0..count {
            // SAFETY: `i < argc`; `JS_DupValue` transfers an owned reference into `Value`.
            let duped = unsafe { Value::from_raw(ctx.clone(), qjs::JS_DupValue(cx, *argv.add(i))) };
            owned.push(duped);
        }
        heap_args = match decode_args_with(&ctx, owned, slot.strict) {
            Ok(args) => args,
            Err(err) => return throw_rquickjs(cx, &ctx, err),
        };
        &heap_args
    };
    match &slot.kind {
        MethodKind::Sync(invoke) => {
            let value = match catch_unwind(AssertUnwindSafe(|| invoke(args_slice))) {
                Ok(Ok(value)) => value,
                Ok(Err(message)) => {
                    let _ = Exception::throw_type(&ctx, &message);
                    return qjs::JS_EXCEPTION;
                }
                Err(_) => {
                    let _ = Exception::throw_type(&ctx, "host callback panicked");
                    return qjs::JS_EXCEPTION;
                }
            };
            match value {
                PluginValue::Null => qjs::JS_NULL,
                PluginValue::Bool(true) => qjs::JS_TRUE,
                PluginValue::Bool(false) => qjs::JS_FALSE,
                PluginValue::F64(n) => qjs::JS_NewFloat64(n),
                other => match encode(&ctx, &other) {
                    Ok(val) => {
                        // SAFETY: returns an owned reference to JS before `val` is dropped.
                        let raw = unsafe { qjs::JS_DupValue(cx, val.as_raw()) };
                        drop(val);
                        raw
                    }
                    Err(err) => throw_rquickjs(cx, &ctx, err),
                },
            }
        }
        MethodKind::Promise {
            exec,
            invoke,
            awaits_user,
        } => {
            let (promise, settle) = match slot.runtime.reserve_plugin(&ctx, *awaits_user) {
                Ok(pair) => pair,
                Err(err) => return throw_rquickjs(cx, &ctx, err),
            };
            // The one-shot completion rejects on drop if the method unwinds.
            let _ = catch_unwind(AssertUnwindSafe(|| invoke(args_slice, settle, &**exec)));
            // SAFETY: returns an owned reference to `promise` before dropping the handle.
            let raw = unsafe { qjs::JS_DupValue(cx, promise.as_raw()) };
            drop(promise);
            raw
        }
    }
}
