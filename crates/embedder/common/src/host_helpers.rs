//! Shared FFI panic guards, C-string conversion, external texture naming,
//! and packaged asset loading helpers across platform embedders.

use std::ffi::{CStr, c_char};
use std::fs;
use std::io::ErrorKind;
use std::path::Path;
use std::sync::Arc;

use crate::{ImageError, asset_image_candidates};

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

/// Loads the first matching density-scaled packaged asset under `root`, honoring debug dev overrides.
pub fn load_packaged_asset_bytes(
    root: &Path,
    source: &str,
    scale_bucket: u8,
) -> Option<Result<Arc<[u8]>, ImageError>> {
    for relative in asset_image_candidates(source, scale_bucket) {
        #[cfg(debug_assertions)]
        let path = match crate::dev_channel::asset_override(&relative) {
            crate::dev_channel::AssetOverride::File(path) => path,
            crate::dev_channel::AssetOverride::Removed => continue,
            crate::dev_channel::AssetOverride::Packaged => root.join(&relative),
        };
        #[cfg(not(debug_assertions))]
        let path = root.join(relative);
        match fs::read(&path) {
            Ok(bytes) => return Some(Ok(Arc::from(bytes))),
            Err(error) if error.kind() == ErrorKind::NotFound => {}
            Err(error) => {
                return Some(Err(ImageError::Failed(format!(
                    "failed to read {}: {error}",
                    path.display()
                ))));
            }
        }
    }
    None
}
