//! Dynamic EGL + OpenGL ES 3.0 fallback backend for Android API 26+ via Skia Ganesh GL.

use std::ffi::{CStr, CString, c_char, c_int, c_uint, c_void};
use std::path::Path;
use std::ptr::{NonNull, null, null_mut};
use std::sync::Arc;
use std::time::Instant;

use libloading::Library;
use skia_safe::gpu::{self, DirectContext, SurfaceOrigin, ganesh};
use skia_safe::{Color, ColorSpace, ColorType};

use crate::pipeline_cache::{PersistentCacheHandle, PipelineCacheStats};
use crate::playback::{self, PlaybackOutput};
use crate::{PixelSize, RasterBackend, Rasterizer, RenderSurface, Status};

type EglDisplay = *mut c_void;
type EglConfig = *mut c_void;
type EglContextHandle = *mut c_void;
type EglSurface = *mut c_void;
type EglSync = *mut c_void;
type EglNativeWindowType = *mut c_void;
type EglNativeDisplayType = *mut c_void;
type EglBool = c_uint;

const EGL_FALSE: EglBool = 0;
const EGL_NO_DISPLAY: EglDisplay = null_mut();
const EGL_NO_CONTEXT: EglContextHandle = null_mut();
const EGL_NO_SURFACE: EglSurface = null_mut();
const EGL_NO_SYNC_KHR: EglSync = null_mut();
const EGL_DEFAULT_DISPLAY: EglNativeDisplayType = null_mut();
const EGL_SYNC_FENCE_KHR: c_uint = 0x30F9;
const EGL_SYNC_FLUSH_COMMANDS_BIT_KHR: c_int = 0x0001;
const EGL_FOREVER_KHR: u64 = 0xFFFF_FFFF_FFFF_FFFF;

const EGL_NONE: c_int = 0x3038;
const EGL_RED_SIZE: c_int = 0x3024;
const EGL_GREEN_SIZE: c_int = 0x3023;
const EGL_BLUE_SIZE: c_int = 0x3022;
const EGL_ALPHA_SIZE: c_int = 0x3021;
const EGL_STENCIL_SIZE: c_int = 0x3026;
const EGL_SURFACE_TYPE: c_int = 0x3033;
const EGL_PBUFFER_BIT: c_int = 0x0001;
const EGL_WINDOW_BIT: c_int = 0x0004;
const EGL_RENDERABLE_TYPE: c_int = 0x3040;
const EGL_OPENGL_ES2_BIT: c_int = 0x0004;
const EGL_OPENGL_ES3_BIT: c_int = 0x0040;
const EGL_EXTENSIONS: c_int = 0x3055;
const EGL_HEIGHT: c_int = 0x3056;
const EGL_WIDTH: c_int = 0x3057;
const EGL_CONTEXT_CLIENT_VERSION: c_int = 0x3098;

const EGL_BAD_NATIVE_WINDOW: c_int = 0x300B;
const EGL_BAD_SURFACE: c_int = 0x300D;
const EGL_CONTEXT_LOST: c_int = 0x300E;

