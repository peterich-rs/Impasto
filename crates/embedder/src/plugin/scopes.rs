//! Four-tier plugin scope coordination and dynamic capability routing:
//! - [`RuntimePluginScope`] (`RuntimeScope`: shared HTTP/SQLite/Storage/Crypto/FS/SystemInfo)
//! - [`WindowPluginAnchor`] (`WindowScope`: Permissions/Share/ImagePicker/Biometrics/Linking)
//! - [`SurfacePluginEndpoint`] (`SurfaceScope`: ExternalTextures/PlatformViews/Restoration/Haptics)
//! - [`ScriptPluginScope`] (`ScriptScope`: `ScriptContextId`-bound `CancelToken`, routed channels)

use std::collections::{HashMap, HashSet};
use std::sync::atomic::AtomicU64;
use std::sync::{Arc, Mutex, RwLock};

use crate::abi::CancelToken;
use crate::plugin::context::{AppPaths, WindowState};
use crate::plugin::image::ImageRegistry;
use crate::plugin::os::{ChannelError, NativeChannel, NativeEventChannel};
use crate::plugin::texture::ExternalTextureRegistry;
use crate::restoration::Restoration;
use crate::runtime_model::{RuntimeId, ScriptContextId, WindowId};
use crate::window_session::{SharedStateGroup, StateEndpointId};

/// Identifies which of the four architecture scopes owns a plugin capability.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum PluginScopeTier {
    Runtime,
    Window,
    Surface,
    Script,
}

/// Runtime-wide plugin scope owned by one `ImpastoRuntime`.
///
/// Tracks child [`CancelToken`]s keyed by [`ScriptContextId`] so evicting one
/// script atomically cancels its in-flight runtime-scoped work (HTTP requests,
/// timers, streams) while keeping shared pools and caches alive for sibling scripts.
pub struct RuntimePluginScope {
    runtime_id: RuntimeId,
    paths: AppPaths,
    images: ImageRegistry,
    root_cancel: CancelToken,
    script_cancels: Mutex<HashMap<ScriptContextId, CancelToken>>,
}

impl RuntimePluginScope {
    pub fn new(runtime_id: RuntimeId, paths: AppPaths, images: ImageRegistry) -> Self {
        Self {
            runtime_id,
            paths,
            images,
            root_cancel: CancelToken::new(),
            script_cancels: Mutex::new(HashMap::new()),
        }
    }

    pub fn runtime_id(&self) -> RuntimeId {
        self.runtime_id
    }

    pub fn paths(&self) -> &AppPaths {
        &self.paths
    }

    pub fn images(&self) -> &ImageRegistry {
        &self.images
    }

    pub fn root_cancel(&self) -> &CancelToken {
        &self.root_cancel
    }

    /// Registers a script-scoped cancellation token under this runtime scope.
    pub fn register_script(&self, script_id: ScriptContextId) -> CancelToken {
        let token = CancelToken::new();
        if self.root_cancel.is_cancelled() {
            token.cancel();
            return token;
        }
        self.script_cancels
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .insert(script_id, token.clone());
        token
    }

    /// Cancels all runtime-scoped work initiated by `script_id` without tearing down the runtime.
    pub fn cancel_script(&self, script_id: ScriptContextId) {
        if let Some(token) = self
            .script_cancels
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .remove(&script_id)
        {
            token.cancel();
        }
    }

    pub fn active_script_count(&self) -> usize {
        self.script_cancels
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .len()
    }

    /// Cancels every active script token and closes the runtime scope.
    pub fn close(&self) {
        self.root_cancel.cancel();
        let tokens: Vec<CancelToken> = self
            .script_cancels
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .drain()
            .map(|(_, token)| token)
            .collect();
        for token in tokens {
            token.cancel();
        }
        self.images.close();
    }
}

/// Window-level capability anchor owned by one `ImpastoWindow`.
pub struct WindowPluginAnchor {
    window_id: WindowId,
    native_channel: Option<NativeChannel>,
    native_events: Option<NativeEventChannel>,
    #[cfg(target_os = "android")]
    android: Option<crate::plugin::os::android::AndroidContext>,
}

impl WindowPluginAnchor {
    pub fn new(
        window_id: WindowId,
        native_channel: Option<NativeChannel>,
        native_events: Option<NativeEventChannel>,
        #[cfg(target_os = "android")] android: Option<crate::plugin::os::android::AndroidContext>,
    ) -> Self {
        Self {
            window_id,
            native_channel,
            native_events,
            #[cfg(target_os = "android")]
            android,
        }
    }

