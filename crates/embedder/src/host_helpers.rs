//! Shared FFI panic guards, C-string conversion, and external texture naming helpers.

use std::ffi::{CStr, c_char};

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

/// Maximum allowed UTF-8 byte length for an inbound OS or host URL.
pub const MAX_INBOUND_URL_BYTES: usize = 8192;

/// Dangerous URL schemes unconditionally rejected on all inbound host/engine boundaries.
pub const FORBIDDEN_INBOUND_SCHEMES: &[&str] = &[
    "javascript",
    "data",
    "file",
    "vbscript",
    "blob",
    "about",
    "content",
    "intent",
    "android-app",
];

fn has_raw_http_host(after_scheme: &str) -> bool {
    let Some(rest) = after_scheme.strip_prefix("//") else {
        return false;
    };
    let authority = rest.split(['/', '\\', '?', '#']).next().unwrap_or("");
    let host_port = authority
        .rsplit_once('@')
        .map_or(authority, |(_, right)| right);
    if let Some(after_bracket) = host_port.strip_prefix('[') {
        let Some((ipv6, suffix)) = after_bracket.split_once(']') else {
            return false;
        };
        return !ipv6.is_empty() && (suffix.is_empty() || suffix.starts_with(':'));
    }
    !host_port.split(':').next().unwrap_or("").is_empty()
}

/// Validates a raw inbound URL using the canonical host/engine parser contract.
///
/// Strict raw-input contract (never trims before accepting): rejects empty strings,
/// payloads exceeding [`MAX_INBOUND_URL_BYTES`] (8192 UTF-8 bytes), leading or trailing
/// whitespace, any ASCII or Unicode control character, raw unescaped backslashes (`\`),
/// missing/invalid RFC 3986 schemes, dangerous schemes (taking precedence over
/// `allowed_schemes`), URLs rejected by `url::Url::parse` (including invalid ports,
/// malformed IPv6 brackets, or invalid host characters), and `http`/`https` URLs without
/// an explicit raw authority host.
pub fn validate_inbound_url_with_schemes<'a>(
    url: &'a str,
    allowed_schemes: Option<&[&str]>,
) -> Option<&'a str> {
    if url.is_empty()
        || url.len() > MAX_INBOUND_URL_BYTES
        || url.trim() != url
        || url.contains('\\')
        || url.bytes().any(|b| b < 0x20 || b == 0x7f)
        || url.chars().any(char::is_control)
    {
        return None;
    }
    let (scheme, rest) = url.split_once(':')?;
    let mut chars = scheme.chars();
    let first = chars.next()?;
    if !first.is_ascii_alphabetic()
        || !chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '.' | '-'))
    {
        return None;
    }
    if FORBIDDEN_INBOUND_SCHEMES
        .iter()
        .any(|forbidden| scheme.eq_ignore_ascii_case(forbidden))
    {
        return None;
    }
    let parsed = url::Url::parse(url).ok()?;
    if matches!(parsed.scheme(), "http" | "https")
        && (!parsed.has_host() || !has_raw_http_host(rest))
    {
        return None;
    }
    if let Some(allowlist) = allowed_schemes
        && !allowlist.iter().any(|s| s.eq_ignore_ascii_case(scheme))
    {
        return None;
    }
    Some(url)
}

/// Validates a raw inbound URL without an explicit scheme allowlist.
pub fn validate_inbound_url(url: &str) -> Option<&str> {
    validate_inbound_url_with_schemes(url, None)
}

#[cfg(test)]
mod tests {
    use super::{MAX_INBOUND_URL_BYTES, validate_inbound_url, validate_inbound_url_with_schemes};

    #[test]
    fn inbound_url_enforces_shared_parser_contract() {
        for valid in [
            "https://example.com/item?id=1#top",
            "https://[::1]:8443/detail",
            "https://例子.测试/路径?q=%E4%B8%AD%E6%96%87",
            "myapp://open/detail?ref=a%20b",
            "mailto:user@example.com",
        ] {
            assert_eq!(validate_inbound_url(valid), Some(valid), "valid: {valid}");
        }

        for invalid in [
            "",
            " https://example.com",
            "https://example.com ",
            "\u{00A0}https://example.com",
            "https://example.com/\r\n",
            "https://example.com/\u{0085}",
            "javascript:alert(1)",
            "JavaScript:alert(1)",
            "data:text/html,<h1>x</h1>",
            "file:///etc/passwd",
            "vbscript:msgbox(1)",
            "blob:https://example.com/1",
            "about:blank",
            "content://com.example/item",
            "intent://scan/#Intent;end",
            "android-app://com.example.app",
            "https:///path",
            "http:///path",
            "https:/path",
            "https://:8080/path",
            "https://user@/path",
            "https://[]/path",
            "https://\\example.com/path",
            "https://example.org\\path",
            "myapp://open\\item",
            "https://example.org:bad/",
            "https://example.org:99999/",
            "https://[not-ipv6]/",
            "https://[::1::2]/",
            "https://exa mple.com/",
        ] {
            assert_eq!(validate_inbound_url(invalid), None, "invalid: {invalid:?}");
        }

        let exact = format!(
            "https://example.com/{}",
            "a".repeat(MAX_INBOUND_URL_BYTES - 20)
        );
        assert_eq!(exact.len(), MAX_INBOUND_URL_BYTES);
        assert_eq!(validate_inbound_url(&exact), Some(exact.as_str()));
        let too_long = format!("{exact}b");
        assert_eq!(validate_inbound_url(&too_long), None);

        assert_eq!(
            validate_inbound_url_with_schemes(
                "javascript:alert(1)",
                Some(&["javascript", "https"])
            ),
            None
        );
        assert_eq!(
            validate_inbound_url_with_schemes("myapp://open", Some(&["https"])),
            None
        );
        assert_eq!(
            validate_inbound_url_with_schemes("myapp://open", Some(&["MYAPP"])),
            Some("myapp://open")
        );
    }
}
