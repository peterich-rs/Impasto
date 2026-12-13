use std::sync::Arc;

use engine::scene::{
    BackdropMaterial, BlendMode, CanvasBody, CanvasBrush, CanvasComposite, CanvasImageRef,
    CanvasIsolation, CanvasList, CanvasOp, CanvasPaint, ColorMatrix, Command, ContentMode,
    CornerShape, Layer, LayerId, LayerKind, LayerTree, Picture, PictureId, PictureUpdate,
    SceneChanges, SceneDelta, ShaderProgram, ShaderProgramId, TextSpan, TextStyle,
};
use engine::text::{Shaper as _, metrics_key, span_paints};

use crate::SkiaShaper;

pub(in crate::tests) struct SceneBuilder {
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

pub(in crate::tests) fn patch(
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

pub(in crate::tests) fn group(
    shell: Command,
    contents: impl IntoIterator<Item = Command>,
) -> Vec<Command> {
    std::iter::once(shell)
        .chain(contents)
        .chain([Command::Pop])
        .collect()
}

pub(in crate::tests) fn transform(
    x: f32,
    y: f32,
    rotate_rad: f32,
    scale_x: f32,
    scale_y: f32,
) -> Command {
    Command::PushTransform {
        translate_x: x,
        translate_y: y,
        rotate_rad,
        scale_x,
        scale_y,
    }
}

pub(in crate::tests) fn image(
    source: impl Into<Arc<str>>,
    [x, y, w, h]: [f32; 4],
    mode: ContentMode,
) -> Command {
    Command::Image {
        x,
        y,
        w,
        h,
        source: source.into(),
        mode,
        natural_size: None,
        tint: None,
        required: true,
    }
}

pub(in crate::tests) const IDENTITY: [f32; 6] = [1.0, 0.0, 0.0, 1.0, 0.0, 0.0];

pub(in crate::tests) fn paint(color: [u8; 4], composite: CanvasComposite) -> CanvasPaint {
    CanvasPaint {
        brush: CanvasBrush::Color(color),
        alpha: 255,
        composite,
    }
}

pub(in crate::tests) fn canvas(
    [x, y, width, height]: [f32; 4],
    ops: Vec<CanvasOp>,
    isolation: CanvasIsolation,
) -> Command {
    let images = ops
        .iter()
        .filter_map(|op| match op {
            CanvasOp::Image(op) => Some(CanvasImageRef {
                source: Arc::clone(&op.source),
            }),
            _ => None,
        })
        .collect();
    let bytes = ops.len() * size_of::<CanvasOp>();
    Command::Canvas {
        x,
        y,
        width,
        height,
        list: CanvasList {
            body: Arc::new(CanvasBody {
                ops: ops.into_boxed_slice(),
                images,
                isolation,
                bytes,
            }),
        },
    }
}

pub(in crate::tests) fn shader(id: u64, source: &str, animated: bool) -> ShaderProgram {
    ShaderProgram {
        id: ShaderProgramId(id),
        source: Arc::from(source),
        animated,
    }
}

pub(in crate::tests) fn effect(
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

pub(in crate::tests) fn bench_text(
    shaper: &mut SkiaShaper,
    utf8: Arc<str>,
    font_size: f32,
    max_width: f32,
    decorated: bool,
) -> Command {
    let style = Arc::new(TextStyle {
        family: Some("Sans".to_owned()),
        underline: decorated,
        line_through: false,
        ..TextStyle::default()
    });
    let (spans, span_paint) = if decorated {
        let gradient = engine::scene::Gradient::Linear {
            start: [0.0, 0.0],
            end: [1.0, 1.0],
            stops: vec![
                engine::scene::ColorStop::srgb(0.0, [59, 204, 185, 255]),
                engine::scene::ColorStop::srgb(0.5, [245, 209, 111, 255]),
                engine::scene::ColorStop::srgb(1.0, [230, 110, 67, 255]),
            ],
        };
        let span = TextSpan {
            utf8: utf8.to_string(),
            color: [245, 209, 111, 255],
            gradient: Some(gradient),
            weight: 400,
            underline: true,
            line_through: false,
            family: Some("Sans".to_owned()),
        };
        (vec![span.clone()], span_paints(&[span]))
    } else {
        (Vec::new(), Arc::default())
    };
    let key = metrics_key(utf8, style, &spans, font_size, max_width);
    let metrics = shaper.metrics(&key);
    Command::Text {
        x: 0.0,
        y: 0.0,
        shaped: metrics.shaped.clone(),
        color: [240, 245, 255, 255],
        span_paints: span_paint,
        shadow: None,
    }
}

pub(in crate::tests) const SKSL_PROCEDURAL_SHADER: &str = "
uniform float2 iResolution;
uniform float greenMix;
half4 main(float2 coord) {
    float2 uv = coord / max(iResolution, float2(1.0));
    return half4(uv.x, greenMix, uv.y, 1.0);
}";

pub(in crate::tests) const SKSL_BACKDROP_SHADER: &str = "
uniform float2 iResolution;
uniform shader iBackdrop;
uniform float shift;
half4 main(float2 coord) {
    float2 p = clamp(coord + float2(shift, 0.0), float2(0.5), iResolution - float2(0.5));
    half4 bg = iBackdrop.eval(p);
    return half4(bg.b, bg.g, bg.r, bg.a);
}";

pub(in crate::tests) fn material(bounds: [f32; 4], sigma: f32, taper: f32) -> Command {
    Command::PushBackdropMaterial {
        bounds,
        corners: Some(CornerShape {
            radii: [12.0; 4],
            curve: 4.0,
        }),
        material: Arc::new(BackdropMaterial {
            sigma,
            saturation: 0.7,
            brightness: 1.12,
            tint: [0.16, 0.32, 0.43, 0.20],
            taper,
        }),
    }
}

pub(in crate::tests) fn blend_mode(mode: BlendMode, bounds: [f32; 4]) -> Command {
    Command::PushBlend {
        x: bounds[0],
        y: bounds[1],
        w: bounds[2],
        h: bounds[3],
        mode,
    }
}

pub(in crate::tests) const SWAP_RED_BLUE: ColorMatrix = [
    [0.0, 0.0, 1.0, 0.0, 0.0],
    [0.0, 0.72, 0.0, 0.0, 0.05],
    [1.0, 0.0, 0.0, 0.0, 0.0],
    [0.0, 0.0, 0.0, 1.0, 0.0],
];
