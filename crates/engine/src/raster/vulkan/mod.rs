//! Cross-platform Vulkan 1.1+ backend supporting Skia Graphite (new architecture on
//! capable Vulkan 1.1+ devices) and Skia Ganesh (legacy fallback), shared WSI, and
//! external hardware buffer import (Android, OpenHarmony, and future desktop targets).

mod external_memory;
mod graphite_bridge;
mod present;
mod swapchain;
mod wsi;

use std::cell::RefCell;
use std::ffi::{CStr, c_void};
use std::path::Path;
use std::rc::Rc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use ash::ext::queue_family_foreign;
use ash::khr::{
    external_semaphore_fd, incremental_present, surface as khr_surface, swapchain as khr_swapchain,
};
use ash::vk::{self, Handle};
use skia_safe::gpu::{self, DirectContext, Mipmapped, SurfaceOrigin, ganesh, graphite};
use skia_safe::{AlphaType, ColorSpace, ColorType, ImageInfo, Surface};

pub(crate) use self::swapchain::VulkanWindowSurface;
use self::wsi::WsiSurfaceLoader;
use crate::raster::graphite_provider::{
    CachingGraphiteImageProvider, GraphiteImageLru, new_graphite_image_cache,
};
use crate::raster::pipeline_cache::{
    MAX_VK_PIPELINE_CACHE_BYTES, PersistentCacheHandle, PipelineCacheStats,
};
use crate::raster::{ActiveSkiaArchitecture, PixelSize, RasterBackend, SkiaArchitecture, Status};

const VK_EXT_PIPELINE_CREATION_CACHE_CONTROL_NAME: &CStr =
    c"VK_EXT_pipeline_creation_cache_control";
const VK_KHR_DRIVER_PROPERTIES_NAME: &CStr = c"VK_KHR_driver_properties";

pub(super) fn vk_dispatchable_ptr<T>(raw: u64) -> *mut T {
    std::ptr::with_exposed_provenance_mut(usize::try_from(raw).unwrap_or(0))
}

#[cfg(target_pointer_width = "64")]
#[expect(
    clippy::cast_possible_truncation,
    reason = "converting 64-bit Vulkan non-dispatchable handle to Skia's opaque pointer representation"
)]
pub(super) fn vk_nondispatchable_handle<T>(raw: u64) -> *mut T {
    std::ptr::with_exposed_provenance_mut(raw as usize)
}

#[cfg(not(target_pointer_width = "64"))]
pub(super) fn vk_nondispatchable_handle(raw: u64) -> u64 {
    raw
}

pub(super) fn to_skia_format(format: vk::Format) -> gpu::vk::Format {
    match format {
        vk::Format::R8G8B8A8_UNORM => gpu::vk::Format::R8G8B8A8_UNORM,
        vk::Format::B8G8R8A8_UNORM => gpu::vk::Format::B8G8R8A8_UNORM,
        vk::Format::R8G8B8A8_SRGB => gpu::vk::Format::R8G8B8A8_SRGB,
        vk::Format::B8G8R8A8_SRGB => gpu::vk::Format::B8G8R8A8_SRGB,
        vk::Format::G8_B8R8_2PLANE_420_UNORM => gpu::vk::Format::G8_B8R8_2PLANE_420_UNORM,
        _ => gpu::vk::Format::UNDEFINED,
    }
}

