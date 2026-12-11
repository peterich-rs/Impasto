//! QuickJS buffer brands, controlled native byte access, and fixed byte views.

use rquickjs::class::Trace;
use rquickjs::function::{Constructor, This};
use rquickjs::{
    ArrayBuffer, Class, Ctx, Exception, Function, JsLifetime, Object, Result, TypedArray, Value,
    qjs,
};

#[derive(Trace, JsLifetime)]
#[rquickjs::class]
struct BufferIntrinsics {}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum BufferError {
    NotABuffer,
    DetachedOrOob,
    SharedMemory,
}

fn intrinsics<'js>(ctx: &Ctx<'js>) -> Result<Object<'js>> {
    Class::<BufferIntrinsics>::prototype(ctx)?
        .ok_or_else(|| Exception::throw_internal(ctx, "Missing buffer intrinsics"))
}

pub(crate) fn install(ctx: &Ctx<'_>) -> Result<()> {
    let globals = ctx.globals();
    let object: Object = globals.get("Object")?;
    let descriptor: Function = object.get("getOwnPropertyDescriptor")?;
    let ab: Constructor = globals.get("ArrayBuffer")?;
    let ab_proto: Object = ab.get("prototype")?;
    let data_view: Constructor = globals.get("DataView")?;
    let bytes: Constructor = globals.get("Uint8Array")?;
    let bytes_proto: Object = bytes.get("prototype")?;
    let typed = bytes_proto
        .get_prototype()
        .ok_or_else(|| Exception::throw_internal(ctx, "Missing typed array prototype"))?;
    let data: Object = data_view.get("prototype")?;
    // The private class prototype is owned and traced by the context. Its
    // getters read native slots, including after user code changes prototypes.
    let holder = intrinsics(ctx)?;
    holder.set("bytes", bytes)?;
    if let Ok(desc) = descriptor.call::<_, Object>((ab_proto, "resizable"))
        && let Ok(get) = desc.get::<_, Function>("get")
    {
        holder.set("resizable", get)?;
    }
    for (key, proto) in [("typed", typed), ("data", data)] {
        let getters = Object::new_proto(ctx.clone(), None)?;
        for name in ["buffer", "byteOffset", "byteLength"] {
            let desc: Object = descriptor.call((proto.clone(), name))?;
            getters.set(name, desc.get::<_, Function>("get")?)?;
        }
        holder.set(key, getters)?;
    }
    Ok(())
}

#[expect(
    unsafe_code,
    reason = "the call reads the internal class tag of a live value"
)]
pub(crate) fn is_typed_array(value: &Value<'_>) -> bool {
    // SAFETY: the call reads the internal class tag of a live value.
    unsafe { qjs::JS_GetTypedArrayType(value.as_raw()) >= 0 }
}

#[expect(
    unsafe_code,
    reason = "the brand check reads a live value without probing its storage"
)]
pub fn array_buffer<'js>(value: &Value<'js>) -> Result<Option<ArrayBuffer<'js>>> {
    // SAFETY: the brand check reads a live value without probing its storage.
    // JS_GetArrayBuffer throws when used to probe a non-buffer object.
    if unsafe { qjs::JS_IsArrayBuffer(value.as_raw()) } {
        ArrayBuffer::from_value(value.clone())
            .map(Some)
            .ok_or_else(|| Exception::throw_type(value.ctx(), "detached buffer"))
    } else {
        Ok(None)
    }
}

#[expect(
    unsafe_code,
    reason = "the value is live and these operations only inspect internal class tags"
)]
pub(crate) fn is_source(value: &Value<'_>) -> bool {
    // SAFETY: the value is live and these operations only inspect internal class tags.
    unsafe {
        qjs::JS_IsArrayBuffer(value.as_raw())
            || qjs::JS_GetTypedArrayType(value.as_raw()) >= 0
            || qjs::JS_IsDataView(value.as_raw())
    }
}

/// Obtain a fixed byte view of the supplied buffer or view using cached intrinsics.
pub fn fixed_byte_view<'js>(ctx: &Ctx<'js>, input: Value<'js>) -> Result<TypedArray<'js, u8>> {
    view(ctx, input)
}

