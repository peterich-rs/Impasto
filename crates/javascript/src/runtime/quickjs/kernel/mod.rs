//! Safe QuickJS kernel: quarantines raw QuickJS pointers, GC-opaque state,
//! revocable handles, managed classes, module loading, and active memory stats.

mod class;
mod handles;
mod modules;

pub use class::{
    ClassBuilder, ClassToken, EdgeMut, EdgeSlot, EdgeView, InstanceHandle, WeakInstance,
};
pub use handles::{AtomId, AtomKey, BorrowedAtom, GcAtom, GcRoot};
pub(crate) use modules::NativeModuleEntry;
pub use modules::{LoadedModule, NativeExports, SafeLoader, SafeResolver, install_loader};

pub(crate) use handles::HandleRegistry;

use std::any::Any;
use std::ffi::c_int;
use std::mem::MaybeUninit;
use std::ptr;
use std::rc::Rc;

use rquickjs::function::Rest;
use rquickjs::{Ctx, Error, Exception, Function, Object, Result, Value, qjs};

use crate::runtime::JsMemoryDetail;
use crate::runtime::quickjs::opaque;

/// Safe callback signature for reactive native property bindings.
pub type SafeApplyBinding = for<'js> fn(&Ctx<'js>, Value<'js>, GcAtom, Value<'js>) -> Result<()>;

/// Safe callback signature for reactive native property bindings with a call-scoped borrowed atom.
pub type SafeApplyBorrowedBinding =
    for<'call, 'js> fn(&Ctx<'js>, Value<'js>, BorrowedAtom<'call, 'js>, Value<'js>) -> Result<()>;

/// Installs a type-checked weak reference to `host` on the active VM.
///
/// The VM stores only [`std::rc::Weak`], avoiding reference cycles when `host` owns `Runtime`.
#[expect(
    unsafe_code,
    reason = "`owned_context` validates the primary context on its owning thread"
)]
pub fn install_host<T: 'static>(ctx: &Ctx<'_>, host: &Rc<T>) -> Result<()> {
    let vm = opaque::owned_context(ctx)
        .ok_or_else(|| Exception::throw_type(ctx, "reactive state is unavailable"))?;
    let host_any: Rc<dyn Any> = Rc::clone(host) as Rc<dyn Any>;
    let weak = Rc::downgrade(&host_any);
    // SAFETY: `vm` points to the live `VmOpaque` on the owning thread.
    unsafe { (*vm).host_slot = Some((std::any::TypeId::of::<T>(), weak)) };
    Ok(())
}

/// Clears any host slot installed on the active VM.
#[expect(
    unsafe_code,
    reason = "`owned_context` validates the primary context on its owning thread"
)]
pub fn clear_host(ctx: &Ctx<'_>) -> Result<()> {
    let vm = opaque::owned_context(ctx)
        .ok_or_else(|| Exception::throw_type(ctx, "reactive state is unavailable"))?;
    // SAFETY: `vm` points to the live `VmOpaque` on the owning thread.
    unsafe { (*vm).host_slot = None };
    Ok(())
}

/// Upgrades the typed weak host slot if still alive, or returns `None`.
#[expect(
    unsafe_code,
    reason = "`owned_context` validates the primary context on its owning thread"
)]
pub fn try_host<T: 'static>(ctx: &Ctx<'_>) -> Option<Rc<T>> {
    let vm = opaque::owned_context(ctx)?;
    // SAFETY: `vm` points to the live `VmOpaque` on the owning thread.
    let (kind, weak) = unsafe { (*vm).host_slot.as_ref()? };
    if *kind != std::any::TypeId::of::<T>() {
        return None;
    }
    weak.upgrade()?.downcast::<T>().ok()
}

/// Upgrades the typed weak host slot, throwing JS `TypeError` if missing or dropped.
pub fn host<T: 'static>(ctx: &Ctx<'_>) -> Result<Rc<T>> {
    try_host::<T>(ctx).ok_or_else(|| Exception::throw_type(ctx, "session is closed"))
}

/// Evaluates an ES module on `ctx` and returns its evaluation promise as a [`GcRoot`].
pub fn eval_module(ctx: &Ctx<'_>, name: &str, source: &[u8]) -> Result<GcRoot> {
    let promise = rquickjs::Module::evaluate(ctx.clone(), name, source)?;
    GcRoot::new(ctx, promise.into_value())
}

/// Checks whether a module promise returned by [`eval_module`] or `load_trusted_root` settled without rejection.
pub fn check_promise(ctx: &Ctx<'_>, root: &GcRoot) -> Result<()> {
    let value = root.restore(ctx)?;
    let promise = rquickjs::Promise::from_value(value)?;
    promise.result::<()>().unwrap_or(Ok(()))
}

/// Computes QuickJS memory statistics safely, even during an active JS callback.
#[expect(
    unsafe_code,
    reason = "computes memory stats from the validated live `JSRuntime`"
)]
pub fn memory_detail(ctx: &Ctx<'_>, memory_limit: usize) -> Option<JsMemoryDetail> {
    let handles = handles::registry_for_ctx(ctx).ok()?;
    let rt = handles.runtime_ptr()?;
    let mut usage = MaybeUninit::<qjs::JSMemoryUsage>::uninit();
    // SAFETY: `rt` is live on its owning thread and `usage` is writable.
    unsafe { qjs::JS_ComputeMemoryUsage(rt, usage.as_mut_ptr()) };
    // SAFETY: `JS_ComputeMemoryUsage` initializes all fields of `JSMemoryUsage`.
    let usage = unsafe { usage.assume_init() };
    let unsigned = |value: i64| u64::try_from(value).unwrap_or_default();
    Some(JsMemoryDetail {
        malloc_size: unsigned(usage.malloc_size),
        malloc_limit: u64::try_from(memory_limit).unwrap_or(u64::MAX),
        memory_used_size: unsigned(usage.memory_used_size),
        malloc_count: unsigned(usage.malloc_count),
        memory_used_count: unsigned(usage.memory_used_count),
        atom_count: unsigned(usage.atom_count),
        atom_size: unsigned(usage.atom_size),
        str_count: unsigned(usage.str_count),
        str_size: unsigned(usage.str_size),
        obj_count: unsigned(usage.obj_count),
        obj_size: unsigned(usage.obj_size),
        prop_count: unsigned(usage.prop_count),
        prop_size: unsigned(usage.prop_size),
        shape_count: unsigned(usage.shape_count),
        shape_size: unsigned(usage.shape_size),
        js_func_count: unsigned(usage.js_func_count),
        js_func_size: unsigned(usage.js_func_size),
        js_func_code_size: unsigned(usage.js_func_code_size),
        js_func_pc2line_count: unsigned(usage.js_func_pc2line_count),
        js_func_pc2line_size: unsigned(usage.js_func_pc2line_size),
        c_func_count: unsigned(usage.c_func_count),
        array_count: unsigned(usage.array_count),
        fast_array_count: unsigned(usage.fast_array_count),
        fast_array_elements: unsigned(usage.fast_array_elements),
        binary_object_count: unsigned(usage.binary_object_count),
        binary_object_size: unsigned(usage.binary_object_size),
    })
}