    pub fn window_id(&self) -> WindowId {
        self.window_id
    }

    pub fn native_channel(&self) -> Option<&NativeChannel> {
        self.native_channel.as_ref()
    }

    pub fn native_events(&self) -> Option<&NativeEventChannel> {
        self.native_events.as_ref()
    }

    #[cfg(target_os = "android")]
    pub fn android(&self) -> Option<&crate::plugin::os::android::AndroidContext> {
        self.android.as_ref()
    }

    pub fn close(&self) {
        if let Some(events) = &self.native_events {
            events.close();
        }
        if let Some(channel) = &self.native_channel {
            channel.close();
        }
    }
}

/// Surface-level plugin endpoint owned by one `ImpastoSurface`.
pub struct SurfacePluginEndpoint {
    textures: ExternalTextureRegistry,
    restoration: Arc<Mutex<Restoration>>,
    shared_state: Option<SharedStateGroup>,
    endpoint_id: Option<StateEndpointId>,
}

impl SurfacePluginEndpoint {
    pub fn new(
        textures: ExternalTextureRegistry,
        restoration: Arc<Mutex<Restoration>>,
        shared_state: Option<SharedStateGroup>,
        endpoint_id: Option<StateEndpointId>,
    ) -> Self {
        Self {
            textures,
            restoration,
            shared_state,
            endpoint_id,
        }
    }

    pub fn textures(&self) -> &ExternalTextureRegistry {
        &self.textures
    }

    pub fn restoration(&self) -> &Arc<Mutex<Restoration>> {
        &self.restoration
    }

    pub fn shared_state(&self) -> Option<&SharedStateGroup> {
        self.shared_state.as_ref()
    }

    pub fn endpoint_id(&self) -> Option<StateEndpointId> {
        self.endpoint_id
    }

    pub fn close(&self) {
        self.textures.close();
    }
}

struct RoutedWindowState {
    anchor: Option<Arc<WindowPluginAnchor>>,
    surface: Option<Arc<SurfacePluginEndpoint>>,
    in_flight_ids: HashSet<u64>,
    generation: u64,
}

/// Dynamic four-tier routing facade owned by one `ImpastoScriptContext`.
///
/// Modules are imported once during off-window `prepare()` and bind to this
/// scope. Calls to window-bound operations return deterministic
/// [`ChannelError::HostDetached`] while detached, transparently follow the
/// script across `detachScript -> attachScript` window migrations, and cancel
/// atomically via `cancel_token` on `evictScript` / `close`.
pub struct ScriptPluginScope {
    script_id: ScriptContextId,
    cancel_token: CancelToken,
    state: Arc<RwLock<RoutedWindowState>>,
    proxy_channel: NativeChannel,
    proxy_events: NativeEventChannel,
    proxy_textures: ExternalTextureRegistry,
    routed_restoration: DynamicRestorationState,
    routed_shared_state: DynamicSharedState,
    pending_forward_ids: Arc<Mutex<HashMap<u64, Arc<AtomicU64>>>>,
}