const GL_RGBA8: c_uint = 0x8058;
const GL_VENDOR: c_uint = 0x1F00;
const GL_RENDERER: c_uint = 0x1F01;
const GL_VERSION: c_uint = 0x1F02;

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
    create_pbuffer_surface: unsafe extern "C" fn(EglDisplay, EglConfig, *const c_int) -> EglSurface,
    query_string: unsafe extern "C" fn(EglDisplay, c_int) -> *const c_char,
    make_current:
        unsafe extern "C" fn(EglDisplay, EglSurface, EglSurface, EglContextHandle) -> EglBool,
    swap_buffers: unsafe extern "C" fn(EglDisplay, EglSurface) -> EglBool,
    destroy_surface: unsafe extern "C" fn(EglDisplay, EglSurface) -> EglBool,
    destroy_context: unsafe extern "C" fn(EglDisplay, EglContextHandle) -> EglBool,
    terminate: unsafe extern "C" fn(EglDisplay) -> EglBool,
    get_proc_address: unsafe extern "C" fn(*const c_char) -> *const c_void,
    create_sync_khr: Option<unsafe extern "C" fn(EglDisplay, c_uint, *const c_int) -> EglSync>,
    destroy_sync_khr: Option<unsafe extern "C" fn(EglDisplay, EglSync) -> EglBool>,
    client_wait_sync_khr: Option<unsafe extern "C" fn(EglDisplay, EglSync, c_int, u64) -> c_int>,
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
            let get_proc_address = load_fn!(
                "eglGetProcAddress",
                unsafe extern "C" fn(*const c_char) -> *const c_void
            );
            macro_rules! load_ext_fn {
                ($name:expr, $ty:ty) => {{
                    let ptr = (get_proc_address)($name.as_ptr());
                    (!ptr.is_null()).then(|| std::mem::transmute::<*const c_void, $ty>(ptr))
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
                create_pbuffer_surface: load_fn!(
                    "eglCreatePbufferSurface",
                    unsafe extern "C" fn(EglDisplay, EglConfig, *const c_int) -> EglSurface
                ),
                query_string: load_fn!(
                    "eglQueryString",
                    unsafe extern "C" fn(EglDisplay, c_int) -> *const c_char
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
                get_proc_address,
                create_sync_khr: load_ext_fn!(
                    c"eglCreateSyncKHR",
                    unsafe extern "C" fn(EglDisplay, c_uint, *const c_int) -> EglSync
                ),
                destroy_sync_khr: load_ext_fn!(
                    c"eglDestroySyncKHR",
                    unsafe extern "C" fn(EglDisplay, EglSync) -> EglBool
                ),
                client_wait_sync_khr: load_ext_fn!(
                    c"eglClientWaitSyncKHR",
                    unsafe extern "C" fn(EglDisplay, EglSync, c_int, u64) -> c_int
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
    pbuffer: EglSurface,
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
            if !self.pbuffer.is_null() {
                (self.api.destroy_surface)(self.display, self.pbuffer);
            }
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
    // Drop `direct_context` before `_pipeline_cache` and `core` so Skia GL state tears down
    // while both the C++ PersistentCache bridge and EGL context are still alive.
    pub(crate) direct_context: DirectContext,
    _pipeline_cache: Option<PersistentCacheHandle>,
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
                reason = "unbinding and destroying owned EGLSurface before ANativeWindow release"
            )]
            // SAFETY: `self.core` keeps `display` and `context` alive until this surface is destroyed.
            // Unbinding before `eglDestroySurface` ensures the driver disconnects the ANativeWindow
            // producer immediately rather than deferring until a future `eglMakeCurrent`.
            unsafe {
                if !self.core.pbuffer.is_null() {
                    let _ = (self.core.api.make_current)(
                        self.core.display,
                        self.core.pbuffer,
                        self.core.pbuffer,
                        self.core.context,
                    );
                } else {
                    let _ = (self.core.api.make_current)(
                        self.core.display,
                        EGL_NO_SURFACE,
                        EGL_NO_SURFACE,
                        EGL_NO_CONTEXT,
                    );
                }
                (self.core.api.destroy_surface)(self.core.display, self.surface);
            }
            self.surface = EGL_NO_SURFACE;
        }
    }
}

fn choose_config_with_surface_type(
    api: &EglApi,
    display: EglDisplay,
    surface_type: c_int,
    renderable_bit: c_int,
) -> Option<EglConfig> {
    let attrs = [
        EGL_SURFACE_TYPE,
        surface_type,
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

fn choose_config(api: &EglApi, display: EglDisplay, renderable_bit: c_int) -> Option<EglConfig> {
    choose_config_with_surface_type(api, display, EGL_WINDOW_BIT, renderable_bit)
}

fn supports_surfaceless_context(
    api: &EglApi,
    display: EglDisplay,
    major: c_int,
    minor: c_int,
) -> bool {
    if major > 1 || (major == 1 && minor >= 5) {
        return true;
    }
    #[expect(
        unsafe_code,
        reason = "querying static EGL extension string from initialized display"
    )]
    // SAFETY: `display` is initialized; `eglQueryString` returns a static NUL-terminated string or null.
    let raw = unsafe { (api.query_string)(display, EGL_EXTENSIONS) };
    if raw.is_null() {
        return false;
    }
    #[expect(
        unsafe_code,
        reason = "reading NUL-terminated static C string from eglQueryString"
    )]
    // SAFETY: `raw` is non-null and NUL-terminated per EGL spec.
    let exts = unsafe { CStr::from_ptr(raw) }.to_str().unwrap_or("");
    exts.split_ascii_whitespace()
        .any(|ext| ext == "EGL_KHR_surfaceless_context")
}