/// Obtain a byte view of exactly the supplied buffer range.
pub(crate) fn view<'js>(ctx: &Ctx<'js>, input: Value<'js>) -> Result<TypedArray<'js, u8>> {
    let (buffer, offset, length) = if let Some(buffer) = array_buffer(&input)? {
        let length = buffer
            .as_raw()
            .ok_or_else(|| Exception::throw_type(ctx, "detached buffer"))?
            .len();
        (buffer, 0, length)
    } else {
        view_parts(ctx, input)?
    };
    intrinsics(ctx)?
        .get::<_, Constructor>("bytes")?
        .construct((buffer, offset, length))
}

#[expect(
    unsafe_code,
    reason = "reads a live ArrayBuffer backing store pointer and length via QuickJS C API"
)]
fn raw_array_buffer<'js>(
    ctx: &Ctx<'js>,
    value: &Value<'js>,
) -> Result<std::result::Result<(*mut u8, usize), BufferError>> {
    let cx = ctx.as_raw().as_ptr();
    let raw = value.as_raw();
    // SAFETY: `raw` is a live JSValue belonging to `ctx`; JS_IsArrayBuffer rejects SharedArrayBuffer.
    if !unsafe { qjs::JS_IsArrayBuffer(raw) } {
        return Ok(Err(BufferError::SharedMemory));
    }
    let mut size: qjs::size_t = 0;
    // SAFETY: `raw` is verified to be an ArrayBuffer on `ctx`.
    let ptr = unsafe { qjs::JS_GetArrayBuffer(cx, &mut size, raw) };
    if ptr.is_null() {
        let exception = ctx.catch();
        if super::extension::is_uncatchable_error(&exception) {
            return Err(ctx.throw(exception));
        }
        return Ok(Err(BufferError::DetachedOrOob));
    }
    let len = usize::try_from(size).map_err(|_| Exception::throw_range(ctx, "buffer too large"))?;
    Ok(Ok((ptr, len)))
}

fn is_resizable_buffer<'js>(ctx: &Ctx<'js>, buffer: &Value<'js>) -> Result<bool> {
    let holder = intrinsics(ctx)?;
    let Ok(getter) = holder.get::<_, Function>("resizable") else {
        return Ok(false);
    };
    getter.call((This(buffer.clone()),))
}

#[expect(
    unsafe_code,
    reason = "resolves TypedArray backing buffer and bounds via QuickJS C API without JS heap allocation"
)]
fn resolve_typed_array_span<'js>(
    ctx: &Ctx<'js>,
    input: &Value<'js>,
) -> Result<std::result::Result<(Value<'js>, usize, usize), BufferError>> {
    let cx = ctx.as_raw().as_ptr();
    let raw = input.as_raw();
    let mut byte_offset: qjs::size_t = 0;
    let mut byte_length: qjs::size_t = 0;
    let mut elem_size: qjs::size_t = 0;
    // SAFETY: `raw` is a live TypedArray on `ctx`.
    let buf_raw = unsafe {
        qjs::JS_GetTypedArrayBuffer(cx, raw, &mut byte_offset, &mut byte_length, &mut elem_size)
    };
    // SAFETY: inspects QuickJS exception sentinel tag on `buf_raw`.
    if unsafe { qjs::JS_IsException(buf_raw) } {
        let exception = ctx.catch();
        if super::extension::is_uncatchable_error(&exception) {
            return Err(ctx.throw(exception));
        }
        return Ok(Err(BufferError::DetachedOrOob));
    }
    // SAFETY: `buf_raw` is an owned non-exception JSValue returned by JS_GetTypedArrayBuffer.
    let buf_val = unsafe { Value::from_raw(ctx.clone(), buf_raw) };
    // SAFETY: checks whether backing buffer is a non-shared ArrayBuffer.
    if !unsafe { qjs::JS_IsArrayBuffer(buf_val.as_raw()) } {
        return Ok(Err(BufferError::SharedMemory));
    }
    let offset = usize::try_from(byte_offset)
        .map_err(|_| Exception::throw_range(ctx, "buffer too large"))?;
    let mut len = usize::try_from(byte_length)
        .map_err(|_| Exception::throw_range(ctx, "buffer too large"))?;
    // Length-tracking views over Resizable ArrayBuffers leave `ta->length` stale in QuickJS's
    // `JS_GetTypedArrayBuffer`; read the cached native `byteLength` getter when resizable.
    if is_resizable_buffer(ctx, &buf_val)? {
        let holder = intrinsics(ctx)?;
        let getters: Object = holder.get("typed")?;
        let getter: Function = getters.get("byteLength")?;
        len = match getter.call((This(input.clone()),)) {
            Ok(len) => len,
            Err(error) => {
                if error.is_exception() {
                    let exception = ctx.catch();
                    if super::extension::is_uncatchable_error(&exception) {
                        return Err(ctx.throw(exception));
                    }
                    return Ok(Err(BufferError::DetachedOrOob));
                }
                return Err(error);
            }
        };
    }
    Ok(Ok((buf_val, offset, len)))
}

