//! OpenHarmony GLES fallback for `OH_NativeBuffer` import via `EGL_NATIVE_BUFFER_OHOS`.

use std::ffi::{c_uint, c_void};
use std::sync::Arc;

use libloading::Library;
use skia_safe::gpu::{self, SurfaceOrigin, ganesh};
use skia_safe::{AlphaType, ColorSpace, ColorType};

use crate::raster::{PixelSize, Rasterizer, Status};

use super::{
    EGL_IMAGE_PRESERVED_KHR, EGL_NATIVE_BUFFER_OHOS, EGL_NO_CONTEXT, EGL_NO_IMAGE_KHR,
    EGL_NO_SURFACE, EGL_NONE, EglCore, EglExternalRetirement, GL_CLAMP_TO_EDGE, GL_LINEAR,
    GL_RGBA8, GL_TEXTURE_EXTERNAL_OES, GL_TEXTURE_MAG_FILTER, GL_TEXTURE_MIN_FILTER,
    GL_TEXTURE_WRAP_S, GL_TEXTURE_WRAP_T,
};

struct OhosNativeWindowBufferApi {
    _lib: Library,
    create_from_native_buffer: unsafe extern "C" fn(*mut c_void) -> *mut c_void,
    unreference: unsafe extern "C" fn(*mut c_void) -> i32,
}

fn ohos_native_window_buffer_api() -> Option<&'static OhosNativeWindowBufferApi> {
    static API: std::sync::OnceLock<Option<OhosNativeWindowBufferApi>> = std::sync::OnceLock::new();
    API.get_or_init(|| {
        #[expect(
            unsafe_code,
            reason = "loads OH_NativeWindow_CreateNativeWindowBufferFromNativeBuffer dynamically"
        )]
        // SAFETY: `libnative_window.so` is an API 12 baseline OHOS system library.
        unsafe {
            let lib = Library::new("libnative_window.so").ok()?;
            let create_from_native_buffer = *lib
                .get::<unsafe extern "C" fn(*mut c_void) -> *mut c_void>(
                    b"OH_NativeWindow_CreateNativeWindowBufferFromNativeBuffer\0",
                )
                .ok()?;
            let unreference = *lib
                .get::<unsafe extern "C" fn(*mut c_void) -> i32>(
                    b"OH_NativeWindow_NativeObjectUnreference\0",
                )
                .ok()?;
            Some(OhosNativeWindowBufferApi {
                _lib: lib,
                create_from_native_buffer,
                unreference,
            })
        }
    })
    .as_ref()
}

impl EglCore {
    pub(super) fn drain_retired_external(&self) {
        let items: Vec<EglExternalRetirement> = {
            let mut guard = self
                .retired_external
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            std::mem::take(&mut *guard)
        };
        if items.is_empty() {
            return;
        }
        let nw_api = ohos_native_window_buffer_api();
        for mut item in items {
            #[expect(
                unsafe_code,
                reason = "reclaiming retired GL external texture and EGLImageKHR on EGL thread"
            )]
            // SAFETY: called on the EGL thread while `self.display` and `self.context` are live.
            unsafe {
                if item.gl_texture != 0
                    && let Some(del_tex) = self.api.gl_delete_textures
                {
                    del_tex(1, &item.gl_texture);
                }
                if item.egl_image != 0
                    && let Some(destroy_img) = self.api.destroy_image_khr
                {
                    let _ = destroy_img(self.display, item.egl_image as *mut c_void);
                }
                if item.native_window_buffer != 0
                    && let Some(api) = nw_api
                {
                    let _ = (api.unreference)(item.native_window_buffer as *mut c_void);
                }
            }
            if let Some(cb) = item.release.take() {
                cb();
            }
        }
    }
}

struct EglOhosLease {
    core: Arc<EglCore>,
    gl_texture: c_uint,
    egl_image: usize,
    native_window_buffer: usize,
    release: Option<Box<dyn FnOnce() + Send + Sync>>,
}

