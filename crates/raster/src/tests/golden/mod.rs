use std::sync::Arc;

use engine::scene::{ColorStop, Command, ShaderProgram};

use super::{
    harness::{
        BenchConfig, PresentModeKind,
        assets::{ImageLibrary, sans},
        golden::Sheet,
    },
    headless,
    p0::output,
    rect, tree,
};
use crate::{ParleyShaper, PixelSize, surface::read_rgba};

mod invariants;
mod matrix_canvas_2d;
mod matrix_core_ui;
mod matrix_effects_color;

const PAPER: [u8; 4] = [24, 34, 48, 255];
const CORAL: [u8; 4] = [230, 110, 67, 255];
const TEAL: [u8; 4] = [59, 204, 185, 255];
const GOLD: [u8; 4] = [245, 209, 111, 255];

struct Tile {
    commands: Vec<Command>,
    shaders: Arc<[ShaderProgram]>,
    format: wgpu::TextureFormat,
    color: wgpu::SurfaceColorSpace,
}

impl From<Vec<Command>> for Tile {
    fn from(commands: Vec<Command>) -> Self {
        Self {
            commands,
            shaders: Arc::default(),
            format: wgpu::TextureFormat::Rgba8UnormSrgb,
            color: wgpu::SurfaceColorSpace::Srgb,
        }
    }
}

fn render_sheet(sheet: &Sheet, mut tile: impl FnMut(usize, &mut ParleyShaper) -> Tile) {
    let (fonts, mut shaper) = sans();
    let Some(mut raster) = headless(fonts.clone()) else {
        return;
    };
    let gpu = raster.device.as_ref().unwrap().gpu.clone();
    let mut reference = gpu.caps.passthrough_shaders.then(|| {
        let mut raster = headless(fonts).unwrap();
        let state = raster.device.as_mut().unwrap();
        state.gpu.caps.passthrough_shaders = false;
        state.compositor = crate::Compositor::new(&state.gpu, None).unwrap();
        raster
    });
    let images = ImageLibrary::standard();
    let size = PixelSize::new(160, 120);
    raster.set_resource_viewport(Some(size));
    if let Some(reference) = &mut reference {
        reference.set_resource_viewport(Some(size));
    }
    sheet.check(|index| {
        let tile = tile(index, &mut shaper);
        let mut config = BenchConfig::micro(sheet.name, 1, size);
        config.format = tile.format;
        config.color_space = tile.color;
        let bounds = [0.0, 0.0, 160.0 / sheet.dpr, 120.0 / sheet.dpr];
        let commands = [Command::clip(bounds, 0.0, None), rect(bounds, PAPER)]
            .into_iter()
            .chain(tile.commands)
            .chain([Command::Pop])
            .collect::<Vec<_>>();
        let mut scene = tree(u64::try_from(index).unwrap() + 1, commands);
        scene.shader_programs = tile.shaders;
        let render = |raster: &mut crate::Rasterizer| {
            let gpu = raster.device.as_ref().unwrap().gpu.clone();
            let target = output(&gpu, config.format, size);
            raster
                .submit_layers(&scene, sheet.dpr, |name| images.get(name))
                .unwrap();
            PresentModeKind::DirectEncode
                .encode(
                    raster,
                    &target.create_view(&Default::default()),
                    config.output_format(),
                    size,
                )
                .unwrap();
            read_rgba(&gpu, &target, size).unwrap()
        };
        let mut pixels = render(&mut raster);
        if let Some(reference) = &mut reference {
            let wgsl = render(reference);
            if let Some(byte) = pixels.iter().zip(&wgsl).position(|(a, b)| a != b) {
                panic!(
                    "native/WGSL pixel mismatch in {} at byte {byte}: {} vs {}",
                    sheet.tiles[index], pixels[byte], wgsl[byte]
                );
            }
        }
        if tile.format == wgpu::TextureFormat::Bgra8Unorm {
            for pixel in pixels.as_chunks_mut::<4>().0 {
                pixel.swap(0, 2);
            }
        }
        pixels
    });
}

fn stops() -> Vec<ColorStop> {
    vec![
        ColorStop::srgb(0.0, TEAL),
        ColorStop::srgb(0.46, GOLD),
        ColorStop::srgb(1.0, CORAL),
    ]
}
