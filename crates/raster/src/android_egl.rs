//! Dynamic EGL + OpenGL ES 3.0 fallback backend for Android API 24+ via Skia Ganesh GL.

use std::ffi::{CStr, CString, c_char, c_int, c_uint, c_void};
use std::ptr::{NonNull, null, null_mut};
use std::sync::Arc;
use std::time::Instant;

use libloading::Library;
use skia_safe::gpu::{self, DirectContext, SurfaceOrigin, ganesh};
use skia_safe::{Color, ColorSpace, ColorType};

use crate::playback::{self, PlaybackOutput};
use crate::{PixelSize, RasterBackend, Rasterizer, RenderSurface, Status};

type EglDisplay = *mut c_void;
type EglConfig = *mut c_void;
type EglContextHandle = *mut c_void;
type EglSurface = *mut c_void;
type EglNativeWindowType = *mut c_void;
type EglNativeDisplayType = *mut c_void;
type EglBool = c_uint;

const EGL_FALSE: EglBool = 0;
const EGL_NO_DISPLAY: EglDisplay = null_mut();
const EGL_NO_CONTEXT: EglContextHandle = null_mut();
const EGL_NO_SURFACE: EglSurface = null_mut();
const EGL_DEFAULT_DISPLAY: EglNativeDisplayType = null_mut();

const EGL_NONE: c_int = 0x3038;
const EGL_RED_SIZE: c_int = 0x3024;
const EGL_GREEN_SIZE: c_int = 0x3023;
const EGL_BLUE_SIZE: c_int = 0x3022;
const EGL_ALPHA_SIZE: c_int = 0x3021;
const EGL_STENCIL_SIZE: c_int = 0x3026;
const EGL_SURFACE_TYPE: c_int = 0x3033;
const EGL_WINDOW_BIT: c_int = 0x0004;
const EGL_RENDERABLE_TYPE: c_int = 0x3040;
const EGL_OPENGL_ES2_BIT: c_int = 0x0004;
const EGL_OPENGL_ES3_BIT: c_int = 0x0040;
const EGL_CONTEXT_CLIENT_VERSION: c_int = 0x3098;

const EGL_BAD_NATIVE_WINDOW: c_int = 0x300B;
const EGL_BAD_SURFACE: c_int = 0x300D;
const EGL_CONTEXT_LOST: c_int = 0x300E;

const GL_RGBA8: c_uint = 0x8058;

struct EglApi {
    _lib: Library,
    get_error: unsafe extern "C" fn() -> c_int,
    get_display: unsafe extern "C" fn(EglNativeDisplayType) -> EglDisplay,
    initialize: unsafe extern "C" fn(EglDisplay, *mut c_int, *mut c_int) -> EglBool,
    choose_config: unsafe extern "C" fn(
        EglDisplay,
        *const c_int,
        *mut EglConfig,
        c_int,
        *mut c_int,
    ) -> EglBool,
    create_context: unsafe extern "C" fn(
        EglDisplay,
        EglConfig,
        EglContextHandle,
        *const c_int,
    ) -> EglContextHandle,
    create_window_surface: unsafe extern "C" fn(
        EglDisplay,
        EglConfig,
        EglNativeWindowType,
        *const c_int,
    ) -> EglSurface,
    make_current:
        unsafe extern "C" fn(EglDisplay, EglSurface, EglSurface, EglContextHandle) -> EglBool,
    swap_buffers: unsafe extern "C" fn(EglDisplay, EglSurface) -> EglBool,
    destroy_surface: unsafe extern "C" fn(EglDisplay, EglSurface) -> EglBool,
    destroy_context: unsafe extern "C" fn(EglDisplay, EglContextHandle) -> EglBool,
    terminate: unsafe extern "C" fn(EglDisplay) -> EglBool,
    get_proc_address: unsafe extern "C" fn(*const c_char) -> *const c_void,
}

