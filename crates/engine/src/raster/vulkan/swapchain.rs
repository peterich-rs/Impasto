//! Cross-platform Vulkan swapchain lifecycle, `AcquiredFrame`, and 3-stage acquire/present recovery.

use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::Ordering;

use ash::vk;
use skia_safe::{ColorType, Surface};

use super::{
    VulkanContext, VulkanCore, build_vulkan_context, create_vulkan_instance, select_physical_device,
};
use crate::raster::present::{AdaptiveBackingPolicy, DrawableDamageHistory, RetainedBackingState};
use crate::raster::{PixelSize, RasterBackend, RawSurfaceHandle, SkiaArchitecture, Status};

pub(super) const MAX_FRAMES_IN_FLIGHT: usize = 2;

/// Swapchain image and synchronization handles acquired for a single frame.
pub(super) struct AcquiredFrame {
    pub(super) img_idx: u32,
    pub(super) image_available: vk::Semaphore,
    pub(super) render_finished: vk::Semaphore,
    pub(super) in_flight_fence: vk::Fence,
    pub(super) extent: vk::Extent2D,
    pub(super) format: vk::Format,
    pub(super) color_type: ColorType,
    pub(super) usage: vk::ImageUsageFlags,
    pub(super) current_layout: vk::ImageLayout,
    pub(super) vk_image: vk::Image,
}

/// Persistent device-local `VkImage` backing retained partial redraws under Skia Graphite.
///
/// Storing the raw Vulkan image instead of a Graphite `Surface` ensures `VulkanWindowSurface`
/// never outlives `graphite::Recorder` during teardown or device recovery.
pub(super) struct GraphiteBackingImage {
    core: Arc<VulkanCore>,
    pub(super) image: vk::Image,
    memory: vk::DeviceMemory,
    pub(super) format: vk::Format,
    pub(super) usage: vk::ImageUsageFlags,
    pub(super) layout: vk::ImageLayout,
    pub(super) last_used_epoch: u64,
}

impl GraphiteBackingImage {
    pub(super) fn new(
        core: &Arc<VulkanCore>,
        pixels: PixelSize,
        format: vk::Format,
    ) -> Option<Self> {
        let usage = vk::ImageUsageFlags::COLOR_ATTACHMENT
            | vk::ImageUsageFlags::INPUT_ATTACHMENT
            | vk::ImageUsageFlags::SAMPLED
            | vk::ImageUsageFlags::TRANSFER_SRC
            | vk::ImageUsageFlags::TRANSFER_DST;
        let image_ci = vk::ImageCreateInfo::default()
            .image_type(vk::ImageType::TYPE_2D)
            .format(format)
            .extent(vk::Extent3D {
                width: pixels.width,
                height: pixels.height,
                depth: 1,
            })
            .mip_levels(1)
            .array_layers(1)
            .samples(vk::SampleCountFlags::TYPE_1)
            .tiling(vk::ImageTiling::OPTIMAL)
            .usage(usage)
            .sharing_mode(vk::SharingMode::EXCLUSIVE)
            .initial_layout(vk::ImageLayout::UNDEFINED);
        #[expect(
            unsafe_code,
            reason = "allocating device-local VkImage and VkDeviceMemory for Graphite retained backing"
        )]
        // SAFETY: `core.device` and `core.physical_device` are live validated Vulkan handles.
        unsafe {
            let image = core.device.create_image(&image_ci, None).ok()?;
            let mem_req = core.device.get_image_memory_requirements(image);
            let mem_props = core
                .instance
                .get_physical_device_memory_properties(core.physical_device);
            let mem_type_idx = (0..mem_props.memory_type_count)
                .find(|&i| {
                    (mem_req.memory_type_bits & (1 << i)) != 0
                        && mem_props.memory_types[i as usize]
                            .property_flags
                            .contains(vk::MemoryPropertyFlags::DEVICE_LOCAL)
                })
                .or_else(|| {
                    (0..mem_props.memory_type_count)
                        .find(|&i| (mem_req.memory_type_bits & (1 << i)) != 0)
                });
            let Some(mem_type_idx) = mem_type_idx else {
                core.device.destroy_image(image, None);
                return None;
            };
            let mut dedicated = vk::MemoryDedicatedAllocateInfo::default().image(image);
            let alloc_ci = vk::MemoryAllocateInfo::default()
                .allocation_size(mem_req.size)
                .memory_type_index(mem_type_idx)
                .push_next(&mut dedicated);
            let memory = match core.device.allocate_memory(&alloc_ci, None) {
                Ok(mem) => mem,
                Err(_) => {
                    core.device.destroy_image(image, None);
                    return None;
                }
            };
            if core.device.bind_image_memory(image, memory, 0).is_err() {
                core.device.destroy_image(image, None);
                core.device.free_memory(memory, None);
                return None;
            }
            Some(Self {
                core: Arc::clone(core),
                image,
                memory,
                format,
                usage,
                layout: vk::ImageLayout::UNDEFINED,
                last_used_epoch: 0,
            })
        }
    }
}

