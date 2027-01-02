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

/// Validates an inbound OS deep-link URL for length, control characters, and safe scheme.
#[cfg_attr(
    not(target_os = "android"),
    allow(dead_code, reason = "the JNI host is the only caller")
)]
pub(crate) fn validated_deep_link_url(text: Option<&str>) -> Option<String> {
    validated_deep_link_url_with_schemes(text, None)
}

/// Validates an inbound OS deep-link URL with an optional host-configured scheme allowlist
/// by delegating to [`crate::host_helpers::validate_inbound_url_with_schemes`].
#[cfg_attr(
    not(target_os = "android"),
    allow(dead_code, reason = "the JNI host is the only caller")
)]
pub(crate) fn validated_deep_link_url_with_schemes(
    text: Option<&str>,
    allowed_schemes: Option<&[&str]>,
) -> Option<String> {
    crate::host_helpers::validate_inbound_url_with_schemes(text?, allowed_schemes)
        .map(str::to_owned)
}

#[cfg(test)]
mod tests {
    use super::{nonempty_url, validated_deep_link_url, validated_deep_link_url_with_schemes};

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

    #[test]
    fn validates_deep_link_length_controls_and_schemes() {
        assert_eq!(
            validated_deep_link_url(Some("https://app.example/item?a=1")),
            Some("https://app.example/item?a=1".into())
        );
        assert_eq!(
            validated_deep_link_url(Some("https://[::1]:8080/a")),
            Some("https://[::1]:8080/a".into())
        );
        assert_eq!(
            validated_deep_link_url(Some("myapp://open/42")),
            Some("myapp://open/42".into())
        );
        assert_eq!(
            validated_deep_link_url(Some("https://例子.测试/路径?q=%E4%B8%AD%E6%96%87")),
            Some("https://例子.测试/路径?q=%E4%B8%AD%E6%96%87".into())
        );
        assert_eq!(
            validated_deep_link_url(Some("myapp://open/detail?ref=a%20b")),
            Some("myapp://open/detail?ref=a%20b".into())
        );
        for bad in [
            "",
            "   ",
            " https://app.example/item",
            "https://app.example/item ",
            "\nhttps://app.example/item",
            "https://app.example/item\r",
            "\thttps://app.example/item",
            "file:///etc/passwd",
            "content://media/1",
            "javascript:alert(1)",
            "data:text/html,hi",
            "vbscript:msgbox(1)",
            "blob:https://a.example/1",
            "about:blank",
            "intent://scan#Intent;end",
            "android-app://com.example/http/example.com",
            "https://a.example/\nfoo",
            "https://a.example/\u{0085}foo",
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
            assert_eq!(validated_deep_link_url(Some(bad)), None, "{bad:?}");
        }

        let prefix = "https://a.example/";
        let len_4096 = format!("{prefix}{}", "x".repeat(4096 - prefix.len()));
        assert_eq!(len_4096.len(), 4096);
        assert_eq!(validated_deep_link_url(Some(&len_4096)), Some(len_4096));

        let len_8192 = format!("{prefix}{}", "x".repeat(8192 - prefix.len()));
        assert_eq!(len_8192.len(), 8192);
        assert_eq!(validated_deep_link_url(Some(&len_8192)), Some(len_8192));

        let len_8193 = format!("{prefix}{}", "x".repeat(8193 - prefix.len()));
        assert_eq!(len_8193.len(), 8193);
        assert_eq!(validated_deep_link_url(Some(&len_8193)), None);

        let mb_count = (8192 - prefix.len()) / 3;
        let mb_pad = (8192 - prefix.len()) % 3;
        let mb_8192 = format!("{prefix}{}{}", "中".repeat(mb_count), "a".repeat(mb_pad));
        assert_eq!(mb_8192.len(), 8192);
        assert_eq!(
            validated_deep_link_url(Some(&mb_8192)),
            Some(mb_8192.clone())
        );
        let mb_8193 = format!("{mb_8192}a");
        assert_eq!(mb_8193.len(), 8193);
        assert_eq!(validated_deep_link_url(Some(&mb_8193)), None);

        assert_eq!(
            validated_deep_link_url_with_schemes(Some("myapp://open"), Some(&["https", "MyApp"])),
            Some("myapp://open".into())
        );
        assert_eq!(
            validated_deep_link_url_with_schemes(Some("other://open"), Some(&["https", "myapp"])),
            None
        );
        assert_eq!(
            validated_deep_link_url_with_schemes(
                Some("javascript:alert(1)"),
                Some(&["javascript"])
            ),
            None
        );
        assert_eq!(
            validated_deep_link_url_with_schemes(
                Some("android-app://com.example/http/example.com"),
                Some(&["android-app"])
            ),
            None
        );
    }
}

#[cfg(target_os = "android")]
pub use crate::PluginBundle;

#[cfg(target_os = "android")]
static APP_PLUGINS: std::sync::OnceLock<PluginBundle> = std::sync::OnceLock::new();

#[cfg(target_os = "android")]
pub fn install_plugins(bundle: PluginBundle) -> bool {
    let installed = APP_PLUGINS.get_or_init(|| bundle);
    std::ptr::fn_addr_eq(installed.register, bundle.register)
        && installed.expected == bundle.expected
}

#[cfg(target_os = "android")]
pub(crate) fn installed_plugins() -> Option<PluginBundle> {
    APP_PLUGINS.get().copied()
}

#[cfg(target_os = "android")]
#[doc(hidden)]
pub mod app_jni {
    pub use crate::android::app::jni::*;
    pub use jni;
    pub use jni::{
        EnvUnowned,
        objects::{JDoubleArray, JIntArray, JObject, JObjectArray, JString},
        sys::{jboolean, jint, jlong},
    };
}