impl EglApi {
    fn load() -> Option<Self> {
        #[expect(
            unsafe_code,
            reason = "load standard Android system libEGL.so at runtime"
        )]
        // SAFETY: `libEGL.so` is part of the Android NDK runtime ABI and never unloaded while used.
        unsafe {
            let lib = Library::new("libEGL.so").ok()?;
            let sym = |name: &str| -> Option<*const c_void> {
                let c_name = CString::new(name).ok()?;
                lib.get::<*const c_void>(c_name.as_bytes_with_nul())
                    .ok()
                    .map(|s| *s)
            };
            macro_rules! load_fn {
                ($name:expr, $ty:ty) => {{
                    let ptr = sym($name)?;
                    if ptr.is_null() {
                        return None;
                    }
                    std::mem::transmute::<*const c_void, $ty>(ptr)
                }};
            }
            Some(Self {
                get_error: load_fn!("eglGetError", unsafe extern "C" fn() -> c_int),
                get_display: load_fn!(
                    "eglGetDisplay",
                    unsafe extern "C" fn(EglNativeDisplayType) -> EglDisplay
                ),
                initialize: load_fn!(
                    "eglInitialize",
                    unsafe extern "C" fn(EglDisplay, *mut c_int, *mut c_int) -> EglBool
                ),
                choose_config: load_fn!(
                    "eglChooseConfig",
                    unsafe extern "C" fn(
                        EglDisplay,
                        *const c_int,
                        *mut EglConfig,
                        c_int,
                        *mut c_int,
                    ) -> EglBool
                ),
                create_context: load_fn!(
                    "eglCreateContext",
                    unsafe extern "C" fn(
                        EglDisplay,
                        EglConfig,
                        EglContextHandle,
                        *const c_int,
                    ) -> EglContextHandle
                ),
                create_window_surface: load_fn!(
                    "eglCreateWindowSurface",
                    unsafe extern "C" fn(
                        EglDisplay,
                        EglConfig,
                        EglNativeWindowType,
                        *const c_int,
                    ) -> EglSurface
                ),
                make_current: load_fn!(
                    "eglMakeCurrent",
                    unsafe extern "C" fn(
                        EglDisplay,
                        EglSurface,
                        EglSurface,
                        EglContextHandle,
                    ) -> EglBool
                ),
                swap_buffers: load_fn!(
                    "eglSwapBuffers",
                    unsafe extern "C" fn(EglDisplay, EglSurface) -> EglBool
                ),
                destroy_surface: load_fn!(
                    "eglDestroySurface",
                    unsafe extern "C" fn(EglDisplay, EglSurface) -> EglBool
                ),
                destroy_context: load_fn!(
                    "eglDestroyContext",
                    unsafe extern "C" fn(EglDisplay, EglContextHandle) -> EglBool
                ),
                terminate: load_fn!("eglTerminate", unsafe extern "C" fn(EglDisplay) -> EglBool),
                get_proc_address: load_fn!(
                    "eglGetProcAddress",
                    unsafe extern "C" fn(*const c_char) -> *const c_void
                ),
                _lib: lib,
            })
        }
    }
}

struct EglCore {
    api: EglApi,
    display: EglDisplay,
    config: EglConfig,
    context: EglContextHandle,
}

#[expect(unsafe_code, reason = "EGL handles are only released cleanly on drop")]
// SAFETY: `EglCore` owns valid EGL handles only mutated on teardown or under raster-thread calls.
unsafe impl Send for EglCore {}

#[expect(
    unsafe_code,
    reason = "EGLDisplay access for surface cleanup is thread-safe"
)]
// SAFETY: `EglCore` shared access only destroys owned window surfaces or queries handles.
unsafe impl Sync for EglCore {}

impl Drop for EglCore {
    fn drop(&mut self) {
        #[expect(
            unsafe_code,
            reason = "releasing initialized EGL context and display on drop"
        )]
        // SAFETY: Skia DirectContext and owned EGLSurfaces are already dropped before EglCore.
        unsafe {
            (self.api.make_current)(self.display, EGL_NO_SURFACE, EGL_NO_SURFACE, EGL_NO_CONTEXT);
            if !self.context.is_null() {
                (self.api.destroy_context)(self.display, self.context);
            }
            if !self.display.is_null() {
                (self.api.terminate)(self.display);
            }
        }
    }
}

/// Shared Skia Ganesh GL/EGL context for Android fallback.
pub(crate) struct EglContext {
    // Drop `direct_context` before `core` so Skia GL state tears down while context is alive.
    pub(crate) direct_context: DirectContext,
    core: Arc<EglCore>,
    lost: bool,
}

/// Android `ANativeWindow` surface backed by an `EGLSurface`.
pub(crate) struct EglWindowSurface {
    core: Arc<EglCore>,
    surface: EglSurface,
}

impl Drop for EglWindowSurface {
    fn drop(&mut self) {
        if !self.surface.is_null() {
            #[expect(
                unsafe_code,
                reason = "destroying owned EGLSurface before EglCore teardown"
            )]
            // SAFETY: `self.core` keeps `display` alive until this surface is destroyed.
            unsafe {
                (self.core.api.destroy_surface)(self.core.display, self.surface);
            }
            self.surface = EGL_NO_SURFACE;
        }
    }
}

