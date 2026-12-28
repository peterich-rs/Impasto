//! Vulkan window presentation, retained-backing rendering, and swapchain submission
//! for both Skia Graphite Vulkan and Skia Ganesh Vulkan.

use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use ash::vk::{self, Handle as _};
use skia_safe::gpu::{self, DirectContext, SurfaceOrigin, ganesh, graphite};
use skia_safe::{AlphaType, BlendMode, ColorSpace, ColorType, ImageInfo, Paint, Rect, Surface};

use super::graphite_bridge;
use super::swapchain::{
    AcquiredFrame, GraphiteBackingImage, PostSubmitCompletion, PostSubmitOutcome,
    VulkanBackingSurface, VulkanBackingTarget, VulkanWindowSurface, classify_post_submit_present,
};
use super::{
    VulkanContext, VulkanCore, VulkanEngine, to_skia_format, to_skia_layout,
    vk_nondispatchable_handle,
};
use crate::raster::present::{
    AdaptivePolicyTransition, BackingPresentMode, CompletionPlan, PresentOutcome,
    RetainedBackingState, backing_texture_bytes,
};
use crate::raster::{DamageRect, PixelSize, Rasterizer, RenderSurface, Status};

fn submit_completion_fence(core: &Arc<VulkanCore>) -> Option<(Arc<VulkanCore>, vk::Fence)> {
    let _guard = core
        .queue_gate
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    #[expect(
        unsafe_code,
        reason = "signaling a dedicated retirement fence after prior Vulkan queue submissions"
    )]
    // SAFETY: `core.device` and `core.queue` are live and serialized under `core.queue_gate`.
    unsafe {
        core.device
            .create_fence(&vk::FenceCreateInfo::default(), None)
            .ok()
            .and_then(|fence| {
                if core.device.queue_submit(core.queue, &[], fence).is_ok() {
                    Some((Arc::clone(core), fence))
                } else {
                    core.device.destroy_fence(fence, None);
                    None
                }
            })
    }
}

fn completion_plan_from_post_submit(
    completion: PostSubmitCompletion<(Arc<VulkanCore>, vk::Fence)>,
) -> CompletionPlan {
    match completion {
        PostSubmitCompletion::Immediate => CompletionPlan::Immediate,
        PostSubmitCompletion::RequiresGpuDrain => CompletionPlan::RequiresGpuDrain,
        PostSubmitCompletion::Async((core, fence)) => CompletionPlan::Async(Box::new(move || {
            #[expect(
                unsafe_code,
                reason = "waiting on owned Vulkan frame completion fence on retirement thread"
            )]
            // SAFETY: `core` retains `vk::Device` until `fence` is waited and destroyed.
            unsafe {
                let _ = core.device.wait_for_fences(&[fence], true, u64::MAX);
                core.device.destroy_fence(fence, None);
            }
        })),
    }
}

fn create_ganesh_backing_surface(
    direct_context: &mut DirectContext,
    pixels: PixelSize,
    color_type: ColorType,
) -> Option<Surface> {
    let width = i32::try_from(pixels.width).ok()?;
    let height = i32::try_from(pixels.height).ok()?;
    let info = ImageInfo::new(
        (width, height),
        color_type,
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

fn blit_snapshot_to_swapchain(
    skia_surface: &mut Surface,
    snapshot: &skia_safe::Image,
    blit_region: Option<[u32; 4]>,
) {
    let mut paint = Paint::default();
    paint.set_blend_mode(BlendMode::Src);
    paint.set_anti_alias(false);
    if let Some([x, y, w, h]) = blit_region {
        #[expect(
            clippy::cast_precision_loss,
            reason = "bounded physical pixel coordinates fit within f32 for Skia blit rect"
        )]
        let rect = Rect::from_xywh(x as f32, y as f32, w as f32, h as f32);
        skia_surface.canvas().draw_image_rect(
            snapshot,
            Some((&rect, skia_safe::canvas::SrcRectConstraint::Strict)),
            rect,
            &paint,
        );
    } else {
        skia_surface
            .canvas()
            .draw_image(snapshot, (0.0, 0.0), Some(&paint));
    }
}

enum VulkanBackingSlot {
    Retained {
        backing: VulkanBackingSurface,
        recreated: bool,
    },
    Direct {
        parked_backing: Option<VulkanBackingSurface>,
    },
}

enum PostSubmitStep {
    FenceSubmitFailed(Status),
    Presented {
        outcome: PostSubmitOutcome<(Arc<VulkanCore>, vk::Fence)>,
        flush_elapsed: Duration,
        queue_submit_elapsed: Duration,
        submit_done: Instant,
    },
}