impl Drop for GraphiteBackingImage {
    fn drop(&mut self) {
        let current_epoch = self.core.skia_submit_epoch.load(Ordering::Acquire);
        let maybe_in_flight = self.last_used_epoch != 0
            && current_epoch.saturating_sub(self.last_used_epoch) < MAX_FRAMES_IN_FLIGHT as u64;
        #[expect(
            unsafe_code,
            reason = "destroying Graphite retained backing VkImage and VkDeviceMemory safely"
        )]
        // SAFETY: `self.core` retains `vk::Device`; wait for GPU idle whenever the backing
        // could still be referenced by an in-flight submission.
        unsafe {
            if maybe_in_flight {
                let _guard = self
                    .core
                    .queue_gate
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                let _ = self.core.device.device_wait_idle();
            }
            if self.image != vk::Image::null() {
                self.core.device.destroy_image(self.image, None);
            }
            if self.memory != vk::DeviceMemory::null() {
                self.core.device.free_memory(self.memory, None);
            }
        }
    }
}

/// Backend-specific storage for a persistent Vulkan retained offscreen backing target.
pub(super) enum VulkanBackingTarget {
    Ganesh(Surface),
    Graphite(GraphiteBackingImage),
}

/// Persistent offscreen backing enabling retained partial redraws across swapchain frames.
pub(super) struct VulkanBackingSurface {
    pub(super) target: VulkanBackingTarget,
    pub(super) pixels: PixelSize,
    pub(super) color_type: ColorType,
    pub(super) device_generation: u64,
    pub(super) state: RetainedBackingState,
}

/// Swapchain-backed Vulkan window target for one `ANativeWindow`.
pub(crate) struct VulkanWindowSurface {
    core: Arc<VulkanCore>,
    backing: Option<VulkanBackingSurface>,
    pub(super) blit_history: DrawableDamageHistory<u32>,
    pub(super) adaptive_policy: AdaptiveBackingPolicy,
    surface: vk::SurfaceKHR,
    pub(super) swapchain: vk::SwapchainKHR,
    images: Vec<vk::Image>,
    pub(super) layouts: Vec<vk::ImageLayout>,
    format: vk::Format,
    color_type: ColorType,
    extent: vk::Extent2D,
    usage: vk::ImageUsageFlags,
    pub(super) dirty: bool,
    image_available: [vk::Semaphore; MAX_FRAMES_IN_FLIGHT],
    render_finished: [vk::Semaphore; MAX_FRAMES_IN_FLIGHT],
    in_flight: [vk::Fence; MAX_FRAMES_IN_FLIGHT],
    pub(super) frame_slot: usize,
}

impl Drop for VulkanWindowSurface {
    fn drop(&mut self) {
        #[expect(
            unsafe_code,
            reason = "destroying swapchain, semaphores, fences, and VkSurfaceKHR before VulkanCore"
        )]
        // SAFETY: `self.core` retains the `vk::Device` and `vk::Instance` until after this runs.
        unsafe {
            let _ = self.core.device.device_wait_idle();
            // Drop retained backing while device is idle and before destroying swapchain/surface.
            self.backing = None;
            for &sem in &self.image_available {
                if sem != vk::Semaphore::null() {
                    self.core.device.destroy_semaphore(sem, None);
                }
            }
            for &sem in &self.render_finished {
                if sem != vk::Semaphore::null() {
                    self.core.device.destroy_semaphore(sem, None);
                }
            }
            for &fence in &self.in_flight {
                if fence != vk::Fence::null() {
                    self.core.device.destroy_fence(fence, None);
                }
            }
            if self.swapchain != vk::SwapchainKHR::null() {
                self.core
                    .swapchain_loader
                    .destroy_swapchain(self.swapchain, None);
            }
            if self.surface != vk::SurfaceKHR::null() {
                self.core.wsi.khr().destroy_surface(self.surface, None);
            }
        }
    }
}

