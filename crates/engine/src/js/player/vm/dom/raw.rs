//! Borrowed QuickJS frames and scoped ownership of C API results.

use std::ffi::{CStr, c_int};
use std::marker::PhantomData;
use std::ptr;

use javascript::runtime::extension::reactive::{RawRenderer, with_raw_renderer};
use rquickjs::{Ctx, Error, Result, Value, qjs};

use super::Host;

pub(in crate::js::player::vm) type DataCallback = unsafe extern "C" fn(
    *mut qjs::JSContext,
    qjs::JSValue,
    c_int,
    *mut qjs::JSValue,
    c_int,
    *mut qjs::JSValue,
) -> qjs::JSValue;

#[derive(Clone, Copy)]
pub(in crate::js::player::vm) struct Context<'frame> {
    pub(in crate::js::player::vm) cx: *mut qjs::JSContext,
    frame: PhantomData<&'frame mut ()>,
}

pub(in crate::js::player::vm) struct Frame<'frame> {
    pub(in crate::js::player::vm) context: Context<'frame>,
    pub(in crate::js::player::vm) renderer: RawRenderer<'frame>,
    pub(in crate::js::player::vm) host: &'frame Host,
    args: &'frame [qjs::JSValue],
}

impl Frame<'_> {
    pub(super) fn args(&self) -> &[qjs::JSValue] {
        self.args
    }

    pub(in crate::js::player::vm) fn arg(&self, index: usize) -> qjs::JSValue {
        self.args.get(index).copied().unwrap_or(qjs::JS_UNDEFINED)
    }
}

#[expect(
    unsafe_code,
    reason = "enters from the live QuickJS callback and borrows its arguments"
)]
pub(in crate::js::player::vm) unsafe fn enter(
    cx: *mut qjs::JSContext,
    argc: c_int,
    argv: *mut qjs::JSValue,
    run: impl for<'frame> FnOnce(Frame<'frame>) -> Result<qjs::JSValue>,
) -> qjs::JSValue {
    // SAFETY: forwards the live callback context and argument array.
    unsafe { enter_callback(cx, argc, argv, true, run) }
}

#[expect(unsafe_code, reason = "forwards a live QuickJS query callback frame")]
pub(in crate::js::player::vm) unsafe fn enter_query(
    cx: *mut qjs::JSContext,
    argc: c_int,
    argv: *mut qjs::JSValue,
    run: impl for<'frame> FnOnce(Frame<'frame>) -> Result<qjs::JSValue>,
) -> qjs::JSValue {
    // SAFETY: forwards the live callback context and argument array.
    unsafe { enter_callback(cx, argc, argv, false, run) }
}

#[expect(
    unsafe_code,
    reason = "enters from the live QuickJS callback and borrows its arguments"
)]
unsafe fn enter_callback(
    cx: *mut qjs::JSContext,
    argc: c_int,
    argv: *mut qjs::JSValue,
    check_side_effect: bool,
    run: impl for<'frame> FnOnce(Frame<'frame>) -> Result<qjs::JSValue>,
) -> qjs::JSValue {
    // SAFETY: the caller is a C entrypoint on a live and locked context. A nonempty
    // argument array belongs to the current QuickJS stack and outlives the call.
    unsafe {
        with_raw_renderer(cx, |renderer| {
            let context = Context {
                cx,
                frame: PhantomData,
            };
            let Some(host) = renderer.host_slot::<Host>().as_ref() else {
                return context.throw_type(c"session is closed");
            };
            let args = if argc > 0 {
                std::slice::from_raw_parts(argv, argc as usize)
            } else {
                &[]
            };
            host.runtime.extension().with_current_raw(cx, || {
                if host.check_exhausted().is_err() {
                    return context.out_of_memory();
                }
                let frame = Frame {
                    context,
                    renderer,
                    host,
                    args,
                };
                let result = if check_side_effect && frame.renderer.is_painting() {
                    context
                        .local(|ctx| super::canvas::check_side_effect(host, ctx))
                        .and_then(|()| run(frame))
                } else {
                    run(frame)
                };
                if host.check_exhausted().is_err() {
                    if let Ok(value) = result {
                        qjs::JS_FreeValue(cx, value);
                    }
                    return context.out_of_memory();
                }
                match result {
                    Ok(value) => value,
                    Err(error) => {
                        if !qjs::JS_HasException(cx) {
                            let message = error.to_string();
                            qjs::JS_ThrowTypeError(
                                cx,
                                c"%.*s".as_ptr(),
                                c_int::try_from(message.len()).unwrap_or(c_int::MAX),
                                message.as_ptr().cast::<std::ffi::c_char>(),
                            );
                        }
                        qjs::JS_EXCEPTION
                    }
                }
            })
        })
        .unwrap_or(qjs::JS_EXCEPTION)
    }
}

