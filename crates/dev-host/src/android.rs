//! Standalone Android APK entry: install the JS loader and bundled plugins.

#[unsafe(no_mangle)]
pub extern "system" fn JNI_OnLoad(_: *mut std::ffi::c_void, _: *mut std::ffi::c_void) -> i32 {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        if impasto::app::android::install_app(
            javascript::program_loader(),
            impasto::PluginBundle::bundled(crate::register),
        ) {
            0x0001_0006
        } else {
            -1
        }
    }))
    .unwrap_or(-1)
}
