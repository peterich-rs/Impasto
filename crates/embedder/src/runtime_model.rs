//! Orthogonal 4-object host architecture contracts shared across all platform
//! shells (`Android`, `iOS`, `macOS`, `OHOS`) and implemented by `impasto-engine::host`.
//!
//! Ownership is strictly unidirectional:
//! - Host App -> [`RuntimeHandle`] (`ImpastoRuntime`)
//! - `RuntimeHandle` -> [`WindowHandle`] (`ImpastoWindow`) -> [`SurfaceHandle`] (`ImpastoSurface`)
//! - `RuntimeHandle` -> [`ScriptHandle`] (`ImpastoScriptContext`)
//!
//! `ScriptHandle` never strongly retains `SurfaceHandle`, `WindowHandle`, or `RuntimeHandle`.

use std::num::NonZeroUsize;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, OnceLock};

use crate::bridge::{
    DropWait, OpenSurface, PlatformCommand, ProgramRequest, Services, SurfaceId, SurfaceTarget,
};
use crate::config::HostConfig;
use crate::error::{BootError, SessionError};
use crate::plugin::os::{NativeChannel, NativeEventChannel};
use crate::plugin::{AppPaths, ExternalTextureRegistry, PluginBundle, PluginServices};
use crate::task_runner::TaskRunner;
use crate::types::geometry::Rect;
use crate::types::images::ImageDecoder;
use crate::types::metrics::{Metrics, WindowDisplay};
use crate::types::raster::{PixelSize, RasterOptions};
use crate::types::session_input::{BackGesture, PlatformSettings};
use crate::vsync::{PowerSource, Vsync};
use crate::window_arbiter::WindowSpaceInsets;
use crate::window_session::WindowSession;

macro_rules! define_id {
    ($name:ident, $doc:literal) => {
        #[doc = $doc]
        #[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
        pub struct $name(pub u64);

        impl $name {
            pub fn fresh() -> Self {
                static NEXT: AtomicU64 = AtomicU64::new(1);
                Self(NEXT.fetch_add(1, Ordering::Relaxed))
            }
        }
    };
}

define_id!(
    RuntimeId,
    "Unique identifier for one `ImpastoRuntime` instance."
);
define_id!(
    WindowId,
    "Unique identifier for one `ImpastoWindow` instance."
);
define_id!(
    ScriptContextId,
    "Unique identifier for one `ImpastoScriptContext` instance."
);
define_id!(
    AttachmentGeneration,
    "Monotonic generation revoking stale in-flight callbacks after script detach or eviction."
);

/// Current storage tier of a surface's retained eviction/detach snapshot.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SnapshotTierKind {
    #[default]
    None,
    /// Tier 1: GPU-backed (or full-resolution offscreen) `SkImage`.
    GpuImage,
    /// Tier 2: Downscaled 0.5x CPU RGBA bitmap (GPU memory released).
    Bitmap05x,
    /// Tier 3: Theme backdrop fill color only (Critical pressure fallback).
    BackdropOnly,
}

/// Tiered memory pressure levels forwarded to `ImpastoRuntime::trim_memory`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MemoryPressureLevel {
    /// Evict cold decoded images and optional idle JS GC while keeping GPU snapshots.
    Moderate,
    /// Persist pipeline cache, drop non-visible GPU textures, downcast snapshots to Tier 2, force JS GC.
    Background,
    /// Drop Tier 2 snapshot bitmaps (keeping theme backdrop color & state store) and force JS GC.
    Critical,
}

/// Visibility lifecycle of one OS window.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum WindowLifecycle {
    #[default]
    Hidden,
    Inactive,
    Resumed,
}

impl WindowLifecycle {
    pub fn to_session_lifecycle(self, focused: bool) -> crate::types::Lifecycle {
        match (self, focused) {
            (Self::Hidden, _) => crate::types::Lifecycle::Hidden,
            (Self::Inactive, _) => crate::types::Lifecycle::Inactive,
            (Self::Resumed, false) => crate::types::Lifecycle::Inactive,
            (Self::Resumed, true) => crate::types::Lifecycle::Resumed,
        }
    }
}

/// Lifecycle state machine of one `ImpastoScriptContext`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ScriptState {
    Created,
    Preparing,
    Ready,
    Attached,
    Detached,
    Failed,
    Disposed,
}

/// Execution placement policy after background `prepare()` finishes.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ScriptExecutionPolicy {
    /// Boot on a background queue (`ui-boot`), then hand off to the platform UI thread after first frame.
    #[default]
    MainInteractive,
    /// Stay pinned to a bounded pool of background script lanes owned by `ImpastoRuntime`.
    BackgroundPool { max_lanes: NonZeroUsize },
}

/// Policy governing automatic background eviction of `ImpastoScriptContext` instances.
///
/// Defaults to [`Self::Never`]: only tiered `trim_memory` cache reclamation and
/// explicit [`SurfaceHandle::evict_script`] destroy scripts.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ScriptEvictionPolicy {
    #[default]
    Never,
    Lru {
        max_background_contexts: usize,
    },
}