impl<'frame> Context<'frame> {
    pub(in crate::js::player::vm) fn from_ctx(ctx: &'frame Ctx<'_>) -> Self {
        Self {
            cx: ctx.as_raw().as_ptr(),
            frame: PhantomData,
        }
    }

    #[expect(
        unsafe_code,
        reason = "only adapters request a wrapper on this live locked context"
    )]
    pub(in crate::js::player::vm) fn local<T>(
        self,
        run: impl for<'js> FnOnce(&Ctx<'js>) -> T,
    ) -> T {
        // SAFETY: only adapters request a wrapper on this live locked context.
        let ctx =
            unsafe { Ctx::from_raw(ptr::NonNull::new(self.cx).unwrap_or_else(|| unreachable!())) };
        run(&ctx)
    }

    #[expect(unsafe_code, reason = "callers pass a result returned by this context")]
    pub(in crate::js::player::vm) fn owned(self, value: qjs::JSValue) -> Result<Owned<'frame>> {
        // SAFETY: callers pass a result returned by this context.
        if unsafe { qjs::JS_IsException(value) } {
            Err(Error::Exception)
        } else {
            Ok(Owned {
                context: self,
                value,
            })
        }
    }

    #[expect(unsafe_code, reason = "value is live in this frame")]
    pub(in crate::js::player::vm) fn dup(self, value: qjs::JSValue) -> qjs::JSValue {
        // SAFETY: value is live in this frame.
        unsafe { qjs::JS_DupValue(self.cx, value) }
    }

    #[expect(
        unsafe_code,
        reason = "the value is borrowed on ctx and the wrapper owns the duplicate"
    )]
    pub(in crate::js::player::vm) fn wrap<'js>(
        self,
        ctx: &Ctx<'js>,
        value: qjs::JSValue,
    ) -> Value<'js> {
        debug_assert_eq!(self.cx, ctx.as_raw().as_ptr());
        // SAFETY: the value is borrowed on ctx and the wrapper owns the duplicate.
        unsafe { Value::from_raw(ctx.clone(), self.dup(value)) }
    }

    #[expect(
        unsafe_code,
        reason = "all inputs live in this frame. JS_Call borrows them and returns an owned result"
    )]
    pub(in crate::js::player::vm) fn call(
        self,
        function: qjs::JSValue,
        receiver: qjs::JSValue,
        args: &mut [qjs::JSValue],
    ) -> Result<Owned<'frame>> {
        let argc = c_int::try_from(args.len()).map_err(|_| Error::Allocation)?;
        // SAFETY: all inputs live in this frame. JS_Call borrows them and returns an owned result.
        self.owned(unsafe { qjs::JS_Call(self.cx, function, receiver, argc, args.as_mut_ptr()) })
    }

    #[expect(
        unsafe_code,
        reason = "value belongs to this context and remains rooted during the test"
    )]
    pub(in crate::js::player::vm) fn is_function(self, value: qjs::JSValue) -> bool {
        // SAFETY: value belongs to this context and remains rooted during the test.
        unsafe { qjs::JS_IsFunction(self.cx, value) }
    }

    #[expect(
        unsafe_code,
        reason = "the context is live and this call returns an owned value"
    )]
    pub(super) fn global(self) -> Result<Owned<'frame>> {
        // SAFETY: the context is live and this call returns an owned value.
        self.owned(unsafe { qjs::JS_GetGlobalObject(self.cx) })
    }

    #[expect(
        unsafe_code,
        reason = "QuickJS duplicates every live capture before returning"
    )]
    pub(in crate::js::player::vm) fn function(
        self,
        callback: DataCallback,
        magic: c_int,
        data: &mut [qjs::JSValue],
    ) -> Result<Owned<'frame>> {
        let len = c_int::try_from(data.len()).map_err(|_| Error::Allocation)?;
        // SAFETY: QuickJS duplicates every live capture before returning.
        self.owned(unsafe {
            qjs::JS_NewCFunctionData(self.cx, Some(callback), 0, magic, len, data.as_mut_ptr())
        })
    }

    #[expect(
        unsafe_code,
        reason = "QuickJS copies the borrowed UTF-8 buffer into a new string"
    )]
    pub(super) fn string(self, text: &str) -> Result<Owned<'frame>> {
        // SAFETY: QuickJS copies the borrowed UTF-8 buffer into a new string.
        self.owned(unsafe {
            qjs::JS_NewStringLen(self.cx, text.as_ptr().cast(), text.len() as qjs::size_t)
        })
    }

    #[expect(unsafe_code, reason = "the live context owns the fresh array")]
    pub(super) fn array(self) -> Result<Owned<'frame>> {
        // SAFETY: the live context owns the fresh array.
        self.owned(unsafe { qjs::JS_NewArray(self.cx) })
    }

    #[expect(
        unsafe_code,
        reason = "the array is live, and the property definition consumes a duplicate"
    )]
    pub(super) fn define_index(
        self,
        object: qjs::JSValue,
        index: u32,
        value: qjs::JSValue,
    ) -> Result<()> {
        // SAFETY: the array is live, and the property definition consumes a duplicate.
        let result = unsafe {
            qjs::JS_DefinePropertyValueUint32(
                self.cx,
                object,
                index,
                self.dup(value),
                qjs::JS_PROP_C_W_E as i32,
            )
        };
        if result < 0 {
            Err(Error::Exception)
        } else {
            Ok(())
        }
    }

    #[expect(
        clippy::cast_possible_truncation,
        reason = "bounded numbers follow the renderer array length conversion"
    )]
    #[expect(
        unsafe_code,
        reason = "the result is rooted and belongs to this context"
    )]
    pub(in crate::js::player::vm) fn array_length(
        self,
        object: qjs::JSValue,
        length_atom: qjs::JSAtom,
        limit: usize,
        message: &CStr,
    ) -> Result<u32> {
        let length = self.get(object, length_atom)?;
        // SAFETY: the result is rooted and belongs to this context.
        if !unsafe { qjs::JS_IsNumber(length.raw()) } {
            self.throw_type(c"expected a numeric array length");
            return Err(Error::Exception);
        }
        let length = self.number(length.raw())?;
        if !length.is_finite()
            || length < 0.0
            || length > limit as f64
            || length > f64::from(u32::MAX)
        {
            // SAFETY: a live context and a static C format with a terminated error string.
            unsafe { qjs::JS_ThrowRangeError(self.cx, c"%s".as_ptr(), message.as_ptr()) };
            return Err(Error::Exception);
        }
        Ok(length as u32)
    }

    #[expect(
        unsafe_code,
        reason = "the live context owns the fresh object with no inherited properties"
    )]
    pub(in crate::js::player::vm) fn null_object(self) -> Result<Owned<'frame>> {
        // SAFETY: the live context owns the fresh object with no inherited properties.
        self.owned(unsafe { qjs::JS_NewObjectProto(self.cx, qjs::JS_NULL) })
    }

    #[expect(
        unsafe_code,
        reason = "JS_DefinePropertyValue consumes the duplicate on either outcome"
    )]
    pub(in crate::js::player::vm) fn define(
        self,
        object: qjs::JSValue,
        atom: qjs::JSAtom,
        value: qjs::JSValue,
    ) -> Result<()> {
        // SAFETY: JS_DefinePropertyValue consumes the duplicate on either outcome.
        let result = unsafe {
            qjs::JS_DefinePropertyValue(
                self.cx,
                object,
                atom,
                self.dup(value),
                qjs::JS_PROP_C_W_E as i32,
            )
        };
        if result < 0 {
            Err(Error::Exception)
        } else {
            Ok(())
        }
    }

    #[expect(unsafe_code, reason = "the object and atom are live on this context")]
    pub(super) fn has(self, object: qjs::JSValue, atom: qjs::JSAtom) -> Result<bool> {
        // SAFETY: the object and atom are live on this context.
        let result = unsafe { qjs::JS_HasProperty(self.cx, object, atom) };
        if result < 0 {
            Err(Error::Exception)
        } else {
            Ok(result != 0)
        }
    }

    #[expect(unsafe_code, reason = "the object and atom are live on this context")]
    pub(super) fn delete(self, object: qjs::JSValue, atom: qjs::JSAtom) -> Result<()> {
        // SAFETY: the object and atom are live on this context.
        let result =
            unsafe { qjs::JS_DeleteProperty(self.cx, object, atom, qjs::JS_PROP_THROW as i32) };
        if result < 0 {
            Err(Error::Exception)
        } else {
            Ok(())
        }
    }

    #[expect(
        unsafe_code,
        reason = "both values are live in this frame on the same context"
    )]
    pub(super) fn equal(self, a: qjs::JSValue, b: qjs::JSValue) -> bool {
        // SAFETY: both values are live in this frame on the same context.
        unsafe { qjs::JS_IsStrictEqual(self.cx, a, b) }
    }

    #[expect(
        unsafe_code,
        reason = "value is live and the returned atom owns a new reference"
    )]
    pub(super) fn atom(self, value: qjs::JSValue) -> Result<OwnedAtom<'frame>> {
        // SAFETY: value is live and the returned atom owns a new reference.
        let atom = unsafe { qjs::JS_ValueToAtom(self.cx, value) };
        if atom == qjs::JS_ATOM_NULL {
            Err(Error::Exception)
        } else {
            Ok(OwnedAtom {
                context: self,
                atom,
            })
        }
    }

    #[expect(
        unsafe_code,
        reason = "this takes ownership of the pending exception on the live context"
    )]
    pub(super) fn exception(self) -> Option<Owned<'frame>> {
        // SAFETY: this takes ownership of the pending exception on the live context.
        unsafe {
            qjs::JS_HasException(self.cx)
                .then(|| self.owned(qjs::JS_GetException(self.cx)))
                .and_then(Result::ok)
        }
    }

    #[expect(
        unsafe_code,
        reason = "the exception owns a value in this context. JS_Throw consumes it"
    )]
    pub(super) fn restore_exception(self, exception: Owned<'frame>) {
        // SAFETY: the exception owns a value in this context. JS_Throw consumes it.
        unsafe { qjs::JS_Throw(self.cx, exception.take()) };
    }

    #[expect(
        unsafe_code,
        reason = "the object and property name are live for the call"
    )]
    pub(in crate::js::player::vm) fn get(
        self,
        object: qjs::JSValue,
        atom: qjs::JSAtom,
    ) -> Result<Owned<'frame>> {
        // SAFETY: the object and property name are live for the call.
        self.owned(unsafe { qjs::JS_GetProperty(self.cx, object, atom) })
    }

    #[expect(unsafe_code, reason = "the object is live for the call")]
    pub(in crate::js::player::vm) fn index(
        self,
        object: qjs::JSValue,
        index: u32,
    ) -> Result<Owned<'frame>> {
        // SAFETY: the object is live for the call.
        self.owned(unsafe { qjs::JS_GetPropertyUint32(self.cx, object, index) })
    }

    #[expect(
        unsafe_code,
        reason = "the object is live and QuickJS initializes the enumeration on success"
    )]
    pub(in crate::js::player::vm) fn properties(
        self,
        value: qjs::JSValue,
        flags: u32,
    ) -> Result<Properties<'frame>> {
        let mut table = ptr::null_mut();
        let mut len = 0;
        // SAFETY: the object is live and QuickJS initializes the enumeration on success.
        let status = unsafe {
            qjs::JS_GetOwnPropertyNames(self.cx, &mut table, &mut len, value, flags as i32)
        };
        if status < 0 {
            return Err(Error::Exception);
        }
        Ok(Properties {
            context: self,
            table,
            len,
        })
    }

    #[expect(
        unsafe_code,
        reason = "the enumeration/catalog owns the atom for this call"
    )]
    pub(in crate::js::player::vm) fn atom_string(self, atom: qjs::JSAtom) -> Result<Owned<'frame>> {
        // SAFETY: the enumeration/catalog owns the atom for this call.
        self.owned(unsafe { qjs::JS_AtomToString(self.cx, atom) })
    }

    #[expect(
        unsafe_code,
        reason = "the value is live and output points to a writable number"
    )]
    pub(in crate::js::player::vm) fn number(self, value: qjs::JSValue) -> Result<f64> {
        let mut output = 0.0;
        // SAFETY: the value is live and output points to a writable number.
        let status = unsafe { qjs::JS_ToFloat64(self.cx, &mut output, value) };
        if status < 0 {
            Err(Error::Exception)
        } else {
            Ok(output)
        }
    }

    #[expect(
        unsafe_code,
        reason = "value is live. QuickJS returns a buffer valid until JS_FreeCString"
    )]
    pub(in crate::js::player::vm) fn with_string<R>(
        self,
        value: qjs::JSValue,
        run: impl FnOnce(&str) -> R,
    ) -> Result<R> {
        let mut len = 0;
        // SAFETY: value is live. QuickJS returns a buffer valid until JS_FreeCString.
        let bytes = unsafe { qjs::JS_ToCStringLen2(self.cx, &mut len, value, false) };
        if bytes.is_null() {
            return Err(Error::Exception);
        }
        let text = CStringRef {
            context: self,
            bytes,
        };
        let len = usize::try_from(len).map_err(|_| Error::Allocation)?;
        // SAFETY: the guard retains the complete buffer, including any embedded NUL bytes.
        let data = unsafe { std::slice::from_raw_parts(text.bytes.cast::<u8>(), len) };
        std::str::from_utf8(data).map(run).map_err(|_| {
            self.throw_type(c"invalid UTF-8 string");
            Error::Exception
        })
    }

    #[expect(
        unsafe_code,
        reason = "the exhausted context is still live. Preserve its pending"
    )]
    fn out_of_memory(self) -> qjs::JSValue {
        // SAFETY: the exhausted context is still live. Preserve its pending
        // exception, and use the same uncatchable flag as the reactive runtime.
        unsafe {
            if !qjs::JS_HasException(self.cx) {
                qjs::JS_ThrowOutOfMemory(self.cx);
            }
            let error = qjs::JS_GetException(self.cx);
            qjs::JS_SetUncatchableError(self.cx, error);
            qjs::JS_Throw(self.cx, error)
        }
    }

    #[expect(
        unsafe_code,
        reason = "QuickJS reads at most message.len() bytes from the borrowed UTF-8 buffer"
    )]
    pub(in crate::js::player::vm) fn type_error(self, message: &str) -> Error {
        // SAFETY: QuickJS reads at most message.len() bytes from the borrowed UTF-8 buffer.
        unsafe {
            qjs::JS_ThrowTypeError(
                self.cx,
                c"%.*s".as_ptr(),
                c_int::try_from(message.len()).unwrap_or(c_int::MAX),
                message.as_ptr().cast::<std::ffi::c_char>(),
            )
        };
        Error::Exception
    }

    #[expect(
        unsafe_code,
        reason = "both C strings are terminated, and the context is live and locked"
    )]
    pub(in crate::js::player::vm) fn range_error(self, message: &CStr) -> Error {
        // SAFETY: both C strings are terminated, and the context is live and locked.
        unsafe { qjs::JS_ThrowRangeError(self.cx, c"%s".as_ptr(), message.as_ptr()) };
        Error::Exception
    }

    #[expect(unsafe_code, reason = "the value is live in the frame")]
    pub(in crate::js::player::vm) fn is_nullish(self, value: qjs::JSValue) -> bool {
        // SAFETY: the value is live in the frame.
        unsafe { qjs::JS_IsNull(value) || qjs::JS_IsUndefined(value) }
    }

    #[expect(
        unsafe_code,
        reason = "the caller holds a live value on this context for the tag test"
    )]
    pub(in crate::js::player::vm) fn optional_string(
        self,
        value: qjs::JSValue,
    ) -> Result<Option<String>> {
        if self.is_nullish(value) {
            return Ok(None);
        }
        // SAFETY: the caller holds a live value on this context for the tag test.
        if !unsafe { qjs::JS_IsString(value) } {
            return Err(self.type_error("expected a string"));
        }
        self.with_string(value, str::to_owned).map(Some)
    }

    #[expect(
        unsafe_code,
        reason = "the argument is borrowed from the current context"
    )]
    pub(in crate::js::player::vm) fn to_bool(self, value: qjs::JSValue) -> Result<bool> {
        // SAFETY: the argument is borrowed from the current context.
        let truth = unsafe { qjs::JS_ToBool(self.cx, value) };
        if truth < 0 {
            Err(Error::Exception)
        } else {
            Ok(truth != 0)
        }
    }

    #[expect(
        unsafe_code,
        reason = "the value is live and JS_ToString returns an owned string or exception"
    )]
    pub(super) fn to_string(self, value: qjs::JSValue) -> Result<Owned<'frame>> {
        // SAFETY: the value is live and JS_ToString returns an owned string or exception.
        self.owned(unsafe { qjs::JS_ToString(self.cx, value) })
    }

    #[expect(
        unsafe_code,
        reason = "the context is live and the format and message are NUL-terminated"
    )]
    pub(in crate::js::player::vm) fn throw_type(self, message: &CStr) -> qjs::JSValue {
        // SAFETY: the context is live and the format and message are NUL-terminated.
        unsafe { qjs::JS_ThrowTypeError(self.cx, c"%s".as_ptr(), message.as_ptr()) }
    }
}

