//! Shared platform host. The platform thread posts commands. The render thread owns
//! the raster, the session, and the surface.

#[cfg(any(target_os = "ios", target_os = "macos"))]
pub mod apple_compositor;
#[cfg(any(target_os = "ios", target_os = "macos"))]
pub use apple_compositor::{
    AppleCompositor, FrameAck, MAX_OVERLAYS, RetainedLayer, acquire_drawable,
};
#[cfg(any(target_os = "ios", target_os = "macos"))]
mod apple_frame;
#[cfg(any(target_os = "ios", target_os = "macos"))]
pub use apple_frame::NativeMetalFrame;
mod command;
mod config;
#[cfg(debug_assertions)]
pub mod dev_channel;
mod diagnostics;
mod error;
mod exec;
mod host;
mod host_helpers;
pub use host_helpers::{
    c_str_to_string, external_texture_source, ffi_guard, ffi_guard_with, load_packaged_asset_bytes,
};
mod images;
mod input;
mod log_sub;
mod platform_views;
mod plugins;
pub use platform_views::platform_views_value;
mod present;
mod ptr;
mod queue;
mod restoration;
mod rt;
mod scheduler;
mod semantics;
mod surface;
mod task_runner;
mod timing;
mod watchdog;
mod window_session;

use std::sync::Arc;

use engine::session::Metrics;

pub use command::{Command, FrameToken, SurfaceId, SurfaceTarget};
pub use config::{
    DevtoolsConfig, DevtoolsMode, EditorConfig, EditorScheme, HostConfig, TraceCaptureConfig,
};
pub use diagnostics::telemetry::{ScheduleTiming, TelemetryProfile, mono_ns};
pub use diagnostics::timeline::TraceDetail;
pub use diagnostics::{
    DiagnosticsStore, FrameSample, LogEntry, LogSource, NetEntry, NetKind, NetState, PhaseSample,
};
pub use engine::session::{FrameTime, Lifecycle};
pub use error::{BootError, SessionError};
pub use exec::{RtExec, settle_factory};
pub use host::{
    DropWait, Link, Poster, console_log, start, start_async, start_async_with_exit, start_on,
};
pub use images::{
    DecodeTarget, ImageDecoder, ImageError, ImageHandle, ImageReady, asset_image_candidates,
    read_packaged_file,
};
pub use images::{ExternalFrame, ImportExternalFrame, pixel_count_ok, unpremultiply_rgba};
#[cfg(target_os = "android")]
pub use impasto::os::android::AndroidContext;
pub use impasto::thread::{CpuTopology, ThreadRole};
pub use impasto::{AppPaths, Register as PluginRegister};
pub use log_sub::install as install_log;
pub use log_sub::{log_filter_text, set_log_targets};
#[cfg(any(target_os = "ios", target_os = "macos"))]
pub use plugins::metal_frame;
pub use plugins::{PluginBundle, PluginServices};
pub use present::{AfterPresent, after_present};
pub use ptr::NativePtr;
pub use restoration::Restoration;
pub use rt::{RuntimeLimits, WeakWorkerPool, WorkerPool};
pub use semantics::{ProjectedNode, content_extent, project, scroll_step};
pub use surface::pixel_size;
pub use task_runner::{
    CancelHook, MainThreadPoster, ManualTaskRunner, PlatformTaskRunner, SwitchableTaskRunner, Task,
    TaskHandle, TaskQueueId, TaskRunner, TaskRunners, ThreadTaskRunner,
};
pub use timing::FrameTiming;
pub use tracing_subscriber::filter::{LevelFilter, Targets};
pub use window_session::WindowSession;

/// QuickJS console callback. Level 3 is an error.
pub type ConsoleLog = Box<dyn Fn(u8, &str)>;

/// Builds the session on the render thread. The closure must not capture the raster.
pub struct SessionOpen {
    pub shaper: Box<dyn engine::text::Shaper>,
    pub log: ConsoleLog,
}

pub type SessionFactory = Box<
    dyn FnOnce(
            SessionOpen,
            engine::session::ModuleConfig,
        ) -> Result<Box<dyn engine::session::Session>, SessionError>
        + Send,
>;

/// Opens one platform surface. `Send` so the shell can hand it to the render thread.
pub type SurfaceOpener = dyn FnMut(&mut raster::Rasterizer, SurfaceTarget) -> Result<Box<dyn Surface>, raster::Status>
    + Send;

pub type OpenSurface = Box<SurfaceOpener>;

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

