//! Bottom-layer inversion bridge between `impasto-embedder` and `impasto-engine`.
//!
//! `impasto-embedder` owns the OS shells (macOS, iOS, Android) and platform primitives
//! without depending on `impasto-engine`, Skia, or any language runtime. At startup,
//! `impasto` installs the engine launcher implemented by `impasto-engine::host`.

use std::any::Any;
use std::fmt;

#[cfg(any(target_os = "macos", target_os = "ios"))]
use std::ffi::c_void;
#[cfg(any(target_os = "macos", target_os = "ios"))]
use std::time::Duration;

use crate::plugin::FrameGeometry;
#[cfg(any(target_os = "ios", target_os = "macos"))]
use crate::plugin::{MetalNv12Chroma, MetalTexture};
#[cfg(any(target_os = "android", target_env = "ohos"))]
use crate::types::raster::HardwareBufferHandle;
use crate::types::raster::{PixelSize, RawSurfaceHandle, Status};

/// Language-agnostic packaged program payload handed by a platform shell to the engine launcher.
pub struct ProgramRequest {
    pub name: String,
    pub bytes: Vec<u8>,
    pub bytecode: bool,
    pub modules: Option<Vec<String>>,
    pub trace: bool,
}

/// Opaque surface handle owned by [`RasterBackendHost`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct RenderSurfaceId(pub u64);

/// Opaque Apple Metal slice encoding batch handle owned by [`RasterBackendHost`].
#[cfg(any(target_os = "macos", target_os = "ios"))]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct MetalSliceBatchId(pub u64);

/// Type-erased GPU image owned by the engine's rasterizer backend.
pub struct GpuImageBox {
    inner: Box<dyn Any + Send>,
    geometry: Option<FrameGeometry>,
}

impl GpuImageBox {
    pub fn new<T: Any + Send>(value: T) -> Self {
        Self {
            inner: Box::new(value),
            geometry: None,
        }
    }

    pub fn with_geometry(mut self, geometry: FrameGeometry) -> Self {
        self.geometry = Some(geometry);
        self
    }

    pub fn geometry(&self) -> Option<FrameGeometry> {
        self.geometry
    }

    pub fn downcast_ref<T: Any>(&self) -> Option<&T> {
        self.inner.downcast_ref::<T>()
    }

    pub fn downcast_mut<T: Any>(&mut self) -> Option<&mut T> {
        self.inner.downcast_mut::<T>()
    }

    pub fn downcast<T: Any>(self) -> Result<Box<T>, Self> {
        let geometry = self.geometry;
        self.inner
            .downcast::<T>()
            .map_err(|inner| Self { inner, geometry })
    }
}

impl fmt::Debug for GpuImageBox {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("GpuImageBox(..)")
    }
}

/// Engine-implemented raster surface and texture import bridge called by platform `Surface`s.
pub trait RasterBackendHost {
    fn as_any_mut(&mut self) -> &mut dyn Any;

