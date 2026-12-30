//! Shared platform host. The platform thread posts commands. The render thread owns
//! the raster, the session, and the surface.

#[cfg(any(target_os = "ios", target_os = "macos"))]
pub use embedder::apple_compositor::{
    self, AppleCompositor, FrameAck, MAX_OVERLAYS, RetainedLayer, acquire_drawable,
};
#[cfg(any(target_os = "ios", target_os = "macos"))]
pub use embedder::apple_frame::{self, NativeMetalFrame};
pub use embedder::config::{
    self, DevtoolsConfig, DevtoolsMode, EditorConfig, EditorScheme, HostConfig, TraceCaptureConfig,
};
#[cfg(debug_assertions)]
pub use embedder::dev_channel;
pub use embedder::display_clock::{SurfaceVsync, WindowDisplayClock};
pub use embedder::error::{self, BootError, SessionError};
pub use embedder::host_helpers::{
    c_str_to_string, external_texture_source, ffi_guard, ffi_guard_with,
};
pub use embedder::load_packaged_asset_bytes;
pub use embedder::ptr::{self, NativePtr};
pub use embedder::restoration::{self, Restoration};
pub use embedder::rt::{self, RuntimeLimits, WeakWorkerPool, WorkerPool};
pub use embedder::runtime_model::{
    AttachScriptOptions, AttachmentGeneration, EngineBackendFactory, EvictReport,
    MemoryPressureLevel, RuntimeHandle, RuntimeId, RuntimeSpec, ScriptContextId,
    ScriptEvictionPolicy, ScriptExecutionPolicy, ScriptHandle, ScriptSpec, ScriptState,
    SurfaceHandle, SurfaceSpec, WindowCallbacks, WindowHandle, WindowId, WindowLifecycle,
    WindowSpec, install_backend_factory, installed_backend_factory,
};
pub use embedder::task_runner::{
    self, CancelHook, MainThreadPoster, ManualTaskRunner, PlatformTaskRunner, SwitchableTaskRunner,
    Task, TaskHandle, TaskQueueId, TaskRunner, TaskRunners, ThreadTaskRunner,
};
pub use embedder::types::platform_views::{self, platform_views_value};
pub use embedder::types::semantics_project::{
    self as semantics, ProjectedNode, content_extent, project, scroll_step,
};
pub use embedder::vsync::{
    FramePerformanceHint, FrameRateHint, PowerSource, Vsync, pixel_size, sanitize_vsync_frame_time,
    snapped_refresh_rate,
};
pub use embedder::window_arbiter::{
    BackArbiter, FocusArbiter, FocusTransition, InsetProjector, WindowSpaceInsets,
};
pub use embedder::window_session::{self, SharedStateGroup, StateEndpointId, WindowSession};

mod command;
mod diagnostics;
mod exec;
mod images;
mod input;
mod log_sub;
pub mod multi_window;
mod plugins;
mod present;
mod queue;
mod runtime;
mod scheduler;
mod surface;
mod timing;
mod watchdog;

use std::sync::Arc;

use crate::session::Metrics;

pub use crate::session::{
    ConsoleLog, FrameTime, Lifecycle, ProgramLoader, ProgramRequest, SessionFactory, SessionOpen,
};
pub use command::{Command, FrameToken, SurfaceId, SurfaceTarget};
pub use diagnostics::telemetry::{ScheduleTiming, TelemetryProfile, mono_ns};
pub use diagnostics::timeline::TraceDetail;
pub use diagnostics::{
    DiagnosticsStore, FrameSample, LogEntry, LogSource, NetEntry, NetKind, NetState, PhaseSample,
};
#[cfg(any(target_os = "ios", target_os = "macos"))]
pub use embedder::bridge::metal_frame;
pub use embedder::bridge::{OpenSurface, Presented, Services, Surface, SurfaceOpener};
#[cfg(target_os = "android")]
pub use embedder::plugin::os::android::AndroidContext;
pub use embedder::plugin::thread::{CpuTopology, ThreadRole};
pub use embedder::plugin::{AppPaths, PluginBundle, PluginServices, Register as PluginRegister};
pub use exec::{RtExec, settle_factory};
pub use images::{
    DecodeTarget, ExternalFrame, ImageDecoder, ImageError, ImageHandle, ImageReady,
    ImportExternalFrame, asset_image_candidates, pixel_count_ok, read_packaged_file,
    unpremultiply_rgba,
};
pub use log_sub::install as install_log;
pub use log_sub::{log_filter_text, set_log_targets};
pub use multi_window::{
    EvictionController, HostEngineBackendFactory, RuntimeCore, ScriptCore, ScriptLanePool,
    SharedFontRegistry, SharedImageService, SharedRasterEngine, SurfaceCore, WindowCore,
};
pub use present::{AfterPresent, after_present};
pub use runtime::{
    DropWait, Link, Poster, console_log, start, start_async, start_async_with_exit, start_on,
};
pub use timing::FrameTiming;
pub use tracing_subscriber::filter::{LevelFilter, Targets};

