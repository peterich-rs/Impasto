//! Rust side of the UIKit host. Built as a static library for the iOS app.
#![cfg(target_os = "ios")]

#[allow(
    unsafe_code,
    reason = "C entry points and Objective-C object ownership"
)]
mod bridge;
mod bundle;
#[allow(
    unsafe_code,
    reason = "Metal drawables and the CAMetalLayer ownership lease"
)]
mod surface;

#[cfg(not(feature = "bundled-plugins"))]
static APP_PLUGINS: std::sync::OnceLock<embedder::PluginBundle> = std::sync::OnceLock::new();

pub use embedder::PluginBundle;

/// Installs the linked application plugin bundle at the iOS C ABI boundary.
/// Calling more than once with the same registration is idempotent.
#[cfg(not(feature = "bundled-plugins"))]
pub fn install_plugins(bundle: PluginBundle) -> bool {
    let installed = APP_PLUGINS.get_or_init(|| bundle);
    std::ptr::fn_addr_eq(installed.register, bundle.register)
        && installed.expected == bundle.expected
}

#[cfg(feature = "bundled-plugins")]
pub fn install_plugins(_bundle: PluginBundle) -> bool {
    true
}

#[cfg(not(feature = "bundled-plugins"))]
pub(crate) fn installed_plugins() -> Option<PluginBundle> {
    APP_PLUGINS.get().copied()
}
