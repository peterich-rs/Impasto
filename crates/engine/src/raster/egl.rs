//! Cross-platform dynamic EGL + OpenGL ES 3.0 backend via Skia Ganesh GL
//! (shared across Android, OpenHarmony, and future EGL targets).

use std::ffi::{CStr, CString, c_char, c_int, c_uint, c_void};
use std::path::Path;
use std::ptr::{NonNull, null, null_mut};
use std::sync::Arc;
use std::time::{Duration, Instant};

use libloading::Library;
use skia_safe::gpu::{self, DirectContext, SurfaceOrigin, ganesh};
use skia_safe::{AlphaType, BlendMode, ColorSpace, ColorType, ImageInfo, Paint, Surface};

use crate::raster::pipeline_cache::{PersistentCacheHandle, PipelineCacheStats};
use crate::raster::present::{
    BackingPresentMode, CompletionPlan, PresentOutcome, RetainedBackingState,
};
use crate::raster::{
    DamageRect, PixelSize, RasterBackend, Rasterizer, RawSurfaceHandle, RenderSurface, Status,
};

fn extract_egl_window(handle: RawSurfaceHandle) -> Result<NonNull<c_void>, Status> {
    match handle {
        #[cfg(target_os = "android")]
        RawSurfaceHandle::Window {
            window: raw_window_handle::RawWindowHandle::AndroidNdk(ndk),
            ..
        } => Ok(ndk.a_native_window),
        #[cfg(target_env = "ohos")]
        RawSurfaceHandle::Window {
            window: raw_window_handle::RawWindowHandle::OhosNdk(ohos),
            ..
        } => Ok(ohos.native_window),
        _ => Err(Status::SurfaceLost),
    }
}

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
#[cfg(target_env = "ohos")]
const EGL_NATIVE_BUFFER_OHOS: c_uint = 0x34E1;
#[cfg(target_env = "ohos")]
const EGL_IMAGE_PRESERVED_KHR: c_int = 0x30D2;
#[cfg(target_env = "ohos")]
const EGL_NO_IMAGE_KHR: *mut c_void = null_mut();
#[cfg(target_env = "ohos")]
const GL_TEXTURE_EXTERNAL_OES: c_uint = 0x8D65;
#[cfg(target_env = "ohos")]
const GL_TEXTURE_MIN_FILTER: c_uint = 0x2801;
#[cfg(target_env = "ohos")]
const GL_TEXTURE_MAG_FILTER: c_uint = 0x2800;
#[cfg(target_env = "ohos")]
const GL_TEXTURE_WRAP_S: c_uint = 0x2802;
#[cfg(target_env = "ohos")]
const GL_TEXTURE_WRAP_T: c_uint = 0x2803;
#[cfg(target_env = "ohos")]
const GL_LINEAR: c_int = 0x2601;
#[cfg(target_env = "ohos")]
const GL_CLAMP_TO_EDGE: c_int = 0x812F;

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
    #[cfg(target_env = "ohos")]
    create_image_khr: Option<
        unsafe extern "C" fn(
            EglDisplay,
            EglContextHandle,
            c_uint,
            *mut c_void,
            *const c_int,
        ) -> *mut c_void,
    >,
    #[cfg(target_env = "ohos")]
    destroy_image_khr: Option<unsafe extern "C" fn(EglDisplay, *mut c_void) -> EglBool>,
    #[cfg(target_env = "ohos")]
    image_target_texture_2d_oes: Option<unsafe extern "C" fn(c_uint, *mut c_void)>,
    #[cfg(target_env = "ohos")]
    gl_gen_textures: Option<unsafe extern "C" fn(c_int, *mut c_uint)>,
    #[cfg(target_env = "ohos")]
    gl_bind_texture: Option<unsafe extern "C" fn(c_uint, c_uint)>,
    #[cfg(target_env = "ohos")]
    gl_tex_parameteri: Option<unsafe extern "C" fn(c_uint, c_uint, c_int)>,
    #[cfg(target_env = "ohos")]
    gl_delete_textures: Option<unsafe extern "C" fn(c_int, *const c_uint)>,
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
                #[cfg(target_env = "ohos")]
                create_image_khr: load_ext_fn!(
                    c"eglCreateImageKHR",
                    unsafe extern "C" fn(
                        EglDisplay,
                        EglContextHandle,
                        c_uint,
                        *mut c_void,
                        *const c_int,
                    ) -> *mut c_void
                ),
                #[cfg(target_env = "ohos")]
                destroy_image_khr: load_ext_fn!(
                    c"eglDestroyImageKHR",
                    unsafe extern "C" fn(EglDisplay, *mut c_void) -> EglBool
                ),
                #[cfg(target_env = "ohos")]
                image_target_texture_2d_oes: load_ext_fn!(
                    c"glEGLImageTargetTexture2DOES",
                    unsafe extern "C" fn(c_uint, *mut c_void)
                ),
                #[cfg(target_env = "ohos")]
                gl_gen_textures: load_ext_fn!(
                    c"glGenTextures",
                    unsafe extern "C" fn(c_int, *mut c_uint)
                ),
                #[cfg(target_env = "ohos")]
                gl_bind_texture: load_ext_fn!(
                    c"glBindTexture",
                    unsafe extern "C" fn(c_uint, c_uint)
                ),
                #[cfg(target_env = "ohos")]
                gl_tex_parameteri: load_ext_fn!(
                    c"glTexParameteri",
                    unsafe extern "C" fn(c_uint, c_uint, c_int)
                ),
                #[cfg(target_env = "ohos")]
                gl_delete_textures: load_ext_fn!(
                    c"glDeleteTextures",
                    unsafe extern "C" fn(c_int, *const c_uint)
                ),
                _lib: lib,
            })
        }
    }
}