fn choose_config(api: &EglApi, display: EglDisplay, renderable_bit: c_int) -> Option<EglConfig> {
    let attrs = [
        EGL_SURFACE_TYPE,
        EGL_WINDOW_BIT,
        EGL_RENDERABLE_TYPE,
        renderable_bit,
        EGL_RED_SIZE,
        8,
        EGL_GREEN_SIZE,
        8,
        EGL_BLUE_SIZE,
        8,
        EGL_ALPHA_SIZE,
        8,
        EGL_STENCIL_SIZE,
        8,
        EGL_NONE,
    ];
    let mut config = null_mut();
    let mut count: c_int = 0;
    #[expect(
        unsafe_code,
        reason = "calling eglChooseConfig with stack-allocated attribute array"
    )]
    // SAFETY: `attrs` is terminated by `EGL_NONE` and `config`/`count` are writable locals.
    let ok = unsafe { (api.choose_config)(display, attrs.as_ptr(), &mut config, 1, &mut count) };
    (ok != EGL_FALSE && count > 0 && !config.is_null()).then_some(config)
}

impl EglContext {
    fn make_current(&self, surface: EglSurface) -> Result<(), Status> {
        #[expect(
            unsafe_code,
            reason = "binding EGL context and surface on raster thread"
        )]
        // SAFETY: `display`, `surface`, and `context` are live handles owned by `EglCore`/caller.
        let ok = unsafe {
            (self.core.api.make_current)(self.core.display, surface, surface, self.core.context)
        };
        if ok == EGL_FALSE {
            return Err(map_egl_error(&self.core.api));
        }
        Ok(())
    }

    pub(crate) fn sync_idle(&mut self) {
        let _ = self.direct_context.flush_submit_and_sync_cpu();
    }

    pub(crate) fn is_lost(&mut self) -> bool {
        self.lost || self.direct_context.abandoned()
    }
}

