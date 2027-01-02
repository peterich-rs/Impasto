//! HarmonyOS NEXT / OpenHarmony (`ohos`) host.
//!
//! The platform thread is the ArkTS UI main thread. The render thread owns the engine,
//! Vulkan/EGL swapchain, and Skia surface. `OH_NativeXComponent`'s `OnSurfaceDestroyed`
//! waits synchronously for the render thread to retire the `OHNativeWindow*`.

#![allow(
    unsafe_code,
    reason = "N-API, XComponent, NativeVSync, RawFile, InputMethod, and OHOS NDK C APIs are called from this module"
)]

#[cfg_attr(
    not(target_env = "ohos"),
    allow(
        dead_code,
        reason = "the OHOS N-API host is the only production caller"
    )
)]
pub(crate) mod a11y;
#[cfg(any(target_env = "ohos", test))]
#[cfg_attr(
    not(target_env = "ohos"),
    allow(
        dead_code,
        reason = "the OHOS N-API host is the only production caller"
    )
)]
pub(crate) mod consumer_texture;
#[cfg(target_env = "ohos")]
pub(crate) mod display_mgr;
#[cfg(any(target_env = "ohos", test))]
#[cfg_attr(
    not(target_env = "ohos"),
    allow(
        dead_code,
        reason = "the OHOS N-API host is the only production caller"
    )
)]
pub(crate) mod experimental;
#[cfg_attr(
    not(target_env = "ohos"),
    allow(
        dead_code,
        reason = "the OHOS N-API host is the only production caller"
    )
)]
pub(crate) mod ime;
#[cfg_attr(
    not(target_env = "ohos"),
    allow(
        dead_code,
        reason = "the OHOS N-API host is the only production caller"
    )
)]
pub(crate) mod input;
#[cfg(target_env = "ohos")]
pub(crate) mod media_camera;
#[cfg(target_env = "ohos")]
pub(crate) mod native_plugins;
#[cfg(any(target_env = "ohos", test))]
#[cfg_attr(
    not(target_env = "ohos"),
    allow(
        dead_code,
        reason = "the OHOS N-API host is the only production caller"
    )
)]
pub(crate) mod ndk;
#[cfg(target_env = "ohos")]
pub(crate) mod platform_view_sync;
#[cfg(target_env = "ohos")]
pub(crate) mod purgeable;
#[cfg(any(target_env = "ohos", test))]
#[cfg_attr(
    not(target_env = "ohos"),
    allow(
        dead_code,
        reason = "the OHOS N-API host is the only production caller"
    )
)]
pub(crate) mod vsync;

#[cfg(target_env = "ohos")]
mod assets;
#[cfg(target_env = "ohos")]
mod bridge;
#[cfg(target_env = "ohos")]
mod host;
#[cfg(target_env = "ohos")]
mod main_runner;
#[cfg(target_env = "ohos")]
pub(crate) mod napi;
#[cfg(target_env = "ohos")]
mod surface;
#[cfg(target_env = "ohos")]
pub(crate) mod sys;

/// Validates an inbound HarmonyOS Want URI by delegating to
/// [`crate::host_helpers::validate_inbound_url_with_schemes`].
#[cfg_attr(
    not(target_env = "ohos"),
    allow(
        dead_code,
        reason = "the OHOS N-API host is the only production caller"
    )
)]
pub(crate) fn validated_inbound_url(
    text: Option<&str>,
    allowed_schemes: Option<&[&str]>,
) -> Option<String> {
    crate::host_helpers::validate_inbound_url_with_schemes(text?, allowed_schemes)
        .map(str::to_owned)
}

/// Trimmed Want URI. Missing or empty is not a launch URL.
#[cfg_attr(
    not(target_env = "ohos"),
    allow(
        dead_code,
        reason = "the OHOS N-API host is the only production caller"
    )
)]
pub(crate) fn nonempty_url(text: Option<&str>) -> Option<String> {
    let text = text?.trim();
    if text.is_empty() {
        None
    } else {
        Some(text.to_owned())
    }
}

