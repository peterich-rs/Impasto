//! `resource(source, fetcher)`: a value loaded asynchronously, its JS face
//! uses [`Runs`] to track each load and its settlement.
//!
//! A resource is a callable object (`user()` reads the latest value, as a
//! signal is read) of its own class, holding four signals (the value, the
//! error, the state's name, a refetch counter), the source, the fetcher
//! and the running load's `AbortSignal`. One render effect per resource
//! reads the source and starts a load: the fetcher is called untracked
//! with the source and `{ signal, refetching }`, and the promise it returns
//! is followed natively. The effect's cleanup (it runs again, or its owner
//! goes away) aborts the signal and marks the load as no longer counting,
//! so a load superseded or orphaned changes nothing when it ends.

use std::{cell::RefCell, ffi::c_int, ptr};

use super::resource_state::{ResourceState, Run, Runs};
use rquickjs::{Ctx, Object, Value, qjs};

use super::reactive;
use crate::standard::events;

type JsValue = qjs::JSValue;
type JsContext = qjs::JSContext;

const UNDEFINED: JsValue = qjs::JS_UNDEFINED;

/// What a resource object holds (owned values).
struct Data {
    runs: Runs,
    /// The latest value.
    value: JsValue,
    /// The last load's error.
    error: JsValue,
    /// The state's name ([`ResourceState::name`]).
    state: JsValue,
    /// Written by `refetch()`, read by the load's effect.
    trigger: JsValue,
    /// An accessor or a value; `None`: the fetcher takes the info alone.
    source: Option<JsValue>,
    fetcher: JsValue,
    /// The running load's `AbortSignal` (`undefined`: none).
    abort: JsValue,
    refetching: bool,
}

impl Data {
    fn values(&self) -> impl Iterator<Item = JsValue> + '_ {
        [
            self.value,
            self.error,
            self.state,
            self.trigger,
            self.fetcher,
            self.abort,
        ]
        .into_iter()
        .chain(self.source)
    }
}

/// The resource class: calls read the value; its methods are each
/// object's own, bound to it (`const loading = user.loading` works).
#[expect(unsafe_code, reason = "registering a class on the context's runtime")]
pub(super) fn register(raw: *mut JsContext) -> rquickjs::Result<qjs::JSClassID> {
    // SAFETY: registering a class on the context's runtime.
    unsafe {
        let rt = qjs::JS_GetRuntime(raw);
        let mut id: qjs::JSClassID = 0;
        qjs::JS_NewClassID(rt, &mut id);
        let def = qjs::JSClassDef {
            class_name: c"Resource".as_ptr(),
            finalizer: Some(finalize),
            gc_mark: Some(mark),
            call: Some(call),
            exotic: ptr::null_mut(),
        };
        if qjs::JS_NewClass(rt, id, &def) < 0 {
            return Err(rquickjs::Error::Allocation);
        }
        // Callable: `typeof user` is "function".
        let proto = qjs::JS_GetFunctionProto(raw);
        qjs::JS_SetClassProto(raw, id, proto);
        Ok(id)
    }
}

/// Visits a live resource's data briefly. The visitor must finish before
/// calling QuickJS or accessing the same data again.
#[expect(
    unsafe_code,
    reason = "a live object of this class holds its boxed data"
)]
fn with_data<R>(cx: *mut JsContext, obj: JsValue, f: impl FnOnce(&mut Data) -> R) -> Option<R> {
    let class = reactive::resource_class(cx);
    // SAFETY: a live object of this class holds its boxed data.
    let p = unsafe { qjs::JS_GetOpaque(obj, class) }.cast::<RefCell<Data>>();
    // SAFETY: the live resource owns this cell for the duration of the call.
    let data = unsafe { p.as_ref() }?;
    Some(f(&mut data.borrow_mut()))
}

/// # Safety
///
/// QuickJS calls this once for a resource on its owning runtime.
#[expect(
    unsafe_code,
    reason = "QuickJS FFI operates on values owned by the live context"
)]
unsafe extern "C" fn finalize(rt: *mut qjs::JSRuntime, obj: JsValue) {
    // SAFETY: the opaque of a resource object is its boxed data.
    let p = unsafe {
        let class_id = qjs::JS_GetClassID(obj);
        let p = qjs::JS_GetOpaque(obj, class_id).cast::<RefCell<Data>>();
        if !p.is_null() {
            qjs::JS_SetOpaque(obj, ptr::null_mut());
        }
        p
    };
    if p.is_null() {
        return;
    }
    // SAFETY: this finalizer uniquely owns the boxed resource data.
    let data = unsafe { Box::from_raw(p) };
    // SAFETY: all data values belong to the runtime running this finalizer.
    unsafe { free_data(rt, data.into_inner()) };
}

