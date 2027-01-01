//! Inbound deep links and validated outbound URLs.

use std::pin::pin;
use std::sync::Mutex;

use futures_channel::mpsc;
use futures_util::{StreamExt as _, future};
use impasto::os::{NativePlugin, NativePluginError};
use impasto::{
    CancelToken, ImpastoError, ImpastoEvents, ImpastoType, PluginContext, PluginInitError,
    PluginRegistrar, Subscription, TypedSink,
};
use serde::Serialize;
use url::Url;

#[derive(Debug, ImpastoError)]
#[impasto(
    scope = "linking",
    codes("host-unavailable", "cannot-open"),
    fallback = "platform"
)]
enum LinkError {
    #[impasto(transparent)]
    Native(NativePluginError),
    Custom(&'static str, String),
}

impl LinkError {
    fn new(code: &'static str, message: impl Into<String>) -> Self {
        Self::Custom(code, message.into())
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, ImpastoType, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
enum OpenUrlMode {
    #[default]
    External,
    InAppBrowser,
}

#[derive(Clone, Copy, Debug, ImpastoType, Serialize)]
#[serde(rename_all = "camelCase")]
enum DismissButtonStyle {
    Done,
    Close,
    Cancel,
}

#[derive(Debug, Default, ImpastoType, Serialize)]
#[serde(rename_all = "camelCase")]
struct OpenUrlOptions {
    mode: Option<OpenUrlMode>,
    toolbar_color: Option<String>,
    dismiss_button_style: Option<DismissButtonStyle>,
}

#[derive(Serialize)]
struct OpenUrl<'a> {
    url: &'a str,
    options: OpenUrlOptions,
}

const MAX_URL_BYTES: usize = 8192;
const FORBIDDEN_SCHEMES: &[&str] = &[
    "file",
    "javascript",
    "data",
    "vbscript",
    "content",
    "intent",
    "android-app",
    "blob",
    "about",
];

fn has_http_host(after_scheme: &str) -> bool {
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

fn validate(input: &str, mode: OpenUrlMode) -> Result<Url, LinkError> {
    if input.is_empty()
        || input.len() > MAX_URL_BYTES
        || input.trim() != input
        || input.contains('\\')
        || input.bytes().any(|b| b < 0x20 || b == 0x7f)
        || input.chars().any(char::is_control)
    {
        return Err(LinkError::new(
            "invalid-url",
            "URLs must be non-empty, within 8192 bytes, and have no edge whitespace, backslashes, or control characters",
        ));
    }
    let Some((raw_scheme, rest)) = input.split_once(':') else {
        return Err(LinkError::new("invalid-url", "URL is missing a scheme"));
    };
    let mut scheme_chars = raw_scheme.chars();
    let valid_scheme = scheme_chars.next().is_some_and(|c| c.is_ascii_alphabetic())
        && scheme_chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '.' | '-'));
    if !valid_scheme {
        return Err(LinkError::new("invalid-url", "URL has an invalid scheme"));
    }
    if FORBIDDEN_SCHEMES
        .iter()
        .any(|forbidden| raw_scheme.eq_ignore_ascii_case(forbidden))
    {
        return Err(LinkError::new(
            "unsupported-scheme",
            "this URL scheme cannot be opened",
        ));
    }
    let url =
        Url::parse(input).map_err(|error| LinkError::new("invalid-url", error.to_string()))?;
    match url.scheme() {
        "http" | "https" if !url.has_host() || !has_http_host(rest) => {
            Err(LinkError::new("invalid-url", "a web URL requires a host"))
        }
        "http" | "https" => Ok(url),
        _ if mode == OpenUrlMode::InAppBrowser => Err(LinkError::new(
            "unsupported-scheme",
            "the in-app browser accepts HTTP or HTTPS URLs",
        )),
        _ => Ok(url),
    }
}

/// Validates an inbound deep-link URL before surfacing it to JS listeners or plugins.
///
/// Rejects empty strings, payloads over 8192 UTF-8 bytes, edge whitespace, raw unescaped
/// backslashes (`\`), ASCII/Unicode control characters, missing/invalid RFC 3986 schemes,
/// hostless `http`/`https` URLs, and dangerous schemes (`javascript`, `data`, `file`,
/// `vbscript`, `blob`, `about`, `content`, `intent`, `android-app`). When `allowed_schemes`
/// is `Some`, only listed schemes are permitted (forbidden schemes remain blocked regardless).
pub fn validate_inbound_url(input: &str, allowed_schemes: Option<&[&str]>) -> Option<String> {
    let url = validate(input, OpenUrlMode::External).ok()?;
    let scheme = url.scheme();
    if let Some(allowlist) = allowed_schemes
        && !allowlist.iter().any(|s| s.eq_ignore_ascii_case(scheme))
    {
        return None;
    }
    Some(input.to_owned())
}

#[derive(ImpastoEvents)]
enum LinkEvent {
    Url { url: String },
}

#[impasto::module(name = "Linking", specifier = "@impasto/linking/native", object = true, init = init, events = LinkEvent)]
struct LinkingPlugin {
    context: PluginContext,
    native: NativePlugin,
    _subscription: Subscription,
}

impl LinkingPlugin {
    fn init(ctx: &PluginContext) -> Result<Self, PluginInitError> {
        let events = ctx.emitter::<LinkEvent>();
        let subscription = ctx.on_open_url(move |url| {
            if let Some(url) = validate_inbound_url(url, None) {
                let _ = events.emit(LinkEvent::Url { url });
            }
        });
        Ok(Self {
            context: ctx.clone(),
            native: NativePlugin::new(ctx, "@impasto/linking"),
            _subscription: subscription,
        })
    }
}

#[impasto::export]
impl LinkingPlugin {
    pub fn is_linking_host_available(&self) -> bool {
        self.native.is_hosted()
    }