#[cfg(target_env = "ohos")]
struct EglExternalRetirement {
    gl_texture: c_uint,
    egl_image: usize,
    native_window_buffer: usize,
    release: Option<Box<dyn FnOnce() + Send + Sync>>,
}

struct EglCore {
    api: EglApi,
    display: EglDisplay,
    config: EglConfig,
    context: EglContextHandle,
    pbuffer: EglSurface,
    #[cfg(target_env = "ohos")]
    retired_external: std::sync::Mutex<Vec<EglExternalRetirement>>,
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
        #[cfg(target_env = "ohos")]
        self.drain_retired_external();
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

/// Persistent Ganesh GL offscreen FBO surface backing retained partial redraws across swaps.
struct EglBackingSurface {
    surface: Surface,
    pixels: PixelSize,
    device_generation: u64,
    state: RetainedBackingState,
}

/// Android `ANativeWindow` surface backed by an `EGLSurface`.
pub(crate) struct EglWindowSurface {
    core: Arc<EglCore>,
    surface: EglSurface,
    backing: Option<EglBackingSurface>,
}

impl Drop for EglWindowSurface {
    fn drop(&mut self) {
        self.backing = None;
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

impl EglCore {
    /// Unified EGL display + ES3/ES2 context + 1x1 pbuffer fallback (when `!supports_surfaceless_context`)
    /// shared by both `EglContext::new` and `EglWindowSurface::open_with_context`.
    #[expect(
        unsafe_code,
        reason = "initializing EGL display, ES context, and optional 1x1 pbuffer fallback"
    )]
    fn init_shared() -> Result<(Arc<Self>, c_int, c_int), Status> {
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

        Ok((
            Arc::new(Self {
                api,
                display,
                config,
                context,
                pbuffer,
                #[cfg(target_env = "ohos")]
                retired_external: std::sync::Mutex::new(Vec::new()),
            }),
            major,
            minor,
        ))
    }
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
        let (core, major, minor) = EglCore::init_shared()?;
        let bound_surfaceless = core.pbuffer.is_null();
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
        crate::raster::configure_context_options(&mut options);
        if let Some(cache) = pipeline_cache.as_ref() {
            cache.attach_to(&mut options);
        }
        let Some(mut direct_context) =
            ganesh::gl::direct_contexts::make_gl(interface, Some(&options))
        else {
            return Err(Status::NoDevice(RasterBackend::Gles));
        };
        crate::raster::configure_direct_context(&mut direct_context);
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

