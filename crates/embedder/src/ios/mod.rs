//! Rust side of the UIKit host. Built as a static library for the iOS app.
#![cfg(target_os = "ios")]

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

pub use crate::PluginBundle;

static APP_PLUGINS: std::sync::OnceLock<PluginBundle> = std::sync::OnceLock::new();

/// Installs the linked application plugin bundle at the iOS C ABI boundary.
/// Calling more than once with the same registration is idempotent.
pub fn install_plugins(bundle: PluginBundle) -> bool {
    let installed = APP_PLUGINS.get_or_init(|| bundle);
    std::ptr::fn_addr_eq(installed.register, bundle.register)
        && installed.expected == bundle.expected
}

pub(crate) fn installed_plugins() -> Option<PluginBundle> {
    APP_PLUGINS.get().copied()
}

/// Validates an inbound iOS URL by delegating to
/// [`crate::host_helpers::validate_inbound_url_with_schemes`].
pub(crate) fn validated_inbound_url(
    text: Option<&str>,
    allowed_schemes: Option<&[&str]>,
) -> Option<String> {
    crate::host_helpers::validate_inbound_url_with_schemes(text?, allowed_schemes)
        .map(str::to_owned)
}

#[cfg(test)]
mod tests {
    use super::validated_inbound_url;

    #[test]
    fn validates_shared_inbound_url_vectors() {
        for valid in [
            "https://[::1]:8443/detail",
            "https://例子.测试/路径?q=%E4%B8%AD%E6%96%87",
            "myapp://open/detail?ref=a%20b",
        ] {
            assert_eq!(
                validated_inbound_url(Some(valid), None).as_deref(),
                Some(valid)
            );
        }
        for invalid in [
            "https://example.org:bad/",
            "https://example.org:99999/",
            "https://[not-ipv6]/",
            "https://[::1::2]/",
            "https://\\example.com/path",
            "https://[]/path",
            "https://exa mple.com/",
            "javascript:alert(1)",
            "android-app://com.example/http/example.com",
        ] {
            assert_eq!(validated_inbound_url(Some(invalid), None), None);
        }
    }
}