    #[impasto::method(rename = "getInitialURL")]
    pub fn get_initial_url(&self) -> Option<String> {
        self.context
            .initial_url()
            .and_then(|url| validate_inbound_url(url, None))
    }

    #[impasto::method(rename = "canOpenURL")]
    pub async fn can_open_url(&self, url: String) -> Result<bool, LinkError> {
        let url = validate(&url, OpenUrlMode::External)?;
        if !self.native.is_hosted() {
            return Ok(false);
        }
        #[cfg(target_os = "macos")]
        if !self.native.has_channel() {
            return self
                .context
                .runtime()
                .spawn_main(move || open_appkit(url.as_str(), false))
                .await
                .map_err(|error| LinkError::new("host-unavailable", error.to_string()));
        }
        Ok(self.native.request("canOpen", &url.as_str()).await?)
    }

    #[impasto::method(rename = "openURL", awaits_user)]
    pub async fn open_url(
        &self,
        url: String,
        options: Option<OpenUrlOptions>,
    ) -> Result<bool, LinkError> {
        let options = options.unwrap_or_default();
        let url = validate(&url, options.mode.unwrap_or_default())?;
        if options.toolbar_color.as_ref().is_some_and(|value| {
            value.len() != 7
                || !value.starts_with('#')
                || !value.as_bytes()[1..].iter().all(u8::is_ascii_hexdigit)
        }) {
            return Err(LinkError::new(
                "invalid-url",
                "toolbarColor must use #RRGGBB",
            ));
        }
        #[cfg(target_os = "macos")]
        if self.native.is_hosted() && !self.native.has_channel() {
            return self
                .context
                .runtime()
                .spawn_main(move || open_appkit(url.as_str(), true))
                .await
                .map_err(|error| LinkError::new("host-unavailable", error.to_string()));
        }
        Ok(self
            .native
            .request(
                "open",
                &OpenUrl {
                    url: url.as_str(),
                    options,
                },
            )
            .await?)
    }