pub enum Presented {
    Continue,
    /// The surface finished a dump or asked the process to leave the frame loop.
    Stop,
}

/// Receives per-frame CPU durations and lifecycle signals for platform performance
/// schedulers such as Android ADPF (`APerformanceHintSession`).
pub trait FramePerformanceHint: Send + Sync {
    /// Reports the target frame interval and measured CPU work duration for a presented frame.
    fn report_frame(&self, target: std::time::Duration, actual_cpu: std::time::Duration);

    /// Signals the start of a user interaction burst (such as touch down).
    fn notify_interaction(&self) {}

    /// Pauses or resumes performance hint reporting on lifecycle or surface transitions.
    fn set_active(&self, _active: bool) {}
}

pub trait Services: Send {
    fn font(&self, family: &str) -> Option<&[u8]>;
    /// Shared ownership view of the primary font bytes to avoid a second copy during boot.
    fn shared_font(&self, family: &str) -> Option<Arc<[u8]>> {
        self.font(family).map(Arc::from)
    }
    /// Application name supplied by the platform bundle, when available.
    fn app_display_name(&self) -> Option<&str> {
        None
    }
    /// The current task's small saved-state snapshot, when the platform provides one.
    fn restoration(&self) -> Option<Restoration> {
        None
    }
    fn back_enabled(&self, _enabled: bool) {}
    fn set_clipboard(&self, _text: &str) -> bool {
        false
    }
    /// Applies a pointer cursor. Hosts without a desktop pointer may ignore it.
    fn set_cursor(&self, _cursor: engine::style::Cursor) {}
    fn window_session(&self) -> WindowSession {
        WindowSession::default()
    }
    fn unhandled_back(&self) {
        self.request_exit();
    }
    /// Projected semantics nodes. The default ignores them. Called on the render thread.
    fn semantics(&self, _nodes: &[ProjectedNode]) {}
    /// Includes native view slots in the framework's accessibility traversal order.
    fn semantics_include_platform_views(&self) -> bool {
        false
    }
    /// Placement from the most recently submitted frame for a specific surface.
    fn platform_views(&self, _surface: SurfaceId, _views: &[engine::scene::PlatformViewPlacement]) {
    }
    /// Whether this host consumes desktop window drag regions.
    fn supports_window_drag_regions(&self) -> bool {
        false
    }
    /// Paint-ordered window drag/no-drag regions for the most recently presented frame.
    fn window_drag_regions(
        &self,
        _surface: SurfaceId,
        _regions: &[engine::scene::WindowDragRegion],
    ) {
    }
    /// Optional capability query for dynamic native composition views.
    fn platform_view_capabilities_fn(&self) -> Option<engine::session::PlatformViewCapabilitiesFn> {
        None
    }
    /// The current surface is ready to receive window-specific output.
    fn surface_attached(&self, _surface: SurfaceId) {}
    /// Apply one keyboard update. Called on the render thread.
    /// The implementation posts the work to the platform thread.
    fn apply_ime(&self, update: &engine::session::ImeUpdate);
    /// The session wants the process to leave. The default does nothing.
    fn request_exit(&self) {}
    /// `IMPASTO_INSPECT` wrote `frame.json`. The host should leave, like a dump.
    fn inspect_finished(&self) {}
    /// Extra font files registered after the primary family. The default is empty.
    fn extra_fonts(&self) -> Vec<(String, Vec<u8>)> {
        Vec::new()
    }
    /// OS-installed font family aliases resolved through the platform font manager without file I/O.
    fn system_font_aliases(&self) -> &'static [(&'static str, &'static [&'static str])] {
        &[]
    }
    /// Optional platform scheduler hint sink (for example, Android ADPF).
    fn performance_hint(&self) -> Option<Arc<dyn FramePerformanceHint>> {
        None
    }
}

pub trait Surface {
    /// Retires a lost device and its surface. The next present can open the
    /// window again once the host resubmits its current layer tree.
    fn recover_device(
        &mut self,
        _engine: &mut raster::Rasterizer,
        _pixels: raster::PixelSize,
    ) -> Result<(), raster::Status> {
        Err(raster::Status::DeviceLost)
    }

    /// Acquire, draw, and present.
    ///
    /// `pixels` is the current drawable size in physical pixels.
    fn present(
        &mut self,
        raster: &mut raster::Rasterizer,
        pixels: raster::PixelSize,
    ) -> Result<Presented, raster::Status>;

