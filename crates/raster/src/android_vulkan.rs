//! Android Vulkan 1.1+ backend via Skia Ganesh Vulkan and AHardwareBuffer external import.

use std::any::Any;
use std::ffi::{CStr, c_void};
use std::path::Path;
use std::ptr::NonNull;
use std::sync::{Arc, Mutex};
use std::time::Instant;

use ash::android::external_memory_android_hardware_buffer as ahb;
use ash::ext::queue_family_foreign;
use ash::khr::{android_surface, surface as khr_surface, swapchain as khr_swapchain};
use ash::vk::{self, Handle};
use skia_safe::gpu::{self, DirectContext, SurfaceOrigin, ganesh};
use skia_safe::{AlphaType, Color, ColorSpace, ColorType};

use crate::pipeline_cache::{
    MAX_VK_PIPELINE_CACHE_BYTES, PersistentCacheHandle, PipelineCacheStats,
};
use crate::playback::{self, PlaybackOutput};
use crate::{GpuImage, PixelSize, RasterBackend, Rasterizer, RenderSurface, Status};

const MAX_FRAMES_IN_FLIGHT: usize = 2;
const VK_EXT_PIPELINE_CREATION_CACHE_CONTROL_NAME: &CStr =
    c"VK_EXT_pipeline_creation_cache_control";

#[cfg(target_pointer_width = "64")]
#[expect(
    clippy::cast_possible_truncation,
    reason = "converting 64-bit Vulkan raw handle to Skia's opaque pointer representation"
)]
fn vk_handle_ptr<T>(raw: u64) -> *mut T {
    std::ptr::with_exposed_provenance_mut(raw as usize)
}

fn to_skia_format(format: vk::Format) -> gpu::vk::Format {
    match format {
        vk::Format::R8G8B8A8_UNORM => gpu::vk::Format::R8G8B8A8_UNORM,
        vk::Format::B8G8R8A8_UNORM => gpu::vk::Format::B8G8R8A8_UNORM,
        vk::Format::R8G8B8A8_SRGB => gpu::vk::Format::R8G8B8A8_SRGB,
        vk::Format::B8G8R8A8_SRGB => gpu::vk::Format::B8G8R8A8_SRGB,
        vk::Format::G8_B8R8_2PLANE_420_UNORM => gpu::vk::Format::G8_B8R8_2PLANE_420_UNORM,
        _ => gpu::vk::Format::UNDEFINED,
    }
}

fn to_skia_layout(layout: vk::ImageLayout) -> gpu::vk::ImageLayout {
    match layout {
        vk::ImageLayout::UNDEFINED => gpu::vk::ImageLayout::UNDEFINED,
        vk::ImageLayout::GENERAL => gpu::vk::ImageLayout::GENERAL,
        vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL => gpu::vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL,
        vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL => gpu::vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL,
        vk::ImageLayout::TRANSFER_SRC_OPTIMAL => gpu::vk::ImageLayout::TRANSFER_SRC_OPTIMAL,
        vk::ImageLayout::TRANSFER_DST_OPTIMAL => gpu::vk::ImageLayout::TRANSFER_DST_OPTIMAL,
        vk::ImageLayout::PRESENT_SRC_KHR => gpu::vk::ImageLayout::PRESENT_SRC_KHR,
        _ => gpu::vk::ImageLayout::UNDEFINED,
    }
}

fn to_skia_swizzle(swizzle: vk::ComponentSwizzle) -> gpu::vk::ComponentSwizzle {
    match swizzle {
        vk::ComponentSwizzle::ZERO => gpu::vk::ComponentSwizzle::VK_COMPONENT_SWIZZLE_ZERO,
        vk::ComponentSwizzle::ONE => gpu::vk::ComponentSwizzle::VK_COMPONENT_SWIZZLE_ONE,
        vk::ComponentSwizzle::R => gpu::vk::ComponentSwizzle::VK_COMPONENT_SWIZZLE_R,
        vk::ComponentSwizzle::G => gpu::vk::ComponentSwizzle::VK_COMPONENT_SWIZZLE_G,
        vk::ComponentSwizzle::B => gpu::vk::ComponentSwizzle::VK_COMPONENT_SWIZZLE_B,
        vk::ComponentSwizzle::A => gpu::vk::ComponentSwizzle::VK_COMPONENT_SWIZZLE_A,
        _ => gpu::vk::ComponentSwizzle::VK_COMPONENT_SWIZZLE_IDENTITY,
    }
}

fn to_skia_components(c: vk::ComponentMapping) -> gpu::vk::ComponentMapping {
    gpu::vk::ComponentMapping {
        r: to_skia_swizzle(c.r),
        g: to_skia_swizzle(c.g),
        b: to_skia_swizzle(c.b),
        a: to_skia_swizzle(c.a),
    }
}

fn to_skia_model(m: vk::SamplerYcbcrModelConversion) -> gpu::vk::SamplerYcbcrModelConversion {
    match m {
        vk::SamplerYcbcrModelConversion::YCBCR_IDENTITY => {
            gpu::vk::SamplerYcbcrModelConversion::YCBCR_IDENTITY
        }
        vk::SamplerYcbcrModelConversion::YCBCR_709 => {
            gpu::vk::SamplerYcbcrModelConversion::YCBCR_709
        }
        vk::SamplerYcbcrModelConversion::YCBCR_601 => {
            gpu::vk::SamplerYcbcrModelConversion::YCBCR_601
        }
        vk::SamplerYcbcrModelConversion::YCBCR_2020 => {
            gpu::vk::SamplerYcbcrModelConversion::YCBCR_2020
        }
        _ => gpu::vk::SamplerYcbcrModelConversion::RGB_IDENTITY,
    }
}

fn to_skia_range(r: vk::SamplerYcbcrRange) -> gpu::vk::SamplerYcbcrRange {
    match r {
        vk::SamplerYcbcrRange::ITU_NARROW => gpu::vk::SamplerYcbcrRange::ITU_NARROW,
        _ => gpu::vk::SamplerYcbcrRange::ITU_FULL,
    }
}

fn to_skia_chroma(c: vk::ChromaLocation) -> gpu::vk::ChromaLocation {
    match c {
        vk::ChromaLocation::MIDPOINT => gpu::vk::ChromaLocation::MIDPOINT,
        _ => gpu::vk::ChromaLocation::COSITED_EVEN,
    }
}

struct VulkanCore {
    _entry: ash::Entry,
    instance: ash::Instance,
    physical_device: vk::PhysicalDevice,
    device: ash::Device,
    surface_loader: khr_surface::Instance,
    android_surface_loader: android_surface::Instance,
    swapchain_loader: khr_swapchain::Device,
    queue: vk::Queue,
    queue_family_index: u32,
    queue_gate: Mutex<()>,
    transfer_pool: vk::CommandPool,
    max_image_dim: u32,
    ahb_supported: bool,
    ycbcr_supported: bool,
}

impl Drop for VulkanCore {
    fn drop(&mut self) {
        #[expect(
            unsafe_code,
            reason = "waiting for device idle and destroying Vulkan device/instance on final teardown"
        )]
        // SAFETY: `DirectContext`, surfaces, and all external leases are dropped before `VulkanCore`.
        unsafe {
            let _ = self.device.device_wait_idle();
            if self.transfer_pool != vk::CommandPool::null() {
                self.device.destroy_command_pool(self.transfer_pool, None);
            }
            self.device.destroy_device(None);
            self.instance.destroy_instance(None);
        }
    }
}

