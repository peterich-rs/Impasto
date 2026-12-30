//! Bottom-most cross-platform OS embedder, platform primitives, and native shell layer.

pub mod abi;
#[cfg(all(feature = "host", any(target_os = "ios", target_os = "macos")))]
pub mod apple_compositor;
#[cfg(all(feature = "host", any(target_os = "ios", target_os = "macos")))]
pub mod apple_frame;
pub mod bridge;
#[cfg(feature = "host")]
pub mod config;
#[cfg(all(feature = "host", debug_assertions))]
pub mod dev_channel;
pub mod dev_protocol;
#[cfg(feature = "host")]
pub mod display_clock;
pub mod error;
#[cfg(feature = "host")]
pub mod ffi_handles;
#[cfg(feature = "host")]
pub mod host_helpers;
pub mod plugin;
#[cfg(feature = "host")]
pub mod ptr;
#[cfg(feature = "host")]
pub mod restoration;
#[cfg(feature = "host")]
pub mod rt;
#[cfg(feature = "host")]
pub mod runtime_model;
#[cfg(feature = "host")]
pub mod task_runner;
pub mod types;
#[cfg(feature = "host")]
pub mod vsync;
#[cfg(feature = "host")]
pub mod window_arbiter;
#[cfg(feature = "host")]
pub mod window_session;

#[cfg(all(feature = "host", target_os = "macos"))]
pub mod macos;

#[cfg(all(feature = "host", target_os = "ios"))]
pub mod ios;

#[cfg(feature = "host")]
pub mod android;

#[cfg(feature = "host")]
pub mod ohos;

#[cfg(all(feature = "host", any(target_os = "ios", target_os = "macos")))]
pub use apple_compositor::{
    AppleCompositor, FrameAck, MAX_OVERLAYS, RetainedLayer, Targets, acquire_drawable,
};
#[cfg(all(feature = "host", any(target_os = "ios", target_os = "macos")))]
pub use apple_frame::NativeMetalFrame;
#[cfg(any(target_os = "ios", target_os = "macos"))]
pub use bridge::MetalSliceBatchId;
#[cfg(all(feature = "host", any(target_os = "ios", target_os = "macos")))]
pub use bridge::metal_frame;
#[cfg(feature = "host")]
pub use bridge::{
    DropWait, ImportExternalFrame, OpenSurface, PlatformCommand, PlatformCommandSink, Poster,
    Presented, Services, Surface, SurfaceDropWait, SurfaceId, SurfaceOpener, SurfaceTarget,
};
pub use bridge::{GpuImageBox, ProgramRequest, RasterBackendHost, RenderSurfaceId};
#[cfg(feature = "host")]
pub use config::{
    DevtoolsConfig, DevtoolsMode, EditorConfig, EditorScheme, HostConfig, TraceCaptureConfig,
};
#[cfg(feature = "host")]
pub use display_clock::{SurfaceVsync, WindowDisplayClock};
pub use error::{BootError, SessionError};
#[cfg(feature = "host")]
pub use host_helpers::{c_str_to_string, external_texture_source, ffi_guard, ffi_guard_with};
#[cfg(target_os = "android")]
pub use plugin::os::android::AndroidContext;
pub use plugin::thread::{CpuTopology, ThreadRole};
pub use plugin::{AppPaths, PluginBundle, PluginServices, Register as PluginRegister};
#[cfg(feature = "host")]
pub use ptr::NativePtr;
#[cfg(feature = "host")]
pub use restoration::Restoration;
#[cfg(feature = "host")]
pub use rt::{RuntimeLimits, WeakWorkerPool, WorkerPool};
#[cfg(feature = "host")]
pub use runtime_model::{
    AttachScriptOptions, AttachmentGeneration, EngineBackendFactory, EvictReport,
    MemoryPressureLevel, RuntimeHandle, RuntimeId, RuntimeSpec, ScriptContextId,
    ScriptEvictionPolicy, ScriptExecutionPolicy, ScriptHandle, ScriptSpec, ScriptState,
    SurfaceHandle, SurfaceSpec, WindowCallbacks, WindowHandle, WindowId, WindowLifecycle,
    WindowSpec, install_backend_factory, installed_backend_factory,
};
#[cfg(feature = "host")]
pub use task_runner::{
    CancelHook, MainThreadPoster, ManualTaskRunner, PlatformTaskRunner, SwitchableTaskRunner, Task,
    TaskHandle, TaskQueueId, TaskRunner, TaskRunners, ThreadTaskRunner,
};
#[cfg(feature = "host")]
pub use types::images::{
    DecodeTarget, ExternalFrame, HardwareAlphaType, HardwareImageBuffer, IMAGE_BODY_LIMIT,
    IMAGE_PIXEL_LIMIT, ImageDecoder, ImageError, ImageHandle, ImageReady, ImageRequest,
    PackagedDecodeAttempt, asset_image_candidates, covers, decode_data_image, display_pixel_size,
    load_packaged_asset_bytes, pixel_count_ok, read_packaged_file, scale_bucket, source_log,
    unpremultiply_rgba,
};
pub use types::platform_views::platform_views_value;
pub use types::raster::SnapshotTierKind;
pub use types::semantics_project::{ProjectedNode, content_extent, project, scroll_step};
pub use types::{FrameTime, Lifecycle, Metrics, TelemetryProfile, TraceDetail};
#[cfg(feature = "host")]
pub use vsync::{
    FramePerformanceHint, FrameRateHint, FrameToken, PowerSource, Vsync, metrics, mono_ns,
    mono_ns_at, pixel_size, sanitize_vsync_frame_time, snapped_refresh_rate,
};
#[cfg(feature = "host")]
pub use window_arbiter::{
    BackArbiter, FocusArbiter, FocusTransition, InsetProjector, WindowSpaceInsets,
};
#[cfg(feature = "host")]
pub use window_session::{SharedStateGroup, StateEndpointId, WindowSession};
