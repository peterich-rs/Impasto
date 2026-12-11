//! Optional coarse-level separable Gaussian filter.

use crate::gpu::Gpu;

#[derive(Clone)]
pub(crate) struct ComputeBlur {
    pipelines: [wgpu::ComputePipeline; 2],
    pub layout: wgpu::BindGroupLayout,
    pub format: wgpu::TextureFormat,
}

#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
pub(crate) struct BlurParams {
    pub size: [u32; 2],
    pub radius: u32,
    pub sigma: f32,
}

impl ComputeBlur {
    pub fn new(gpu: &Gpu, format: wgpu::TextureFormat) -> Option<Self> {
        let storage_format = format.remove_srgb_suffix();
        let features = storage_format.guaranteed_format_features(gpu.device.features());
        let limits = gpu.device.limits();
        let f16_tile = gpu.device.features().contains(wgpu::Features::SHADER_F16);
        if !gpu.caps.has_compute
            || format.is_srgb()
                && !gpu
                    .caps
                    .downlevel_flags
                    .contains(wgpu::DownlevelFlags::VIEW_FORMATS)
            || limits.max_compute_invocations_per_workgroup < 128
            || limits.max_compute_workgroup_size_x < 16
            || limits.max_compute_workgroup_size_y < 8
            || limits.max_compute_workgroup_storage_size
                < 512 * if f16_tile { 8 } else { 16 } + 25 * 4
            || !features.allowed_usages.contains(
                wgpu::TextureUsages::STORAGE_BINDING | wgpu::TextureUsages::TEXTURE_BINDING,
            )
            || !features.flags.contains(
                wgpu::TextureFormatFeatureFlags::FILTERABLE
                    | wgpu::TextureFormatFeatureFlags::STORAGE_WRITE_ONLY,
            )
        {
            return None;
        }
        gpu.validation(|| {
            let module = crate::pipelines::COMPUTE_BLUR_SOURCES
                [usize::from(f16_tile) | (usize::from(format.is_srgb()) << 1)]
                .load(gpu, "impasto compute blur");
            let entry = |binding, ty| wgpu::BindGroupLayoutEntry {
                binding,
                visibility: wgpu::ShaderStages::COMPUTE,
                ty,
                count: None,
            };
            let layout = gpu
                .device
                .create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                    label: Some("impasto compute blur resources"),
                    entries: &[
                        entry(
                            0,
                            wgpu::BindingType::Texture {
                                sample_type: wgpu::TextureSampleType::Float { filterable: false },
                                view_dimension: wgpu::TextureViewDimension::D2,
                                multisampled: false,
                            },
                        ),
                        entry(
                            1,
                            wgpu::BindingType::StorageTexture {
                                access: wgpu::StorageTextureAccess::WriteOnly,
                                format: storage_format,
                                view_dimension: wgpu::TextureViewDimension::D2,
                            },
                        ),
                        entry(
                            2,
                            wgpu::BindingType::Buffer {
                                ty: wgpu::BufferBindingType::Uniform,
                                has_dynamic_offset: true,
                                min_binding_size: wgpu::BufferSize::new(
                                    size_of::<BlurParams>() as u64
                                ),
                            },
                        ),
                    ],
                });
            let pipeline_layout =
                gpu.device
                    .create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                        label: Some("impasto compute blur layout"),
                        bind_group_layouts: &[Some(&layout)],
                        immediate_size: 0,
                    });
            let pipelines = (if format.is_srgb() {
                ["blur_h_srgb", "blur_v_srgb"]
            } else {
                ["blur_h", "blur_v"]
            })
            .map(|name| {
                gpu.device
                    .create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                        label: Some("impasto separable blur"),
                        layout: Some(&pipeline_layout),
                        module: &module,
                        entry_point: Some(name),
                        compilation_options: Default::default(),
                        cache: gpu.pipeline_cache(),
                    })
            });
            gpu.pipelines_updated();
            Ok(Self {
                pipelines,
                layout,
                format,
            })
        })
        .ok()
    }

    pub fn pipeline(&self, axis: usize) -> &wgpu::ComputePipeline {
        &self.pipelines[axis]
    }
}