/// Shared Skia Ganesh Vulkan 1.1+ context for Android.
pub(crate) struct VulkanContext {
    // Drop `direct_context` before `_pipeline_cache` and `core` so Skia releases Vulkan
    // state while both the C++ PersistentCache bridge and `vk::Device` are still alive.
    pub(crate) direct_context: DirectContext,
    _pipeline_cache: Option<PersistentCacheHandle>,
    core: Arc<VulkanCore>,
    lost: bool,
    pub(crate) surface_verified: bool,
}

impl VulkanContext {
    /// Initializes an Android Vulkan 1.1+ device and Skia `DirectContext` without a window surface.
    #[expect(
        unsafe_code,
        reason = "initializing surface-less Vulkan 1.1+ instance, device, and Skia DirectContext"
    )]
    pub(crate) fn new(cache_dir: Option<&Path>) -> Result<Self, Status> {
        // SAFETY: loads standard system `libvulkan.so` and queries instance version safely.
        let entry =
            unsafe { ash::Entry::load() }.map_err(|_| Status::NoDevice(RasterBackend::Vulkan))?;
        // SAFETY: `entry` is a valid loaded Vulkan loader.
        let (api_version, instance, surface_loader, android_surface_loader) =
            unsafe { create_android_instance(&entry) }?;
        // SAFETY: `instance` is a valid live Vulkan 1.1+ instance.
        let Some(selected) = (unsafe { select_physical_device(&instance, None) }) else {
            // SAFETY: destroy created instance when no Vulkan 1.1+ GPU matches.
            unsafe { instance.destroy_instance(None) };
            return Err(Status::NoDevice(RasterBackend::Vulkan));
        };
        // SAFETY: `entry`, `instance`, loaders, and `selected` are valid live Vulkan objects.
        unsafe {
            build_vulkan_context(
                entry,
                api_version,
                instance,
                surface_loader,
                android_surface_loader,
                selected,
                None,
                cache_dir,
            )
        }
    }

    /// Persists updated Vulkan pipeline cache data to the persistent store when the device is healthy.
    pub(crate) fn persist_pipeline_cache(&mut self) {
        if self._pipeline_cache.is_none() || self.is_lost() {
            return;
        }
        if self.direct_context.has_new_vk_pipeline_cache_data() {
            let _ = self
                .direct_context
                .store_vk_pipeline_cache_data_with_max_size(MAX_VK_PIPELINE_CACHE_BYTES);
        }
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
    pub(crate) fn sync_idle(&mut self) {
        let _ = self.direct_context.flush_submit_and_sync_cpu();
        let _guard = self
            .core
            .queue_gate
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        #[expect(
            unsafe_code,
            reason = "draining Vulkan device queue before dropping caches"
        )]
        // SAFETY: `self.core.device` is live and idle wait is safe under the queue lock.
        let _ = unsafe { self.core.device.device_wait_idle() };
    }

    pub(crate) fn try_sync_idle(&mut self) -> bool {
        if self.lost {
            return false;
        }
        let skia_ok = self.direct_context.flush_submit_and_sync_cpu().is_ok();
        let _guard = self
            .core
            .queue_gate
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        #[expect(
            unsafe_code,
            reason = "draining Vulkan device queue to release hold-until-drain leases"
        )]
        // SAFETY: `self.core.device` is live and idle wait is safe under the queue lock.
        let vk_ok = unsafe { self.core.device.device_wait_idle().is_ok() };
        skia_ok && vk_ok
    }

    pub(crate) fn is_lost(&mut self) -> bool {
        self.lost || self.direct_context.abandoned()
    }

    pub(crate) fn ahb_supported(&mut self) -> bool {
        self.core.ahb_supported && !self.is_lost()
    }

    pub(crate) fn hardware_buffer_capabilities(
        &mut self,
        generation: u64,
    ) -> impasto::HardwareBufferCapabilities {
        let alive = !self.is_lost();
        impasto::HardwareBufferCapabilities {
            generation,
            rgba8: alive && self.core.ahb_supported,
            yuv: alive && self.core.ycbcr_supported,
            native_fence: false,
        }
    }

    pub(crate) fn check_size(&self, size: PixelSize) -> Result<(), Status> {
        if !size.is_usable() {
            return Err(Status::NotReady);
        }
        if size.width > self.core.max_image_dim || size.height > self.core.max_image_dim {
            return Err(Status::BadScene);
        }
        Ok(())
    }
}

/// Swapchain-backed Vulkan window target for one `ANativeWindow`.
pub(crate) struct VulkanWindowSurface {
    core: Arc<VulkanCore>,
    surface: vk::SurfaceKHR,
    swapchain: vk::SwapchainKHR,
    images: Vec<vk::Image>,
    layouts: Vec<vk::ImageLayout>,
    format: vk::Format,
    color_type: ColorType,
    extent: vk::Extent2D,
    usage: vk::ImageUsageFlags,
    dirty: bool,
    image_available: [vk::Semaphore; MAX_FRAMES_IN_FLIGHT],
    render_finished: [vk::Semaphore; MAX_FRAMES_IN_FLIGHT],
    in_flight: [vk::Fence; MAX_FRAMES_IN_FLIGHT],
    frame_slot: usize,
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
                self.core.surface_loader.destroy_surface(self.surface, None);
            }
        }
    }
}

struct SelectedDevice {
    physical_device: vk::PhysicalDevice,
    queue_family_index: u32,
    max_image_dim: u32,
    ahb_supported: bool,
    ycbcr_supported: bool,
    pipeline_cache_control_supported: bool,
    pipeline_cache_control_via_ext: bool,
    vendor_id: u32,
    device_id: u32,
    driver_version: u32,
    device_api_version: u32,
    pipeline_cache_uuid: [u8; vk::UUID_SIZE],
}

