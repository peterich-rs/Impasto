//! Presentation for one Android native window.

use std::ptr::NonNull;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use crate::types::{PixelSize, RasterBackend, RasterOptions, RawSurfaceHandle, Status};
use crate::{OpenSurface, Presented, RasterBackendHost, RenderSurfaceId, Surface, SurfaceId};

#[derive(Clone, Copy)]
pub(crate) enum Renderer {
    Auto,
    Vulkan,
    Gles,
}

impl Renderer {
    pub fn raster_options(self) -> RasterOptions {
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

    pub fn surfaces(
        hardware_buffers: Arc<AtomicBool>,
        first_frame: impl Fn(SurfaceId) + Send + Sync + 'static,
    ) -> OpenSurface {
        let first_frame = Arc::new(first_frame);
        Box::new(move |raster, target| {
            let window = NonNull::new(target.layer.0).ok_or(Status::SurfaceLost)?;
            // SAFETY: the platform retains the native window through the surface-retirement ack.
            let surface =
                unsafe { raster.create_surface(RawSurfaceHandle::android(window), target.pixels) }?;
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
