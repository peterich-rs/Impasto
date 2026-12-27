//! Metal window presentation, retained-backing rendering, and offscreen blit helpers.

use std::time::{Duration, Instant};

use objc2::rc::Retained;
use objc2::runtime::ProtocolObject;
use objc2_metal::{MTLCommandBuffer, MTLCommandQueue, MTLDrawable};
use objc2_quartz_core::CAMetalDrawable;
use skia_safe::ColorType;

use super::timing::{SendCommandBuffer, build_tracked_passes, collect_gpu_timing};
use super::{CommandBuffer, Drawable, MetalBackingSurface, MetalOffscreenTarget, Texture};
use crate::raster::playback::PlaybackOutput;
use crate::raster::present::{
    BackingPresentMode, CompletionPlan, PresentOutcome, RetainedBackingState, RetainedDamagePlan,
};
use crate::raster::profiler::{GpuFrameTiming, GpuPassKind, GpuSample, GpuTimingStatus};
use crate::raster::{DamageRect, PixelSize, Rasterizer, RenderSurface, Status};

struct MetalBackingPass {
    output: PlaybackOutput,
    damage: DamageRect,
    encode: Duration,
    flush: Duration,
}

impl super::MetalContext {
    fn blit_and_present(
        &self,
        src: &Texture,
        dst: &Texture,
        drawable: &Drawable,
        pixels: PixelSize,
        region: Option<[u32; 4]>,
    ) -> Result<(Duration, Instant, Retained<CommandBuffer>), Status> {
        let submit_start = Instant::now();
        let command_buffer = self.encode_region_blit(src, dst, pixels, region)?;
        let mtl_drawable: Retained<ProtocolObject<dyn MTLDrawable>> = drawable.into();
        command_buffer.presentDrawable(&mtl_drawable);
        command_buffer.commit();
        let done = Instant::now();
        Ok((done.duration_since(submit_start), done, command_buffer))
    }
}

impl Rasterizer {
    fn render_metal_backing_with_plan(
        &mut self,
        backing_texture: &Texture,
        plan: RetainedDamagePlan,
        pixels: PixelSize,
    ) -> Result<MetalBackingPass, Status> {
        if plan.damage == DamageRect::Empty {
            let encode_start = Instant::now();
            let output = self.retained_skip_output(pixels, BackingPresentMode::Retained);
            return Ok(MetalBackingPass {
                output,
                damage: plan.damage,
                encode: encode_start.elapsed(),
                flush: Duration::ZERO,
            });
        }

        let mut skia_surface = {
            let device = self.device.as_ref().ok_or(Status::NotReady)?;
            let mut gpu_ref = device.gpu.borrow_mut();
            let metal = match gpu_ref.as_mut() {
                Some(crate::raster::GpuBackend::Metal(metal)) => metal,
                None => return Err(Status::NotReady),
            };
            metal.wrap_render_target(backing_texture, pixels, ColorType::BGRA8888)?
        };

        let (output, encode) = self.encode_retained_surface(
            &mut skia_surface,
            pixels,
            plan,
            BackingPresentMode::Retained,
        );

        let flush_start = Instant::now();
        let flush_res = {
            let device = self.device.as_ref().ok_or(Status::NotReady)?;
            let mut gpu_ref = device.gpu.borrow_mut();
            let metal = match gpu_ref.as_mut() {
                Some(crate::raster::GpuBackend::Metal(metal)) => metal,
                None => return Err(Status::NotReady),
            };
            metal.direct_context.flush_and_submit()
        };
        drop(skia_surface);
        if flush_res.is_err() {
            self.finish_gpu_frame(CompletionPlan::RequiresGpuDrain);
            return Err(Status::PresentFailed);
        }
        Ok(MetalBackingPass {
            output,
            damage: plan.damage,
            encode,
            flush: flush_start.elapsed(),
        })
    }

    fn render_metal_backing(
        &mut self,
        backing_texture: &Texture,
        backing_state: RetainedBackingState,
        recreated: bool,
        pixels: PixelSize,
    ) -> Result<MetalBackingPass, Status> {
        let plan = self
            .resolve_retained_damage(backing_state, recreated, pixels)
            .ok_or(Status::NotReady)?;
        self.render_metal_backing_with_plan(backing_texture, plan, pixels)
    }

