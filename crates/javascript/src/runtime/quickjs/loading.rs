//! Native `<Loading fallback={...}>{children}</Loading>` async boundary.
//!
//! Keeps `children` alive under a dedicated child owner so suspended async
//! computations continue running while `fallback` is displayed, switching
//! atomically back to `children` once all suspended descendants settle.

use std::{cell::RefCell, ffi::c_int, ptr, rc::Rc};

use rquickjs::qjs;
use rustc_hash::FxHashSet;

use super::reactive::{
    self, finish, graph, memo_pinned, new_signal, provide, read_children, set_signal,
};

type JsValue = qjs::JSValue;
type JsContext = qjs::JSContext;

const UNDEFINED: JsValue = qjs::JS_UNDEFINED;

struct LoadingState {
    suspended: FxHashSet<(u32, u32)>,
    is_loading_sig: JsValue,
    children_sig: JsValue,
}

/// Registers the internal `LoadingState` native class on `raw`'s runtime.
#[expect(unsafe_code, reason = "registering a class on the context's runtime")]
pub(super) fn register(raw: *mut JsContext) -> rquickjs::Result<qjs::JSClassID> {
    // SAFETY: registering a class on the context's runtime.
    unsafe {
        let rt = qjs::JS_GetRuntime(raw);
        let mut id: qjs::JSClassID = 0;
        qjs::JS_NewClassID(rt, &mut id);
        let def = qjs::JSClassDef {
            class_name: c"LoadingState".as_ptr(),
            finalizer: Some(finalize),
            gc_mark: Some(mark),
            call: None,
            exotic: ptr::null_mut(),
        };
        if qjs::JS_NewClass(rt, id, &def) < 0 {
            return Err(rquickjs::Error::Allocation);
        }
        Ok(id)
    }
}

/// Updates the nearest `<Loading>` boundary's suspended set for computation `(id, generation)`.
#[expect(
    unsafe_code,
    reason = "reads LoadingState from a live context value without holding a graph borrow during write"
)]
pub(super) fn notify_suspend(cx: *mut JsContext, id: u32, generation: u32, suspended: bool) {
    let Some(handle) = reactive::loading_boundary_of(cx, id, generation) else {
        return;
    };
    let class = reactive::loading_class(cx);
    // SAFETY: `handle` is an owned `LoadingState` object returned by `loading_boundary_of`.
    let next_loading = unsafe {
        let ptr = qjs::JS_GetOpaque(handle, class).cast::<RefCell<LoadingState>>();
        let next = if ptr.is_null() {
            None
        } else {
            let mut state = (*ptr).borrow_mut();
            let before = !state.suspended.is_empty();
            if suspended {
                state.suspended.insert((id, generation));
            } else {
                state.suspended.remove(&(id, generation));
            }
            let after = !state.suspended.is_empty();
            (before != after).then(|| {
                (
                    crate::runtime::quickjs::ffi_counters::dup_value(cx, state.is_loading_sig),
                    after,
                )
            })
        };
        crate::runtime::quickjs::ffi_counters::free_value(cx, handle);
        next
    };
    if let Some((sig, is_loading)) = next_loading {
        set_signal(
            cx,
            sig,
            if is_loading {
                qjs::JS_TRUE
            } else {
                qjs::JS_FALSE
            },
        );
        // SAFETY: `sig` is the duplicate acquired above on `cx`.
        unsafe { crate::runtime::quickjs::ffi_counters::free_value(cx, sig) };
    }
}