pub(in crate::js::player::vm) struct Owned<'frame> {
    context: Context<'frame>,
    value: qjs::JSValue,
}

impl Owned<'_> {
    #[expect(
        unsafe_code,
        reason = "transfers an owned temporary into a traced class edge"
    )]
    pub(super) fn into_edge(self) -> Edge {
        // SAFETY: the frame still owns a live runtime and take transfers the reference.
        let runtime = unsafe { qjs::JS_GetRuntime(self.context.cx) };
        Edge {
            runtime,
            value: self.take(),
        }
    }

    pub(in crate::js::player::vm) fn raw(&self) -> qjs::JSValue {
        self.value
    }

    pub(in crate::js::player::vm) fn take(mut self) -> qjs::JSValue {
        std::mem::replace(&mut self.value, qjs::JS_UNDEFINED)
    }
}

impl Drop for Owned<'_> {
    #[expect(
        unsafe_code,
        reason = "releases the C API result before its context goes away"
    )]
    fn drop(&mut self) {
        // SAFETY: this guard owns one reference on the frame context.
        unsafe { qjs::JS_FreeValue(self.context.cx, self.value) };
    }
}

/// A reference owned by native class data, whose finalizer runs with the
/// runtime live even after the originating context has been released.
pub(super) struct Edge {
    runtime: *mut qjs::JSRuntime,
    value: qjs::JSValue,
}