    pub async fn watch_urls(
        &self,
        mut sink: TypedSink<String>,
        cancel: CancelToken,
    ) -> Result<(), LinkError> {
        let (sender, mut receiver) = mpsc::channel(16);
        let sender = Mutex::new(sender);
        let _subscription = self.context.on_open_url(move |url| {
            let Some(url) = validate_inbound_url(url, None) else {
                return;
            };
            if let Ok(mut sender) = sender.lock()
                && let Err(error) = sender.try_send(url)
                && error.is_full()
            {
                impasto::tracing::warn!("deep-link stream is full");
            }
        });
        let forward = async {
            while let Some(url) = receiver.next().await {
                if sink.send(url).await.is_err() {
                    break;
                }
            }
        };
        future::select(pin!(forward), pin!(cancel.cancelled())).await;
        Ok(())
    }
}

#[cfg(target_os = "macos")]
fn open_appkit(url: &str, open: bool) -> bool {
    use objc2_app_kit::NSWorkspace;
    use objc2_foundation::{NSString, NSURL};

    NSURL::URLWithString(&NSString::from_str(url)).is_some_and(|url| {
        let workspace = NSWorkspace::sharedWorkspace();
        if open {
            workspace.openURL(&url)
        } else {
            workspace.URLForApplicationToOpenURL(&url).is_some()
        }
    })
}

/// Registers the application URL bindings.
pub fn register(registrar: &mut PluginRegistrar) {
    registrar.add(LinkingPlugin::plugin());
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn outbound_validation_rejects_local_and_script_url_schemes() {
        for input in [
            "file:///tmp/test",
            "javaScript:alert(1)",
            "content://foo",
            "intent://scan#Intent;end",
            "android-app://com.example/http/example.com",
            "data:text/plain,x",
            "vbscript:msgbox(1)",
            "blob:https://example.com/id",
            "about:blank",
        ] {
            assert_eq!(
                validate(input, OpenUrlMode::External).unwrap_err().code(),
                "unsupported-scheme"
            );
        }
        assert_eq!(
            validate("https://", OpenUrlMode::External)
                .unwrap_err()
                .code(),
            "invalid-url"
        );
        assert!(validate("demo://callback", OpenUrlMode::External).is_ok());
        assert!(validate("demo://callback", OpenUrlMode::InAppBrowser).is_err());
    }

    #[test]
    fn inbound_validation_enforces_length_controls_forbidden_schemes_and_allowlist() {
        assert_eq!(validate_inbound_url("", None), None);
        assert_eq!(validate_inbound_url("   ", None), None);
        assert_eq!(validate_inbound_url(" https://example.com ", None), None);
        assert_eq!(validate_inbound_url("\nhttps://example.com", None), None);
        assert_eq!(validate_inbound_url("https://example.com\r", None), None);
        assert_eq!(validate_inbound_url("\thttps://example.com", None), None);
        assert_eq!(
            validate_inbound_url("https://example.com/\u{00a0}", None),
            None
        );
        assert_eq!(
            validate_inbound_url("https://example.com/\nboom", None),
            None
        );
        assert_eq!(validate_inbound_url("https://example.com/\x7f", None), None);
        assert_eq!(
            validate_inbound_url("https://example.com/\u{0085}", None),
            None
        );

        let prefix = "https://example.com/";
        let len_4096 = format!("{prefix}{}", "a".repeat(4096 - prefix.len()));
        assert_eq!(len_4096.len(), 4096);
        assert_eq!(validate_inbound_url(&len_4096, None), Some(len_4096));

        let len_8192 = format!("{prefix}{}", "a".repeat(MAX_URL_BYTES - prefix.len()));
        assert_eq!(len_8192.len(), MAX_URL_BYTES);
        assert_eq!(validate_inbound_url(&len_8192, None), Some(len_8192));

        let len_8193 = format!("{prefix}{}", "a".repeat(MAX_URL_BYTES + 1 - prefix.len()));
        assert_eq!(len_8193.len(), MAX_URL_BYTES + 1);
        assert_eq!(validate_inbound_url(&len_8193, None), None);

        let mb_8192 = format!(
            "{prefix}{}",
            "中".repeat((MAX_URL_BYTES - prefix.len()) / 3)
        );
        assert_eq!(mb_8192.len(), MAX_URL_BYTES);
        assert_eq!(validate_inbound_url(&mb_8192, None), Some(mb_8192.clone()));
        let mb_8193 = format!("{mb_8192}a");
        assert_eq!(mb_8193.len(), MAX_URL_BYTES + 1);
        assert_eq!(validate_inbound_url(&mb_8193, None), None);

        assert_eq!(validate_inbound_url("https://", None), None);
        assert_eq!(validate_inbound_url("https:///path", None), None);
        assert_eq!(validate_inbound_url("https:/path", None), None);
        assert_eq!(validate_inbound_url("https://:8080/path", None), None);
        assert_eq!(validate_inbound_url("https://user@/path", None), None);
        assert_eq!(validate_inbound_url("https://[]/path", None), None);
        assert_eq!(
            validate_inbound_url("https://\\example.com/path", None),
            None
        );
        assert_eq!(
            validate_inbound_url("https://example.org\\path", None),
            None
        );
        assert_eq!(validate_inbound_url("myapp://open\\item", None), None);
        assert_eq!(validate_inbound_url("https://example.org:bad/", None), None);
        assert_eq!(
            validate_inbound_url("https://example.org:99999/", None),
            None
        );
        assert_eq!(validate_inbound_url("https://[not-ipv6]/", None), None);
        assert_eq!(validate_inbound_url("https://[::1::2]/", None), None);
        assert_eq!(validate_inbound_url("https://exa mple.com/", None), None);
        assert_eq!(validate_inbound_url("no-scheme", None), None);
        assert_eq!(validate_inbound_url("1bad://open", None), None);
        assert_eq!(
            validate_inbound_url("https://[::1]:8443/detail", None),
            Some("https://[::1]:8443/detail".into())
        );
        assert_eq!(
            validate_inbound_url("https://例子.测试/路径?q=%E4%B8%AD%E6%96%87", None),
            Some("https://例子.测试/路径?q=%E4%B8%AD%E6%96%87".into())
        );
        assert_eq!(
            validate_inbound_url("myapp://open/detail?ref=a%20b", None),
            Some("myapp://open/detail?ref=a%20b".into())
        );

        for blocked in [
            "javascript:alert(1)",
            "data:text/html,x",
            "file:///tmp/a",
            "vbscript:1",
            "blob:https://example.com/1",
            "about:blank",
            "content://media/1",
            "intent://scan#Intent;end",
            "android-app://com.example/http/example.com",
            "ANDROID-APP://com.example/http/example.com",
        ] {
            assert_eq!(validate_inbound_url(blocked, None), None, "{blocked}");
            assert_eq!(
                validate_inbound_url(
                    blocked,
                    Some(&[
                        "javascript",
                        "about",
                        "file",
                        "content",
                        "intent",
                        "android-app"
                    ])
                ),
                None,
                "forbidden scheme must stay blocked even if allowlisted: {blocked}"
            );
        }

        assert_eq!(
            validate_inbound_url("https://example.com/ok", None),
            Some("https://example.com/ok".into())
        );
        assert_eq!(
            validate_inbound_url("demo://open/1", Some(&["https", "DEMO"])),
            Some("demo://open/1".into())
        );
        assert_eq!(
            validate_inbound_url("other://open/1", Some(&["https", "demo"])),
            None
        );
    }

    #[test]
    fn linking_plugin_filters_invalid_initial_and_event_urls() {
        let bad_ctx = PluginContext::new_unhosted(
            impasto::Runtime::default(),
            impasto::AppPaths::new(None, None, None),
            |_| false,
        )
        .with_initial_url(Some("javascript:alert(1)".into()));
        let bad_plugin = LinkingPlugin::init(&bad_ctx).unwrap();
        assert_eq!(bad_plugin.get_initial_url(), None);

        let good_ctx = PluginContext::new_unhosted(
            impasto::Runtime::default(),
            impasto::AppPaths::new(None, None, None),
            |_| false,
        )
        .with_initial_url(Some("demo://home".into()));
        let good_plugin = LinkingPlugin::init(&good_ctx).unwrap();
        assert_eq!(
            good_plugin.get_initial_url().as_deref(),
            Some("demo://home")
        );
    }
}