/// Convert physical pixels to logical scene points using display density (`vp`).
#[cfg_attr(
    not(target_env = "ohos"),
    allow(
        dead_code,
        reason = "the OHOS N-API host is the only production caller"
    )
)]
pub(crate) fn scene_point(x_px: f32, y_px: f32, density: f32) -> Option<(f32, f32)> {
    if !(density.is_finite() && density > 0.0) {
        return None;
    }
    let x = x_px / density;
    let y = y_px / density;
    (x.is_finite() && y.is_finite()).then_some((x, y))
}

/// Convert physical pixel insets to logical scene points.
#[cfg_attr(
    not(target_env = "ohos"),
    allow(
        dead_code,
        reason = "the OHOS N-API host is the only production caller"
    )
)]
pub(crate) fn insets_in_points(
    left: i32,
    top: i32,
    right: i32,
    bottom: i32,
    density: f32,
) -> Option<(f32, f32, f32, f32)> {
    let (left, top) = scene_point(left as f32, top as f32, density)?;
    let (right, bottom) = scene_point(right as f32, bottom as f32, density)?;
    (left >= 0.0 && top >= 0.0 && right >= 0.0 && bottom >= 0.0)
        .then_some((left, top, right, bottom))
}

/// Validate a relative packaged script path from Want parameters.
#[cfg_attr(
    not(target_env = "ohos"),
    allow(
        dead_code,
        reason = "the OHOS N-API host is the only production caller"
    )
)]
pub(crate) fn script_asset_path(extra: &str) -> Option<String> {
    if extra.is_empty() || extra.starts_with('/') || extra.contains('\\') {
        return None;
    }
    if extra
        .split('/')
        .any(|part| part.is_empty() || part == "." || part == "..")
    {
        return None;
    }
    Some(extra.to_owned())
}

#[cfg(target_env = "ohos")]
pub use crate::PluginBundle;

#[cfg(target_env = "ohos")]
static APP_PLUGINS: std::sync::OnceLock<PluginBundle> = std::sync::OnceLock::new();

#[cfg(target_env = "ohos")]
pub fn install_plugins(bundle: PluginBundle) -> bool {
    let installed = APP_PLUGINS.get_or_init(|| bundle);
    std::ptr::fn_addr_eq(installed.register, bundle.register)
        && installed.expected == bundle.expected
}

#[cfg(target_env = "ohos")]
pub(crate) fn installed_plugins() -> Option<PluginBundle> {
    APP_PLUGINS.get().copied()
}

/// Exported entrypoints for generated HarmonyOS `entry-ohos` cdylib crates.
#[cfg(target_env = "ohos")]
#[doc(hidden)]
pub mod app_napi {
    pub use crate::ohos::napi::{init_module, register_module};
    pub use crate::ohos::sys::{napi_env, napi_value};
}

#[cfg(test)]
mod tests {
    use super::{
        insets_in_points, nonempty_url, scene_point, script_asset_path, validated_inbound_url,
    };

    #[test]
    fn skips_missing_and_empty_urls() {
        assert_eq!(nonempty_url(None), None);
        assert_eq!(nonempty_url(Some("")), None);
        assert_eq!(nonempty_url(Some("   ")), None);
        assert_eq!(
            nonempty_url(Some(" impasto://detail/42 ")),
            Some("impasto://detail/42".to_owned())
        );
    }