impl Edge {
    #[expect(
        unsafe_code,
        reason = "value holds the context and the runtime lock for the duplicate"
    )]
    pub(super) fn new(value: &Value<'_>) -> Self {
        let context = value.ctx().as_raw().as_ptr();
        // SAFETY: value holds the context and the runtime lock for the duplicate.
        unsafe {
            Self {
                runtime: qjs::JS_GetRuntime(context),
                value: qjs::JS_DupValue(context, value.as_raw()),
            }
        }
    }

    #[expect(
        unsafe_code,
        reason = "the native owning object and this context belong to the same runtime"
    )]
    pub(super) fn value<'js>(&self, ctx: &Ctx<'js>) -> Value<'js> {
        // SAFETY: the native owning object and this context belong to the same runtime.
        debug_assert_eq!(self.runtime, unsafe {
            qjs::JS_GetRuntime(ctx.as_raw().as_ptr())
        });
        Context::from_ctx(ctx).wrap(ctx, self.value)
    }

    pub(super) fn raw(&self) -> qjs::JSValue {
        self.value
    }

    #[expect(
        unsafe_code,
        reason = "the class mark callback runs with the owning runtime and edge live"
    )]
    pub(super) fn mark(&self, mark: qjs::JS_MarkFunc) {
        // SAFETY: the class mark callback runs with the owning runtime and edge live.
        unsafe { qjs::JS_MarkValue(self.runtime, self.value, mark) };
    }
}