    fn make_current(&mut self, surface: EglSurface) -> Result<(), Status> {
        #[expect(
            unsafe_code,
            reason = "binding EGL context and surface on raster thread"
        )]
        // SAFETY: `display`, `surface`, and `context` are live handles owned by `EglCore`/caller.
        let ok = unsafe {
            (self.core.api.make_current)(self.core.display, surface, surface, self.core.context)
        };
        if ok == EGL_FALSE {
            let err = map_egl_error(&self.core.api);
            if err == Status::DeviceLost {
                self.lost = true;
            }
            return Err(err);
        }
        Ok(())
    }

    /// Binds `self.core.pbuffer` (or `EGL_NO_SURFACE` when surfaceless) before any offscreen Ganesh GL call.
    pub(crate) fn make_offscreen_current(&mut self) -> Result<(), Status> {
        let pbuffer = self.core.pbuffer;
        self.make_current(pbuffer)
    }

    /// Binds `surface` as current draw/read surface on the raster thread.
    pub(crate) fn make_window_current(&mut self, surface: &EglWindowSurface) -> Result<(), Status> {
        self.make_current(surface.surface)
    }

    pub(crate) fn sync_idle(&mut self) {
        let _ = self.make_offscreen_current();
        let _ = self.direct_context.flush_submit_and_sync_cpu();
    }

    pub(crate) fn try_sync_idle(&mut self) -> bool {
        if self.is_lost() || self.make_offscreen_current().is_err() {
            return false;
        }
        self.direct_context.flush_submit_and_sync_cpu().is_ok()
    }

    pub(crate) fn trim_gpu(&mut self) {
        if self.make_offscreen_current().is_ok() {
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
        handle: RawSurfaceHandle,
        _pixels: PixelSize,
        cache_dir: Option<&Path>,
    ) -> Result<(EglContext, Self), Status> {
        let window = extract_egl_window(handle)?;
        let (core, major, minor) = EglCore::init_shared()?;
        // SAFETY: `window` is a valid native window and `core` holds an initialized display.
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
        crate::raster::configure_context_options(&mut options);
        if let Some(cache) = pipeline_cache.as_ref() {
            cache.attach_to(&mut options);
        }
        let Some(mut direct_context) =
            ganesh::gl::direct_contexts::make_gl(interface, Some(&options))
        else {
            return Err(Status::NoDevice(RasterBackend::Gles));
        };
        crate::raster::configure_direct_context(&mut direct_context);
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
    pub(crate) unsafe fn new(egl: &EglContext, handle: RawSurfaceHandle) -> Result<Self, Status> {
        let window = extract_egl_window(handle)?;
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
            backing: None,
        })
    }

    fn take_backing(&mut self) -> Option<EglBackingSurface> {
        self.backing.take()
    }

    fn set_backing(&mut self, backing: Option<EglBackingSurface>) {
        self.backing = backing;
    }

    fn clear_backing(&mut self) {
        self.backing = None;
    }
}

fn create_egl_backing_surface(
    direct_context: &mut DirectContext,
    pixels: PixelSize,
) -> Option<Surface> {
    let width = i32::try_from(pixels.width).ok()?;
    let height = i32::try_from(pixels.height).ok()?;
    let info = ImageInfo::new(
        (width, height),
        ColorType::RGBA8888,
        AlphaType::Premul,
        Some(ColorSpace::new_srgb()),
    );
    gpu::surfaces::render_target(
        direct_context,
        gpu::Budgeted::Yes,
        &info,
        None,
        SurfaceOrigin::TopLeft,
        None,
        false,
        false,
    )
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

fn build_egl_completion_plan(egl: &EglContext) -> CompletionPlan {
    let (Some(create_sync), Some(_), Some(_)) = (
        egl.core.api.create_sync_khr,
        egl.core.api.client_wait_sync_khr,
        egl.core.api.destroy_sync_khr,
    ) else {
        return CompletionPlan::RequiresGpuDrain;
    };
    #[expect(
        unsafe_code,
        reason = "creating EGL_KHR_fence_sync on current context for GPU completion retirement"
    )]
    // SAFETY: `egl.core.context` is current on this thread and `egl.core.display` is live.
    let sync = unsafe { create_sync(egl.core.display, EGL_SYNC_FENCE_KHR, null()) };
    if sync == EGL_NO_SYNC_KHR {
        return CompletionPlan::RequiresGpuDrain;
    }
    let core = Arc::clone(&egl.core);
    let sync_addr = sync.expose_provenance();
    CompletionPlan::Async(Box::new(move || {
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
    }))
}