#[expect(
    unsafe_code,
    reason = "querying Vulkan instance and physical device capabilities"
)]
unsafe fn select_physical_device(
    instance: &ash::Instance,
    surface_check: Option<(&khr_surface::Instance, vk::SurfaceKHR)>,
) -> Option<SelectedDevice> {
    // SAFETY: `instance` and any provided `vk_surface` are valid live Vulkan objects.
    let pdevices = unsafe { instance.enumerate_physical_devices() }.ok()?;
    let mut fallback: Option<SelectedDevice> = None;

    for pdevice in pdevices {
        // SAFETY: `pdevice` was returned by `enumerate_physical_devices` on `instance`.
        let props = unsafe { instance.get_physical_device_properties(pdevice) };
        if props.api_version < vk::API_VERSION_1_1 {
            continue;
        }
        // SAFETY: `pdevice` is valid for this live `instance`.
        let qfams = unsafe { instance.get_physical_device_queue_family_properties(pdevice) };
        let Some(family_index) = qfams.iter().enumerate().find_map(|(idx, q)| {
            let idx_u32 = u32::try_from(idx).ok()?;
            let graphics = q.queue_flags.contains(vk::QueueFlags::GRAPHICS);
            // Per `VK_KHR_android_surface`, all Android graphics queue families support presentation;
            // when a concrete `VkSurfaceKHR` is available, verify explicitly as required by the spec.
            let present = match surface_check {
                Some((surface_loader, vk_surface)) => {
                    // SAFETY: `pdevice`, `idx_u32`, and `vk_surface` belong to the live `instance`.
                    unsafe {
                        surface_loader
                            .get_physical_device_surface_support(pdevice, idx_u32, vk_surface)
                    }
                    .unwrap_or(false)
                }
                None => true,
            };
            (graphics && present).then_some(idx_u32)
        }) else {
            continue;
        };

        // SAFETY: `pdevice` is valid for this live `instance`.
        let exts = unsafe { instance.enumerate_device_extension_properties(pdevice) }.ok()?;
        let has_ext = |target: &CStr| {
            exts.iter()
                .filter_map(|ext| {
                    CStr::from_bytes_until_nul(bytemuck_c_char(&ext.extension_name)).ok()
                })
                .any(|name| name == target)
        };
        if !has_ext(khr_swapchain::NAME) {
            continue;
        }
        let ahb_supported = has_ext(ahb::NAME) && has_ext(queue_family_foreign::NAME);

        let pcc_available = props.api_version >= vk::API_VERSION_1_3
            || has_ext(VK_EXT_PIPELINE_CREATION_CACHE_CONTROL_NAME);
        let mut ycbcr_feat = vk::PhysicalDeviceSamplerYcbcrConversionFeatures::default();
        let mut pcc_feat = vk::PhysicalDevicePipelineCreationCacheControlFeatures::default();
        let mut features2 = vk::PhysicalDeviceFeatures2::default().push_next(&mut ycbcr_feat);
        if pcc_available {
            features2 = features2.push_next(&mut pcc_feat);
        }
        // SAFETY: `props.api_version >= 1.1`, `instance` is 1.1+, and `features2` is writable.
        unsafe { instance.get_physical_device_features2(pdevice, &mut features2) };
        let ycbcr_supported = ahb_supported && ycbcr_feat.sampler_ycbcr_conversion == vk::TRUE;
        let pipeline_cache_control_supported =
            pcc_available && pcc_feat.pipeline_creation_cache_control == vk::TRUE;
        let pipeline_cache_control_via_ext = pipeline_cache_control_supported
            && props.api_version < vk::API_VERSION_1_3
            && has_ext(VK_EXT_PIPELINE_CREATION_CACHE_CONTROL_NAME);

        let candidate = SelectedDevice {
            physical_device: pdevice,
            queue_family_index: family_index,
            max_image_dim: props.limits.max_image_dimension2_d.max(1),
            ahb_supported,
            ycbcr_supported,
            pipeline_cache_control_supported,
            pipeline_cache_control_via_ext,
            vendor_id: props.vendor_id,
            device_id: props.device_id,
            driver_version: props.driver_version,
            device_api_version: props.api_version,
            pipeline_cache_uuid: props.pipeline_cache_uuid,
        };
        if ahb_supported {
            return Some(candidate);
        }
        if fallback.is_none() {
            fallback = Some(candidate);
        }
    }
    fallback
}

fn bytemuck_c_char(slice: &[std::ffi::c_char]) -> &[u8] {
    #[expect(
        unsafe_code,
        reason = "c_char and u8 share identical layout and alignment"
    )]
    // SAFETY: `c_char` has size 1 and alignment 1 on Android targets.
    unsafe {
        std::slice::from_raw_parts(slice.as_ptr().cast::<u8>(), slice.len())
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
        core.surface_loader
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
        core.surface_loader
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
    let swapchain =
        unsafe { core.swapchain_loader.create_swapchain(&ci, None) }.map_err(|err| match err {
            vk::Result::ERROR_SURFACE_LOST_KHR => Status::SurfaceLost,
            vk::Result::ERROR_DEVICE_LOST => Status::DeviceLost,
            vk::Result::ERROR_OUT_OF_HOST_MEMORY | vk::Result::ERROR_OUT_OF_DEVICE_MEMORY => {
                Status::OutOfMemory
            }
            _ => Status::PresentFailed,
        })?;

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

#[expect(
    unsafe_code,
    reason = "creating Android Vulkan 1.1+ instance and surface extension loaders"
)]
unsafe fn create_android_instance(
    entry: &ash::Entry,
) -> Result<
    (
        u32,
        ash::Instance,
        khr_surface::Instance,
        android_surface::Instance,
    ),
    Status,
> {
    // SAFETY: `entry` is a valid loaded Vulkan loader.
    let loader_version = unsafe { entry.try_enumerate_instance_version() }
        .ok()
        .flatten()
        .unwrap_or(0);
    if loader_version < vk::API_VERSION_1_1 {
        return Err(Status::NoDevice(RasterBackend::Vulkan));
    }
    let api_version = loader_version.min(vk::API_VERSION_1_3);
    let app_info = vk::ApplicationInfo::default().api_version(api_version);
    let inst_exts = [khr_surface::NAME.as_ptr(), android_surface::NAME.as_ptr()];
    let inst_ci = vk::InstanceCreateInfo::default()
        .application_info(&app_info)
        .enabled_extension_names(&inst_exts);
    // SAFETY: `inst_exts` are valid static ASCII extension names and `inst_ci` is valid.
    let instance = unsafe { entry.create_instance(&inst_ci, None) }
        .map_err(|_| Status::NoDevice(RasterBackend::Vulkan))?;
    let surface_loader = khr_surface::Instance::new(entry, &instance);
    let android_surface_loader = android_surface::Instance::new(entry, &instance);
    Ok((
        api_version,
        instance,
        surface_loader,
        android_surface_loader,
    ))
}