/// Configuration for creating one [`RuntimeHandle`].
pub struct RuntimeSpec {
    pub font_family: String,
    pub primary_font: Option<Arc<[u8]>>,
    pub extra_fonts: Vec<(String, Arc<[u8]>)>,
    pub system_font_aliases: &'static [(&'static str, &'static [&'static str])],
    pub execution_policy: ScriptExecutionPolicy,
    pub eviction_policy: ScriptEvictionPolicy,
    pub raster_options: RasterOptions,
    pub pipeline_cache_dir: Option<PathBuf>,
    pub cache_dir: Option<PathBuf>,
    pub paths: AppPaths,
    pub app_display_name: Option<String>,
    pub decoder: Option<Arc<dyn ImageDecoder>>,
    pub plugins: Option<PluginBundle>,
    pub on_raster_thread_start: Option<Box<dyn FnOnce() + Send>>,
    /// When `true`, raster work runs synchronously on a headless CPU rasterizer (deterministic tests).
    pub local_raster: bool,
    pub config: HostConfig,
}

impl Default for RuntimeSpec {
    fn default() -> Self {
        Self {
            font_family: "Sans".to_owned(),
            primary_font: None,
            extra_fonts: Vec::new(),
            system_font_aliases: &[],
            execution_policy: ScriptExecutionPolicy::default(),
            eviction_policy: ScriptEvictionPolicy::default(),
            raster_options: RasterOptions::default(),
            pipeline_cache_dir: None,
            cache_dir: None,
            paths: AppPaths::default(),
            app_display_name: None,
            decoder: None,
            plugins: None,
            on_raster_thread_start: None,
            local_raster: false,
            config: HostConfig::default(),
        }
    }
}

/// Window-level callbacks from Rust `WindowCore` back to the thin platform window adapter.
pub trait WindowCallbacks: Send + Sync {
    /// Notifies the OS window whether it should intercept back gestures (`OnBackPressedCallback.isEnabled`).
    fn back_enabled_changed(&self, _enabled: bool) {}
    /// Invoked when a committed back gesture was not handled by any surface.
    fn unhandled_back(&self) {}
    /// Invoked when projected window-space drag regions change.
    fn window_drag_regions(&self, _regions: &[crate::types::WindowDragRegion]) {}
    /// Invoked when a URL targets this window and is handled at window scope.
    fn open_url(&self, _url: &str) {}
}

/// Configuration for creating one [`WindowHandle`] inside a runtime.
pub struct WindowSpec {
    pub vsync: Arc<dyn Vsync>,
    pub platform_runner: Option<Arc<dyn TaskRunner>>,
    pub initial_lifecycle: WindowLifecycle,
    pub initial_focus: bool,
    pub initial_settings: PlatformSettings,
    pub initial_insets: WindowSpaceInsets,
    pub native_channel: Option<NativeChannel>,
    pub native_events: Option<NativeEventChannel>,
    #[cfg(target_os = "android")]
    pub android: Option<crate::plugin::os::android::AndroidContext>,
    pub callbacks: Arc<dyn WindowCallbacks>,
}

/// Configuration for creating one [`SurfaceHandle`] inside a window.
pub struct SurfaceSpec {
    pub initial_bounds_in_window: Rect,
    pub initial_pixels: PixelSize,
    pub initial_backdrop_argb: u32,
    pub services: Box<dyn Services>,
    pub open_surface: OpenSurface,
    pub shared_state_group: Option<WindowSession>,
    pub restored_state: Option<String>,
}

/// Configuration for creating one [`ScriptHandle`] inside a runtime.
pub struct ScriptSpec {
    pub program: ProgramRequest,
    pub decoder: Arc<dyn ImageDecoder>,
    pub plugin_services: PluginServices,
    pub initial_url: Option<String>,
    pub shared_state_group: Option<WindowSession>,
    pub enable_devtools: bool,
    pub devtools_source_map: Option<Arc<String>>,
}

/// Options controlling how an [`ImpastoScriptContext`](ScriptHandle) attaches to a [`SurfaceHandle`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AttachScriptOptions {
    /// When `true`, seeds the attached script with the surface's [`Restoration`](crate::Restoration) snapshot.
    pub restore_from_surface_state: bool,
}

impl Default for AttachScriptOptions {
    fn default() -> Self {
        Self {
            restore_from_surface_state: true,
        }
    }
}

/// Result of calling [`SurfaceHandle::evict_script`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct EvictReport {
    pub evicted_script: Option<ScriptContextId>,
    pub kept_snapshot: bool,
    pub revoked_generation: AttachmentGeneration,
}

/// Root framework instance (`ImpastoRuntime`).
pub trait RuntimeHandle: Send + Sync {
    fn id(&self) -> RuntimeId;
    fn execution_policy(&self) -> ScriptExecutionPolicy;
    fn eviction_policy(&self) -> ScriptEvictionPolicy;
    fn create_shared_state_group(&self) -> WindowSession;
    fn create_window(&self, spec: WindowSpec) -> Result<Arc<dyn WindowHandle>, BootError>;
    fn create_script_context(&self, spec: ScriptSpec) -> Result<Arc<dyn ScriptHandle>, BootError>;
    fn open_url(&self, url: &str) -> bool;
    fn trim_memory(&self, level: MemoryPressureLevel);
    fn evict_lru_background(&self) -> Vec<ScriptContextId>;
    fn window_count(&self) -> usize;
    fn script_count(&self) -> usize;
    fn close_and_join(&self) -> Result<(), BootError>;
}

