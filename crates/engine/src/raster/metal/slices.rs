//! Platform-view slice encoding and batched Metal schedule synchronization.

use std::ffi::c_void;
use std::time::{Duration, Instant};

use objc2_metal::{
    MTLCommandBuffer, MTLCommandBufferStatus, MTLCommandQueue, MTLPixelFormat, MTLTexture,
    MTLTextureUsage,
};
use objc2_quartz_core::CAMetalDrawable;
use skia_safe::ColorType;

use super::Drawable;
use super::timing::TimingCaptureGuard;
use crate::raster::present::{CompletionPlan, PresentOutcome};
use crate::raster::runtime_effect::EffectFailure;
use crate::raster::{PixelSize, Rasterizer, RenderStats, RenderSurface, Status};

/// A set of drawable encodings owned by the raster queue until submission.
pub struct MetalSliceBatch {
    generation: u64,
    frame_revision: u64,
    started: Instant,
    encode: Duration,
    encoded_any: bool,
    render_stats: RenderStats,
    effect_failures: Vec<EffectFailure>,
    timing_guard: TimingCaptureGuard,
}

fn drawable_color_type(format: MTLPixelFormat) -> Result<ColorType, Status> {
    if format == MTLPixelFormat::BGRA8Unorm || format == MTLPixelFormat::BGRA8Unorm_sRGB {
        Ok(ColorType::BGRA8888)
    } else if format == MTLPixelFormat::RGBA16Float {
        Ok(ColorType::RGBAF16)
    } else {
        Err(Status::PresentFailed)
    }
}

impl Rasterizer {
    pub fn begin_metal_slices(
        &mut self,
        surface: &RenderSurface,
    ) -> Result<MetalSliceBatch, Status> {
        let generation = {
            let device = self.device.as_ref().ok_or(Status::NotReady)?;
            let mut gpu_ref = device.gpu.borrow_mut();
            let Some(crate::raster::GpuBackend::Metal(metal)) = gpu_ref.as_mut() else {
                return Err(Status::NotReady);
            };
            if metal.is_lost() {
                return Err(Status::DeviceLost);
            }
            device.generation
        };
        if surface.device_id() != generation {
            return Err(Status::DeviceLost);
        }
        let Some(frame_revision) = self.frame.as_ref().map(|f| f.revision) else {
            return Err(Status::NotReady);
        };
        let timing_guard = self.start_metal_timing_guard();
        self.prepare_frame_textures(surface.pixels);
        if let Some(device) = self.device.as_ref() {
            device.picture_cache.borrow_mut().begin_frame();
        }
        Ok(MetalSliceBatch {
            generation,
            frame_revision,
            started: Instant::now(),
            encode: Duration::ZERO,
            encoded_any: false,
            render_stats: RenderStats {
                passes: 0,
                main_passes: 0,
                direct_present: true,
                ..Default::default()
            },
            effect_failures: Vec::new(),
            timing_guard,
        })
    }

