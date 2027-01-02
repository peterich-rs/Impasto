//! Root framework runtime (`ImpastoRuntime`) owning shared heavy resources,
//! [`SharedRasterEngine`], [`SharedImageService`], [`SharedFontRegistry`],
//! [`ScriptLanePool`], [`RuntimePluginScope`], [`EvictionController`], and all
//! child [`WindowCore`] / [`ScriptCore`] instances.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, Weak};
use std::time::Duration;

use embedder::plugin::{PluginBundle, RuntimePluginScope};
use embedder::{
    BootError, DevtoolsMode, EngineBackendFactory, HostConfig, MemoryPressureLevel, RuntimeHandle,
    RuntimeId, RuntimeSpec, ScriptContextId, ScriptEvictionPolicy, ScriptExecutionPolicy,
    ScriptHandle, ScriptSpec, SharedStateGroup, WindowHandle, WindowId, WindowSpec, WorkerPool,
};

use super::eviction::EvictionController;
use super::plugin_router;
use super::script_core::ScriptCore;
use super::shared_images::SharedImageService;
use super::shared_raster::SharedRasterEngine;
use super::shared_resources::{ScriptLanePool, SharedFontRegistry};
use super::window_core::WindowCore;
use crate::host::diagnostics::DiagnosticsStore;
use crate::host::diagnostics::telemetry::{TelemetryProfile, mono_ns};
use crate::session::ProgramLoader;

#[cfg(any(debug_assertions, feature = "devtools-server"))]
struct RuntimeDevtoolsDispatcher(Weak<RuntimeCore>);

#[cfg(any(debug_assertions, feature = "devtools-server"))]
impl crate::host::diagnostics::remote::DevtoolsUiDispatcher for RuntimeDevtoolsDispatcher {
    fn dispatch(
        &self,
        target_surface: Option<crate::host::SurfaceId>,
        query: crate::host::command::DevtoolsQuery,
        reply: tokio::sync::oneshot::Sender<Result<Vec<u8>, String>>,
    ) -> bool {
        let Some(runtime) = self.0.upgrade() else {
            return false;
        };
        runtime.dispatch_devtools_query(target_surface, query, reply)
    }
}

struct RuntimeRegistry {
    windows: HashMap<WindowId, Arc<WindowCore>>,
    primary_window: Option<WindowId>,
    scripts: HashMap<ScriptContextId, Arc<ScriptCore>>,
}

/// Resolves the destination window for a runtime-scoped inbound URL.
///
/// Routing policy:
/// 1. Prefer the unique window with an actively focused surface (or OS window focus).
///    If multiple windows simultaneously report focus, deliver only to an explicitly
///    designated `primary_window` among them.
/// 2. When no window is focused and exactly one window exists, route directly to it
///    (standard single-window mobile/desktop deep-link wake).
/// 3. When multiple windows exist and none is focused, route only to the explicitly
///    designated `primary_window`; otherwise refuse (`None`) rather than silently
///    delivering to an arbitrary unrelated window.
fn select_url_target_window(reg: &RuntimeRegistry) -> Option<Arc<WindowCore>> {
    if reg.windows.is_empty() {
        return None;
    }
    let select_unique_or_primary = |matches: Vec<Arc<WindowCore>>| -> Option<Arc<WindowCore>> {
        match matches.len() {
            0 => None,
            1 => matches.into_iter().next(),
            _ => reg
                .primary_window
                .and_then(|primary_id| matches.into_iter().find(|w| w.id() == primary_id)),
        }
    };

    let focused_surfaces: Vec<Arc<WindowCore>> = reg
        .windows
        .values()
        .filter(|window| window.focused_surface().is_some())
        .cloned()
        .collect();
    if !focused_surfaces.is_empty() {
        return select_unique_or_primary(focused_surfaces);
    }

    let focused_windows: Vec<Arc<WindowCore>> = reg
        .windows
        .values()
        .filter(|window| window.is_window_focused())
        .cloned()
        .collect();
    if !focused_windows.is_empty() {
        return select_unique_or_primary(focused_windows);
    }

    if reg.windows.len() == 1 {
        return reg.windows.values().next().cloned();
    }

    reg.primary_window
        .and_then(|primary_id| reg.windows.get(&primary_id).cloned())
}