/// Allocates a null-prototype JS object (`Object.create(null)`).
#[expect(unsafe_code, reason = "`ctx` is active on its owning thread")]
pub fn null_object<'js>(ctx: &Ctx<'js>) -> Result<Object<'js>> {
    let cx = ctx.as_raw().as_ptr();
    // SAFETY: `cx` is live and locked.
    let raw = unsafe { qjs::JS_NewObjectProto(cx, qjs::JS_NULL) };
    // SAFETY: checks exception tag on returned JSValue.
    if unsafe { qjs::JS_IsException(raw) } {
        return Err(Error::Exception);
    }
    // SAFETY: `raw` is an owned null-proto JSObject on `ctx`.
    let val = unsafe { Value::from_raw(ctx.clone(), raw) };
    Object::from_value(val)
}

/// Defines an enumerable read-only getter property named `atom` on `obj`.
#[expect(
    unsafe_code,
    reason = "defines getter property with validated atom and functions on live `ctx`"
)]
pub fn define_readonly_getter<'js>(
    ctx: &Ctx<'js>,
    obj: &Object<'js>,
    atom: &impl AtomKey,
    getter: Function<'js>,
) -> Result<()> {
    if obj.ctx().as_raw() != ctx.as_raw() || getter.ctx().as_raw() != ctx.as_raw() {
        return Err(Exception::throw_type(
            ctx,
            "getter belongs to a different context",
        ));
    }
    let raw_atom = atom.raw_for(ctx)?;
    let cx = ctx.as_raw().as_ptr();
    // SAFETY: `JS_DefinePropertyGetSet` consumes the duplicated getter ref.
    let status = unsafe {
        qjs::JS_DefinePropertyGetSet(
            cx,
            obj.as_raw(),
            raw_atom,
            crate::runtime::quickjs::ffi_counters::dup_value(cx, getter.as_raw()),
            qjs::JS_UNDEFINED,
            qjs::JS_PROP_ENUMERABLE as i32,
        )
    };
    if status < 0 {
        Err(Error::Exception)
    } else {
        Ok(())
    }
}

/// Reads property `atom` from `object`.
#[expect(
    unsafe_code,
    reason = "validates runtime identity before `JS_GetProperty`"
)]
pub fn get_atom<'js>(
    ctx: &Ctx<'js>,
    object: &Value<'js>,
    atom: &impl AtomKey,
) -> Result<Value<'js>> {
    if object.ctx().as_raw() != ctx.as_raw() {
        return Err(Exception::throw_type(
            ctx,
            "object belongs to a different context",
        ));
    }
    let raw_atom = atom.raw_for(ctx)?;
    let cx = ctx.as_raw().as_ptr();
    // SAFETY: `object` and `raw_atom` are live in `cx`.
    let raw = unsafe { qjs::JS_GetProperty(cx, object.as_raw(), raw_atom) };
    // SAFETY: checks exception tag on returned JSValue.
    if unsafe { qjs::JS_IsException(raw) } {
        return Err(Error::Exception);
    }
    // SAFETY: `raw` is an owned JSValue on `ctx`.
    Ok(unsafe { Value::from_raw(ctx.clone(), raw) })
}

/// Checks whether `object` has property `atom`.
#[expect(
    unsafe_code,
    reason = "validates runtime identity before `JS_HasProperty`"
)]
pub fn has_atom(ctx: &Ctx<'_>, object: &Value<'_>, atom: &impl AtomKey) -> Result<bool> {
    if object.ctx().as_raw() != ctx.as_raw() {
        return Err(Exception::throw_type(
            ctx,
            "object belongs to a different context",
        ));
    }
    let raw_atom = atom.raw_for(ctx)?;
    let cx = ctx.as_raw().as_ptr();
    // SAFETY: `object` and `raw_atom` are live in `cx`.
    let result = unsafe { qjs::JS_HasProperty(cx, object.as_raw(), raw_atom) };
    if result < 0 {
        Err(Error::Exception)
    } else {
        Ok(result != 0)
    }
}

/// Defines or overwrites own configurable/writable/enumerable property `atom` on `object`.
#[expect(
    unsafe_code,
    reason = "validates runtime identity before `JS_DefinePropertyValue`"
)]
pub fn define_atom<'js>(
    ctx: &Ctx<'js>,
    object: &Value<'js>,
    atom: &impl AtomKey,
    value: &Value<'js>,
) -> Result<()> {
    if object.ctx().as_raw() != ctx.as_raw() || value.ctx().as_raw() != ctx.as_raw() {
        return Err(Exception::throw_type(
            ctx,
            "value belongs to a different context",
        ));
    }
    let raw_atom = atom.raw_for(ctx)?;
    let cx = ctx.as_raw().as_ptr();
    // SAFETY: `JS_DefinePropertyValue` consumes one duplicate of `value`.
    let result = unsafe {
        qjs::JS_DefinePropertyValue(
            cx,
            object.as_raw(),
            raw_atom,
            crate::runtime::quickjs::ffi_counters::dup_value(cx, value.as_raw()),
            qjs::JS_PROP_C_W_E as i32,
        )
    };
    if result < 0 {
        Err(Error::Exception)
    } else {
        Ok(())
    }
}