impl Clone for Edge {
    #[expect(
        unsafe_code,
        reason = "retains a class edge without needing its context"
    )]
    fn clone(&self) -> Self {
        // SAFETY: the original edge is live on this runtime.
        let value = unsafe { qjs::JS_DupValueRT(self.runtime, self.value) };
        Self {
            runtime: self.runtime,
            value,
        }
    }
}

impl Drop for Edge {
    #[expect(
        unsafe_code,
        reason = "releases a class edge even during runtime finalization"
    )]
    fn drop(&mut self) {
        // SAFETY: the class finalizer or its caller is on this locked, live runtime.
        unsafe { qjs::JS_FreeValueRT(self.runtime, self.value) };
    }
}

pub(super) struct OwnedAtom<'frame> {
    context: Context<'frame>,
    atom: qjs::JSAtom,
}

impl OwnedAtom<'_> {
    pub(super) fn raw(&self) -> qjs::JSAtom {
        self.atom
    }

    #[expect(
        unsafe_code,
        reason = "transfers a rooted atom to its runtime-local owning class"
    )]
    pub(super) fn into_edge(self) -> AtomEdge {
        // SAFETY: this frame is locked and the atom owns a live reference.
        let runtime = unsafe { qjs::JS_GetRuntime(self.context.cx) };
        AtomEdge {
            runtime,
            atom: self.take(),
        }
    }

    pub(super) fn take(mut self) -> qjs::JSAtom {
        std::mem::replace(&mut self.atom, qjs::JS_ATOM_NULL)
    }
}