/// # Safety
///
/// `data` owns live values from `rt`, which is locked on its owning thread.
#[expect(
    unsafe_code,
    reason = "QuickJS FFI operates on values owned by the live context"
)]
unsafe fn free_data(rt: *mut qjs::JSRuntime, data: Data) {
    // SAFETY: data owns all of these values and the caller supplies their runtime.
    unsafe {
        for value in data.values() {
            crate::runtime::quickjs::ffi_counters::free_value_rt(rt, value);
        }
    }
}

/// # Safety
///
/// QuickJS supplies a resource and mark function on the owning runtime.
#[expect(
    unsafe_code,
    reason = "QuickJS FFI operates on values owned by the live context"
)]
unsafe extern "C" fn mark(rt: *mut qjs::JSRuntime, obj: JsValue, mark: qjs::JS_MarkFunc) {
    // SAFETY: as in the finalizer; marking reads only.
    let p = unsafe { qjs::JS_GetOpaque(obj, qjs::JS_GetClassID(obj)) }.cast::<RefCell<Data>>();
    if p.is_null() {
        return;
    }
    // SAFETY: The resource box remains live throughout this GC mark.
    // Never silently skip live references on borrow conflict.
    let Ok(data) = unsafe { &*p }.try_borrow() else {
        std::process::abort();
    };
    for v in data.values() {
        // SAFETY: Data owns this live value on the runtime being traced.
        unsafe { qjs::JS_MarkValue(rt, v, mark) };
    }
}

/// Reads signal `signal` (borrowed), tracked.
#[expect(unsafe_code, reason = "calling a live signal object")]
fn read(cx: *mut JsContext, signal: JsValue) -> JsValue {
    // SAFETY: calling a live signal object.
    unsafe { qjs::JS_Call(cx, signal, UNDEFINED, 0, ptr::null_mut()) }
}

/// A dup of the signal `pick` chooses of resource `obj`.
#[expect(unsafe_code, reason = "this dup neither runs JS nor releases a value")]
fn signal_of(cx: *mut JsContext, obj: JsValue, pick: fn(&Data) -> JsValue) -> Option<JsValue> {
    with_data(cx, obj, |d| {
        // SAFETY: this dup neither runs JS nor releases a value.
        unsafe { crate::runtime::quickjs::ffi_counters::dup_value(cx, pick(d)) }
    })
}

/// Reads the signal `pick` chooses of resource `obj`, tracked.
#[expect(unsafe_code, reason = "Release the duplicate returned by signal_of")]
fn read_of(cx: *mut JsContext, obj: JsValue, pick: fn(&Data) -> JsValue) -> JsValue {
    let Some(signal) = signal_of(cx, obj, pick) else {
        return not_a_resource(cx);
    };
    let v = read(cx, signal);
    // SAFETY: Release the duplicate returned by signal_of.
    unsafe { crate::runtime::quickjs::ffi_counters::free_value(cx, signal) };
    v
}

#[expect(unsafe_code, reason = "throwing on a live context")]
fn not_a_resource(cx: *mut JsContext) -> JsValue {
    // SAFETY: throwing on a live context.
    unsafe { qjs::JS_ThrowTypeError(cx, c"not a resource".as_ptr()) }
}

/// `user()`: the latest value.
///
/// # Safety
///
/// QuickJS supplies the live context and its borrowed callback arguments.
#[expect(
    unsafe_code,
    reason = "QuickJS FFI operates on values owned by the live context"
)]
unsafe extern "C" fn call(
    cx: *mut JsContext,
    func: JsValue,
    _this: JsValue,
    _argc: c_int,
    _argv: *mut JsValue,
    _flags: c_int,
) -> JsValue {
    read_of(cx, func, |d| d.value)
}

/// `user.error()`.
///
/// # Safety
///
/// QuickJS supplies the live context, arguments, and the bound resource.
#[expect(
    unsafe_code,
    reason = "QuickJS FFI operates on values owned by the live context"
)]
unsafe extern "C" fn error(
    cx: *mut JsContext,
    _this: JsValue,
    _argc: c_int,
    _argv: *mut JsValue,
    _magic: c_int,
    bound: *mut JsValue,
) -> JsValue {
    // SAFETY: one data value (`resource`).
    let this = unsafe { *bound };
    read_of(cx, this, |d| d.error)
}

/// `user.state()`.
///
/// # Safety
///
/// QuickJS supplies the live context, arguments, and the bound resource.
#[expect(
    unsafe_code,
    reason = "QuickJS FFI operates on values owned by the live context"
)]
unsafe extern "C" fn state(
    cx: *mut JsContext,
    _this: JsValue,
    _argc: c_int,
    _argv: *mut JsValue,
    _magic: c_int,
    bound: *mut JsValue,
) -> JsValue {
    // SAFETY: one data value (`resource`).
    let this = unsafe { *bound };
    read_of(cx, this, |d| d.state)
}