/// Rust backend for one `ImpastoRuntime`.
pub struct RuntimeCore {
    id: RuntimeId,
    self_weak: Weak<Self>,
    config: HostConfig,
    app_display_name: Option<String>,
    diagnostics: Option<Arc<DiagnosticsStore>>,
    #[cfg(any(debug_assertions, feature = "devtools-server"))]
    remote: Mutex<Option<crate::host::diagnostics::remote::Server>>,
    worker_pool: Mutex<Option<WorkerPool>>,
    fonts: Arc<SharedFontRegistry>,
    images: Arc<SharedImageService>,
    raster: Arc<SharedRasterEngine>,
    script_lanes: Arc<ScriptLanePool>,
    plugin_bundle: Option<PluginBundle>,
    runtime_scope: Arc<RuntimePluginScope>,
    eviction: EvictionController,
    loader: Arc<dyn ProgramLoader>,
    registry: Mutex<RuntimeRegistry>,
    closed: AtomicBool,
}

impl RuntimeCore {
    pub fn create(
        spec: RuntimeSpec,
        loader: Arc<dyn ProgramLoader>,
    ) -> Result<Arc<Self>, BootError> {
        if let Some(bundle) = spec.plugins {
            plugin_router::validate_bundle(bundle)?;
        }
        let id = RuntimeId::fresh();
        let worker_pool = WorkerPool::new()?;
        let devtools_cache_dir = spec.paths.cache_dir().ok().or(spec.cache_dir.as_deref());
        #[cfg(any(debug_assertions, feature = "devtools-server"))]
        let remote_config = crate::host::diagnostics::remote::Config::configured(
            &spec.config.devtools,
            devtools_cache_dir,
        );
        #[cfg(any(debug_assertions, feature = "devtools-server"))]
        let remote_enabled = remote_config.is_some();
        #[cfg(not(any(debug_assertions, feature = "devtools-server")))]
        let remote_enabled = {
            let _ = devtools_cache_dir;
            false
        };
        let trace_path = spec.config.trace_output_path.clone();
        let profile = TelemetryProfile::resolve(
            spec.config.telemetry_profile,
            spec.config.telemetry_explicit,
            spec.config.devtools.mode == DevtoolsMode::Enabled || spec.config.dump_path.is_some(),
            remote_enabled,
        );
        let diagnostics = (profile != TelemetryProfile::Off
            || trace_path.is_some()
            || remote_enabled
            || spec.config.dump_path.is_some()
            || spec.config.devtools.mode == DevtoolsMode::Enabled)
            .then(|| Arc::new(DiagnosticsStore::new()));
        if let Some(hub) = diagnostics.as_ref() {
            hub.set_profile(profile);
            hub.set_raw_headers(spec.config.raw_headers);
            mono_ns();
            crate::host::sys::install_panic_hook(Arc::clone(hub));
            crate::host::log_sub::install(Some(Arc::clone(hub)));
        }

        let fonts = Arc::new(SharedFontRegistry::new(
            &spec.font_family,
            spec.primary_font,
            &spec.extra_fonts,
            spec.system_font_aliases,
        )?);
        let raster = Arc::new(SharedRasterEngine::start(
            fonts.library(),
            spec.raster_options,
            spec.pipeline_cache_dir,
            spec.on_raster_thread_start,
            spec.local_raster,
        )?);
        let images = SharedImageService::start(
            &worker_pool,
            &raster,
            spec.decoder,
            diagnostics.clone(),
            spec.cache_dir.as_deref(),
        )?;
        raster.attach_image_pipeline(images.loader(), images.registry(), images.upload_slot());
        let runtime_scope = Arc::new(RuntimePluginScope::new(id, spec.paths, images.registry()));
        let script_lanes = Arc::new(ScriptLanePool::new(spec.execution_policy));
        let trace_capture = spec.config.trace_capture;
        let startup_capture = trace_path.zip(diagnostics.clone()).and_then(|(path, hub)| {
            let capture_id = hub.begin_capture(
                Some((path, true)),
                crate::host::diagnostics::store::CaptureOptions::from_config(trace_capture),
            )?;
            Some((capture_id, hub))
        });
        let capture_runner = worker_pool.background_runner();
        let runtime_handle = worker_pool.handle();
        let runtime = Arc::new_cyclic(|self_weak| Self {
            id,
            self_weak: Weak::clone(self_weak),
            config: spec.config,
            app_display_name: spec.app_display_name,
            diagnostics,
            #[cfg(any(debug_assertions, feature = "devtools-server"))]
            remote: Mutex::new(None),
            worker_pool: Mutex::new(Some(worker_pool)),
            fonts,
            images,
            raster,
            script_lanes,
            plugin_bundle: spec.plugins,
            runtime_scope,
            eviction: EvictionController::new(spec.eviction_policy),
            loader,
            registry: Mutex::new(RuntimeRegistry {
                windows: HashMap::new(),
                primary_window: None,
                scripts: HashMap::new(),
            }),
            closed: AtomicBool::new(false),
        });
        #[cfg(any(debug_assertions, feature = "devtools-server"))]
        if let (Some(remote_config), Some(hub)) = (remote_config, runtime.diagnostics.clone()) {
            let dispatcher = Arc::new(RuntimeDevtoolsDispatcher(Arc::downgrade(&runtime)));
            match crate::host::diagnostics::remote::Server::start(
                runtime_handle,
                remote_config,
                &runtime.config.devtools,
                runtime.app_display_name.as_deref(),
                hub,
                dispatcher,
            ) {
                Ok(server) => {
                    *runtime
                        .remote
                        .lock()
                        .unwrap_or_else(|error| error.into_inner()) = Some(server);
                }
                Err(error) => {
                    tracing::warn!(
                        target: "impasto::devtools",
                        %error,
                        "DevTools listener unavailable"
                    );
                }
            }
        }
        #[cfg(not(any(debug_assertions, feature = "devtools-server")))]
        let _ = runtime_handle;
        if let Some((capture_id, hub)) = startup_capture {
            capture_runner.post_delayed(
                Duration::from_secs(5),
                Box::new(move || match hub.finish_trace(capture_id) {
                    Ok(path) => tracing::info!(
                        target: "impasto::trace",
                        path = %path.display(),
                        "trace exported"
                    ),
                    Err(error) => tracing::warn!(
                        target: "impasto::trace",
                        %error,
                        "trace export failed"
                    ),
                }),
            );
        }
        Ok(runtime)
    }