    /// # Safety
    /// The caller guarantees the OS handle inside `handle` stays live until
    /// [`Self::drop_surface`] is called for the returned surface id.
    #[expect(
        unsafe_code,
        reason = "creates a GPU surface from a raw OS window/layer handle"
    )]
    unsafe fn create_surface(
        &mut self,
        handle: RawSurfaceHandle,
        pixels: PixelSize,
    ) -> Result<RenderSurfaceId, Status>;

    fn drop_surface(&mut self, surface: RenderSurfaceId);

    fn recover_surface(
        &mut self,
        surface: RenderSurfaceId,
        pixels: PixelSize,
    ) -> Result<(), Status>;

    fn present(&mut self, surface: RenderSurfaceId, pixels: PixelSize) -> Result<(), Status>;

    fn render_rgba(&mut self, pixels: PixelSize) -> Result<Vec<u8>, Status>;

    #[cfg(any(target_os = "macos", target_os = "ios"))]
    fn prepare_metal_surface(
        &mut self,
        surface: RenderSurfaceId,
        pixels: PixelSize,
    ) -> Result<(), Status>;

    #[cfg(any(target_os = "macos", target_os = "ios"))]
    fn platform_views(&self) -> &[u64];

    #[cfg(any(target_os = "macos", target_os = "ios"))]
    fn note_metal_acquire(&mut self, duration: Duration);

    #[cfg(any(target_os = "macos", target_os = "ios"))]
    fn begin_metal_slices(&mut self, surface: RenderSurfaceId)
    -> Result<MetalSliceBatchId, Status>;

    /// # Safety
    /// `drawable` must be a live `CAMetalDrawable` retained through [`Self::wait_for_metal_schedule`].
    #[cfg(any(target_os = "macos", target_os = "ios"))]
    #[expect(
        unsafe_code,
        reason = "encodes a Metal slice into a raw CAMetalDrawable pointer"
    )]
    unsafe fn encode_metal_slice(
        &mut self,
        batch: MetalSliceBatchId,
        slice: Option<usize>,
        drawable: *mut c_void,
        pixels: PixelSize,
    ) -> Result<(), Status>;

    #[cfg(any(target_os = "macos", target_os = "ios"))]
    fn wait_for_metal_schedule(&mut self, batch: MetalSliceBatchId) -> Result<(), Status>;

    /// # Safety
    /// `texture` must point to a live, immutable `MTLTexture` retained until `release` runs.
    #[cfg(any(target_os = "macos", target_os = "ios"))]
    #[expect(unsafe_code, reason = "imports a foreign Metal texture pointer")]
    unsafe fn import_metal_texture_raw(
        &self,
        texture: *const c_void,
        size: [u32; 2],
        release: Box<dyn FnOnce() + Send + Sync>,
    ) -> Option<GpuImageBox>;

    #[cfg(any(target_os = "macos", target_os = "ios"))]
    fn import_metal_frame(
        &self,
        texture: &MetalTexture,
        chroma: Option<&MetalNv12Chroma>,
        size: [u32; 2],
        geometry: FrameGeometry,
        converted: bool,
    ) -> Option<GpuImageBox>;

    #[cfg(any(target_os = "android", target_env = "ohos"))]
    fn supports_hardware_buffers(&self) -> bool;

    /// # Safety
    /// `buffer` must wrap a live, immutable, GPU-sampleable platform hardware buffer
    /// retained until `release` runs.
    #[cfg(any(target_os = "android", target_env = "ohos"))]
    #[expect(
        unsafe_code,
        reason = "imports a foreign native hardware buffer pointer with optional sync fence"
    )]
    unsafe fn import_hardware_buffer(
        &self,
        buffer: HardwareBufferHandle,
        acquire_fence: Option<std::os::fd::OwnedFd>,
        size: PixelSize,
        release: Box<dyn FnOnce() + Send + Sync>,
    ) -> Result<Option<GpuImageBox>, Status>;

    fn upload_rgba(&self, width: u32, height: u32, rgba: &[u8]) -> Option<GpuImageBox>;
}

#[cfg(feature = "host")]
mod host_bridge {
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::sync::{Arc, OnceLock};

    use super::{GpuImageBox, ProgramRequest, RasterBackendHost};
    use crate::error::BootError;
    use crate::plugin::{FrameGeometry, PluginBundle, PluginServices};
    #[cfg(any(target_os = "ios", target_os = "macos"))]
    use crate::plugin::{MetalNv12Chroma, MetalTexture};
    use crate::ptr::NativePtr;
    use crate::restoration::Restoration;
    use crate::rt::WorkerPool;
    use crate::task_runner::TaskRunner;
    use crate::types::cursor::Cursor;
    use crate::types::images::{ExternalFrame, ImageDecoder};
    use crate::types::metrics::{Metrics, WindowDisplay};
    use crate::types::platform_views::{PlatformViewPlacement, WindowDragRegion};
    use crate::types::pointer::{PointerEvent, PointerHistory};
    use crate::types::raster::{PixelSize, RasterOptions, Status};
    use crate::types::semantics_core::SemanticsAction;
    use crate::types::semantics_project::ProjectedNode;
    use crate::types::session_extra::PlatformViewCapabilitiesFn;
    use crate::types::session_input::{
        BackGesture, ImeUpdate, InputEvent, Lifecycle, PlatformSettings,
    };
    use crate::vsync::{FramePerformanceHint, PowerSource, Vsync, pixel_size};
    use crate::window_session::WindowSession;

    /// Identifies one native window for the lifetime of its `Surface`.
    #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
    pub struct SurfaceId(pub u64);

    impl SurfaceId {
        pub fn fresh() -> Self {
            static NEXT: AtomicU64 = AtomicU64::new(1);
            Self(NEXT.fetch_add(1, Ordering::Relaxed))
        }
    }