fn submit_fence_and_present(
    vk_ctx: &mut VulkanContext,
    vk_surface: &mut VulkanWindowSurface,
    acquired: &AcquiredFrame,
    swapchain_present_region: Option<[u32; 4]>,
    needs_async_completion: bool,
    flush_elapsed: Duration,
    submit_start: Instant,
) -> PostSubmitStep {
    let fence_res = {
        let _guard = vk_ctx
            .core
            .queue_gate
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        #[expect(
            unsafe_code,
            reason = "signaling per-slot frame fence after Skia submission"
        )]
        // SAFETY: `in_flight_fence` was awaited earlier for this slot and is now reset+signaled.
        unsafe {
            vk_ctx
                .core
                .device
                .reset_fences(&[acquired.in_flight_fence])
                .and_then(|()| {
                    vk_ctx.core.device.queue_submit(
                        vk_ctx.core.queue,
                        &[],
                        acquired.in_flight_fence,
                    )
                })
        }
    };
    if let Err(err) = fence_res {
        let status = vk_ctx.map_vk_error(err);
        return PostSubmitStep::FenceSubmitFailed(status);
    }
    let submit_done = Instant::now();
    let queue_submit_elapsed = submit_done.duration_since(submit_start);
    if let Some(layout) = vk_surface.layouts.get_mut(acquired.img_idx as usize) {
        *layout = vk::ImageLayout::PRESENT_SRC_KHR;
    }
    let wait_sems = [acquired.render_finished];
    let swapchains = [vk_surface.swapchain];
    let indices = [acquired.img_idx];
    let rect_layer = swapchain_present_region.and_then(|[x, y, w, h]| {
        let x_i32 = i32::try_from(x).ok()?;
        let y_i32 = i32::try_from(y).ok()?;
        (w > 0
            && h > 0
            && x.saturating_add(w) <= acquired.extent.width
            && y.saturating_add(h) <= acquired.extent.height)
            .then_some([vk::RectLayerKHR {
                offset: vk::Offset2D { x: x_i32, y: y_i32 },
                extent: vk::Extent2D {
                    width: w,
                    height: h,
                },
                layer: 0,
            }])
    });
    let present_region = rect_layer
        .as_ref()
        .map(|rects| [vk::PresentRegionKHR::default().rectangles(rects)]);
    let mut present_regions_khr = present_region
        .as_ref()
        .map(|regions| vk::PresentRegionsKHR::default().regions(regions));
    let mut present_info = vk::PresentInfoKHR::default()
        .wait_semaphores(&wait_sems)
        .swapchains(&swapchains)
        .image_indices(&indices);
    if let Some(regions_khr) = present_regions_khr.as_mut() {
        present_info = present_info.push_next(regions_khr);
    }
    let present_res = {
        let _guard = vk_ctx
            .core
            .queue_gate
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        #[expect(
            unsafe_code,
            reason = "presenting rendered swapchain image to platform surface"
        )]
        // SAFETY: `render_finished` is signaled by the prior queue submit and swapchain is live.
        unsafe {
            vk_ctx
                .core
                .swapchain_loader
                .queue_present(vk_ctx.core.queue, &present_info)
        }
    };
    let outcome = classify_post_submit_present(
        present_res,
        vk_surface.frame_slot,
        needs_async_completion,
        || submit_completion_fence(&vk_ctx.core),
    );
    if outcome.mark_dirty {
        vk_surface.dirty = true;
    }
    if outcome.mark_device_lost {
        vk_ctx.lost = true;
    }
    vk_surface.frame_slot = outcome.next_frame_slot;
    PostSubmitStep::Presented {
        outcome,
        flush_elapsed,
        queue_submit_elapsed,
        submit_done,
    }
}