/// `user.loading()`: whether a load runs (the state, read).
///
/// # Safety
///
/// QuickJS supplies the live context, arguments, and the bound resource.
#[expect(
    unsafe_code,
    reason = "QuickJS FFI operates on values owned by the live context"
)]
unsafe extern "C" fn loading(
    cx: *mut JsContext,
    _this: JsValue,
    _argc: c_int,
    _argv: *mut JsValue,
    _magic: c_int,
    bound: *mut JsValue,
) -> JsValue {
    // SAFETY: one data value (`resource`).
    let this = unsafe { *bound };
    let name = read_of(cx, this, |d| d.state);
    // SAFETY: a live value, freed after the comparison.
    unsafe {
        if qjs::JS_IsException(name) {
            return name;
        }
        let loading = [ResourceState::Pending, ResourceState::Refreshing]
            .iter()
            .any(|s| is_string(cx, name, s.name()));
        crate::runtime::quickjs::ffi_counters::free_value(cx, name);
        if loading { qjs::JS_TRUE } else { qjs::JS_FALSE }
    }
}

/// Whether `v` (borrowed) is the string `s`.
#[expect(
    unsafe_code,
    reason = "an inline check, then a C string of a live value, freed"
)]
fn is_string(cx: *mut JsContext, v: JsValue, s: &str) -> bool {
    // SAFETY: an inline check, then a C string of a live value, freed.
    unsafe {
        if !qjs::JS_IsString(v) {
            return false;
        }
        let mut len = 0;
        let p = qjs::JS_ToCStringLen(cx, &mut len, v);
        if p.is_null() {
            return false;
        }
        let same = std::slice::from_raw_parts(p.cast::<u8>(), len) == s.as_bytes();
        qjs::JS_FreeCString(cx, p);
        same
    }
}

/// Allocates the string before updating signals, so an exception stays pending.
#[expect(
    unsafe_code,
    reason = "QuickJS copies the string and owns the new value"
)]
fn state_name(cx: *mut JsContext, state: ResourceState) -> Result<JsValue, JsValue> {
    let name = state.name();
    // SAFETY: QuickJS copies the string and owns the new value.
    unsafe {
        let value = qjs::JS_NewStringLen(cx, name.as_ptr().cast(), name.len() as _);
        if qjs::JS_IsException(value) {
            Err(value)
        } else {
            Ok(value)
        }
    }
}

/// `resource(fetcher, options?)` / `resource(source, fetcher, options?)`.
///
/// # Safety
///
/// QuickJS supplies the live context and its borrowed callback arguments.
#[expect(
    unsafe_code,
    reason = "QuickJS FFI operates on values owned by the live context"
)]
pub(crate) unsafe extern "C" fn resource(
    cx: *mut JsContext,
    _this: JsValue,
    argc: c_int,
    argv: *mut JsValue,
) -> JsValue {
    let (a0, a1, a2) = (
        reactive::arg(argc, argv, 0),
        reactive::arg(argc, argv, 1),
        reactive::arg(argc, argv, 2),
    );
    // SAFETY: QuickJS passes live borrowed arguments. Construction owns the
    // object and each initialized signal until they are attached to its data.
    unsafe {
        let (source, fetcher, options) = if qjs::JS_IsFunction(cx, a1) {
            (Some(a0), a1, a2)
        } else {
            (None, a0, a1)
        };
        if !qjs::JS_IsFunction(cx, fetcher) {
            return qjs::JS_ThrowTypeError(cx, c"resource: the fetcher is not a function".as_ptr());
        }
        let initial = match initial_value(cx, options) {
            Ok(initial) => initial,
            Err(exception) => return exception,
        };
        let obj = qjs::JS_NewObjectClass(cx, reactive::resource_class(cx));
        let result = if qjs::JS_IsException(obj) {
            obj
        } else {
            initialize(cx, obj, source, fetcher, initial)
        };
        if let Some(value) = initial {
            crate::runtime::quickjs::ffi_counters::free_value(cx, value);
        }
        if qjs::JS_IsException(result) && !qjs::JS_IsException(obj) {
            // Partly installed bound methods may still reference the resource.
            // Clear its opaque and release the data now, before releasing obj.
            let class = reactive::resource_class(cx);
            let pointer = qjs::JS_GetOpaque(obj, class).cast::<RefCell<Data>>();
            qjs::JS_SetOpaque(obj, ptr::null_mut());
            if !pointer.is_null() {
                free_data(qjs::JS_GetRuntime(cx), Box::from_raw(pointer).into_inner());
            }
            crate::runtime::quickjs::ffi_counters::free_value(cx, obj);
        }
        result
    }
}