    pub struct SurfaceTarget {
        pub id: SurfaceId,
        pub layer: NativePtr,
        pub metrics: Metrics,
        /// Drawable size in physical pixels. Vulkan stores this on the swapchain.
        pub pixels: PixelSize,
    }

    impl SurfaceTarget {
        /// `pixels` is derived from `metrics`. Hosts that know the window buffer
        /// size should overwrite [`Self::pixels`] with that value.
        pub fn new(id: SurfaceId, layer: NativePtr, metrics: Metrics) -> Self {
            Self {
                id,
                layer,
                metrics,
                pixels: pixel_size(metrics),
            }
        }
    }

    pub enum Presented {
        Continue,
        /// The surface finished a dump or asked the process to leave the frame loop.
        Stop,
    }

    /// Imports a producer-owned GPU frame on the render thread.
    pub type ImportExternalFrame =
        Box<dyn Fn(&dyn RasterBackendHost) -> Option<GpuImageBox> + Send>;

    #[cfg(any(target_os = "ios", target_os = "macos"))]
    pub fn metal_frame(
        texture: MetalTexture,
        chroma: Option<MetalNv12Chroma>,
        size: [u32; 2],
        geometry: FrameGeometry,
        converted: bool,
    ) -> ImportExternalFrame {
        Box::new(move |raster| {
            raster.import_metal_frame(&texture, chroma.as_ref(), size, geometry, converted)
        })
    }

    /// Platform-owned native window surface driven on the engine's render thread.
    pub trait Surface {
        fn recover_device(
            &mut self,
            _raster: &mut dyn RasterBackendHost,
            _pixels: PixelSize,
        ) -> Result<(), Status> {
            Err(Status::DeviceLost)
        }

        fn present(
            &mut self,
            raster: &mut dyn RasterBackendHost,
            pixels: PixelSize,
        ) -> Result<Presented, Status>;

        fn present_with_views(
            &mut self,
            raster: &mut dyn RasterBackendHost,
            pixels: PixelSize,
            _views: &[PlatformViewPlacement],
        ) -> Result<Presented, Status> {
            self.present(raster, pixels)
        }

        /// Optional explicit cleanup hook called with the raster backend before drop.
        fn close(&mut self, _raster: &mut dyn RasterBackendHost) {}
    }

    /// Opens one platform surface on the render thread.
    pub type SurfaceOpener = dyn FnMut(&mut dyn RasterBackendHost, SurfaceTarget) -> Result<Box<dyn Surface>, Status>
        + Send;

    pub type OpenSurface = Box<SurfaceOpener>;

    /// Platform-originated commands posted from OS threads into the running engine.
    pub enum PlatformCommand {
        Pointer(PointerEvent),
        PointerMoves {
            event: PointerEvent,
            history: Box<PointerHistory>,
        },
        Input(InputEvent),
        BackGesture(BackGesture),
        ImeDismissed,
        Metrics(Metrics),
        WindowDisplay(WindowDisplay),
        PowerSource(PowerSource),
        WindowStateChanged(String),
        Settings(PlatformSettings),
        Lifecycle(Lifecycle),
        Invalidate,
        MemoryWarning,
        WindowFocus(bool),
        PointerExit(PointerEvent),
        SemanticsEnabled(bool),
        AutofillEnabled(bool),
        SemanticsAction(SemanticsAction),
        LaunchUrl(String),
        #[cfg(debug_assertions)]
        Development {
            action: crate::dev_channel::Action,
            reply: std::sync::mpsc::SyncSender<Result<&'static str, String>>,
        },
        SurfaceReady(SurfaceTarget),
        SurfaceChanged {
            id: SurfaceId,
            metrics: Metrics,
            pixels: PixelSize,
        },
        SurfaceDestroyed {
            id: SurfaceId,
        },
        ExternalTexture {
            source: String,
            frame: Option<ExternalFrame>,
        },
        ExternalTextureRejected,
        ExternalTextureGeometry {
            source: String,
            geometry: FrameGeometry,
        },
        ExternalGpuTexture {
            source: String,
            frame: Option<ImportExternalFrame>,
        },
        ReloadImage(String),
        ImageSchemeChanged(String),
        Shutdown,
    }

