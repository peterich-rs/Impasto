//! Direct caller-owned opaque FFI handles for the four-object runtime model.
//!
//! Eliminates process-global `HOSTS` / `WINDOW_SESSIONS` / `SHARED_RUNTIME`
//! static tables across Android, iOS, macOS, and OHOS while remaining safe
//! against re-entrant `close()` during synchronous platform callbacks:
//! every FFI entry clones the `Arc<T>` before invoking user callbacks, so
//! freeing the boxed `Arc<T>` on `close()` only decrements the reference count
//! until the in-flight frame unwinds.

use std::sync::Arc;

/// Boxes an `Arc<T>` into an opaque raw pointer owned by the native host wrapper.
#[inline]
pub fn arc_into_raw<T: ?Sized>(value: Arc<T>) -> *mut Arc<T> {
    Box::into_raw(Box::new(value))
}

/// Clones the `Arc<T>` behind an opaque FFI pointer without taking ownership.
///
/// # Safety
/// `ptr` must be either null or a live pointer previously returned by [`arc_into_raw`]
/// that has not yet been passed to [`arc_take_raw`].
#[expect(
    unsafe_code,
    reason = "clones Arc from caller-owned opaque FFI handle before invoking re-entrant callbacks"
)]
#[inline]
pub unsafe fn arc_clone_raw<T: ?Sized>(ptr: *const Arc<T>) -> Option<Arc<T>> {
    if ptr.is_null() {
        return None;
    }
    // SAFETY: caller guarantees `ptr` is valid until `arc_take_raw` runs on the owning thread.
    Some(Arc::clone(unsafe { &*ptr }))
}

/// Reclaims ownership of the boxed `Arc<T>` previously returned by [`arc_into_raw`].
///
/// # Safety
/// `ptr` must be either null or a live pointer previously returned by [`arc_into_raw`],
/// and must never be used again after this call.
#[expect(
    unsafe_code,
    reason = "reclaims caller-owned Box<Arc<T>> on deterministic close()"
)]
#[inline]
pub unsafe fn arc_take_raw<T: ?Sized>(ptr: *mut Arc<T>) -> Option<Arc<T>> {
    if ptr.is_null() {
        return None;
    }
    // SAFETY: caller transfers unique ownership of the Box created by `arc_into_raw`.
    Some(*unsafe { Box::from_raw(ptr) })
}

/// Encodes an opaque `Arc<T>` handle as a signed 64-bit integer for JNI (`jlong`) and N-API (`BigInt`).
#[inline]
pub fn arc_into_i64<T>(value: Arc<T>) -> i64 {
    arc_into_raw(value).expose_provenance() as i64
}

/// Clones the `Arc<T>` encoded in a signed 64-bit JNI/N-API handle.
///
/// # Safety
/// `handle` must be either `0` or a live handle previously returned by [`arc_into_i64`]
/// that has not yet been passed to [`arc_take_i64`].
#[expect(
    unsafe_code,
    reason = "recovers pointer provenance for JNI/N-API 64-bit handle"
)]
#[inline]
pub unsafe fn arc_clone_i64<T>(handle: i64) -> Option<Arc<T>> {
    if handle == 0 {
        return None;
    }
    let addr = usize::try_from(handle).ok()?;
    let ptr: *const Arc<T> = std::ptr::with_exposed_provenance(addr);
    // SAFETY: caller guarantees `handle` is live until `arc_take_i64`.
    unsafe { arc_clone_raw(ptr) }
}

/// Reclaims ownership of the boxed `Arc<T>` encoded in a signed 64-bit JNI/N-API handle.
///
/// # Safety
/// `handle` must be either `0` or a live handle previously returned by [`arc_into_i64`],
/// and must never be passed again after this call.
#[expect(
    unsafe_code,
    reason = "reclaims caller-owned Box<Arc<T>> from JNI/N-API 64-bit handle"
)]
#[inline]
pub unsafe fn arc_take_i64<T>(handle: i64) -> Option<Arc<T>> {
    if handle == 0 {
        return None;
    }
    let addr = usize::try_from(handle).ok()?;
    let ptr: *mut Arc<T> = std::ptr::with_exposed_provenance_mut(addr);
    // SAFETY: caller transfers unique ownership of the Box created by `arc_into_i64`.
    unsafe { arc_take_raw(ptr) }
}

#[cfg(test)]
#[expect(
    unsafe_code,
    reason = "unit tests exercise raw and i64 opaque FFI handle round-trips"
)]
mod tests {
    use super::*;

    #[test]
    fn raw_and_i64_handles_round_trip_and_survive_reentrant_close() {
        let ptr = arc_into_raw(Arc::new(42u32));
        // SAFETY: `ptr` was just created by `arc_into_raw`.
        let borrowed = unsafe { arc_clone_raw(ptr) }.expect("cloned");
        // Simulate re-entrant close while `borrowed` is still live on the stack.
        // SAFETY: `ptr` is reclaimed once.
        let taken = unsafe { arc_take_raw(ptr) }.expect("taken");
        drop(taken);
        assert_eq!(*borrowed, 42);
        drop(borrowed);

        let handle = arc_into_i64(Arc::new("hello".to_owned()));
        // SAFETY: `handle` was just created by `arc_into_i64`.
        let borrowed = unsafe { arc_clone_i64::<String>(handle) }.expect("cloned i64");
        // SAFETY: `handle` is reclaimed once.
        let taken = unsafe { arc_take_i64::<String>(handle) }.expect("taken i64");
        drop(taken);
        assert_eq!(borrowed.as_str(), "hello");
    }
}