    pub fn runtime_plugin_scope(&self) -> &Arc<RuntimePluginScope> {
        &self.runtime_scope
    }

    pub fn config(&self) -> &HostConfig {
        &self.config
    }

    pub fn app_display_name(&self) -> Option<&str> {
        self.app_display_name.as_deref()
    }

    pub fn diagnostics(&self) -> Option<&Arc<DiagnosticsStore>> {
        self.diagnostics.as_ref()
    }

    /// Explicitly marks (or clears) the primary window used as the fallback
    /// target for runtime-scoped inbound URLs when multiple windows exist and
    /// none is currently focused.
    ///
    /// Returns `true` if the designation was cleared or applied to a live
    /// window, or `false` if `Some(id)` does not match a live window.
    pub fn set_primary_window(&self, window_id: Option<WindowId>) -> bool {
        let mut reg = self
            .registry
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        match window_id {
            None => {
                reg.primary_window = None;
                true
            }
            Some(id) if reg.windows.contains_key(&id) => {
                reg.primary_window = Some(id);
                true
            }
            Some(_) => false,
        }
    }

    #[cfg(all(test, any(debug_assertions, feature = "devtools-server")))]
    pub(crate) fn devtools_addr(&self) -> Option<std::net::SocketAddr> {
        self.remote
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .as_ref()
            .map(crate::host::diagnostics::remote::Server::local_addr)
    }