fn create_es_context(
    api: &EglApi,
    display: EglDisplay,
    surface_type: c_int,
) -> Option<(EglConfig, EglContextHandle)> {
    #[expect(
        unsafe_code,
        reason = "creating EGL context with stack-allocated attribute list"
    )]
    // SAFETY: `display` is initialized and `ctx_attrs`/`ctx_attrs2` are `EGL_NONE`-terminated.
    unsafe {
        if let Some(cfg) =
            choose_config_with_surface_type(api, display, surface_type, EGL_OPENGL_ES3_BIT)
        {
            let ctx_attrs = [EGL_CONTEXT_CLIENT_VERSION, 3, EGL_NONE];
            let ctx = (api.create_context)(display, cfg, EGL_NO_CONTEXT, ctx_attrs.as_ptr());
            if !ctx.is_null() {
                return Some((cfg, ctx));
            }
        }
        let cfg2 = choose_config_with_surface_type(api, display, surface_type, EGL_OPENGL_ES2_BIT)?;
        let ctx_attrs2 = [EGL_CONTEXT_CLIENT_VERSION, 2, EGL_NONE];
        let ctx2 = (api.create_context)(display, cfg2, EGL_NO_CONTEXT, ctx_attrs2.as_ptr());
        (!ctx2.is_null()).then_some((cfg2, ctx2))
    }
}

fn gl_fingerprint(api: &EglApi, major: c_int, minor: c_int) -> String {
    type GlGetStringFn = unsafe extern "C" fn(c_uint) -> *const c_char;
    #[expect(
        unsafe_code,
        reason = "querying static GL_VENDOR, GL_RENDERER, and GL_VERSION strings while EGL context is current"
    )]
    // SAFETY: EGL context is current on this thread; `glGetString` returns static NUL-terminated strings or null.
    let (vendor, renderer, version) = unsafe {
        let lib_gles = Library::new("libGLESv2.so").ok();
        let get_string: Option<GlGetStringFn> = lib_gles
            .as_ref()
            .and_then(|lib| {
                lib.get::<GlGetStringFn>(b"glGetString\0")
                    .ok()
                    .map(|sym| *sym)
            })
            .or_else(|| {
                let ptr = (api.get_proc_address)(c"glGetString".as_ptr());
                (!ptr.is_null()).then(|| std::mem::transmute::<*const c_void, GlGetStringFn>(ptr))
            });
        let read_str = |name: c_uint| -> String {
            let Some(f) = get_string else {
                return String::from("unknown");
            };
            let raw = f(name);
            if raw.is_null() {
                return String::from("unknown");
            }
            CStr::from_ptr(raw).to_string_lossy().into_owned()
        };
        (
            read_str(GL_VENDOR),
            read_str(GL_RENDERER),
            read_str(GL_VERSION),
        )
    };
    format!(
        "{}:{}:egl{major}.{minor}:{vendor}:{renderer}:{version}",
        std::env::consts::OS,
        std::env::consts::ARCH,
    )
}

