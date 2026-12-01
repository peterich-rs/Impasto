//! Only the fixed, build-validated raster shaders cross this boundary.
use crate::gpu::Gpu;
use std::borrow::Cow;

#[cfg(any(target_os = "android", target_os = "linux", target_os = "windows"))]
#[repr(align(4))]
pub(super) struct Words<const N: usize>(pub [u8; N]);

pub(crate) struct Builtin {
    pub(super) wgsl: &'static str,
    pub(super) native: Native,
    pub(super) entries: &'static [wgpu::PassthroughShaderEntryPoint<'static>],
}

#[allow(
    dead_code,
    reason = "the build script embeds only the target platform's shader format"
)]
pub(super) enum Native {
    Metal(&'static [u8]),
    Msl(&'static str),
    Spirv(&'static [u8]),
    None,
}

impl Builtin {
    #[expect(
        unsafe_code,
        reason = "only immutable built-in shaders generated and validated by build.rs are accepted"
    )]
    pub(crate) fn load(&self, gpu: &Gpu, label: &'static str) -> wgpu::ShaderModule {
        let mut desc = wgpu::ShaderModuleDescriptorPassthrough {
            label: Some(label),
            entry_points: Cow::Borrowed(self.entries),
            ..Default::default()
        };
        let native = gpu.caps.passthrough_shaders
            && match (&self.native, gpu.backend) {
                (Native::Metal(bytes), crate::RasterBackend::Metal) => {
                    desc.metallib = Some(Cow::Borrowed(bytes));
                    true
                }
                (Native::Msl(source), crate::RasterBackend::Metal) => {
                    desc.msl = Some(Cow::Borrowed(source));
                    true
                }
                (Native::Spirv(bytes), crate::RasterBackend::Vulkan) => {
                    desc.spirv = Some(Cow::Borrowed(bytemuck::cast_slice(bytes)));
                    true
                }
                _ => false,
            };
        if native {
            // SAFETY: build.rs validates the fixed WGSL and emits these entry points
            // together with their target ABI. All call sites use explicit matching
            // layouts. The arena bounds paint and stop indices, atlas draws bound
            // their layers, and compute kernels clamp accesses to the tile apron.
            // The Vulkan guard only reads cached adapter properties. The live
            // wgpu adapter owns the handle for the entire query.
            unsafe {
                #[cfg(any(target_os = "android", target_os = "linux", target_os = "windows"))]
                let compatible = desc.spirv.is_none()
                    || gpu
                        .adapter
                        .as_hal::<wgpu::hal::api::Vulkan>()
                        .is_some_and(|adapter| {
                            const VULKAN_1_1: u32 = (1 << 22) | (1 << 12);
                            adapter
                                .physical_device_capabilities()
                                .properties()
                                .api_version
                                >= VULKAN_1_1
                        });
                #[cfg(not(any(
                    target_os = "android",
                    target_os = "linux",
                    target_os = "windows"
                )))]
                let compatible = true;
                if compatible {
                    return gpu.device.create_shader_module_passthrough(desc);
                }
            }
        }
        let desc = wgpu::ShaderModuleDescriptor {
            label: Some(label),
            source: wgpu::ShaderSource::Wgsl(Cow::Borrowed(self.wgsl)),
        };
        if gpu.caps.software {
            return gpu.device.create_shader_module(desc);
        }
        // SAFETY: the same built-in kernels and draw/dispatch bounds apply to
        // WGSL. Runtime effects use an independent validated shader module.
        unsafe {
            gpu.device
                .create_shader_module_trusted(desc, wgpu::ShaderRuntimeChecks::unchecked())
        }
    }
}