impl EglWindowSurface {
    /// Opens an initial EGL context and window surface from an Android `ANativeWindow`.
    ///
    /// # Safety
    ///
    /// `window` must be a valid retained `ANativeWindow` pointer through surface lifetime.
    #[expect(
        unsafe_code,
        reason = "creating initial EGL display, context, and window surface"
    )]
    pub(crate) unsafe fn open_with_context(
        window: NonNull<c_void>,
        _pixels: PixelSize,
    ) -> Result<(EglContext, Self), Status> {
        let api = EglApi::load().ok_or(Status::NoDevice(RasterBackend::Gles))?;
        // SAFETY: `EGL_DEFAULT_DISPLAY` is standard on Android.
        let display = unsafe { (api.get_display)(EGL_DEFAULT_DISPLAY) };
        if display == EGL_NO_DISPLAY {
            return Err(Status::NoDevice(RasterBackend::Gles));
        }
        let mut major = 0;
        let mut minor = 0;
        // SAFETY: `major` and `minor` point to writable locals for `eglInitialize`.
        if unsafe { (api.initialize)(display, &mut major, &mut minor) } == EGL_FALSE {
            return Err(Status::NoDevice(RasterBackend::Gles));
        }

        let (config, context) = if let Some(cfg) = choose_config(&api, display, EGL_OPENGL_ES3_BIT)
        {
            let ctx_attrs = [EGL_CONTEXT_CLIENT_VERSION, 3, EGL_NONE];
            // SAFETY: `ctx_attrs` is terminated by `EGL_NONE`.
            let ctx =
                unsafe { (api.create_context)(display, cfg, EGL_NO_CONTEXT, ctx_attrs.as_ptr()) };
            if !ctx.is_null() {
                (cfg, ctx)
            } else {
                // SAFETY: `display` is initialized; fallback to GLES 2 on restricted drivers.
                let cfg2 = choose_config(&api, display, EGL_OPENGL_ES2_BIT)
                    .ok_or(Status::NoDevice(RasterBackend::Gles))?;
                let ctx_attrs2 = [EGL_CONTEXT_CLIENT_VERSION, 2, EGL_NONE];
                // SAFETY: `ctx_attrs2` is terminated by `EGL_NONE` and `cfg2` belongs to `display`.
                let ctx2 = unsafe {
                    (api.create_context)(display, cfg2, EGL_NO_CONTEXT, ctx_attrs2.as_ptr())
                };
                if ctx2.is_null() {
                    // SAFETY: `display` was initialized above; terminate on fatal setup failure.
                    let _ = unsafe { (api.terminate)(display) };
                    return Err(Status::NoDevice(RasterBackend::Gles));
                }
                (cfg2, ctx2)
            }
        } else if let Some(cfg) = choose_config(&api, display, EGL_OPENGL_ES2_BIT) {
            let ctx_attrs2 = [EGL_CONTEXT_CLIENT_VERSION, 2, EGL_NONE];
            // SAFETY: `ctx_attrs2` is terminated by `EGL_NONE`.
            let ctx =
                unsafe { (api.create_context)(display, cfg, EGL_NO_CONTEXT, ctx_attrs2.as_ptr()) };
            if ctx.is_null() {
                // SAFETY: `display` was initialized above; terminate on fatal setup failure.
                let _ = unsafe { (api.terminate)(display) };
                return Err(Status::NoDevice(RasterBackend::Gles));
            }
            (cfg, ctx)
        } else {
            // SAFETY: `display` was initialized above; terminate when no config matches.
            let _ = unsafe { (api.terminate)(display) };
            return Err(Status::NoDevice(RasterBackend::Gles));
        };

        let core = Arc::new(EglCore {
            api,
            display,
            config,
            context,
        });
        // SAFETY: `window` is a valid `ANativeWindow` and `core` holds an initialized display.
        let win_surface = unsafe { Self::new_with_core(&core, window)? };
        // SAFETY: `core.display`, `win_surface.surface`, and `core.context` are live handles.
        if unsafe {
            (core.api.make_current)(
                core.display,
                win_surface.surface,
                win_surface.surface,
                core.context,
            )
        } == EGL_FALSE
        {
            return Err(Status::NoDevice(RasterBackend::Gles));
        }

        let interface = gpu::gl::Interface::new_native().or_else(|| {
            gpu::gl::Interface::new_load_with_cstr(|name: &CStr| {
                #[expect(
                    unsafe_code,
                    reason = "resolving OpenGL ES symbol through dynamic eglGetProcAddress"
                )]
                // SAFETY: `name` is a valid NUL-terminated ASCII GL function name with EGL current.
                unsafe {
                    (core.api.get_proc_address)(name.as_ptr())
                }
            })
        });
        let Some(interface) = interface else {
            return Err(Status::NoDevice(RasterBackend::Gles));
        };
        let Some(direct_context) = ganesh::gl::direct_contexts::make_gl(interface, None) else {
            return Err(Status::NoDevice(RasterBackend::Gles));
        };
        tracing::info!(
            target: "impasto::gpu",
            egl_major = major,
            egl_minor = minor,
            "initialized Android Ganesh EGL/GLES backend"
        );
        Ok((
            EglContext {
                direct_context,
                core,
                lost: false,
            },
            win_surface,
        ))
    }

    /// Creates a new `EGLSurface` for an `ANativeWindow` using an existing [`EglContext`].
    ///
    /// # Safety
    ///
    /// `window` must be a valid retained `ANativeWindow` pointer through surface lifetime.
    #[expect(unsafe_code, reason = "wraps native Android window into EGLSurface")]
    pub(crate) unsafe fn new(egl: &EglContext, window: NonNull<c_void>) -> Result<Self, Status> {
        // SAFETY: caller guarantees `window` is live for this surface's lifetime.
        unsafe { Self::new_with_core(&egl.core, window) }
    }

    #[expect(
        unsafe_code,
        reason = "calling eglCreateWindowSurface on valid ANativeWindow"
    )]
    unsafe fn new_with_core(core: &Arc<EglCore>, window: NonNull<c_void>) -> Result<Self, Status> {
        // SAFETY: `window` is non-null and retained by the host; `attribs` is null for defaults.
        let surface = unsafe {
            (core.api.create_window_surface)(core.display, core.config, window.as_ptr(), null())
        };
        if surface == EGL_NO_SURFACE {
            return Err(Status::SurfaceLost);
        }
        Ok(Self {
            core: Arc::clone(core),
            surface,
        })
    }
}

fn map_egl_error(api: &EglApi) -> Status {
    #[expect(
        unsafe_code,
        reason = "reading thread-local EGL error code after failed call"
    )]
    // SAFETY: `eglGetError` is always safe to call after EGL initialization/lookup.
    let err = unsafe { (api.get_error)() };
    match err {
        EGL_CONTEXT_LOST => Status::DeviceLost,
        EGL_BAD_SURFACE | EGL_BAD_NATIVE_WINDOW => Status::SurfaceLost,
        _ => Status::PresentFailed,
    }
}