    /// Records a single drawable without presenting it.
    ///
    /// # Safety
    ///
    /// `drawable` must point to a live CAMetalDrawable retained by the host
    /// through submission and the UIKit transaction.
    #[expect(
        unsafe_code,
        reason = "CAMetalDrawable crosses the retained native surface boundary"
    )]
    pub unsafe fn encode_metal_slice(
        &mut self,
        batch: &mut MetalSliceBatch,
        slice: Option<usize>,
        drawable: *mut c_void,
        pixels: PixelSize,
    ) -> Result<(), Status> {
        let subset = {
            let device = self.device.as_ref().ok_or(Status::NotReady)?;
            let frame = self.frame.as_ref().ok_or(Status::NotReady)?;
            if batch.generation != device.generation || batch.frame_revision != frame.revision {
                return Err(Status::NotReady);
            }
            slice
                .map(|index| frame.slices.get(index).cloned().ok_or(Status::BadScene))
                .transpose()?
        };
        // SAFETY: the host guarantees `drawable` points to a retained live `CAMetalDrawable`.
        let drawable =
            unsafe { drawable.cast::<Drawable>().as_ref() }.ok_or(Status::AcquireMiss)?;
        let texture = drawable.texture();
        let color_type = drawable_color_type(texture.pixelFormat())?;
        if !texture.usage().contains(MTLTextureUsage::RenderTarget) {
            return Err(Status::AcquireMiss);
        }

        let encode_start = Instant::now();
        let mut skia_surface = {
            let device = self.device.as_ref().ok_or(Status::NotReady)?;
            let mut gpu_ref = device.gpu.borrow_mut();
            let metal = match gpu_ref.as_mut() {
                Some(crate::raster::GpuBackend::Metal(metal)) => metal,
                None => return Err(Status::NotReady),
            };
            if !metal.matches_texture(&texture, pixels) {
                return Err(Status::AcquireMiss);
            }
            metal.wrap_render_target(&texture, pixels, color_type)?
        };

        let out = self.encode_frame_slice(&mut skia_surface, pixels, subset.as_ref(), None, None);

        // Flush this slice's ops into Ganesh's active command buffer without submitting;
        // `wait_for_metal_schedule` performs a single `flush_and_submit()` for all slices.
        {
            let device = self.device.as_ref().ok_or(Status::NotReady)?;
            let mut gpu_ref = device.gpu.borrow_mut();
            let metal = match gpu_ref.as_mut() {
                Some(crate::raster::GpuBackend::Metal(metal)) => metal,
                None => return Err(Status::NotReady),
            };
            metal
                .direct_context
                .flush_surface(&mut skia_surface)
                .map_err(|_| Status::PresentFailed)?;
        }
        drop(skia_surface);
        batch.encode += encode_start.elapsed();
        batch.encoded_any = true;
        batch.render_stats.draws = batch.render_stats.draws.saturating_add(out.stats.draws);
        batch.render_stats.passes = batch.render_stats.passes.saturating_add(out.stats.passes);
        batch.render_stats.offscreen_passes = batch
            .render_stats
            .offscreen_passes
            .saturating_add(out.stats.offscreen_passes);
        batch.render_stats.main_passes = batch.render_stats.main_passes.saturating_add(1);
        batch.render_stats.clip_masks = batch
            .render_stats
            .clip_masks
            .saturating_add(out.stats.clip_masks);
        batch.render_stats.backdrop_passes = batch
            .render_stats
            .backdrop_passes
            .saturating_add(out.stats.backdrop_passes);
        batch.render_stats.shader_effect_passes = batch
            .render_stats
            .shader_effect_passes
            .saturating_add(out.stats.shader_effect_passes);
        batch.effect_failures.extend(out.effect_failures);
        Ok(())
    }

    /// Submits the whole batch and waits for Metal to schedule its tail.
    pub fn wait_for_metal_schedule(&mut self, batch: MetalSliceBatch) -> Result<(), Status> {
        let frame_revision = self.frame.as_ref().map_or(0, |f| f.revision);
        let (committed_tail, flush_elapsed, queue_submit_elapsed, submit_done, wait_elapsed) = {
            let device = self.device.as_ref().ok_or(Status::NotReady)?;
            if batch.generation != device.generation || batch.frame_revision != frame_revision {
                return Err(Status::NotReady);
            }
            if !batch.encoded_any {
                return Err(Status::NotReady);
            }
            let mut gpu_ref = device.gpu.borrow_mut();
            let metal = match gpu_ref.as_mut() {
                Some(crate::raster::GpuBackend::Metal(metal)) => metal,
                None => return Err(Status::NotReady),
            };
            let flush_start = Instant::now();
            if metal.direct_context.flush_and_submit().is_err() {
                drop(gpu_ref);
                self.finish_gpu_frame(CompletionPlan::RequiresGpuDrain);
                return Err(Status::PresentFailed);
            }
            let flush_elapsed = flush_start.elapsed();

            let submit_start = Instant::now();
            let Some(tail) = metal.queue.commandBuffer() else {
                drop(gpu_ref);
                self.finish_gpu_frame(CompletionPlan::RequiresGpuDrain);
                return Err(Status::PresentFailed);
            };
            tail.commit();
            let submit_done = Instant::now();
            let queue_submit_elapsed = submit_done.duration_since(submit_start);

            let wait_start = Instant::now();
            tail.waitUntilScheduled();
            if metal.is_lost() {
                drop(gpu_ref);
                self.finish_gpu_frame(CompletionPlan::RequiresGpuDrain);
                return Err(Status::DeviceLost);
            }
            if !matches!(
                tail.status(),
                MTLCommandBufferStatus::Scheduled | MTLCommandBufferStatus::Completed
            ) {
                drop(gpu_ref);
                self.finish_gpu_frame(CompletionPlan::RequiresGpuDrain);
                return Err(Status::PresentFailed);
            }
            (
                tail,
                flush_elapsed,
                queue_submit_elapsed,
                submit_done,
                wait_start.elapsed(),
            )
        };
        let skia_cmds = batch.timing_guard.finish();
        self.schedule_metal_completion(committed_tail, None, skia_cmds, batch.render_stats.draws);
        self.record_present_outcome(PresentOutcome {
            damage: None,
            render: batch.render_stats,
            encode: batch.encode,
            flush: flush_elapsed,
            queue_submit: queue_submit_elapsed,
            submit_done: Some(submit_done),
            surface_present: wait_elapsed,
            effect_failures: batch.effect_failures,
        });
        self.stats.compose = batch.started.elapsed();
        Ok(())
    }
}
