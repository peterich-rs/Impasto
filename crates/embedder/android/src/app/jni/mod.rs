//! JNI methods declared by Android's Kotlin NativeBridge.

#![cfg_attr(
    feature = "app-entry",
    allow(
        non_snake_case,
        reason = "the generated application entry forwards the same JNI method names"
    )
)]

use std::ffi::c_char;
use std::ptr::NonNull;
use std::sync::Arc;

use jni::objects::{JObject, JString};
use jni::{Env, EnvUnowned};
use ndk::asset::AssetManager;

use super::AndroidAssets;

mod a11y;
mod dev;
mod ime;
mod input;
mod lifecycle;
mod surface;
mod textures;

#[cfg(debug_assertions)]
#[cfg_attr(
    not(feature = "app-entry"),
    allow(
        unused_imports,
        reason = "re-exported for generated app-entry JNI wrappers"
    )
)]
pub use dev::*;
#[cfg_attr(
    not(feature = "app-entry"),
    allow(
        unused_imports,
        reason = "re-exported for generated app-entry JNI wrappers"
    )
)]
pub use {a11y::*, ime::*, input::*, lifecycle::*, surface::*, textures::*};

unsafe extern "C" {
    fn __android_log_write(priority: i32, tag: *const c_char, text: *const c_char) -> i32;
}

fn java_string(env: &mut Env, value: &JString) -> Result<Option<String>, jni::errors::Error> {
    if value.is_null() {
        Ok(None)
    } else {
        Ok(Some(value.try_to_string(env)?))
    }
}

fn asset_manager(env: &mut Env, assets: &JObject<'_>) -> Result<Arc<AndroidAssets>, String> {
    if assets.is_null() {
        return Err("asset manager was null".to_owned());
    }
    let java = env
        .new_global_ref(assets)
        .map_err(|error| error.to_string())?;
    // SAFETY: NativeBridge supplies a Java AssetManager, retained by the global reference.
    let raw = unsafe { ndk_sys::AAssetManager_fromJava(env.get_raw().cast(), assets.as_raw()) };
    let Some(ptr) = NonNull::new(raw) else {
        return Err("asset manager was null".to_string());
    };
    // SAFETY: ptr came from the AssetManager retained alongside the NDK handle.
    let manager = unsafe { AssetManager::from_ptr(ptr) };
    Ok(Arc::new(AndroidAssets {
        manager,
        _java: java,
    }))
}

/// Logcat before the process subscriber is installed. Later logs go through `tracing`.
pub(super) fn early_log(message: &str) {
    let mut bytes = message.replace('\0', " ").into_bytes();
    bytes.push(0);
    // SAFETY: Both tag (`c"impasto"`) and `bytes` (sanitized of interior NULs and NUL-terminated)
    // are valid C strings for the duration of the call.
    unsafe {
        __android_log_write(6, c"impasto".as_ptr(), bytes.as_ptr().cast());
    }
}

fn with_env<'local, T: Default>(
    env: &mut EnvUnowned<'local>,
    body: impl FnOnce(&mut Env<'local>) -> jni::errors::Result<T>,
) -> T {
    env.with_env(body)
        .resolve::<jni::errors::ThrowRuntimeExAndDefault>()
}

fn jni_guard<T: Default>(work: impl FnOnce() -> T) -> T {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(work)).unwrap_or_default()
}
