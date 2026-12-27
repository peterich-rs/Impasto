use std::sync::Arc;

use crate::scene::{
    Command, Layer, LayerId, LayerKind, LayerTree, Picture, PictureId, PictureUpdate, SceneChanges,
    SceneDelta, ShaderProgram, ShaderProgramId,
};

use crate::raster::{DEFAULT_SANS_FONT, FontLibrary, RasterOptions, Rasterizer, SkiaShaper};

pub(in crate::raster::tests) fn headless(fonts: FontLibrary) -> Rasterizer {
    Rasterizer::headless(RasterOptions::default(), fonts).unwrap()
}

pub(in crate::raster::tests) fn rect(bounds: [f32; 4], color: [u8; 4]) -> Command {
    Command::Rect {
        x: bounds[0],
        y: bounds[1],
        w: bounds[2],
        h: bounds[3],
        corner_radius: 0.0,
        color,
        stroke_width: 0.0,
        stroke_color: [0; 4],
        stroke_style: crate::scene::StrokeLineStyle::Solid,
        gradient: None,
        shadow: None,
        box_shadows: Arc::from([]),
    }
}

pub(in crate::raster::tests) fn tree(
    epoch: u64,
    commands: impl IntoIterator<Item = Command>,
) -> LayerTree {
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

pub(in crate::raster::tests) fn pixel(pixels: &[u8], width: usize, x: usize, y: usize) -> [u8; 4] {
    let offset = (y * width + x) * 4;
    [
        pixels[offset],
        pixels[offset + 1],
        pixels[offset + 2],
        pixels[offset + 3],
    ]
}

pub(in crate::raster::tests) mod assets {
    use crate::text::Shaper as _;

    use super::{DEFAULT_SANS_FONT, FontLibrary, SkiaShaper};

    pub(in crate::raster::tests) fn sans() -> (FontLibrary, SkiaShaper) {
        let fonts = FontLibrary::new();
        let mut shaper = SkiaShaper::new(fonts.clone());
        assert!(shaper.register_font("Sans", DEFAULT_SANS_FONT));
        (fonts, shaper)
    }
}

pub(in crate::raster::tests) mod scene_builder {
    use super::{
        Arc, Command, Layer, LayerId, LayerKind, LayerTree, Picture, PictureId, PictureUpdate,
        SceneChanges, SceneDelta, ShaderProgram, ShaderProgramId,
    };

    pub(in crate::raster::tests) struct SceneBuilder {
        pub tree: LayerTree,
        tails: Vec<Option<LayerId>>,
    }

    impl SceneBuilder {
        pub fn new(epoch: u64) -> Self {
            let mut result = Self {
                tree: LayerTree {
                    epoch,
                    ..LayerTree::empty()
                },
                tails: Vec::new(),
            };
            result.layer(None, LayerKind::Offset { x: 0.0, y: 0.0 });
            result
        }

        pub fn layer(&mut self, parent: Option<LayerId>, kind: LayerKind) -> LayerId {
            let id = LayerId(u32::try_from(self.tree.layers.len()).unwrap());
            if let Some(parent) = parent {
                let index = parent.0 as usize;
                if let Some(tail) = self.tails[index].replace(id) {
                    self.tree.layers[tail.0 as usize].next = Some(id);
                } else {
                    self.tree.layers[index].first_child = Some(id);
                }
            }
            self.tails.push(None);
            self.tree.layers.push(Layer {
                kind,
                parent,
                first_child: None,
                next: None,
            });
            id
        }

        pub fn picture(&mut self, parent: LayerId, commands: impl Into<Arc<[Command]>>) -> LayerId {
            let id = PictureId(u64::try_from(self.tree.pictures.len()).unwrap() + 1);
            self.tree.pictures.push(Arc::new(Picture::new(
                id,
                self.tree.epoch,
                (0.0, 0.0),
                commands.into(),
            )));
            self.layer(Some(parent), LayerKind::Picture { picture: id })
        }
    }

    pub(in crate::raster::tests) fn patch(
        tree: &mut LayerTree,
        layers: Vec<LayerId>,
        pictures: impl IntoIterator<Item = (usize, Arc<[Command]>)>,
    ) -> SceneDelta {
        let base_epoch = tree.epoch;
        tree.epoch += 1;
        let updates: Arc<[_]> = pictures
            .into_iter()
            .map(|(index, commands)| {
                let old = &tree.pictures[index];
                let id = old.id;
                tree.pictures[index] =
                    Arc::new(Picture::new(id, old.generation + 1, old.origin, commands));
                PictureUpdate { index, id }
            })
            .collect();
        let layers: Arc<[_]> = layers.into();
        SceneDelta {
            base_epoch,
            removed_or_changed: Arc::clone(&layers),
            inserted_or_changed: layers,
            changes: if updates.is_empty() {
                SceneChanges::LayerValues
            } else {
                SceneChanges::Pictures(updates)
            },
        }
    }

    pub(in crate::raster::tests) fn shader(id: u64, source: &str, animated: bool) -> ShaderProgram {
        ShaderProgram {
            id: ShaderProgramId(id),
            source: Arc::from(source),
            animated,
        }
    }

    pub(in crate::raster::tests) fn effect(
        id: u64,
        bounds: [f32; 4],
        uniforms: &[f32],
        textures: &[&str],
    ) -> Command {
        let bytes: Vec<u8> = uniforms.iter().flat_map(|v| v.to_le_bytes()).collect();
        Command::ShaderEffect {
            bounds,
            shader: ShaderProgramId(id),
            uniforms: Arc::from(bytes),
            textures: textures.iter().map(|name| Arc::from(*name)).collect(),
        }
    }
}