/// Maps a Vulkan error code to the rasterizer's public [`Status`].
pub(super) fn vk_result_to_status(err: vk::Result) -> Status {
    match err {
        vk::Result::ERROR_OUT_OF_DATE_KHR | vk::Result::TIMEOUT | vk::Result::NOT_READY => {
            Status::AcquireMiss
        }
        vk::Result::ERROR_SURFACE_LOST_KHR => Status::SurfaceLost,
        vk::Result::ERROR_DEVICE_LOST => Status::DeviceLost,
        vk::Result::ERROR_OUT_OF_HOST_MEMORY | vk::Result::ERROR_OUT_OF_DEVICE_MEMORY => {
            Status::OutOfMemory
        }
        _ => Status::PresentFailed,
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct AcquireOutcome {
    pub(super) image_index: u32,
    pub(super) mark_dirty: bool,
}

/// Executes the 2-stage swapchain acquire protocol:
/// - Stage 1: `Ok((idx, suboptimal))` succeeds (`mark_dirty` when suboptimal);
///   `Err(ERROR_OUT_OF_DATE_KHR)` recreates the swapchain once and retries.
/// - Stage 2: retry acquire; never recreates a second time, mapping all failures
///   (including `ERROR_OUT_OF_DATE_KHR`) via [`vk_result_to_status`] and calling
///   `on_device_lost` on [`Status::DeviceLost`].
pub(super) fn acquire_step_with_retry<S>(
    state: &mut S,
    mut acquire: impl FnMut(&mut S) -> Result<(u32, bool), vk::Result>,
    mut recreate: impl FnMut(&mut S) -> Result<(), Status>,
    mut on_device_lost: impl FnMut(),
) -> Result<AcquireOutcome, Status> {
    let mut map_err = |err: vk::Result| {
        let status = vk_result_to_status(err);
        if status == Status::DeviceLost {
            on_device_lost();
        }
        status
    };

    let (idx, suboptimal) = match acquire(state) {
        Ok(pair) => pair,
        Err(vk::Result::ERROR_OUT_OF_DATE_KHR) => {
            if let Err(err) = recreate(state) {
                if err == Status::DeviceLost {
                    on_device_lost();
                }
                return Err(err);
            }
            acquire(state).map_err(&mut map_err)?
        }
        Err(err) => return Err(map_err(err)),
    };

    Ok(AcquireOutcome {
        image_index: idx,
        mark_dirty: suboptimal,
    })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum PostSubmitCompletion<F> {
    Immediate,
    Async(F),
    RequiresGpuDrain,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct PostSubmitOutcome<F> {
    pub(super) status: Result<(), Status>,
    pub(super) mark_dirty: bool,
    pub(super) mark_device_lost: bool,
    pub(super) next_frame_slot: usize,
    pub(super) completion: PostSubmitCompletion<F>,
}

/// Classifies Stage 3 (`vkQueuePresentKHR`) after GPU commands and `in_flight_fence`
/// have already been submitted.
///
/// Always advances `frame_slot` and selects [`PostSubmitCompletion::RequiresGpuDrain`]
/// when present fails or when fence creation fails while async completion is required.
pub(super) fn classify_post_submit_present<F>(
    present_res: Result<bool, vk::Result>,
    current_slot: usize,
    needs_async: bool,
    create_fence: impl FnOnce() -> Option<F>,
) -> PostSubmitOutcome<F> {
    let next_frame_slot = (current_slot + 1) % MAX_FRAMES_IN_FLIGHT;
    let (status, mark_dirty, mark_device_lost) = match present_res {
        Ok(false) => (Ok(()), false, false),
        Ok(true) | Err(vk::Result::ERROR_OUT_OF_DATE_KHR) => (Ok(()), true, false),
        Err(err) => {
            let mapped = vk_result_to_status(err);
            (Err(mapped), false, mapped == Status::DeviceLost)
        }
    };
    let completion = if status.is_err() {
        PostSubmitCompletion::RequiresGpuDrain
    } else if needs_async {
        create_fence().map_or(
            PostSubmitCompletion::RequiresGpuDrain,
            PostSubmitCompletion::Async,
        )
    } else {
        PostSubmitCompletion::Immediate
    };
    PostSubmitOutcome {
        status,
        mark_dirty,
        mark_device_lost,
        next_frame_slot,
        completion,
    }
}

fn pick_surface_format(formats: &[vk::SurfaceFormatKHR]) -> Option<(vk::Format, ColorType)> {
    let preferred = formats.iter().find(|sf| {
        sf.color_space == vk::ColorSpaceKHR::SRGB_NONLINEAR
            && matches!(
                sf.format,
                vk::Format::R8G8B8A8_UNORM | vk::Format::B8G8R8A8_UNORM
            )
    });
    if let Some(sf) = preferred {
        let ct = match sf.format {
            vk::Format::B8G8R8A8_UNORM => ColorType::BGRA8888,
            _ => ColorType::RGBA8888,
        };
        return Some((sf.format, ct));
    }
    let sf = formats.first()?;
    let ct = match sf.format {
        vk::Format::B8G8R8A8_UNORM | vk::Format::B8G8R8A8_SRGB => ColorType::BGRA8888,
        _ => ColorType::RGBA8888,
    };
    Some((sf.format, ct))
}

fn clamp_extent(caps: &vk::SurfaceCapabilitiesKHR, pixels: PixelSize) -> vk::Extent2D {
    if caps.current_extent.width != u32::MAX && caps.current_extent.height != u32::MAX {
        return caps.current_extent;
    }
    vk::Extent2D {
        width: pixels
            .width
            .clamp(caps.min_image_extent.width, caps.max_image_extent.width),
        height: pixels
            .height
            .clamp(caps.min_image_extent.height, caps.max_image_extent.height),
    }
}

struct SwapchainResources {
    swapchain: vk::SwapchainKHR,
    images: Vec<vk::Image>,
    layouts: Vec<vk::ImageLayout>,
    format: vk::Format,
    color_type: ColorType,
    extent: vk::Extent2D,
    usage: vk::ImageUsageFlags,
}

#[expect(
    unsafe_code,
    reason = "creating Vulkan swapchain against valid VkSurfaceKHR"
)]
unsafe fn create_swapchain(
    core: &VulkanCore,
    vk_surface: vk::SurfaceKHR,
    pixels: PixelSize,
    old_swapchain: vk::SwapchainKHR,
) -> Result<SwapchainResources, Status> {
    // SAFETY: `core.physical_device` and `vk_surface` are valid live handles.
    let caps = unsafe {
        core.wsi
            .khr()
            .get_physical_device_surface_capabilities(core.physical_device, vk_surface)
    }
    .map_err(|err| {
        if err == vk::Result::ERROR_SURFACE_LOST_KHR {
            Status::SurfaceLost
        } else {
            Status::PresentFailed
        }
    })?;
    let extent = clamp_extent(&caps, pixels);
    if extent.width == 0 || extent.height == 0 {
        return Err(Status::AcquireMiss);
    }

    // SAFETY: `vk_surface` is valid and belongs to `core.instance`.
    let formats = unsafe {
        core.wsi
            .khr()
            .get_physical_device_surface_formats(core.physical_device, vk_surface)
    }
    .map_err(|_| Status::PresentFailed)?;
    let (format, color_type) = pick_surface_format(&formats).ok_or(Status::PresentFailed)?;

    if !caps
        .supported_usage_flags
        .contains(vk::ImageUsageFlags::COLOR_ATTACHMENT)
    {
        return Err(Status::PresentFailed);
    }
    let desired_usage = vk::ImageUsageFlags::COLOR_ATTACHMENT
        | vk::ImageUsageFlags::INPUT_ATTACHMENT
        | vk::ImageUsageFlags::TRANSFER_SRC
        | vk::ImageUsageFlags::TRANSFER_DST
        | vk::ImageUsageFlags::SAMPLED;
    let usage = desired_usage & caps.supported_usage_flags;

    let min_image_count = if caps.max_image_count > 0 {
        caps.min_image_count.max(2).min(caps.max_image_count)
    } else {
        caps.min_image_count.max(2)
    };
    let composite_alpha = [
        vk::CompositeAlphaFlagsKHR::OPAQUE,
        vk::CompositeAlphaFlagsKHR::INHERIT,
        vk::CompositeAlphaFlagsKHR::PRE_MULTIPLIED,
        vk::CompositeAlphaFlagsKHR::POST_MULTIPLIED,
    ]
    .into_iter()
    .find(|flag| caps.supported_composite_alpha.contains(*flag))
    .unwrap_or(vk::CompositeAlphaFlagsKHR::OPAQUE);

    let pre_transform = if caps
        .supported_transforms
        .contains(vk::SurfaceTransformFlagsKHR::IDENTITY)
    {
        vk::SurfaceTransformFlagsKHR::IDENTITY
    } else {
        caps.current_transform
    };

    let ci = vk::SwapchainCreateInfoKHR::default()
        .surface(vk_surface)
        .min_image_count(min_image_count)
        .image_format(format)
        .image_color_space(vk::ColorSpaceKHR::SRGB_NONLINEAR)
        .image_extent(extent)
        .image_array_layers(1)
        .image_usage(usage)
        .image_sharing_mode(vk::SharingMode::EXCLUSIVE)
        .pre_transform(pre_transform)
        .composite_alpha(composite_alpha)
        .present_mode(vk::PresentModeKHR::FIFO)
        .clipped(true)
        .old_swapchain(old_swapchain);

    // SAFETY: swapchain parameters satisfy queried `VkSurfaceCapabilitiesKHR`.
    let swapchain = unsafe { core.swapchain_loader.create_swapchain(&ci, None) }
        .map_err(vk_result_to_status)?;

    // SAFETY: `swapchain` was just created cleanly.
    let images =
        unsafe { core.swapchain_loader.get_swapchain_images(swapchain) }.map_err(|_| {
            // SAFETY: cleanup newly created swapchain before returning error.
            unsafe { core.swapchain_loader.destroy_swapchain(swapchain, None) };
            Status::PresentFailed
        })?;
    let layouts = vec![vk::ImageLayout::UNDEFINED; images.len()];
    Ok(SwapchainResources {
        swapchain,
        images,
        layouts,
        format,
        color_type,
        extent,
        usage,
    })
}

impl VulkanWindowSurface {
    /// Initializes a Vulkan 1.1+ context and opens the first window swapchain.
    ///
    /// # Safety
    ///
    /// The native window inside `handle` must remain live through the surface lifetime.
    #[expect(
        unsafe_code,
        reason = "initializing Vulkan 1.1+ instance, device, swapchain, and Skia GPU context"
    )]
    pub(crate) unsafe fn open_with_context(
        handle: RawSurfaceHandle,
        pixels: PixelSize,
        cache_dir: Option<&Path>,
        requested: SkiaArchitecture,
    ) -> Result<(VulkanContext, Self), Status> {
        let entry = super::wsi::load_entry()?;
        // SAFETY: `entry` is a valid loaded Vulkan loader.
        let (api_version, instance, wsi) = unsafe { create_vulkan_instance(&entry) }?;
        // SAFETY: caller guarantees `handle` holds a live native window through surface drop.
        let vk_surface = unsafe { wsi.create_surface(&instance, handle) }.map_err(|_| {
            // SAFETY: destroy created instance on failure before returning.
            unsafe { instance.destroy_instance(None) };
            Status::NoDevice(RasterBackend::Vulkan)
        })?;

        // SAFETY: `instance`, `wsi`, and `vk_surface` are valid live Vulkan handles.
        let Some(selected) =
            (unsafe { select_physical_device(&instance, Some((wsi.khr(), vk_surface))) })
        else {
            // SAFETY: destroy temporary surface and instance when no Vulkan 1.1+ GPU matches.
            unsafe {
                wsi.khr().destroy_surface(vk_surface, None);
                instance.destroy_instance(None);
            }
            return Err(Status::NoDevice(RasterBackend::Vulkan));
        };

        // SAFETY: `entry`, `instance`, `wsi`, `selected`, and `vk_surface` are valid live handles.
        let ctx = unsafe {
            build_vulkan_context(
                entry,
                api_version,
                instance,
                wsi,
                selected,
                Some(vk_surface),
                cache_dir,
                requested,
            )
        }?;

        // SAFETY: `ctx.core` and `vk_surface` are valid live Vulkan handles.
        let win_surface = match unsafe { Self::finish_surface(&ctx.core, vk_surface, pixels) } {
            Ok(surface) => surface,
            Err(err) => {
                // SAFETY: `vk_surface` is destroyed before `ctx` drops `core`.
                unsafe { ctx.core.wsi.khr().destroy_surface(vk_surface, None) };
                return Err(err);
            }
        };
        if ctx.is_graphite()
            && !win_surface
                .usage
                .contains(vk::ImageUsageFlags::INPUT_ATTACHMENT)
        {
            return Err(Status::NoDevice(RasterBackend::Vulkan));
        }
        Ok((ctx, win_surface))
    }

    /// Opens an additional `VkSurfaceKHR` + swapchain on an existing [`VulkanContext`].
    ///
    /// # Safety
    ///
    /// The native window inside `handle` must remain live through the surface lifetime.
    #[expect(
        unsafe_code,
        reason = "creating VkSurfaceKHR and swapchain for a retained native window"
    )]
    pub(crate) unsafe fn new(
        vk_ctx: &mut VulkanContext,
        handle: RawSurfaceHandle,
        pixels: PixelSize,
    ) -> Result<Self, Status> {
        let core = &vk_ctx.core;
        // SAFETY: caller guarantees `handle` holds a live native window through surface drop.
        let vk_surface = unsafe { core.wsi.create_surface(&core.instance, handle) }?;
        // SAFETY: `VUID-vkCreateSwapchainKHR-surface-01270` requires verifying surface support
        // for the selected physical device and queue family before creating a swapchain.
        let supported = unsafe {
            core.wsi.khr().get_physical_device_surface_support(
                core.physical_device,
                core.queue_family_index,
                vk_surface,
            )
        }
        .unwrap_or(false);
        if !supported {
            // SAFETY: clean up unsupported surface before returning.
            unsafe { core.wsi.khr().destroy_surface(vk_surface, None) };
            return Err(Status::NoDevice(RasterBackend::Vulkan));
        }
        // SAFETY: `core` and `vk_surface` are valid live Vulkan handles.
        match unsafe { Self::finish_surface(core, vk_surface, pixels) } {
            Ok(surface) => {
                if vk_ctx.is_graphite()
                    && !surface
                        .usage
                        .contains(vk::ImageUsageFlags::INPUT_ATTACHMENT)
                {
                    return Err(Status::NoDevice(RasterBackend::Vulkan));
                }
                vk_ctx.surface_verified = true;
                Ok(surface)
            }
            Err(err) => {
                // SAFETY: clean up newly created surface on setup failure.
                unsafe { core.wsi.khr().destroy_surface(vk_surface, None) };
                Err(err)
            }
        }
    }

    #[expect(
        unsafe_code,
        reason = "allocating Vulkan swapchain and frame sync objects"
    )]
    unsafe fn finish_surface(
        core: &Arc<VulkanCore>,
        vk_surface: vk::SurfaceKHR,
        pixels: PixelSize,
    ) -> Result<Self, Status> {
        // SAFETY: `core` and `vk_surface` are valid; `null()` specifies no prior swapchain.
        let sc = unsafe { create_swapchain(core, vk_surface, pixels, vk::SwapchainKHR::null()) }?;
        let mut image_available = [vk::Semaphore::null(); MAX_FRAMES_IN_FLIGHT];
        let mut render_finished = [vk::Semaphore::null(); MAX_FRAMES_IN_FLIGHT];
        let mut in_flight = [vk::Fence::null(); MAX_FRAMES_IN_FLIGHT];
        for i in 0..MAX_FRAMES_IN_FLIGHT {
            // SAFETY: `core.device` is live; create binary acquire semaphore.
            image_available[i] = unsafe {
                core.device
                    .create_semaphore(&vk::SemaphoreCreateInfo::default(), None)
            }
            .map_err(|_| Status::OutOfMemory)?;
            // SAFETY: `core.device` is live; create binary present semaphore.
            render_finished[i] = unsafe {
                core.device
                    .create_semaphore(&vk::SemaphoreCreateInfo::default(), None)
            }
            .map_err(|_| Status::OutOfMemory)?;
            // SAFETY: `core.device` is live; start fence signaled so the first frame wait passes.
            in_flight[i] = unsafe {
                core.device.create_fence(
                    &vk::FenceCreateInfo::default().flags(vk::FenceCreateFlags::SIGNALED),
                    None,
                )
            }
            .map_err(|_| Status::OutOfMemory)?;
        }
        Ok(Self {
            core: Arc::clone(core),
            backing: None,
            blit_history: DrawableDamageHistory::new(),
            adaptive_policy: AdaptiveBackingPolicy::default(),
            surface: vk_surface,
            swapchain: sc.swapchain,
            images: sc.images,
            layouts: sc.layouts,
            format: sc.format,
            color_type: sc.color_type,
            extent: sc.extent,
            usage: sc.usage,
            dirty: false,
            image_available,
            render_finished,
            in_flight,
            frame_slot: 0,
        })
    }

    pub(super) fn take_backing(&mut self) -> Option<VulkanBackingSurface> {
        self.backing.take()
    }

    pub(super) fn set_backing(&mut self, backing: Option<VulkanBackingSurface>) {
        self.backing = backing;
    }

    pub(super) fn clear_backing(&mut self) {
        self.backing = None;
        self.blit_history.reset();
        self.adaptive_policy.reset();
    }

    pub(super) fn backing_matches(&self, pixels: PixelSize, generation: u64) -> bool {
        !self.dirty
            && self.extent.width == pixels.width
            && self.extent.height == pixels.height
            && self.backing.as_ref().is_some_and(|b| {
                b.pixels == pixels
                    && b.color_type == self.color_type
                    && b.device_generation == generation
            })
    }

    pub(super) fn backing_state(&self) -> Option<RetainedBackingState> {
        self.backing.as_ref().map(|b| b.state)
    }

    /// Marks the swapchain dirty and replaces the active slot's signaled `image_available`
    /// semaphore when presentation aborts after `acquire_next_image` but before Skia submission.
    pub(super) fn abandon_acquired_image(&mut self) {
        self.dirty = true;
        let slot = self.frame_slot;
        #[expect(
            unsafe_code,
            reason = "draining device idle and replacing unconsumed image_available semaphore"
        )]
        // SAFETY: `self.core.device` is live; `device_wait_idle` completes the acquire signal
        // before destroying and replacing the unwaited binary semaphore.
        unsafe {
            let _ = self.core.device.device_wait_idle();
            if let Ok(fresh) = self
                .core
                .device
                .create_semaphore(&vk::SemaphoreCreateInfo::default(), None)
            {
                let old = std::mem::replace(&mut self.image_available[slot], fresh);
                if old != vk::Semaphore::null() {
                    self.core.device.destroy_semaphore(old, None);
                }
            }
        }
    }

    fn recreate_swapchain(&mut self, pixels: PixelSize) -> Result<(), Status> {
        #[expect(
            unsafe_code,
            reason = "draining device idle before recreating Vulkan swapchain"
        )]
        // SAFETY: wait for device idle before tearing down the old swapchain.
        unsafe {
            let _ = self.core.device.device_wait_idle();
            self.backing = None;
            self.blit_history.reset();
            self.adaptive_policy.reset();
            let old = self.swapchain;
            let sc = create_swapchain(&self.core, self.surface, pixels, old)?;
            if old != vk::SwapchainKHR::null() {
                self.core.swapchain_loader.destroy_swapchain(old, None);
            }
            self.swapchain = sc.swapchain;
            self.images = sc.images;
            self.layouts = sc.layouts;
            self.format = sc.format;
            self.color_type = sc.color_type;
            self.extent = sc.extent;
            self.usage = sc.usage;
            self.dirty = false;
        }
        Ok(())
    }

    pub(super) fn acquire_with_out_of_date_retry(
        &mut self,
        vk_ctx: &mut VulkanContext,
        pixels: PixelSize,
    ) -> Result<AcquiredFrame, Status> {
        let slot = self.frame_slot;
        let in_flight_fence = self.in_flight[slot];
        #[expect(
            unsafe_code,
            reason = "waiting on prior in-flight frame fence before reuse"
        )]
        // SAFETY: `in_flight_fence` belongs to `self.in_flight` and `self.core.device` is live.
        if let Err(err) = unsafe {
            self.core
                .device
                .wait_for_fences(&[in_flight_fence], true, u64::MAX)
        } {
            return Err(vk_ctx.map_vk_error(err));
        }

        let target_extent = vk::Extent2D {
            width: pixels.width,
            height: pixels.height,
        };
        if (self.dirty || self.extent != target_extent)
            && let Err(err) = self.recreate_swapchain(pixels)
        {
            if err == Status::DeviceLost {
                vk_ctx.lost = true;
            }
            return Err(err);
        }

        let available = self.image_available[slot];
        let outcome = acquire_step_with_retry(
            self,
            |s| {
                #[expect(unsafe_code, reason = "acquiring next Vulkan swapchain image")]
                // SAFETY: `s.swapchain` and `available` semaphore are live and not in use.
                unsafe {
                    s.core.swapchain_loader.acquire_next_image(
                        s.swapchain,
                        u64::MAX,
                        available,
                        vk::Fence::null(),
                    )
                }
            },
            |s| s.recreate_swapchain(pixels),
            || vk_ctx.lost = true,
        )?;
        if outcome.mark_dirty {
            self.dirty = true;
        }
        let idx_usize = outcome.image_index as usize;
        let vk_image = *self.images.get(idx_usize).ok_or(Status::AcquireMiss)?;
        let current_layout = *self.layouts.get(idx_usize).ok_or(Status::AcquireMiss)?;
        Ok(AcquiredFrame {
            img_idx: outcome.image_index,
            image_available: available,
            render_finished: self.render_finished[slot],
            in_flight_fence,
            extent: self.extent,
            format: self.format,
            color_type: self.color_type,
            usage: self.usage,
            current_layout,
            vk_image,
        })
    }
}