pub(super) fn to_skia_layout(layout: vk::ImageLayout) -> gpu::vk::ImageLayout {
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

struct VulkanCore {
    _entry: ash::Entry,
    instance: ash::Instance,
    physical_device: vk::PhysicalDevice,
    device: ash::Device,
    wsi: WsiSurfaceLoader,
    swapchain_loader: khr_swapchain::Device,
    queue: vk::Queue,
    queue_family_index: u32,
    queue_gate: Mutex<()>,
    transfer_pool: vk::CommandPool,
    transfer_ring: Mutex<Vec<external_memory::TransferSlot>>,
    skia_submit_epoch: AtomicU64,
    max_image_dim: u32,
    external_buffer_supported: bool,
    ycbcr_supported: bool,
    external_semaphore_fd_supported: bool,
    incremental_present_supported: bool,
    #[cfg(target_env = "ohos")]
    ohos_ycbcr_blitter: Mutex<external_memory::OhosYcbcrBlitter>,
}

impl VulkanCore {
    pub(super) fn mark_external_semaphores_queued_in_skia(&self, sems: &[vk::Semaphore]) {
        if sems.is_empty() {
            return;
        }
        let mut ring = self
            .transfer_ring
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        for slot in ring.iter_mut() {
            if sems.contains(&slot.ready_sem) {
                slot.sem_state = external_memory::ReadySemState::QueuedInSkiaSurface;
            }
        }
    }

    pub(super) fn mark_external_semaphores_submitted(
        &self,
        sems: &[vk::Semaphore],
        submitted_epoch: u64,
    ) {
        if sems.is_empty() {
            return;
        }
        let mut ring = self
            .transfer_ring
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        for slot in ring.iter_mut() {
            if sems.contains(&slot.ready_sem) {
                slot.sem_state =
                    external_memory::ReadySemState::SubmittedInSkia { submitted_epoch };
            }
        }
    }

    pub(super) fn mark_external_semaphores_unaccepted(&self, sems: &[vk::Semaphore]) {
        if sems.is_empty() {
            return;
        }
        let mut ring = self
            .transfer_ring
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        for slot in ring.iter_mut() {
            if sems.contains(&slot.ready_sem) {
                slot.sem_state = external_memory::ReadySemState::NeedsReplace;
            }
        }
    }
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
            let slots: Vec<external_memory::TransferSlot> = self
                .transfer_ring
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .drain(..)
                .collect();
            for slot in slots {
                slot.destroy(&self.device);
            }
            if self.transfer_pool != vk::CommandPool::null() {
                self.device.destroy_command_pool(self.transfer_pool, None);
            }
            #[cfg(target_env = "ohos")]
            self.ohos_ycbcr_blitter
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .destroy(&self.device);
            self.device.destroy_device(None);
            self.instance.destroy_instance(None);
        }
    }
}

pub(super) struct GraphiteVulkanState {
    // Drop `recorder` before `context` (Graphite Recorder borrows its owning Context).
    pub(super) recorder: graphite::Recorder,
    pub(super) context: graphite::Context,
    image_cache: Rc<RefCell<GraphiteImageLru>>,
}

pub(super) struct GaneshVulkanState {
    // Drop `direct_context` before `_pipeline_cache` so Skia tears down while the C++
    // PersistentCache bridge is still alive.
    pub(super) direct_context: DirectContext,
    _pipeline_cache: Option<PersistentCacheHandle>,
}

pub(super) enum VulkanEngine {
    Graphite(GraphiteVulkanState),
    Ganesh(GaneshVulkanState),
}

/// Pure policy mapping `(requested, device_supports_graphite)` to the concrete engine.
fn select_vulkan_architecture(
    requested: SkiaArchitecture,
    device_supports_graphite: bool,
) -> Result<ActiveSkiaArchitecture, Status> {
    crate::raster::status::select_skia_architecture(
        RasterBackend::Vulkan,
        requested,
        device_supports_graphite,
    )
}

fn supports_graphite_vulkan(selected: &SelectedDevice) -> bool {
    selected.device_api_version >= vk::API_VERSION_1_1 && selected.surface_supports_input_attachment
}

/// Shared cross-platform Skia Vulkan 1.1+ context (Graphite on capable devices, Ganesh fallback).
pub(crate) struct VulkanContext {
    // Drop `engine` and `transfer_reaper` before `core` so Skia and any deferred external
    // buffer transfer waits finish while `vk::Device` is still alive.
    pub(super) engine: VulkanEngine,
    transfer_reaper: external_memory::TransferReaper,
    core: Arc<VulkanCore>,
    pending_external_wait_sems: Vec<vk::Semaphore>,
    lost: bool,
    pub(crate) surface_verified: bool,
}

