//! Embedded web content, isolated by window and by WebView resource.
use impasto::os::{NativePlugin, NativePluginError};
use impasto::{
    CancelToken, ImpastoError, ImpastoType, Lifecycle, PluginContext, PluginInitError,
    PluginRegistrar, Subscription, TypedSink,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

#[derive(Clone, ImpastoType, Serialize)]
pub struct HttpHeader {
    pub name: String,
    pub value: String,
}
#[derive(Clone, ImpastoType, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct NavigationRule {
    pub scheme: Option<String>,
    pub host_pattern: Option<String>,
    pub action: String,
}
#[derive(Clone, ImpastoType, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WebViewOptions {
    pub initial_url: Option<String>,
    pub user_agent: Option<String>,
    pub javascript_enabled: Option<bool>,
    pub incognito: Option<bool>,
    pub allowed_origins: Vec<String>,
    pub main_frame_only_bridge: Option<bool>,
    pub navigation_rules: Vec<NavigationRule>,
    pub async_navigation_decisions: Option<bool>,
    pub navigation_timeout_ms: Option<u32>,
    pub navigation_timeout_policy: Option<String>,
    pub android_composition: Option<String>,
}
#[derive(Clone, ImpastoType, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WebCookie {
    pub url: String,
    pub name: String,
    pub value: String,
    pub domain: Option<String>,
    pub path: Option<String>,
    pub secure: Option<bool>,
    pub http_only: Option<bool>,
}
#[derive(Clone, ImpastoType, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum ClearDataScope {
    Cookies,
    Cache,
    All,
}
#[derive(ImpastoType, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WebViewEvent {
    pub kind: String,
    pub url: Option<String>,
    pub progress: Option<f32>,
    pub data: Option<String>,
    pub origin: Option<String>,
    pub message: Option<String>,
    pub decision_id: Option<u64>,
    pub is_redirect: Option<bool>,
    pub can_go_back: Option<bool>,
    pub can_go_forward: Option<bool>,
}
#[derive(Debug)]
pub struct WebViewError(NativePluginError);
impl ImpastoError for WebViewError {
    fn scope(&self) -> &'static str {
        "webview"
    }
    fn code(&self) -> &'static str {
        match self.0.code.as_str() {
            "host-unavailable" => "host-unavailable",
            "unsupported" => "unsupported",
            "closed" => "closed",
            _ => "platform",
        }
    }
    fn message(&self) -> String {
        self.0.message.clone()
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Created {
    id: u64,
    bridge_available: bool,
}

#[impasto::object]
pub struct WebViewHandle {
    id: u64,
    bridge_available: bool,
    platform: NativePlugin,
    _lifecycle: Subscription,
}

impl WebViewHandle {
    async fn call<T: serde::de::DeserializeOwned>(
        &self,
        method: &str,
        args: Value,
    ) -> Result<T, WebViewError> {
        self.platform
            .request(method, &json!({"id":self.id,"args":args}))
            .await
            .map_err(WebViewError)
    }
}
impl Drop for WebViewHandle {
    fn drop(&mut self) {
        let _ = self.platform.notify("dispose", &json!({"id": self.id}));
    }
}

#[impasto::export]
impl WebViewHandle {
    pub fn view_kind(&self) -> String {
        format!("impasto.webview.{}", self.id)
    }
    pub fn bridge_available(&self) -> bool {
        self.bridge_available
    }
    pub async fn load_url(
        &self,
        url: String,
        headers: Option<Vec<HttpHeader>>,
    ) -> Result<(), WebViewError> {
        self.call("loadUrl", json!({"url":url,"headers":headers}))
            .await
    }
    pub async fn load_html(
        &self,
        html: String,
        base_url: Option<String>,
    ) -> Result<(), WebViewError> {
        self.call("loadHtml", json!({"html":html,"baseUrl":base_url}))
            .await
    }
    pub async fn evaluate_js(&self, script: String) -> Result<String, WebViewError> {
        self.call("evaluateJs", json!({"script":script})).await
    }
    pub async fn post_message(
        &self,
        payload: String,
        target_origin: String,
    ) -> Result<(), WebViewError> {
        self.call(
            "postMessage",
            json!({"payload":payload,"targetOrigin":target_origin}),
        )
        .await
    }
    pub async fn go_back(&self) -> Result<(), WebViewError> {
        self.call("goBack", Value::Null).await
    }
    pub async fn go_forward(&self) -> Result<(), WebViewError> {
        self.call("goForward", Value::Null).await
    }
    pub async fn reload(&self) -> Result<(), WebViewError> {
        self.call("reload", Value::Null).await
    }
    pub async fn stop_loading(&self) -> Result<(), WebViewError> {
        self.call("stopLoading", Value::Null).await
    }
    pub async fn set_navigation_decisions(&self, enabled: bool) -> Result<(), WebViewError> {
        self.call("setNavigationDecisions", json!({ "enabled": enabled }))
            .await
    }
    pub async fn decide_navigation(
        &self,
        decision_id: u64,
        allow: bool,
    ) -> Result<(), WebViewError> {
        self.call(
            "decideNavigation",
            json!({"decisionId":decision_id,"allow":allow}),
        )
        .await
    }
    pub async fn watch_events(
        &self,
        sink: TypedSink<WebViewEvent>,
        cancel: CancelToken,
    ) -> Result<(), WebViewError> {
        self.platform
            .watch_changes(&format!("events-{}", self.id), sink, cancel)
            .await
            .map_err(WebViewError)
    }
}

#[impasto::module(name = "WebView", specifier = "@impasto/webview/native", init = from_context)]
pub struct WebViewModule {
    context: PluginContext,
}
impl WebViewModule {
    fn from_context(context: &PluginContext) -> Result<Self, PluginInitError> {
        Ok(Self {
            context: context.clone(),
        })
    }
    fn platform(&self) -> NativePlugin {
        NativePlugin::new(&self.context, "@impasto/webview")
    }
}
#[impasto::export]
impl WebViewModule {
    pub fn is_webview_host_available(&self) -> bool {
        self.context.is_hosted()
    }

    #[impasto::method(resource)]
    pub async fn create(&self, options: WebViewOptions) -> Result<WebViewHandle, WebViewError> {
        let platform = self.platform();
        let Created {
            id,
            bridge_available,
        } = platform
            .request("create", &options)
            .await
            .map_err(WebViewError)?;
        let update = {
            let platform = platform.clone();
            move |state| {
                let paused = match state {
                    Lifecycle::Hidden | Lifecycle::Paused => true,
                    Lifecycle::Resumed => false,
                    Lifecycle::Inactive | Lifecycle::Detached => return,
                };
                let _ =
                    platform.notify("lifecycle", &json!({"id": id, "args": {"paused": paused}}));
            }
        };
        let lifecycle = self.context.on_lifecycle(update.clone());
        update(self.context.lifecycle());
        Ok(WebViewHandle {
            id,
            bridge_available,
            platform,
            _lifecycle: lifecycle,
        })
    }
    pub async fn get_cookies(&self, url: String) -> Result<Vec<WebCookie>, WebViewError> {
        self.platform()
            .request("getCookies", &json!({"url":url}))
            .await
            .map_err(WebViewError)
    }
    pub async fn set_cookie(&self, cookie: WebCookie) -> Result<(), WebViewError> {
        self.platform()
            .request("setCookie", &cookie)
            .await
            .map_err(WebViewError)
    }
    pub async fn clear_data(&self, scope: ClearDataScope) -> Result<(), WebViewError> {
        self.platform()
            .request("clearData", &json!({"scope":scope}))
            .await
            .map_err(WebViewError)
    }
}

pub fn register(registrar: &mut PluginRegistrar) {
    registrar.add(WebViewModule::plugin());
}