    fn present_with_views(
        &mut self,
        raster: &mut raster::Rasterizer,
        pixels: raster::PixelSize,
        _views: &[engine::scene::PlatformViewPlacement],
    ) -> Result<Presented, raster::Status> {
        self.present(raster, pixels)
    }
}

/// Whether the host device is drawing external (AC/USB) power or running on battery.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum PowerSource {
    #[default]
    External,
    Battery,
}

/// Sanitizes platform display-link timestamps and snaps the frame interval to an
/// integer refresh rate (Hz) to filter hardware floating-point jitter and recover
/// from resume-tick anomalies (`timestamp == 0` or `target <= timestamp`).
pub fn sanitize_vsync_frame_time(
    timestamp_secs: f64,
    target_secs: f64,
    now_secs: f64,
    fallback_hz: f64,
) -> FrameTime {
    let fallback_hz = if fallback_hz.is_finite() && fallback_hz >= 1.0 {
        fallback_hz.clamp(1.0, 1000.0)
    } else {
        60.0
    };
    let start_secs = if timestamp_secs.is_finite() && timestamp_secs > 0.0 {
        timestamp_secs
    } else if now_secs.is_finite() && now_secs > 0.0 {
        now_secs
    } else {
        0.0
    };
    let raw_duration = if target_secs.is_finite() && target_secs > start_secs {
        let delta = target_secs - start_secs;
        if (1.0 / 1000.0..=1.0).contains(&delta) {
            delta
        } else {
            1.0 / fallback_hz
        }
    } else {
        1.0 / fallback_hz
    };
    let snapped_hz = (1.0 / raw_duration).round().clamp(1.0, 1000.0);
    let snapped_duration = 1.0 / snapped_hz;
    let vsync_ms = start_secs * 1_000.0;
    let interval_ms = snapped_duration * 1_000.0;
    FrameTime {
        vsync_ms,
        target_ms: (start_secs + snapped_duration) * 1_000.0,
        interval_ms,
        mono_ms: 0.0,
    }
}

/// Converts a positive frame interval in milliseconds to a rounded integer Hz.
pub fn snapped_refresh_rate(interval_ms: f64) -> Option<f32> {
    if !interval_ms.is_finite() || interval_ms <= 0.0 {
        return None;
    }
    let hz = (1_000.0 / interval_ms).round();
    if !(1.0..=1_000.0).contains(&hz) {
        return None;
    }
    #[expect(
        clippy::cast_possible_truncation,
        reason = "clamped integer refresh rate in 1..=1000 fits exactly in f32"
    )]
    Some(hz as f32)
}

/// Preferred display cadence for a UI or compositor frame.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum FrameRateHint {
    /// Prefer the display maximum with a high minimum for active interaction.
    Interactive,
    /// Use the platform's usual display cadence.
    #[default]
    Display,
    /// Prefer 60 frames per second.
    Hz60,
    /// Prefer 30 frames per second.
    Hz30,
    /// Request infrequent redraws at up to 24 Hz.
    Low,
}

impl FrameRateHint {
    /// Minimum, maximum and preferred rates for a variable-refresh display.
    pub fn range(self, display_maximum: f32) -> [f32; 3] {
        let display_maximum = display_maximum.max(1.0);
        let (minimum, maximum): (f32, f32) = match self {
            Self::Interactive => (80.0, display_maximum),
            Self::Display => ((display_maximum * 0.5).max(60.0), display_maximum),
            Self::Hz60 => (30.0, 60.0),
            Self::Hz30 => (24.0, 30.0),
            Self::Low => (10.0, 24.0),
        };
        let maximum = maximum.min(display_maximum);
        [minimum.min(maximum), maximum, maximum]
    }

    pub(crate) fn priority(self) -> u8 {
        match self {
            Self::Low => 0,
            Self::Hz30 => 1,
            Self::Hz60 => 2,
            Self::Display => 3,
            Self::Interactive => 4,
        }
    }
}

pub trait Vsync: Send + Sync {
    fn bind(&self, sink: Arc<dyn Fn(FrameToken, FrameTime) + Send + Sync>);
    fn request_frame(&self, token: FrameToken);
    fn request_frame_with_rate(&self, token: FrameToken, hint: FrameRateHint) {
        let _ = hint;
        self.request_frame(token);
    }
    fn cancel_if_token(&self, token: FrameToken);
}