impl VulkanContext {
    /// Initializes a Vulkan 1.1+ device and Skia context without a window surface.
    #[expect(
        unsafe_code,
        reason = "initializing surface-less Vulkan 1.1+ instance, device, and Skia GPU context"
    )]
    pub(crate) fn new(
        cache_dir: Option<&Path>,
        requested: SkiaArchitecture,
    ) -> Result<Self, Status> {
        let entry = wsi::load_entry()?;
        // SAFETY: `entry` is a valid loaded Vulkan loader.
        let (api_version, instance, wsi) = unsafe { create_vulkan_instance(&entry) }?;
        // SAFETY: `instance` is a valid live Vulkan 1.1+ instance.
        let Some(selected) = (unsafe { select_physical_device(&instance, None) }) else {
            // SAFETY: destroy created instance when no Vulkan 1.1+ GPU matches.
            unsafe { instance.destroy_instance(None) };
            return Err(Status::NoDevice(RasterBackend::Vulkan));
        };
        // SAFETY: `entry`, `instance`, `wsi`, and `selected` are valid live Vulkan objects.
        unsafe {
            build_vulkan_context(
                entry,
                api_version,
                instance,
                wsi,
                selected,
                None,
                cache_dir,
                requested,
            )
        }
    }

    pub(crate) fn architecture(&self) -> ActiveSkiaArchitecture {
        match &self.engine {
            VulkanEngine::Graphite(_) => ActiveSkiaArchitecture::Graphite,
            VulkanEngine::Ganesh(_) => ActiveSkiaArchitecture::Ganesh,
        }
    }

    pub(crate) fn is_graphite(&self) -> bool {
        matches!(self.engine, VulkanEngine::Graphite(_))
    }

    pub(crate) fn make_render_target(&mut self, info: &ImageInfo) -> Option<Surface> {
        match &mut self.engine {
            VulkanEngine::Graphite(state) => graphite::surfaces::render_target(
                &mut state.recorder,
                info,
                Mipmapped::No,
                None,
                None,
            ),
            VulkanEngine::Ganesh(state) => gpu::surfaces::render_target(
                &mut state.direct_context,
                gpu::Budgeted::Yes,
                info,
                None,
                SurfaceOrigin::TopLeft,
                None,
                false,
                false,
            ),
        }
    }

    pub(crate) fn read_downscaled_image(
        &mut self,
        image: &skia_safe::Image,
        info: &ImageInfo,
        rgba: &mut [u8],
        row_bytes: usize,
    ) -> bool {
        if self.is_lost() {
            return false;
        }
        let Some(mut surf) = self.make_render_target(info) else {
            return false;
        };
        let dest = skia_safe::Rect::from_wh(info.width() as f32, info.height() as f32);
        let sampling = skia_safe::SamplingOptions::new(
            skia_safe::FilterMode::Linear,
            skia_safe::MipmapMode::None,
        );
        let mut paint = skia_safe::Paint::default();
        paint.set_blend_mode(skia_safe::BlendMode::Src);
        surf.canvas()
            .draw_image_rect_with_sampling_options(image, None, dest, sampling, &paint);
        match &mut self.engine {
            VulkanEngine::Graphite(state) => {
                if let Some(mut recording) = state.recorder.snap() {
                    let insert = graphite::InsertRecordingInfo::new(&mut recording);
                    if state.context.insert_recording(&insert) != graphite::InsertStatus::Success {
                        return false;
                    }
                }
                let ok = state
                    .context
                    .read_pixels(&mut surf, info, rgba, row_bytes, (0, 0));
                state.context.check_async_work_completion();
                ok
            }
            VulkanEngine::Ganesh(state) => {
                if state.direct_context.abandoned() {
                    return false;
                }
                let _ = state.direct_context.flush_surface(&mut surf);
                surf.read_pixels(info, rgba, row_bytes, (0, 0))
            }
        }
    }

    pub(crate) fn trim_gpu(&mut self) {
        match &mut self.engine {
            VulkanEngine::Graphite(state) => {
                state.image_cache.borrow_mut().clear();
                state.context.check_async_work_completion();
            }
            VulkanEngine::Ganesh(state) => {
                state.direct_context.free_gpu_resources();
            }
        }
    }

    pub(super) fn map_vk_error(&mut self, err: vk::Result) -> Status {
        let status = swapchain::vk_result_to_status(err);
        if status == Status::DeviceLost {
            self.lost = true;
        }
        status
    }

    /// Persists updated Vulkan pipeline cache data to the persistent store when the device is healthy.
    pub(crate) fn persist_pipeline_cache(&mut self) {
        if self.is_lost() {
            return;
        }
        if let VulkanEngine::Ganesh(state) = &mut self.engine
            && state._pipeline_cache.is_some()
            && state.direct_context.has_new_vk_pipeline_cache_data()
        {
            let _ = state
                .direct_context
                .store_vk_pipeline_cache_data_with_max_size(MAX_VK_PIPELINE_CACHE_BYTES);
        }
    }

    pub(crate) fn pipeline_cache_stats(&self) -> Option<PipelineCacheStats> {
        match &self.engine {
            VulkanEngine::Graphite(_) => None,
            VulkanEngine::Ganesh(state) => state
                ._pipeline_cache
                .as_ref()
                .map(PersistentCacheHandle::stats),
        }
    }

    pub(crate) fn flush_pipeline_cache_writes(&self) {
        if let VulkanEngine::Ganesh(state) = &self.engine
            && let Some(cache) = state._pipeline_cache.as_ref()
        {
            cache.flush_writes();
        }
    }

    pub(crate) fn sync_idle(&mut self) {
        match &mut self.engine {
            VulkanEngine::Graphite(state) => {
                if let Some(mut recording) = state.recorder.snap() {
                    let info = graphite::InsertRecordingInfo::new(&mut recording);
                    let _ = state.context.insert_recording(&info);
                }
                let _ = state.context.submit_and_wait();
                state.context.check_async_work_completion();
            }
            VulkanEngine::Ganesh(state) => {
                let _ = state.direct_context.flush_submit_and_sync_cpu();
            }
        }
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
        let unwaited = std::mem::take(&mut self.pending_external_wait_sems);
        self.core.mark_external_semaphores_unaccepted(&unwaited);
        self.core.skia_submit_epoch.fetch_add(2, Ordering::Release);
    }

    pub(crate) fn try_sync_idle(&mut self) -> bool {
        if self.lost {
            return false;
        }
        let skia_ok = match &mut self.engine {
            VulkanEngine::Graphite(state) => {
                let insert_ok = match state.recorder.snap() {
                    Some(mut recording) => {
                        let info = graphite::InsertRecordingInfo::new(&mut recording);
                        state.context.insert_recording(&info) == graphite::InsertStatus::Success
                    }
                    None => true,
                };
                let ok = insert_ok && state.context.submit_and_wait();
                state.context.check_async_work_completion();
                ok
            }
            VulkanEngine::Ganesh(state) => state.direct_context.flush_submit_and_sync_cpu().is_ok(),
        };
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
        if skia_ok && vk_ok {
            let unwaited = std::mem::take(&mut self.pending_external_wait_sems);
            self.core.mark_external_semaphores_unaccepted(&unwaited);
            self.core.skia_submit_epoch.fetch_add(2, Ordering::Release);
        }
        skia_ok && vk_ok
    }

    pub(super) fn ensure_transfer_reaper_started(&mut self) {
        self.transfer_reaper
            .ensure_started_and_send(Box::new(|| {}));
    }

    pub(super) fn queue_external_wait_semaphores(
        &mut self,
        surface: &mut Surface,
    ) -> Result<Vec<vk::Semaphore>, Status> {
        if self.pending_external_wait_sems.is_empty() {
            return Ok(Vec::new());
        }
        let sems = std::mem::take(&mut self.pending_external_wait_sems);
        #[expect(
            unsafe_code,
            reason = "waiting on pooled external transfer ready semaphores on GPU prior to Skia sampling"
        )]
        let wait_sems: Vec<gpu::BackendSemaphore> = sems
            .iter()
            .map(|sem| {
                // SAFETY: `sem` is a live pooled transfer semaphore handle owned by `self.core`.
                unsafe {
                    ganesh::vk::backend_semaphores::make_vk(vk_nondispatchable_handle(sem.as_raw()))
                }
            })
            .collect();
        if !surface.wait(&wait_sems, false) {
            self.core.mark_external_semaphores_unaccepted(&sems);
            return Err(Status::PresentFailed);
        }
        self.core.mark_external_semaphores_queued_in_skia(&sems);
        Ok(sems)
    }

    /// Wraps an imported external `VkImage` into a Skia `Image` on the active engine
    /// (Graphite or Ganesh), applying an optional crop for macroblock-aligned video frames.
    ///
    /// # Safety
    ///
    /// `image` and the device memory referenced by `alloc` must remain live for the entire
    /// GPU lifetime of the returned `skia_safe::Image`.
    #[expect(
        unsafe_code,
        reason = "wrapping imported external VkImage into Skia Graphite or Ganesh Image"
    )]
    #[allow(
        clippy::too_many_arguments,
        reason = "forwards explicit Vulkan image metadata to Skia Graphite or Ganesh"
    )]
    pub(super) unsafe fn wrap_external_image(
        &mut self,
        alloc_dims: (i32, i32),
        crop_dims: Option<(i32, i32)>,
        format: vk::Format,
        usage: vk::ImageUsageFlags,
        image: vk::Image,
        alloc: gpu::vk::Alloc,
        ycbcr_info: Option<gpu::vk::YcbcrConversionInfo>,
        color_type: ColorType,
        alpha_type: AlphaType,
        color_space: Option<ColorSpace>,
        label: &str,
    ) -> Option<skia_safe::Image> {
        let queue_family_index = self.core.queue_family_index;
        match &mut self.engine {
            VulkanEngine::Graphite(state) => {
                // SAFETY: caller guarantees `image` and `alloc` remain live until GPU retirement.
                let backend_tex = unsafe {
                    graphite_bridge::make_backend_texture(
                        alloc_dims,
                        format,
                        usage,
                        vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL,
                        queue_family_index,
                        image,
                        Some(&alloc),
                        ycbcr_info.as_ref(),
                    )
                }?;
                let mut skia_image = graphite::images::wrap_texture(
                    &mut state.recorder,
                    &backend_tex,
                    color_type,
                    alpha_type,
                    color_space,
                )?;
                if let Some((w, h)) = crop_dims
                    && let Some(cropped) = graphite::images::subset_texture_from(
                        &mut state.recorder,
                        &skia_image,
                        &skia_safe::IRect::from_wh(w, h),
                    )
                {
                    skia_image = cropped;
                }
                Some(skia_image)
            }
            VulkanEngine::Ganesh(state) => {
                // SAFETY: `image` and `alloc` remain owned by the caller's lease across Skia use.
                let mut vk_info = unsafe {
                    gpu::vk::ImageInfo::new(
                        vk_nondispatchable_handle(image.as_raw()),
                        alloc,
                        gpu::vk::ImageTiling::OPTIMAL,
                        gpu::vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL,
                        to_skia_format(format),
                        1,
                        Some(queue_family_index),
                        ycbcr_info,
                        gpu::Protected::No,
                        gpu::vk::SharingMode::EXCLUSIVE,
                    )
                };
                vk_info.image_usage_flags = usage.as_raw();
                // SAFETY: dimensions and `vk_info` describe the live bound external image.
                let backend_tex =
                    unsafe { ganesh::vk::backend_textures::make_vk(alloc_dims, &vk_info, label) };
                let mut skia_image = ganesh::images::borrow_texture_from(
                    &mut state.direct_context,
                    &backend_tex,
                    SurfaceOrigin::TopLeft,
                    color_type,
                    alpha_type,
                    color_space,
                )?;
                if let Some((w, h)) = crop_dims
                    && let Some(cropped) = ganesh::images::subset_texture_from(
                        &mut state.direct_context,
                        &skia_image,
                        skia_safe::IRect::from_wh(w, h),
                    )
                {
                    skia_image = cropped;
                }
                Some(skia_image)
            }
        }
    }

    pub(crate) fn is_lost(&mut self) -> bool {
        if self.lost {
            return true;
        }
        match &mut self.engine {
            VulkanEngine::Graphite(state) => state.context.is_device_lost(),
            VulkanEngine::Ganesh(state) => state.direct_context.abandoned(),
        }
    }

    pub(super) fn external_buffer_supported(&mut self) -> bool {
        self.core.external_buffer_supported && !self.is_lost()
    }

    pub(crate) fn hardware_buffer_capabilities(
        &mut self,
        generation: u64,
    ) -> embedder::plugin::HardwareBufferCapabilities {
        let alive = !self.is_lost();
        embedder::plugin::HardwareBufferCapabilities {
            generation,
            rgba8: alive && self.core.external_buffer_supported,
            yuv: alive && self.core.ycbcr_supported,
            native_fence: alive
                && self.core.external_buffer_supported
                && self.core.external_semaphore_fd_supported,
        }
    }

    pub(super) fn check_size(&self, size: PixelSize) -> Result<(), Status> {
        if !size.is_usable() {
            return Err(Status::NotReady);
        }
        if size.width > self.core.max_image_dim || size.height > self.core.max_image_dim {
            return Err(Status::BadScene);
        }
        Ok(())
    }
}

