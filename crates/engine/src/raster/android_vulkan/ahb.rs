//! Android `AHardwareBuffer` import into Vulkan external images and Skia `GpuImage`.

use std::any::Any;
use std::ffi::c_void;
use std::os::fd::{FromRawFd, IntoRawFd, OwnedFd};
use std::ptr::NonNull;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::thread::{self, JoinHandle};

use ash::android::external_memory_android_hardware_buffer as ahb;
use ash::khr::external_semaphore_fd;
use ash::vk::{self, Handle};
use skia_safe::gpu::{self, SurfaceOrigin, ganesh};
use skia_safe::{AlphaType, ColorSpace, ColorType};

use super::{VulkanCore, to_skia_format, vk_nondispatchable_handle};
use crate::raster::{GpuImage, PixelSize, Rasterizer, Status};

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

/// Reference-counted transfer fence token shared between a [`TransferSlot`] and the
/// imported [`VulkanAhbLease`] so the slot never resets or destroys its `VkFence`
/// while an early-dropped lease is still waiting for the transfer command to finish.
pub(super) struct SharedTransferFence {
    raw: vk::Fence,
    signaled: AtomicBool,
}

impl SharedTransferFence {
    fn new(raw: vk::Fence, initially_signaled: bool) -> Self {
        Self {
            raw,
            signaled: AtomicBool::new(initially_signaled),
        }
    }

    #[expect(
        unsafe_code,
        reason = "polling live Vulkan transfer fence status without blocking"
    )]
    fn is_signaled(&self, device: &ash::Device) -> bool {
        if self.signaled.load(Ordering::Acquire) {
            return true;
        }
        // SAFETY: `self.raw` belongs to `device` and is never reset/destroyed while any
        // `SharedTransferFence` Arc exists outside `TransferSlot`.
        let done = unsafe { device.get_fence_status(self.raw) }.unwrap_or(false);
        if done {
            self.signaled.store(true, Ordering::Release);
        }
        done
    }

    #[expect(
        unsafe_code,
        reason = "waiting for live in-flight Vulkan AHB transfer fence before freeing resources"
    )]
    fn wait(&self, device: &ash::Device) {
        if self.is_signaled(device) {
            return;
        }
        // SAFETY: `self.raw` belongs to `device` and `Arc::strong_count >= 2` prevents
        // `acquire_transfer_slot` from resetting `self.raw` concurrently.
        let _ = unsafe { device.wait_for_fences(&[self.raw], true, u64::MAX) };
        self.signaled.store(true, Ordering::Release);
    }
}

type ReaperTask = Box<dyn FnOnce() + Send>;
type ReaperSender = Arc<Mutex<Option<mpsc::Sender<ReaperTask>>>>;

/// Lazy background worker owned by [`super::VulkanContext`] that waits for in-flight AHB
/// transfer fences before destroying `VkImage`/`VkDeviceMemory` and releasing producer leases
/// when an imported image fails Skia adoption or drops prior to its first frame submission.
pub(super) struct TransferReaper {
    tx: ReaperSender,
    thread: Option<JoinHandle<()>>,
}

#[derive(Clone)]
pub(super) struct TransferReaperHandle {
    tx: ReaperSender,
}

impl TransferReaper {
    pub(super) fn new() -> Self {
        Self {
            tx: Arc::new(Mutex::new(None)),
            thread: None,
        }
    }

    pub(super) fn handle(&self) -> TransferReaperHandle {
        TransferReaperHandle {
            tx: Arc::clone(&self.tx),
        }
    }

    pub(super) fn ensure_started_and_send(&mut self, task: ReaperTask) {
        let mut guard = self
            .tx
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if guard.is_none() {
            let (tx, rx) = mpsc::channel::<ReaperTask>();
            match thread::Builder::new()
                .name("impasto-vk-ahb-retire".into())
                .spawn(move || {
                    while let Ok(work) = rx.recv() {
                        work();
                    }
                }) {
                Ok(join) => {
                    *guard = Some(tx);
                    self.thread = Some(join);
                }
                Err(_) => {
                    drop(guard);
                    task();
                    return;
                }
            }
        }
        if let Some(tx) = guard.as_ref()
            && let Err(mpsc::SendError(work)) = tx.send(task)
        {
            drop(guard);
            work();
        }
    }