/// # Safety
///
/// `cx` is live and `options` is a borrowed value on it.
#[expect(
    unsafe_code,
    reason = "QuickJS FFI operates on values owned by the live context"
)]
unsafe fn initial_value(cx: *mut JsContext, options: JsValue) -> Result<Option<JsValue>, JsValue> {
    // SAFETY: options is a live borrowed argument.
    unsafe {
        if !qjs::JS_IsObject(options) {
            return Ok(None);
        }
        let atom = qjs::JS_NewAtom(cx, c"initialValue".as_ptr());
        if atom == qjs::JS_ATOM_NULL {
            return Err(qjs::JS_EXCEPTION);
        }
        let present = qjs::JS_HasProperty(cx, options, atom);
        let value = (present > 0).then(|| qjs::JS_GetProperty(cx, options, atom));
        crate::runtime::quickjs::ffi_counters::free_atom(cx, atom);
        if present < 0 || value.is_some_and(|v| qjs::JS_IsException(v)) {
            return Err(qjs::JS_EXCEPTION);
        }
        Ok(value)
    }
}

/// # Safety
///
/// `obj` is a new resource of `cx` with no opaque data. The other values are borrowed from `cx`.
#[expect(
    unsafe_code,
    reason = "QuickJS FFI operates on values owned by the live context"
)]
unsafe fn initialize(
    cx: *mut JsContext,
    obj: JsValue,
    source: Option<JsValue>,
    fetcher: JsValue,
    initial: Option<JsValue>,
) -> JsValue {
    // SAFETY: the object is new and the inputs are borrowed live values.
    unsafe {
        let runs = if initial.is_some() {
            Runs::with_value()
        } else {
            Runs::default()
        };
        let name = match state_name(cx, runs.state()) {
            Ok(name) => name,
            Err(exception) => return exception,
        };
        let mut signals = [UNDEFINED; 4];
        for (index, value) in [
            initial.unwrap_or(UNDEFINED),
            UNDEFINED,
            name,
            qjs::JS_NewFloat64(0.0),
        ]
        .into_iter()
        .enumerate()
        {
            let signal = reactive::new_signal(cx, value);
            if qjs::JS_IsException(signal) {
                for owned in signals {
                    crate::runtime::quickjs::ffi_counters::free_value(cx, owned);
                }
                crate::runtime::quickjs::ffi_counters::free_value(cx, name);
                return signal;
            }
            signals[index] = signal;
        }
        crate::runtime::quickjs::ffi_counters::free_value(cx, name);
        let [value, error, state, trigger] = signals;
        let pointer = Box::into_raw(Box::new(RefCell::new(Data {
            value,
            error,
            state,
            trigger,
            runs,
            source: source.map(|s| crate::runtime::quickjs::ffi_counters::dup_value(cx, s)),
            fetcher: crate::runtime::quickjs::ffi_counters::dup_value(cx, fetcher),
            abort: UNDEFINED,
            refetching: false,
        })));
        if qjs::JS_SetOpaque(obj, pointer.cast()) < 0 {
            free_data(qjs::JS_GetRuntime(cx), Box::from_raw(pointer).into_inner());
            return qjs::JS_ThrowInternalError(
                cx,
                c"resource class initialization failed".as_ptr(),
            );
        }
        for (name, function, length) in [
            (c"loading", loading as Bound, 0),
            (c"error", self::error as Bound, 0),
            (c"state", self::state as Bound, 0),
            (c"refetch", refetch as Bound, 0),
            (c"mutate", mutate as Bound, 1),
        ] {
            let function = bound_method(cx, function, length, obj);
            if qjs::JS_IsException(function)
                || qjs::JS_SetPropertyStr(cx, obj, name.as_ptr(), function) < 0
            {
                return qjs::JS_EXCEPTION;
            }
        }
        let run = bound_method(cx, load, 0, obj);
        if qjs::JS_IsException(run) {
            return run;
        }
        reactive::start_resource(cx, run, obj)
    }
}

type Bound = unsafe extern "C" fn(
    *mut JsContext,
    JsValue,
    c_int,
    *mut JsValue,
    c_int,
    *mut JsValue,
) -> JsValue;

/// A function that keeps its resource as its one bound argument.
#[expect(
    unsafe_code,
    reason = "the function keeps a duplicate of this live resource"
)]
fn bound_method(cx: *mut JsContext, f: Bound, length: c_int, obj: JsValue) -> JsValue {
    // SAFETY: the function keeps a duplicate of this live resource.
    unsafe { qjs::JS_NewCFunctionData(cx, Some(f), length, 0, 1, [obj].as_mut_ptr()) }
}

