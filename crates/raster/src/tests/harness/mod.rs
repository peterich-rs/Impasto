pub(super) mod assets;
pub(super) mod golden;
pub(super) mod scene_builder;

use std::sync::Arc;

use engine::scene::{Command, Layer, LayerId, LayerKind, LayerTree, Picture, PictureId};

use crate::{FontLibrary, PixelSize, RasterOptions, Rasterizer};

pub(in crate::tests) fn headless(fonts: FontLibrary) -> Rasterizer {
    Rasterizer::headless(RasterOptions::default(), fonts).unwrap()
}

pub(in crate::tests) fn rect(bounds: [f32; 4], color: [u8; 4]) -> Command {
    Command::Rect {
        x: bounds[0],
        y: bounds[1],
        w: bounds[2],
        h: bounds[3],
        corner_radius: 0.0,
        color,
        stroke_width: 0.0,
        stroke_color: [0; 4],
        stroke_style: engine::scene::StrokeLineStyle::Solid,
        gradient: None,
        shadow: None,
        box_shadows: Arc::from([]),
    }
}

pub(in crate::tests) fn tree(epoch: u64, commands: impl IntoIterator<Item = Command>) -> LayerTree {
    let picture = PictureId(1);
    LayerTree {
        layers: vec![Layer {
            kind: LayerKind::Picture { picture },
            parent: None,
            first_child: None,
            next: None,
        }],
        pictures: vec![Arc::new(Picture::new(
            picture,
            epoch,
            (0.0, 0.0),
            commands.into_iter().collect(),
        ))],
        root: LayerId(0),
        epoch,
        ..LayerTree::empty()
    }
}

pub(in crate::tests) fn capture(
    raster: &mut Rasterizer,
    epoch: u64,
    commands: Vec<Command>,
    size: PixelSize,
) -> Vec<u8> {
    raster
        .submit_layers(&tree(epoch, commands), 1.0, |_| None)
        .unwrap();
    raster.render_rgba(size).unwrap()
}

pub(in crate::tests) fn pixel(pixels: &[u8], width: usize, x: usize, y: usize) -> [u8; 4] {
    let offset = (y * width + x) * 4;
    [
        pixels[offset],
        pixels[offset + 1],
        pixels[offset + 2],
        pixels[offset + 3],
    ]
}
