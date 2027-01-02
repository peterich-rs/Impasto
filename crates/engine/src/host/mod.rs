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
mod present;
mod scheduler;
mod surface;
mod sys;
mod timing;
mod watchdog;

use crate::session::Metrics;

pub use crate::session::{
    ConsoleLog, FrameTime, Lifecycle, ProgramLoader, ProgramRequest, SessionFactory, SessionOpen,
};
pub use command::{FrameToken, SurfaceId, SurfaceTarget};
pub use diagnostics::telemetry::{ScheduleTiming, TelemetryProfile, mono_ns};
pub use diagnostics::timeline::TraceDetail;
pub use diagnostics::{
    DiagnosticsStore, FrameSample, LogEntry, LogSource, NetEntry, NetKind, NetState, PhaseSample,
};
#[cfg(any(target_os = "ios", target_os = "macos"))]
pub use embedder::bridge::metal_frame;
pub use embedder::bridge::{
    DropWait, OpenSurface, Poster, Presented, Services, Surface, SurfaceOpener,
};
#[cfg(target_os = "android")]
pub use embedder::plugin::os::android::AndroidContext;
pub use embedder::plugin::thread::{CpuTopology, ThreadRole};
pub use embedder::plugin::{AppPaths, PluginBundle, PluginServices, Register as PluginRegister};
pub use exec::RtExec;
pub use images::{
    DecodeTarget, ExternalFrame, ImageDecoder, ImageError, ImageHandle, ImageReady,
    ImportExternalFrame, asset_image_candidates, pixel_count_ok, read_packaged_file,
    unpremultiply_rgba,
};
pub use log_sub::install as install_log;
pub use log_sub::{console_log, log_filter_text, set_log_targets};
pub use multi_window::{
    EvictionController, HostEngineBackendFactory, RuntimeCore, ScriptCore, ScriptLanePool,
    SharedFontRegistry, SharedImageService, SharedRasterEngine, WindowCore,
};
pub use present::{AfterPresent, after_present};
pub use timing::FrameTiming;
pub use tracing_subscriber::filter::{LevelFilter, Targets};

pub fn metrics(width: f32, height: f32, device_pixel_ratio: f32) -> Metrics {
    Metrics::new(width, height, device_pixel_ratio)
}