pub enum Launch {
    /// Invoked on the ui thread. The shaper is created on that thread.
    Session(SessionFactory),
    Migrating(MigratingSessionFactory),
}

pub struct MigratingSessionFactory(SessionFactory);

impl Launch {
    /// Opens a session on a boot queue and moves it to the platform queue after its first submission.
    ///
    /// # Safety
    /// The factory must keep all non-Send state that it creates or receives in
    /// the returned session's ownership graph. The session must quiesce its VM
    /// before moving and must support subsequent use and destruction on the
    /// platform thread.
    #[expect(
        unsafe_code,
        reason = "opening an arbitrary session for migration requires its ownership contract"
    )]
    pub unsafe fn migrating(factory: SessionFactory) -> Self {
        Self::Migrating(MigratingSessionFactory(factory))
    }
}

pub struct Boot {
    pub font_family: String,
    pub launch: Launch,
    pub services: Box<dyn Services>,
    pub vsync: Arc<dyn Vsync>,
    pub decoder: Arc<dyn ImageDecoder>,
    pub modules: Vec<crate::session::Module>,
    pub plugins: Option<PluginBundle>,
    pub plugin_services: PluginServices,
    pub platform_runner: Option<Arc<dyn TaskRunner>>,
    /// Written before `start` so `Linking.getInitialURL` is visible during eval.
    pub launch_url: crate::session::Shared<Option<String>>,
    /// Creates the graphics context on the render thread.
    pub open_raster: Box<
        dyn FnOnce(
                crate::raster::FontLibrary,
            ) -> Result<crate::raster::Rasterizer, crate::raster::Status>
            + Send,
    >,
    pub open_surface: OpenSurface,
    /// Log one line of layer-tree shape after a frame records new layers.
    pub dump_list: bool,
    /// `IMPASTO_INSPECT` directory. The render thread writes timing `frame.json` there.
    pub inspect: Option<std::path::PathBuf>,
    /// Enable the in-app devtools: hub, network recording, and the panic
    /// hook. `None` leaves the process with zero diagnostics overhead.
    pub devtools: Option<Arc<DiagnosticsStore>>,
    /// Bundle source map text for the devtools error page.
    pub devtools_source_map: Option<Arc<String>>,
    /// Directory for one richer `frame.json` after the first successful present.
    /// `IMPASTO_INSPECT`. `None` writes nothing.
    pub inspect_dir: Option<std::path::PathBuf>,
    /// Explicit host, telemetry, tracing, and DevTools configuration.
    pub config: HostConfig,
}

impl Boot {
    pub fn with_module(mut self, module: crate::session::Module) -> Self {
        self.modules.push(module);
        self
    }

    /// Installs a native producer when the owning Raster queue opens.
    pub fn with_gpu_view(
        mut self,
        id: crate::raster::GpuViewId,
        producer: impl crate::raster::GpuViewProducer,
    ) -> Self {
        let open = self.open_raster;
        self.open_raster = Box::new(move |fonts| {
            let mut raster = open(fonts)?;
            raster.register_gpu_view(id, producer).map_err(|error| {
                tracing::error!(target: "impasto::effect", %error, "GPU view registration failed");
                crate::raster::Status::BadScene
            })?;
            Ok(raster)
        });
        self
    }

    /// Turns devtools on. The caller keeps the hub to register the module
    /// on its own; `start` wires recording and the panic hook.
    pub fn with_devtools(mut self) -> Arc<DiagnosticsStore> {
        let hub = Arc::new(DiagnosticsStore::new());
        self.devtools = Some(Arc::clone(&hub));
        hub
    }
}

pub fn metrics(width: f32, height: f32, device_pixel_ratio: f32) -> Metrics {
    Metrics::new(width, height, device_pixel_ratio)
}
