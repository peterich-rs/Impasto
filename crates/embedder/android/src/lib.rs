//! Android host. The platform thread is Android's main thread. The render thread owns the engine.

#![allow(
    unsafe_code,
    reason = "JNI, ANativeWindow, and the NDK are called from this crate"
)]

#[cfg_attr(
    not(target_os = "android"),
    allow(dead_code, reason = "the JNI host is the only caller")
)]
mod a11y;
#[cfg_attr(
    not(target_os = "android"),
    allow(dead_code, reason = "the JNI host is the only caller")
)]
mod insets;
#[cfg_attr(
    not(target_os = "android"),
    allow(dead_code, reason = "the JNI host is the only caller")
)]
mod motion;
#[cfg_attr(
    not(target_os = "android"),
    allow(dead_code, reason = "the JNI host is the only caller")
)]
mod textinput;

#[cfg(any(target_os = "android", test))]
mod adpf;
#[cfg(target_os = "android")]
mod app;
#[cfg(target_os = "android")]
mod decode;
#[cfg(target_os = "android")]
mod main_runner;
#[cfg(target_os = "android")]
mod surface;
#[cfg(any(target_os = "android", test))]
mod vsync;

/// Trimmed Intent data. Missing or empty is not a launch URL.
#[cfg_attr(
    not(target_os = "android"),
    allow(dead_code, reason = "the JNI host is the only caller")
)]
pub(crate) fn nonempty_url(text: Option<&str>) -> Option<String> {
    let text = text?.trim();
    if text.is_empty() {
        None
    } else {
        Some(text.to_owned())
    }
}

#[cfg(test)]
mod tests {
    use super::nonempty_url;

    #[test]
    fn skips_missing_and_empty() {
        assert_eq!(nonempty_url(None), None);
        assert_eq!(nonempty_url(Some("")), None);
        assert_eq!(nonempty_url(Some("  ")), None);
        assert_eq!(
            nonempty_url(Some("https://app.example/item")),
            Some("https://app.example/item".into())
        );
        assert_eq!(
            nonempty_url(Some(" file:///tmp/a ")),
            Some("file:///tmp/a".into())
        );
    }
}

#[cfg(all(target_os = "android", feature = "app-entry"))]
pub use embedder::PluginBundle;

#[cfg(all(target_os = "android", feature = "app-entry"))]
static APP_PLUGINS: std::sync::OnceLock<embedder::PluginBundle> = std::sync::OnceLock::new();

#[cfg(all(target_os = "android", feature = "app-entry"))]
pub fn install_plugins(bundle: embedder::PluginBundle) -> bool {
    let installed = APP_PLUGINS.get_or_init(|| bundle);
    std::ptr::fn_addr_eq(installed.register, bundle.register)
        && installed.expected == bundle.expected
}

#[cfg(all(target_os = "android", feature = "app-entry"))]
pub(crate) fn installed_plugins() -> Option<embedder::PluginBundle> {
    APP_PLUGINS.get().copied()
}

#[cfg(all(target_os = "android", feature = "app-entry"))]
#[doc(hidden)]
pub mod app_jni {
    pub use crate::app::entrypoints::*;
    pub use jni;
    pub use jni::{
        EnvUnowned,
        objects::{JDoubleArray, JIntArray, JObject, JObjectArray, JString},
        sys::{jboolean, jint, jlong},
    };
}