#[cfg(test)]
mod tests {
    use std::collections::VecDeque;

    use super::*;

    struct FakeAcquire {
        results: VecDeque<Result<(u32, bool), vk::Result>>,
        recreate_result: Result<(), Status>,
        acquire_calls: usize,
        recreate_calls: usize,
    }

    #[test]
    fn first_acquire_out_of_date_recreates_once_and_succeeds_on_retry() {
        let mut fake = FakeAcquire {
            results: VecDeque::from([Err(vk::Result::ERROR_OUT_OF_DATE_KHR), Ok((1, false))]),
            recreate_result: Ok(()),
            acquire_calls: 0,
            recreate_calls: 0,
        };
        let mut lost = false;
        let outcome = acquire_step_with_retry(
            &mut fake,
            |s| {
                s.acquire_calls += 1;
                s.results.pop_front().unwrap_or(Ok((0, false)))
            },
            |s| {
                s.recreate_calls += 1;
                s.recreate_result
            },
            || lost = true,
        );
        assert_eq!(
            outcome,
            Ok(AcquireOutcome {
                image_index: 1,
                mark_dirty: false,
            })
        );
        assert_eq!(fake.acquire_calls, 2);
        assert_eq!(fake.recreate_calls, 1);
        assert!(!lost);
    }