    pub(crate) fn present_metal(
        &mut self,
        surface: &mut RenderSurface,
        pixels: PixelSize,
    ) -> Result<(), Status> {
        let present_total_start = Instant::now();
        let timing_guard = self.start_metal_timing_guard();
        let generation = self.prepare_window_present(surface, pixels)?;

        let has_frame = self.frame.is_some();

        let (
            playback_out,
            resolved_damage,
            encode_elapsed,
            flush_elapsed,
            queue_submit_elapsed,
            submit_done,
            committed_cmd,
        ) = if has_frame {
            // Configure layer + ensure backing BEFORE acquiring nextDrawable so empty-damage
            // frames never stall on Core Animation or allocate a blit command buffer.
            let (backing_texture, backing_state, recreated, backing_needs_present) = {
                let device = self.device.as_ref().ok_or(Status::NotReady)?;
                let mut gpu_ref = device.gpu.borrow_mut();
                let metal = match gpu_ref.as_mut() {
                    Some(crate::raster::GpuBackend::Metal(metal)) => metal,
                    None => return Err(Status::NotReady),
                };
                if metal.is_lost() {
                    return Err(Status::DeviceLost);
                }
                let Some(crate::raster::surface::SurfaceBackend::Metal(metal_surface)) =
                    &mut surface.backend
                else {
                    return Err(Status::SurfaceLost);
                };
                metal_surface.configure(metal, pixels, false)?;
                let (backing, recreated) =
                    metal_surface.ensure_backing(metal, pixels, generation)?;
                (
                    Retained::clone(&backing.texture),
                    backing.state,
                    recreated || backing.state.revision.is_none(),
                    backing.needs_present,
                )
            };

            let plan = self
                .resolve_retained_damage(backing_state, recreated, pixels)
                .ok_or(Status::NotReady)?;

            if !recreated && !backing_needs_present && plan.damage == DamageRect::Empty {
                let encode_start = Instant::now();
                let mut out = self.retained_skip_output(pixels, BackingPresentMode::Retained);
                out.stats.direct_present = false;
                let encode_elapsed = encode_start.elapsed();
                surface.pixels = pixels;
                let _ = timing_guard.finish();
                self.finish_gpu_frame(CompletionPlan::Immediate);
                self.record_present_outcome(PresentOutcome {
                    damage: Some(DamageRect::Empty),
                    render: out.stats,
                    encode: encode_elapsed,
                    flush: Duration::ZERO,
                    queue_submit: Duration::ZERO,
                    submit_done: None,
                    surface_present: present_total_start.elapsed(),
                    effect_failures: out.effect_failures,
                });
                return Ok(());
            }

            // Acquire and validate the drawable BEFORE rendering or submitting the backing pass
            // so `AcquireMiss` neither marks the backing valid without presenting nor submits
            // GPU work sampling external texture leases without a completion plan.
            let drawable = {
                let device = self.device.as_ref().ok_or(Status::NotReady)?;
                let gpu_ref = device.gpu.borrow();
                let metal = match gpu_ref.as_ref() {
                    Some(crate::raster::GpuBackend::Metal(metal)) => metal,
                    None => return Err(Status::NotReady),
                };
                let Some(crate::raster::surface::SurfaceBackend::Metal(metal_surface)) =
                    &mut surface.backend
                else {
                    return Err(Status::SurfaceLost);
                };
                let acquire_start = Instant::now();
                let drawable = metal_surface
                    .layer
                    .nextDrawable()
                    .ok_or(Status::AcquireMiss)?;
                self.stats.acquire = acquire_start.elapsed();
                let texture = drawable.texture();
                if !metal.matches_texture(&texture, pixels) {
                    return Err(Status::AcquireMiss);
                }
                drawable
            };

            let mut pass = self.render_metal_backing_with_plan(&backing_texture, plan, pixels)?;
            pass.output.stats.direct_present = false;

            let drawable_texture = drawable.texture();
            let drawable_key = std::ptr::from_ref::<Texture>(&*drawable_texture) as usize;
            let blit_region = {
                let Some(crate::raster::surface::SurfaceBackend::Metal(metal_surface)) =
                    &mut surface.backend
                else {
                    self.finish_gpu_frame(CompletionPlan::RequiresGpuDrain);
                    return Err(Status::SurfaceLost);
                };
                if let Some(backing) = metal_surface.backing_mut() {
                    self.mark_backing_valid(&mut backing.state);
                    backing.needs_present = true;
                }
                metal_surface.blit_history.record_backing_write(pass.damage);
                metal_surface.blit_history.plan_blit(drawable_key, pixels)
            };

            let blit_result =
                (|| -> Result<(Duration, Instant, Retained<CommandBuffer>), Status> {
                    let device = self.device.as_ref().ok_or(Status::NotReady)?;
                    let gpu_ref = device.gpu.borrow();
                    let metal = match gpu_ref.as_ref() {
                        Some(crate::raster::GpuBackend::Metal(metal)) => metal,
                        None => return Err(Status::NotReady),
                    };
                    metal.blit_and_present(
                        &backing_texture,
                        &drawable_texture,
                        &drawable,
                        pixels,
                        blit_region,
                    )
                })();
            let (queue_submit_elapsed, done, command_buffer) = match blit_result {
                Ok(res) => res,
                Err(err) => {
                    self.finish_gpu_frame(CompletionPlan::RequiresGpuDrain);
                    return Err(err);
                }
            };
            if let Some(crate::raster::surface::SurfaceBackend::Metal(metal_surface)) =
                &mut surface.backend
            {
                if let Some(backing) = metal_surface.backing_mut() {
                    backing.needs_present = false;
                }
                metal_surface.blit_history.mark_presented(drawable_key);
            }
            (
                pass.output,
                pass.damage,
                pass.encode,
                pass.flush,
                queue_submit_elapsed,
                done,
                command_buffer,
            )
        } else {
            let drawable = {
                let device = self.device.as_ref().ok_or(Status::NotReady)?;
                let mut gpu_ref = device.gpu.borrow_mut();
                let metal = match gpu_ref.as_mut() {
                    Some(crate::raster::GpuBackend::Metal(metal)) => metal,
                    None => return Err(Status::NotReady),
                };
                if metal.is_lost() {
                    return Err(Status::DeviceLost);
                }
                let Some(crate::raster::surface::SurfaceBackend::Metal(metal_surface)) =
                    &mut surface.backend
                else {
                    return Err(Status::SurfaceLost);
                };
                metal_surface.configure(metal, pixels, true)?;
                let acquire_start = Instant::now();
                let drawable = metal_surface
                    .layer
                    .nextDrawable()
                    .ok_or(Status::AcquireMiss)?;
                self.stats.acquire = acquire_start.elapsed();
                let texture = drawable.texture();
                if !metal.matches_texture(&texture, pixels) {
                    return Err(Status::AcquireMiss);
                }
                drawable
            };
            let drawable_texture = drawable.texture();
            let mut skia_surface = {
                let device = self.device.as_ref().ok_or(Status::NotReady)?;
                let mut gpu_ref = device.gpu.borrow_mut();
                let metal = match gpu_ref.as_mut() {
                    Some(crate::raster::GpuBackend::Metal(metal)) => metal,
                    None => return Err(Status::NotReady),
                };
                metal.wrap_render_target(&drawable_texture, pixels, ColorType::BGRA8888)?
            };
            let (out, encode_elapsed) = self.encode_direct_surface(&mut skia_surface, pixels);
            let flush_start = Instant::now();
            let post_flush = {
                let device = self.device.as_ref().ok_or(Status::NotReady)?;
                let mut gpu_ref = device.gpu.borrow_mut();
                let metal = match gpu_ref.as_mut() {
                    Some(crate::raster::GpuBackend::Metal(metal)) => metal,
                    None => return Err(Status::NotReady),
                };
                if metal.direct_context.flush_and_submit().is_err() {
                    drop(skia_surface);
                    drop(gpu_ref);
                    self.finish_gpu_frame(CompletionPlan::RequiresGpuDrain);
                    return Err(Status::PresentFailed);
                }
                drop(skia_surface);
                let flush_elapsed = flush_start.elapsed();
                let submit_start = Instant::now();
                let Some(command_buffer) = metal.queue.commandBuffer() else {
                    return {
                        drop(gpu_ref);
                        self.finish_gpu_frame(CompletionPlan::RequiresGpuDrain);
                        Err(Status::PresentFailed)
                    };
                };
                let mtl_drawable: Retained<ProtocolObject<dyn MTLDrawable>> = (&drawable).into();
                command_buffer.presentDrawable(&mtl_drawable);
                command_buffer.commit();
                let done = Instant::now();
                (
                    flush_elapsed,
                    done.duration_since(submit_start),
                    done,
                    command_buffer,
                )
            };
            let (flush_elapsed, queue_submit_elapsed, done, command_buffer) = post_flush;
            (
                out,
                DamageRect::Full,
                encode_elapsed,
                flush_elapsed,
                queue_submit_elapsed,
                done,
                command_buffer,
            )
        };

        surface.pixels = pixels;
        let skia_cmds = timing_guard.finish();
        let tail_kind = has_frame.then_some(GpuPassKind::Copy);
        self.schedule_metal_completion(
            committed_cmd,
            tail_kind,
            skia_cmds,
            playback_out.stats.draws,
        );
        self.record_present_outcome(PresentOutcome {
            damage: Some(resolved_damage),
            render: playback_out.stats,
            encode: encode_elapsed,
            flush: flush_elapsed,
            queue_submit: queue_submit_elapsed,
            submit_done: Some(submit_done),
            surface_present: present_total_start.elapsed(),
            effect_failures: playback_out.effect_failures,
        });
        Ok(())
    }