    pub(super) fn shutdown(&mut self) {
        {
            let mut guard = self
                .tx
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            *guard = None;
        }
        if let Some(join) = self.thread.take() {
            let _ = join.join();
        }
    }
}

impl Drop for TransferReaper {
    fn drop(&mut self) {
        self.shutdown();
    }
}

impl TransferReaperHandle {
    fn defer_or_run_sync(&self, task: ReaperTask) {
        let guard = self
            .tx
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(tx) = guard.as_ref() {
            match tx.send(task) {
                Ok(()) => return,
                Err(mpsc::SendError(work)) => {
                    drop(guard);
                    work();
                    return;
                }
            }
        }
        drop(guard);
        task();
    }
}

#[expect(
    unsafe_code,
    reason = "destroying imported external Vulkan image and memory after GPU completion"
)]
unsafe fn destroy_imported_ahb_resources(
    core: &VulkanCore,
    image: vk::Image,
    memory: vk::DeviceMemory,
    release: Option<Box<dyn FnOnce() + Send + Sync>>,
) {
    // SAFETY: caller proved both any Skia frame retirement and `transfer_fence` completed.
    unsafe {
        if image != vk::Image::null() {
            core.device.destroy_image(image, None);
        }
        if memory != vk::DeviceMemory::null() {
            core.device.free_memory(memory, None);
        }
    }
    if let Some(release) = release {
        release();
    }
}

struct VulkanAhbLease {
    core: Arc<VulkanCore>,
    reaper: TransferReaperHandle,
    transfer_fence: Arc<SharedTransferFence>,
    image: vk::Image,
    memory: vk::DeviceMemory,
    release: Option<Box<dyn FnOnce() + Send + Sync>>,
}

impl Drop for VulkanAhbLease {
    fn drop(&mut self) {
        let image = std::mem::replace(&mut self.image, vk::Image::null());
        let memory = std::mem::replace(&mut self.memory, vk::DeviceMemory::null());
        let release = self.release.take();

        if self.transfer_fence.is_signaled(&self.core.device) {
            #[expect(
                unsafe_code,
                reason = "transfer fence and any sampling frames have completed on GPU"
            )]
            // SAFETY: `self.core` keeps `vk::Device` alive, frame retirement completed,
            // and `self.transfer_fence` is signaled.
            unsafe {
                destroy_imported_ahb_resources(&self.core, image, memory, release);
            }
            return;
        }

        // Transfer command is still in flight (e.g. `borrow_texture_from` failed or the
        // imported `GpuImage` dropped before any Skia frame waited on `ready_sem`).
        // Retain `core`, `transfer_fence`, `image`, `memory`, and producer `release`
        // until `transfer_fence` signals on the background reaper (or synchronously if
        // the reaper has shut down).
        let core = Arc::clone(&self.core);
        let fence = Arc::clone(&self.transfer_fence);
        self.reaper.defer_or_run_sync(Box::new(move || {
            fence.wait(&core.device);
            #[expect(
                unsafe_code,
                reason = "transfer fence wait completed on reaper before freeing Vulkan AHB resources"
            )]
            // SAFETY: `fence.wait` completed the transfer command buffer and Skia never
            // still references `image`/`memory` after `VulkanAhbLease` drops.
            unsafe {
                destroy_imported_ahb_resources(&core, image, memory, release);
            }
        }));
    }
}

/// Lifecycle state of a [`TransferSlot`]'s binary `ready_sem`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ReadySemState {
    /// Fresh or already consumed/replaced; reusable once `fence` is signaled.
    Idle,
    /// Signaled by `transfer_ahb_to_graphics_async` and awaiting `Surface::wait`.
    PendingSkiaWait,
    /// Accepted by `Surface::wait` on the active frame, awaiting `direct_context.submit`.
    QueuedInSkiaSurface,
    /// Submitted to `VkQueue` by Skia at `submitted_epoch`; reusable once at least
    /// 2 subsequent Skia submissions have occurred (matching `MAX_FRAMES_IN_FLIGHT`).
    SubmittedInSkia { submitted_epoch: u64 },
    /// `Surface::wait` failed or pending waits were discarded; `ready_sem` remains
    /// signaled and must be destroyed and recreated after `fence` signals before reuse.
    NeedsReplace,
}

