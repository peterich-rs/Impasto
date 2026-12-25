//! Android `AHardwareBuffer` import into Vulkan external images and Skia `GpuImage`.

use std::any::Any;
use std::ffi::c_void;
use std::ptr::NonNull;
use std::sync::Arc;

use ash::android::external_memory_android_hardware_buffer as ahb;
use ash::vk::{self, Handle};
use skia_safe::gpu::{self, SurfaceOrigin, ganesh};
use skia_safe::{AlphaType, ColorSpace, ColorType};

use super::{VulkanCore, to_skia_format, vk_nondispatchable_handle};
use crate::{GpuImage, PixelSize, Rasterizer, Status};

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
