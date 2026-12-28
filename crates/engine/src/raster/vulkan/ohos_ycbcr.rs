//! Self-contained OHOS Vulkan `VkExternalFormatOHOS` YCbCr→RGBA8 conversion pass.

use std::any::Any;
use std::os::fd::{FromRawFd, IntoRawFd, OwnedFd};
use std::sync::Arc;
use std::sync::atomic::Ordering;

use ash::khr::external_semaphore_fd;
use ash::vk::{self, Handle as _};
use embedder::types::HardwareBufferHandle;
use skia_safe::gpu::{self, SurfaceOrigin, ganesh};
use skia_safe::{AlphaType, ColorSpace, ColorType};

use crate::raster::textures::GpuImage;
use crate::raster::{PixelSize, Status};

use super::super::{VulkanContext, vk_nondispatchable_handle};
use super::{
    ExternalBufferProps, ReadySemState, TransferSlot, VulkanAhbLease, acquire_transfer_slot,
    platform,
};

/// Self-contained OHOS Vulkan YCbCr→RGBA8 converter for drivers that report
/// `VK_FORMAT_UNDEFINED + externalFormat != 0` for NV12/NV21 `OH_NativeBuffer`s.
///
/// Prebuilt Skia Ganesh 0.159 only chains `VkExternalFormatANDROID` under
/// `SK_BUILD_FOR_ANDROID`, not `VkExternalFormatOHOS` (`sType = 1000452005`).
/// Running a single full-screen triangle pass into an RGBA8 `VkImage` via our
/// own `ash::Device` preserves zero application-side CPU copies while remaining
/// compatible with the vendored Skia archive.
#[derive(Default)]
pub(in crate::raster::vulkan) struct OhosYcbcrBlitter {
    vert_module: vk::ShaderModule,
    frag_module: vk::ShaderModule,
    render_pass: vk::RenderPass,
    pipelines: std::collections::HashMap<YcbcrPipelineKey, YcbcrPipelineEntry>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
struct YcbcrPipelineKey {
    external_format: u64,
    model: i32,
    range: i32,
    x_chroma: i32,
    y_chroma: i32,
    linear_chroma: bool,
    swizzle: [i32; 4],
}

#[derive(Clone, Copy)]
struct YcbcrPipelineEntry {
    conversion: vk::SamplerYcbcrConversion,
    sampler: vk::Sampler,
    set_layout: vk::DescriptorSetLayout,
    pipeline_layout: vk::PipelineLayout,
    pipeline: vk::Pipeline,
}

const YCBCR_BLIT_VERT_SPV: &[u32] = &[
    0x07230203, 0x00010300, 0x0008000b, 0x00000035, 0x00000000, 0x00020011, 0x00000001, 0x0006000b,
    0x00000001, 0x4c534c47, 0x6474732e, 0x3035342e, 0x00000000, 0x0003000e, 0x00000000, 0x00000001,
    0x0008000f, 0x00000000, 0x00000004, 0x6e69616d, 0x00000000, 0x0000000c, 0x00000018, 0x00000028,
    0x00030003, 0x00000002, 0x000001c2, 0x00040005, 0x00000004, 0x6e69616d, 0x00000000, 0x00030005,
    0x00000009, 0x00736f70, 0x00060005, 0x0000000c, 0x565f6c67, 0x65747265, 0x646e4978, 0x00007865,
    0x00040005, 0x00000018, 0x76755f76, 0x00000000, 0x00040005, 0x0000001a, 0x68737550, 0x00000000,
    0x00060006, 0x0000001a, 0x00000000, 0x735f7675, 0x656c6163, 0x00000000, 0x00030005, 0x0000001c,
    0x00006370, 0x00060005, 0x00000026, 0x505f6c67, 0x65567265, 0x78657472, 0x00000000, 0x00060006,
    0x00000026, 0x00000000, 0x505f6c67, 0x7469736f, 0x006e6f69, 0x00070006, 0x00000026, 0x00000001,
    0x505f6c67, 0x746e696f, 0x657a6953, 0x00000000, 0x00070006, 0x00000026, 0x00000002, 0x435f6c67,
    0x4470696c, 0x61747369, 0x0065636e, 0x00070006, 0x00000026, 0x00000003, 0x435f6c67, 0x446c6c75,
    0x61747369, 0x0065636e, 0x00030005, 0x00000028, 0x00000000, 0x00040047, 0x0000000c, 0x0000000b,
    0x0000002a, 0x00040047, 0x00000018, 0x0000001e, 0x00000000, 0x00030047, 0x0000001a, 0x00000002,
    0x00050048, 0x0000001a, 0x00000000, 0x00000023, 0x00000000, 0x00030047, 0x00000026, 0x00000002,
    0x00050048, 0x00000026, 0x00000000, 0x0000000b, 0x00000000, 0x00050048, 0x00000026, 0x00000001,
    0x0000000b, 0x00000001, 0x00050048, 0x00000026, 0x00000002, 0x0000000b, 0x00000003, 0x00050048,
    0x00000026, 0x00000003, 0x0000000b, 0x00000004, 0x00020013, 0x00000002, 0x00030021, 0x00000003,
    0x00000002, 0x00030016, 0x00000006, 0x00000020, 0x00040017, 0x00000007, 0x00000006, 0x00000002,
    0x00040020, 0x00000008, 0x00000007, 0x00000007, 0x00040015, 0x0000000a, 0x00000020, 0x00000001,
    0x00040020, 0x0000000b, 0x00000001, 0x0000000a, 0x0004003b, 0x0000000b, 0x0000000c, 0x00000001,
    0x0004002b, 0x0000000a, 0x0000000e, 0x00000001, 0x0004002b, 0x0000000a, 0x00000010, 0x00000002,
    0x00040020, 0x00000017, 0x00000003, 0x00000007, 0x0004003b, 0x00000017, 0x00000018, 0x00000003,
    0x0003001e, 0x0000001a, 0x00000007, 0x00040020, 0x0000001b, 0x00000009, 0x0000001a, 0x0004003b,
    0x0000001b, 0x0000001c, 0x00000009, 0x0004002b, 0x0000000a, 0x0000001d, 0x00000000, 0x00040020,
    0x0000001e, 0x00000009, 0x00000007, 0x00040017, 0x00000022, 0x00000006, 0x00000004, 0x00040015,
    0x00000023, 0x00000020, 0x00000000, 0x0004002b, 0x00000023, 0x00000024, 0x00000001, 0x0004001c,
    0x00000025, 0x00000006, 0x00000024, 0x0006001e, 0x00000026, 0x00000022, 0x00000006, 0x00000025,
    0x00000025, 0x00040020, 0x00000027, 0x00000003, 0x00000026, 0x0004003b, 0x00000027, 0x00000028,
    0x00000003, 0x0004002b, 0x00000006, 0x0000002a, 0x40000000, 0x0004002b, 0x00000006, 0x0000002c,
    0x3f800000, 0x0004002b, 0x00000006, 0x0000002f, 0x00000000, 0x00040020, 0x00000033, 0x00000003,
    0x00000022, 0x00050036, 0x00000002, 0x00000004, 0x00000000, 0x00000003, 0x000200f8, 0x00000005,
    0x0004003b, 0x00000008, 0x00000009, 0x00000007, 0x0004003d, 0x0000000a, 0x0000000d, 0x0000000c,
    0x000500c4, 0x0000000a, 0x0000000f, 0x0000000d, 0x0000000e, 0x000500c7, 0x0000000a, 0x00000011,
    0x0000000f, 0x00000010, 0x0004006f, 0x00000006, 0x00000012, 0x00000011, 0x0004003d, 0x0000000a,
    0x00000013, 0x0000000c, 0x000500c7, 0x0000000a, 0x00000014, 0x00000013, 0x00000010, 0x0004006f,
    0x00000006, 0x00000015, 0x00000014, 0x00050050, 0x00000007, 0x00000016, 0x00000012, 0x00000015,
    0x0003003e, 0x00000009, 0x00000016, 0x0004003d, 0x00000007, 0x00000019, 0x00000009, 0x00050041,
    0x0000001e, 0x0000001f, 0x0000001c, 0x0000001d, 0x0004003d, 0x00000007, 0x00000020, 0x0000001f,
    0x00050085, 0x00000007, 0x00000021, 0x00000019, 0x00000020, 0x0003003e, 0x00000018, 0x00000021,
    0x0004003d, 0x00000007, 0x00000029, 0x00000009, 0x0005008e, 0x00000007, 0x0000002b, 0x00000029,
    0x0000002a, 0x00050050, 0x00000007, 0x0000002d, 0x0000002c, 0x0000002c, 0x00050083, 0x00000007,
    0x0000002e, 0x0000002b, 0x0000002d, 0x00050051, 0x00000006, 0x00000030, 0x0000002e, 0x00000000,
    0x00050051, 0x00000006, 0x00000031, 0x0000002e, 0x00000001, 0x00070050, 0x00000022, 0x00000032,
    0x00000030, 0x00000031, 0x0000002f, 0x0000002c, 0x00050041, 0x00000033, 0x00000034, 0x00000028,
    0x0000001d, 0x0003003e, 0x00000034, 0x00000032, 0x000100fd, 0x00010038,
];

const YCBCR_BLIT_FRAG_SPV: &[u32] = &[
    0x07230203, 0x00010300, 0x0008000b, 0x00000014, 0x00000000, 0x00020011, 0x00000001, 0x0006000b,
    0x00000001, 0x4c534c47, 0x6474732e, 0x3035342e, 0x00000000, 0x0003000e, 0x00000000, 0x00000001,
    0x0007000f, 0x00000004, 0x00000004, 0x6e69616d, 0x00000000, 0x00000009, 0x00000011, 0x00030010,
    0x00000004, 0x00000007, 0x00030003, 0x00000002, 0x000001c2, 0x00040005, 0x00000004, 0x6e69616d,
    0x00000000, 0x00040005, 0x00000009, 0x6f635f6f, 0x00726f6c, 0x00040005, 0x0000000d, 0x63795f75,
    0x00726362, 0x00040005, 0x00000011, 0x76755f76, 0x00000000, 0x00040047, 0x00000009, 0x0000001e,
    0x00000000, 0x00040047, 0x0000000d, 0x00000021, 0x00000000, 0x00040047, 0x0000000d, 0x00000022,
    0x00000000, 0x00040047, 0x00000011, 0x0000001e, 0x00000000, 0x00020013, 0x00000002, 0x00030021,
    0x00000003, 0x00000002, 0x00030016, 0x00000006, 0x00000020, 0x00040017, 0x00000007, 0x00000006,
    0x00000004, 0x00040020, 0x00000008, 0x00000003, 0x00000007, 0x0004003b, 0x00000008, 0x00000009,
    0x00000003, 0x00090019, 0x0000000a, 0x00000006, 0x00000001, 0x00000000, 0x00000000, 0x00000000,
    0x00000001, 0x00000000, 0x0003001b, 0x0000000b, 0x0000000a, 0x00040020, 0x0000000c, 0x00000000,
    0x0000000b, 0x0004003b, 0x0000000c, 0x0000000d, 0x00000000, 0x00040017, 0x0000000f, 0x00000006,
    0x00000002, 0x00040020, 0x00000010, 0x00000001, 0x0000000f, 0x0004003b, 0x00000010, 0x00000011,
    0x00000001, 0x00050036, 0x00000002, 0x00000004, 0x00000000, 0x00000003, 0x000200f8, 0x00000005,
    0x0004003d, 0x0000000b, 0x0000000e, 0x0000000d, 0x0004003d, 0x0000000f, 0x00000012, 0x00000011,
    0x00050057, 0x00000007, 0x00000013, 0x0000000e, 0x00000012, 0x0003003e, 0x00000009, 0x00000013,
    0x000100fd, 0x00010038,
];

impl OhosYcbcrBlitter {
    #[expect(
        unsafe_code,
        reason = "destroying cached OHOS YCbCr conversion pipelines on Vulkan device teardown"
    )]
    pub(in crate::raster::vulkan) unsafe fn destroy(&mut self, device: &ash::Device) {
        // SAFETY: caller waited for `device_wait_idle` before tearing down cached pipelines.
        unsafe {
            for (_, entry) in self.pipelines.drain() {
                if entry.pipeline != vk::Pipeline::null() {
                    device.destroy_pipeline(entry.pipeline, None);
                }
                if entry.pipeline_layout != vk::PipelineLayout::null() {
                    device.destroy_pipeline_layout(entry.pipeline_layout, None);
                }
                if entry.set_layout != vk::DescriptorSetLayout::null() {
                    device.destroy_descriptor_set_layout(entry.set_layout, None);
                }
                if entry.sampler != vk::Sampler::null() {
                    device.destroy_sampler(entry.sampler, None);
                }
                if entry.conversion != vk::SamplerYcbcrConversion::null() {
                    device.destroy_sampler_ycbcr_conversion(entry.conversion, None);
                }
            }
            if self.render_pass != vk::RenderPass::null() {
                device.destroy_render_pass(self.render_pass, None);
                self.render_pass = vk::RenderPass::null();
            }
            if self.vert_module != vk::ShaderModule::null() {
                device.destroy_shader_module(self.vert_module, None);
                self.vert_module = vk::ShaderModule::null();
            }
            if self.frag_module != vk::ShaderModule::null() {
                device.destroy_shader_module(self.frag_module, None);
                self.frag_module = vk::ShaderModule::null();
            }
        }
    }

    #[expect(
        unsafe_code,
        reason = "lazily creates Vulkan shaders, render pass, and VkExternalFormatOHOS YCbCr pipeline"
    )]
    unsafe fn get_or_create(
        &mut self,
        device: &ash::Device,
        props: &ExternalBufferProps,
    ) -> Result<(vk::RenderPass, YcbcrPipelineEntry), vk::Result> {
        if self.vert_module == vk::ShaderModule::null() {
            let ci = vk::ShaderModuleCreateInfo::default().code(YCBCR_BLIT_VERT_SPV);
            // SAFETY: `YCBCR_BLIT_VERT_SPV` is validated SPIR-V 1.3 bytecode.
            self.vert_module = unsafe { device.create_shader_module(&ci, None) }?;
        }
        if self.frag_module == vk::ShaderModule::null() {
            let ci = vk::ShaderModuleCreateInfo::default().code(YCBCR_BLIT_FRAG_SPV);
            // SAFETY: `YCBCR_BLIT_FRAG_SPV` is validated SPIR-V 1.3 bytecode.
            self.frag_module = unsafe { device.create_shader_module(&ci, None) }?;
        }
        if self.render_pass == vk::RenderPass::null() {
            let attachments = [vk::AttachmentDescription::default()
                .format(vk::Format::R8G8B8A8_UNORM)
                .samples(vk::SampleCountFlags::TYPE_1)
                .load_op(vk::AttachmentLoadOp::DONT_CARE)
                .store_op(vk::AttachmentStoreOp::STORE)
                .stencil_load_op(vk::AttachmentLoadOp::DONT_CARE)
                .stencil_store_op(vk::AttachmentStoreOp::DONT_CARE)
                .initial_layout(vk::ImageLayout::UNDEFINED)
                .final_layout(vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL)];
            let color_refs = [vk::AttachmentReference::default()
                .attachment(0)
                .layout(vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL)];
            let subpasses = [vk::SubpassDescription::default()
                .pipeline_bind_point(vk::PipelineBindPoint::GRAPHICS)
                .color_attachments(&color_refs)];
            let dependencies = [vk::SubpassDependency::default()
                .src_subpass(0)
                .dst_subpass(vk::SUBPASS_EXTERNAL)
                .src_stage_mask(vk::PipelineStageFlags::COLOR_ATTACHMENT_OUTPUT)
                .dst_stage_mask(vk::PipelineStageFlags::FRAGMENT_SHADER)
                .src_access_mask(vk::AccessFlags::COLOR_ATTACHMENT_WRITE)
                .dst_access_mask(vk::AccessFlags::SHADER_READ)];
            let rp_ci = vk::RenderPassCreateInfo::default()
                .attachments(&attachments)
                .subpasses(&subpasses)
                .dependencies(&dependencies);
            // SAFETY: attachment/subpass slices remain valid across `create_render_pass`.
            self.render_pass = unsafe { device.create_render_pass(&rp_ci, None) }?;
        }

        let linear_chroma = props
            .format_features
            .contains(vk::FormatFeatureFlags::SAMPLED_IMAGE_YCBCR_CONVERSION_LINEAR_FILTER);
        let key = YcbcrPipelineKey {
            external_format: props.external_format,
            model: props.suggested_ycbcr_model.as_raw(),
            range: props.suggested_ycbcr_range.as_raw(),
            x_chroma: props.suggested_x_chroma_offset.as_raw(),
            y_chroma: props.suggested_y_chroma_offset.as_raw(),
            linear_chroma,
            swizzle: [
                props.components.r.as_raw(),
                props.components.g.as_raw(),
                props.components.b.as_raw(),
                props.components.a.as_raw(),
            ],
        };
        if let Some(&entry) = self.pipelines.get(&key) {
            return Ok((self.render_pass, entry));
        }

        let filter = if linear_chroma {
            vk::Filter::LINEAR
        } else {
            vk::Filter::NEAREST
        };
        let mut ext_fmt = platform::VkExternalFormatOhos {
            s_type: platform::VK_STRUCTURE_TYPE_EXTERNAL_FORMAT_OHOS_PUB,
            p_next: std::ptr::null_mut(),
            external_format: props.external_format,
        };
        let mut conv_ci = vk::SamplerYcbcrConversionCreateInfo::default()
            .format(vk::Format::UNDEFINED)
            .ycbcr_model(props.suggested_ycbcr_model)
            .ycbcr_range(props.suggested_ycbcr_range)
            .components(props.components)
            .x_chroma_offset(props.suggested_x_chroma_offset)
            .y_chroma_offset(props.suggested_y_chroma_offset)
            .chroma_filter(filter)
            .force_explicit_reconstruction(false);
        conv_ci.p_next = (&raw mut ext_fmt).cast();
        // SAFETY: `ext_fmt` stays alive across `create_sampler_ycbcr_conversion`.
        let conversion = unsafe { device.create_sampler_ycbcr_conversion(&conv_ci, None) }?;

        let mut conv_info = vk::SamplerYcbcrConversionInfo::default().conversion(conversion);
        let sampler_ci = vk::SamplerCreateInfo::default()
            .mag_filter(filter)
            .min_filter(filter)
            .mipmap_mode(vk::SamplerMipmapMode::NEAREST)
            .address_mode_u(vk::SamplerAddressMode::CLAMP_TO_EDGE)
            .address_mode_v(vk::SamplerAddressMode::CLAMP_TO_EDGE)
            .address_mode_w(vk::SamplerAddressMode::CLAMP_TO_EDGE)
            .unnormalized_coordinates(false)
            .push_next(&mut conv_info);
        // SAFETY: `conv_info` outlives `create_sampler`.
        let sampler = match unsafe { device.create_sampler(&sampler_ci, None) } {
            Ok(s) => s,
            Err(err) => {
                unsafe { device.destroy_sampler_ycbcr_conversion(conversion, None) };
                return Err(err);
            }
        };

        let immutable_samplers = [sampler];
        let bindings = [vk::DescriptorSetLayoutBinding::default()
            .binding(0)
            .descriptor_type(vk::DescriptorType::COMBINED_IMAGE_SAMPLER)
            .descriptor_count(1)
            .stage_flags(vk::ShaderStageFlags::FRAGMENT)
            .immutable_samplers(&immutable_samplers)];
        let dsl_ci = vk::DescriptorSetLayoutCreateInfo::default().bindings(&bindings);
        let set_layout = match unsafe { device.create_descriptor_set_layout(&dsl_ci, None) } {
            Ok(l) => l,
            Err(err) => {
                unsafe {
                    device.destroy_sampler(sampler, None);
                    device.destroy_sampler_ycbcr_conversion(conversion, None);
                }
                return Err(err);
            }
        };

        let set_layouts = [set_layout];
        let push_ranges = [vk::PushConstantRange::default()
            .stage_flags(vk::ShaderStageFlags::VERTEX)
            .offset(0)
            .size(8)];
        let pl_ci = vk::PipelineLayoutCreateInfo::default()
            .set_layouts(&set_layouts)
            .push_constant_ranges(&push_ranges);
        let pipeline_layout = match unsafe { device.create_pipeline_layout(&pl_ci, None) } {
            Ok(l) => l,
            Err(err) => {
                unsafe {
                    device.destroy_descriptor_set_layout(set_layout, None);
                    device.destroy_sampler(sampler, None);
                    device.destroy_sampler_ycbcr_conversion(conversion, None);
                }
                return Err(err);
            }
        };

        let stages = [
            vk::PipelineShaderStageCreateInfo::default()
                .stage(vk::ShaderStageFlags::VERTEX)
                .module(self.vert_module)
                .name(c"main"),
            vk::PipelineShaderStageCreateInfo::default()
                .stage(vk::ShaderStageFlags::FRAGMENT)
                .module(self.frag_module)
                .name(c"main"),
        ];
        let vertex_input = vk::PipelineVertexInputStateCreateInfo::default();
        let input_assembly = vk::PipelineInputAssemblyStateCreateInfo::default()
            .topology(vk::PrimitiveTopology::TRIANGLE_LIST);
        let viewport_state = vk::PipelineViewportStateCreateInfo::default()
            .viewport_count(1)
            .scissor_count(1);
        let rasterizer = vk::PipelineRasterizationStateCreateInfo::default()
            .polygon_mode(vk::PolygonMode::FILL)
            .cull_mode(vk::CullModeFlags::NONE)
            .front_face(vk::FrontFace::CLOCKWISE)
            .line_width(1.0);
        let multisample = vk::PipelineMultisampleStateCreateInfo::default()
            .rasterization_samples(vk::SampleCountFlags::TYPE_1);
        let color_attachments = [vk::PipelineColorBlendAttachmentState::default()
            .color_write_mask(vk::ColorComponentFlags::RGBA)
            .blend_enable(false)];
        let color_blend =
            vk::PipelineColorBlendStateCreateInfo::default().attachments(&color_attachments);
        let dynamic_states = [vk::DynamicState::VIEWPORT, vk::DynamicState::SCISSOR];
        let dynamic_state =
            vk::PipelineDynamicStateCreateInfo::default().dynamic_states(&dynamic_states);

        let gp_ci = vk::GraphicsPipelineCreateInfo::default()
            .stages(&stages)
            .vertex_input_state(&vertex_input)
            .input_assembly_state(&input_assembly)
            .viewport_state(&viewport_state)
            .rasterization_state(&rasterizer)
            .multisample_state(&multisample)
            .color_blend_state(&color_blend)
            .dynamic_state(&dynamic_state)
            .layout(pipeline_layout)
            .render_pass(self.render_pass)
            .subpass(0);
        let pipeline = match unsafe {
            device.create_graphics_pipelines(vk::PipelineCache::null(), &[gp_ci], None)
        } {
            Ok(pipes) => pipes[0],
            Err((_, err)) => {
                unsafe {
                    device.destroy_pipeline_layout(pipeline_layout, None);
                    device.destroy_descriptor_set_layout(set_layout, None);
                    device.destroy_sampler(sampler, None);
                    device.destroy_sampler_ycbcr_conversion(conversion, None);
                }
                return Err(err);
            }
        };

        let entry = YcbcrPipelineEntry {
            conversion,
            sampler,
            set_layout,
            pipeline_layout,
            pipeline,
        };
        self.pipelines.insert(key, entry);
        Ok((self.render_pass, entry))
    }
}

