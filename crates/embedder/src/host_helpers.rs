//! Shared FFI panic guards, C-string conversion, and external texture naming helpers.

use std::ffi::{CStr, c_char};

/// Runs an FFI entrypoint inside `catch_unwind`, returning `T::default()` on panic.
pub fn ffi_guard<T: Default>(work: impl FnOnce() -> T) -> T {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(work)).unwrap_or_default()
}

/// Runs an FFI entrypoint inside `catch_unwind`, returning `default` on panic.
pub fn ffi_guard_with<T>(default: T, work: impl FnOnce() -> T) -> T {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(work)).unwrap_or(default)
}

/// Copies a caller-owned NUL-terminated UTF-8 C string before returning across FFI.
///
/// # Safety
/// If `ptr` is non-null, it must point to a valid NUL-terminated C string for the duration of this call.
#[expect(
    unsafe_code,
    reason = "converts borrowed FFI C string pointers to Rust String"
)]
pub unsafe fn c_str_to_string(ptr: *const c_char) -> Option<String> {
    if ptr.is_null() {
        return None;
    }
    // SAFETY: the caller guarantees a valid NUL-terminated C string for this call.
    unsafe { CStr::from_ptr(ptr) }
        .to_str()
        .ok()
        .map(str::to_owned)
}

/// Validates a host external texture name and returns its `"external:<name>"` source key.
pub fn external_texture_source(name: &str) -> Option<String> {
    if name.is_empty() || name.len() > 128 || name.chars().any(char::is_control) {
        return None;
    }
    Some(format!("external:{name}"))
}