/// A run of a resource's effect: reads the source and starts a load.
///
/// # Safety
///
/// QuickJS supplies the live context, arguments, and the bound resource.
#[expect(
    unsafe_code,
    reason = "QuickJS FFI operates on values owned by the live context"
)]
unsafe extern "C" fn load(
    cx: *mut JsContext,
    _this: JsValue,
    _argc: c_int,
    _argv: *mut JsValue,
    _magic: c_int,
    bound: *mut JsValue,
) -> JsValue {
    // SAFETY: one data value (`resource`).
    let obj = unsafe { *bound };
    let Some(trigger) = signal_of(cx, obj, |d| d.trigger) else {
        return UNDEFINED;
    };
    // Tracked: `refetch()` writes it.
    let r = read(cx, trigger);
    // SAFETY: The trigger duplicate and its read result belong to this invocation.
    unsafe {
        crate::runtime::quickjs::ffi_counters::free_value(cx, trigger);
        if qjs::JS_IsException(r) {
            return r;
        }
        crate::runtime::quickjs::ffi_counters::free_value(cx, r);
    }
    let source = with_data(cx, obj, |d| {
        // SAFETY: the resource owns the source, and a dup does not re-enter the graph.
        d.source
            .map(|s| unsafe { crate::runtime::quickjs::ffi_counters::dup_value(cx, s) })
    })
    .flatten();
    let source = match source {
        // SAFETY: a tag check on the owned source duplicate.
        Some(s) if unsafe { qjs::JS_IsFunction(cx, s) } => {
            // SAFETY: The source is a live function. No resource data is borrowed across the call.
            let v = unsafe { qjs::JS_Call(cx, s, UNDEFINED, 0, ptr::null_mut()) };
            // SAFETY: Release the reference kept through the call.
            unsafe { crate::runtime::quickjs::ffi_counters::free_value(cx, s) };
            // SAFETY: The result belongs to the source call.
            if unsafe { qjs::JS_IsException(v) } {
                return v;
            }
            Some(v)
        }
        source => source,
    };
    // The load no longer counts once this runs again or goes.
    let stop = bound_method(cx, stop, 0, obj);
    // SAFETY: stop is a live result of the function constructor.
    if unsafe { qjs::JS_IsException(stop) } {
        free_opt(cx, source);
        return stop;
    }
    reactive::add_cleanup(cx, stop);
    reactive::untracked_with(cx, || start(cx, obj, source))
}

/// Starts a load of `obj` for `source` (owned; `None`: a resource with
/// no source), or none when the source is not set.
#[expect(unsafe_code, reason = "inline checks of a live value")]
fn start(cx: *mut JsContext, obj: JsValue, source: Option<JsValue>) -> JsValue {
    // SAFETY: inline checks of a live value.
    let unset = source.is_some_and(|s| unsafe {
        qjs::JS_IsUndefined(s)
            || qjs::JS_IsNull(s)
            || (qjs::JS_IsBool(s) && qjs::JS_ToBool(cx, s) == 0)
    });
    let Some((run, state, refetching)) = with_data(cx, obj, |d| {
        let refetching = std::mem::take(&mut d.refetching);
        if unset {
            (None, d.runs.skip(), refetching)
        } else {
            let (run, state) = d.runs.start();
            (Some(run), state, refetching)
        }
    }) else {
        free_opt(cx, source);
        return UNDEFINED;
    };
    let name = match state_name(cx, state) {
        Ok(name) => name,
        Err(exception) => {
            free_opt(cx, source);
            return exception;
        }
    };
    let Some(run) = run else {
        free_opt(cx, source);
        write(cx, obj, |d| d.state, name);
        return UNDEFINED;
    };
    let signal = match new_abort_signal(cx) {
        Ok(s) => s,
        Err(_) => {
            free_opt(cx, source);
            // SAFETY: the state string is owned by this call.
            unsafe { crate::runtime::quickjs::ffi_counters::free_value(cx, name) };
            return qjs::JS_EXCEPTION;
        }
    };
    let Some((previous, fetcher)) = with_data(cx, obj, |d| {
        // SAFETY: both dups are of live values and run no JS.
        unsafe {
            let previous = std::mem::replace(
                &mut d.abort,
                crate::runtime::quickjs::ffi_counters::dup_value(cx, signal),
            );
            (
                previous,
                crate::runtime::quickjs::ffi_counters::dup_value(cx, d.fetcher),
            )
        }
    }) else {
        // SAFETY: both values are owned by this invocation.
        unsafe {
            crate::runtime::quickjs::ffi_counters::free_value(cx, signal);
            crate::runtime::quickjs::ffi_counters::free_value(cx, name);
        }
        free_opt(cx, source);
        return UNDEFINED;
    };
    // SAFETY: the previous signal is now owned by this invocation.
    unsafe { crate::runtime::quickjs::ffi_counters::free_value(cx, previous) };
    write(cx, obj, |d| d.state, name);
    // SAFETY: a new object holding dups.
    let info = unsafe {
        let info = qjs::JS_NewObject(cx);
        if qjs::JS_IsException(info) {
            info
        } else if qjs::JS_SetPropertyStr(
            cx,
            info,
            c"signal".as_ptr(),
            crate::runtime::quickjs::ffi_counters::dup_value(cx, signal),
        ) < 0
            || qjs::JS_SetPropertyStr(
                cx,
                info,
                c"refetching".as_ptr(),
                if refetching {
                    qjs::JS_TRUE
                } else {
                    qjs::JS_FALSE
                },
            ) < 0
        {
            crate::runtime::quickjs::ffi_counters::free_value(cx, info);
            qjs::JS_EXCEPTION
        } else {
            info
        }
    };
    // SAFETY: the info object kept its own reference on success.
    unsafe { crate::runtime::quickjs::ffi_counters::free_value(cx, signal) };
    // SAFETY: returning the pending exception requires releasing our arguments.
    if unsafe { qjs::JS_IsException(info) } {
        free_opt(cx, source);
        // SAFETY: fetcher was duplicated before building info.
        unsafe { crate::runtime::quickjs::ffi_counters::free_value(cx, fetcher) };
        return info;
    }
    // SAFETY: both arguments are owned here, and the fetcher only borrows them.
    let result = unsafe {
        let r = if let Some(source) = source {
            qjs::JS_Call(cx, fetcher, UNDEFINED, 2, [source, info].as_mut_ptr())
        } else {
            qjs::JS_Call(cx, fetcher, UNDEFINED, 1, [info].as_mut_ptr())
        };
        crate::runtime::quickjs::ffi_counters::free_value(cx, fetcher);
        crate::runtime::quickjs::ffi_counters::free_value(cx, info);
        free_opt(cx, source);
        r
    };
    follow(cx, obj, run, result)
}