#[expect(
    unsafe_code,
    reason = "initializing Vulkan logical device, queue, and Skia DirectContext"
)]
#[expect(
    clippy::too_many_arguments,
    reason = "internal helper transferring ownership of Vulkan startup handles"
)]
unsafe fn build_vulkan_context(
    entry: ash::Entry,
    api_version: u32,
    instance: ash::Instance,
    surface_loader: khr_surface::Instance,
    android_surface_loader: android_surface::Instance,
    selected: SelectedDevice,
    pending_surface: Option<vk::SurfaceKHR>,
    cache_dir: Option<&Path>,
) -> Result<VulkanContext, Status> {
    let surface_verified = pending_surface.is_some();
    let mut ext_names: Vec<&CStr> = vec![khr_swapchain::NAME];
    if selected.ahb_supported {
        ext_names.push(ahb::NAME);
        ext_names.push(queue_family_foreign::NAME);
    }
    if selected.pipeline_cache_control_via_ext {
        ext_names.push(VK_EXT_PIPELINE_CREATION_CACHE_CONTROL_NAME);
    }
    let ext_ptrs: Vec<*const std::ffi::c_char> = ext_names.iter().map(|c| c.as_ptr()).collect();

    let priorities = [1.0f32];
    let queue_ci = [vk::DeviceQueueCreateInfo::default()
        .queue_family_index(selected.queue_family_index)
        .queue_priorities(&priorities)];

    let mut ycbcr_feat = vk::PhysicalDeviceSamplerYcbcrConversionFeatures::default()
        .sampler_ycbcr_conversion(selected.ycbcr_supported);
    let mut pcc_feat = vk::PhysicalDevicePipelineCreationCacheControlFeatures::default()
        .pipeline_creation_cache_control(selected.pipeline_cache_control_supported);
    let mut features2 = vk::PhysicalDeviceFeatures2::default();
    if selected.ycbcr_supported {
        features2 = features2.push_next(&mut ycbcr_feat);
    }
    if selected.pipeline_cache_control_supported {
        features2 = features2.push_next(&mut pcc_feat);
    }
    let has_feature_chain = selected.ycbcr_supported || selected.pipeline_cache_control_supported;
    let mut device_ci = vk::DeviceCreateInfo::default()
        .queue_create_infos(&queue_ci)
        .enabled_extension_names(&ext_ptrs);
    if has_feature_chain {
        device_ci = device_ci.push_next(&mut features2);
    }

    // SAFETY: selected queue family and device extensions were verified on `selected.physical_device`.
    let device = unsafe { instance.create_device(selected.physical_device, &device_ci, None) }
        .map_err(|_| {
            // SAFETY: destroy any pending `VkSurfaceKHR` before destroying `VkInstance`.
            unsafe {
                if let Some(surface) = pending_surface {
                    surface_loader.destroy_surface(surface, None);
                }
                instance.destroy_instance(None);
            }
            Status::NoDevice(RasterBackend::Vulkan)
        })?;

    // SAFETY: queue index 0 of `selected.queue_family_index` was requested in `queue_ci`.
    let queue = unsafe { device.get_device_queue(selected.queue_family_index, 0) };
    let swapchain_loader = khr_swapchain::Device::new(&instance, &device);
    let pool_ci = vk::CommandPoolCreateInfo::default()
        .queue_family_index(selected.queue_family_index)
        .flags(vk::CommandPoolCreateFlags::TRANSIENT);
    // SAFETY: `pool_ci` targets our created queue family on `device`.
    let transfer_pool =
        unsafe { device.create_command_pool(&pool_ci, None) }.unwrap_or(vk::CommandPool::null());

    let core = Arc::new(VulkanCore {
        _entry: entry,
        instance,
        physical_device: selected.physical_device,
        device,
        surface_loader,
        android_surface_loader,
        swapchain_loader,
        queue,
        queue_family_index: selected.queue_family_index,
        queue_gate: Mutex::new(()),
        transfer_pool,
        max_image_dim: selected.max_image_dim,
        ahb_supported: selected.ahb_supported && transfer_pool != vk::CommandPool::null(),
        ycbcr_supported: selected.ycbcr_supported && transfer_pool != vk::CommandPool::null(),
    });

    let proc_core = Arc::clone(&core);
    let get_proc = |of: gpu::vk::GetProcOf| -> *const c_void {
        // SAFETY: `proc_core` keeps Vulkan entry/instance live across Skia proc lookups.
        unsafe {
            match of {
                gpu::vk::GetProcOf::Instance(inst, name) => proc_core
                    ._entry
                    .get_instance_proc_addr(vk::Instance::from_raw(inst as u64), name)
                    .map_or(std::ptr::null(), |fp| fp as *const _),
                gpu::vk::GetProcOf::Device(dev, name) => proc_core
                    .instance
                    .get_device_proc_addr(vk::Device::from_raw(dev as u64), name)
                    .map_or(std::ptr::null(), |fp| fp as *const _),
            }
        }
    };

    let ext_strs: Vec<&str> = ext_names.iter().filter_map(|c| c.to_str().ok()).collect();
    let max_api_ver = gpu::vk::Version::new(
        vk::api_version_major(api_version) as usize,
        vk::api_version_minor(api_version) as usize,
        vk::api_version_patch(api_version) as usize,
    );
    let mut builder = gpu::vk::BackendContext::new_builder(
        vk_handle_ptr(core.instance.handle().as_raw()),
        vk_handle_ptr(core.physical_device.as_raw()),
        vk_handle_ptr(core.device.handle().as_raw()),
        (
            vk_handle_ptr(core.queue.as_raw()),
            core.queue_family_index as usize,
        ),
        &get_proc,
        Some(max_api_ver),
    )
    .with_extensions(&["VK_KHR_surface", "VK_KHR_android_surface"], &ext_strs);
    if has_feature_chain {
        // SAFETY: `features2` layout matches `VkPhysicalDeviceFeatures2` and outlives `.build()`.
        let skia_features: &gpu::vk::PhysicalDeviceFeatures2 =
            unsafe { &*std::ptr::from_ref(&features2).cast() };
        builder = builder.with_device_features(skia_features);
    }
    // SAFETY: `core` keeps instance, physical_device, device, and queue live, and `features2` is on stack.
    let backend_ctx = unsafe { builder.build() };
    let pipeline_cache = cache_dir.and_then(|dir| {
        let mut uuid_hex = String::with_capacity(selected.pipeline_cache_uuid.len() * 2);
        for byte in selected.pipeline_cache_uuid {
            use std::fmt::Write as _;
            let _ = write!(&mut uuid_hex, "{byte:02x}");
        }
        let fp = format!(
            "{}:{}:{:08x}:{:08x}:{:08x}:{:08x}:{:08x}:{uuid_hex}",
            std::env::consts::OS,
            std::env::consts::ARCH,
            selected.vendor_id,
            selected.device_id,
            selected.driver_version,
            api_version,
            selected.device_api_version,
        );
        PersistentCacheHandle::open(dir, "vk", &fp)
    });
    let mut options = gpu::ContextOptions::new();
    crate::configure_context_options(&mut options);
    if let Some(cache) = pipeline_cache.as_ref() {
        cache.attach_to(&mut options);
    }
    let direct_context = ganesh::vk::direct_contexts::make_vulkan(&backend_ctx, Some(&options));
    drop(backend_ctx);
    let Some(mut direct_context) = direct_context else {
        if let Some(surface) = pending_surface {
            // SAFETY: `surface` is destroyed before `core` drops `instance`.
            unsafe { core.surface_loader.destroy_surface(surface, None) };
        }
        return Err(Status::NoDevice(RasterBackend::Vulkan));
    };
    crate::configure_direct_context(&mut direct_context);

    tracing::info!(
        target: "impasto::gpu",
        api_major = vk::api_version_major(api_version),
        api_minor = vk::api_version_minor(api_version),
        ahb = core.ahb_supported,
        ycbcr = core.ycbcr_supported,
        pipeline_cache_control = selected.pipeline_cache_control_supported,
        surfaceless = !surface_verified,
        "initialized Android Ganesh Vulkan 1.1+ backend"
    );
    Ok(VulkanContext {
        direct_context,
        _pipeline_cache: pipeline_cache,
        core,
        lost: false,
        surface_verified,
    })
}