    #[test]
    fn retry_acquire_out_of_date_does_not_recreate_twice_and_returns_acquire_miss() {
        let mut fake = FakeAcquire {
            results: VecDeque::from([
                Err(vk::Result::ERROR_OUT_OF_DATE_KHR),
                Err(vk::Result::ERROR_OUT_OF_DATE_KHR),
            ]),
            recreate_result: Ok(()),
            acquire_calls: 0,
            recreate_calls: 0,
        };
        let mut lost = false;
        let outcome = acquire_step_with_retry(
            &mut fake,
            |s| {
                s.acquire_calls += 1;
                s.results
                    .pop_front()
                    .unwrap_or(Err(vk::Result::ERROR_OUT_OF_DATE_KHR))
            },
            |s| {
                s.recreate_calls += 1;
                s.recreate_result
            },
            || lost = true,
        );
        assert_eq!(outcome, Err(Status::AcquireMiss));
        assert_eq!(fake.acquire_calls, 2);
        assert_eq!(fake.recreate_calls, 1);
        assert!(!lost);
    }

    #[test]
    fn post_submit_present_out_of_date_marks_dirty_advances_slot_and_preserves_async() {
        let outcome =
            classify_post_submit_present(Err(vk::Result::ERROR_OUT_OF_DATE_KHR), 0, true, || {
                Some(42u32)
            });
        assert_eq!(outcome.status, Ok(()));
        assert!(outcome.mark_dirty);
        assert!(!outcome.mark_device_lost);
        assert_eq!(outcome.next_frame_slot, 1);
        assert_eq!(outcome.completion, PostSubmitCompletion::Async(42u32));

        let fallback = classify_post_submit_present::<u32>(
            Err(vk::Result::ERROR_OUT_OF_DATE_KHR),
            1,
            true,
            || None,
        );
        assert_eq!(fallback.status, Ok(()));
        assert!(fallback.mark_dirty);
        assert_eq!(fallback.next_frame_slot, 0);
        assert_eq!(fallback.completion, PostSubmitCompletion::RequiresGpuDrain);
    }