/// Follows what the fetcher gave for `run` (owned): a promise or another
/// thenable settles the load when it settles, a throw fails it, any other
/// value ends it.
#[expect(
    unsafe_code,
    reason = "the fetch result is owned; the resource is live on this context"
)]
fn follow(cx: *mut JsContext, obj: JsValue, run: Run, result: JsValue) -> JsValue {
    // SAFETY: the fetch result is owned; the resource is live on this context.
    unsafe {
        if qjs::JS_IsException(result) {
            return load_error(cx, obj, run);
        }
        let then = if qjs::JS_IsObject(result) {
            qjs::JS_GetPropertyStr(cx, result, c"then".as_ptr())
        } else {
            UNDEFINED
        };
        if qjs::JS_IsException(then) {
            crate::runtime::quickjs::ffi_counters::free_value(cx, result);
            return load_error(cx, obj, run);
        }
        if !qjs::JS_IsFunction(cx, then) {
            crate::runtime::quickjs::ffi_counters::free_value(cx, then);
            return settle(cx, obj, run, Ok(result));
        }
        let bits = qjs::JS_NewBigUint64(cx, run.to_bits());
        let mut handlers = [UNDEFINED; 2];
        let call = if qjs::JS_IsException(bits) {
            bits
        } else {
            let mut data = [obj, bits];
            handlers = [
                qjs::JS_NewCFunctionData(cx, Some(settled), 1, 0, 2, data.as_mut_ptr()),
                qjs::JS_NewCFunctionData(cx, Some(settled), 1, 1, 2, data.as_mut_ptr()),
            ];
            if handlers.iter().any(|&value| qjs::JS_IsException(value)) {
                qjs::JS_EXCEPTION
            } else {
                qjs::JS_Call(cx, then, result, 2, handlers.as_mut_ptr())
            }
        };
        for value in [then, result, bits, handlers[0], handlers[1]] {
            crate::runtime::quickjs::ffi_counters::free_value(cx, value);
        }
        if qjs::JS_IsException(call) {
            load_error(cx, obj, run)
        } else {
            crate::runtime::quickjs::ffi_counters::free_value(cx, call);
            UNDEFINED
        }
    }
}

#[expect(
    unsafe_code,
    reason = "the context has a pending exception from the load or its thenable"
)]
fn load_error(cx: *mut JsContext, obj: JsValue, run: Run) -> JsValue {
    // SAFETY: the context has a pending exception from the load or its thenable.
    unsafe {
        let error = qjs::JS_GetException(cx);
        if qjs::JS_IsUncatchableError(error) || reactive::should_abort(cx) {
            return qjs::JS_Throw(cx, error);
        }
        settle(cx, obj, run, Err(error))
    }
}