/// `<Loading fallback={...}>{children}</Loading>` native component.
///
/// # Safety
///
/// QuickJS supplies the live context and its borrowed callback arguments.
#[expect(
    unsafe_code,
    reason = "QuickJS FFI operates on values owned by the live context"
)]
pub(super) unsafe extern "C" fn loading_boundary(
    cx: *mut JsContext,
    _this: JsValue,
    argc: c_int,
    argv: *mut JsValue,
) -> JsValue {
    let props = reactive::arg(argc, argv, 0);
    let is_loading_sig = new_signal(cx, qjs::JS_FALSE);
    // SAFETY: `cx` is live and all objects/functions are constructed and owned on `cx`.
    unsafe {
        if qjs::JS_IsException(is_loading_sig) {
            return is_loading_sig;
        }
        let children_sig = new_signal(cx, UNDEFINED);
        if qjs::JS_IsException(children_sig) {
            crate::runtime::quickjs::ffi_counters::free_value(cx, is_loading_sig);
            return children_sig;
        }
        let state = Rc::new(RefCell::new(LoadingState {
            suspended: FxHashSet::default(),
            is_loading_sig,
            children_sig,
        }));
        let class = reactive::loading_class(cx);
        let handle = qjs::JS_NewObjectClass(cx, class);
        if qjs::JS_IsException(handle) {
            crate::runtime::quickjs::ffi_counters::free_value(cx, is_loading_sig);
            crate::runtime::quickjs::ffi_counters::free_value(cx, children_sig);
            return handle;
        }
        let raw_ptr = Rc::into_raw(state).cast_mut().cast();
        if qjs::JS_SetOpaque(handle, raw_ptr) != 0 {
            let _ = Rc::from_raw(raw_ptr.cast::<RefCell<LoadingState>>());
            crate::runtime::quickjs::ffi_counters::free_value(cx, handle);
            crate::runtime::quickjs::ffi_counters::free_value(cx, is_loading_sig);
            crate::runtime::quickjs::ffi_counters::free_value(cx, children_sig);
            return qjs::JS_ThrowInternalError(cx, c"Loading boundary init failed".as_ptr());
        }

        let mut child_data = [handle, children_sig, props];
        let mount_children = qjs::JS_NewCFunctionData(
            cx,
            Some(loading_children_effect),
            0,
            0,
            3,
            child_data.as_mut_ptr(),
        );
        if qjs::JS_IsException(mount_children) {
            crate::runtime::quickjs::ffi_counters::free_value(cx, handle);
            return mount_children;
        }

        let mut scope_data = [handle, mount_children];
        let scope_fn = qjs::JS_NewCFunctionData(
            cx,
            Some(loading_provide_scope),
            0,
            0,
            2,
            scope_data.as_mut_ptr(),
        );
        crate::runtime::quickjs::ffi_counters::free_value(cx, mount_children);
        if qjs::JS_IsException(scope_fn) {
            crate::runtime::quickjs::ffi_counters::free_value(cx, handle);
            return scope_fn;
        }
        let scope_val = reactive::render_effect(cx, scope_fn);
        crate::runtime::quickjs::ffi_counters::free_value(cx, scope_val);

        let mut out_data = [handle, is_loading_sig, children_sig, props];
        let out_fn =
            qjs::JS_NewCFunctionData(cx, Some(loading_output), 0, 0, 4, out_data.as_mut_ptr());
        crate::runtime::quickjs::ffi_counters::free_value(cx, handle);
        if qjs::JS_IsException(out_fn) {
            return out_fn;
        }
        let view = memo_pinned(cx, out_fn);
        finish(cx, view)
    }
}

#[expect(
    unsafe_code,
    reason = "provides loading_key on the scope owner and starts the children effect"
)]
unsafe extern "C" fn loading_provide_scope(
    cx: *mut JsContext,
    _this: JsValue,
    _argc: c_int,
    _argv: *mut JsValue,
    _magic: c_int,
    data: *mut JsValue,
) -> JsValue {
    // SAFETY: two bound values: `handle` and `mount_children`.
    unsafe {
        let (handle, mount_children) = (*data, *data.add(1));
        let key = graph(cx).data.loading_key;
        provide(cx, key, handle);
        let _ = reactive::run_render_effect(
            cx,
            crate::runtime::quickjs::ffi_counters::dup_value(cx, mount_children),
        );
        UNDEFINED
    }
}

