//! Presentation for the window's Core Animation layer.

use std::path::PathBuf;
use std::ptr::NonNull;
use std::sync::Arc;
use std::sync::atomic::{AtomicI32, Ordering};

use objc2::rc::Retained;

use crate::macos::compositor::retain_layer;
use crate::macos::pixels::write_rgba_png;
use crate::types::{PixelSize, PlatformViewPlacement, RawSurfaceHandle, Status};
use crate::{Presented, RasterBackendHost, RenderSurfaceId, RetainedLayer, Surface, SurfaceTarget};

pub struct MetalSurface {
    surface: RenderSurfaceId,
    layer: RetainedLayer,
    compositor: Option<Arc<crate::macos::compositor::Compositor>>,
    dump: Option<PathBuf>,
    exit_code: Arc<AtomicI32>,
}

impl MetalSurface {
    pub fn open(
        raster: &mut dyn RasterBackendHost,
        target: SurfaceTarget,
        dump: Option<PathBuf>,
        compositor: Option<Arc<crate::macos::compositor::Compositor>>,
        exit_code: Arc<AtomicI32>,
    ) -> Result<Self, Status> {
        let layer = NonNull::new(target.layer.0).ok_or(Status::SurfaceLost)?;
        // SAFETY: SurfaceReady lends a live layer until raster takes ownership.
        let retained = unsafe { retain_layer(layer.as_ptr().cast()) }.ok_or(Status::SurfaceLost)?;
        // SAFETY: the retained layer outlives the render surface.
        let surface = unsafe {
            raster.create_surface(RawSurfaceHandle::CoreAnimationLayer(layer), target.pixels)
        }?;
        Ok(Self {
            surface,
            layer: retained,
            compositor,
            dump,
            exit_code,
        })
    }
}

impl Surface for MetalSurface {
    fn close(&mut self, raster: &mut dyn RasterBackendHost) {
        raster.drop_surface(self.surface);
    }

    fn recover_device(
        &mut self,
        raster: &mut dyn RasterBackendHost,
        pixels: PixelSize,
    ) -> Result<(), Status> {
        if let Some(compositor) = &self.compositor {
            compositor.recover();
        }
        raster.recover_surface(self.surface, pixels)
    }

    fn present_with_views(
        &mut self,
        raster: &mut dyn RasterBackendHost,
        pixels: PixelSize,
        views: &[PlatformViewPlacement],
    ) -> Result<Presented, Status> {
        let Some(compositor) = self.compositor.as_ref() else {
            return self.present(raster, pixels);
        };
        if self.dump.is_some() {
            return self.present(raster, pixels);
        }
        objc2::rc::autoreleasepool(|_| {
            raster.prepare_metal_surface(self.surface, pixels)?;
            let ordered = raster.platform_views();
            let interleaved = ordered
                .iter()
                .copied()
                .eq(views.iter().map(|p| p.node.to_raw()));
            let views = if interleaved { views } else { &[] };
            let Some(layers) = compositor.targets(views.len())? else {
                raster.present(self.surface, pixels)?;
                return Ok(Presented::Continue);
            };
            let now = std::time::Instant::now();
            let drawables = std::iter::once(self.layer.raw_ptr())
                .chain(layers.iter().map(|l| l.raw_ptr()))
                .map(|layer| {
                    // SAFETY: the root surface or layers vector retains each CAMetalLayer.
                    unsafe { crate::macos::compositor::acquire(layer, pixels) }
                })
                .collect::<Result<Vec<_>, _>>()?;
            raster.note_metal_acquire(now.elapsed());
            let batch = raster.begin_metal_slices(self.surface)?;
            for (i, drawable) in drawables.iter().enumerate() {
                // SAFETY: drawables remain owned through encoding and native presentation.
                unsafe {
                    raster.encode_metal_slice(
                        batch,
                        (!views.is_empty()).then_some(i),
                        Retained::as_ptr(drawable).cast_mut().cast(),
                        pixels,
                    )
                }?;
            }
            raster.wait_for_metal_schedule(batch)?;
            compositor.publish(drawables, views)?;
            Ok(Presented::Continue)
        })
    }

    fn present(
        &mut self,
        raster: &mut dyn RasterBackendHost,
        pixels: PixelSize,
    ) -> Result<Presented, Status> {
        objc2::rc::autoreleasepool(|_| {
            if let Some(path) = &self.dump {
                let rgba = raster.render_rgba(pixels)?;
                if let Err(error) =
                    write_rgba_png(path, pixels.width as usize, pixels.height as usize, &rgba)
                {
                    tracing::error!(target: "impasto::shell", %error, path = %path.display(), "dump write failed");
                    self.exit_code.store(1, Ordering::SeqCst);
                } else {
                    tracing::info!(target: "impasto::shell", "frame dumped");
                    let _ = std::io::Write::flush(&mut std::io::stdout());
                }
                return Ok(Presented::Stop);
            }
            raster.present(self.surface, pixels)?;
            Ok(Presented::Continue)
        })
    }
}