/// The handlers of a load's promise: magic 0 fulfilled, 1 rejected; data:
/// the resource and the run.
///
/// # Safety
///
/// QuickJS supplies the live context, arguments, and two bound values from `follow`.
#[expect(
    unsafe_code,
    reason = "QuickJS FFI operates on values owned by the live context"
)]
unsafe extern "C" fn settled(
    cx: *mut JsContext,
    _this: JsValue,
    argc: c_int,
    argv: *mut JsValue,
    magic: c_int,
    bound: *mut JsValue,
) -> JsValue {
    // SAFETY: two data values (`follow`); the argument is dup'd.
    let (obj, bits, value) = unsafe {
        (
            *bound,
            *bound.add(1),
            crate::runtime::quickjs::ffi_counters::dup_value(cx, reactive::arg(argc, argv, 0)),
        )
    };
    let mut n = 0;
    // SAFETY: bits is the bigint created by follow.
    if unsafe { qjs::JS_ToBigUint64(cx, &mut n, bits) } < 0 {
        // SAFETY: value is the owned copy of the handler's argument.
        unsafe { crate::runtime::quickjs::ffi_counters::free_value(cx, value) };
        return qjs::JS_EXCEPTION;
    }
    let run = Run::from_bits(n);
    let result = settle(
        cx,
        obj,
        run,
        if magic == 0 { Ok(value) } else { Err(value) },
    );
    reactive::finish_value(cx, result)
}

/// Ends `run` with `outcome` (owned): its value or its error, when it still
/// counts.
#[expect(unsafe_code, reason = "owned")]
fn settle(
    cx: *mut JsContext,
    obj: JsValue,
    run: Run,
    outcome: Result<JsValue, JsValue>,
) -> JsValue {
    let ended = with_data(cx, obj, |d| {
        let state = match outcome {
            Ok(_) => d.runs.resolve(run),
            Err(_) => d.runs.reject(run),
        }?;
        // A load that ended is not aborted later.
        Some((state, std::mem::replace(&mut d.abort, UNDEFINED)))
    });
    let Some((state, signal)) = ended.flatten() else {
        // SAFETY: owned.
        unsafe {
            crate::runtime::quickjs::ffi_counters::free_value(cx, outcome.unwrap_or_else(|e| e))
        };
        return UNDEFINED;
    };
    // SAFETY: the data's signal, now ours.
    unsafe { crate::runtime::quickjs::ffi_counters::free_value(cx, signal) };
    let name = match state_name(cx, state) {
        Ok(name) => name,
        Err(exception) => {
            // SAFETY: the value or error is owned by this settlement.
            unsafe {
                crate::runtime::quickjs::ffi_counters::free_value(cx, outcome.unwrap_or_else(|e| e))
            };
            return exception;
        }
    };
    match outcome {
        Ok(value) => {
            write(cx, obj, |d| d.value, value);
            write(cx, obj, |d| d.error, UNDEFINED);
        }
        Err(error) => write(cx, obj, |d| d.error, error),
    }
    write(cx, obj, |d| d.state, name);
    UNDEFINED
}

/// Writes `value` (owned) to the signal `pick` chooses of `obj`.
#[expect(unsafe_code, reason = "the dup signal_of made")]
fn write(cx: *mut JsContext, obj: JsValue, pick: fn(&Data) -> JsValue, value: JsValue) {
    match signal_of(cx, obj, pick) {
        Some(signal) => {
            reactive::set_signal(cx, signal, value);
            // SAFETY: the dup `signal_of` made.
            unsafe { crate::runtime::quickjs::ffi_counters::free_value(cx, signal) };
        }
        // SAFETY: owned.
        None => unsafe { crate::runtime::quickjs::ffi_counters::free_value(cx, value) },
    }
}

#[expect(unsafe_code, reason = "owned")]
fn free_opt(cx: *mut JsContext, v: Option<JsValue>) {
    if let Some(v) = v {
        // SAFETY: owned.
        unsafe { crate::runtime::quickjs::ffi_counters::free_value(cx, v) };
    }
}