impl EglContext {
    /// Eagerly initializes an Android EGL/GLES context and Skia `DirectContext` without a window.
    #[expect(
        unsafe_code,
        reason = "initializing surface-less EGL display, context, optional 1x1 pbuffer, and Skia GL DirectContext"
    )]
    pub(crate) fn new(cache_dir: Option<&Path>) -> Result<Self, Status> {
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
        let surfaceless = supports_surfaceless_context(&api, display, major, minor);
        let (config, context, pbuffer_capable) = if let Some((cfg, ctx)) =
            create_es_context(&api, display, EGL_WINDOW_BIT | EGL_PBUFFER_BIT)
        {
            (cfg, ctx, true)
        } else if surfaceless
            && let Some((cfg, ctx)) = create_es_context(&api, display, EGL_WINDOW_BIT)
        {
            (cfg, ctx, false)
        } else {
            // SAFETY: `display` was initialized above; terminate on setup failure.
            let _ = unsafe { (api.terminate)(display) };
            return Err(Status::NoDevice(RasterBackend::Gles));
        };

        let mut pbuffer = EGL_NO_SURFACE;
        let bound_surfaceless = surfaceless && {
            // SAFETY: `display` and `context` are initialized and `surfaceless` support was verified above.
            let ok =
                unsafe { (api.make_current)(display, EGL_NO_SURFACE, EGL_NO_SURFACE, context) };
            ok != EGL_FALSE
        };
        if !bound_surfaceless {
            if !pbuffer_capable {
                // SAFETY: `context` and `display` were created above and are unbound on failure.
                unsafe {
                    (api.destroy_context)(display, context);
                    (api.terminate)(display);
                }
                return Err(Status::NoDevice(RasterBackend::Gles));
            }
            let pb_attrs = [EGL_WIDTH, 1, EGL_HEIGHT, 1, EGL_NONE];
            // SAFETY: `pb_attrs` is terminated by `EGL_NONE` and `config` has `EGL_PBUFFER_BIT`.
            pbuffer = unsafe { (api.create_pbuffer_surface)(display, config, pb_attrs.as_ptr()) };
            let bound_pbuffer = pbuffer != EGL_NO_SURFACE && {
                // SAFETY: `display`, `pbuffer`, and `context` are live EGL handles.
                let ok = unsafe { (api.make_current)(display, pbuffer, pbuffer, context) };
                ok != EGL_FALSE
            };
            if !bound_pbuffer {
                // SAFETY: clean up newly created EGL handles before returning error.
                unsafe {
                    if !pbuffer.is_null() {
                        (api.destroy_surface)(display, pbuffer);
                    }
                    (api.destroy_context)(display, context);
                    (api.terminate)(display);
                }
                return Err(Status::NoDevice(RasterBackend::Gles));
            }
        }

        let core = Arc::new(EglCore {
            api,
            display,
            config,
            context,
            pbuffer,
        });
        let interface = gpu::gl::Interface::new_native().or_else(|| {
            gpu::gl::Interface::new_load_with_cstr(|name: &CStr| {
                // SAFETY: `name` is a valid NUL-terminated ASCII GL function name while EGL is current.
                unsafe { (core.api.get_proc_address)(name.as_ptr()) }
            })
        });
        let Some(interface) = interface else {
            return Err(Status::NoDevice(RasterBackend::Gles));
        };
        let pipeline_cache = cache_dir.and_then(|dir| {
            let fp = gl_fingerprint(&core.api, major, minor);
            PersistentCacheHandle::open(dir, "gles", &fp)
        });
        let mut options = gpu::ContextOptions::new();
        crate::configure_context_options(&mut options);
        if let Some(cache) = pipeline_cache.as_ref() {
            cache.attach_to(&mut options);
        }
        let Some(mut direct_context) =
            ganesh::gl::direct_contexts::make_gl(interface, Some(&options))
        else {
            return Err(Status::NoDevice(RasterBackend::Gles));
        };
        crate::configure_direct_context(&mut direct_context);
        tracing::info!(
            target: "impasto::gpu",
            egl_major = major,
            egl_minor = minor,
            surfaceless = bound_surfaceless,
            "initialized Android Ganesh EGL/GLES backend eagerly"
        );
        Ok(EglContext {
            direct_context,
            _pipeline_cache: pipeline_cache,
            core,
            lost: false,
        })
    }

    pub(crate) fn persist_pipeline_cache(&mut self) {
        // Ganesh GL writes compiled program binaries into `PersistentCache::store()` eagerly.
    }

    pub(crate) fn pipeline_cache_stats(&self) -> Option<PipelineCacheStats> {
        self._pipeline_cache
            .as_ref()
            .map(PersistentCacheHandle::stats)
    }

    pub(crate) fn flush_pipeline_cache_writes(&self) {
        if let Some(cache) = self._pipeline_cache.as_ref() {
            cache.flush_writes();
        }
    }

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

    pub(crate) fn trim_gpu(&mut self) {
        if self.make_current(self.core.pbuffer).is_ok() {
            self.direct_context.free_gpu_resources();
        }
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
        cache_dir: Option<&Path>,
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
            pbuffer: EGL_NO_SURFACE,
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
        let pipeline_cache = cache_dir.and_then(|dir| {
            let fp = gl_fingerprint(&core.api, major, minor);
            PersistentCacheHandle::open(dir, "gles", &fp)
        });
        let mut options = gpu::ContextOptions::new();
        crate::configure_context_options(&mut options);
        if let Some(cache) = pipeline_cache.as_ref() {
            cache.attach_to(&mut options);
        }
        let Some(mut direct_context) =
            ganesh::gl::direct_contexts::make_gl(interface, Some(&options))
        else {
            return Err(Status::NoDevice(RasterBackend::Gles));
        };
        crate::configure_direct_context(&mut direct_context);
        tracing::info!(
            target: "impasto::gpu",
            egl_major = major,
            egl_minor = minor,
            "initialized Android Ganesh EGL/GLES backend"
        );
        Ok((
            EglContext {
                direct_context,
                _pipeline_cache: pipeline_cache,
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
        let (out, flush_elapsed, submit_elapsed, submit_done, completion_sync) = {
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
                    &mut self.text_cache,
                    &mut device.shadow_cache.borrow_mut(),
                    Some(&mut pic_cache),
                    &frame.compositor_overrides,
                    &frame.shader_uniform_overrides,
                    None,
                    crate::damage::viewport_logical_rect(pixels, frame.scale),
                    Some(&frame.bounds.world_bounds),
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
            let completion_sync = if device.needs_async_frame_completion()
                && let (Some(create_sync), Some(_), Some(_)) = (
                    egl.core.api.create_sync_khr,
                    egl.core.api.client_wait_sync_khr,
                    egl.core.api.destroy_sync_khr,
                ) {
                #[expect(
                    unsafe_code,
                    reason = "creating EGL_KHR_fence_sync on current context for GPU completion retirement"
                )]
                // SAFETY: `egl.core.context` is current on this thread and `egl.core.display` is live.
                let sync = unsafe { create_sync(egl.core.display, EGL_SYNC_FENCE_KHR, null()) };
                (sync != EGL_NO_SYNC_KHR).then(|| (Arc::clone(&egl.core), sync.expose_provenance()))
            } else {
                None
            };
            (out, flush_elapsed, submit_elapsed, done, completion_sync)
        };

        surface.pixels = pixels;
        if let Some(device) = self.device.as_mut() {
            if let Some((core, sync_addr)) = completion_sync {
                let done = device.retirements.schedule_wait(move || {
                    if let (Some(wait_sync), Some(destroy_sync)) =
                        (core.api.client_wait_sync_khr, core.api.destroy_sync_khr)
                    {
                        let sync = std::ptr::with_exposed_provenance_mut(sync_addr);
                        #[expect(
                            unsafe_code,
                            reason = "waiting on EGL_KHR_fence_sync from retirement thread per EGL spec"
                        )]
                        // SAFETY: `core` retains `EGLDisplay`; `eglClientWaitSyncKHR` and `eglDestroySyncKHR`
                        // are thread-safe display operations per EGL_KHR_fence_sync.
                        unsafe {
                            let _ = wait_sync(
                                core.display,
                                sync,
                                EGL_SYNC_FLUSH_COMMANDS_BIT_KHR,
                                EGL_FOREVER_KHR,
                            );
                            let _ = destroy_sync(core.display, sync);
                        }
                    }
                });
                device.finish_frame(crate::retire::FrameCompletion::Async(done));
            } else {
                device.finish_frame(crate::retire::FrameCompletion::Immediate);
            }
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