/// Deletes property `atom` from `object` with strict throw semantics.
#[expect(
    unsafe_code,
    reason = "validates runtime identity before `JS_DeleteProperty`"
)]
pub fn delete_atom(ctx: &Ctx<'_>, object: &Value<'_>, atom: &impl AtomKey) -> Result<()> {
    if object.ctx().as_raw() != ctx.as_raw() {
        return Err(Exception::throw_type(
            ctx,
            "object belongs to a different context",
        ));
    }
    let raw_atom = atom.raw_for(ctx)?;
    let cx = ctx.as_raw().as_ptr();
    // SAFETY: `object` and `raw_atom` are live in `cx`.
    let result =
        unsafe { qjs::JS_DeleteProperty(cx, object.as_raw(), raw_atom, qjs::JS_PROP_THROW as i32) };
    if result < 0 {
        Err(Error::Exception)
    } else {
        Ok(())
    }
}

/// Defines array element `index` directly on `array`.
#[expect(
    unsafe_code,
    reason = "validates context match before `JS_DefinePropertyValueUint32`"
)]
pub fn define_index<'js>(
    ctx: &Ctx<'js>,
    array: &Value<'js>,
    index: u32,
    value: &Value<'js>,
) -> Result<()> {
    if array.ctx().as_raw() != ctx.as_raw() || value.ctx().as_raw() != ctx.as_raw() {
        return Err(Exception::throw_type(
            ctx,
            "value belongs to a different context",
        ));
    }
    let cx = ctx.as_raw().as_ptr();
    // SAFETY: `JS_DefinePropertyValueUint32` consumes one duplicate of `value`.
    let result = unsafe {
        qjs::JS_DefinePropertyValueUint32(
            cx,
            array.as_raw(),
            index,
            crate::runtime::quickjs::ffi_counters::dup_value(cx, value.as_raw()),
            qjs::JS_PROP_C_W_E as i32,
        )
    };
    if result < 0 {
        Err(Error::Exception)
    } else {
        Ok(())
    }
}

/// Reads numeric array element `index` from `object`.
#[expect(
    unsafe_code,
    reason = "validates context match before `JS_GetPropertyUint32`"
)]
pub fn get_index<'js>(ctx: &Ctx<'js>, object: &Value<'js>, index: u32) -> Result<Value<'js>> {
    if object.ctx().as_raw() != ctx.as_raw() {
        return Err(Exception::throw_type(
            ctx,
            "object belongs to a different context",
        ));
    }
    let cx = ctx.as_raw().as_ptr();
    // SAFETY: `object` is live on `cx`.
    let raw = unsafe { qjs::JS_GetPropertyUint32(cx, object.as_raw(), index) };
    // SAFETY: checks exception tag on returned JSValue.
    if unsafe { qjs::JS_IsException(raw) } {
        return Err(Error::Exception);
    }
    // SAFETY: `raw` is an owned JSValue bound to `ctx`.
    Ok(unsafe { Value::from_raw(ctx.clone(), raw) })
}

/// Reads and validates an array-like `.length` property bounded by `limit`.
#[expect(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "bounded integer check after finite non-negative validation"
)]
pub fn array_length<'js>(
    ctx: &Ctx<'js>,
    object: &Value<'js>,
    length_atom: &impl AtomKey,
    limit: usize,
    message: &str,
) -> Result<u32> {
    let length_val = get_atom(ctx, object, length_atom)?;
    if !length_val.is_number() {
        return Err(Exception::throw_type(
            ctx,
            "expected a numeric array length",
        ));
    }
    let length = to_number(ctx, &length_val)?;
    if !length.is_finite() || length < 0.0 || length > limit as f64 || length > f64::from(u32::MAX)
    {
        return Err(Exception::throw_range(ctx, message));
    }
    Ok(length as u32)
}

/// JS strict equality (`===`) between two values in `ctx`.
#[expect(unsafe_code, reason = "both values are verified to belong to `ctx`")]
pub fn strict_eq(ctx: &Ctx<'_>, a: &Value<'_>, b: &Value<'_>) -> bool {
    if a.ctx().as_raw() != ctx.as_raw() || b.ctx().as_raw() != ctx.as_raw() {
        return false;
    }
    // SAFETY: both values belong to live `ctx`.
    unsafe { qjs::JS_IsStrictEqual(ctx.as_raw().as_ptr(), a.as_raw(), b.as_raw()) }
}

/// Enumerates own property keys of `value` as [`GcAtom`] handles.
#[expect(
    unsafe_code,
    reason = "enumerates own property atoms with `JS_GetOwnPropertyNames` and frees the enum table"
)]
pub fn own_property_atoms(
    ctx: &Ctx<'_>,
    value: &Value<'_>,
    include_symbols: bool,
    enum_only: bool,
) -> Result<Vec<GcAtom>> {
    if value.ctx().as_raw() != ctx.as_raw() {
        return Err(Exception::throw_type(
            ctx,
            "value belongs to a different context",
        ));
    }
    let registry = handles::registry_for_ctx(ctx)?;
    let mut flags = qjs::JS_GPN_STRING_MASK;
    if include_symbols {
        flags |= qjs::JS_GPN_SYMBOL_MASK;
    }
    if enum_only {
        flags |= qjs::JS_GPN_ENUM_ONLY;
    }
    let cx = ctx.as_raw().as_ptr();
    let mut table = ptr::null_mut();
    let mut len: u32 = 0;
    // SAFETY: `value` is live on `cx`; `JS_GetOwnPropertyNames` initializes `table` & `len`.
    let status = unsafe {
        qjs::JS_GetOwnPropertyNames(cx, &mut table, &mut len, value.as_raw(), flags as i32)
    };
    if status < 0 {
        return Err(Error::Exception);
    }

    struct EnumGuard {
        cx: *mut qjs::JSContext,
        table: *mut qjs::JSPropertyEnum,
        len: u32,
    }
    impl Drop for EnumGuard {
        fn drop(&mut self) {
            if !self.table.is_null() {
                // SAFETY: `table` was allocated by `JS_GetOwnPropertyNames` on `self.cx`.
                unsafe { qjs::JS_FreePropertyEnum(self.cx, self.table, self.len) };
            }
        }
    }
    let guard = EnumGuard { cx, table, len };

    let mut out = Vec::with_capacity(guard.len as usize);
    for idx in 0..guard.len {
        // SAFETY: `idx < guard.len`, and duplicating transfers an owned atom ref for `GcAtom`.
        let atom = unsafe {
            crate::runtime::quickjs::ffi_counters::dup_atom(
                cx,
                (*guard.table.add(idx as usize)).atom,
            )
        };
        out.push(GcAtom::from_owned_raw(Rc::clone(&registry), cx, atom)?);
    }
    Ok(out)
}