/// The cleanup of a load: it no longer counts, and its signal aborts.
///
/// # Safety
///
/// QuickJS supplies the live context, arguments, and the bound resource.
#[expect(
    unsafe_code,
    reason = "QuickJS FFI operates on values owned by the live context"
)]
unsafe extern "C" fn stop(
    cx: *mut JsContext,
    _this: JsValue,
    _argc: c_int,
    _argv: *mut JsValue,
    _magic: c_int,
    bound: *mut JsValue,
) -> JsValue {
    // SAFETY: one data value (`load`).
    let obj = unsafe { *bound };
    let Some(signal) = with_data(cx, obj, |d| {
        d.runs.cancel();
        std::mem::replace(&mut d.abort, UNDEFINED)
    }) else {
        return UNDEFINED;
    };
    // SAFETY: the signal was the data's; aborting runs its listeners.
    unsafe {
        if !qjs::JS_IsUndefined(signal) {
            if abort_signal(cx, signal).is_err() {
                let exc = qjs::JS_GetException(cx);
                if qjs::JS_IsUncatchableError(exc) || reactive::should_abort(cx) {
                    let _ = qjs::JS_Throw(cx, exc);
                    reactive::route_current_exception(cx);
                } else {
                    crate::runtime::quickjs::ffi_counters::free_value(cx, exc);
                }
            }
            crate::runtime::quickjs::ffi_counters::free_value(cx, signal);
        }
    }
    UNDEFINED
}

/// `user.refetch()`: loads again from the same source.
///
/// # Safety
///
/// QuickJS supplies the live context, arguments, and the bound resource.
#[expect(
    unsafe_code,
    reason = "QuickJS FFI operates on values owned by the live context"
)]
unsafe extern "C" fn refetch(
    cx: *mut JsContext,
    _this: JsValue,
    _argc: c_int,
    _argv: *mut JsValue,
    _magic: c_int,
    bound: *mut JsValue,
) -> JsValue {
    // SAFETY: one data value (`resource`).
    let obj = unsafe { *bound };
    let Some(trigger) = with_data(cx, obj, |d| {
        d.refetching = true;
        // SAFETY: a live signal; a dup does not re-enter the graph.
        unsafe { crate::runtime::quickjs::ffi_counters::dup_value(cx, d.trigger) }
    }) else {
        return UNDEFINED;
    };
    let n = reactive::peek_number(cx, trigger).unwrap_or(0.0);
    reactive::set_signal(cx, trigger, qjs::JS_NewFloat64(n + 1.0));
    // SAFETY: the dup `signal_of` made.
    unsafe { crate::runtime::quickjs::ffi_counters::free_value(cx, trigger) };
    reactive::finish_value(cx, UNDEFINED)
}

/// `user.mutate(value)`: sets the value here, clearing the error.
///
/// # Safety
///
/// QuickJS supplies the live context, arguments, and the bound resource.
#[expect(
    unsafe_code,
    reason = "QuickJS FFI operates on values owned by the live context"
)]
unsafe extern "C" fn mutate(
    cx: *mut JsContext,
    _this: JsValue,
    argc: c_int,
    argv: *mut JsValue,
    _magic: c_int,
    bound: *mut JsValue,
) -> JsValue {
    // SAFETY: one data value (`resource`); the argument is dup'd.
    let (obj, value) = unsafe { (*bound, reactive::arg(argc, argv, 0)) };
    let Some(state) = with_data(cx, obj, |d| d.runs.mutate()) else {
        return UNDEFINED;
    };
    let name = match state_name(cx, state) {
        Ok(name) => name,
        Err(exception) => return exception,
    };
    // SAFETY: The write takes ownership of a copy of the argument.
    write(cx, obj, |d| d.value, unsafe {
        crate::runtime::quickjs::ffi_counters::dup_value(cx, value)
    });
    write(cx, obj, |d| d.error, UNDEFINED);
    write(cx, obj, |d| d.state, name);
    // SAFETY: The return transfers a copy of the argument to QuickJS.
    reactive::finish_value(cx, unsafe {
        crate::runtime::quickjs::ffi_counters::dup_value(cx, value)
    })
}

#[expect(
    unsafe_code,
    reason = "the enclosing native call has the runtime locked"
)]
fn new_abort_signal(cx: *mut JsContext) -> rquickjs::Result<JsValue> {
    let pointer = ptr::NonNull::new(cx).ok_or(rquickjs::Error::Unknown)?;
    // SAFETY: the enclosing native call has the runtime locked.
    let ctx = unsafe { Ctx::from_raw(pointer) };
    let signal = events::new_signal(&ctx)?;
    // SAFETY: hand an owned reference back to the native resource.
    Ok(unsafe { crate::runtime::quickjs::ffi_counters::dup_value(cx, signal.as_raw()) })
}

#[expect(
    unsafe_code,
    reason = "the native cleanup call has the runtime locked and signal is live"
)]
fn abort_signal(cx: *mut JsContext, signal: JsValue) -> rquickjs::Result<()> {
    let pointer = ptr::NonNull::new(cx).ok_or(rquickjs::Error::Unknown)?;
    // SAFETY: the native cleanup call has the runtime locked and signal is live.
    let signal = unsafe {
        Value::from_raw(
            Ctx::from_raw(pointer),
            crate::runtime::quickjs::ffi_counters::dup_value(cx, signal),
        )
    };
    events::abort_signal(&Object::from_value(signal)?, None)
}