impl Rasterizer {
    #[allow(
        clippy::too_many_arguments,
        reason = "commits post-submit Vulkan swapchain state and records frame telemetry"
    )]
    fn finish_vulkan_present(
        &mut self,
        surface: &mut RenderSurface,
        acquired: &AcquiredFrame,
        render_pixels: PixelSize,
        post_submit: PostSubmitStep,
        backing_slot: VulkanBackingSlot,
        adaptive_transition: AdaptivePolicyTransition,
        mut out: crate::raster::playback::PlaybackOutput,
        resolved_damage: DamageRect,
        encode_elapsed: Duration,
        present_total_start: Instant,
    ) -> Result<(), Status> {
        let (outcome, flush_elapsed, queue_submit_elapsed, submit_done) = match post_submit {
            PostSubmitStep::FenceSubmitFailed(status) => {
                self.finish_gpu_frame(CompletionPlan::RequiresGpuDrain);
                return Err(status);
            }
            PostSubmitStep::Presented {
                outcome,
                flush_elapsed,
                queue_submit_elapsed,
                submit_done,
            } => (outcome, flush_elapsed, queue_submit_elapsed, submit_done),
        };

        let completion_plan = completion_plan_from_post_submit(outcome.completion);
        self.finish_gpu_frame(completion_plan);
        outcome.status?;

        match backing_slot {
            VulkanBackingSlot::Retained { mut backing, .. } => {
                self.mark_backing_valid(&mut backing.state);
                if let Some(crate::raster::surface::SurfaceBackend::Vulkan(vk_surface)) =
                    &mut surface.backend
                {
                    vk_surface.blit_history.mark_presented(acquired.img_idx);
                    vk_surface.set_backing(Some(backing));
                    vk_surface.adaptive_policy.commit(adaptive_transition);
                }
            }
            VulkanBackingSlot::Direct { parked_backing } => {
                if let Some(crate::raster::surface::SurfaceBackend::Vulkan(vk_surface)) =
                    &mut surface.backend
                {
                    // Preserve `parked_backing` untouched (stale `state`) so a subsequent
                    // `Direct -> Retained` recovery performs a one-frame full repair without
                    // reallocating the backing surface unless it was reclaimed.
                    vk_surface.set_backing(parked_backing);
                    vk_surface.adaptive_policy.commit(adaptive_transition);
                }
            }
        }

        out.stats.direct_present = match &surface.backend {
            Some(crate::raster::surface::SurfaceBackend::Vulkan(vk_surface)) => {
                vk_surface.adaptive_policy.mode().is_direct()
            }
            _ => out.stats.direct_present,
        };
        surface.pixels = render_pixels;
        self.record_present_outcome(PresentOutcome {
            damage: Some(resolved_damage),
            render: out.stats,
            encode: encode_elapsed,
            flush: flush_elapsed,
            queue_submit: queue_submit_elapsed,
            submit_done: Some(submit_done),
            surface_present: present_total_start.elapsed(),
            effect_failures: out.effect_failures,
        });
        Ok(())
    }

    pub(crate) fn present_vulkan(
        &mut self,
        surface: &mut RenderSurface,
        pixels: PixelSize,
    ) -> Result<(), Status> {
        let generation = self.prepare_window_present(surface, pixels)?;

        let present_total_start = Instant::now();
        let has_frame = self.frame.is_some();
        let adaptive_enabled = self.options.adaptive_direct_present;

        // Check retained backing damage BEFORE acquiring a swapchain image so idle/empty-damage
        // frames skip `vkAcquireNextImageKHR`, backing blit, and `vkQueuePresentKHR`.
        if has_frame {
            let empty_skip = {
                let device = self.device.as_ref().ok_or(Status::NotReady)?;
                let mut gpu_ref = device.gpu.borrow_mut();
                let vk_ctx = match gpu_ref.as_mut() {
                    Some(crate::raster::GpuBackend::Vulkan(vk_ctx)) => vk_ctx,
                    _ => return Err(Status::NotReady),
                };
                let vk_surface = match &mut surface.backend {
                    Some(crate::raster::surface::SurfaceBackend::Vulkan(s)) => s,
                    _ => return Err(Status::SurfaceLost),
                };
                if vk_ctx.is_lost() {
                    vk_surface.clear_backing();
                    return Err(Status::DeviceLost);
                }
                vk_ctx.check_size(pixels)?;
                let (preview_mode, _, _) =
                    vk_surface
                        .adaptive_policy
                        .preview(self, pixels, adaptive_enabled);
                if preview_mode == BackingPresentMode::Retained
                    && vk_surface.backing_matches(pixels, generation)
                    && let Some(state) = vk_surface.backing_state()
                {
                    self.resolve_retained_damage(state, false, pixels)
                        .is_some_and(|plan| plan.damage == DamageRect::Empty)
                } else {
                    false
                }
            };
            if empty_skip {
                let encode_start = Instant::now();
                let out = self.retained_skip_output(pixels, BackingPresentMode::Retained);
                let encode_elapsed = encode_start.elapsed();
                surface.pixels = pixels;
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
        }

        let (acquired, acquire_elapsed, is_graphite) = {
            let device = self.device.as_ref().ok_or(Status::NotReady)?;
            let mut gpu_ref = device.gpu.borrow_mut();
            let vk_ctx = match gpu_ref.as_mut() {
                Some(crate::raster::GpuBackend::Vulkan(vk_ctx)) => vk_ctx,
                _ => return Err(Status::NotReady),
            };
            let vk_surface = match &mut surface.backend {
                Some(crate::raster::surface::SurfaceBackend::Vulkan(s)) => s,
                _ => return Err(Status::SurfaceLost),
            };
            if vk_ctx.is_lost() {
                vk_surface.clear_backing();
                return Err(Status::DeviceLost);
            }
            vk_ctx.check_size(pixels)?;
            let acquire_start = Instant::now();
            let acquired = vk_surface.acquire_with_out_of_date_retry(vk_ctx, pixels)?;
            (acquired, acquire_start.elapsed(), vk_ctx.is_graphite())
        };
        self.stats.acquire = acquire_elapsed;

        if is_graphite {
            self.present_vulkan_graphite(surface, acquired, generation, present_total_start)
        } else {
            self.present_vulkan_ganesh(surface, acquired, generation, present_total_start)
        }
    }

    fn present_vulkan_graphite(
        &mut self,
        surface: &mut RenderSurface,
        acquired: AcquiredFrame,
        generation: u64,
        present_total_start: Instant,
    ) -> Result<(), Status> {
        let has_frame = self.frame.is_some();
        let adaptive_enabled = self.options.adaptive_direct_present;
        let incremental_enabled = self.options.incremental_present;
        let render_pixels = PixelSize::new(acquired.extent.width, acquired.extent.height);

        let (
            swapchain_bt,
            mut skia_surface,
            mut backing_slot,
            scene_step,
            adaptive_transition,
            queued_external_sems,
            width,
            height,
        ) = {
            let device = self.device.as_ref().ok_or(Status::NotReady)?;
            let mut gpu_ref = device.gpu.borrow_mut();
            let vk_ctx = match gpu_ref.as_mut() {
                Some(crate::raster::GpuBackend::Vulkan(vk_ctx)) => vk_ctx,
                _ => return Err(Status::NotReady),
            };
            let vk_surface = match &mut surface.backend {
                Some(crate::raster::surface::SurfaceBackend::Vulkan(s)) => s,
                _ => return Err(Status::SurfaceLost),
            };
            let existing_backing = vk_surface.take_backing();
            let (present_mode, scene_step, adaptive_transition) = vk_surface
                .adaptive_policy
                .preview(self, render_pixels, adaptive_enabled);

            if !acquired
                .usage
                .contains(vk::ImageUsageFlags::INPUT_ATTACHMENT)
            {
                vk_surface.set_backing(existing_backing);
                vk_surface.abandon_acquired_image();
                vk_ctx.lost = true;
                return Err(Status::DeviceLost);
            }
            let Ok(width) = i32::try_from(acquired.extent.width) else {
                vk_surface.set_backing(existing_backing);
                vk_surface.abandon_acquired_image();
                return Err(Status::BadScene);
            };
            let Ok(height) = i32::try_from(acquired.extent.height) else {
                vk_surface.set_backing(existing_backing);
                vk_surface.abandon_acquired_image();
                return Err(Status::BadScene);
            };

            let queue_family_index = vk_ctx.core.queue_family_index;
            #[expect(
                unsafe_code,
                reason = "wrapping acquired swapchain VkImage for Graphite Vulkan render target"
            )]
            // SAFETY: `vk_image` belongs to the live swapchain and stays alive until queue idle.
            let Some(swapchain_bt) = (unsafe {
                graphite_bridge::make_backend_texture(
                    (width, height),
                    acquired.format,
                    acquired.usage,
                    acquired.current_layout,
                    queue_family_index,
                    acquired.vk_image,
                    None,
                    None,
                )
            }) else {
                vk_surface.set_backing(existing_backing);
                vk_surface.abandon_acquired_image();
                return Err(Status::PresentFailed);
            };
            let VulkanEngine::Graphite(state) = &mut vk_ctx.engine else {
                vk_surface.set_backing(existing_backing);
                vk_surface.abandon_acquired_image();
                return Err(Status::NotReady);
            };
            let Some(skia_surface) = graphite::surfaces::wrap_backend_texture(
                &mut state.recorder,
                &swapchain_bt,
                acquired.color_type,
                Some(ColorSpace::new_srgb()),
                None,
            ) else {
                vk_surface.set_backing(existing_backing);
                vk_surface.abandon_acquired_image();
                return Err(Status::PresentFailed);
            };

            let backing_slot = if has_frame && !present_mode.is_direct() {
                match existing_backing {
                    Some(b)
                        if matches!(
                            b.target,
                            VulkanBackingTarget::Graphite(ref img) if img.format == acquired.format
                        ) && b.pixels == render_pixels
                            && b.color_type == acquired.color_type
                            && b.device_generation == generation =>
                    {
                        VulkanBackingSlot::Retained {
                            backing: b,
                            recreated: false,
                        }
                    }
                    _ => {
                        vk_surface.blit_history.reset();
                        match GraphiteBackingImage::new(
                            &vk_ctx.core,
                            render_pixels,
                            acquired.format,
                        ) {
                            Some(img) => VulkanBackingSlot::Retained {
                                backing: VulkanBackingSurface {
                                    target: VulkanBackingTarget::Graphite(img),
                                    pixels: render_pixels,
                                    color_type: acquired.color_type,
                                    device_generation: generation,
                                    state: RetainedBackingState::default(),
                                },
                                recreated: true,
                            },
                            None => VulkanBackingSlot::Direct {
                                parked_backing: None,
                            },
                        }
                    }
                }
            } else {
                vk_surface.blit_history.reset();
                let parked_backing = if adaptive_transition.should_reclaim_idle_backing() {
                    None
                } else {
                    existing_backing.filter(|b| {
                        matches!(
                            b.target,
                            VulkanBackingTarget::Graphite(ref img) if img.format == acquired.format
                        ) && b.pixels == render_pixels
                            && b.color_type == acquired.color_type
                            && b.device_generation == generation
                    })
                };
                VulkanBackingSlot::Direct { parked_backing }
            };
            let queued_external_sems = std::mem::take(&mut vk_ctx.pending_external_wait_sems);
            (
                swapchain_bt,
                skia_surface,
                backing_slot,
                scene_step,
                adaptive_transition,
                queued_external_sems,
                width,
                height,
            )
        };

        let mut backing_bt: Option<graphite::BackendTexture> = None;
        let mut backing_surface: Option<Surface> = None;

        let (out, resolved_damage, encode_elapsed) = match &mut backing_slot {
            VulkanBackingSlot::Retained { backing, recreated } => {
                if let Some(plan) =
                    self.resolve_retained_damage(backing.state, *recreated, render_pixels)
                {
                    let prepared = {
                        let device = self.device.as_ref().ok_or(Status::NotReady)?;
                        let mut gpu_ref = device.gpu.borrow_mut();
                        let vk_ctx = match gpu_ref.as_mut() {
                            Some(crate::raster::GpuBackend::Vulkan(vk_ctx)) => vk_ctx,
                            _ => return Err(Status::NotReady),
                        };
                        let queue_family_index = vk_ctx.core.queue_family_index;
                        let VulkanBackingTarget::Graphite(img) = &backing.target else {
                            return Err(Status::PresentFailed);
                        };
                        #[expect(
                            unsafe_code,
                            reason = "wrapping persistent Graphite retained backing VkImage"
                        )]
                        // SAFETY: `img` stays owned by `backing_slot` through GPU submission.
                        let bt = unsafe {
                            graphite_bridge::make_backend_texture(
                                (width, height),
                                img.format,
                                img.usage,
                                img.layout,
                                queue_family_index,
                                img.image,
                                None,
                                None,
                            )
                        };
                        match bt {
                            Some(bt) => {
                                let surf = if plan.damage != DamageRect::Empty {
                                    let VulkanEngine::Graphite(state) = &mut vk_ctx.engine else {
                                        return Err(Status::NotReady);
                                    };
                                    graphite::surfaces::wrap_backend_texture(
                                        &mut state.recorder,
                                        &bt,
                                        backing.color_type,
                                        Some(ColorSpace::new_srgb()),
                                        None,
                                    )
                                } else {
                                    None
                                };
                                Some((bt, surf))
                            }
                            None => None,
                        }
                    };
                    match prepared {
                        Some((bt, Some(mut bs))) => {
                            backing_bt = Some(bt);
                            let (out, encode_elapsed) = self.encode_retained_surface(
                                &mut bs,
                                render_pixels,
                                plan,
                                BackingPresentMode::Retained,
                            );
                            backing_surface = Some(bs);
                            (out, plan.damage, encode_elapsed)
                        }
                        Some((bt, None)) if plan.damage == DamageRect::Empty => {
                            backing_bt = Some(bt);
                            let encode_start = Instant::now();
                            let out = self
                                .retained_skip_output(render_pixels, BackingPresentMode::Retained);
                            (out, DamageRect::Empty, encode_start.elapsed())
                        }
                        _ => {
                            backing_slot = VulkanBackingSlot::Direct {
                                parked_backing: None,
                            };
                            let (out, encode_elapsed) =
                                self.encode_direct_surface(&mut skia_surface, render_pixels);
                            (out, DamageRect::Full, encode_elapsed)
                        }
                    }
                } else {
                    backing_slot = VulkanBackingSlot::Direct {
                        parked_backing: None,
                    };
                    let (out, encode_elapsed) =
                        self.encode_direct_surface(&mut skia_surface, render_pixels);
                    (out, DamageRect::Full, encode_elapsed)
                }
            }
            VulkanBackingSlot::Direct { parked_backing } => {
                let (mut out, encode_elapsed) =
                    self.encode_direct_surface(&mut skia_surface, render_pixels);
                out.stats.full_redraw_reason = scene_step.full_reason;
                out.stats.backing_texture_bytes = if parked_backing.is_some() {
                    backing_texture_bytes(render_pixels)
                } else {
                    0
                };
                (out, DamageRect::Full, encode_elapsed)
            }
        };

        let post_submit = {
            let device = self.device.as_ref().ok_or(Status::NotReady)?;
            let mut gpu_ref = device.gpu.borrow_mut();
            let vk_ctx = match gpu_ref.as_mut() {
                Some(crate::raster::GpuBackend::Vulkan(vk_ctx)) => vk_ctx,
                _ => return Err(Status::NotReady),
            };
            let vk_surface = match &mut surface.backend {
                Some(crate::raster::surface::SurfaceBackend::Vulkan(s)) => s,
                _ => return Err(Status::SurfaceLost),
            };

            let flush_start = Instant::now();
            let queue_family_index = vk_ctx.core.queue_family_index;
            let incremental_supported = vk_ctx.core.incremental_present_supported;
            let swapchain_present_region = match &mut backing_slot {
                VulkanBackingSlot::Retained { backing, .. } => {
                    vk_surface
                        .blit_history
                        .record_backing_write(resolved_damage);
                    let blit_region = if acquired.current_layout == vk::ImageLayout::PRESENT_SRC_KHR
                    {
                        vk_surface
                            .blit_history
                            .plan_blit(acquired.img_idx, render_pixels)
                    } else {
                        None
                    };
                    if let Some(mut bs) = backing_surface.take() {
                        let snapshot = graphite::surfaces::as_image(&bs)
                            .unwrap_or_else(|| bs.image_snapshot());
                        blit_snapshot_to_swapchain(&mut skia_surface, &snapshot, blit_region);
                        drop(snapshot);
                        drop(bs);
                    } else if let Some(bt) = backing_bt.as_ref() {
                        let VulkanEngine::Graphite(state) = &mut vk_ctx.engine else {
                            return Err(Status::NotReady);
                        };
                        let Some(snapshot) = graphite::images::wrap_texture(
                            &mut state.recorder,
                            bt,
                            backing.color_type,
                            AlphaType::Premul,
                            Some(ColorSpace::new_srgb()),
                        ) else {
                            drop(skia_surface);
                            drop(swapchain_bt);
                            vk_ctx
                                .core
                                .mark_external_semaphores_unaccepted(&queued_external_sems);
                            vk_ctx.lost = true;
                            return Err(Status::PresentFailed);
                        };
                        blit_snapshot_to_swapchain(&mut skia_surface, &snapshot, blit_region);
                        drop(snapshot);
                    }
                    if incremental_enabled && incremental_supported {
                        blit_region
                    } else {
                        None
                    }
                }
                VulkanBackingSlot::Direct { .. } => {
                    vk_surface.blit_history.reset();
                    None
                }
            };
            drop(backing_surface);

            let present_state = gpu::vk::mutable_texture_states::new_vulkan(
                gpu::vk::ImageLayout::PRESENT_SRC_KHR,
                queue_family_index,
            );
            let mut wait_sems = Vec::with_capacity(1 + queued_external_sems.len());
            wait_sems.push(acquired.image_available);
            wait_sems.extend_from_slice(&queued_external_sems);
            let signal_sems = [acquired.render_finished];

            let (submit_start, submit_ok) = {
                let VulkanEngine::Graphite(state) = &mut vk_ctx.engine else {
                    drop(skia_surface);
                    drop(swapchain_bt);
                    return Err(Status::NotReady);
                };
                let Some(mut recording) = state.recorder.snap() else {
                    drop(skia_surface);
                    drop(swapchain_bt);
                    vk_ctx
                        .core
                        .mark_external_semaphores_unaccepted(&queued_external_sems);
                    vk_ctx.lost = true;
                    return Err(Status::PresentFailed);
                };
                #[expect(
                    unsafe_code,
                    reason = "inserting Graphite Vulkan recording with wait/signal semaphores and PRESENT_SRC_KHR transition"
                )]
                // SAFETY: wait/signal semaphores remain owned by `vk_surface`/`vk_ctx.core` until GPU completion.
                let inserted = unsafe {
                    graphite_bridge::insert_recording(
                        &mut state.context,
                        &mut recording,
                        Some(&mut skia_surface),
                        Some(&present_state),
                        &wait_sems,
                        &signal_sems,
                    )
                };
                drop(recording);
                drop(skia_surface);
                drop(swapchain_bt);
                if !inserted {
                    vk_ctx
                        .core
                        .mark_external_semaphores_unaccepted(&queued_external_sems);
                    vk_ctx.lost = true;
                    return Err(Status::PresentFailed);
                }
                vk_ctx
                    .core
                    .mark_external_semaphores_queued_in_skia(&queued_external_sems);
                let submit_start = Instant::now();
                let ok = state.context.submit(None);
                if ok {
                    state.context.check_async_work_completion();
                }
                (submit_start, ok)
            };
            if !submit_ok {
                vk_ctx
                    .core
                    .mark_external_semaphores_unaccepted(&queued_external_sems);
                vk_ctx.lost = true;
                return Err(Status::DeviceLost);
            }
            let submitted_epoch = vk_ctx.core.skia_submit_epoch.fetch_add(1, Ordering::AcqRel) + 1;
            vk_ctx
                .core
                .mark_external_semaphores_submitted(&queued_external_sems, submitted_epoch);
            if let Some(bt) = backing_bt.take()
                && let VulkanBackingSlot::Retained { backing, .. } = &mut backing_slot
                && let VulkanBackingTarget::Graphite(img) = &mut backing.target
            {
                img.layout = graphite_bridge::backend_texture_layout(&bt);
                img.last_used_epoch = submitted_epoch;
            }
            let flush_elapsed = submit_start.duration_since(flush_start);

            submit_fence_and_present(
                vk_ctx,
                vk_surface,
                &acquired,
                swapchain_present_region,
                device.needs_async_frame_completion(),
                flush_elapsed,
                submit_start,
            )
        };

        self.finish_vulkan_present(
            surface,
            &acquired,
            render_pixels,
            post_submit,
            backing_slot,
            adaptive_transition,
            out,
            resolved_damage,
            encode_elapsed,
            present_total_start,
        )
    }

    fn present_vulkan_ganesh(
        &mut self,
        surface: &mut RenderSurface,
        acquired: AcquiredFrame,
        generation: u64,
        present_total_start: Instant,
    ) -> Result<(), Status> {
        let has_frame = self.frame.is_some();
        let adaptive_enabled = self.options.adaptive_direct_present;
        let incremental_enabled = self.options.incremental_present;
        let render_pixels = PixelSize::new(acquired.extent.width, acquired.extent.height);

        let (mut skia_surface, mut backing_slot, scene_step, adaptive_transition, queued_ahb_sems) = {
            let device = self.device.as_ref().ok_or(Status::NotReady)?;
            let mut gpu_ref = device.gpu.borrow_mut();
            let vk_ctx = match gpu_ref.as_mut() {
                Some(crate::raster::GpuBackend::Vulkan(vk_ctx)) => vk_ctx,
                _ => return Err(Status::NotReady),
            };
            let vk_surface = match &mut surface.backend {
                Some(crate::raster::surface::SurfaceBackend::Vulkan(s)) => s,
                _ => return Err(Status::SurfaceLost),
            };
            let existing_backing = vk_surface.take_backing();
            let (present_mode, scene_step, adaptive_transition) = vk_surface
                .adaptive_policy
                .preview(self, render_pixels, adaptive_enabled);

            #[expect(
                unsafe_code,
                reason = "wrapping acquired swapchain VkImage for Ganesh render target"
            )]
            // SAFETY: `vk_image` belongs to the live swapchain and stays alive until queue idle.
            let mut image_info = unsafe {
                gpu::vk::ImageInfo::new(
                    vk_nondispatchable_handle(acquired.vk_image.as_raw()),
                    gpu::vk::Alloc::default(),
                    gpu::vk::ImageTiling::OPTIMAL,
                    to_skia_layout(acquired.current_layout),
                    to_skia_format(acquired.format),
                    1,
                    Some(vk_ctx.core.queue_family_index),
                    None,
                    gpu::Protected::No,
                    gpu::vk::SharingMode::EXCLUSIVE,
                )
            };
            image_info.image_usage_flags = acquired.usage.as_raw();

            let Ok(width) = i32::try_from(acquired.extent.width) else {
                vk_surface.set_backing(existing_backing);
                vk_surface.abandon_acquired_image();
                return Err(Status::BadScene);
            };
            let Ok(height) = i32::try_from(acquired.extent.height) else {
                vk_surface.set_backing(existing_backing);
                vk_surface.abandon_acquired_image();
                return Err(Status::BadScene);
            };
            let rt = ganesh::vk::backend_render_targets::make_vk((width, height), &image_info);
            let VulkanEngine::Ganesh(state) = &mut vk_ctx.engine else {
                vk_surface.set_backing(existing_backing);
                vk_surface.abandon_acquired_image();
                return Err(Status::NotReady);
            };
            let Some(mut skia_surface) = gpu::surfaces::wrap_backend_render_target(
                &mut state.direct_context,
                &rt,
                SurfaceOrigin::TopLeft,
                acquired.color_type,
                Some(ColorSpace::new_srgb()),
                None,
            ) else {
                vk_surface.set_backing(existing_backing);
                vk_surface.abandon_acquired_image();
                return Err(Status::PresentFailed);
            };

            #[expect(
                unsafe_code,
                reason = "waiting on swapchain image_available VkSemaphore"
            )]
            // SAFETY: `image_available` is signaled by `acquire_next_image` and not deleted by Skia.
            let wait_sem = unsafe {
                ganesh::vk::backend_semaphores::make_vk(vk_nondispatchable_handle(
                    acquired.image_available.as_raw(),
                ))
            };
            if !skia_surface.wait(&[wait_sem], false) {
                vk_surface.set_backing(existing_backing);
                vk_surface.abandon_acquired_image();
                return Err(Status::PresentFailed);
            }

            let mut backing_slot = if has_frame && !present_mode.is_direct() {
                match existing_backing {
                    Some(b)
                        if matches!(b.target, VulkanBackingTarget::Ganesh(_))
                            && b.pixels == render_pixels
                            && b.color_type == acquired.color_type
                            && b.device_generation == generation =>
                    {
                        VulkanBackingSlot::Retained {
                            backing: b,
                            recreated: false,
                        }
                    }
                    _ => {
                        vk_surface.blit_history.reset();
                        match create_ganesh_backing_surface(
                            &mut state.direct_context,
                            render_pixels,
                            acquired.color_type,
                        ) {
                            Some(backing_surf) => VulkanBackingSlot::Retained {
                                backing: VulkanBackingSurface {
                                    target: VulkanBackingTarget::Ganesh(backing_surf),
                                    pixels: render_pixels,
                                    color_type: acquired.color_type,
                                    device_generation: generation,
                                    state: RetainedBackingState::default(),
                                },
                                recreated: true,
                            },
                            None => VulkanBackingSlot::Direct {
                                parked_backing: None,
                            },
                        }
                    }
                }
            } else {
                // Direct mode: render straight to the swapchain target without touching the
                // offscreen backing; reclaim the idle allocation once Direct persists.
                vk_surface.blit_history.reset();
                let parked_backing = if adaptive_transition.should_reclaim_idle_backing() {
                    None
                } else {
                    existing_backing.filter(|b| {
                        matches!(b.target, VulkanBackingTarget::Ganesh(_))
                            && b.pixels == render_pixels
                            && b.color_type == acquired.color_type
                            && b.device_generation == generation
                    })
                };
                VulkanBackingSlot::Direct { parked_backing }
            };
            let wait_res = match &mut backing_slot {
                VulkanBackingSlot::Retained { backing, .. } => {
                    let VulkanBackingTarget::Ganesh(ref mut backing_surf) = backing.target else {
                        return Err(Status::PresentFailed);
                    };
                    vk_ctx.queue_external_wait_semaphores(backing_surf)
                }
                VulkanBackingSlot::Direct { .. } => {
                    vk_ctx.queue_external_wait_semaphores(&mut skia_surface)
                }
            };
            let queued_external_sems = match wait_res {
                Ok(sems) => sems,
                Err(err) => {
                    drop(skia_surface);
                    let restore = match backing_slot {
                        VulkanBackingSlot::Retained { backing, .. } => Some(backing),
                        VulkanBackingSlot::Direct { parked_backing } => parked_backing,
                    };
                    vk_surface.set_backing(restore);
                    vk_surface.abandon_acquired_image();
                    return Err(err);
                }
            };
            (
                skia_surface,
                backing_slot,
                scene_step,
                adaptive_transition,
                queued_external_sems,
            )
        };

        let (out, resolved_damage, encode_elapsed) = match &mut backing_slot {
            VulkanBackingSlot::Retained { backing, recreated } => {
                if let Some(plan) =
                    self.resolve_retained_damage(backing.state, *recreated, render_pixels)
                {
                    let (out, encode_elapsed) = if plan.damage == DamageRect::Empty {
                        let encode_start = Instant::now();
                        let out =
                            self.retained_skip_output(render_pixels, BackingPresentMode::Retained);
                        (out, encode_start.elapsed())
                    } else {
                        let VulkanBackingTarget::Ganesh(ref mut backing_surf) = backing.target
                        else {
                            return Err(Status::PresentFailed);
                        };
                        self.encode_retained_surface(
                            backing_surf,
                            render_pixels,
                            plan,
                            BackingPresentMode::Retained,
                        )
                    };
                    (out, plan.damage, encode_elapsed)
                } else {
                    backing_slot = VulkanBackingSlot::Direct {
                        parked_backing: None,
                    };
                    let (out, encode_elapsed) =
                        self.encode_direct_surface(&mut skia_surface, render_pixels);
                    (out, DamageRect::Full, encode_elapsed)
                }
            }
            VulkanBackingSlot::Direct { parked_backing } => {
                let (mut out, encode_elapsed) =
                    self.encode_direct_surface(&mut skia_surface, render_pixels);
                out.stats.full_redraw_reason = scene_step.full_reason;
                out.stats.backing_texture_bytes = if parked_backing.is_some() {
                    backing_texture_bytes(render_pixels)
                } else {
                    0
                };
                (out, DamageRect::Full, encode_elapsed)
            }
        };

        let post_submit = {
            let device = self.device.as_ref().ok_or(Status::NotReady)?;
            let mut gpu_ref = device.gpu.borrow_mut();
            let vk_ctx = match gpu_ref.as_mut() {
                Some(crate::raster::GpuBackend::Vulkan(vk_ctx)) => vk_ctx,
                _ => return Err(Status::NotReady),
            };
            let vk_surface = match &mut surface.backend {
                Some(crate::raster::surface::SurfaceBackend::Vulkan(s)) => s,
                _ => return Err(Status::SurfaceLost),
            };

            let flush_start = Instant::now();
            let swapchain_present_region = match &mut backing_slot {
                VulkanBackingSlot::Retained { backing, .. } => {
                    vk_surface
                        .blit_history
                        .record_backing_write(resolved_damage);
                    let blit_region = if acquired.current_layout == vk::ImageLayout::PRESENT_SRC_KHR
                    {
                        vk_surface
                            .blit_history
                            .plan_blit(acquired.img_idx, render_pixels)
                    } else {
                        None
                    };
                    let VulkanBackingTarget::Ganesh(ref mut backing_surf) = backing.target else {
                        return Err(Status::PresentFailed);
                    };
                    let snapshot = backing_surf.image_snapshot();
                    blit_snapshot_to_swapchain(&mut skia_surface, &snapshot, blit_region);
                    drop(snapshot);
                    // Only attach `VkPresentRegionsKHR` when the exact per-slot buffer-age
                    // blit region is proven valid and strictly smaller than full extent.
                    if incremental_enabled && vk_ctx.core.incremental_present_supported {
                        blit_region
                    } else {
                        None
                    }
                }
                VulkanBackingSlot::Direct { .. } => {
                    // Direct mode redraws the full swapchain image: never claim a smaller
                    // incremental present region to RenderService.
                    vk_surface.blit_history.reset();
                    None
                }
            };
            #[expect(
                unsafe_code,
                reason = "signaling render_finished VkSemaphore on Skia flush"
            )]
            // SAFETY: `render_finished` is kept alive by `VulkanWindowSurface`.
            let mut signal_sems = [unsafe {
                ganesh::vk::backend_semaphores::make_vk(vk_nondispatchable_handle(
                    acquired.render_finished.as_raw(),
                ))
            }];
            let mut flush_info = gpu::FlushInfo::default();
            #[expect(
                unsafe_code,
                reason = "signal_sems remains borrowed cleanly across flush"
            )]
            // SAFETY: `signal_sems` lives until after `flush_surface_with_texture_state` returns.
            unsafe {
                flush_info.set_signal_semaphores(&mut signal_sems)
            };
            let present_state = gpu::vk::mutable_texture_states::new_vulkan(
                gpu::vk::ImageLayout::PRESENT_SRC_KHR,
                vk_ctx.core.queue_family_index,
            );
            let submit_start = {
                let VulkanEngine::Ganesh(state) = &mut vk_ctx.engine else {
                    return Err(Status::NotReady);
                };
                if state
                    .direct_context
                    .flush_surface_with_texture_state(
                        &mut skia_surface,
                        &flush_info,
                        Some(&present_state),
                    )
                    .is_err()
                {
                    vk_ctx
                        .core
                        .mark_external_semaphores_unaccepted(&queued_ahb_sems);
                    vk_ctx.lost = true;
                    return Err(Status::PresentFailed);
                }
                let submit_start = Instant::now();
                if !state.direct_context.submit(gpu::SubmitInfo::default()) {
                    vk_ctx
                        .core
                        .mark_external_semaphores_unaccepted(&queued_ahb_sems);
                    vk_ctx.lost = true;
                    return Err(Status::DeviceLost);
                }
                submit_start
            };
            let submitted_epoch = vk_ctx.core.skia_submit_epoch.fetch_add(1, Ordering::AcqRel) + 1;
            vk_ctx
                .core
                .mark_external_semaphores_submitted(&queued_ahb_sems, submitted_epoch);
            drop(skia_surface);
            let flush_elapsed = submit_start.duration_since(flush_start);

            submit_fence_and_present(
                vk_ctx,
                vk_surface,
                &acquired,
                swapchain_present_region,
                device.needs_async_frame_completion(),
                flush_elapsed,
                submit_start,
            )
        };

        self.finish_vulkan_present(
            surface,
            &acquired,
            render_pixels,
            post_submit,
            backing_slot,
            adaptive_transition,
            out,
            resolved_damage,
            encode_elapsed,
            present_total_start,
        )
    }
}