    #[test]
    fn validates_inbound_url_length_controls_and_schemes() {
        assert_eq!(validated_inbound_url(None, None), None);
        assert_eq!(validated_inbound_url(Some(""), None), None);
        assert_eq!(validated_inbound_url(Some("   "), None), None);
        assert_eq!(
            validated_inbound_url(Some(" https://example.com/path "), None),
            None
        );
        assert_eq!(
            validated_inbound_url(Some("\nhttps://example.com/path"), None),
            None
        );
        assert_eq!(
            validated_inbound_url(Some("https://example.com/path\r"), None),
            None
        );
        assert_eq!(
            validated_inbound_url(Some("\thttps://example.com/path"), None),
            None
        );
        assert_eq!(
            validated_inbound_url(Some("impasto://detail/42"), Some(&["https", "IMPASTO"])),
            Some("impasto://detail/42".to_owned())
        );
        assert_eq!(
            validated_inbound_url(Some("other://detail/42"), Some(&["https", "impasto"])),
            None
        );
        assert_eq!(
            validated_inbound_url(Some("https://例子.测试/路径?q=%E4%B8%AD%E6%96%87"), None),
            Some("https://例子.测试/路径?q=%E4%B8%AD%E6%96%87".to_owned())
        );
        assert_eq!(
            validated_inbound_url(Some("myapp://open/detail?ref=a%20b"), None),
            Some("myapp://open/detail?ref=a%20b".to_owned())
        );
        for blocked in [
            "javascript:alert(1)",
            "data:text/html,hi",
            "file:///etc/passwd",
            "vbscript:msgbox(1)",
            "blob:https://example.com/1",
            "about:blank",
            "content://media/1",
            "intent://scan#Intent;end",
            "android-app://com.example/http/example.com",
            "https://example.com/\r\ninjected",
            "https://example.com/\u{0085}injected",
            "https://",
            "https:///path",
            "https://:8080/path",
            "https://user@/path",
            "https://[]/path",
            "https://\\example.com/path",
            "https://example.org:bad/",
            "https://example.org:99999/",
            "https://[not-ipv6]/",
            "https://[::1::2]/",
            "https://exa mple.com/",
            "no-scheme",
            "1bad://open",
        ] {
            assert_eq!(
                validated_inbound_url(Some(blocked), None),
                None,
                "{blocked}"
            );
        }
        assert_eq!(
            validated_inbound_url(Some("javascript:alert(1)"), Some(&["javascript"])),
            None
        );
        assert_eq!(
            validated_inbound_url(
                Some("android-app://com.example/http/example.com"),
                Some(&["android-app"])
            ),
            None
        );
        let prefix = "https://example.com/";
        let len_4096 = format!("{prefix}{}", "a".repeat(4096 - prefix.len()));
        assert_eq!(len_4096.len(), 4096);
        assert_eq!(validated_inbound_url(Some(&len_4096), None), Some(len_4096));

        let len_8192 = format!("{prefix}{}", "a".repeat(8192 - prefix.len()));
        assert_eq!(len_8192.len(), 8192);
        assert_eq!(validated_inbound_url(Some(&len_8192), None), Some(len_8192));

        let len_8193 = format!("{prefix}{}", "a".repeat(8193 - prefix.len()));
        assert_eq!(len_8193.len(), 8193);
        assert_eq!(validated_inbound_url(Some(&len_8193), None), None);

        let mb_8192 = format!("{prefix}{}", "中".repeat((8192 - prefix.len()) / 3));
        assert_eq!(mb_8192.len(), 8192);
        assert_eq!(
            validated_inbound_url(Some(&mb_8192), None),
            Some(mb_8192.clone())
        );
        let mb_8193 = format!("{mb_8192}a");
        assert_eq!(mb_8193.len(), 8193);
        assert_eq!(validated_inbound_url(Some(&mb_8193), None), None);
    }

    #[test]
    fn converts_pixels_and_insets_with_density() {
        assert_eq!(
            scene_point(1260.0, 2720.0, 3.0),
            Some((420.0, 2720.0 / 3.0))
        );
        assert_eq!(scene_point(100.0, 100.0, 0.0), None);
        assert_eq!(
            insets_in_points(0, 120, 0, 84, 3.0),
            Some((0.0, 40.0, 0.0, 28.0))
        );
        assert_eq!(insets_in_points(-1, 0, 0, 0, 3.0), None);
    }

    #[test]
    fn script_paths_reject_traversal() {
        assert_eq!(script_asset_path("app.bin").as_deref(), Some("app.bin"));
        assert_eq!(
            script_asset_path("sub/main.js").as_deref(),
            Some("sub/main.js")
        );
        assert_eq!(script_asset_path("../app.js"), None);
        assert_eq!(script_asset_path("/app.js"), None);
        assert_eq!(script_asset_path("a\\b.js"), None);
    }
}