/// OS window instance (`ImpastoWindow`) owning 1..N [`SurfaceHandle`]s and window arbiters.
pub trait WindowHandle: Send + Sync {
    fn id(&self) -> WindowId;
    fn lifecycle(&self) -> WindowLifecycle;
    fn create_surface(&self, spec: SurfaceSpec) -> Result<Arc<dyn SurfaceHandle>, BootError>;
    fn surface_count(&self) -> usize;
    fn set_lifecycle(&self, state: WindowLifecycle);
    fn set_focus(&self, focused: bool);
    fn update_display(&self, display: WindowDisplay);
    fn update_window_insets(&self, insets: WindowSpaceInsets);
    fn update_settings(&self, settings: PlatformSettings);
    fn update_power_source(&self, source: PowerSource);
    fn dispatch_back(&self, gesture: BackGesture) -> bool;
    fn back_enabled(&self) -> bool;
    fn focused_surface(&self) -> Option<SurfaceId>;
    fn open_url(&self, url: &str);
    fn close(&self);
}

/// Embeddable visual surface (`ImpastoSurface`) strongly owned by one [`WindowHandle`].
pub trait SurfaceHandle: Send + Sync {
    fn id(&self) -> SurfaceId;
    fn window_id(&self) -> WindowId;
    fn attachment_generation(&self) -> AttachmentGeneration;
    fn attached_script_id(&self) -> Option<ScriptContextId>;
    fn current_metrics(&self) -> Metrics;
    fn update_bounds_in_window(&self, frame_in_window: Rect, pixels: PixelSize);

    /// OS drawable lifecycle (decoupled from `ScriptHandle`).
    fn native_surface_ready(&self, target: SurfaceTarget);
    fn native_surface_changed(&self, id: SurfaceId, pixels: PixelSize);
    fn begin_destroy_native_surface(&self, id: SurfaceId) -> DropWait;
    fn poll_native_surface_dropped(&self, id: SurfaceId) -> bool;

    /// Script attachment, migration detach, and explicit eviction.
    fn attach_script(
        &self,
        script: Arc<dyn ScriptHandle>,
        options: AttachScriptOptions,
    ) -> Result<AttachmentGeneration, SessionError>;
    fn detach_script(&self, keep_snapshot: bool) -> Option<Arc<dyn ScriptHandle>>;
    fn evict_script(&self, keep_snapshot: bool) -> EvictReport;

    /// Explicit state persistence independent of `ScriptHandle` lifetime.
    fn export_state(&self) -> Option<String>;
    fn import_state(&self, snapshot: Option<&str>);

    /// Two-tier snapshot and backdrop inspection / configuration.
    fn snapshot_tier(&self) -> SnapshotTierKind;
    fn set_backdrop_argb(&self, argb: u32);
    fn external_textures(&self) -> ExternalTextureRegistry;

    fn request_focus(&self);
    fn set_back_enabled(&self, enabled: bool);
    fn set_ime_active(&self, active: bool);
    fn post_command(&self, command: PlatformCommand);
    fn post_command_batch(&self, commands: &mut dyn Iterator<Item = PlatformCommand>) {
        for command in commands {
            self.post_command(command);
        }
    }
    #[cfg(debug_assertions)]
    fn post_development(&self, command: PlatformCommand) -> bool;
    fn close(&self);
}

/// Script execution context (`ImpastoScriptContext`) owning `JsVm + ReactiveGraph + SceneRoot(Tree)`.
pub trait ScriptHandle: Send + Sync {
    fn id(&self) -> ScriptContextId;
    fn state(&self) -> ScriptState;
    fn attached_surface(&self) -> Option<(SurfaceId, AttachmentGeneration)>;
    fn is_running_on_platform_ui(&self) -> bool;
    fn prepare(&self, on_ready: Box<dyn FnOnce(Result<(), BootError>) + Send>);
    fn run_gc(&self);
    fn close(&self);
    fn as_any(&self) -> &(dyn std::any::Any + Send + Sync);
}

/// Process-wide backend factory registered by `impasto` / `impasto-engine::host`.
pub trait EngineBackendFactory: Send + Sync {
    fn default_sans_font(&self) -> &'static [u8];
    fn create_runtime(&self, spec: RuntimeSpec) -> Result<Arc<dyn RuntimeHandle>, BootError>;
}

static BACKEND_FACTORY: OnceLock<Arc<dyn EngineBackendFactory>> = OnceLock::new();

pub fn install_backend_factory(factory: Arc<dyn EngineBackendFactory>) -> bool {
    let installed = BACKEND_FACTORY.get_or_init(|| Arc::clone(&factory));
    Arc::ptr_eq(installed, &factory)
}

pub fn installed_backend_factory() -> Option<&'static Arc<dyn EngineBackendFactory>> {
    BACKEND_FACTORY.get()
}