impl VulkanWindowSurface {
    /// Initializes an Android Vulkan 1.1+ context and opens the first window swapchain.
    ///
    /// # Safety
    ///
    /// `window` must point to a valid retained `ANativeWindow` through the surface lifetime.
    #[expect(
        unsafe_code,
        reason = "initializing Vulkan 1.1+ instance, device, swapchain, and Skia DirectContext"
    )]
    pub(crate) unsafe fn open_with_context(
        window: NonNull<c_void>,
        pixels: PixelSize,
        cache_dir: Option<&Path>,
    ) -> Result<(VulkanContext, Self), Status> {
        // SAFETY: loads standard system `libvulkan.so` and queries instance version safely.
        let entry =
            unsafe { ash::Entry::load() }.map_err(|_| Status::NoDevice(RasterBackend::Vulkan))?;
        // SAFETY: `entry` is a valid loaded Vulkan loader.
        let (api_version, instance, surface_loader, android_surface_loader) =
            unsafe { create_android_instance(&entry) }?;
        let surface_ci = vk::AndroidSurfaceCreateInfoKHR::default().window(window.as_ptr().cast());
        // SAFETY: `window` is a live `ANativeWindow` retained by the host across setup.
        let vk_surface =
            unsafe { android_surface_loader.create_android_surface(&surface_ci, None) }.map_err(
                |_| {
                    // SAFETY: destroy created instance on failure before returning.
                    unsafe { instance.destroy_instance(None) };
                    Status::NoDevice(RasterBackend::Vulkan)
                },
            )?;

        // SAFETY: `instance`, `surface_loader`, and `vk_surface` are valid live Vulkan handles.
        let Some(selected) =
            (unsafe { select_physical_device(&instance, Some((&surface_loader, vk_surface))) })
        else {
            // SAFETY: destroy temporary surface and instance when no Vulkan 1.1+ GPU matches.
            unsafe {
                surface_loader.destroy_surface(vk_surface, None);
                instance.destroy_instance(None);
            }
            return Err(Status::NoDevice(RasterBackend::Vulkan));
        };

        // SAFETY: `entry`, `instance`, loaders, `selected`, and `vk_surface` are valid live handles.
        let ctx = unsafe {
            build_vulkan_context(
                entry,
                api_version,
                instance,
                surface_loader,
                android_surface_loader,
                selected,
                Some(vk_surface),
                cache_dir,
            )
        }?;

        // SAFETY: `ctx.core` and `vk_surface` are valid live Vulkan handles.
        let win_surface = match unsafe { Self::finish_surface(&ctx.core, vk_surface, pixels) } {
            Ok(surface) => surface,
            Err(err) => {
                // SAFETY: `vk_surface` is destroyed before `ctx` drops `core`.
                unsafe { ctx.core.surface_loader.destroy_surface(vk_surface, None) };
                return Err(err);
            }
        };
        Ok((ctx, win_surface))
    }

    /// Opens an additional `VkSurfaceKHR` + swapchain on an existing [`VulkanContext`].
    ///
    /// # Safety
    ///
    /// `window` must point to a valid retained `ANativeWindow` through the surface lifetime.
    #[expect(
        unsafe_code,
        reason = "creating VkSurfaceKHR and swapchain for ANativeWindow"
    )]
    pub(crate) unsafe fn new(
        vk_ctx: &mut VulkanContext,
        window: NonNull<c_void>,
        pixels: PixelSize,
    ) -> Result<Self, Status> {
        let core = &vk_ctx.core;
        let surface_ci = vk::AndroidSurfaceCreateInfoKHR::default().window(window.as_ptr().cast());
        // SAFETY: `window` is a valid retained `ANativeWindow` pointer from the host.
        let vk_surface = unsafe {
            core.android_surface_loader
                .create_android_surface(&surface_ci, None)
        }
        .map_err(|_| Status::SurfaceLost)?;
        // SAFETY: `VUID-vkCreateSwapchainKHR-surface-01270` requires verifying surface support
        // for the selected physical device and queue family before creating a swapchain.
        let supported = unsafe {
            core.surface_loader.get_physical_device_surface_support(
                core.physical_device,
                core.queue_family_index,
                vk_surface,
            )
        }
        .unwrap_or(false);
        if !supported {
            // SAFETY: clean up unsupported surface before returning.
            unsafe { core.surface_loader.destroy_surface(vk_surface, None) };
            return Err(Status::NoDevice(RasterBackend::Vulkan));
        }
        // SAFETY: `core` and `vk_surface` are valid live Vulkan handles.
        match unsafe { Self::finish_surface(core, vk_surface, pixels) } {
            Ok(surface) => {
                vk_ctx.surface_verified = true;
                Ok(surface)
            }
            Err(err) => {
                // SAFETY: clean up newly created surface on setup failure.
                unsafe { core.surface_loader.destroy_surface(vk_surface, None) };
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

    fn recreate_swapchain(&mut self, pixels: PixelSize) -> Result<(), Status> {
        #[expect(
            unsafe_code,
            reason = "draining device idle before recreating Vulkan swapchain"
        )]
        // SAFETY: wait for device idle before tearing down the old swapchain.
        unsafe {
            let _ = self.core.device.device_wait_idle();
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
}

struct VulkanAhbLease {
    core: Arc<VulkanCore>,
    image: vk::Image,
    memory: vk::DeviceMemory,
    release: Option<Box<dyn FnOnce() + Send + Sync>>,
}

impl Drop for VulkanAhbLease {
    fn drop(&mut self) {
        #[expect(
            unsafe_code,
            reason = "freeing imported external Vulkan image and memory after GPU retirement"
        )]
        // SAFETY: `self.core` keeps `vk::Device` alive and frame retirement guarantees GPU completion.
        unsafe {
            if self.image != vk::Image::null() {
                self.core.device.destroy_image(self.image, None);
            }
            if self.memory != vk::DeviceMemory::null() {
                self.core.device.free_memory(self.memory, None);
            }
        }
        if let Some(release) = self.release.take() {
            release();
        }
    }
}

#[expect(
    unsafe_code,
    reason = "executing short Vulkan ownership transfer barrier for imported AHardwareBuffer"
)]
unsafe fn transfer_ahb_to_graphics(core: &VulkanCore, image: vk::Image) -> Result<(), vk::Result> {
    let device = &core.device;
    let alloc_ci = vk::CommandBufferAllocateInfo::default()
        .command_pool(core.transfer_pool)
        .level(vk::CommandBufferLevel::PRIMARY)
        .command_buffer_count(1);
    // SAFETY: `core.queue_gate` serializes pool allocations and queue submissions.
    let _guard = core
        .queue_gate
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    // SAFETY: `core.queue_gate` serializes pool allocations on `core.transfer_pool`.
    let cmd = unsafe { device.allocate_command_buffers(&alloc_ci) }?[0];
    let begin =
        vk::CommandBufferBeginInfo::default().flags(vk::CommandBufferUsageFlags::ONE_TIME_SUBMIT);
    // SAFETY: `cmd` was allocated cleanly above from `core.transfer_pool`.
    if let Err(err) = unsafe { device.begin_command_buffer(cmd, &begin) } {
        // SAFETY: free the command buffer back to `core.transfer_pool` on error.
        unsafe { device.free_command_buffers(core.transfer_pool, &[cmd]) };
        return Err(err);
    }
    let barrier = vk::ImageMemoryBarrier::default()
        .src_queue_family_index(vk::QUEUE_FAMILY_FOREIGN_EXT)
        .dst_queue_family_index(core.queue_family_index)
        .old_layout(vk::ImageLayout::GENERAL)
        .new_layout(vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL)
        .src_access_mask(vk::AccessFlags::empty())
        .dst_access_mask(vk::AccessFlags::SHADER_READ)
        .image(image)
        .subresource_range(
            vk::ImageSubresourceRange::default()
                .aspect_mask(vk::ImageAspectFlags::COLOR)
                .level_count(1)
                .layer_count(1),
        );
    // SAFETY: `cmd` is recording and `image` is a valid bound external image.
    unsafe {
        device.cmd_pipeline_barrier(
            cmd,
            vk::PipelineStageFlags::TOP_OF_PIPE,
            vk::PipelineStageFlags::FRAGMENT_SHADER,
            vk::DependencyFlags::empty(),
            &[],
            &[],
            &[barrier],
        );
        device.end_command_buffer(cmd)?;
    }
    // SAFETY: `device` is live and fence is waited before destruction below.
    let fence = unsafe { device.create_fence(&vk::FenceCreateInfo::default(), None) }?;
    let cmd_bufs = [cmd];
    let submit = [vk::SubmitInfo::default().command_buffers(&cmd_bufs)];
    // SAFETY: `core.queue_gate` is held and `cmd`/`fence` are valid.
    let res = unsafe { device.queue_submit(core.queue, &submit, fence) };
    let wait_res = if res.is_ok() {
        // SAFETY: wait until `cmd` finishes before freeing the command buffer and fence.
        unsafe { device.wait_for_fences(&[fence], true, u64::MAX) }
    } else {
        res
    };
    // SAFETY: GPU execution finished (or submit failed before queueing) so cleanup is safe.
    unsafe {
        device.destroy_fence(fence, None);
        device.free_command_buffers(core.transfer_pool, &[cmd]);
    }
    wait_res
}