#[expect(
    unsafe_code,
    reason = "borrows backing-store slice strictly inside a pure-Rust closure with no JS execution"
)]
pub(crate) fn read_source_bytes_pure<'js, R>(
    ctx: &Ctx<'js>,
    value: &Value<'js>,
    allow_data_view: bool,
    f: impl FnOnce(&[u8]) -> R,
) -> Result<std::result::Result<R, BufferError>> {
    let raw = value.as_raw();
    // SAFETY: reads internal class tags on a live JSValue without running JS.
    let (is_ab, is_ta, is_dv) = unsafe {
        (
            qjs::JS_IsArrayBuffer(raw),
            qjs::JS_GetTypedArrayType(raw) >= 0,
            qjs::JS_IsDataView(raw),
        )
    };
    if is_ab {
        let (ptr, len) = match raw_array_buffer(ctx, value)? {
            Ok(pair) => pair,
            Err(err) => return Ok(Err(err)),
        };
        let slice = if len == 0 {
            &[]
        } else {
            // SAFETY: `ptr` points to `len` valid bytes of the live non-shared ArrayBuffer;
            // `f` receives only `&[u8]` and cannot reenter JS.
            unsafe { std::slice::from_raw_parts(ptr, len) }
        };
        return Ok(Ok(f(slice)));
    }
    if is_ta {
        let (buf_val, offset, len) = match resolve_typed_array_span(ctx, value)? {
            Ok(parts) => parts,
            Err(err) => return Ok(Err(err)),
        };
        // Re-fetch raw backing store pointer AFTER any native getter calls.
        let (ptr, ab_len) = match raw_array_buffer(ctx, &buf_val)? {
            Ok(pair) => pair,
            Err(err) => return Ok(Err(err)),
        };
        let Some(end) = offset.checked_add(len) else {
            return Ok(Err(BufferError::DetachedOrOob));
        };
        if end > ab_len {
            return Ok(Err(BufferError::DetachedOrOob));
        }
        let slice = if len == 0 {
            &[]
        } else {
            // SAFETY: `offset + len <= ab_len` and `len > 0` on a live non-shared ArrayBuffer;
            // `f` is pure Rust with no JS reentry.
            unsafe { std::slice::from_raw_parts(ptr.add(offset), len) }
        };
        return Ok(Ok(f(slice)));
    }
    if allow_data_view && is_dv {
        let (buffer, offset, len) = match view_parts(ctx, value.clone()) {
            Ok(parts) => parts,
            Err(error) => {
                if error.is_exception() {
                    let exception = ctx.catch();
                    if super::extension::is_uncatchable_error(&exception) {
                        return Err(ctx.throw(exception));
                    }
                    return Ok(Err(BufferError::DetachedOrOob));
                }
                return Err(error);
            }
        };
        let (ptr, ab_len) = match raw_array_buffer(ctx, buffer.as_value())? {
            Ok(pair) => pair,
            Err(err) => return Ok(Err(err)),
        };
        let Some(end) = offset.checked_add(len) else {
            return Ok(Err(BufferError::DetachedOrOob));
        };
        if end > ab_len {
            return Ok(Err(BufferError::DetachedOrOob));
        }
        let slice = if len == 0 {
            &[]
        } else {
            // SAFETY: `offset + len <= ab_len` and `len > 0` on a live non-shared ArrayBuffer;
            // `f` is pure Rust with no JS reentry.
            unsafe { std::slice::from_raw_parts(ptr.add(offset), len) }
        };
        return Ok(Ok(f(slice)));
    }
    Ok(Err(BufferError::NotABuffer))
}