/// Copies all own enumerable string and symbol properties (preserving getters/setters)
/// from `sources` onto a fresh plain object.
#[expect(
    unsafe_code,
    reason = "transfers property descriptors with `JS_GetOwnProperty` and `JS_DefineProperty`"
)]
pub fn copy_own_properties<'js>(ctx: &Ctx<'js>, sources: &[Value<'js>]) -> Result<Value<'js>> {
    let cx = ctx.as_raw().as_ptr();
    // SAFETY: `cx` is live and locked.
    let out_raw = unsafe { qjs::JS_NewObject(cx) };
    // SAFETY: checks exception tag.
    if unsafe { qjs::JS_IsException(out_raw) } {
        return Err(Error::Exception);
    }
    // SAFETY: `out` owns `out_raw`.
    let out = unsafe { Value::from_raw(ctx.clone(), out_raw) };

    for source in sources {
        if !source.is_object() {
            continue;
        }
        let atoms = own_property_atoms(ctx, source, true, true)?;
        for atom in atoms {
            let raw_atom = atom.raw_for(ctx)?;
            let mut desc = MaybeUninit::<qjs::JSPropertyDescriptor>::uninit();
            // SAFETY: `source` and `raw_atom` are live on `cx`; descriptor owns 3 JSValues on return > 0.
            let res =
                unsafe { qjs::JS_GetOwnProperty(cx, desc.as_mut_ptr(), source.as_raw(), raw_atom) };
            if res < 0 {
                return Err(Error::Exception);
            }
            if res == 0 {
                continue;
            }
            // SAFETY: `res > 0` initialized `desc`.
            let desc = unsafe { desc.assume_init() };
            let mut flags = qjs::JS_PROP_HAS_CONFIGURABLE
                | qjs::JS_PROP_CONFIGURABLE
                | qjs::JS_PROP_HAS_ENUMERABLE
                | qjs::JS_PROP_ENUMERABLE
                | qjs::JS_PROP_THROW;
            if desc.flags & qjs::JS_PROP_GETSET as i32 != 0 {
                flags |= qjs::JS_PROP_HAS_GET | qjs::JS_PROP_HAS_SET;
            } else {
                flags |= qjs::JS_PROP_HAS_VALUE | qjs::JS_PROP_HAS_WRITABLE | qjs::JS_PROP_WRITABLE;
            }
            // SAFETY: `JS_DefineProperty` borrows `desc.{value,getter,setter}` which we free immediately after.
            let status = unsafe {
                let status = qjs::JS_DefineProperty(
                    cx,
                    out.as_raw(),
                    raw_atom,
                    desc.value,
                    desc.getter,
                    desc.setter,
                    flags as i32,
                );
                crate::runtime::quickjs::ffi_counters::free_value(cx, desc.value);
                crate::runtime::quickjs::ffi_counters::free_value(cx, desc.getter);
                crate::runtime::quickjs::ffi_counters::free_value(cx, desc.setter);
                status
            };
            if status < 0 {
                return Err(Error::Exception);
            }
        }
    }
    Ok(out)
}

/// Zero-copy read of a JS value coerced to string via `JS_ToCStringLen2`.
#[expect(
    unsafe_code,
    reason = "borrows QuickJS UTF-8 buffer across `run` and frees via Drop guard"
)]
pub fn with_string<R>(ctx: &Ctx<'_>, value: &Value<'_>, run: impl FnOnce(&str) -> R) -> Result<R> {
    if value.ctx().as_raw() != ctx.as_raw() {
        return Err(Exception::throw_type(
            ctx,
            "value belongs to a different context",
        ));
    }
    let cx = ctx.as_raw().as_ptr();
    let mut len: qjs::size_t = 0;
    // SAFETY: `value` is live on `cx`. Returns C string owned until `JS_FreeCString`.
    let ptr = unsafe { qjs::JS_ToCStringLen2(cx, &mut len, value.as_raw(), false) };
    if ptr.is_null() {
        return Err(Error::Exception);
    }
    struct Guard(*mut qjs::JSContext, *const std::ffi::c_char);
    impl Drop for Guard {
        fn drop(&mut self) {
            // SAFETY: `self.1` came from `JS_ToCStringLen2` on `self.0`.
            unsafe { qjs::JS_FreeCString(self.0, self.1) };
        }
    }
    let _guard = Guard(cx, ptr);
    let len = usize::try_from(len).map_err(|_| Error::Allocation)?;
    // SAFETY: buffer covers `len` bytes including any embedded NULs.
    let bytes = unsafe { std::slice::from_raw_parts(ptr.cast::<u8>(), len) };
    let text = std::str::from_utf8(bytes)
        .map_err(|_| Exception::throw_type(ctx, "invalid UTF-8 string"))?;
    Ok(run(text))
}

/// Converts a JS value to `Option<String>`, returning `Ok(None)` for `null`/`undefined`.
pub fn optional_string(ctx: &Ctx<'_>, value: &Value<'_>) -> Result<Option<String>> {
    if value.is_null() || value.is_undefined() {
        return Ok(None);
    }
    if !value.is_string() {
        return Err(Exception::throw_type(ctx, "expected a string"));
    }
    with_string(ctx, value, str::to_owned).map(Some)
}

