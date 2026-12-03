use std::time::Duration;

use super::PixelSize;
use crate::compositor::OutputFormat;

pub(super) mod assets;
pub(super) mod golden;
pub(super) mod scene_builder;

#[derive(Clone, Copy, Debug, Default)]
pub(super) enum PresentModeKind {
    #[default]
    DirectEncode,
    LateAcquireSurface,
}

impl PresentModeKind {
    pub fn encode(
        self,
        raster: &mut crate::Rasterizer,
        view: &wgpu::TextureView,
        format: OutputFormat,
        size: PixelSize,
    ) -> Result<(), crate::Status> {
        match self {
            Self::DirectEncode => raster.encode_and_submit(view, format, size),
            Self::LateAcquireSurface => {
                let prepared = raster.prepare_surface_frame(format, size, None)?;
                raster.submit_surface_frame(view, prepared)
            }
        }
    }
}

pub(super) fn output_format(
    format: wgpu::TextureFormat,
    size: PixelSize,
    color_space: wgpu::SurfaceColorSpace,
) -> OutputFormat {
    OutputFormat::surface(&wgpu::SurfaceConfiguration {
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
        format,
        width: size.width,
        height: size.height,
        present_mode: wgpu::PresentMode::Fifo,
        desired_maximum_frame_latency: 2,
        alpha_mode: wgpu::CompositeAlphaMode::PreMultiplied,
        view_formats: Vec::new(),
        color_space,
    })
}

pub(super) fn wait_for_gpu(gpu: &crate::Gpu) {
    gpu.device
        .poll(wgpu::PollType::Wait {
            submission_index: None,
            timeout: Some(Duration::from_secs(30)),
        })
        .unwrap();
}