#[expect(
    unsafe_code,
    reason = "evaluates props.children under the Loading boundary and publishes to children_sig"
)]
unsafe extern "C" fn loading_children_effect(
    cx: *mut JsContext,
    _this: JsValue,
    _argc: c_int,
    _argv: *mut JsValue,
    _magic: c_int,
    data: *mut JsValue,
) -> JsValue {
    // SAFETY: three bound values: `handle`, `children_sig`, `props`.
    unsafe {
        let (_handle, children_sig, props) = (*data, *data.add(1), *data.add(2));
        let result = read_children(cx, props);
        if qjs::JS_IsException(result) {
            return result;
        }
        set_signal(cx, children_sig, result);
        UNDEFINED
    }
}

#[expect(
    unsafe_code,
    reason = "switches between fallback and children_sig based on is_loading_sig"
)]
unsafe extern "C" fn loading_output(
    cx: *mut JsContext,
    _this: JsValue,
    _argc: c_int,
    _argv: *mut JsValue,
    _magic: c_int,
    data: *mut JsValue,
) -> JsValue {
    // SAFETY: four bound values: `handle`, `is_loading_sig`, `children_sig`, `props`.
    unsafe {
        let (_handle, is_loading_sig, children_sig, props) =
            (*data, *data.add(1), *data.add(2), *data.add(3));
        let loading = qjs::JS_Call(cx, is_loading_sig, UNDEFINED, 0, ptr::null_mut());
        if qjs::JS_IsException(loading) {
            return loading;
        }
        let show_fallback = qjs::JS_ToBool(cx, loading) == 1;
        crate::runtime::quickjs::ffi_counters::free_value(cx, loading);
        if show_fallback {
            let fallback = qjs::JS_GetPropertyStr(cx, props, c"fallback".as_ptr());
            if qjs::JS_IsException(fallback) {
                return fallback;
            }
            if qjs::JS_IsFunction(cx, fallback) {
                let res = qjs::JS_Call(cx, fallback, UNDEFINED, 0, ptr::null_mut());
                crate::runtime::quickjs::ffi_counters::free_value(cx, fallback);
                return res;
            }
            fallback
        } else {
            qjs::JS_Call(cx, children_sig, UNDEFINED, 0, ptr::null_mut())
        }
    }
}

#[expect(unsafe_code, reason = "QuickJS GC mark for LoadingState")]
unsafe extern "C" fn mark(rt: *mut qjs::JSRuntime, obj: JsValue, mark_fn: qjs::JS_MarkFunc) {
    // SAFETY: `obj` is a live `LoadingState` instance on `rt`.
    unsafe {
        let ptr = qjs::JS_GetOpaque(obj, qjs::JS_GetClassID(obj)).cast::<RefCell<LoadingState>>();
        if ptr.is_null() {
            return;
        }
        let Ok(state) = (*ptr).try_borrow() else {
            std::process::abort();
        };
        qjs::JS_MarkValue(rt, state.is_loading_sig, mark_fn);
        qjs::JS_MarkValue(rt, state.children_sig, mark_fn);
    }
}

#[expect(unsafe_code, reason = "QuickJS finalizer for LoadingState")]
unsafe extern "C" fn finalize(rt: *mut qjs::JSRuntime, obj: JsValue) {
    // SAFETY: `obj` owns one strong `Rc` pointer to `LoadingState` on `rt`.
    unsafe {
        let class_id = qjs::JS_GetClassID(obj);
        let ptr = qjs::JS_GetOpaque(obj, class_id).cast::<RefCell<LoadingState>>();
        if ptr.is_null() {
            return;
        }
        qjs::JS_SetOpaque(obj, ptr::null_mut());
        let rc = Rc::from_raw(ptr);
        let (is_loading_sig, children_sig) = {
            let mut state = rc.borrow_mut();
            state.suspended.clear();
            (
                std::mem::replace(&mut state.is_loading_sig, UNDEFINED),
                std::mem::replace(&mut state.children_sig, UNDEFINED),
            )
        };
        crate::runtime::quickjs::ffi_counters::free_value_rt(rt, is_loading_sig);
        crate::runtime::quickjs::ffi_counters::free_value_rt(rt, children_sig);
    }
}
