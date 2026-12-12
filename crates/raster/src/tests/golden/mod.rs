use std::sync::Arc;

use engine::scene::{ColorStop, Command, ShaderProgram};

use super::{
    harness::{
        assets::{ImageLibrary, sans},
        golden::Sheet,
    },
    rect, tree,
};
use crate::{PixelSize, SkiaShaper};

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
}

impl From<Vec<Command>> for Tile {
    fn from(commands: Vec<Command>) -> Self {
        Self {
            commands,
            shaders: Arc::default(),
        }
    }
}

fn render_sheet(sheet: &Sheet, mut tile: impl FnMut(usize, &mut SkiaShaper) -> Tile) {
    let (fonts, mut shaper) = sans();
    let mut raster = super::harness::headless(fonts);
    let images = ImageLibrary::standard();
    let size = PixelSize::new(160, 120);
    raster.set_resource_viewport(Some(size));
    sheet.check(|index| {
        let tile = tile(index, &mut shaper);
        let bounds = [0.0, 0.0, 160.0 / sheet.dpr, 120.0 / sheet.dpr];
        let commands = [Command::clip(bounds, 0.0, None), rect(bounds, PAPER)]
            .into_iter()
            .chain(tile.commands)
            .chain([Command::Pop])
            .collect::<Vec<_>>();
        let mut scene = tree(u64::try_from(index).unwrap() + 1, commands);
        scene.shader_programs = tile.shaders;
        raster
            .submit_layers(&scene, sheet.dpr, |name| images.get(name))
            .unwrap();
        raster.render_rgba(size).unwrap()
    });
}

fn stops() -> Vec<ColorStop> {
    vec![
        ColorStop::srgb(0.0, TEAL),
        ColorStop::srgb(0.46, GOLD),
        ColorStop::srgb(1.0, CORAL),
    ]
}