impl ScriptPluginScope {
    pub fn new(
        script_id: ScriptContextId,
        cancel_token: CancelToken,
        fallback_shared_state: Option<SharedStateGroup>,
    ) -> Arc<Self> {
        let state = Arc::new(RwLock::new(RoutedWindowState {
            anchor: None,
            surface: None,
            in_flight_ids: HashSet::new(),
            generation: 0,
        }));
        let pending_forward_ids: Arc<Mutex<HashMap<u64, Arc<AtomicU64>>>> =
            Arc::new(Mutex::new(HashMap::new()));

        let dispatch_state = Arc::clone(&state);
        let dispatch_cancel = cancel_token.clone();
        let dispatch_forwards = Arc::clone(&pending_forward_ids);
        let proxy_channel_slot: Arc<Mutex<Option<NativeChannel>>> = Arc::new(Mutex::new(None));
        let reply_proxy_slot = Arc::clone(&proxy_channel_slot);

        let proxy_channel = NativeChannel::new(move |proxy_id, operation, payload| {
            if dispatch_cancel.is_cancelled() {
                if let Some(proxy) = reply_proxy_slot
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .clone()
                {
                    let _ = proxy.complete(proxy_id, Err(ChannelError::SessionClosed));
                }
                return true;
            }
            let (anchor_channel, generation) = {
                let mut guard = dispatch_state.write().unwrap_or_else(|e| e.into_inner());
                let Some(anchor) = guard
                    .anchor
                    .as_ref()
                    .and_then(|a| a.native_channel())
                    .cloned()
                else {
                    drop(guard);
                    if let Some(proxy) = reply_proxy_slot
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .clone()
                    {
                        let _ = proxy.complete(proxy_id, Err(ChannelError::HostDetached));
                    }
                    return true;
                };
                guard.in_flight_ids.insert(proxy_id);
                (anchor, guard.generation)
            };

            let proxy_for_reply = reply_proxy_slot
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .clone();
            let state_for_reply = Arc::clone(&dispatch_state);
            let forwards_for_reply = Arc::clone(&dispatch_forwards);
            let cancel_for_reply = dispatch_cancel.clone();
            let marker = Arc::new(AtomicU64::new(generation));
            dispatch_forwards
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert(proxy_id, marker);

            let sent = anchor_channel.notify(
                operation,
                payload,
                Box::new(move |result| {
                    forwards_for_reply
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .remove(&proxy_id);
                    let still_same_gen = {
                        let mut guard = state_for_reply.write().unwrap_or_else(|e| e.into_inner());
                        guard.in_flight_ids.remove(&proxy_id);
                        guard.generation == generation
                    };
                    if let Some(proxy) = proxy_for_reply {
                        let mapped = if cancel_for_reply.is_cancelled() {
                            Err(ChannelError::SessionClosed)
                        } else if !still_same_gen {
                            Err(ChannelError::WindowDetached)
                        } else {
                            result
                        };
                        let _ = proxy.complete(proxy_id, mapped);
                    }
                }),
            );
            if let Err(err) = sent {
                dispatch_forwards
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .remove(&proxy_id);
                dispatch_state
                    .write()
                    .unwrap_or_else(|e| e.into_inner())
                    .in_flight_ids
                    .remove(&proxy_id);
                if let Some(proxy) = reply_proxy_slot
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .clone()
                {
                    let _ = proxy.complete(proxy_id, Err(err));
                }
            }
            true
        });
        *proxy_channel_slot.lock().unwrap_or_else(|e| e.into_inner()) = Some(proxy_channel.clone());

        let proxy_events = NativeEventChannel::new(proxy_channel.clone());

        let tex_state = Arc::clone(&state);
        let tex_cancel = cancel_token.clone();
        let proxy_textures = ExternalTextureRegistry::new(move |name, op| {
            if tex_cancel.is_cancelled() {
                return false;
            }
            let surface = tex_state
                .read()
                .unwrap_or_else(|e| e.into_inner())
                .surface
                .clone();
            let Some(surface) = surface else {
                return false;
            };
            surface.textures().forward(name, op)
        });

        let routed_restoration = DynamicRestorationState {
            state: Arc::clone(&state),
        };
        let routed_shared_state = DynamicSharedState {
            state: Arc::clone(&state),
            fallback: fallback_shared_state.unwrap_or_default(),
        };

        Arc::new(Self {
            script_id,
            cancel_token,
            state,
            proxy_channel,
            proxy_events,
            proxy_textures,
            routed_restoration,
            routed_shared_state,
            pending_forward_ids,
        })
    }

    pub fn script_id(&self) -> ScriptContextId {
        self.script_id
    }

    pub fn cancel_token(&self) -> &CancelToken {
        &self.cancel_token
    }

    pub fn native_channel(&self) -> NativeChannel {
        self.proxy_channel.clone()
    }

    pub fn native_events(&self) -> NativeEventChannel {
        self.proxy_events.clone()
    }

    pub fn external_textures(&self) -> ExternalTextureRegistry {
        self.proxy_textures.clone()
    }

    pub fn restoration_state(&self) -> DynamicRestorationState {
        self.routed_restoration.clone()
    }

    pub fn shared_state(&self) -> DynamicSharedState {
        self.routed_shared_state.clone()
    }

    pub fn attached_window_id(&self) -> Option<WindowId> {
        self.state
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .anchor
            .as_ref()
            .map(|anchor| anchor.window_id())
    }