#[expect(
    unsafe_code,
    reason = "converting VK_FORMAT_UNDEFINED OHOS external YCbCr buffer to RGBA8 on GPU"
)]
pub(super) unsafe fn import_ohos_external_format_ycbcr(
    vk_ctx: &mut VulkanContext,
    device_generation: u64,
    handle: HardwareBufferHandle,
    acquire_fence: Option<OwnedFd>,
    alloc_size: PixelSize,
    active_size: PixelSize,
    alpha_type: AlphaType,
    props: &ExternalBufferProps,
    release: &mut Option<Box<dyn FnOnce() + Send + Sync>>,
) -> Result<Option<GpuImage>, Status> {
    let core = Arc::clone(&vk_ctx.core);
    let device = &core.device;
    let width = i32::try_from(active_size.width).map_err(|_| Status::BadScene)?;
    let height = i32::try_from(active_size.height).map_err(|_| Status::BadScene)?;

    let (render_pass, pipe) = {
        let mut blitter = core
            .ohos_ycbcr_blitter
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        match unsafe { blitter.get_or_create(device, props) } {
            Ok(pair) => pair,
            Err(err) => {
                tracing::warn!(
                    target: "impasto::gpu",
                    ?err,
                    external_format = props.external_format,
                    "failed to initialize OHOS external-format YCbCr blit pipeline"
                );
                return Ok(None);
            }
        }
    };

    // 1. Bind source external OH_NativeBuffer image at physical allocation dimensions.
    let Some((src_image, src_memory)) =
        (unsafe { platform::create_and_bind_image(&core, handle, alloc_size, props, true) })
    else {
        return Ok(None);
    };
    let mut conv_info = vk::SamplerYcbcrConversionInfo::default().conversion(pipe.conversion);
    let src_view_ci = vk::ImageViewCreateInfo::default()
        .image(src_image)
        .view_type(vk::ImageViewType::TYPE_2D)
        .format(vk::Format::UNDEFINED)
        .subresource_range(
            vk::ImageSubresourceRange::default()
                .aspect_mask(vk::ImageAspectFlags::COLOR)
                .level_count(1)
                .layer_count(1),
        )
        .push_next(&mut conv_info);
    let Ok(src_view) = (unsafe { device.create_image_view(&src_view_ci, None) }) else {
        unsafe {
            device.destroy_image(src_image, None);
            device.free_memory(src_memory, None);
        }
        return Ok(None);
    };

    // 2. Allocate RGBA8 destination image at active coded dimensions (zero macroblock border).
    let dst_ci = vk::ImageCreateInfo::default()
        .image_type(vk::ImageType::TYPE_2D)
        .format(vk::Format::R8G8B8A8_UNORM)
        .extent(vk::Extent3D {
            width: active_size.width,
            height: active_size.height,
            depth: 1,
        })
        .mip_levels(1)
        .array_layers(1)
        .samples(vk::SampleCountFlags::TYPE_1)
        .tiling(vk::ImageTiling::OPTIMAL)
        .usage(vk::ImageUsageFlags::COLOR_ATTACHMENT | vk::ImageUsageFlags::SAMPLED)
        .sharing_mode(vk::SharingMode::EXCLUSIVE)
        .initial_layout(vk::ImageLayout::UNDEFINED);
    let Ok(dst_image) = (unsafe { device.create_image(&dst_ci, None) }) else {
        unsafe {
            device.destroy_image_view(src_view, None);
            device.destroy_image(src_image, None);
            device.free_memory(src_memory, None);
        }
        return Ok(None);
    };
    let mem_req = unsafe { device.get_image_memory_requirements(dst_image) };
    let mem_props = unsafe {
        core.instance
            .get_physical_device_memory_properties(core.physical_device)
    };
    let mem_type_idx = (0..mem_props.memory_type_count)
        .find(|&i| {
            (mem_req.memory_type_bits & (1 << i)) != 0
                && mem_props.memory_types[i as usize]
                    .property_flags
                    .contains(vk::MemoryPropertyFlags::DEVICE_LOCAL)
        })
        .or_else(|| {
            (0..mem_props.memory_type_count).find(|&i| (mem_req.memory_type_bits & (1 << i)) != 0)
        });
    let Some(mem_type_idx) = mem_type_idx else {
        unsafe {
            device.destroy_image(dst_image, None);
            device.destroy_image_view(src_view, None);
            device.destroy_image(src_image, None);
            device.free_memory(src_memory, None);
        }
        return Ok(None);
    };
    let mut dedicated = vk::MemoryDedicatedAllocateInfo::default().image(dst_image);
    let alloc_ci = vk::MemoryAllocateInfo::default()
        .allocation_size(mem_req.size)
        .memory_type_index(mem_type_idx)
        .push_next(&mut dedicated);
    let Ok(dst_memory) = (unsafe { device.allocate_memory(&alloc_ci, None) }) else {
        unsafe {
            device.destroy_image(dst_image, None);
            device.destroy_image_view(src_view, None);
            device.destroy_image(src_image, None);
            device.free_memory(src_memory, None);
        }
        return Ok(None);
    };
    if unsafe { device.bind_image_memory(dst_image, dst_memory, 0) }.is_err() {
        unsafe {
            device.destroy_image(dst_image, None);
            device.free_memory(dst_memory, None);
            device.destroy_image_view(src_view, None);
            device.destroy_image(src_image, None);
            device.free_memory(src_memory, None);
        }
        return Ok(None);
    }

    let dst_view_ci = vk::ImageViewCreateInfo::default()
        .image(dst_image)
        .view_type(vk::ImageViewType::TYPE_2D)
        .format(vk::Format::R8G8B8A8_UNORM)
        .subresource_range(
            vk::ImageSubresourceRange::default()
                .aspect_mask(vk::ImageAspectFlags::COLOR)
                .level_count(1)
                .layer_count(1),
        );
    let Ok(dst_view) = (unsafe { device.create_image_view(&dst_view_ci, None) }) else {
        unsafe {
            device.destroy_image(dst_image, None);
            device.free_memory(dst_memory, None);
            device.destroy_image_view(src_view, None);
            device.destroy_image(src_image, None);
            device.free_memory(src_memory, None);
        }
        return Ok(None);
    };

    let fb_attachments = [dst_view];
    let fb_ci = vk::FramebufferCreateInfo::default()
        .render_pass(render_pass)
        .attachments(&fb_attachments)
        .width(active_size.width)
        .height(active_size.height)
        .layers(1);
    let Ok(dst_fb) = (unsafe { device.create_framebuffer(&fb_ci, None) }) else {
        unsafe {
            device.destroy_image_view(dst_view, None);
            device.destroy_image(dst_image, None);
            device.free_memory(dst_memory, None);
            device.destroy_image_view(src_view, None);
            device.destroy_image(src_image, None);
            device.free_memory(src_memory, None);
        }
        return Ok(None);
    };

    let pool_sizes = [vk::DescriptorPoolSize::default()
        .ty(vk::DescriptorType::COMBINED_IMAGE_SAMPLER)
        .descriptor_count(1)];
    let dp_ci = vk::DescriptorPoolCreateInfo::default()
        .max_sets(1)
        .pool_sizes(&pool_sizes);
    let Ok(desc_pool) = (unsafe { device.create_descriptor_pool(&dp_ci, None) }) else {
        unsafe {
            device.destroy_framebuffer(dst_fb, None);
            device.destroy_image_view(dst_view, None);
            device.destroy_image(dst_image, None);
            device.free_memory(dst_memory, None);
            device.destroy_image_view(src_view, None);
            device.destroy_image(src_image, None);
            device.free_memory(src_memory, None);
        }
        return Ok(None);
    };

    let set_layouts = [pipe.set_layout];
    let ds_alloc = vk::DescriptorSetAllocateInfo::default()
        .descriptor_pool(desc_pool)
        .set_layouts(&set_layouts);
    let Ok(desc_sets) = (unsafe { device.allocate_descriptor_sets(&ds_alloc) }) else {
        unsafe {
            device.destroy_descriptor_pool(desc_pool, None);
            device.destroy_framebuffer(dst_fb, None);
            device.destroy_image_view(dst_view, None);
            device.destroy_image(dst_image, None);
            device.free_memory(dst_memory, None);
            device.destroy_image_view(src_view, None);
            device.destroy_image(src_image, None);
            device.free_memory(src_memory, None);
        }
        return Ok(None);
    };
    let desc_set = desc_sets[0];
    let img_info = [vk::DescriptorImageInfo::default()
        .image_view(src_view)
        .image_layout(vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL)];
    let write = [vk::WriteDescriptorSet::default()
        .dst_set(desc_set)
        .dst_binding(0)
        .descriptor_type(vk::DescriptorType::COMBINED_IMAGE_SAMPLER)
        .image_info(&img_info)];
    unsafe { device.update_descriptor_sets(&write, &[]) };

    // 3. Submit foreign-to-graphics barrier + YCbCr→RGBA8 render pass on a TransferSlot.
    let uv_scale: [f32; 2] = [
        (active_size.width as f32 / alloc_size.width.max(1) as f32).clamp(0.0, 1.0),
        (active_size.height as f32 / alloc_size.height.max(1) as f32).clamp(0.0, 1.0),
    ];
    let submit_res = {
        let _guard = core
            .queue_gate
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let slot_res = unsafe { acquire_transfer_slot(&core) };
        match slot_res {
            Err(err) => Err(err),
            Ok(slot) => {
                let return_slot = |slot: TransferSlot| {
                    core.transfer_ring
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner)
                        .push(slot);
                };
                let has_acq = if let Some(fd) = acquire_fence {
                    let ext_sem = external_semaphore_fd::Device::new(&core.instance, device);
                    let raw_fd = fd.into_raw_fd();
                    let import_info = vk::ImportSemaphoreFdInfoKHR::default()
                        .semaphore(slot.acquire_sem)
                        .handle_type(vk::ExternalSemaphoreHandleTypeFlags::SYNC_FD)
                        .flags(vk::SemaphoreImportFlags::TEMPORARY)
                        .fd(raw_fd);
                    if let Err(err) = unsafe { ext_sem.import_semaphore_fd(&import_info) } {
                        unsafe { drop(OwnedFd::from_raw_fd(raw_fd)) };
                        return_slot(slot);
                        Err(err)
                    } else {
                        Ok((slot, true))
                    }
                } else {
                    Ok((slot, false))
                };

                match has_acq {
                    Err(err) => Err(err),
                    Ok((mut slot, has_acq)) => {
                        let begin = vk::CommandBufferBeginInfo::default()
                            .flags(vk::CommandBufferUsageFlags::ONE_TIME_SUBMIT);
                        let record_res = unsafe {
                            device
                                .begin_command_buffer(slot.cmd, &begin)
                                .and_then(|()| {
                                    let barrier = vk::ImageMemoryBarrier::default()
                                        .src_queue_family_index(vk::QUEUE_FAMILY_FOREIGN_EXT)
                                        .dst_queue_family_index(core.queue_family_index)
                                        .old_layout(vk::ImageLayout::GENERAL)
                                        .new_layout(vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL)
                                        .src_access_mask(vk::AccessFlags::empty())
                                        .dst_access_mask(vk::AccessFlags::SHADER_READ)
                                        .image(src_image)
                                        .subresource_range(
                                            vk::ImageSubresourceRange::default()
                                                .aspect_mask(vk::ImageAspectFlags::COLOR)
                                                .level_count(1)
                                                .layer_count(1),
                                        );
                                    device.cmd_pipeline_barrier(
                                        slot.cmd,
                                        vk::PipelineStageFlags::TOP_OF_PIPE,
                                        vk::PipelineStageFlags::FRAGMENT_SHADER,
                                        vk::DependencyFlags::empty(),
                                        &[],
                                        &[],
                                        &[barrier],
                                    );
                                    let rp_begin = vk::RenderPassBeginInfo::default()
                                        .render_pass(render_pass)
                                        .framebuffer(dst_fb)
                                        .render_area(vk::Rect2D {
                                            offset: vk::Offset2D { x: 0, y: 0 },
                                            extent: vk::Extent2D {
                                                width: active_size.width,
                                                height: active_size.height,
                                            },
                                        });
                                    device.cmd_begin_render_pass(
                                        slot.cmd,
                                        &rp_begin,
                                        vk::SubpassContents::INLINE,
                                    );
                                    device.cmd_bind_pipeline(
                                        slot.cmd,
                                        vk::PipelineBindPoint::GRAPHICS,
                                        pipe.pipeline,
                                    );
                                    let vp = [vk::Viewport {
                                        x: 0.0,
                                        y: 0.0,
                                        width: active_size.width as f32,
                                        height: active_size.height as f32,
                                        min_depth: 0.0,
                                        max_depth: 1.0,
                                    }];
                                    let sc = [vk::Rect2D {
                                        offset: vk::Offset2D { x: 0, y: 0 },
                                        extent: vk::Extent2D {
                                            width: active_size.width,
                                            height: active_size.height,
                                        },
                                    }];
                                    device.cmd_set_viewport(slot.cmd, 0, &vp);
                                    device.cmd_set_scissor(slot.cmd, 0, &sc);
                                    let push_bytes =
                                        [uv_scale[0].to_ne_bytes(), uv_scale[1].to_ne_bytes()]
                                            .concat();
                                    device.cmd_push_constants(
                                        slot.cmd,
                                        pipe.pipeline_layout,
                                        vk::ShaderStageFlags::VERTEX,
                                        0,
                                        &push_bytes,
                                    );
                                    device.cmd_bind_descriptor_sets(
                                        slot.cmd,
                                        vk::PipelineBindPoint::GRAPHICS,
                                        pipe.pipeline_layout,
                                        0,
                                        &[desc_set],
                                        &[],
                                    );
                                    device.cmd_draw(slot.cmd, 3, 1, 0, 0);
                                    device.cmd_end_render_pass(slot.cmd);
                                    device.end_command_buffer(slot.cmd)
                                })
                        };
                        if let Err(err) = record_res {
                            return_slot(slot);
                            Err(err)
                        } else if let Err(err) = unsafe { device.reset_fences(&[slot.fence.raw]) } {
                            return_slot(slot);
                            Err(err)
                        } else {
                            slot.fence.signaled.store(false, Ordering::Release);
                            let cmd_bufs = [slot.cmd];
                            let signal_sems = [slot.ready_sem];
                            let wait_sems = [slot.acquire_sem];
                            let wait_stages = [vk::PipelineStageFlags::TOP_OF_PIPE];
                            let mut submit_info = vk::SubmitInfo::default()
                                .command_buffers(&cmd_bufs)
                                .signal_semaphores(&signal_sems);
                            if has_acq {
                                submit_info = submit_info
                                    .wait_semaphores(&wait_sems)
                                    .wait_dst_stage_mask(&wait_stages);
                            }
                            let res = unsafe {
                                device.queue_submit(core.queue, &[submit_info], slot.fence.raw)
                            };
                            let ready_sem = slot.ready_sem;
                            if res.is_ok() {
                                let transfer_fence = Arc::clone(&slot.fence);
                                slot.sem_state = ReadySemState::PendingSkiaWait;
                                return_slot(slot);
                                Ok((ready_sem, transfer_fence))
                            } else {
                                unsafe { slot.destroy(device) };
                                Err(res.err().unwrap_or(vk::Result::ERROR_UNKNOWN))
                            }
                        }
                    }
                }
            }
        }
    };

    let Ok((ready_sem, transfer_fence)) = submit_res else {
        unsafe {
            device.destroy_descriptor_pool(desc_pool, None);
            device.destroy_framebuffer(dst_fb, None);
            device.destroy_image_view(dst_view, None);
            device.destroy_image(dst_image, None);
            device.free_memory(dst_memory, None);
            device.destroy_image_view(src_view, None);
            device.destroy_image(src_image, None);
            device.free_memory(src_memory, None);
        }
        return Ok(None);
    };

    // 4. Immediately release source OH_NativeBuffer + pass temporaries once the GPU conversion
    //    command buffer finishes (`transfer_fence`), so video/camera producer pools never starve
    //    even while a paused frame remains cached in Skia.
    vk_ctx.ensure_transfer_reaper_started();
    let src_release = release.take();
    let reaper_core = Arc::clone(&core);
    let reaper_fence = Arc::clone(&transfer_fence);
    vk_ctx
        .transfer_reaper
        .handle()
        .defer_or_run_sync(Box::new(move || {
            reaper_fence.wait(&reaper_core.device);
            // SAFETY: `transfer_fence` completed so the conversion pass no longer references
            // `dst_fb`, `dst_view`, `desc_pool`, `src_view`, `src_image`, or `src_memory`.
            unsafe {
                reaper_core.device.destroy_framebuffer(dst_fb, None);
                reaper_core.device.destroy_image_view(dst_view, None);
                reaper_core.device.destroy_descriptor_pool(desc_pool, None);
                reaper_core.device.destroy_image_view(src_view, None);
                reaper_core.device.destroy_image(src_image, None);
                reaper_core.device.free_memory(src_memory, None);
            }
            if let Some(cb) = src_release {
                cb();
            }
        }));

    // 5. Hand the pure RGBA8 `dst_image` to Skia Ganesh (zero Skia externalFormat dependency).
    let lease: Arc<dyn Any + Send + Sync> = Arc::new(VulkanAhbLease {
        core: Arc::clone(&core),
        reaper: vk_ctx.transfer_reaper.handle(),
        transfer_fence,
        image: dst_image,
        memory: dst_memory,
        release: None,
    });
    let skia_alloc = unsafe {
        gpu::vk::Alloc::from_device_memory(
            vk_nondispatchable_handle(dst_memory.as_raw()),
            0,
            mem_req.size,
            gpu::vk::AllocFlag::empty(),
        )
    };
    let mut vk_info = unsafe {
        gpu::vk::ImageInfo::new(
            vk_nondispatchable_handle(dst_image.as_raw()),
            skia_alloc,
            gpu::vk::ImageTiling::OPTIMAL,
            gpu::vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL,
            gpu::vk::Format::R8G8B8A8_UNORM,
            1,
            Some(core.queue_family_index),
            None,
            gpu::Protected::No,
            gpu::vk::SharingMode::EXCLUSIVE,
        )
    };
    vk_info.image_usage_flags =
        (vk::ImageUsageFlags::COLOR_ATTACHMENT | vk::ImageUsageFlags::SAMPLED).as_raw();
    let backend_tex = unsafe {
        ganesh::vk::backend_textures::make_vk(
            (width, height),
            &vk_info,
            "ohos_ycbcr_converted_rgba8",
        )
    };
    let Some(skia_image) = ganesh::images::borrow_texture_from(
        &mut vk_ctx.direct_context,
        &backend_tex,
        SurfaceOrigin::TopLeft,
        ColorType::RGBA8888,
        alpha_type,
        Some(ColorSpace::new_srgb()),
    ) else {
        core.mark_external_semaphores_unaccepted(&[ready_sem]);
        return Ok(None);
    };

    vk_ctx.pending_external_wait_sems.push(ready_sem);
    Ok(Some(GpuImage::from_external(
        device_generation,
        skia_image,
        active_size.width,
        active_size.height,
        mem_req.size,
        lease,
    )))
}
