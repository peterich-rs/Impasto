//! Android Vulkan 1.1+ backend via Skia Ganesh Vulkan and AHardwareBuffer external import.

mod ahb;
mod swapchain;

use std::ffi::{CStr, c_void};
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use ash::android::external_memory_android_hardware_buffer as ahb_ext;
use ash::ext::queue_family_foreign;
use ash::khr::{
    android_surface, external_semaphore_fd, surface as khr_surface, swapchain as khr_swapchain,
};
use ash::vk::{self, Handle};
use skia_safe::gpu::{self, DirectContext, SurfaceOrigin, ganesh};
use skia_safe::{AlphaType, BlendMode, ColorSpace, ColorType, ImageInfo, Paint, Rect, Surface};

pub(crate) use self::swapchain::VulkanWindowSurface;
use self::swapchain::{
    PostSubmitCompletion, PostSubmitOutcome, VulkanBackingSurface, classify_post_submit_present,
};
use crate::raster::pipeline_cache::{
    MAX_VK_PIPELINE_CACHE_BYTES, PersistentCacheHandle, PipelineCacheStats,
};
use crate::raster::present::{
    BackingPresentMode, CompletionPlan, PresentOutcome, RetainedBackingState,
};
use crate::raster::{DamageRect, PixelSize, RasterBackend, Rasterizer, RenderSurface, Status};

const VK_EXT_PIPELINE_CREATION_CACHE_CONTROL_NAME: &CStr =
    c"VK_EXT_pipeline_creation_cache_control";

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

pub(super) struct VulkanCore {
    _entry: ash::Entry,
    pub(super) instance: ash::Instance,
    pub(super) physical_device: vk::PhysicalDevice,
    pub(super) device: ash::Device,
    pub(super) surface_loader: khr_surface::Instance,
    pub(super) android_surface_loader: android_surface::Instance,
    pub(super) swapchain_loader: khr_swapchain::Device,
    pub(super) queue: vk::Queue,
    pub(super) queue_family_index: u32,
    pub(super) queue_gate: Mutex<()>,
    pub(super) transfer_pool: vk::CommandPool,
    transfer_ring: Mutex<Vec<ahb::TransferSlot>>,
    pub(super) skia_submit_epoch: AtomicU64,
    max_image_dim: u32,
    ahb_supported: bool,
    pub(super) ycbcr_supported: bool,
    pub(super) external_semaphore_fd_supported: bool,
}

impl VulkanCore {
    pub(super) fn mark_ahb_semaphores_queued_in_skia(&self, sems: &[vk::Semaphore]) {
        if sems.is_empty() {
            return;
        }
        let mut ring = self
            .transfer_ring
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        for slot in ring.iter_mut() {
            if sems.contains(&slot.ready_sem) {
                slot.sem_state = ahb::ReadySemState::QueuedInSkiaSurface;
            }
        }
    }

    pub(super) fn mark_ahb_semaphores_submitted(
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
                slot.sem_state = ahb::ReadySemState::SubmittedInSkia { submitted_epoch };
            }
        }
    }

    pub(super) fn mark_ahb_semaphores_unaccepted(&self, sems: &[vk::Semaphore]) {
        if sems.is_empty() {
            return;
        }
        let mut ring = self
            .transfer_ring
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        for slot in ring.iter_mut() {
            if sems.contains(&slot.ready_sem) {
                slot.sem_state = ahb::ReadySemState::NeedsReplace;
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
            let slots: Vec<ahb::TransferSlot> = self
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
            self.device.destroy_device(None);
            self.instance.destroy_instance(None);
        }
    }
}

/// Shared Skia Ganesh Vulkan 1.1+ context for Android.
pub(crate) struct VulkanContext {
    // Drop `direct_context` and `transfer_reaper` before `_pipeline_cache` and `core` so Skia
    // and any deferred AHB transfer waits finish while `vk::Device` is still alive.
    pub(crate) direct_context: DirectContext,
    transfer_reaper: ahb::TransferReaper,
    _pipeline_cache: Option<PersistentCacheHandle>,
    pub(super) core: Arc<VulkanCore>,
    pub(super) pending_ahb_wait_sems: Vec<vk::Semaphore>,
    pub(super) lost: bool,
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

    pub(super) fn map_vk_error(&mut self, err: vk::Result) -> Status {
        let status = swapchain::vk_result_to_status(err);
        if status == Status::DeviceLost {
            self.lost = true;
        }
        status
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
        let unwaited = std::mem::take(&mut self.pending_ahb_wait_sems);
        self.core.mark_ahb_semaphores_unaccepted(&unwaited);
        self.core.skia_submit_epoch.fetch_add(2, Ordering::Release);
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
        if skia_ok && vk_ok {
            let unwaited = std::mem::take(&mut self.pending_ahb_wait_sems);
            self.core.mark_ahb_semaphores_unaccepted(&unwaited);
            self.core.skia_submit_epoch.fetch_add(2, Ordering::Release);
        }
        skia_ok && vk_ok
    }