    /// Binds this script scope to a concrete window anchor and surface endpoint.
    pub fn attach(&self, anchor: Arc<WindowPluginAnchor>, surface: Arc<SurfacePluginEndpoint>) {
        let mut guard = self.state.write().unwrap_or_else(|e| e.into_inner());
        guard.generation = guard.generation.wrapping_add(1);
        guard.anchor = Some(anchor);
        guard.surface = Some(surface);
    }

    /// Detaches from the current window/surface without cancelling the script's own
    /// `ScriptScope` lifetime (allowing lossless migration to another window).
    /// Any in-flight window-bound native requests receive `WindowDetached`.
    pub fn detach(&self) {
        let in_flight: Vec<u64> = {
            let mut guard = self.state.write().unwrap_or_else(|e| e.into_inner());
            guard.generation = guard.generation.wrapping_add(1);
            guard.anchor = None;
            guard.surface = None;
            guard.in_flight_ids.drain().collect()
        };
        self.proxy_events.detach_window();
        for id in in_flight {
            let _ = self
                .proxy_channel
                .complete(id, Err(ChannelError::WindowDetached));
        }
    }

    /// Forward an event emitted by the attached window's native plugin into this script.
    pub fn emit_native_event(&self, topic: &str, payload: &str) -> bool {
        if self.cancel_token.is_cancelled() {
            return false;
        }
        self.proxy_events.emit(topic, payload)
    }

    /// Atomically revokes this script's `CancelToken` and cancels all pending requests/events.
    pub fn close(&self) {
        self.cancel_token.cancel();
        let in_flight: Vec<u64> = {
            let mut guard = self.state.write().unwrap_or_else(|e| e.into_inner());
            guard.generation = guard.generation.wrapping_add(1);
            guard.anchor = None;
            guard.surface = None;
            guard.in_flight_ids.drain().collect()
        };
        self.pending_forward_ids
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clear();
        self.proxy_textures.close();
        self.proxy_events.close();
        for id in in_flight {
            let _ = self
                .proxy_channel
                .complete(id, Err(ChannelError::SessionClosed));
        }
        self.proxy_channel.close();
    }
}

/// [`WindowState`] view that dynamically targets the attached surface's `SurfaceStateStore`.
#[derive(Clone)]
pub struct DynamicRestorationState {
    state: Arc<RwLock<RoutedWindowState>>,
}

impl WindowState for DynamicRestorationState {
    fn get(&self, key: &str) -> Option<String> {
        let surface = self
            .state
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .surface
            .clone()?;
        surface
            .restoration()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(key)
    }

    fn set(&self, key: &str, value: Option<&str>) -> Result<(), String> {
        let Some(surface) = self
            .state
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .surface
            .clone()
        else {
            return Err("host-detached: surface state store unavailable while detached".to_owned());
        };
        surface
            .restoration()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .set(key, value)
    }
}

/// [`WindowState`] view that dynamically writes through the attached surface's
/// [`SharedStateGroup`] using its [`StateEndpointId`] to avoid self-echo.
#[derive(Clone)]
pub struct DynamicSharedState {
    state: Arc<RwLock<RoutedWindowState>>,
    fallback: SharedStateGroup,
}

impl WindowState for DynamicSharedState {
    fn get(&self, key: &str) -> Option<String> {
        let surface = self
            .state
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .surface
            .clone();
        match surface.as_ref().and_then(|s| s.shared_state()) {
            Some(group) => group.get(key),
            None => self.fallback.get(key),
        }
    }