impl Rasterizer {
    pub(crate) fn present_android_vulkan(
        &mut self,
        surface: &mut RenderSurface,
        pixels: PixelSize,
    ) -> Result<(), Status> {
        if !pixels.is_usable() {
            return Err(Status::AcquireMiss);
        }
        self.render_gpu_views_for_frame(pixels);
        self.prepare_offscreen_canvases();

        let generation = {
            let device = self.device.as_ref().ok_or(Status::NotReady)?;
            device.generation
        };
        if surface.device_generation() != generation {
            return Err(Status::DeviceLost);
        }

        let present_total_start = Instant::now();
        let (
            img_idx,
            image_available,
            render_finished,
            in_flight_fence,
            extent,
            format,
            color_type,
            usage,
            current_layout,
            vk_image,
        ) = {
            let device = self.device.as_ref().ok_or(Status::NotReady)?;
            let mut gpu_ref = device.gpu.borrow_mut();
            let vk_ctx = match gpu_ref.as_mut() {
                Some(crate::GpuBackend::Vulkan(vk_ctx)) => vk_ctx,
                _ => return Err(Status::NotReady),
            };
            if vk_ctx.is_lost() {
                return Err(Status::DeviceLost);
            }
            vk_ctx.check_size(pixels)?;
            let vk_surface = match &mut surface.backend {
                Some(crate::surface::SurfaceBackend::Vulkan(s)) => s,
                _ => return Err(Status::SurfaceLost),
            };

            let slot = vk_surface.frame_slot;
            let fence = vk_surface.in_flight[slot];
            #[expect(
                unsafe_code,
                reason = "waiting on prior in-flight frame fence before reuse"
            )]
            // SAFETY: `fence` belongs to `vk_surface.in_flight` and `vk_surface.core.device` is live.
            if let Err(err) = unsafe {
                vk_surface
                    .core
                    .device
                    .wait_for_fences(&[fence], true, u64::MAX)
            } {
                if err == vk::Result::ERROR_DEVICE_LOST {
                    vk_ctx.lost = true;
                    return Err(Status::DeviceLost);
                }
                return Err(Status::PresentFailed);
            }

            let target_extent = vk::Extent2D {
                width: pixels.width,
                height: pixels.height,
            };
            if vk_surface.dirty || vk_surface.extent != target_extent {
                vk_surface.recreate_swapchain(pixels)?;
            }