    #[cfg(test)]
    pub(crate) fn is_surface_compositor_running(&self, id: crate::host::SurfaceId) -> bool {
        let windows: Vec<Arc<WindowCore>> = {
            let reg = self
                .registry
                .lock()
                .unwrap_or_else(|error| error.into_inner());
            reg.windows.values().cloned().collect()
        };
        windows
            .into_iter()
            .find_map(|window| window.surface(id))
            .is_some_and(|surface| surface.compositor_running())
    }

    #[cfg(any(debug_assertions, feature = "devtools-server"))]
    fn resolve_devtools_script(
        &self,
        target_surface: Option<crate::host::SurfaceId>,
    ) -> Result<Arc<ScriptCore>, String> {
        let (windows, scripts): (Vec<Arc<WindowCore>>, Vec<Arc<ScriptCore>>) = {
            let reg = self
                .registry
                .lock()
                .unwrap_or_else(|error| error.into_inner());
            (
                reg.windows.values().cloned().collect(),
                reg.scripts.values().cloned().collect(),
            )
        };
        if let Some(surface_id) = target_surface {
            for window in &windows {
                if let Some(surface) = window.surface(surface_id) {
                    return surface
                        .attached_script()
                        .ok_or_else(|| format!("surface {} has no attached script", surface_id.0));
                }
            }
            return Err(format!("surface {} not found", surface_id.0));
        }
        if let Some(script) = windows.iter().find_map(|window| {
            window
                .focused_surface_core()
                .and_then(|s| s.attached_script())
        }) {
            return Ok(script);
        }
        if let Some(script) = windows
            .iter()
            .find_map(|window| window.any_attached_script())
        {
            return Ok(script);
        }
        scripts
            .into_iter()
            .find(|script| {
                matches!(
                    ScriptHandle::state(script.as_ref()),
                    embedder::ScriptState::Ready
                        | embedder::ScriptState::Attached
                        | embedder::ScriptState::Detached
                )
            })
            .ok_or_else(|| "no active script context".to_owned())
    }

    #[cfg(any(debug_assertions, feature = "devtools-server"))]
    fn dispatch_devtools_query(
        &self,
        target_surface: Option<crate::host::SurfaceId>,
        query: crate::host::command::DevtoolsQuery,
        reply: tokio::sync::oneshot::Sender<Result<Vec<u8>, String>>,
    ) -> bool {
        if self.closed.load(Ordering::Acquire) {
            return false;
        }
        let console_eval = cfg!(debug_assertions) && self.config.devtools.console_eval;
        match self.resolve_devtools_script(target_surface) {
            Ok(script) => script.dispatch_devtools_query(query, reply, console_eval),
            Err(message) => {
                let _ = reply.send(Err(message));
                true
            }
        }
    }

    pub(super) fn unregister_window(&self, id: WindowId) {
        let mut reg = self
            .registry
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        reg.windows.remove(&id);
        if reg.primary_window == Some(id) {
            reg.primary_window = None;
        }
    }

    pub(super) fn unregister_script(&self, id: ScriptContextId) {
        self.eviction.remove(id);
        self.images.unregister_script_decoder(id);
        self.runtime_scope.cancel_script(id);
        self.registry
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .scripts
            .remove(&id);
    }

    pub(super) fn mark_script_foreground(&self, id: ScriptContextId) {
        self.eviction.mark_foreground(id);
    }

    pub(super) fn mark_script_background(&self, id: ScriptContextId) {
        self.eviction.mark_background(id);
    }

    fn worker_pool(&self) -> Result<WorkerPool, BootError> {
        self.worker_pool
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .clone()
            .ok_or(BootError::Cancelled)
    }

    fn evict_victims(&self, victims: Vec<ScriptContextId>) -> Vec<ScriptContextId> {
        let mut evicted = Vec::new();
        for victim_id in victims {
            let windows: Vec<Arc<WindowCore>> = {
                let reg = self
                    .registry
                    .lock()
                    .unwrap_or_else(|error| error.into_inner());
                reg.windows.values().cloned().collect()
            };
            let mut handled_by_surface = false;
            for window in windows {
                if window.evict_script_if_attached(victim_id) {
                    handled_by_surface = true;
                    break;
                }
            }
            if !handled_by_surface {
                self.eviction.remove(victim_id);
                self.images.unregister_script_decoder(victim_id);
                let script = self
                    .registry
                    .lock()
                    .unwrap_or_else(|error| error.into_inner())
                    .scripts
                    .remove(&victim_id);
                if let Some(script) = script {
                    script.close_inner(false);
                    self.runtime_scope.cancel_script(victim_id);
                }
            }
            evicted.push(victim_id);
        }
        evicted
    }
}