    impl PlatformCommand {
        /// Whether this command carries interactive user input that should arm vsync
        /// synchronously when posted on the active UI/platform thread.
        #[must_use]
        pub const fn is_interactive_input(&self) -> bool {
            matches!(
                self,
                Self::Pointer(_)
                    | Self::PointerMoves { .. }
                    | Self::PointerExit(_)
                    | Self::Input(_)
                    | Self::ImeDismissed
                    | Self::BackGesture(_)
                    | Self::SemanticsAction(_)
            )
        }
    }

    /// Sink implemented by `impasto-engine::host` to receive [`PlatformCommand`]s.
    pub trait PlatformCommandSink: Send + Sync {
        fn post(&self, command: PlatformCommand);

        fn post_batch(&self, commands: &mut dyn Iterator<Item = PlatformCommand>) {
            for command in commands {
                self.post(command);
            }
        }

        #[cfg(debug_assertions)]
        fn post_development(&self, command: PlatformCommand) -> bool;
    }

    /// Thread-safe handle used by OS shells to post commands to the running engine.
    #[derive(Clone)]
    pub struct Poster {
        sink: Arc<dyn PlatformCommandSink>,
    }

    impl Poster {
        pub fn new(sink: Arc<dyn PlatformCommandSink>) -> Self {
            Self { sink }
        }

        pub fn post(&self, command: PlatformCommand) {
            self.sink.post(command);
        }

        pub fn post_batch<I>(&self, commands: I)
        where
            I: IntoIterator<Item = PlatformCommand>,
        {
            let mut iter = commands.into_iter();
            self.sink.post_batch(&mut iter);
        }

        #[cfg(debug_assertions)]
        pub fn post_development(&self, command: PlatformCommand) -> bool {
            self.sink.post_development(command)
        }

        pub fn reload_image(&self, source: &str) {
            self.sink
                .post(PlatformCommand::ReloadImage(source.to_owned()));
        }
    }

    /// Blocking surface-retirement waiter implemented by `impasto-engine::host`.
    pub trait SurfaceDropWait: Send {
        fn wait(self: Box<Self>, id: SurfaceId);
    }

    pub struct DropWait(Box<dyn SurfaceDropWait>);

    impl DropWait {
        pub fn new(inner: Box<dyn SurfaceDropWait>) -> Self {
            Self(inner)
        }

        pub fn wait(self, id: SurfaceId) {
            self.0.wait(id);
        }
    }

    /// Running host link control interface implemented by `impasto-engine::host`.
    pub trait HostLinkHandle: Send + Sync {
        fn poster(&self) -> Poster;
        fn post(&self, command: PlatformCommand) {
            self.poster().post(command);
        }
        fn post_batch(&self, commands: &mut dyn Iterator<Item = PlatformCommand>) {
            self.poster().post_batch(commands);
        }
        fn begin_destroy(&self, id: SurfaceId);
        fn poll_dropped(&self, id: SurfaceId) -> bool;
        fn drop_wait(&self) -> DropWait;
        fn request_shutdown(&self);
        fn shutdown_and_join(&self) -> Result<(), BootError>;
    }

    /// Handle to one running engine window instance.
    pub struct Link(Box<dyn HostLinkHandle>);

    impl Link {
        pub fn new(inner: Box<dyn HostLinkHandle>) -> Self {
            Self(inner)
        }

        pub fn poster(&self) -> Poster {
            self.0.poster()
        }

        pub fn post(&self, command: PlatformCommand) {
            self.0.post(command);
        }

        pub fn post_batch<I>(&self, commands: I)
        where
            I: IntoIterator<Item = PlatformCommand>,
        {
            let mut iter = commands.into_iter();
            self.0.post_batch(&mut iter);
        }

        pub fn reload_image(&self, source: &str) {
            self.0.post(PlatformCommand::ReloadImage(source.to_owned()));
        }

        pub fn begin_destroy(&self, id: SurfaceId) {
            self.0.begin_destroy(id);
        }

        pub fn poll_dropped(&self, id: SurfaceId) -> bool {
            self.0.poll_dropped(id)
        }

        pub fn drop_wait(&self) -> DropWait {
            self.0.drop_wait()
        }

        pub fn request_shutdown(&self) {
            self.0.request_shutdown();
        }

        pub fn shutdown_and_join(&self) -> Result<(), BootError> {
            self.0.shutdown_and_join()
        }
    }

    impl Drop for Link {
        fn drop(&mut self) {
            self.0.request_shutdown();
        }
    }