struct SelectedDevice {
    physical_device: vk::PhysicalDevice,
    queue_family_index: u32,
    max_image_dim: u32,
    external_buffer_supported: bool,
    ycbcr_supported: bool,
    external_semaphore_fd_supported: bool,
    incremental_present_supported: bool,
    pipeline_cache_control_supported: bool,
    pipeline_cache_control_via_ext: bool,
    driver_properties_via_ext: bool,
    surface_supports_input_attachment: bool,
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
        let external_buffer_supported = has_ext(external_memory::EXTERNAL_MEMORY_EXT_NAME)
            && has_ext(queue_family_foreign::NAME);
        let external_semaphore_fd_supported = has_ext(external_semaphore_fd::NAME);
        let incremental_present_supported = has_ext(incremental_present::NAME);
        let driver_properties_via_ext =
            props.api_version < vk::API_VERSION_1_2 && has_ext(VK_KHR_DRIVER_PROPERTIES_NAME);
        let surface_supports_input_attachment = match surface_check {
            Some((surface_loader, vk_surface)) => {
                // SAFETY: `pdevice` and `vk_surface` belong to the live `instance`.
                unsafe {
                    surface_loader.get_physical_device_surface_capabilities(pdevice, vk_surface)
                }
                .is_ok_and(|caps| {
                    caps.supported_usage_flags
                        .contains(vk::ImageUsageFlags::INPUT_ATTACHMENT)
                })
            }
            None => true,
        };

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
        let ycbcr_supported =
            external_buffer_supported && ycbcr_feat.sampler_ycbcr_conversion == vk::TRUE;
        let pipeline_cache_control_supported =
            pcc_available && pcc_feat.pipeline_creation_cache_control == vk::TRUE;
        let pipeline_cache_control_via_ext = pipeline_cache_control_supported
            && props.api_version < vk::API_VERSION_1_3
            && has_ext(VK_EXT_PIPELINE_CREATION_CACHE_CONTROL_NAME);