    /// Renders the installed scene on Metal using a persistent private backing texture
    /// plus full-frame blit into an offscreen destination texture, then waits for GPU
    /// completion so callers (such as GPU benchmarks) observe accurate CPU and GPU timings.
    pub fn render_offscreen_metal(
        &mut self,
        slot: &mut Option<MetalOffscreenTarget>,
        pixels: PixelSize,
    ) -> Result<Option<GpuFrameTiming>, Status> {
        let total_start = Instant::now();
        let timing_guard = self.start_metal_timing_guard();
        self.prepare_frame_textures(pixels);

        let generation = self
            .device
            .as_ref()
            .map(|device| device.generation)
            .ok_or(Status::NotReady)?;

        let (backing_texture, dst_texture, backing_state, recreated) = {
            let device = self.device.as_ref().ok_or(Status::NotReady)?;
            let mut gpu_ref = device.gpu.borrow_mut();
            let metal = match gpu_ref.as_mut() {
                Some(crate::raster::GpuBackend::Metal(metal)) => metal,
                None => return Err(Status::NotReady),
            };
            if metal.is_lost() {
                return Err(Status::DeviceLost);
            }
            let recreated = slot.as_ref().is_none_or(|target| {
                target.backing.pixels != pixels || target.backing.device_generation != generation
            });
            if recreated {
                let backing_tex = metal.create_backing_texture(pixels)?;
                let dst_tex = metal.create_backing_texture(pixels)?;
                *slot = Some(MetalOffscreenTarget {
                    backing: MetalBackingSurface {
                        texture: backing_tex,
                        pixels,
                        device_generation: generation,
                        state: RetainedBackingState::default(),
                        needs_present: false,
                    },
                    dst: dst_tex,
                });
            }
            let target = slot.as_mut().ok_or(Status::OutOfMemory)?;
            (
                Retained::clone(&target.backing.texture),
                Retained::clone(&target.dst),
                target.backing.state,
                recreated,
            )
        };

        let mut pass =
            self.render_metal_backing(&backing_texture, backing_state, recreated, pixels)?;
        pass.output.stats.direct_present = false;

        let blit_result = {
            let device = self.device.as_ref().ok_or(Status::NotReady)?;
            let gpu_ref = device.gpu.borrow();
            let metal = match gpu_ref.as_ref() {
                Some(crate::raster::GpuBackend::Metal(metal)) => metal,
                None => return Err(Status::NotReady),
            };
            let submit_start = Instant::now();
            metal
                .encode_full_blit(&backing_texture, &dst_texture, pixels)
                .map(|cmd| {
                    cmd.commit();
                    (submit_start.elapsed(), cmd)
                })
        };
        let (queue_submit_elapsed, blit_cmd) = match blit_result {
            Ok(res) => res,
            Err(err) => {
                self.finish_gpu_frame(CompletionPlan::RequiresGpuDrain);
                return Err(err);
            }
        };
        if let Some(target) = slot.as_mut() {
            self.mark_backing_valid(&mut target.backing.state);
        }

        let skia_cmds = timing_guard.finish();
        let gpu_timing = if let Some(frame_id) = self.gpu_frame.take() {
            let sample = GpuSample {
                frame_id,
                device_generation: generation,
                status: GpuTimingStatus::Pending,
            };
            let passes = build_tracked_passes(
                skia_cmds,
                Some((GpuPassKind::Copy, SendCommandBuffer(blit_cmd))),
                pass.output.stats.draws,
            );
            let update = collect_gpu_timing(sample, passes);
            self.gpu_sample = update.sample;
            update.timing
        } else {
            blit_cmd.waitUntilCompleted();
            None
        };
        self.finish_gpu_frame(CompletionPlan::Immediate);
        self.record_present_outcome(PresentOutcome {
            damage: Some(pass.damage),
            render: pass.output.stats,
            encode: pass.encode,
            flush: pass.flush,
            queue_submit: queue_submit_elapsed,
            submit_done: None,
            surface_present: total_start.elapsed(),
            effect_failures: pass.output.effect_failures,
        });
        Ok(gpu_timing)
    }

    pub fn note_metal_acquire(&mut self, elapsed: Duration) {
        self.stats.acquire = elapsed;
    }
}