    /// Services provided by the OS shell to the running engine.
    pub trait Services: Send {
        fn font(&self, family: &str) -> Option<&[u8]>;
        fn shared_font(&self, family: &str) -> Option<Arc<[u8]>> {
            self.font(family).map(Arc::from)
        }
        fn app_display_name(&self) -> Option<&str> {
            None
        }
        fn restoration(&self) -> Option<Restoration> {
            None
        }
        fn back_enabled(&self, _enabled: bool) {}
        fn set_clipboard(&self, _text: &str) -> bool {
            false
        }
        fn set_cursor(&self, _cursor: Cursor) {}
        fn window_session(&self) -> WindowSession {
            WindowSession::default()
        }
        fn unhandled_back(&self) {
            self.request_exit();
        }
        fn semantics(&self, _nodes: &[ProjectedNode]) {}
        fn semantics_include_platform_views(&self) -> bool {
            false
        }
        fn platform_views(&self, _surface: SurfaceId, _views: &[PlatformViewPlacement]) {}
        fn supports_window_drag_regions(&self) -> bool {
            false
        }
        fn window_drag_regions(&self, _surface: SurfaceId, _regions: &[WindowDragRegion]) {}
        fn platform_view_capabilities_fn(&self) -> Option<PlatformViewCapabilitiesFn> {
            None
        }
        fn surface_attached(&self, _surface: SurfaceId) {}
        fn apply_ime(&self, update: &ImeUpdate);
        fn request_exit(&self) {}
        fn inspect_finished(&self) {}
        fn extra_fonts(&self) -> Vec<(String, Vec<u8>)> {
            Vec::new()
        }
        fn system_font_aliases(&self) -> &'static [(&'static str, &'static [&'static str])] {
            &[]
        }
        fn performance_hint(&self) -> Option<Arc<dyn FramePerformanceHint>> {
            None
        }
    }

    /// Platform boot specification passed from OS shells to [`EngineLauncher`].
    pub struct PlatformBoot {
        pub font_family: String,
        pub program: ProgramRequest,
        pub dedicated_ui: bool,
        pub services: Box<dyn Services>,
        pub vsync: Arc<dyn Vsync>,
        pub decoder: Arc<dyn ImageDecoder>,
        pub plugins: Option<PluginBundle>,
        pub plugin_services: PluginServices,
        pub platform_runner: Option<Arc<dyn TaskRunner>>,
        pub initial_url: Option<String>,
        pub raster_options: RasterOptions,
        pub pipeline_cache_dir: Option<PathBuf>,
        pub on_raster_thread_start: Option<Box<dyn FnOnce() + Send>>,
        pub open_surface: OpenSurface,
        pub dump_list: bool,
        pub inspect: Option<PathBuf>,
        pub inspect_dir: Option<PathBuf>,
        pub enable_devtools: bool,
        pub devtools_source_map: Option<Arc<String>>,
        pub config: crate::config::HostConfig,
    }

    /// Engine host launcher registered by `impasto` so OS shells remain engine- and language-agnostic.
    pub trait EngineLauncher: Send + Sync {
        fn default_sans_font(&self) -> &'static [u8];

        fn start_async_with_exit(
            &self,
            worker_pool: WorkerPool,
            boot: Box<dyn FnOnce() -> Result<PlatformBoot, BootError> + Send>,
            on_ready: Box<dyn FnOnce(Result<(), BootError>) + Send>,
            on_exit: Box<dyn FnOnce(Result<(), BootError>) + Send>,
        ) -> Result<Link, BootError>;
    }

    static ENGINE_LAUNCHER: OnceLock<Arc<dyn EngineLauncher>> = OnceLock::new();

    /// Installs the global [`EngineLauncher`] used by OS-initiated platform hosts (iOS / Android).
    pub fn install_engine_launcher(launcher: Arc<dyn EngineLauncher>) -> bool {
        let installed = ENGINE_LAUNCHER.get_or_init(|| Arc::clone(&launcher));
        Arc::ptr_eq(installed, &launcher)
    }

    /// Returns the installed global [`EngineLauncher`], if registered.
    pub fn installed_engine_launcher() -> Option<&'static Arc<dyn EngineLauncher>> {
        ENGINE_LAUNCHER.get()
    }
}

#[cfg(feature = "host")]
pub use host_bridge::*;