impl Rasterizer {
    pub(crate) fn present_android_egl(
        &mut self,
        surface: &mut RenderSurface,
        pixels: PixelSize,
    ) -> Result<(), Status> {
        if !pixels.is_usable() {
            return Err(Status::AcquireMiss);
        }
        let width = i32::try_from(pixels.width).map_err(|_| Status::BadScene)?;
        let height = i32::try_from(pixels.height).map_err(|_| Status::BadScene)?;

        self.render_gpu_views_for_frame(pixels);
        self.prepare_offscreen_canvases();

        let generation = {
            let device = self.device.as_ref().ok_or(Status::NotReady)?;
            device.generation
        };
        if surface.device_generation() != generation {
            return Err(Status::DeviceLost);
        }

        let present_start = Instant::now();
        let (out, flush_elapsed, submit_elapsed, submit_done) = {
            let device = self.device.as_ref().ok_or(Status::NotReady)?;
            let mut gpu_ref = device.gpu.borrow_mut();
            let egl = match gpu_ref.as_mut() {
                Some(crate::GpuBackend::Gles(egl)) => egl,
                _ => return Err(Status::NotReady),
            };
            if egl.is_lost() {
                return Err(Status::DeviceLost);
            }
            let egl_surface = match &surface.backend {
                crate::surface::SurfaceBackend::Gles(s) => s,
                _ => return Err(Status::SurfaceLost),
            };
            if let Err(err) = egl.make_current(egl_surface.surface) {
                if err == Status::DeviceLost {
                    egl.lost = true;
                }
                return Err(err);
            }

            let fb = gpu::gl::FramebufferInfo {
                fboid: 0,
                format: GL_RGBA8,
                protected: gpu::Protected::No,
            };
            let rt = ganesh::gl::backend_render_targets::make_gl((width, height), 0, 8, fb);
            let mut skia_surface = gpu::surfaces::wrap_backend_render_target(
                &mut egl.direct_context,
                &rt,
                SurfaceOrigin::BottomLeft,
                ColorType::RGBA8888,
                Some(ColorSpace::new_srgb()),
                None,
            )
            .ok_or(Status::PresentFailed)?;

            let elapsed_secs = self.elapsed_shader_time_secs();
            let encode_start = Instant::now();
            skia_surface.canvas().clear(Color::TRANSPARENT);
            let out = if let Some(frame) = self.frame.as_ref() {
                let mut pic_cache = device.picture_cache.borrow_mut();
                pic_cache.begin_frame();
                playback::render_tree_slice(
                    skia_surface.canvas(),
                    &frame.tree,
                    Some(&frame.picture_index),
                    &self.fonts,
                    &device.textures.entries,
                    &mut self.effects,
                    &mut self.path_cache,
                    &mut device.shadow_cache.borrow_mut(),
                    Some(&mut pic_cache),
                    &frame.compositor_overrides,
                    &frame.shader_uniform_overrides,
                    None,
                    None,
                    None,
                    frame.scale,
                    pixels,
                    elapsed_secs,
                )
            } else {
                PlaybackOutput::default()
            };
            self.stats.encode = encode_start.elapsed();

            let flush_start = Instant::now();
            if egl.direct_context.flush_and_submit().is_err() {
                egl.lost = true;
                return Err(Status::PresentFailed);
            }
            drop(skia_surface);
            let flush_elapsed = flush_start.elapsed();

            let swap_start = Instant::now();
            #[expect(
                unsafe_code,
                reason = "swapping active EGL window buffer after Skia flush"
            )]
            // SAFETY: context and `egl_surface.surface` are current on this thread.
            let ok = unsafe { (egl.core.api.swap_buffers)(egl.core.display, egl_surface.surface) };
            let done = Instant::now();
            let submit_elapsed = done.duration_since(swap_start);
            if ok == EGL_FALSE {
                let err = map_egl_error(&egl.core.api);
                if err == Status::DeviceLost {
                    egl.lost = true;
                }
                return Err(err);
            }
            (out, flush_elapsed, submit_elapsed, done)
        };

        surface.pixels = pixels;
        if let Some(device) = self.device.as_mut() {
            device.advance_retired_frames();
        }
        self.stats.render = out.stats;
        self.stats.flush = flush_elapsed;
        self.stats.queue_submit = submit_elapsed;
        self.stats.submit_done = Some(submit_done);
        self.stats.surface_present = present_start.elapsed();
        self.effect_failures = out.effect_failures;
        Ok(())
    }
}