        let candidate = SelectedDevice {
            physical_device: pdevice,
            queue_family_index: family_index,
            max_image_dim: props.limits.max_image_dimension2_d.max(1),
            external_buffer_supported,
            ycbcr_supported,
            external_semaphore_fd_supported,
            incremental_present_supported,
            pipeline_cache_control_supported,
            pipeline_cache_control_via_ext,
            driver_properties_via_ext,
            surface_supports_input_attachment,
            vendor_id: props.vendor_id,
            device_id: props.device_id,
            driver_version: props.driver_version,
            device_api_version: props.api_version,
            pipeline_cache_uuid: props.pipeline_cache_uuid,
        };
        if external_buffer_supported {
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

#[expect(
    unsafe_code,
    reason = "creating cross-platform Vulkan 1.1+ instance and WSI surface extension loaders"
)]
unsafe fn create_vulkan_instance(
    entry: &ash::Entry,
) -> Result<(u32, ash::Instance, WsiSurfaceLoader), Status> {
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
    let inst_exts: Vec<*const std::ffi::c_char> = wsi::REQUIRED_INSTANCE_EXTS
        .iter()
        .map(|name| name.as_ptr())
        .collect();
    let inst_ci = vk::InstanceCreateInfo::default()
        .application_info(&app_info)
        .enabled_extension_names(&inst_exts);
    // SAFETY: `inst_exts` are valid static ASCII extension names and `inst_ci` is valid.
    let instance = unsafe { entry.create_instance(&inst_ci, None) }
        .map_err(|_| Status::NoDevice(RasterBackend::Vulkan))?;
    let wsi = match WsiSurfaceLoader::new(entry, &instance) {
        Ok(wsi) => wsi,
        Err(err) => {
            // SAFETY: destroy newly created instance when WSI entry points are unavailable.
            unsafe { instance.destroy_instance(None) };
            return Err(err);
        }
    };
    Ok((api_version, instance, wsi))
}