    pub(super) fn ensure_transfer_reaper_started(&mut self) {
        self.transfer_reaper
            .ensure_started_and_send(Box::new(|| {}));
    }

    fn queue_ahb_wait_semaphores(
        &mut self,
        surface: &mut Surface,
    ) -> Result<Vec<vk::Semaphore>, Status> {
        if self.pending_ahb_wait_sems.is_empty() {
            return Ok(Vec::new());
        }
        let sems = std::mem::take(&mut self.pending_ahb_wait_sems);
        #[expect(
            unsafe_code,
            reason = "waiting on pooled AHB transfer ready semaphores on GPU prior to Skia sampling"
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
            self.core.mark_ahb_semaphores_unaccepted(&sems);
            return Err(Status::PresentFailed);
        }
        self.core.mark_ahb_semaphores_queued_in_skia(&sems);
        Ok(sems)
    }

    pub(crate) fn is_lost(&mut self) -> bool {
        self.lost || self.direct_context.abandoned()
    }

    pub(super) fn ahb_supported(&mut self) -> bool {
        self.core.ahb_supported && !self.is_lost()
    }

    pub(crate) fn hardware_buffer_capabilities(
        &mut self,
        generation: u64,
    ) -> embedder::plugin::HardwareBufferCapabilities {
        let alive = !self.is_lost();
        embedder::plugin::HardwareBufferCapabilities {
            generation,
            rgba8: alive && self.core.ahb_supported,
            yuv: alive && self.core.ycbcr_supported,
            native_fence: alive
                && self.core.ahb_supported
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

pub(super) struct SelectedDevice {
    physical_device: vk::PhysicalDevice,
    queue_family_index: u32,
    max_image_dim: u32,
    ahb_supported: bool,
    ycbcr_supported: bool,
    external_semaphore_fd_supported: bool,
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
pub(super) unsafe fn select_physical_device(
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
        let ahb_supported = has_ext(ahb_ext::NAME) && has_ext(queue_family_foreign::NAME);
        let external_semaphore_fd_supported = has_ext(external_semaphore_fd::NAME);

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
            external_semaphore_fd_supported,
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

#[expect(
    unsafe_code,
    reason = "creating Android Vulkan 1.1+ instance and surface extension loaders"
)]
pub(super) unsafe fn create_android_instance(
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
pub(super) unsafe fn build_vulkan_context(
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
        ext_names.push(ahb_ext::NAME);
        ext_names.push(queue_family_foreign::NAME);
    }
    if selected.external_semaphore_fd_supported {
        ext_names.push(external_semaphore_fd::NAME);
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
        surface_loader,
        android_surface_loader,
        swapchain_loader,
        queue,
        queue_family_index: selected.queue_family_index,
        queue_gate: Mutex::new(()),
        transfer_pool,
        transfer_ring: Mutex::new(Vec::new()),
        skia_submit_epoch: AtomicU64::new(0),
        max_image_dim: selected.max_image_dim,
        ahb_supported: selected.ahb_supported && transfer_pool != vk::CommandPool::null(),
        ycbcr_supported: selected.ycbcr_supported && transfer_pool != vk::CommandPool::null(),
        external_semaphore_fd_supported: selected.external_semaphore_fd_supported,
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
    crate::raster::configure_context_options(&mut options);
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
    crate::raster::configure_direct_context(&mut direct_context);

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
        transfer_reaper: ahb::TransferReaper::new(),
        _pipeline_cache: pipeline_cache,
        core,
        pending_ahb_wait_sems: Vec::new(),
        lost: false,
        surface_verified,
    })
}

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

fn create_backing_surface(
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

impl Rasterizer {
    pub(crate) fn present_android_vulkan(
        &mut self,
        surface: &mut RenderSurface,
        pixels: PixelSize,
    ) -> Result<(), Status> {
        let generation = self.prepare_window_present(surface, pixels)?;

        let present_total_start = Instant::now();
        let has_frame = self.frame.is_some();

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
                if vk_surface.backing_matches(pixels, generation)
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

        let (acquired, acquire_elapsed) = {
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
            (acquired, acquire_start.elapsed())
        };
        self.stats.acquire = acquire_elapsed;

        let render_pixels = PixelSize::new(acquired.extent.width, acquired.extent.height);
        let (mut skia_surface, mut backing, recreated, queued_ahb_sems) = {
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
            let Some(mut skia_surface) = gpu::surfaces::wrap_backend_render_target(
                &mut vk_ctx.direct_context,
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

            let (mut backing, recreated) = if has_frame {
                match existing_backing {
                    Some(b)
                        if b.pixels == render_pixels
                            && b.color_type == acquired.color_type
                            && b.device_generation == generation =>
                    {
                        (Some(b), false)
                    }
                    _ => {
                        vk_surface.blit_history.reset();
                        let created = create_backing_surface(
                            &mut vk_ctx.direct_context,
                            render_pixels,
                            acquired.color_type,
                        )
                        .map(|surface| VulkanBackingSurface {
                            surface,
                            pixels: render_pixels,
                            color_type: acquired.color_type,
                            device_generation: generation,
                            state: RetainedBackingState::default(),
                        });
                        (created, true)
                    }
                }
            } else {
                (None, true)
            };
            let wait_res = if let Some(b) = backing.as_mut() {
                vk_ctx.queue_ahb_wait_semaphores(&mut b.surface)
            } else {
                vk_ctx.queue_ahb_wait_semaphores(&mut skia_surface)
            };
            let queued_ahb_sems = match wait_res {
                Ok(sems) => sems,
                Err(err) => {
                    drop(skia_surface);
                    vk_surface.set_backing(backing);
                    vk_surface.abandon_acquired_image();
                    return Err(err);
                }
            };
            (skia_surface, backing, recreated, queued_ahb_sems)
        };

        let (out, resolved_damage, encode_elapsed) = if let Some(b) = backing.as_mut()
            && let Some(plan) = self.resolve_retained_damage(b.state, recreated, render_pixels)
        {
            let (out, encode_elapsed) = if plan.damage == DamageRect::Empty {
                let encode_start = Instant::now();
                let out = self.retained_skip_output(render_pixels, BackingPresentMode::Retained);
                (out, encode_start.elapsed())
            } else {
                self.encode_retained_surface(
                    &mut b.surface,
                    render_pixels,
                    plan,
                    BackingPresentMode::Retained,
                )
            };
            (out, plan.damage, encode_elapsed)
        } else {
            backing = None;
            let (out, encode_elapsed) =
                self.encode_direct_surface(&mut skia_surface, render_pixels);
            (out, DamageRect::Full, encode_elapsed)
        };

        enum PostSubmitStep {
            FenceSubmitFailed(Status),
            Presented {
                outcome: PostSubmitOutcome<(Arc<VulkanCore>, vk::Fence)>,
                flush_elapsed: Duration,
                queue_submit_elapsed: Duration,
                submit_done: Instant,
            },
        }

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
            if let Some(b) = backing.as_mut() {
                vk_surface
                    .blit_history
                    .record_backing_write(resolved_damage);
                let blit_region = if acquired.current_layout == vk::ImageLayout::PRESENT_SRC_KHR {
                    vk_surface
                        .blit_history
                        .plan_blit(acquired.img_idx, render_pixels)
                } else {
                    None
                };
                let snapshot = b.surface.image_snapshot();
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
                        &snapshot,
                        Some((&rect, skia_safe::canvas::SrcRectConstraint::Strict)),
                        rect,
                        &paint,
                    );
                } else {
                    skia_surface
                        .canvas()
                        .draw_image(&snapshot, (0.0, 0.0), Some(&paint));
                }
                drop(snapshot);
            }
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
            if vk_ctx
                .direct_context
                .flush_surface_with_texture_state(
                    &mut skia_surface,
                    &flush_info,
                    Some(&present_state),
                )
                .is_err()
            {
                vk_ctx.core.mark_ahb_semaphores_unaccepted(&queued_ahb_sems);
                vk_ctx.lost = true;
                return Err(Status::PresentFailed);
            }
            let submit_start = Instant::now();
            if !vk_ctx.direct_context.submit(gpu::SubmitInfo::default()) {
                vk_ctx.core.mark_ahb_semaphores_unaccepted(&queued_ahb_sems);
                vk_ctx.lost = true;
                return Err(Status::DeviceLost);
            }
            let submitted_epoch = vk_ctx.core.skia_submit_epoch.fetch_add(1, Ordering::AcqRel) + 1;
            vk_ctx
                .core
                .mark_ahb_semaphores_submitted(&queued_ahb_sems, submitted_epoch);
            drop(skia_surface);
            let flush_elapsed = submit_start.duration_since(flush_start);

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
                PostSubmitStep::FenceSubmitFailed(status)
            } else {
                let submit_done = Instant::now();
                let queue_submit_elapsed = submit_done.duration_since(submit_start);
                if let Some(layout) = vk_surface.layouts.get_mut(acquired.img_idx as usize) {
                    *layout = vk::ImageLayout::PRESENT_SRC_KHR;
                }
                let wait_sems = [acquired.render_finished];
                let swapchains = [vk_surface.swapchain];
                let indices = [acquired.img_idx];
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
                let outcome = classify_post_submit_present(
                    present_res,
                    vk_surface.frame_slot,
                    device.needs_async_frame_completion(),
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
        };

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

        if let Some(mut b) = backing {
            self.mark_backing_valid(&mut b.state);
            if let Some(crate::raster::surface::SurfaceBackend::Vulkan(vk_surface)) =
                &mut surface.backend
            {
                vk_surface.blit_history.mark_presented(acquired.img_idx);
                vk_surface.set_backing(Some(b));
            }
        }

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
}