impl ReadySemState {
    pub(super) fn is_reusable_at_epoch(self, current_epoch: u64) -> bool {
        match self {
            Self::Idle | Self::NeedsReplace => true,
            Self::SubmittedInSkia { submitted_epoch } => {
                current_epoch.saturating_sub(submitted_epoch) >= 2
            }
            Self::PendingSkiaWait | Self::QueuedInSkiaSurface => false,
        }
    }
}

/// Pooled command buffer, fence, and semaphores for non-blocking AHB ownership transfers.
pub(super) struct TransferSlot {
    cmd: vk::CommandBuffer,
    fence: Arc<SharedTransferFence>,
    acquire_sem: vk::Semaphore,
    pub(super) ready_sem: vk::Semaphore,
    pub(super) sem_state: ReadySemState,
}

impl TransferSlot {
    #[expect(
        unsafe_code,
        reason = "destroying pooled Vulkan transfer fence and semaphores on device teardown"
    )]
    pub(super) unsafe fn destroy(self, device: &ash::Device) {
        // SAFETY: caller drained the Vulkan device idle before destroying transfer pool objects.
        // Command buffers are freed automatically when `transfer_pool` is destroyed.
        unsafe {
            if self.fence.raw != vk::Fence::null() {
                device.destroy_fence(self.fence.raw, None);
            }
            if self.acquire_sem != vk::Semaphore::null() {
                device.destroy_semaphore(self.acquire_sem, None);
            }
            if self.ready_sem != vk::Semaphore::null() {
                device.destroy_semaphore(self.ready_sem, None);
            }
        }
    }
}