impl Drop for EglOhosLease {
    fn drop(&mut self) {
        let item = EglExternalRetirement {
            gl_texture: std::mem::replace(&mut self.gl_texture, 0),
            egl_image: std::mem::replace(&mut self.egl_image, 0),
            native_window_buffer: std::mem::replace(&mut self.native_window_buffer, 0),
            release: self.release.take(),
        };
        self.core
            .retired_external
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push(item);
    }
}

impl Rasterizer {
    /// GLES fallback import for `OH_NativeBuffer` via `EGL_NATIVE_BUFFER_OHOS` (`0x34E1`)
    /// + `GL_TEXTURE_EXTERNAL_OES`.
    #[expect(
        unsafe_code,
        reason = "imports OH_NativeBuffer into GLES via EGL_OHOS_image_native_buffer"
    )]
    pub(crate) unsafe fn import_egl_hardware_buffer_with_alpha(
        &self,
        handle: embedder::types::HardwareBufferHandle,
        acquire_fence: Option<std::os::fd::OwnedFd>,
        size: PixelSize,
        alpha_type: AlphaType,
        release: Box<dyn FnOnce() + Send + Sync>,
    ) -> Result<Option<crate::raster::GpuImage>, Status> {
        struct ReleaseOnDrop(Option<Box<dyn FnOnce() + Send + Sync>>);
        impl Drop for ReleaseOnDrop {
            fn drop(&mut self) {
                if let Some(cb) = self.0.take() {
                    cb();
                }
            }
        }
        let mut release_guard = ReleaseOnDrop(Some(release));
        let Some(device) = self.device.as_ref() else {
            return Ok(None);
        };
        let mut gpu_ref = device.gpu.borrow_mut();
        let Some(crate::raster::GpuBackend::Gles(egl)) = gpu_ref.as_mut() else {
            return Ok(None);
        };
        if egl.is_lost() {
            return Err(Status::DeviceLost);
        }
        let width = i32::try_from(size.width).map_err(|_| Status::BadScene)?;
        let height = i32::try_from(size.height).map_err(|_| Status::BadScene)?;
        if width <= 0 || height <= 0 {
            return Ok(None);
        }

        let (
            Some(create_image_khr),
            Some(destroy_image_khr),
            Some(image_target_2d),
            Some(gen_textures),
            Some(bind_texture),
            Some(tex_param),
            Some(del_textures),
            Some(nw_api),
        ) = (
            egl.core.api.create_image_khr,
            egl.core.api.destroy_image_khr,
            egl.core.api.image_target_texture_2d_oes,
            egl.core.api.gl_gen_textures,
            egl.core.api.gl_bind_texture,
            egl.core.api.gl_tex_parameteri,
            egl.core.api.gl_delete_textures,
            ohos_native_window_buffer_api(),
        )
        else {
            return Ok(None);
        };

        // Ensure the EGL context is current and drain any previously retired external textures.
        // SAFETY: `egl.core` owns valid display, pbuffer/surfaceless surface, and context.
        unsafe {
            let surf = if egl.core.pbuffer.is_null() {
                EGL_NO_SURFACE
            } else {
                egl.core.pbuffer
            };
            let _ = (egl.core.api.make_current)(egl.core.display, surf, surf, egl.core.context);
        }
        egl.core.drain_retired_external();

        // Wait on producer acquire fence synchronously before sampling in GLES fallback mode.
        if let Some(fd) = acquire_fence {
            use std::os::fd::AsRawFd as _;
            let mut pfd = libc::pollfd {
                fd: fd.as_raw_fd(),
                events: libc::POLLIN,
                revents: 0,
            };
            // SAFETY: `pfd` points to a valid stack `pollfd` with a live sync fd.
            let _ = unsafe { libc::poll(&mut pfd, 1, 1000) };
        }

        let embedder::types::HardwareBufferHandle::OhosNativeBuffer(native_buf) = handle;
        // SAFETY: `native_buf` is retained live by the caller; `nw_api` creates a refcounted wrapper.
        let win_buf = unsafe { (nw_api.create_from_native_buffer)(native_buf.as_ptr()) };
        if win_buf.is_null() {
            return Ok(None);
        }

        let attrs = [EGL_IMAGE_PRESERVED_KHR, 1, EGL_NONE];
        // SAFETY: `EGL_NATIVE_BUFFER_OHOS` expects an `OHNativeWindowBuffer*` client buffer.
        let egl_image = unsafe {
            create_image_khr(
                egl.core.display,
                EGL_NO_CONTEXT,
                EGL_NATIVE_BUFFER_OHOS,
                win_buf,
                attrs.as_ptr(),
            )
        };
        if egl_image == EGL_NO_IMAGE_KHR {
            // SAFETY: `win_buf` was created above and not yet adopted.
            unsafe {
                let _ = (nw_api.unreference)(win_buf);
            }
            return Ok(None);
        }

        let mut gl_tex: c_uint = 0;
        // SAFETY: EGL context is current on this thread.
        unsafe {
            gen_textures(1, &mut gl_tex);
            if gl_tex == 0 {
                let _ = destroy_image_khr(egl.core.display, egl_image);
                let _ = (nw_api.unreference)(win_buf);
                return Ok(None);
            }
            bind_texture(GL_TEXTURE_EXTERNAL_OES, gl_tex);
            tex_param(GL_TEXTURE_EXTERNAL_OES, GL_TEXTURE_MIN_FILTER, GL_LINEAR);
            tex_param(GL_TEXTURE_EXTERNAL_OES, GL_TEXTURE_MAG_FILTER, GL_LINEAR);
            tex_param(GL_TEXTURE_EXTERNAL_OES, GL_TEXTURE_WRAP_S, GL_CLAMP_TO_EDGE);
            tex_param(GL_TEXTURE_EXTERNAL_OES, GL_TEXTURE_WRAP_T, GL_CLAMP_TO_EDGE);
            image_target_2d(GL_TEXTURE_EXTERNAL_OES, egl_image);
            bind_texture(GL_TEXTURE_EXTERNAL_OES, 0);
        }

        let tex_info = gpu::gl::TextureInfo {
            target: GL_TEXTURE_EXTERNAL_OES,
            id: gl_tex,
            format: GL_RGBA8,
            protected: gpu::Protected::No,
        };
        // SAFETY: `gl_tex` is a live `GL_TEXTURE_EXTERNAL_OES` texture owned by `EglOhosLease`.
        let backend_tex = unsafe {
            ganesh::gl::backend_textures::make_gl(
                (width, height),
                gpu::Mipmapped::No,
                tex_info,
                "ohos_egl_native_buffer",
            )
        };
        let Some(skia_image) = ganesh::images::borrow_texture_from(
            &mut egl.direct_context,
            &backend_tex,
            SurfaceOrigin::TopLeft,
            ColorType::RGBA8888,
            alpha_type,
            Some(ColorSpace::new_srgb()),
        ) else {
            // SAFETY: Skia did not adopt `gl_tex`; tear down immediately on this thread.
            unsafe {
                del_textures(1, &gl_tex);
                let _ = destroy_image_khr(egl.core.display, egl_image);
                let _ = (nw_api.unreference)(win_buf);
            }
            return Ok(None);
        };

        let lease: Arc<dyn std::any::Any + Send + Sync> = Arc::new(EglOhosLease {
            core: Arc::clone(&egl.core),
            gl_texture: gl_tex,
            egl_image: egl_image as usize,
            native_window_buffer: win_buf as usize,
            release: release_guard.0.take(),
        });
        let byte_size = u64::from(size.width) * u64::from(size.height) * 4;
        Ok(Some(crate::raster::GpuImage::from_external(
            device.generation,
            skia_image,
            size.width,
            size.height,
            byte_size,
            lease,
        )))
    }
}