impl RuntimeHandle for RuntimeCore {
    fn id(&self) -> RuntimeId {
        self.id
    }

    fn execution_policy(&self) -> ScriptExecutionPolicy {
        self.script_lanes.policy()
    }

    fn eviction_policy(&self) -> ScriptEvictionPolicy {
        self.eviction.policy()
    }

    fn create_shared_state_group(&self) -> SharedStateGroup {
        SharedStateGroup::default()
    }

    fn create_window(&self, spec: WindowSpec) -> Result<Arc<dyn WindowHandle>, BootError> {
        if self.closed.load(Ordering::Acquire) {
            return Err(BootError::Cancelled);
        }
        let Some(self_arc) = self.self_weak.upgrade() else {
            return Err(BootError::Cancelled);
        };
        let window = WindowCore::new(
            &self_arc,
            Arc::clone(&self.raster),
            Arc::clone(&self.images),
            spec,
        );
        let id = window.id();
        {
            let mut reg = self
                .registry
                .lock()
                .unwrap_or_else(|error| error.into_inner());
            if self.closed.load(Ordering::Acquire) {
                drop(reg);
                window.close_inner(false);
                return Err(BootError::Cancelled);
            }
            reg.windows.insert(id, Arc::clone(&window));
        }
        Ok(window as Arc<dyn WindowHandle>)
    }

    fn create_script_context(&self, spec: ScriptSpec) -> Result<Arc<dyn ScriptHandle>, BootError> {
        if self.closed.load(Ordering::Acquire) {
            return Err(BootError::Cancelled);
        }
        let Some(self_arc) = self.self_weak.upgrade() else {
            return Err(BootError::Cancelled);
        };
        let worker_pool = self.worker_pool()?;
        let acquired = self.script_lanes.acquire_lane()?;
        let script_decoder = Arc::clone(&spec.decoder);
        let script = ScriptCore::new(
            self.id,
            Arc::downgrade(&self_arc),
            spec,
            self.script_lanes.policy(),
            Arc::clone(&self.fonts),
            Arc::clone(&self.images),
            Arc::clone(&self.raster),
            Arc::clone(&self.loader),
            self.plugin_bundle,
            self.diagnostics.clone(),
            Arc::clone(&self.runtime_scope),
            worker_pool,
            acquired,
        );
        let id = script.id();
        self.images.register_script_decoder(id, script_decoder);
        {
            let mut reg = self
                .registry
                .lock()
                .unwrap_or_else(|error| error.into_inner());
            if self.closed.load(Ordering::Acquire) {
                drop(reg);
                self.images.unregister_script_decoder(id);
                script.close_inner(false);
                return Err(BootError::Cancelled);
            }
            reg.scripts.insert(id, Arc::clone(&script));
        }
        self.eviction.mark_background(id);
        Ok(script as Arc<dyn ScriptHandle>)
    }

    /// Validates and routes an inbound URL to a target window.
    ///
    /// Returns `true` when the raw URL passes [`super::validate_inbound_url`] and a
    /// destination window accepts window-level delivery (`WindowHandle::open_url` /
    /// `WindowCallbacks::open_url`).
    ///
    /// Note: when the selected window owns multiple surfaces and none is focused,
    /// `WindowCore::open_url` invokes window-level callbacks without guessing an
    /// arbitrary unfocused surface; therefore `true` reflects window-level acceptance
    /// only and does not guarantee that a specific attached script received
    /// `PlatformCommand::LaunchUrl`.
    fn open_url(&self, url: &str) -> bool {
        if self.closed.load(Ordering::Acquire) {
            return false;
        }
        let Some(url) = super::validate_inbound_url(url) else {
            return false;
        };
        let target = {
            let reg = self
                .registry
                .lock()
                .unwrap_or_else(|error| error.into_inner());
            select_url_target_window(&reg)
        };
        if let Some(window) = target {
            window.open_url(url);
            true
        } else {
            false
        }
    }