    fn set(&self, key: &str, value: Option<&str>) -> Result<(), String> {
        let surface = self
            .state
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .surface
            .clone();
        match surface
            .as_ref()
            .and_then(|s| s.shared_state().map(|group| (group, s.endpoint_id())))
        {
            Some((group, origin)) => group.set_from(origin, key, value),
            None => self.fallback.set(key, value),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::future::Future;
    use std::task::{Context, Poll, Waker};

    fn block_once<F: Future>(fut: F) -> Poll<F::Output> {
        let mut pinned = std::pin::pin!(fut);
        let mut cx = Context::from_waker(Waker::noop());
        pinned.as_mut().poll(&mut cx)
    }

    #[test]
    fn detached_script_returns_deterministic_host_detached_and_routes_after_migration() {
        let runtime_scope = RuntimePluginScope::new(
            RuntimeId::fresh(),
            AppPaths::default(),
            ImageRegistry::default(),
        );
        let script_id = ScriptContextId::fresh();
        let cancel = runtime_scope.register_script(script_id);
        let scope = ScriptPluginScope::new(script_id, cancel, None);

        // 1. Off-window prepare(): invoking a window-scoped capability fails deterministically with HostDetached.
        let ch = scope.native_channel();
        let detached = block_once(ch.request("@impasto/permissions/check", "{}"));
        assert_eq!(detached, Poll::Ready(Err(ChannelError::HostDetached)));

        // 2. Attach to Window 1 -> routes cleanly to Window 1's NativeChannel.
        let win1_calls = Arc::new(Mutex::new(Vec::<String>::new()));
        let win1_calls_cb = Arc::clone(&win1_calls);
        let win1_channel = Arc::new_cyclic(|weak: &std::sync::Weak<NativeChannel>| {
            let weak = std::sync::Weak::clone(weak);
            NativeChannel::new(move |id, op, _| {
                win1_calls_cb.lock().unwrap().push(op.to_owned());
                weak.upgrade()
                    .unwrap()
                    .complete(id, Ok(Some("\"win1\"".to_owned())))
            })
        });
        let win1_anchor = Arc::new(WindowPluginAnchor::new(
            WindowId::fresh(),
            Some((*win1_channel).clone()),
            None,
            #[cfg(target_os = "android")]
            None,
        ));
        let surf1_ep = Arc::new(SurfacePluginEndpoint::new(
            ExternalTextureRegistry::default(),
            Arc::new(Mutex::new(Restoration::new(None))),
            None,
            None,
        ));
        scope.attach(win1_anchor, surf1_ep);
        assert_eq!(
            block_once(ch.request("@impasto/share/open", "{}")),
            Poll::Ready(Ok(Some("\"win1\"".to_owned())))
        );
        assert_eq!(
            win1_calls.lock().unwrap().as_slice(),
            ["@impasto/share/open"]
        );

        // 3. Migrate to Window 2 -> routes cleanly to Window 2's NativeChannel!
        scope.detach();
        assert_eq!(
            block_once(ch.request("@impasto/share/open", "{}")),
            Poll::Ready(Err(ChannelError::HostDetached))
        );

        let win2_channel = Arc::new_cyclic(|weak: &std::sync::Weak<NativeChannel>| {
            let weak = std::sync::Weak::clone(weak);
            NativeChannel::new(move |id, _, _| {
                weak.upgrade()
                    .unwrap()
                    .complete(id, Ok(Some("\"win2\"".to_owned())))
            })
        });
        let win2_anchor = Arc::new(WindowPluginAnchor::new(
            WindowId::fresh(),
            Some((*win2_channel).clone()),
            None,
            #[cfg(target_os = "android")]
            None,
        ));
        let surf2_ep = Arc::new(SurfacePluginEndpoint::new(
            ExternalTextureRegistry::default(),
            Arc::new(Mutex::new(Restoration::new(None))),
            None,
            None,
        ));
        scope.attach(win2_anchor, surf2_ep);
        assert_eq!(
            block_once(ch.request("@impasto/share/open", "{}")),
            Poll::Ready(Ok(Some("\"win2\"".to_owned())))
        );

        // 4. Close / Evict cancels token and rejects future calls with SessionClosed.
        scope.close();
        assert!(scope.cancel_token().is_cancelled());
        assert_eq!(
            block_once(ch.request("@impasto/share/open", "{}")),
            Poll::Ready(Err(ChannelError::SessionClosed))
        );
    }

    #[test]
    fn runtime_scope_cancels_only_evicted_script_leaving_siblings_alive() {
        let runtime_scope = RuntimePluginScope::new(
            RuntimeId::fresh(),
            AppPaths::default(),
            ImageRegistry::default(),
        );
        let s1 = ScriptContextId::fresh();
        let s2 = ScriptContextId::fresh();
        let t1 = runtime_scope.register_script(s1);
        let t2 = runtime_scope.register_script(s2);
        assert_eq!(runtime_scope.active_script_count(), 2);

        runtime_scope.cancel_script(s1);
        assert!(t1.is_cancelled());
        assert!(!t2.is_cancelled());
        assert_eq!(runtime_scope.active_script_count(), 1);

        runtime_scope.close();
        assert!(t2.is_cancelled());
        assert_eq!(runtime_scope.active_script_count(), 0);
    }
}