pub struct Boot {
    pub font_family: String,
    pub launch: Launch,
    pub services: Box<dyn Services>,
    pub vsync: Arc<dyn Vsync>,
    pub decoder: Arc<dyn ImageDecoder>,
    pub modules: Vec<engine::session::Module>,
    pub plugins: Option<PluginBundle>,
    pub plugin_services: PluginServices,
    pub platform_runner: Option<Arc<dyn TaskRunner>>,
    /// Written before `start` so `Linking.getInitialURL` is visible during eval.
    pub launch_url: engine::session::Shared<Option<String>>,
    /// Creates the graphics context on the render thread.
    pub open_raster:
        Box<dyn FnOnce(raster::FontLibrary) -> Result<raster::Rasterizer, raster::Status> + Send>,
    pub open_surface: OpenSurface,
    /// Log one line of layer-tree shape after a frame records new layers.
    pub dump_list: bool,
    /// `IMPASTO_INSPECT` directory. The render thread writes timing `frame.json` there.
    pub inspect: Option<std::path::PathBuf>,
    /// Directory for the xlog file sink. `None` keeps console and devtools only.
    pub log_dir: Option<std::path::PathBuf>,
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
    pub fn with_module(mut self, module: engine::session::Module) -> Self {
        self.modules.push(module);
        self
    }

    /// Installs a native producer when the owning Raster queue opens.
    pub fn with_gpu_view(
        mut self,
        id: raster::GpuViewId,
        producer: impl raster::GpuViewProducer,
    ) -> Self {
        let open = self.open_raster;
        self.open_raster = Box::new(move |fonts| {
            let mut raster = open(fonts)?;
            raster.register_gpu_view(id, producer).map_err(|error| {
                tracing::error!(target: "impasto::effect", %error, "GPU view registration failed");
                raster::Status::BadScene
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

#[cfg(test)]
mod tests {
    use super::{FrameRateHint, sanitize_vsync_frame_time, snapped_refresh_rate};

    #[test]
    fn frame_rate_hint_display_uses_flutter_style_floor() {
        assert_eq!(FrameRateHint::Display.range(120.0), [60.0, 120.0, 120.0]);
        assert_eq!(FrameRateHint::Display.range(60.0), [60.0, 60.0, 60.0]);
        assert_eq!(FrameRateHint::Display.range(144.0), [72.0, 144.0, 144.0]);
        assert_eq!(
            FrameRateHint::Interactive.range(120.0),
            [80.0, 120.0, 120.0]
        );
        assert_eq!(FrameRateHint::Hz60.range(120.0), [30.0, 60.0, 60.0]);
        assert_eq!(FrameRateHint::Hz30.range(120.0), [24.0, 30.0, 30.0]);
        assert_eq!(FrameRateHint::Low.range(120.0), [10.0, 24.0, 24.0]);
    }

    #[test]
    fn sanitize_vsync_recovers_resume_anomalies_and_snaps_jitter() {
        // 59.998 Hz jitter snaps cleanly to 60 Hz.
        let jitter = sanitize_vsync_frame_time(10.0, 10.0 + 1.0 / 59.998, 10.0, 120.0);
        assert_eq!(snapped_refresh_rate(jitter.interval_ms), Some(60.0));
        assert!((jitter.vsync_ms - 10_000.0).abs() < 1e-6);
        assert!((jitter.target_ms - (10_000.0 + 1_000.0 / 60.0)).abs() < 1e-6);

        // 119.98 Hz ProMotion jitter snaps to 120 Hz.
        let promo = sanitize_vsync_frame_time(5.0, 5.0 + 1.0 / 119.98, 5.0, 120.0);
        assert_eq!(snapped_refresh_rate(promo.interval_ms), Some(120.0));

        // Zero timestamp + inverted target on display-link resume falls back to now + fallback Hz.
        let resume = sanitize_vsync_frame_time(0.0, 0.0, 42.5, 120.0);
        assert!((resume.vsync_ms - 42_500.0).abs() < 1e-6);
        assert_eq!(snapped_refresh_rate(resume.interval_ms), Some(120.0));

        // Target behind timestamp uses fallback Hz without dropping the frame.
        let inverted = sanitize_vsync_frame_time(100.0, 99.9, 100.0, 60.0);
        assert!((inverted.vsync_ms - 100_000.0).abs() < 1e-6);
        assert_eq!(snapped_refresh_rate(inverted.interval_ms), Some(60.0));

        // NaN inputs never produce NaN intervals.
        let nan = sanitize_vsync_frame_time(f64::NAN, f64::NAN, 12.0, f64::NAN);
        assert!((nan.vsync_ms - 12_000.0).abs() < 1e-6);
        assert_eq!(snapped_refresh_rate(nan.interval_ms), Some(60.0));
    }
}