    #[test]
    fn post_submit_present_surface_or_device_lost_advances_slot_and_requires_drain() {
        let mut fence_called = false;
        let surface_lost = classify_post_submit_present::<u32>(
            Err(vk::Result::ERROR_SURFACE_LOST_KHR),
            0,
            true,
            || {
                fence_called = true;
                Some(1)
            },
        );
        assert!(!fence_called);
        assert_eq!(surface_lost.status, Err(Status::SurfaceLost));
        assert!(!surface_lost.mark_dirty);
        assert!(!surface_lost.mark_device_lost);
        assert_eq!(surface_lost.next_frame_slot, 1);
        assert_eq!(
            surface_lost.completion,
            PostSubmitCompletion::RequiresGpuDrain
        );

        let device_lost = classify_post_submit_present::<u32>(
            Err(vk::Result::ERROR_DEVICE_LOST),
            1,
            true,
            || {
                fence_called = true;
                Some(2)
            },
        );
        assert!(!fence_called);
        assert_eq!(device_lost.status, Err(Status::DeviceLost));
        assert!(!device_lost.mark_dirty);
        assert!(device_lost.mark_device_lost);
        assert_eq!(device_lost.next_frame_slot, 0);
        assert_eq!(
            device_lost.completion,
            PostSubmitCompletion::RequiresGpuDrain
        );
    }
}