/// Coerces a JS value to a JS string [`Value`] via `JS_ToString`.
#[expect(unsafe_code, reason = "`value` is verified to belong to live `ctx`")]
pub fn to_js_string<'js>(ctx: &Ctx<'js>, value: &Value<'js>) -> Result<Value<'js>> {
    if value.ctx().as_raw() != ctx.as_raw() {
        return Err(Exception::throw_type(
            ctx,
            "value belongs to a different context",
        ));
    }
    let cx = ctx.as_raw().as_ptr();
    // SAFETY: `value` is live on `cx`; `JS_ToString` returns an owned JSValue or exception.
    let raw = unsafe { qjs::JS_ToString(cx, value.as_raw()) };
    // SAFETY: checks exception tag.
    if unsafe { qjs::JS_IsException(raw) } {
        return Err(Error::Exception);
    }
    // SAFETY: `raw` is an owned string JSValue bound to `ctx`.
    Ok(unsafe { Value::from_raw(ctx.clone(), raw) })
}

/// Checks whether `value` is a QuickJS BigInt.
#[expect(unsafe_code, reason = "inspects normalized tag of live QuickJS value")]
pub fn is_big_int(value: &Value<'_>) -> bool {
    // SAFETY: `value` is rooted by its `Value` wrapper.
    unsafe { qjs::JS_IsBigInt(value.as_raw()) }
}

/// Opaque hashable identity for JS values (symbols, objects, functions, etc.).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct ValueIdentity {
    tag: i32,
    bits: u64,
}

/// Computes the identity key of a JS value for keyed collections (`<Each>`, `<List>`).
/// Callers must keep reference-counted values rooted in an [`EdgeSlot`] while the key is stored.
#[expect(
    unsafe_code,
    reason = "reads normalized QuickJS tag and scalar/pointer bits of live `value`"
)]
pub fn value_identity(value: &Value<'_>) -> ValueIdentity {
    let raw = value.as_raw();
    // SAFETY: `value` is live; inspecting tag/union bits does not dereference memory.
    let (tag, bits) = unsafe {
        let tag = qjs::JS_VALUE_GET_NORM_TAG(raw);
        let bits = if qjs::JS_VALUE_HAS_REF_COUNT(raw) {
            qjs::JS_VALUE_GET_PTR(raw).addr() as u64
        } else {
            u64::from(qjs::JS_VALUE_GET_INT(raw) as u32)
        };
        (tag, bits)
    };
    ValueIdentity { tag, bits }
}

/// Returns `true` when `value` is a JS Array or nested Proxies wrapping one (such as a store array).
#[expect(unsafe_code, reason = "`value` is verified to belong to live `ctx`")]
pub fn is_array(ctx: &Ctx<'_>, value: &Value<'_>) -> bool {
    if value.ctx().as_raw() != ctx.as_raw() {
        return false;
    }
    const MAX_PROXY_DEPTH: usize = 64;
    let cx = ctx.as_raw().as_ptr();
    let mut current = value.as_raw();
    let mut owned = false;
    // SAFETY: `value` belongs to live `ctx`; `owned` tracks references returned by `JS_GetProxyTarget`.
    unsafe {
        let mut matched = false;
        for _ in 0..=MAX_PROXY_DEPTH {
            if qjs::JS_IsArray(current) {
                matched = true;
                break;
            }
            if !qjs::JS_IsProxy(current) {
                break;
            }
            let next = qjs::JS_GetProxyTarget(cx, current);
            if owned {
                crate::runtime::quickjs::ffi_counters::free_value(cx, current);
            }
            if qjs::JS_IsException(next) {
                crate::runtime::quickjs::ffi_counters::free_value(cx, qjs::JS_GetException(cx));
                return false;
            }
            if !qjs::JS_IsObject(next) {
                crate::runtime::quickjs::ffi_counters::free_value(cx, next);
                return false;
            }
            current = next;
            owned = true;
        }
        if owned {
            crate::runtime::quickjs::ffi_counters::free_value(cx, current);
        }
        matched
    }
}

/// Coerces a JS value to boolean via ToBoolean.
#[expect(unsafe_code, reason = "`value` is live on `ctx`")]
pub fn to_bool(ctx: &Ctx<'_>, value: &Value<'_>) -> Result<bool> {
    if value.ctx().as_raw() != ctx.as_raw() {
        return Err(Exception::throw_type(
            ctx,
            "value belongs to a different context",
        ));
    }
    // SAFETY: `value` is live on `ctx`.
    let res = unsafe { qjs::JS_ToBool(ctx.as_raw().as_ptr(), value.as_raw()) };
    if res < 0 {
        Err(Error::Exception)
    } else {
        Ok(res != 0)
    }
}

/// Coerces a JS value to `f64` via ToNumber.
#[expect(unsafe_code, reason = "`value` is live on `ctx`")]
pub fn to_number(ctx: &Ctx<'_>, value: &Value<'_>) -> Result<f64> {
    if value.ctx().as_raw() != ctx.as_raw() {
        return Err(Exception::throw_type(
            ctx,
            "value belongs to a different context",
        ));
    }
    let mut out = 0.0;
    // SAFETY: `value` is live on `ctx` and `out` is writable.
    let status = unsafe { qjs::JS_ToFloat64(ctx.as_raw().as_ptr(), &mut out, value.as_raw()) };
    if status < 0 {
        Err(Error::Exception)
    } else {
        Ok(out)
    }
}

/// Raises an uncatchable QuickJS out-of-memory error on `ctx`.
#[expect(
    unsafe_code,
    reason = "marks OOM exception as uncatchable on live `ctx`"
)]
pub fn throw_out_of_memory(ctx: &Ctx<'_>) -> Error {
    let cx = ctx.as_raw().as_ptr();
    // SAFETY: `cx` is live on its owning thread.
    unsafe {
        if !qjs::JS_HasException(cx) {
            qjs::JS_ThrowOutOfMemory(cx);
        }
        let err = qjs::JS_GetException(cx);
        qjs::JS_SetUncatchableError(cx, err);
        qjs::JS_Throw(cx, err);
    }
    Error::Exception
}

