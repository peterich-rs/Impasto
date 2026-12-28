//! Presentation surface and `OHNativeWindow` RAII guard for HarmonyOS NEXT.

use std::ffi::c_void;
use std::ptr::NonNull;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use crate::types::{PixelSize, RasterBackend, RasterOptions, RawSurfaceHandle, Status};
use crate::{OpenSurface, Presented, RasterBackendHost, RenderSurfaceId, Surface, SurfaceId};

/// Retained `OHNativeWindow*` reference acquired via `OH_NativeWindow_NativeObjectReference`.
pub(crate) struct OhosNativeWindow {
    ptr: NonNull<c_void>,
}

// SAFETY: `OHNativeWindow*` is a reference-counted native surface producer handle passed
// across UI and render threads with explicit `begin_destroy` + `drop_wait` handoff.
unsafe impl Send for OhosNativeWindow {}
// SAFETY: See `Send` impl above.
unsafe impl Sync for OhosNativeWindow {}

impl OhosNativeWindow {
    /// Retain a borrowed `OHNativeWindow*` supplied by `OH_NativeXComponent`.
    ///
    /// # Safety
    /// `raw` must be a valid `OHNativeWindow*` alive for the duration of this call.
    pub(crate) unsafe fn retain(raw: *mut c_void) -> Option<Self> {
        let ptr = NonNull::new(raw)?;
        // SAFETY: `ptr` is a live `OHNativeWindow*`; incrementing its refcount keeps it valid.
        let status = unsafe { super::sys::OH_NativeWindow_NativeObjectReference(ptr.as_ptr()) };
        if status != 0 {
            tracing::error!(target: "impasto::shell", status, "OH_NativeWindow_NativeObjectReference failed");
            return None;
        }
        Some(Self { ptr })
    }

    pub(crate) fn as_ptr(&self) -> *mut c_void {
        self.ptr.as_ptr()
    }
}

impl Drop for OhosNativeWindow {
    fn drop(&mut self) {
        // SAFETY: `self.ptr` was retained in `retain()` and is uniquely released here.
        unsafe {
            let _ = super::sys::OH_NativeWindow_NativeObjectUnreference(self.ptr.as_ptr());
        }
    }
}

#[derive(Clone, Copy)]
pub(crate) enum Renderer {
    Auto,
    Vulkan,
    Gles,
}

impl Renderer {
    pub(crate) fn raster_options(self) -> RasterOptions {
        let backend = match self {
            Self::Auto => None,
            Self::Vulkan => Some(RasterBackend::Vulkan),
            Self::Gles => Some(RasterBackend::Gles),
        };
        RasterOptions {
            backend,
            ..Default::default()
        }
    }

    pub(crate) fn surfaces(
        hardware_buffers: Arc<AtomicBool>,
        first_frame: impl Fn(SurfaceId) + Send + Sync + 'static,
    ) -> OpenSurface {
        let first_frame = Arc::new(first_frame);
        Box::new(move |raster, target| {
            let window = NonNull::new(target.layer.0).ok_or(Status::SurfaceLost)?;
            // SAFETY: the OHOS host retains `OHNativeWindow*` through `begin_destroy` + `drop_wait`.
            let surface =
                unsafe { raster.create_surface(RawSurfaceHandle::ohos(window), target.pixels) }?;
            hardware_buffers.store(raster.supports_hardware_buffers(), Ordering::Release);
            let first_frame = Arc::clone(&first_frame);
            Ok(Box::new(WindowSurface {
                surface,
                hardware_buffers: Arc::clone(&hardware_buffers),
                first_frame: Some(Box::new(move || first_frame(target.id))),
            }))
        })
    }
}

struct WindowSurface {
    hardware_buffers: Arc<AtomicBool>,
    surface: RenderSurfaceId,
    first_frame: Option<Box<dyn FnOnce()>>,
}

impl Surface for WindowSurface {
    fn close(&mut self, raster: &mut dyn RasterBackendHost) {
        raster.drop_surface(self.surface);
    }

    fn recover_device(
        &mut self,
        raster: &mut dyn RasterBackendHost,
        pixels: PixelSize,
    ) -> Result<(), Status> {
        let result = raster.recover_surface(self.surface, pixels);
        self.hardware_buffers.store(
            result.is_ok() && raster.supports_hardware_buffers(),
            Ordering::Release,
        );
        result
    }

    fn present(
        &mut self,
        raster: &mut dyn RasterBackendHost,
        pixels: PixelSize,
    ) -> Result<Presented, Status> {
        raster.present(self.surface, pixels)?;
        if let Some(notify) = self.first_frame.take() {
            notify();
        }
        Ok(Presented::Continue)
    }
}
