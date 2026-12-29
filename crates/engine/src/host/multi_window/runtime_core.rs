//! Root framework runtime (`ImpastoRuntime`) owning shared heavy resources,
//! [`SharedRasterEngine`], [`SharedImageService`], [`SharedFontRegistry`],
//! [`ScriptLanePool`], [`RuntimePluginScope`], [`EvictionController`], and all
//! child [`WindowCore`] / [`ScriptCore`] instances.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, Weak};

use embedder::plugin::{PluginBundle, RuntimePluginScope};
use embedder::{
    BootError, EngineBackendFactory, MemoryPressureLevel, RuntimeHandle, RuntimeId, RuntimeSpec,
    ScriptContextId, ScriptEvictionPolicy, ScriptExecutionPolicy, ScriptHandle, ScriptSpec,
    SharedStateGroup, WindowHandle, WindowId, WindowSpec, WorkerPool,
};

use super::eviction::EvictionController;
use super::plugin_router;
use super::script_core::ScriptCore;
use super::shared_images::SharedImageService;
use super::shared_raster::SharedRasterEngine;
use super::shared_resources::{ScriptLanePool, SharedFontRegistry};
use super::window_core::WindowCore;
use crate::session::ProgramLoader;

struct RuntimeRegistry {
    windows: HashMap<WindowId, Arc<WindowCore>>,
    scripts: HashMap<ScriptContextId, Arc<ScriptCore>>,
}

/// Rust backend for one `ImpastoRuntime`.
pub struct RuntimeCore {
    id: RuntimeId,
    self_weak: Weak<Self>,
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
            spec.cache_dir.as_deref(),
        )?;
        raster.attach_image_pipeline(images.loader(), images.registry(), images.upload_slot());
        let runtime_scope = Arc::new(RuntimePluginScope::new(id, spec.paths, images.registry()));
        let script_lanes = Arc::new(ScriptLanePool::new(spec.execution_policy));
        Ok(Arc::new_cyclic(|self_weak| Self {
            id,
            self_weak: Weak::clone(self_weak),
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
                scripts: HashMap::new(),
            }),
            closed: AtomicBool::new(false),
        }))
    }

    pub fn runtime_plugin_scope(&self) -> &Arc<RuntimePluginScope> {
        &self.runtime_scope
    }

    pub(super) fn unregister_window(&self, id: WindowId) {
        self.registry
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .windows
            .remove(&id);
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
            Arc::downgrade(&self_arc),
            spec,
            self.script_lanes.policy(),
            Arc::clone(&self.fonts),
            Arc::clone(&self.images),
            Arc::clone(&self.raster),
            Arc::clone(&self.loader),
            self.plugin_bundle,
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

    fn open_url(&self, url: &str) -> bool {
        let target = {
            let reg = self
                .registry
                .lock()
                .unwrap_or_else(|error| error.into_inner());
            reg.windows
                .values()
                .find(|window| window.focused_surface().is_some())
                .cloned()
                .or_else(|| reg.windows.values().next().cloned())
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
        let (windows, scripts) = {
            let mut reg = self
                .registry
                .lock()
                .unwrap_or_else(|error| error.into_inner());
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