#[expect(
    unsafe_code,
    reason = "bound trampoline forwards captured JSValues traced by JS_NewCFunctionData"
)]
unsafe extern "C" fn bound_trampoline(
    cx: *mut qjs::JSContext,
    this: qjs::JSValue,
    argc: c_int,
    argv: *mut qjs::JSValue,
    magic: c_int,
    func_data: *mut qjs::JSValue,
) -> qjs::JSValue {
    if cx.is_null() {
        return qjs::JS_EXCEPTION;
    }
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        if func_data.is_null() {
            // SAFETY: `cx` is non-null and live.
            unsafe {
                let _ = qjs::JS_ThrowInternalError(cx, c"bound callback state is missing".as_ptr());
            }
            return qjs::JS_EXCEPTION;
        }
        let cap_count = usize::try_from(magic).unwrap_or(0);
        let arg_count = usize::try_from(argc).unwrap_or(0);
        if arg_count > 0 && argv.is_null() {
            // SAFETY: `cx` is non-null and live.
            unsafe {
                let _ = qjs::JS_ThrowInternalError(
                    cx,
                    c"bound callback arguments are missing".as_ptr(),
                );
            }
            return qjs::JS_EXCEPTION;
        }
        let Some(total_usize) = 1usize
            .checked_add(cap_count)
            .and_then(|n| n.checked_add(arg_count))
        else {
            // SAFETY: `cx` is non-null and live.
            unsafe {
                let _ = qjs::JS_ThrowRangeError(cx, c"too many bound callback arguments".as_ptr());
            }
            return qjs::JS_EXCEPTION;
        };
        let Ok(total) = c_int::try_from(total_usize) else {
            // SAFETY: `cx` is non-null and live.
            unsafe {
                let _ = qjs::JS_ThrowRangeError(cx, c"too many bound callback arguments".as_ptr());
            }
            return qjs::JS_EXCEPTION;
        };
        const STACK_CAP: usize = 8;
        if total_usize <= STACK_CAP {
            let mut stack_args = [qjs::JS_UNDEFINED; STACK_CAP];
            stack_args[0] = this;
            for idx in 0..cap_count {
                // SAFETY: `func_data` has `1 + cap_count` live JSValues allocated by `bound_fn`.
                stack_args[1 + idx] = unsafe { *func_data.add(1 + idx) };
            }
            for idx in 0..arg_count {
                // SAFETY: `argv` points to `arg_count` live JSValues on QuickJS stack.
                stack_args[1 + cap_count + idx] = unsafe { *argv.add(idx) };
            }
            // SAFETY: `func_data[0]` is our live inner callback Function and all arguments are borrowed cleanly.
            unsafe {
                qjs::JS_Call(
                    cx,
                    *func_data,
                    qjs::JS_UNDEFINED,
                    total,
                    stack_args.as_mut_ptr(),
                )
            }
        } else {
            let mut call_args = Vec::with_capacity(total_usize);
            call_args.push(this);
            for idx in 0..cap_count {
                // SAFETY: `func_data` has `1 + cap_count` live JSValues allocated by `bound_fn`.
                call_args.push(unsafe { *func_data.add(1 + idx) });
            }
            if arg_count > 0 {
                // SAFETY: `argv` points to `arg_count` live JSValues on QuickJS stack.
                let args_slice = unsafe { std::slice::from_raw_parts(argv, arg_count) };
                call_args.extend_from_slice(args_slice);
            }
            // SAFETY: `func_data[0]` is our live inner callback Function and all arguments are borrowed cleanly.
            unsafe {
                qjs::JS_Call(
                    cx,
                    *func_data,
                    qjs::JS_UNDEFINED,
                    total,
                    call_args.as_mut_ptr(),
                )
            }
        }
    }));
    match result {
        Ok(value) => value,
        Err(_) => {
            // SAFETY: `cx` is a non-null live QuickJS context pointer.
            unsafe {
                if !qjs::JS_HasException(cx) {
                    let _ = qjs::JS_ThrowInternalError(cx, c"bound callback panicked".as_ptr());
                }
            }
            qjs::JS_EXCEPTION
        }
    }
}

/// Creates a JS function whose GC-traced `captures` are supplied safely to `run`
/// without calling `Function.prototype.bind`.
#[expect(
    unsafe_code,
    reason = "stores GC-traced captures in QuickJS `JS_NewCFunctionData`"
)]
pub fn bound_fn<'js>(
    ctx: &Ctx<'js>,
    captures: &[Value<'js>],
    run: impl Fn(&Ctx<'js>, Value<'js>, &[Value<'js>], &[Value<'js>]) -> Result<Value<'js>> + 'js,
) -> Result<Function<'js>> {
    for capture in captures {
        if capture.ctx().as_raw() != ctx.as_raw() {
            return Err(Exception::throw_type(
                ctx,
                "capture belongs to a different context",
            ));
        }
    }
    let cap_count = c_int::try_from(captures.len()).map_err(|_| Error::Allocation)?;
    let callback = Function::new(
        ctx.clone(),
        move |ctx: Ctx<'js>, all: Rest<Value<'js>>| -> Result<Value<'js>> {
            let (this, rest) = all.0.split_first().ok_or(Error::Unknown)?;
            let split = captures_len(cap_count);
            if rest.len() < split {
                return Err(Error::Unknown);
            }
            let (caps, args) = rest.split_at(split);
            run(&ctx, this.clone(), args, caps)
        },
    )?;

    let mut data = Vec::with_capacity(1 + captures.len());
    data.push(callback.as_raw());
    for cap in captures {
        data.push(cap.as_raw());
    }
    let data_len = c_int::try_from(data.len()).map_err(|_| Error::Allocation)?;
    let cx = ctx.as_raw().as_ptr();
    // SAFETY: `data` has `data_len` live JSValues on `cx`; `JS_NewCFunctionData` duplicates them.
    let raw = unsafe {
        qjs::JS_NewCFunctionData(
            cx,
            Some(bound_trampoline),
            0,
            cap_count,
            data_len,
            data.as_mut_ptr(),
        )
    };
    // SAFETY: check exception tag on returned JSValue.
    if unsafe { qjs::JS_IsException(raw) } {
        return Err(Error::Exception);
    }
    // SAFETY: `raw` is an owned JSFunction bound to `ctx`.
    let val = unsafe { Value::from_raw(ctx.clone(), raw) };
    Function::from_value(val)
}