impl Rasterizer {
    pub(crate) fn present_egl(
        &mut self,
        surface: &mut RenderSurface,
        pixels: PixelSize,
    ) -> Result<(), Status> {
        if !pixels.is_usable() {
            return Err(Status::AcquireMiss);
        }
        let width = i32::try_from(pixels.width).map_err(|_| Status::BadScene)?;
        let height = i32::try_from(pixels.height).map_err(|_| Status::BadScene)?;

        // Bind the EGL context BEFORE `prepare_window_present` so offscreen Ganesh GL work
        // (GPU view caches, OffscreenCanvas textures) always executes on a current context.
        {
            let device = self.device.as_ref().ok_or(Status::NotReady)?;
            let mut gpu_ref = device.gpu.borrow_mut();
            let egl = match gpu_ref.as_mut() {
                Some(crate::raster::GpuBackend::Gles(egl)) => egl,
                _ => return Err(Status::NotReady),
            };
            if egl.is_lost() {
                return Err(Status::DeviceLost);
            }
            let egl_surface = match &surface.backend {
                Some(crate::raster::surface::SurfaceBackend::Gles(s)) => s,
                _ => return Err(Status::SurfaceLost),
            };
            egl.make_window_current(egl_surface)?;
            #[cfg(target_env = "ohos")]
            egl.core.drain_retired_external();
        }

        let generation = self.prepare_window_present(surface, pixels)?;

        let present_start = Instant::now();
        let has_frame = self.frame.is_some();

        // Ensure retained FBO backing before wrapping FBO 0 or swapping buffers so
        // empty-damage frames skip both redraw and `eglSwapBuffers`.
        let (mut backing, recreated) = {
            let device = self.device.as_ref().ok_or(Status::NotReady)?;
            let mut gpu_ref = device.gpu.borrow_mut();
            let egl = match gpu_ref.as_mut() {
                Some(crate::raster::GpuBackend::Gles(egl)) => egl,
                _ => return Err(Status::NotReady),
            };
            let egl_surface = match &mut surface.backend {
                Some(crate::raster::surface::SurfaceBackend::Gles(s)) => s,
                _ => return Err(Status::SurfaceLost),
            };
            if egl.is_lost() {
                egl_surface.clear_backing();
                return Err(Status::DeviceLost);
            }
            egl.make_window_current(egl_surface)?;
            let existing = egl_surface.take_backing();
            if has_frame {
                match existing {
                    Some(b) if b.pixels == pixels && b.device_generation == generation => {
                        (Some(b), false)
                    }
                    _ => {
                        let created = create_egl_backing_surface(&mut egl.direct_context, pixels)
                            .map(|surface| EglBackingSurface {
                                surface,
                                pixels,
                                device_generation: generation,
                                state: RetainedBackingState::default(),
                            });
                        (created, true)
                    }
                }
            } else {
                (None, true)
            }
        };

        // Empty-damage fast path: skip FBO 0 wrap, blit, flush, and `eglSwapBuffers`.
        if let Some(b) = backing.as_ref()
            && !recreated
            && let Some(plan) = self.resolve_retained_damage(b.state, false, pixels)
            && plan.damage == DamageRect::Empty
        {
            let encode_start = Instant::now();
            let out = self.retained_skip_output(pixels, BackingPresentMode::Retained);
            let encode_elapsed = encode_start.elapsed();
            if let Some(crate::raster::surface::SurfaceBackend::Gles(egl_surface)) =
                &mut surface.backend
            {
                egl_surface.set_backing(backing);
            }
            surface.pixels = pixels;
            self.finish_gpu_frame(CompletionPlan::Immediate);
            self.record_present_outcome(PresentOutcome {
                damage: Some(DamageRect::Empty),
                render: out.stats,
                encode: encode_elapsed,
                flush: Duration::ZERO,
                queue_submit: Duration::ZERO,
                submit_done: None,
                surface_present: present_start.elapsed(),
                effect_failures: out.effect_failures,
            });
            return Ok(());
        }

        let mut skia_surface = {
            let device = self.device.as_ref().ok_or(Status::NotReady)?;
            let mut gpu_ref = device.gpu.borrow_mut();
            let egl = match gpu_ref.as_mut() {
                Some(crate::raster::GpuBackend::Gles(egl)) => egl,
                _ => return Err(Status::NotReady),
            };
            if egl.is_lost() {
                return Err(Status::DeviceLost);
            }
            let egl_surface = match &surface.backend {
                Some(crate::raster::surface::SurfaceBackend::Gles(s)) => s,
                _ => return Err(Status::SurfaceLost),
            };
            egl.make_window_current(egl_surface)?;
            #[cfg(target_env = "ohos")]
            egl.core.drain_retired_external();

            let fb = gpu::gl::FramebufferInfo {
                fboid: 0,
                format: GL_RGBA8,
                protected: gpu::Protected::No,
            };
            let rt = ganesh::gl::backend_render_targets::make_gl((width, height), 0, 8, fb);
            gpu::surfaces::wrap_backend_render_target(
                &mut egl.direct_context,
                &rt,
                SurfaceOrigin::BottomLeft,
                ColorType::RGBA8888,
                Some(ColorSpace::new_srgb()),
                None,
            )
            .ok_or(Status::PresentFailed)?
        };

        let (out, resolved_damage, encode_elapsed) = if let Some(b) = backing.as_mut()
            && let Some(plan) = self.resolve_retained_damage(b.state, recreated, pixels)
        {
            let (out, encode_elapsed) = if plan.damage == DamageRect::Empty {
                let encode_start = Instant::now();
                let out = self.retained_skip_output(pixels, BackingPresentMode::Retained);
                (out, encode_start.elapsed())
            } else {
                self.encode_retained_surface(
                    &mut b.surface,
                    pixels,
                    plan,
                    BackingPresentMode::Retained,
                )
            };
            (out, plan.damage, encode_elapsed)
        } else {
            backing = None;
            let (out, encode_elapsed) = self.encode_direct_surface(&mut skia_surface, pixels);
            (out, DamageRect::Full, encode_elapsed)
        };

        enum PostFlushOutcome {
            Presented {
                flush_elapsed: Duration,
                submit_elapsed: Duration,
                submit_done: Instant,
                completion_plan: CompletionPlan,
            },
            SwapFailed(Status),
        }

        let post_flush = {
            let device = self.device.as_ref().ok_or(Status::NotReady)?;
            let mut gpu_ref = device.gpu.borrow_mut();
            let egl = match gpu_ref.as_mut() {
                Some(crate::raster::GpuBackend::Gles(egl)) => egl,
                _ => return Err(Status::NotReady),
            };
            let egl_surface = match &surface.backend {
                Some(crate::raster::surface::SurfaceBackend::Gles(s)) => s,
                _ => return Err(Status::SurfaceLost),
            };

            let flush_start = Instant::now();
            if let Some(b) = backing.as_mut() {
                let snapshot = b.surface.image_snapshot();
                let mut paint = Paint::default();
                paint.set_blend_mode(BlendMode::Src);
                paint.set_anti_alias(false);
                skia_surface
                    .canvas()
                    .draw_image(&snapshot, (0.0, 0.0), Some(&paint));
                drop(snapshot);
            }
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
            let submit_done = Instant::now();
            let submit_elapsed = submit_done.duration_since(swap_start);
            if ok == EGL_FALSE {
                let err = map_egl_error(&egl.core.api);
                if err == Status::DeviceLost {
                    egl.lost = true;
                }
                PostFlushOutcome::SwapFailed(err)
            } else {
                let completion_plan = if device.needs_async_frame_completion() {
                    build_egl_completion_plan(egl)
                } else {
                    CompletionPlan::Immediate
                };
                PostFlushOutcome::Presented {
                    flush_elapsed,
                    submit_elapsed,
                    submit_done,
                    completion_plan,
                }
            }
        };

        let (flush_elapsed, submit_elapsed, submit_done, completion_plan) = match post_flush {
            PostFlushOutcome::Presented {
                flush_elapsed,
                submit_elapsed,
                submit_done,
                completion_plan,
            } => (flush_elapsed, submit_elapsed, submit_done, completion_plan),
            PostFlushOutcome::SwapFailed(err) => {
                self.finish_gpu_frame(CompletionPlan::RequiresGpuDrain);
                return Err(err);
            }
        };

        if let Some(mut b) = backing {
            self.mark_backing_valid(&mut b.state);
            if let Some(crate::raster::surface::SurfaceBackend::Gles(egl_surface)) =
                &mut surface.backend
            {
                egl_surface.set_backing(Some(b));
            }
        }

        surface.pixels = pixels;
        self.finish_gpu_frame(completion_plan);
        self.record_present_outcome(PresentOutcome {
            damage: Some(resolved_damage),
            render: out.stats,
            encode: encode_elapsed,
            flush: flush_elapsed,
            queue_submit: submit_elapsed,
            submit_done: Some(submit_done),
            surface_present: present_start.elapsed(),
            effect_failures: out.effect_failures,
        });
        Ok(())
    }
}

#[cfg(target_env = "ohos")]
#[path = "egl_ohos.rs"]
mod egl_ohos;