#[expect(
    unsafe_code,
    reason = "acquiring or allocating a reusable Vulkan AHB transfer slot without blocking the CPU"
)]
unsafe fn acquire_transfer_slot(core: &VulkanCore) -> Result<TransferSlot, vk::Result> {
    let device = &core.device;
    let current_epoch = core.skia_submit_epoch.load(Ordering::Acquire);
    {
        let mut ring = core
            .transfer_ring
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        for idx in 0..ring.len() {
            if !ring[idx].sem_state.is_reusable_at_epoch(current_epoch)
                || Arc::strong_count(&ring[idx].fence) != 1
                || !ring[idx].fence.is_signaled(device)
            {
                continue;
            }

            let mut reused = ring.swap_remove(idx);
            if reused.sem_state == ReadySemState::NeedsReplace {
                let sem_ci = vk::SemaphoreCreateInfo::default();
                // SAFETY: `device` is live; allocate replacement before destroying old semaphore
                // so OOM leaves `reused` valid in `ring`.
                let fresh_sem = match unsafe { device.create_semaphore(&sem_ci, None) } {
                    Ok(sem) => sem,
                    Err(err) => {
                        ring.push(reused);
                        return Err(err);
                    }
                };
                // SAFETY: `reused.fence` is signaled and Skia never accepted `reused.ready_sem`,
                // so all submitted batches referencing `reused.ready_sem` have completed.
                unsafe {
                    if reused.ready_sem != vk::Semaphore::null() {
                        device.destroy_semaphore(reused.ready_sem, None);
                    }
                }
                reused.ready_sem = fresh_sem;
            }
            reused.sem_state = ReadySemState::Idle;
            // SAFETY: fence is signaled so `reused.cmd` is idle and pool has RESET_COMMAND_BUFFER.
            if let Err(err) = unsafe {
                device.reset_command_buffer(reused.cmd, vk::CommandBufferResetFlags::empty())
            } {
                ring.push(reused);
                return Err(err);
            }
            return Ok(reused);
        }
    }

    let alloc_ci = vk::CommandBufferAllocateInfo::default()
        .command_pool(core.transfer_pool)
        .level(vk::CommandBufferLevel::PRIMARY)
        .command_buffer_count(1);
    // SAFETY: caller holds `core.queue_gate` serializing access to `core.transfer_pool`.
    let cmd = unsafe { device.allocate_command_buffers(&alloc_ci) }?[0];
    // Start signaled so any early error before `queue_submit` leaves the slot reusable.
    let fence_ci = vk::FenceCreateInfo::default().flags(vk::FenceCreateFlags::SIGNALED);
    // SAFETY: `device` is live.
    let fence = match unsafe { device.create_fence(&fence_ci, None) } {
        Ok(f) => f,
        Err(err) => {
            // SAFETY: free newly allocated command buffer on error.
            unsafe { device.free_command_buffers(core.transfer_pool, &[cmd]) };
            return Err(err);
        }
    };
    let sem_ci = vk::SemaphoreCreateInfo::default();
    // SAFETY: `device` is live.
    let acquire_sem = match unsafe { device.create_semaphore(&sem_ci, None) } {
        Ok(s) => s,
        Err(err) => {
            // SAFETY: clean up fence and command buffer on error.
            unsafe {
                device.destroy_fence(fence, None);
                device.free_command_buffers(core.transfer_pool, &[cmd]);
            }
            return Err(err);
        }
    };
    // SAFETY: `device` is live.
    let ready_sem = match unsafe { device.create_semaphore(&sem_ci, None) } {
        Ok(s) => s,
        Err(err) => {
            // SAFETY: clean up semaphore, fence, and command buffer on error.
            unsafe {
                device.destroy_semaphore(acquire_sem, None);
                device.destroy_fence(fence, None);
                device.free_command_buffers(core.transfer_pool, &[cmd]);
            }
            return Err(err);
        }
    };
    Ok(TransferSlot {
        cmd,
        fence: Arc::new(SharedTransferFence::new(fence, true)),
        acquire_sem,
        ready_sem,
        sem_state: ReadySemState::Idle,
    })
}