fn captures_len(magic: c_int) -> usize {
    usize::try_from(magic).unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;
    use std::rc::Rc;

    use super::*;
    use crate::runtime::{Runtime, RuntimeLimits};

    fn boot_runtime() -> Runtime {
        Runtime::builder()
            .limits(RuntimeLimits::default())
            .build()
            .expect("runtime builds")
    }

    #[test]
    fn kernel_drop_handles_after_vm_close() {
        let runtime = boot_runtime();
        let (root, atom) = runtime.extension().with(|ctx| {
            let obj = Object::new(ctx.clone()).unwrap().into_value();
            let root = GcRoot::new(&ctx, obj).unwrap();
            let atom = GcAtom::new(&ctx, "customProp").unwrap();
            (root, atom)
        });
        drop(runtime);
        drop(root);
        drop(atom);
    }

    #[test]
    fn kernel_rejects_cross_vm_handles_in_release_and_debug() {
        let rt_a = boot_runtime();
        let rt_b = boot_runtime();

        let (root_a, atom_a, tok_a, obj_a) = rt_a.extension().with(|ctx| {
            #[derive(Default)]
            struct S;
            let tok = ClassBuilder::<S>::new("Widget").build(&ctx).unwrap();
            let obj = tok.instantiate(&ctx, S).unwrap();
            let root = GcRoot::new(&ctx, obj.clone()).unwrap();
            let atom = GcAtom::new(&ctx, "crossProp").unwrap();
            let obj_root = GcRoot::new(&ctx, obj).unwrap();
            (root, atom, tok, obj_root)
        });

        rt_b.extension().with(|ctx| {
            assert!(root_a.restore(&ctx).is_err());
            let target = Object::new(ctx.clone()).unwrap().into_value();
            assert!(get_atom(&ctx, &target, &atom_a).is_err());
            assert!(define_atom(&ctx, &target, &atom_a, &Value::new_int(ctx.clone(), 1)).is_err());
            assert!(tok_a.instantiate(&ctx, Default::default()).is_err());
            assert!(obj_a.restore(&ctx).is_err());
        });
    }

    #[test]
    fn kernel_gc_marks_edges_while_state_mutably_borrowed() {
        let runtime = boot_runtime();
        let rt_raw_collect = |ctx: &Ctx<'_>| {
            crate::runtime::extension::reactive::collect_and_compact(ctx).unwrap();
        };

        runtime.extension().with(|ctx| {
            struct Container {
                edge: Option<EdgeSlot>,
                dropped: Option<Rc<Cell<bool>>>,
            }
            impl Drop for Container {
                fn drop(&mut self) {
                    if let Some(flag) = &self.dropped {
                        flag.set(true);
                    }
                }
            }

            let tok = ClassBuilder::<Container>::new("BoxNode")
                .build(&ctx)
                .unwrap();
            let child_dropped = Rc::new(Cell::new(false));
            let parent_obj = tok
                .instantiate(
                    &ctx,
                    Container {
                        edge: None,
                        dropped: None,
                    },
                )
                .unwrap();
            let child_obj = tok
                .instantiate(
                    &ctx,
                    Container {
                        edge: None,
                        dropped: Some(Rc::clone(&child_dropped)),
                    },
                )
                .unwrap();

            // Create a cycle between child_obj and an auxiliary JS object, attached ONLY via EdgeSlot.
            let cycle_holder = Object::new(ctx.clone()).unwrap();
            cycle_holder.set("back", child_obj.clone()).unwrap();
            tok.borrow_mut(&ctx, &child_obj, |_, edges| {
                let _ = edges.push(&ctx, &cycle_holder.into_value())?;
                Ok(())
            })
            .unwrap();

            tok.borrow_mut(&ctx, &parent_obj, |state, edges| {
                state.edge = Some(edges.push(&ctx, &child_obj)?);
                Ok(())
            })
            .unwrap();
            drop(child_obj);

            // Mutably borrow `parent_obj`'s state AND run full QuickJS GC while holding that borrow!
            tok.borrow_mut(&ctx, &parent_obj, |state, edges| {
                rt_raw_collect(&ctx);
                assert!(
                    !child_dropped.get(),
                    "live edge must be marked even while state is mutably borrowed"
                );
                let edge = state.edge.take().unwrap();
                let restored = edges.get(&ctx, edge)?;
                assert!(tok.is_instance(&ctx, &restored));
                edges.remove(&ctx, edge)?;
                Ok(())
            })
            .unwrap();

            // Now that the edge was removed, cyclic child must be collected cleanly.
            rt_raw_collect(&ctx);
            assert!(
                child_dropped.get(),
                "cyclic child should be collected once edge is removed"
            );
            drop(parent_obj);
        });
    }

    #[test]
    fn kernel_reentrant_borrow_returns_type_error_without_panic() {
        let runtime = boot_runtime();
        runtime.extension().with(|ctx| {
            struct State(u32);
            let tok = ClassBuilder::<State>::new("ReentrantBox")
                .method("reenter", |ctx, this, args| {
                    let callback = Function::from_value(args[0].clone())?;
                    this.borrow_mut(ctx, |state, _| {
                        state.0 += 1;
                        let _: Value = callback.call(())?;
                        Ok(Value::new_int(ctx.clone(), state.0 as i32))
                    })
                })
                .method("mutateAgain", |ctx, this, _| {
                    this.borrow_mut(ctx, |state, _| {
                        state.0 += 10;
                        Ok(Value::new_undefined(ctx.clone()))
                    })
                })
                .build(&ctx)
                .unwrap();

            let obj = tok.instantiate(&ctx, State(1)).unwrap();
            ctx.globals().set("target", obj).unwrap();
            let msg: String = ctx
                .eval(
                    r#"
                    (() => {
                        try {
                            target.reenter(() => target.mutateAgain());
                            return "no-error";
                        } catch (e) {
                            return e.name + ":" + e.message;
                        }
                    })()
                    "#,
                )
                .unwrap();
            assert!(msg.starts_with("TypeError:"), "got {msg}");
            // State remains intact after aborted reentrant attempt (outside borrow had already incremented? Verify borrow works cleanly):
            let val: u32 = tok
                .borrow(
                    &ctx,
                    &ctx.globals().get::<_, Value>("target").unwrap(),
                    |s, _| Ok(s.0),
                )
                .unwrap();
            assert_eq!(val, 2);
        });
    }

    #[test]
    fn kernel_host_weak_slot_breaks_runtime_cycle() {
        struct TestHost {
            runtime: Runtime,
            counter: Cell<u32>,
        }
        let host_rc = Rc::new(TestHost {
            runtime: boot_runtime(),
            counter: Cell::new(0),
        });
        let weak = Rc::downgrade(&host_rc);

        host_rc.runtime.extension().with(|ctx| {
            install_host(&ctx, &host_rc).unwrap();
            let upgraded = host::<TestHost>(&ctx).unwrap();
            upgraded.counter.set(7);
            assert!(try_host::<u32>(&ctx).is_none());
        });
        assert_eq!(host_rc.counter.get(), 7);
        drop(host_rc);
        assert_eq!(
            weak.strong_count(),
            0,
            "Runtime must not hold a strong cycle to its owning Host"
        );
    }

    #[test]
    #[expect(
        unsafe_code,
        reason = "constructs borrowed Ctx handle for a live secondary Context to test foreign-context isolation"
    )]
    fn kernel_is_array_unwraps_nested_proxies_and_rejects_foreign_context() {
        let rt_a = boot_runtime();
        let secondary = {
            let rt = rt_a.state.vm.runtime().unwrap();
            rquickjs::Context::full(&rt).unwrap()
        };
        let foreign_raw = secondary.with(|foreign_ctx| foreign_ctx.as_raw());

        rt_a.extension().with(|ctx| {
            let nested_arr: Value = ctx
                .eval("new Proxy(new Proxy(new Proxy([1, 2], {}), {}), {})")
                .unwrap();
            assert!(is_array(&ctx, &nested_arr));

            let nested_obj: Value = ctx.eval("new Proxy(new Proxy({ a: 1 }, {}), {})").unwrap();
            assert!(!is_array(&ctx, &nested_obj));

            let revoked_arr: Value = ctx
                .eval("const r = Proxy.revocable([1], {}); r.revoke(); r.proxy")
                .unwrap();
            // Must not panic or leave a pending exception.
            let _ = is_array(&ctx, &revoked_arr);
            assert!(!ctx.has_exception());

            // SAFETY: `secondary` stays alive for the duration of this closure on the same thread.
            let foreign_ctx = unsafe { Ctx::from_raw(foreign_raw) };
            assert!(!is_array(&foreign_ctx, &nested_arr));
            assert!(!foreign_ctx.has_exception());
        });
        drop(secondary);
    }

    #[test]
    #[expect(unsafe_code, reason = "tests null guards on bound_trampoline directly")]
    fn kernel_bound_trampoline_stack_heap_exceptions_and_null_guards() {
        let runtime = boot_runtime();
        runtime.extension().with(|ctx| {
            // Fast path: 1 (this) + 2 (captures) + 2 (args) = 5 <= 8.
            let c1 = Value::new_int(ctx.clone(), 10);
            let c2 = Value::new_int(ctx.clone(), 20);
            let fast = bound_fn(&ctx, &[c1, c2], |ctx, this, args, caps| {
                let sum = caps[0].as_int().unwrap()
                    + caps[1].as_int().unwrap()
                    + args[0].as_int().unwrap()
                    + args[1].as_int().unwrap()
                    + this.as_int().unwrap_or(0);
                Ok(Value::new_int(ctx.clone(), sum))
            })
            .unwrap();
            ctx.globals().set("fastFn", fast).unwrap();
            let sum: i32 = ctx.eval("fastFn.call(5, 1, 2)").unwrap();
            assert_eq!(sum, 38);

            // Heap fallback: 1 (this) + 6 (captures) + 4 (args) = 11 > 8.
            let caps: Vec<Value> = (1..=6).map(|i| Value::new_int(ctx.clone(), i)).collect();
            let heap = bound_fn(&ctx, &caps, |ctx, _this, args, caps| {
                let mut total = 0;
                for v in caps.iter().chain(args.iter()) {
                    total += v.as_int().unwrap();
                }
                Ok(Value::new_int(ctx.clone(), total))
            })
            .unwrap();
            ctx.globals().set("heapFn", heap).unwrap();
            let heap_sum: i32 = ctx.eval("heapFn(7, 8, 9, 10)").unwrap();
            assert_eq!(heap_sum, 55);

            // Exception propagation through bound_trampoline.
            let boom = bound_fn(&ctx, &[], |ctx, _, _, _| {
                Err(Exception::throw_range(ctx, "bound-boom"))
            })
            .unwrap();
            ctx.globals().set("boomFn", boom).unwrap();
            let msg: String = ctx
                .eval("(() => { try { boomFn(); return 'ok'; } catch (e) { return e.name + ':' + e.message; } })()")
                .unwrap();
            assert_eq!(msg, "RangeError:bound-boom");

            // Null pointer guards must return JS_EXCEPTION instead of aborting/UB.
            // SAFETY: verifies null-pointer guard paths in `bound_trampoline` on live `ctx`.
            unsafe {
                assert!(qjs::JS_IsException(bound_trampoline(
                    ptr::null_mut(),
                    qjs::JS_UNDEFINED,
                    0,
                    ptr::null_mut(),
                    0,
                    ptr::null_mut(),
                )));
                let cx = ctx.as_raw().as_ptr();
                assert!(qjs::JS_IsException(bound_trampoline(
                    cx,
                    qjs::JS_UNDEFINED,
                    0,
                    ptr::null_mut(),
                    0,
                    ptr::null_mut(),
                )));
                assert!(qjs::JS_HasException(cx));
                crate::runtime::quickjs::ffi_counters::free_value(cx, qjs::JS_GetException(cx));
            }
        });
    }
}