    fn trim_memory(&self, level: MemoryPressureLevel) {
        if self.closed.load(Ordering::Acquire) {
            return;
        }
        // Always reclaim GPU/image/raster caches and demote snapshot tiers first.
        self.raster.trim_memory_sync(level);
        let scripts: Vec<Arc<ScriptCore>> = {
            let reg = self
                .registry
                .lock()
                .unwrap_or_else(|error| error.into_inner());
            reg.scripts.values().cloned().collect()
        };
        match level {
            MemoryPressureLevel::Moderate => {
                for script in scripts {
                    script.run_idle_gc_inner();
                }
            }
            MemoryPressureLevel::Background => {
                for script in scripts {
                    script.run_gc_inner();
                }
            }
            MemoryPressureLevel::Critical => {
                for script in scripts {
                    script.run_gc_inner();
                }
                // Under default `Never`, `select_victims` is empty; under `Lru`, evicts oldest background scripts.
                let victims = self.eviction.select_victims(true);
                let _ = self.evict_victims(victims);
            }
        }
    }

    fn evict_lru_background(&self) -> Vec<ScriptContextId> {
        if self.closed.load(Ordering::Acquire) {
            return Vec::new();
        }
        let victims = self.eviction.select_victims(false);
        self.evict_victims(victims)
    }

    fn window_count(&self) -> usize {
        self.registry
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .windows
            .len()
    }

    fn script_count(&self) -> usize {
        self.registry
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .scripts
            .len()
    }

    fn close_and_join(&self) -> Result<(), BootError> {
        if self.closed.swap(true, Ordering::AcqRel) {
            return Ok(());
        }
        #[cfg(any(debug_assertions, feature = "devtools-server"))]
        {
            let _ = self
                .remote
                .lock()
                .unwrap_or_else(|error| error.into_inner())
                .take();
        }
        let (windows, scripts) = {
            let mut reg = self
                .registry
                .lock()
                .unwrap_or_else(|error| error.into_inner());
            reg.primary_window = None;
            let windows: Vec<Arc<WindowCore>> = reg.windows.drain().map(|(_, w)| w).collect();
            let scripts: Vec<Arc<ScriptCore>> = reg.scripts.drain().map(|(_, s)| s).collect();
            (windows, scripts)
        };
        // Strict reverse teardown: Windows(Surface DropWait) -> ScriptContexts -> ScriptLanes -> SharedRaster -> SharedImage -> RuntimeScope -> WorkerPool.
        for window in windows {
            window.close_inner(false);
        }
        for script in scripts {
            script.close_inner(false);
        }
        let lanes_result = self.script_lanes.shutdown_and_join();
        let raster_result = self.raster.shutdown_and_join();
        self.images.close();
        self.runtime_scope.close();
        self.worker_pool
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .take();
        lanes_result?;
        raster_result
    }
}

/// Process-wide backend factory parameterized by a language [`ProgramLoader`].
pub struct HostEngineBackendFactory {
    loader: Arc<dyn ProgramLoader>,
}

impl HostEngineBackendFactory {
    pub fn new(loader: Arc<dyn ProgramLoader>) -> Self {
        Self { loader }
    }

    pub fn install(loader: Arc<dyn ProgramLoader>) -> bool {
        embedder::install_backend_factory(Arc::new(Self::new(loader)))
    }
}

impl EngineBackendFactory for HostEngineBackendFactory {
    fn default_sans_font(&self) -> &'static [u8] {
        crate::raster::DEFAULT_SANS_FONT
    }

    fn create_runtime(&self, spec: RuntimeSpec) -> Result<Arc<dyn RuntimeHandle>, BootError> {
        let runtime = RuntimeCore::create(spec, Arc::clone(&self.loader))?;
        Ok(runtime as Arc<dyn RuntimeHandle>)
    }
}