#[expect(
    unsafe_code,
    reason = "executing non-blocking Vulkan ownership transfer barrier with GPU semaphore handoff"
)]
unsafe fn transfer_ahb_to_graphics_async(
    core: &VulkanCore,
    image: vk::Image,
    acquire_fence: Option<OwnedFd>,
) -> Result<(vk::Semaphore, Arc<SharedTransferFence>), vk::Result> {
    let device = &core.device;
    // SAFETY: `core.queue_gate` serializes pool allocations and queue submissions.
    let _guard = core
        .queue_gate
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    // SAFETY: `core.queue_gate` is held.
    let mut slot = unsafe { acquire_transfer_slot(core) }?;

    let return_slot = |slot: TransferSlot| {
        let mut ring = core
            .transfer_ring
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        ring.push(slot);
    };

    let has_acquire_sem = if let Some(fd) = acquire_fence {
        let ext_sem = external_semaphore_fd::Device::new(&core.instance, device);
        let raw_fd = fd.into_raw_fd();
        let import_info = vk::ImportSemaphoreFdInfoKHR::default()
            .semaphore(slot.acquire_sem)
            .handle_type(vk::ExternalSemaphoreHandleTypeFlags::SYNC_FD)
            .flags(vk::SemaphoreImportFlags::TEMPORARY)
            .fd(raw_fd);
        // SAFETY: `raw_fd` is a valid Android sync fd; Vulkan takes ownership on success.
        if let Err(err) = unsafe { ext_sem.import_semaphore_fd(&import_info) } {
            // SAFETY: import failed so caller retains ownership of `raw_fd`; close it cleanly.
            unsafe { drop(OwnedFd::from_raw_fd(raw_fd)) };
            return_slot(slot);
            return Err(err);
        }
        true
    } else {
        false
    };

    let begin =
        vk::CommandBufferBeginInfo::default().flags(vk::CommandBufferUsageFlags::ONE_TIME_SUBMIT);
    // SAFETY: `slot.cmd` is idle and reset.
    if let Err(err) = unsafe { device.begin_command_buffer(slot.cmd, &begin) } {
        return_slot(slot);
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
    // SAFETY: `slot.cmd` is recording and `image` is a valid bound external image.
    let end_res = unsafe {
        device.cmd_pipeline_barrier(
            slot.cmd,
            vk::PipelineStageFlags::TOP_OF_PIPE,
            vk::PipelineStageFlags::FRAGMENT_SHADER,
            vk::DependencyFlags::empty(),
            &[],
            &[],
            &[barrier],
        );
        device.end_command_buffer(slot.cmd)
    };
    if let Err(err) = end_res {
        return_slot(slot);
        return Err(err);
    }

    // SAFETY: `slot.fence` is currently signaled and uniquely owned (`strong_count == 1`);
    // reset immediately prior to `queue_submit`.
    if let Err(err) = unsafe { device.reset_fences(&[slot.fence.raw]) } {
        return_slot(slot);
        return Err(err);
    }
    slot.fence.signaled.store(false, Ordering::Release);

    let cmd_bufs = [slot.cmd];
    let signal_sems = [slot.ready_sem];
    let wait_sems = [slot.acquire_sem];
    let wait_stages = [vk::PipelineStageFlags::TOP_OF_PIPE];
    let mut submit_info = vk::SubmitInfo::default()
        .command_buffers(&cmd_bufs)
        .signal_semaphores(&signal_sems);
    if has_acquire_sem {
        submit_info = submit_info
            .wait_semaphores(&wait_sems)
            .wait_dst_stage_mask(&wait_stages);
    }
    let submits = [submit_info];
    // SAFETY: `core.queue_gate` is held and `slot.cmd`/`slot.fence`/semaphores are valid.
    let res = unsafe { device.queue_submit(core.queue, &submits, slot.fence.raw) };
    let ready_sem = slot.ready_sem;
    if res.is_ok() {
        let transfer_fence = Arc::clone(&slot.fence);
        slot.sem_state = ReadySemState::PendingSkiaWait;
        return_slot(slot);
        Ok((ready_sem, transfer_fence))
    } else {
        // Fence was reset before failed submit; destroy slot rather than leaving an unsignaled fence.
        // SAFETY: submit failed before queueing so slot objects are not in use on the GPU.
        unsafe {
            slot.destroy(device);
        }
        Err(res.err().unwrap_or(vk::Result::ERROR_UNKNOWN))
    }
}

impl Rasterizer {
    #[expect(
        unsafe_code,
        reason = "importing producer AHardwareBuffer via VK_ANDROID_external_memory_android_hardware_buffer"
    )]
    pub(crate) unsafe fn import_android_vulkan_texture(
        &self,
        buffer: NonNull<c_void>,
        acquire_fence: Option<OwnedFd>,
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
        let Some(crate::raster::GpuBackend::Vulkan(vk_ctx)) = gpu_ref.as_mut() else {
            return Ok(None);
        };
        if vk_ctx.is_lost() {
            return Err(Status::DeviceLost);
        }
        if !vk_ctx.ahb_supported() {
            return Ok(None);
        }
        if acquire_fence.is_some() && !vk_ctx.core.external_semaphore_fd_supported {
            return Ok(None);
        }
        vk_ctx.check_size(size)?;
        let width = i32::try_from(size.width).map_err(|_| Status::BadScene)?;
        let height = i32::try_from(size.height).map_err(|_| Status::BadScene)?;

        let core = Arc::clone(&vk_ctx.core);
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
        let transfer = match bound {
            // SAFETY: `vk_image` is bound and ready for non-blocking foreign-to-graphics transfer.
            Ok(()) => unsafe { transfer_ahb_to_graphics_async(&core, vk_image, acquire_fence) },
            Err(err) => Err(err),
        };
        let Ok((ready_sem, transfer_fence)) = transfer else {
            // SAFETY: transfer command was never submitted; clean up image and memory immediately.
            unsafe {
                core.device.destroy_image(vk_image, None);
                core.device.free_memory(memory, None);
            }
            return Ok(None);
        };

        // Ensure the background reaper thread is started before constructing `VulkanAhbLease`,
        // then immediately transfer ownership of `vk_image`, `memory`, and `release` into the
        // lease so any early return (such as `borrow_texture_from` failing) or pre-frame drop
        // retains all three until `transfer_fence` signals on the GPU.
        vk_ctx.ensure_transfer_reaper_started();
        let lease: Arc<dyn Any + Send + Sync> = Arc::new(VulkanAhbLease {
            core: Arc::clone(&core),
            reaper: vk_ctx.transfer_reaper.handle(),
            transfer_fence,
            image: vk_image,
            memory,
            release: release_guard.0.take(),
        });

        // SAFETY: `memory` is kept alive by `VulkanAhbLease` until both Skia and `transfer_fence` complete.
        let skia_alloc = unsafe {
            gpu::vk::Alloc::from_device_memory(
                vk_nondispatchable_handle(memory.as_raw()),
                0,
                allocation_size,
                gpu::vk::AllocFlag::empty(),
            )
        };
        // SAFETY: `vk_image` and `skia_alloc` are live and remain owned by `VulkanAhbLease`.
        let mut vk_info = unsafe {
            gpu::vk::ImageInfo::new(
                vk_nondispatchable_handle(vk_image.as_raw()),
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
            // Skia did not adopt the texture: mark `ready_sem` for replacement once its transfer
            // fence completes, and let `lease` drop (deferring image/memory/AHB release until
            // `transfer_fence` signals).
            core.mark_ahb_semaphores_unaccepted(&[ready_sem]);
            return Ok(None);
        };

        // Queue GPU semaphore wait for Skia's next surface flush on `core.queue`.
        vk_ctx.pending_ahb_wait_sems.push(ready_sem);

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

#[cfg(test)]
mod tests {
    use std::sync::{Barrier, Condvar};

    use super::*;

    #[test]
    fn ready_sem_state_blocks_reuse_until_submitted_or_marked_for_replace() {
        assert!(ReadySemState::Idle.is_reusable_at_epoch(0));
        assert!(!ReadySemState::PendingSkiaWait.is_reusable_at_epoch(100));
        assert!(!ReadySemState::QueuedInSkiaSurface.is_reusable_at_epoch(100));
        assert!(!ReadySemState::SubmittedInSkia { submitted_epoch: 5 }.is_reusable_at_epoch(5));
        assert!(!ReadySemState::SubmittedInSkia { submitted_epoch: 5 }.is_reusable_at_epoch(6));
        assert!(ReadySemState::SubmittedInSkia { submitted_epoch: 5 }.is_reusable_at_epoch(7));
        assert!(ReadySemState::NeedsReplace.is_reusable_at_epoch(0));
    }

    #[test]
    fn transfer_reaper_defers_cleanup_until_in_flight_gate_releases() {
        let mut reaper = TransferReaper::new();
        reaper.ensure_started_and_send(Box::new(|| {}));
        let handle = reaper.handle();

        let gate = Arc::new((Mutex::new(false), Condvar::new()));
        let gate_worker = Arc::clone(&gate);
        let entered = Arc::new(Barrier::new(2));
        let entered_worker = Arc::clone(&entered);
        let cleaned = Arc::new(AtomicBool::new(false));
        let cleaned_worker = Arc::clone(&cleaned);

        handle.defer_or_run_sync(Box::new(move || {
            entered_worker.wait();
            let (lock, cvar) = &*gate_worker;
            let mut ready = lock
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            while !*ready {
                ready = cvar
                    .wait(ready)
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
            }
            cleaned_worker.store(true, Ordering::Release);
        }));

        entered.wait();
        assert!(
            !cleaned.load(Ordering::Acquire),
            "resources must remain retained while transfer fence gate is unsignaled"
        );
        {
            let (lock, cvar) = &*gate;
            *lock
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner) = true;
            cvar.notify_all();
        }
        reaper.shutdown();
        assert!(cleaned.load(Ordering::Acquire));
    }
}
