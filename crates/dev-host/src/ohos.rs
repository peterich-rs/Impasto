//! Standalone HarmonyOS NEXT (`ohos`) HAP dev-host entry: installs the JS loader,
//! registers bundled first-party plugins, and registers the `"impasto"` N-API module.

#[used]
#[unsafe(link_section = ".init_array")]
static IMPASTO_DEV_HOST_OHOS_INIT: extern "C" fn() = {
    extern "C" fn init() {
        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _ = impasto::app::ohos::install_app(
                javascript::program_loader(),
                impasto::PluginBundle::bundled(crate::register),
            );
            impasto::app::ohos::app_napi::register_module(c"impasto");
        }));
    }
    init
};

/// Explicit N-API v1 initializer symbol retained by `ld.lld` for `libimpasto.so`.
///
/// # Safety
/// `env` and `exports` must be valid N-API handles supplied by `libace_napi.z.so`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn napi_register_module_v1(
    env: impasto::app::ohos::app_napi::napi_env,
    exports: impasto::app::ohos::app_napi::napi_value,
) -> impasto::app::ohos::app_napi::napi_value {
    let _ = impasto::app::ohos::install_app(
        javascript::program_loader(),
        impasto::PluginBundle::bundled(crate::register),
    );
    // SAFETY: `env` and `exports` are valid N-API handles from ArkTS module loading.
    unsafe { impasto::app::ohos::app_napi::init_module(env, exports) }
}