pub(crate) fn typed_array_byte_len<'js>(
    ctx: &Ctx<'js>,
    input: &Value<'js>,
) -> Result<std::result::Result<usize, BufferError>> {
    if !is_typed_array(input) {
        return Ok(Err(BufferError::NotABuffer));
    }
    match resolve_typed_array_span(ctx, input)? {
        Ok((buf_val, offset, len)) => {
            let (_ptr, ab_len) = match raw_array_buffer(ctx, &buf_val)? {
                Ok(pair) => pair,
                Err(err) => return Ok(Err(err)),
            };
            if offset.checked_add(len).is_none_or(|end| end > ab_len) {
                return Ok(Err(BufferError::DetachedOrOob));
            }
            Ok(Ok(len))
        }
        Err(err) => Ok(Err(err)),
    }
}

#[expect(
    unsafe_code,
    reason = "writes caller-supplied bytes directly into verified live TypedArray storage with no JS execution"
)]
pub(crate) fn write_typed_bytes_pure<'js>(
    ctx: &Ctx<'js>,
    input: &Value<'js>,
    src: &[u8],
) -> Result<std::result::Result<(), BufferError>> {
    if !is_typed_array(input) {
        return Ok(Err(BufferError::NotABuffer));
    }
    let (buf_val, offset, len) = match resolve_typed_array_span(ctx, input)? {
        Ok(parts) => parts,
        Err(err) => return Ok(Err(err)),
    };
    let (ptr, ab_len) = match raw_array_buffer(ctx, &buf_val)? {
        Ok(pair) => pair,
        Err(err) => return Ok(Err(err)),
    };
    let Some(end) = offset.checked_add(len) else {
        return Ok(Err(BufferError::DetachedOrOob));
    };
    if end > ab_len || len < src.len() {
        return Ok(Err(BufferError::DetachedOrOob));
    }
    if !src.is_empty() {
        // SAFETY: `offset + src.len() <= offset + len <= ab_len`, `src` is a separate Rust slice
        // that cannot alias JS heap memory, and no JS executes during the copy.
        unsafe { std::ptr::copy_nonoverlapping(src.as_ptr(), ptr.add(offset), src.len()) };
    }
    Ok(Ok(()))
}

/// Copy bytes from an `ArrayBuffer` or `TypedArray` into a caller-owned buffer.
///
/// Returns `Ok(false)` when `value` is not an `ArrayBuffer` or `TypedArray`.
pub fn copy_bytes_into<'js>(
    ctx: &Ctx<'js>,
    value: &Value<'js>,
    max_bytes: usize,
    limit_error: &str,
    out: &mut Vec<u8>,
) -> Result<bool> {
    out.clear();
    let outcome = read_source_bytes_pure(ctx, value, false, |bytes| {
        if bytes.len() > max_bytes {
            return Err(());
        }
        out.extend_from_slice(bytes);
        Ok(())
    })?;
    match outcome {
        Ok(Ok(())) => Ok(true),
        Ok(Err(())) => Err(Exception::throw_type(ctx, limit_error)),
        Err(BufferError::NotABuffer) => Ok(false),
        Err(BufferError::DetachedOrOob | BufferError::SharedMemory) => {
            Err(Exception::throw_type(ctx, "detached buffer"))
        }
    }
}

/// Copy `Float64Array` coordinates into a caller-owned reusable `Vec<f64>`.
#[expect(
    unsafe_code,
    reason = "fast-path aligned slice read from verified Float64Array storage inside pure-Rust closure"
)]
pub fn copy_f64_typed_array_into<'js>(
    ctx: &Ctx<'js>,
    array: &TypedArray<'js, f64>,
    out: &mut Vec<f64>,
) -> Result<()> {
    out.clear();
    let outcome = read_source_bytes_pure(ctx, array.as_value(), false, |bytes| {
        let count = bytes.len() / size_of::<f64>();
        if count == 0 {
            return;
        }
        let usable = count * size_of::<f64>();
        let aligned_ptr = bytes.as_ptr().cast::<f64>();
        if aligned_ptr.is_aligned() {
            out.reserve(count);
            // SAFETY: `aligned_ptr` is aligned for `f64`, `count > 0`, and `usable <= bytes.len()`.
            let values = unsafe { std::slice::from_raw_parts(aligned_ptr, count) };
            out.extend_from_slice(values);
        } else {
            let (chunks, _) = bytes[..usable].as_chunks::<{ size_of::<f64>() }>();
            out.extend(chunks.iter().copied().map(f64::from_ne_bytes));
        }
    })?;
    match outcome {
        Ok(()) => Ok(()),
        Err(_) => Err(Exception::throw_type(ctx, "detached coordinate buffer")),
    }
}