fn try_init_graphite_vulkan(backend_ctx: &gpu::vk::BackendContext) -> Option<GraphiteVulkanState> {
    let options = graphite::ContextOptions::new();
    let mut context = graphite::vk::context_factory::make_vulkan(backend_ctx, Some(&options))?;
    let image_cache = new_graphite_image_cache();
    let mut recorder_options = graphite::RecorderOptions::new();
    recorder_options.set_image_provider(CachingGraphiteImageProvider::new(Rc::clone(&image_cache)));
    let recorder = context.make_recorder(Some(&recorder_options))?;
    Some(GraphiteVulkanState {
        recorder,
        context,
        image_cache,
    })
}

fn init_ganesh_vulkan(
    backend_ctx: &gpu::vk::BackendContext,
    selected: &SelectedDevice,
    api_version: u32,
    cache_dir: Option<&Path>,
) -> Option<GaneshVulkanState> {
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
    crate::raster::configure_context_options(&mut options);
    if let Some(cache) = pipeline_cache.as_ref() {
        cache.attach_to(&mut options);
    }
    let mut direct_context = ganesh::vk::direct_contexts::make_vulkan(backend_ctx, Some(&options))?;
    crate::raster::configure_direct_context(&mut direct_context);
    Some(GaneshVulkanState {
        direct_context,
        _pipeline_cache: pipeline_cache,
    })
}

