//! Rust side of the UIKit host. Built as a static library for the iOS app.
#![cfg(target_os = "ios")]

#[expect(
    unsafe_code,
    reason = "QuickJS loads trusted compiler output from the installed bundle"
)]
mod bundle;
#[expect(
    unsafe_code,
    reason = "Core Animation overlay layers and Metal drawable leases"
)]
mod compositor;
#[expect(
    unsafe_code,
    reason = "ImageIO and Core Graphics require native handles and bitmap buffers"
)]
mod decode;
mod dev;
mod events;
#[expect(
    unsafe_code,
    reason = "iOS C ABI entry points and borrowed foreign buffers"
)]
mod ffi;
#[expect(
    unsafe_code,
    reason = "host handle table and sandbox pipeline cache directory"
)]
mod host;
mod input;
mod services;
#[expect(
    unsafe_code,
    reason = "Metal drawables and the CAMetalLayer ownership retain"
)]
mod surface;
#[expect(
    unsafe_code,
    reason = "external Metal texture import and foreign release guard"
)]
mod textures;
mod vsync;

pub use embedder::PluginBundle;

#[cfg(not(feature = "bundled-plugins"))]
static APP_PLUGINS: std::sync::OnceLock<PluginBundle> = std::sync::OnceLock::new();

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