            let acquire_start = Instant::now();
            let available = vk_surface.image_available[slot];
            #[expect(unsafe_code, reason = "acquiring next Vulkan swapchain image")]
            // SAFETY: `vk_surface.swapchain` and `available` semaphore are live and not in use.
            let acquired = unsafe {
                vk_surface.core.swapchain_loader.acquire_next_image(
                    vk_surface.swapchain,
                    u64::MAX,
                    available,
                    vk::Fence::null(),
                )
            };
            let (idx, suboptimal) = match acquired {
                Ok(pair) => pair,
                Err(vk::Result::ERROR_OUT_OF_DATE_KHR) => {
                    vk_surface.recreate_swapchain(pixels)?;
                    #[expect(unsafe_code, reason = "retrying acquire after swapchain recreation")]
                    // SAFETY: `vk_surface.swapchain` was recreated above and `available` is idle.
                    let retry = unsafe {
                        vk_surface.core.swapchain_loader.acquire_next_image(
                            vk_surface.swapchain,
                            u64::MAX,
                            available,
                            vk::Fence::null(),
                        )
                    };
                    match retry {
                        Ok(pair) => pair,
                        Err(
                            vk::Result::ERROR_OUT_OF_DATE_KHR
                            | vk::Result::TIMEOUT
                            | vk::Result::NOT_READY,
                        ) => {
                            return Err(Status::AcquireMiss);
                        }
                        Err(vk::Result::ERROR_SURFACE_LOST_KHR) => return Err(Status::SurfaceLost),
                        Err(vk::Result::ERROR_DEVICE_LOST) => {
                            vk_ctx.lost = true;
                            return Err(Status::DeviceLost);
                        }
                        Err(_) => return Err(Status::PresentFailed),
                    }
                }
                Err(vk::Result::TIMEOUT | vk::Result::NOT_READY) => {
                    return Err(Status::AcquireMiss);
                }
                Err(vk::Result::ERROR_SURFACE_LOST_KHR) => return Err(Status::SurfaceLost),
                Err(vk::Result::ERROR_DEVICE_LOST) => {
                    vk_ctx.lost = true;
                    return Err(Status::DeviceLost);
                }
                Err(_) => return Err(Status::PresentFailed),
            };
            self.stats.acquire = acquire_start.elapsed();
            if suboptimal {
                vk_surface.dirty = true;
            }
            let idx_usize = idx as usize;
            let vk_img = *vk_surface
                .images
                .get(idx_usize)
                .ok_or(Status::AcquireMiss)?;
            let layout = *vk_surface
                .layouts
                .get(idx_usize)
                .ok_or(Status::AcquireMiss)?;
            (
                idx,
                available,
                vk_surface.render_finished[slot],
                fence,
                vk_surface.extent,
                vk_surface.format,
                vk_surface.color_type,
                vk_surface.usage,
                layout,
                vk_img,
            )
        };

        let render_pixels = PixelSize::new(extent.width, extent.height);
        let (out, flush_elapsed, queue_submit_elapsed, submit_done) = {
            let device = self.device.as_ref().ok_or(Status::NotReady)?;
            let mut gpu_ref = device.gpu.borrow_mut();
            let vk_ctx = match gpu_ref.as_mut() {
                Some(crate::GpuBackend::Vulkan(vk_ctx)) => vk_ctx,
                _ => return Err(Status::NotReady),
            };
            #[expect(
                unsafe_code,
                reason = "wrapping acquired swapchain VkImage for Ganesh render target"
            )]
            // SAFETY: `vk_image` belongs to the live swapchain and stays alive until queue idle.
            let mut image_info = unsafe {
                gpu::vk::ImageInfo::new(
                    vk_handle_ptr(vk_image.as_raw()),
                    gpu::vk::Alloc::default(),
                    gpu::vk::ImageTiling::OPTIMAL,
                    to_skia_layout(current_layout),
                    to_skia_format(format),
                    1,
                    Some(vk_ctx.core.queue_family_index),
                    None,
                    gpu::Protected::No,
                    gpu::vk::SharingMode::EXCLUSIVE,
                )
            };
            image_info.image_usage_flags = usage.as_raw();

            let width = i32::try_from(extent.width).map_err(|_| Status::BadScene)?;
            let height = i32::try_from(extent.height).map_err(|_| Status::BadScene)?;
            let rt = ganesh::vk::backend_render_targets::make_vk((width, height), &image_info);
            let mut skia_surface = gpu::surfaces::wrap_backend_render_target(
                &mut vk_ctx.direct_context,
                &rt,
                SurfaceOrigin::TopLeft,
                color_type,
                Some(ColorSpace::new_srgb()),
                None,
            )
            .ok_or(Status::PresentFailed)?;

            #[expect(
                unsafe_code,
                reason = "waiting on swapchain image_available VkSemaphore"
            )]
            // SAFETY: `image_available` is signaled by `acquire_next_image` and not deleted by Skia.
            let wait_sem = unsafe {
                ganesh::vk::backend_semaphores::make_vk(vk_handle_ptr(image_available.as_raw()))
            };
            if !skia_surface.wait(&[wait_sem], false) {
                return Err(Status::PresentFailed);
            }

            let elapsed_secs = self.elapsed_shader_time_secs();
            let encode_start = Instant::now();
            skia_surface.canvas().clear(Color::TRANSPARENT);
            let out = if let Some(frame) = self.frame.as_ref() {
                let mut pic_cache = device.picture_cache.borrow_mut();
                pic_cache.begin_frame();
                playback::render_tree_slice(
                    &mut skia_surface,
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
                    crate::damage::viewport_logical_rect(render_pixels, frame.scale),
                    Some(&frame.bounds),
                    frame.scale,
                    render_pixels,
                    elapsed_secs,
                )
            } else {
                PlaybackOutput::default()
            };
            self.stats.encode = encode_start.elapsed();

            let flush_start = Instant::now();
            #[expect(
                unsafe_code,
                reason = "signaling render_finished VkSemaphore on Skia flush"
            )]
            // SAFETY: `render_finished` is kept alive by `VulkanWindowSurface`.
            let mut signal_sems = [unsafe {
                ganesh::vk::backend_semaphores::make_vk(vk_handle_ptr(render_finished.as_raw()))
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
            if vk_ctx
                .direct_context
                .flush_surface_with_texture_state(
                    &mut skia_surface,
                    &flush_info,
                    Some(&present_state),
                )
                .is_err()
            {
                vk_ctx.lost = true;
                return Err(Status::PresentFailed);
            }
            let submit_start = Instant::now();
            if !vk_ctx.direct_context.submit(gpu::SubmitInfo::default()) {
                vk_ctx.lost = true;
                return Err(Status::DeviceLost);
            }
            drop(skia_surface);
            let flush_elapsed = submit_start.duration_since(flush_start);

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
                    .reset_fences(&[in_flight_fence])
                    .map_err(|_| Status::PresentFailed)?;
                vk_ctx
                    .core
                    .device
                    .queue_submit(vk_ctx.core.queue, &[], in_flight_fence)
                    .map_err(|err| {
                        if err == vk::Result::ERROR_DEVICE_LOST {
                            vk_ctx.lost = true;
                            Status::DeviceLost
                        } else {
                            Status::PresentFailed
                        }
                    })?;
            }
            let done = Instant::now();
            let queue_submit_elapsed = done.duration_since(submit_start);
            (out, flush_elapsed, queue_submit_elapsed, done)
        };

        let completion_fence = {
            let device = self.device.as_ref().ok_or(Status::NotReady)?;
            let mut gpu_ref = device.gpu.borrow_mut();
            let vk_ctx = match gpu_ref.as_mut() {
                Some(crate::GpuBackend::Vulkan(vk_ctx)) => vk_ctx,
                _ => return Err(Status::NotReady),
            };
            let vk_surface = match &mut surface.backend {
                Some(crate::surface::SurfaceBackend::Vulkan(s)) => s,
                _ => return Err(Status::SurfaceLost),
            };
            if let Some(layout) = vk_surface.layouts.get_mut(img_idx as usize) {
                *layout = vk::ImageLayout::PRESENT_SRC_KHR;
            }
            let wait_sems = [render_finished];
            let swapchains = [vk_surface.swapchain];
            let indices = [img_idx];
            let present_info = vk::PresentInfoKHR::default()
                .wait_semaphores(&wait_sems)
                .swapchains(&swapchains)
                .image_indices(&indices);
            let present_res = {
                let _guard = vk_ctx
                    .core
                    .queue_gate
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                #[expect(
                    unsafe_code,
                    reason = "presenting rendered swapchain image to Android surface"
                )]
                // SAFETY: `render_finished` is signaled by the prior queue submit and swapchain is live.
                unsafe {
                    vk_ctx
                        .core
                        .swapchain_loader
                        .queue_present(vk_ctx.core.queue, &present_info)
                }
            };
            match present_res {
                Ok(false) => {}
                Ok(true) | Err(vk::Result::ERROR_OUT_OF_DATE_KHR) => {
                    vk_surface.dirty = true;
                }
                Err(vk::Result::ERROR_SURFACE_LOST_KHR) => return Err(Status::SurfaceLost),
                Err(vk::Result::ERROR_DEVICE_LOST) => {
                    vk_ctx.lost = true;
                    return Err(Status::DeviceLost);
                }
                Err(_) => return Err(Status::PresentFailed),
            }
            vk_surface.frame_slot = (vk_surface.frame_slot + 1) % MAX_FRAMES_IN_FLIGHT;
            if device.needs_async_frame_completion() {
                let core = Arc::clone(&vk_ctx.core);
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
                                Some((Arc::clone(&core), fence))
                            } else {
                                core.device.destroy_fence(fence, None);
                                None
                            }
                        })
                }
            } else {
                None
            }
        };

        surface.pixels = render_pixels;
        if let Some(device) = self.device.as_mut() {
            if let Some((core, fence)) = completion_fence {
                let done = device.retirements.schedule_wait(move || {
                    #[expect(
                        unsafe_code,
                        reason = "waiting on owned Vulkan frame completion fence on retirement thread"
                    )]
                    // SAFETY: `core` retains `vk::Device` until `fence` is waited and destroyed.
                    unsafe {
                        let _ = core.device.wait_for_fences(&[fence], true, u64::MAX);
                        core.device.destroy_fence(fence, None);
                    }
                });
                device.finish_frame(crate::retire::FrameCompletion::Async(done));
            } else {
                device.finish_frame(crate::retire::FrameCompletion::Immediate);
            }
        }
        self.stats.render = out.stats;
        self.stats.flush = flush_elapsed;
        self.stats.queue_submit = queue_submit_elapsed;
        self.stats.submit_done = Some(submit_done);
        self.stats.surface_present = present_total_start.elapsed();
        self.effect_failures = out.effect_failures;
        Ok(())
    }

    #[expect(
        unsafe_code,
        reason = "importing producer AHardwareBuffer via VK_ANDROID_external_memory_android_hardware_buffer"
    )]
    pub(crate) unsafe fn import_android_vulkan_texture(
        &self,
        buffer: NonNull<c_void>,
        size: PixelSize,
        release: Box<dyn FnOnce() + Send + Sync>,
    ) -> Result<Option<GpuImage>, Status> {
        struct ReleaseOnDrop(Option<Box<dyn FnOnce() + Send + Sync>>);
        impl Drop for ReleaseOnDrop {
            fn drop(&mut self) {
                if let Some(release) = self.0.take() {
                    release();
                }
            }
        }
        let mut release_guard = ReleaseOnDrop(Some(release));
        let Some(device) = self.device.as_ref() else {
            return Ok(None);
        };
        let mut gpu_ref = device.gpu.borrow_mut();
        let Some(crate::GpuBackend::Vulkan(vk_ctx)) = gpu_ref.as_mut() else {
            return Ok(None);
        };
        if vk_ctx.is_lost() {
            return Err(Status::DeviceLost);
        }
        if !vk_ctx.ahb_supported() {
            return Ok(None);
        }
        vk_ctx.check_size(size)?;
        let width = i32::try_from(size.width).map_err(|_| Status::BadScene)?;
        let height = i32::try_from(size.height).map_err(|_| Status::BadScene)?;

        let core = &vk_ctx.core;
        let ahb_dev = ahb::Device::new(&core.instance, &core.device);
        let native_buffer = buffer.as_ptr().cast::<vk::AHardwareBuffer>();
        let mut format_props = vk::AndroidHardwareBufferFormatPropertiesANDROID::default();
        let mut props =
            vk::AndroidHardwareBufferPropertiesANDROID::default().push_next(&mut format_props);
        // SAFETY: `buffer` is kept live by the caller for the duration of import.
        if unsafe { ahb_dev.get_android_hardware_buffer_properties(native_buffer, &mut props) }
            .is_err()
        {
            return Ok(None);
        }
        let allocation_size = props.allocation_size;
        let memory_type_bits = props.memory_type_bits;
        if memory_type_bits == 0
            || !format_props
                .format_features
                .contains(vk::FormatFeatureFlags::SAMPLED_IMAGE)
        {
            return Ok(None);
        }

        let chroma_filter = if format_props
            .format_features
            .contains(vk::FormatFeatureFlags::SAMPLED_IMAGE_YCBCR_CONVERSION_LINEAR_FILTER)
        {
            gpu::vk::Filter::LINEAR
        } else {
            gpu::vk::Filter::NEAREST
        };
        let (ycbcr_info, color_type, color_space, use_external_format) = match format_props.format {
            vk::Format::R8G8B8A8_UNORM => (
                None,
                ColorType::RGBA8888,
                Some(ColorSpace::new_srgb()),
                false,
            ),
            vk::Format::B8G8R8A8_UNORM => (
                None,
                ColorType::BGRA8888,
                Some(ColorSpace::new_srgb()),
                false,
            ),
            vk::Format::G8_B8R8_2PLANE_420_UNORM if core.ycbcr_supported => (
                Some(gpu::vk::YcbcrConversionInfo::new_with_format(
                    to_skia_format(format_props.format),
                    to_skia_model(format_props.suggested_ycbcr_model),
                    to_skia_range(format_props.suggested_ycbcr_range),
                    to_skia_chroma(format_props.suggested_x_chroma_offset),
                    to_skia_chroma(format_props.suggested_y_chroma_offset),
                    chroma_filter,
                    0,
                    to_skia_components(format_props.sampler_ycbcr_conversion_components),
                    format_props.format_features.as_raw(),
                )),
                ColorType::RGBA8888,
                Some(ColorSpace::new_srgb()),
                false,
            ),
            vk::Format::UNDEFINED if format_props.external_format != 0 && core.ycbcr_supported => (
                Some(gpu::vk::YcbcrConversionInfo::new_with_external_format(
                    format_props.external_format,
                    to_skia_model(format_props.suggested_ycbcr_model),
                    to_skia_range(format_props.suggested_ycbcr_range),
                    to_skia_chroma(format_props.suggested_x_chroma_offset),
                    to_skia_chroma(format_props.suggested_y_chroma_offset),
                    chroma_filter,
                    0,
                    to_skia_components(format_props.sampler_ycbcr_conversion_components),
                    format_props.format_features.as_raw(),
                )),
                ColorType::RGBA8888,
                Some(ColorSpace::new_srgb()),
                true,
            ),
            _ => return Ok(None),
        };

        let mut external_image = vk::ExternalMemoryImageCreateInfo::default()
            .handle_types(vk::ExternalMemoryHandleTypeFlags::ANDROID_HARDWARE_BUFFER_ANDROID);
        let mut external_format =
            vk::ExternalFormatANDROID::default().external_format(format_props.external_format);
        let mut image_ci = vk::ImageCreateInfo::default()
            .image_type(vk::ImageType::TYPE_2D)
            .format(format_props.format)
            .extent(vk::Extent3D {
                width: size.width,
                height: size.height,
                depth: 1,
            })
            .mip_levels(1)
            .array_layers(1)
            .samples(vk::SampleCountFlags::TYPE_1)
            .tiling(vk::ImageTiling::OPTIMAL)
            .usage(vk::ImageUsageFlags::SAMPLED)
            .sharing_mode(vk::SharingMode::EXCLUSIVE)
            .push_next(&mut external_image);
        if use_external_format {
            image_ci = image_ci.push_next(&mut external_format);
        }

        // SAFETY: image parameters match the queried AHardwareBuffer properties.
        let Ok(vk_image) = (unsafe { core.device.create_image(&image_ci, None) }) else {
            return Ok(None);
        };
        let mut import_info =
            vk::ImportAndroidHardwareBufferInfoANDROID::default().buffer(native_buffer);
        let mut dedicated = vk::MemoryDedicatedAllocateInfo::default().image(vk_image);
        let alloc_info = vk::MemoryAllocateInfo::default()
            .allocation_size(allocation_size)
            .memory_type_index(memory_type_bits.trailing_zeros())
            .push_next(&mut import_info)
            .push_next(&mut dedicated);
        // SAFETY: importing dedicated memory retains a Vulkan reference to the AHardwareBuffer.
        let memory = match unsafe { core.device.allocate_memory(&alloc_info, None) } {
            Ok(mem) => mem,
            Err(_) => {
                // SAFETY: clean up unbacked image before returning.
                unsafe { core.device.destroy_image(vk_image, None) };
                return Ok(None);
            }
        };
        // SAFETY: `vk_image` and `memory` were allocated compatibly above.
        let bound = unsafe { core.device.bind_image_memory(vk_image, memory, 0) };
        let transferred = if bound.is_ok() {
            // SAFETY: `vk_image` is bound and ready for foreign-to-graphics queue transfer.
            unsafe { transfer_ahb_to_graphics(core, vk_image) }
        } else {
            bound
        };
        if transferred.is_err() {
            // SAFETY: clean up image and memory after failed bind/transfer.
            unsafe {
                core.device.destroy_image(vk_image, None);
                core.device.free_memory(memory, None);
            }
            return Ok(None);
        }

        // SAFETY: `memory` is kept alive by `VulkanAhbLease` until Skia releases the image.
        let skia_alloc = unsafe {
            gpu::vk::Alloc::from_device_memory(
                vk_handle_ptr(memory.as_raw()),
                0,
                allocation_size,
                gpu::vk::AllocFlag::empty(),
            )
        };
        // SAFETY: `vk_image` and `skia_alloc` are live and remain owned by `VulkanAhbLease`.
        let mut vk_info = unsafe {
            gpu::vk::ImageInfo::new(
                vk_handle_ptr(vk_image.as_raw()),
                skia_alloc,
                gpu::vk::ImageTiling::OPTIMAL,
                gpu::vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL,
                to_skia_format(format_props.format),
                1,
                Some(core.queue_family_index),
                ycbcr_info,
                gpu::Protected::No,
                gpu::vk::SharingMode::EXCLUSIVE,
            )
        };
        vk_info.image_usage_flags = vk::ImageUsageFlags::SAMPLED.as_raw();
        // SAFETY: dimensions and `vk_info` describe the live bound external image.
        let backend_tex = unsafe {
            ganesh::vk::backend_textures::make_vk((width, height), &vk_info, "impasto android ahb")
        };
        let Some(skia_image) = ganesh::images::borrow_texture_from(
            &mut vk_ctx.direct_context,
            &backend_tex,
            SurfaceOrigin::TopLeft,
            color_type,
            AlphaType::Premul,
            color_space,
        ) else {
            // SAFETY: Skia did not adopt/borrow the image; clean up Vulkan allocations immediately.
            unsafe {
                core.device.destroy_image(vk_image, None);
                core.device.free_memory(memory, None);
            }
            return Ok(None);
        };

        let lease: Arc<dyn Any + Send + Sync> = Arc::new(VulkanAhbLease {
            core: Arc::clone(core),
            image: vk_image,
            memory,
            release: release_guard.0.take(),
        });
        Ok(Some(GpuImage::from_external(
            device.generation,
            skia_image,
            size.width,
            size.height,
            allocation_size,
            lease,
        )))
    }
}