/// Copy bytes from an `ArrayBuffer` or `TypedArray` using cached intrinsics.
pub fn copy_buffer_or_typed_array<'js>(
    ctx: &Ctx<'js>,
    value: &Value<'js>,
) -> Result<Option<Vec<u8>>> {
    copy_buffer_or_typed_array_bounded(ctx, value, usize::MAX, "")
}

/// Copy up to `max_bytes` from an `ArrayBuffer` or `TypedArray` without allocating a JS view.
pub fn copy_buffer_or_typed_array_bounded<'js>(
    ctx: &Ctx<'js>,
    value: &Value<'js>,
    max_bytes: usize,
    limit_error: &str,
) -> Result<Option<Vec<u8>>> {
    let mut out = Vec::new();
    if copy_bytes_into(ctx, value, max_bytes, limit_error, &mut out)? {
        Ok(Some(out))
    } else {
        Ok(None)
    }
}

#[expect(
    unsafe_code,
    reason = "these calls inspect the brand of a live value without invoking JS"
)]
pub(crate) fn view_parts<'js>(
    ctx: &Ctx<'js>,
    input: Value<'js>,
) -> Result<(ArrayBuffer<'js>, usize, usize)> {
    // SAFETY: these calls inspect the brand of a live value without invoking JS.
    let (typed, data) = unsafe {
        (
            qjs::JS_GetTypedArrayType(input.as_raw()) >= 0,
            qjs::JS_IsDataView(input.as_raw()),
        )
    };
    if !typed && !data {
        return Err(Exception::throw_type(ctx, "Expected a buffer or view"));
    }
    let holder = intrinsics(ctx)?;
    let getters: Object = holder.get(if typed { "typed" } else { "data" })?;
    let buffer: Value = getters
        .get::<_, Function>("buffer")?
        .call((This(input.clone()),))?;
    let buffer = array_buffer(&buffer)?
        .ok_or_else(|| Exception::throw_type(ctx, "Expected a non-shared ArrayBuffer"))?;
    let offset: usize = getters
        .get::<_, Function>("byteOffset")?
        .call((This(input.clone()),))?;
    let length: usize = getters
        .get::<_, Function>("byteLength")?
        .call((This(input),))?;
    Ok((buffer, offset, length))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::runtime::Runtime;
    use crate::standard::StandardProfile;

    #[test]
    fn write_typed_bytes_pure_rejects_detach_and_shrink_after_len_check() {
        let runtime = Runtime::builder()
            .standard(StandardProfile)
            .build()
            .expect("runtime");
        let extension = runtime.extension();
        let _budget = extension.budget("eval", 0);
        extension.with(|ctx| {
            // 1. Shrink RAB below `src.len()` between length check and write.
            let ta: Value = ctx
                .eval(
                    r#"(() => {
                        const ab = new ArrayBuffer(8, { maxByteLength: 16 });
                        globalThis.__rabForWrite = ab;
                        return new Uint8Array(ab);
                    })()"#,
                )
                .expect("rab typed array");
            assert_eq!(typed_array_byte_len(&ctx, &ta).expect("len"), Ok(8));
            ctx.eval::<(), _>("__rabForWrite.resize(2);")
                .expect("shrink rab");
            assert_eq!(
                write_typed_bytes_pure(&ctx, &ta, &[1, 2, 3, 4, 5, 6, 7, 8]).expect("write"),
                Err(BufferError::DetachedOrOob)
            );

            // 2. Detach ArrayBuffer between length check and write.
            let ta2: Value = ctx
                .eval(
                    r#"(() => {
                        const ab = new ArrayBuffer(4);
                        globalThis.__abToDetach = ab;
                        return new Uint8Array(ab);
                    })()"#,
                )
                .expect("ab typed array");
            assert_eq!(typed_array_byte_len(&ctx, &ta2).expect("len2"), Ok(4));
            ctx.eval::<(), _>("structuredClone(__abToDetach, { transfer: [__abToDetach] });")
                .expect("detach");
            assert_eq!(
                write_typed_bytes_pure(&ctx, &ta2, &[9, 8, 7, 6]).expect("write detached"),
                Err(BufferError::DetachedOrOob)
            );
        });
    }
}