#[expect(
    unsafe_code,
    reason = "initializing Vulkan logical device, queue, and Skia Graphite/Ganesh context"
)]
#[allow(
    clippy::too_many_arguments,
    reason = "transfers ownership of Vulkan handles and selection state into VulkanContext"
)]
unsafe fn build_vulkan_context(
    entry: ash::Entry,
    api_version: u32,
    instance: ash::Instance,
    wsi: WsiSurfaceLoader,
    selected: SelectedDevice,
    pending_surface: Option<vk::SurfaceKHR>,
    cache_dir: Option<&Path>,
    requested: SkiaArchitecture,
) -> Result<VulkanContext, Status> {
    let graphite_capable = supports_graphite_vulkan(&selected);
    let target_arch = match select_vulkan_architecture(requested, graphite_capable) {
        Ok(arch) => arch,
        Err(err) => {
            // SAFETY: destroy any pending `VkSurfaceKHR` and `VkInstance` on rejection.
            unsafe {
                if let Some(surface) = pending_surface {
                    wsi.khr().destroy_surface(surface, None);
                }
                instance.destroy_instance(None);
            }
            return Err(err);
        }
    };

    let surface_verified = pending_surface.is_some();
    let mut ext_names: Vec<&CStr> = vec![khr_swapchain::NAME];
    if selected.external_buffer_supported {
        ext_names.push(external_memory::EXTERNAL_MEMORY_EXT_NAME);
        ext_names.push(queue_family_foreign::NAME);
    }
    if selected.external_semaphore_fd_supported {
        ext_names.push(external_semaphore_fd::NAME);
    }
    if selected.incremental_present_supported {
        ext_names.push(incremental_present::NAME);
    }
    if selected.pipeline_cache_control_via_ext {
        ext_names.push(VK_EXT_PIPELINE_CREATION_CACHE_CONTROL_NAME);
    }
    if selected.driver_properties_via_ext {
        ext_names.push(VK_KHR_DRIVER_PROPERTIES_NAME);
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
                    wsi.khr().destroy_surface(surface, None);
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
        .flags(
            vk::CommandPoolCreateFlags::TRANSIENT
                | vk::CommandPoolCreateFlags::RESET_COMMAND_BUFFER,
        );
    // SAFETY: `pool_ci` targets our created queue family on `device`.
    let transfer_pool =
        unsafe { device.create_command_pool(&pool_ci, None) }.unwrap_or(vk::CommandPool::null());

    let core = Arc::new(VulkanCore {
        _entry: entry,
        instance,
        physical_device: selected.physical_device,
        device,
        wsi,
        swapchain_loader,
        queue,
        queue_family_index: selected.queue_family_index,
        queue_gate: Mutex::new(()),
        transfer_pool,
        transfer_ring: Mutex::new(Vec::new()),
        skia_submit_epoch: AtomicU64::new(0),
        max_image_dim: selected.max_image_dim,
        external_buffer_supported: selected.external_buffer_supported
            && transfer_pool != vk::CommandPool::null(),
        ycbcr_supported: selected.ycbcr_supported && transfer_pool != vk::CommandPool::null(),
        external_semaphore_fd_supported: selected.external_semaphore_fd_supported,
        incremental_present_supported: selected.incremental_present_supported,
        #[cfg(target_env = "ohos")]
        ohos_ycbcr_blitter: Mutex::new(external_memory::OhosYcbcrBlitter::default()),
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
        vk_dispatchable_ptr(core.instance.handle().as_raw()),
        vk_dispatchable_ptr(core.physical_device.as_raw()),
        vk_dispatchable_ptr(core.device.handle().as_raw()),
        (
            vk_dispatchable_ptr(core.queue.as_raw()),
            core.queue_family_index as usize,
        ),
        &get_proc,
        Some(max_api_ver),
    )
    .with_extensions(wsi::REQUIRED_INSTANCE_EXT_STRS, &ext_strs);
    if has_feature_chain {
        // SAFETY: `features2` layout matches `VkPhysicalDeviceFeatures2` and outlives `.build()`.
        let skia_features: &gpu::vk::PhysicalDeviceFeatures2 =
            unsafe { &*std::ptr::from_ref(&features2).cast() };
        builder = builder.with_device_features(skia_features);
    }
    // SAFETY: `core` keeps instance, physical_device, device, and queue live, and `features2` is on stack.
    let backend_ctx = unsafe { builder.build() };

    let engine = match target_arch {
        ActiveSkiaArchitecture::Graphite => match try_init_graphite_vulkan(&backend_ctx) {
            Some(graphite_state) => Some(VulkanEngine::Graphite(graphite_state)),
            None if requested == SkiaArchitecture::Auto => {
                tracing::warn!(
                    target: "impasto::gpu",
                    "Skia Graphite Vulkan init failed; falling back to Ganesh Vulkan"
                );
                init_ganesh_vulkan(&backend_ctx, &selected, api_version, cache_dir)
                    .map(VulkanEngine::Ganesh)
            }
            None => None,
        },
        ActiveSkiaArchitecture::Ganesh => {
            init_ganesh_vulkan(&backend_ctx, &selected, api_version, cache_dir)
                .map(VulkanEngine::Ganesh)
        }
    };
    drop(backend_ctx);
    let Some(engine) = engine else {
        if let Some(surface) = pending_surface {
            // SAFETY: `surface` is destroyed before `core` drops `instance`.
            unsafe { core.wsi.khr().destroy_surface(surface, None) };
        }
        return Err(Status::NoDevice(RasterBackend::Vulkan));
    };

    let active_arch = match &engine {
        VulkanEngine::Graphite(_) => ActiveSkiaArchitecture::Graphite,
        VulkanEngine::Ganesh(_) => ActiveSkiaArchitecture::Ganesh,
    };
    tracing::info!(
        target: "impasto::gpu",
        architecture = active_arch.as_str(),
        graphite_capable,
        api_major = vk::api_version_major(api_version),
        api_minor = vk::api_version_minor(api_version),
        external_buffer = core.external_buffer_supported,
        ycbcr = core.ycbcr_supported,
        incremental_present = core.incremental_present_supported,
        pipeline_cache_control = selected.pipeline_cache_control_supported,
        surfaceless = !surface_verified,
        "initialized Vulkan 1.1+ backend"
    );
    #[cfg(target_env = "ohos")]
    external_memory::probe_ohos_native_buffer_formats(&core);
    Ok(VulkanContext {
        engine,
        transfer_reaper: external_memory::TransferReaper::new(),
        core,
        pending_external_wait_sems: Vec::new(),
        lost: false,
        surface_verified,
    })
}