impl Drop for OwnedAtom<'_> {
    #[expect(unsafe_code, reason = "releases the atom while its context is live")]
    fn drop(&mut self) {
        if self.atom != qjs::JS_ATOM_NULL {
            // SAFETY: this guard owns one atom reference on the frame context.
            unsafe { qjs::JS_FreeAtom(self.context.cx, self.atom) };
        }
    }
}

pub(super) struct AtomEdge {
    runtime: *mut qjs::JSRuntime,
    atom: qjs::JSAtom,
}

impl AtomEdge {
    pub(super) fn raw(&self) -> qjs::JSAtom {
        self.atom
    }
}

impl Drop for AtomEdge {
    #[expect(
        unsafe_code,
        reason = "releases a class atom during runtime finalization"
    )]
    fn drop(&mut self) {
        // SAFETY: the class edge and its owning atom are live on this runtime.
        unsafe { qjs::JS_FreeAtomRT(self.runtime, self.atom) };
    }
}

struct CStringRef<'frame> {
    context: Context<'frame>,
    bytes: *const std::ffi::c_char,
}

impl Drop for CStringRef<'_> {
    #[expect(unsafe_code, reason = "releases the QuickJS string buffer")]
    fn drop(&mut self) {
        // SAFETY: these bytes came from JS_ToCStringLen2 on the same live context.
        unsafe { qjs::JS_FreeCString(self.context.cx, self.bytes) };
    }
}

pub(in crate::js::player::vm) struct Properties<'frame> {
    context: Context<'frame>,
    table: *mut qjs::JSPropertyEnum,
    len: u32,
}

impl Properties<'_> {
    #[expect(unsafe_code, reason = "borrows atoms from the live enumeration")]
    pub(in crate::js::player::vm) fn atoms(&self) -> impl Iterator<Item = qjs::JSAtom> + '_ {
        (0..self.len).map(|index| {
            // SAFETY: each index is bounded by the initialized property table.
            unsafe { (*self.table.add(index as usize)).atom }
        })
    }
}

impl Drop for Properties<'_> {
    #[expect(unsafe_code, reason = "releases the property table and all its atoms")]
    fn drop(&mut self) {
        // SAFETY: the table is owned by this guard and was allocated by this context.
        unsafe { qjs::JS_FreePropertyEnum(self.context.cx, self.table, self.len) };
    }
}
