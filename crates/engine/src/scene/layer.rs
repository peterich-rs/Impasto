//! Compositing layers. Pictures keep commands relative to their own origin.

use std::{collections::HashMap, sync::Arc};

use rustc_hash::FxHashMap;

use super::{
    BackdropMaterial, BlendMode, BoxShadow, CanvasOp, CanvasPath, ColorMatrix, Command, DropShadow,
    Gradient, ShaderProgram, ShaderProgramId, StrokeLineStyle, image,
};

/// Three-state conservative bounding box distinguishing empty draws from unbounded draws.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum PaintBounds {
    #[default]
    Empty,
    /// Conservative local/world bounding box `[x, y, w, h]` with finite `w > 0 && h > 0`.
    Finite([f32; 4]),
    /// Bounds could not be proven finite (never cached; forces full damage if unclipped).
    Unbounded,
}

impl PaintBounds {
    pub fn from_rect(rect: [f32; 4]) -> Self {
        let [x, y, w, h] = rect;
        if !x.is_finite() || !y.is_finite() || !w.is_finite() || !h.is_finite() {
            return Self::Unbounded;
        }
        if w <= 0.0 || h <= 0.0 {
            return Self::Empty;
        }
        Self::Finite([x, y, w, h])
    }

    pub fn from_minmax(x0: f32, y0: f32, x1: f32, y1: f32) -> Self {
        if !x0.is_finite() || !y0.is_finite() || !x1.is_finite() || !y1.is_finite() {
            return Self::Unbounded;
        }
        let w = x1 - x0;
        let h = y1 - y0;
        if w <= 0.0 || h <= 0.0 {
            Self::Empty
        } else {
            Self::Finite([x0, y0, w, h])
        }
    }

    pub fn union(self, other: Self) -> Self {
        match (self, other) {
            (Self::Unbounded, _) | (_, Self::Unbounded) => Self::Unbounded,
            (Self::Empty, rhs) => rhs,
            (lhs, Self::Empty) => lhs,
            (Self::Finite([ax, ay, aw, ah]), Self::Finite([bx, by, bw, bh])) => {
                let x0 = ax.min(bx);
                let y0 = ay.min(by);
                let x1 = (ax + aw).max(bx + bw);
                let y1 = (ay + ah).max(by + bh);
                Self::from_minmax(x0, y0, x1, y1)
            }
        }
    }

    pub fn intersect(self, other: Self) -> Self {
        match (self, other) {
            (Self::Empty, _) | (_, Self::Empty) => Self::Empty,
            (Self::Unbounded, rhs) => rhs,
            (lhs, Self::Unbounded) => lhs,
            (Self::Finite([ax, ay, aw, ah]), Self::Finite([bx, by, bw, bh])) => {
                let x0 = ax.max(bx);
                let y0 = ay.max(by);
                let x1 = (ax + aw).min(bx + bw);
                let y1 = (ay + ah).min(by + bh);
                Self::from_minmax(x0, y0, x1, y1)
            }
        }
    }

    pub fn expand(self, margin: f32) -> Self {
        if !margin.is_finite() {
            return Self::Unbounded;
        }
        let m = margin.max(0.0);
        match self {
            Self::Empty => Self::Empty,
            Self::Unbounded => Self::Unbounded,
            Self::Finite([x, y, w, h]) => Self::from_rect([x - m, y - m, w + m * 2.0, h + m * 2.0]),
        }
    }

    pub fn translate(self, dx: f32, dy: f32) -> Self {
        if !dx.is_finite() || !dy.is_finite() {
            return Self::Unbounded;
        }
        match self {
            Self::Empty => Self::Empty,
            Self::Unbounded => Self::Unbounded,
            Self::Finite([x, y, w, h]) => Self::from_rect([x + dx, y + dy, w, h]),
        }
    }

    pub fn intersects(self, other: Self) -> bool {
        !matches!(self.intersect(other), Self::Empty)
    }
}

bitflags::bitflags! {
    /// Static dependency and content flags computed once when recording a [`Picture`].
    #[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
    pub struct PictureFlags: u16 {
        const HAS_TEXT              = 1 << 0;
        const HAS_IMAGES            = 1 << 1;
        const HAS_SHADER            = 1 << 2;
        const READS_BACKDROP        = 1 << 3;
        const HAS_NON_SRCOVER_BLEND = 1 << 4;
        const HAS_DYNAMIC_TEXTURE   = 1 << 5;
        const HAS_COMPLEX_TRANSFORM = 1 << 6;
        const UNBOUNDED             = 1 << 7;
    }
}

/// Static raster-cache metadata derived once in [`Picture::new`].
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct PictureCacheMeta {
    pub bounds: PaintBounds,
    pub cost: u32,
    pub flags: PictureFlags,
}

impl PictureCacheMeta {
    /// Strict Phase-1 cache whitelist: static geometry, shadows, static text with
    /// known ink bounds, and image-free static canvases only.
    pub const fn is_phase1_cacheable(self) -> bool {
        matches!(self.bounds, PaintBounds::Finite(_))
            && !self.flags.intersects(
                PictureFlags::HAS_IMAGES
                    .union(PictureFlags::HAS_SHADER)
                    .union(PictureFlags::READS_BACKDROP)
                    .union(PictureFlags::HAS_NON_SRCOVER_BLEND)
                    .union(PictureFlags::HAS_DYNAMIC_TEXTURE)
                    .union(PictureFlags::HAS_COMPLEX_TRANSFORM)
                    .union(PictureFlags::UNBOUNDED),
            )
    }
}

/// Distinguishes a node’s own picture from its child picture.
pub const SELF_PICTURE: u64 = 1 << 63;

/// Identity of one picture. Child pictures use a boundary node id.
/// A node's own commands use a different id so the two do not share a slot.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct PictureId(pub u64);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct LayerId(pub u32);

/// Changed layer addresses in the old and new snapshots of one scene.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SceneDelta {
    pub base_epoch: u64,
    pub removed_or_changed: Arc<[LayerId]>,
    pub inserted_or_changed: Arc<[LayerId]>,
    pub changes: SceneChanges,
}

/// Work required to install the new checkpoint.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SceneChanges {
    LayerValues,
    Pictures(Arc<[PictureUpdate]>),
    Topology,
}

/// A replacement in the checkpoint's picture array.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PictureUpdate {
    pub index: usize,
    pub id: PictureId,
}

/// A rectangle whose presentation can change independently of its picture.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RetainedRect {
    pub bounds: [f32; 4],
    pub radius: f32,
    pub corners: Option<super::CornerShape>,
    pub color: [u8; 4],
    pub stroke_width: f32,
    pub stroke_color: [u8; 4],
    pub stroke_style: StrokeLineStyle,
}

/// Structural invariant violation discovered in a [`LayerTree`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LayerTreeError {
    OutOfBoundsLayer(LayerId),
    Cycle(LayerId),
}

impl std::fmt::Display for LayerTreeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::OutOfBoundsLayer(id) => write!(f, "layer {} is out of bounds", id.0),
            Self::Cycle(id) => write!(f, "cycle detected at layer {}", id.0),
        }
    }
}

impl std::error::Error for LayerTreeError {}

#[derive(Clone, Debug, PartialEq)]
pub struct LayerTree {
    pub hidden_image_demands: Vec<HiddenImageDemand>,
    pub layers: Vec<Layer>,
    pub pictures: Vec<Arc<Picture>>,
    pub tracks: Arc<[super::CompositorTrack]>,
    pub programs: Arc<[super::CompositorProgram]>,
    pub scroll_programs: Arc<[super::CompositorScrollProgram]>,
    pub shader_uniforms:
        FxHashMap<LayerId, [Option<f32>; super::MAX_SHADER_UNIFORM_BYTES / size_of::<f32>()]>,
    pub root: LayerId,
    pub epoch: u64,
    /// Programs in the session that recorded this tree.
    pub shader_programs: Arc<[ShaderProgram]>,
    /// Declarative offscreen 2D canvases rendered before main scene playback.
    pub offscreen_canvases: Arc<[super::OffscreenCanvasSpec]>,
}

/// Decode demand for a laid-out image omitted solely because of its opacity.
#[derive(Clone, Debug, PartialEq)]
pub struct HiddenImageDemand {
    pub source: Arc<str>,
    pub required: bool,
    pub extent: Option<[f32; 2]>,
}

impl LayerTree {
    pub fn empty() -> Self {
        Self {
            hidden_image_demands: Vec::new(),
            layers: Vec::new(),
            pictures: Vec::new(),
            tracks: Arc::default(),
            programs: Arc::default(),
            scroll_programs: Arc::default(),
            shader_uniforms: FxHashMap::default(),
            root: LayerId(0),
            epoch: 0,
            shader_programs: Arc::from([]),
            offscreen_canvases: Arc::from([]),
        }
    }

    pub fn picture(&self, id: PictureId) -> Option<&Picture> {
        self.pictures
            .iter()
            .find(|picture| picture.id == id)
            .map(Arc::as_ref)
    }

    /// Resolves a program within this snapshot's session.
    pub fn shader_program(&self, id: ShaderProgramId) -> Option<&ShaderProgram> {
        self.shader_programs.iter().find(|program| program.id == id)
    }

    /// Returns whether one of the pictures uses an effect driven by the frame clock.
    pub fn has_animated_effects(&self) -> bool {
        self.shader_programs.iter().any(|program| program.animated)
            && self.pictures.iter().any(|picture| {
                picture.commands().iter().any(|command| {
                    matches!(command, Command::ShaderEffect { shader, .. }
                        if self.shader_program(*shader).is_some_and(|program| program.animated))
                })
            })
    }

    /// Returns whether any picture samples a texture from a same-device producer.
    pub fn has_gpu_views(&self) -> bool {
        self.pictures.iter().any(|picture| {
            picture
                .images()
                .iter()
                .any(|(source, _)| source.starts_with(image::GPU_VIEW_TEXTURE_PREFIX))
        })
    }

    /// Returns whether drawing may change on vsync without a new UI tree.
    pub fn has_renderer_work(&self) -> bool {
        self.has_animated_effects() || self.has_gpu_views()
    }

    /// Returns an `O(1)` lookup table mapping [`PictureId`] to its index in `self.pictures`.
    pub fn picture_index(&self) -> FxHashMap<PictureId, usize> {
        self.pictures
            .iter()
            .enumerate()
            .map(|(index, picture)| (picture.id, index))
            .collect()
    }

    /// Validates that every reachable layer link stays in bounds and is acyclic.
    pub fn validate_topology(&self) -> Result<(), LayerTreeError> {
        self.collect_picture_scales().map(|_| ())
    }

    fn collect_picture_scales(&self) -> Result<FxHashMap<PictureId, f32>, LayerTreeError> {
        if self.layers.is_empty() {
            return Ok(FxHashMap::default());
        }
        let mut scales = FxHashMap::<PictureId, f32>::default();
        let mut pending = vec![(self.root, 1.0_f32)];
        let mut visited = vec![false; self.layers.len()];
        while let Some((id, scale)) = pending.pop() {
            let Some(layer) = self.layers.get(id.0 as usize) else {
                return Err(LayerTreeError::OutOfBoundsLayer(id));
            };
            if std::mem::replace(&mut visited[id.0 as usize], true) {
                return Err(LayerTreeError::Cycle(id));
            }
            if let Some(next) = layer.next {
                pending.push((next, scale));
            }
            let scale = match layer.kind {
                LayerKind::Transform {
                    scale_x, scale_y, ..
                } => scale * scale_x.abs().max(scale_y.abs()).max(1.0),
                LayerKind::TransformMatrix { matrix, .. } => {
                    let sx = matrix[0].hypot(matrix[1]);
                    let sy = matrix[4].hypot(matrix[5]);
                    scale * sx.max(sy).max(1.0)
                }
                LayerKind::Picture { picture } => {
                    scales
                        .entry(picture)
                        .and_modify(|value| *value = value.max(scale))
                        .or_insert(scale);
                    scale
                }
                _ => scale,
            };
            if let Some(child) = layer.first_child {
                pending.push((child, scale));
            }
        }
        Ok(scales)
    }

    /// Destination sizes in scene points for sources that can be decoded smaller.
    /// Canvas, shaders and pixel-addressed images require the original source.
    pub fn image_decode_extents(&self) -> HashMap<Arc<str>, [f32; 2]> {
        if self.layers.is_empty() {
            return self
                .hidden_image_extents()
                .into_iter()
                .filter_map(|(source, extent)| extent.map(|extent| (source, extent)))
                .collect();
        }
        let Ok(scales) = self.collect_picture_scales() else {
            return HashMap::new();
        };
        let mut extents = self.hidden_image_extents();
        for picture in &self.pictures {
            let Some(&scale) = scales.get(&picture.id) else {
                continue;
            };
            let can_resize = !picture.commands.iter().any(|command| {
                matches!(
                    command, Command::PushTransform { scale_x, scale_y, .. }
                    if scale_x.abs() > 1.0 || scale_y.abs() > 1.0
                ) || matches!(command, Command::PushTransformMatrix { .. })
            });
            for command in &*picture.commands {
                for (source, _) in image::uses(command) {
                    let size = match command {
                        Command::Image {
                            w: width,
                            h: height,
                            mode,
                            ..
                        } if can_resize
                            && !mode.needs_natural_size()
                            && width.is_finite()
                            && height.is_finite()
                            && *width > 0.0
                            && *height > 0.0 =>
                        {
                            Some([width * scale, height * scale])
                        }
                        _ => None,
                    };
                    merge_extent(&mut extents, source, size);
                }
            }
        }
        extents
            .into_iter()
            .filter_map(|(key, extent)| extent.map(|extent| (key, extent)))
            .collect()
    }

    fn hidden_image_extents(&self) -> HashMap<Arc<str>, Option<[f32; 2]>> {
        let mut extents = HashMap::new();
        for demand in &self.hidden_image_demands {
            merge_extent(&mut extents, &demand.source, demand.extent);
        }
        extents
    }

    /// Image sources that will be drawn into some picture, including ones a
    /// viewport clip would drop from a flattened list.
    pub fn image_requirements(&self) -> Vec<(Arc<str>, bool)> {
        image::dedup(
            self.pictures
                .iter()
                .flat_map(|picture| {
                    picture
                        .images()
                        .iter()
                        .filter(|(source, _)| !image::is_inline_source(source))
                        .map(|(source, required)| (source, *required))
                })
                .chain(
                    self.hidden_image_demands
                        .iter()
                        .map(|demand| (&demand.source, demand.required)),
                ),
        )
    }
}

fn merge_extent(
    extents: &mut HashMap<Arc<str>, Option<[f32; 2]>>,
    source: &Arc<str>,
    size: Option<[f32; 2]>,
) {
    extents
        .entry(Arc::clone(source))
        .and_modify(|existing| {
            *existing = existing
                .zip(size)
                .map(|([a, b], [c, d])| [a.max(c), b.max(d)]);
        })
        .or_insert(size);
}

#[derive(Clone, Debug, PartialEq)]
pub struct Layer {
    pub kind: LayerKind,
    pub parent: Option<LayerId>,
    pub first_child: Option<LayerId>,
    pub next: Option<LayerId>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum LayerKind {
    Paint(RetainedRect),
    /// A solid background with a premultiplied linear color.
    Fill {
        bounds: [f32; 4],
        radius: f32,
        corners: Option<super::CornerShape>,
        color: [f32; 4],
    },
    Offset {
        x: f32,
        y: f32,
    },
    Transform {
        translate_x: f32,
        translate_y: f32,
        rotate_rad: f32,
        scale_x: f32,
        scale_y: f32,
    },
    /// Row-vector 4x4 matrix in scene-point coordinates (supports skew, rotateX/Y, perspective).
    TransformMatrix {
        matrix: [f32; 16],
        backface_hidden: bool,
    },
    Clip {
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        corner_radius: f32,
    },
    CornerClip {
        bounds: [f32; 4],
        corners: super::CornerShape,
    },
    /// CSS `clip-path: inset(...)` clipping self + children (distinct from `CornerClip` for `LayerKey`).
    ClipPath {
        bounds: [f32; 4],
        corners: super::CornerShape,
    },
    /// CSS `clip-path: circle/ellipse/polygon/path(...)` clipping self + children.
    PathClip {
        origin: [f32; 2],
        path: CanvasPath,
    },
    Opacity {
        alpha: u8,
        x: f32,
        y: f32,
        w: f32,
        h: f32,
    },
    Blur {
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        sigma: f32,
    },
    ColorFilter {
        bounds: Option<[f32; 4]>,
        matrix: Arc<ColorMatrix>,
    },
    DropShadow {
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        shadows: Arc<[DropShadow]>,
    },
    BackdropBlur {
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        sigma: f32,
    },
    BackdropMaterial {
        bounds: [f32; 4],
        corners: Option<super::CornerShape>,
        material: Arc<BackdropMaterial>,
    },
    Blend {
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        mode: BlendMode,
    },
    Mask {
        bounds: [f32; 4],
        gradients: Arc<[Gradient]>,
    },
    Picture {
        picture: PictureId,
    },
    /// A native view interleaves the pictures before and after this node.
    PlatformView {
        node: u64,
        bounds: [f32; 4],
    },
}

#[derive(Clone, Debug, PartialEq)]
pub struct Picture {
    pub id: PictureId,
    pub generation: u64,
    /// Where the picture's local origin sits before this node's own scroll offset.
    /// `(0, 0)` means the commands are already in the parent layer's space.
    pub origin: (f32, f32),
    commands: Arc<[Command]>,
    images: Vec<(Arc<str>, bool)>,
    meta: PictureCacheMeta,
}

impl Picture {
    pub fn new(
        id: PictureId,
        generation: u64,
        origin: (f32, f32),
        commands: Arc<[Command]>,
    ) -> Self {
        let images = image::requirements(commands.iter());
        let meta = compute_picture_meta(&commands, &images);
        Self {
            id,
            generation,
            origin,
            commands,
            images,
            meta,
        }
    }

    pub fn commands(&self) -> &Arc<[Command]> {
        &self.commands
    }

    pub fn images(&self) -> &[(Arc<str>, bool)] {
        &self.images
    }

    pub fn bounds(&self) -> PaintBounds {
        self.meta.bounds
    }

    pub fn cache_meta(&self) -> PictureCacheMeta {
        self.meta
    }
}

fn rect_with_shadows_bounds(
    rect: [f32; 4],
    stroke_width: f32,
    shadow: Option<super::Shadow>,
    box_shadows: &[BoxShadow],
) -> PaintBounds {
    let base = PaintBounds::from_rect(rect);
    let mut out = if stroke_width.is_finite() && stroke_width > 0.0 {
        base.expand(stroke_width * 0.5 + 1.0)
    } else {
        base
    };
    if let Some(sh) = shadow
        && sh.color[3] > 0
        && sh.elevation.is_finite()
        && sh.elevation > 0.0
    {
        let sigma = sh.elevation * 0.5;
        let dy = sh.elevation * 0.25;
        out = out.union(base.translate(0.0, dy).expand((sigma * 3.0).ceil() + 1.0));
    }
    for sh in box_shadows {
        if sh.inset || sh.color[3] == 0 {
            continue;
        }
        let spread = if sh.spread.is_finite() {
            sh.spread.max(0.0)
        } else {
            return PaintBounds::Unbounded;
        };
        let blur = if sh.blur_sigma.is_finite() {
            (sh.blur_sigma.max(0.0) * 3.0).ceil() + 1.0
        } else {
            return PaintBounds::Unbounded;
        };
        out = out.union(
            base.translate(sh.offset[0], sh.offset[1])
                .expand(spread + blur),
        );
    }
    out
}

fn compute_picture_meta(commands: &[Command], images: &[(Arc<str>, bool)]) -> PictureCacheMeta {
    enum ScopeKind {
        Plain,
        Clip(PaintBounds),
        Translate(f32, f32),
        Blur(f32),
        DropShadow(Arc<[DropShadow]>),
        Complex,
    }
    struct ScopeFrame {
        kind: ScopeKind,
        bounds: PaintBounds,
    }

    let mut flags = PictureFlags::empty();
    let mut cost = 0u32;
    if !images.is_empty() {
        flags.insert(PictureFlags::HAS_IMAGES);
        for (source, _) in images {
            if source.starts_with(image::GPU_VIEW_TEXTURE_PREFIX)
                || source.starts_with(image::EXTERNAL_TEXTURE_PREFIX)
                || source.starts_with(image::OFFSCREEN_TEXTURE_PREFIX)
            {
                flags.insert(PictureFlags::HAS_DYNAMIC_TEXTURE);
            }
        }
    }

    let mut stack = vec![ScopeFrame {
        kind: ScopeKind::Plain,
        bounds: PaintBounds::Empty,
    }];

    for cmd in commands {
        match cmd {
            Command::Fill { .. } => {
                flags.insert(PictureFlags::UNBOUNDED);
                cost = cost.saturating_add(1);
                if let Some(top) = stack.last_mut() {
                    top.bounds = PaintBounds::Unbounded;
                }
            }
            Command::Rect {
                x,
                y,
                w,
                h,
                stroke_width,
                shadow,
                box_shadows,
                ..
            } => {
                let b =
                    rect_with_shadows_bounds([*x, *y, *w, *h], *stroke_width, *shadow, box_shadows);
                cost = cost.saturating_add(if shadow.is_some() || !box_shadows.is_empty() {
                    6
                } else {
                    1
                });
                if let Some(top) = stack.last_mut() {
                    top.bounds = top.bounds.union(b);
                }
            }
            Command::ShapedRect { bounds, paint, .. } => {
                let b = rect_with_shadows_bounds(
                    *bounds,
                    paint.stroke_width,
                    paint.shadow,
                    &paint.box_shadows,
                );
                cost = cost.saturating_add(
                    if paint.shadow.is_some() || !paint.box_shadows.is_empty() {
                        6
                    } else {
                        1
                    },
                );
                if let Some(top) = stack.last_mut() {
                    top.bounds = top.bounds.union(b);
                }
            }
            Command::BorderRect {
                bounds, borders, ..
            } => {
                let max_w = borders.widths.iter().copied().fold(0.0_f32, f32::max);
                let b = PaintBounds::from_rect(*bounds).expand(if max_w.is_finite() {
                    max_w.max(0.0) * 0.5 + 1.0
                } else {
                    f32::INFINITY
                });
                cost = cost.saturating_add(1);
                if let Some(top) = stack.last_mut() {
                    top.bounds = top.bounds.union(b);
                }
            }
            Command::Text {
                x,
                y,
                shaped,
                shadow,
                ..
            } => {
                flags.insert(PictureFlags::HAS_TEXT);
                cost = cost.saturating_add(4);
                if let Some(para) = shaped
                    && !para.is_empty()
                {
                    let base = para.ink_bounds.translate(*x, *y);
                    let mut b = base;
                    if let Some(sh) = shadow
                        && sh.color[3] > 0
                    {
                        let blur = if sh.blur_sigma.is_finite() {
                            (sh.blur_sigma.max(0.0) * 3.0).ceil() + 1.0
                        } else {
                            f32::INFINITY
                        };
                        b = b.union(base.translate(sh.offset[0], sh.offset[1]).expand(blur));
                    }
                    if let Some(top) = stack.last_mut() {
                        top.bounds = top.bounds.union(b);
                    }
                }
            }
            Command::Image {
                x, y, w, h, source, ..
            } => {
                flags.insert(PictureFlags::HAS_IMAGES);
                if source.starts_with(image::GPU_VIEW_TEXTURE_PREFIX)
                    || source.starts_with(image::EXTERNAL_TEXTURE_PREFIX)
                    || source.starts_with(image::OFFSCREEN_TEXTURE_PREFIX)
                {
                    flags.insert(PictureFlags::HAS_DYNAMIC_TEXTURE);
                }
                cost = cost.saturating_add(2);
                if let Some(top) = stack.last_mut() {
                    top.bounds = top.bounds.union(PaintBounds::from_rect([*x, *y, *w, *h]));
                }
            }
            Command::Canvas {
                x,
                y,
                width,
                height,
                list,
            } => {
                cost = cost.saturating_add(6);
                if list.ops().iter().any(|op| matches!(op, CanvasOp::Text(_))) {
                    flags.insert(PictureFlags::HAS_TEXT);
                }
                if list.ops().iter().any(|op| matches!(op, CanvasOp::Image(_))) {
                    flags.insert(PictureFlags::HAS_IMAGES);
                }
                if let Some(top) = stack.last_mut() {
                    top.bounds = top
                        .bounds
                        .union(PaintBounds::from_rect([*x, *y, *width, *height]));
                }
            }
            Command::ShaderEffect {
                bounds, textures, ..
            } => {
                flags.insert(PictureFlags::HAS_SHADER);
                if textures
                    .iter()
                    .any(|tex| tex.as_ref() == super::BACKDROP_TEXTURE)
                {
                    flags.insert(PictureFlags::READS_BACKDROP);
                }
                cost = cost.saturating_add(8);
                if let Some(top) = stack.last_mut() {
                    top.bounds = top.bounds.union(PaintBounds::from_rect(*bounds));
                }
            }
            Command::PushClip { x, y, w, h, .. } => {
                stack.push(ScopeFrame {
                    kind: ScopeKind::Clip(PaintBounds::from_rect([*x, *y, *w, *h])),
                    bounds: PaintBounds::Empty,
                });
            }
            Command::PushCornerClip { bounds, .. } | Command::PushClipPath { bounds, .. } => {
                stack.push(ScopeFrame {
                    kind: ScopeKind::Clip(PaintBounds::from_rect(*bounds)),
                    bounds: PaintBounds::Empty,
                });
            }
            Command::PushPathClip { .. } => {
                stack.push(ScopeFrame {
                    kind: ScopeKind::Plain,
                    bounds: PaintBounds::Empty,
                });
            }
            Command::PushOpacity { .. } | Command::PushColorFilter { .. } => {
                cost = cost.saturating_add(2);
                stack.push(ScopeFrame {
                    kind: ScopeKind::Plain,
                    bounds: PaintBounds::Empty,
                });
            }
            Command::PushMask { bounds, .. } => {
                cost = cost.saturating_add(3);
                stack.push(ScopeFrame {
                    kind: ScopeKind::Clip(PaintBounds::from_rect(*bounds)),
                    bounds: PaintBounds::Empty,
                });
            }
            Command::PushTransform {
                translate_x,
                translate_y,
                rotate_rad,
                scale_x,
                scale_y,
            } => {
                let is_pure_translate = rotate_rad.abs() < 1e-6
                    && (*scale_x - 1.0).abs() < 1e-6
                    && (*scale_y - 1.0).abs() < 1e-6
                    && translate_x.is_finite()
                    && translate_y.is_finite();
                if is_pure_translate {
                    stack.push(ScopeFrame {
                        kind: ScopeKind::Translate(*translate_x, *translate_y),
                        bounds: PaintBounds::Empty,
                    });
                } else {
                    flags.insert(PictureFlags::HAS_COMPLEX_TRANSFORM);
                    stack.push(ScopeFrame {
                        kind: ScopeKind::Complex,
                        bounds: PaintBounds::Empty,
                    });
                }
            }
            Command::PushTransformMatrix { .. } => {
                flags.insert(PictureFlags::HAS_COMPLEX_TRANSFORM);
                stack.push(ScopeFrame {
                    kind: ScopeKind::Complex,
                    bounds: PaintBounds::Empty,
                });
            }
            Command::PushBlur { sigma, .. } => {
                if cmd.pushes_scope() {
                    cost = cost.saturating_add(5);
                    stack.push(ScopeFrame {
                        kind: ScopeKind::Blur(*sigma),
                        bounds: PaintBounds::Empty,
                    });
                }
            }
            Command::PushDropShadow { shadows, .. } => {
                cost = cost.saturating_add(5);
                stack.push(ScopeFrame {
                    kind: ScopeKind::DropShadow(Arc::clone(shadows)),
                    bounds: PaintBounds::Empty,
                });
            }
            Command::PushBackdropBlur { x, y, w, h, .. } => {
                flags.insert(PictureFlags::READS_BACKDROP);
                cost = cost.saturating_add(8);
                stack.push(ScopeFrame {
                    kind: ScopeKind::Clip(PaintBounds::from_rect([*x, *y, *w, *h])),
                    bounds: PaintBounds::from_rect([*x, *y, *w, *h]),
                });
            }
            Command::PushBackdropMaterial { bounds, .. } => {
                flags.insert(PictureFlags::READS_BACKDROP);
                cost = cost.saturating_add(8);
                let rect = PaintBounds::from_rect(*bounds);
                stack.push(ScopeFrame {
                    kind: ScopeKind::Clip(rect),
                    bounds: rect,
                });
            }
            Command::PushBlend { .. } => {
                if cmd.pushes_scope() {
                    flags.insert(PictureFlags::HAS_NON_SRCOVER_BLEND);
                    cost = cost.saturating_add(2);
                    stack.push(ScopeFrame {
                        kind: ScopeKind::Plain,
                        bounds: PaintBounds::Empty,
                    });
                }
            }
            Command::Pop => {
                if stack.len() > 1
                    && let Some(frame) = stack.pop()
                {
                    let resolved = match frame.kind {
                        ScopeKind::Plain => frame.bounds,
                        ScopeKind::Clip(clip) => frame.bounds.intersect(clip),
                        ScopeKind::Translate(tx, ty) => frame.bounds.translate(tx, ty),
                        ScopeKind::Blur(sigma) => frame.bounds.expand((sigma * 3.0).ceil() + 1.0),
                        ScopeKind::DropShadow(shadows) => {
                            let mut out = frame.bounds;
                            for sh in shadows.iter() {
                                if sh.color[3] == 0 {
                                    continue;
                                }
                                let blur = if sh.blur_sigma.is_finite() {
                                    (sh.blur_sigma.max(0.0) * 3.0).ceil() + 1.0
                                } else {
                                    f32::INFINITY
                                };
                                out = out.union(
                                    frame
                                        .bounds
                                        .translate(sh.offset[0], sh.offset[1])
                                        .expand(blur),
                                );
                            }
                            out
                        }
                        ScopeKind::Complex => match frame.bounds {
                            PaintBounds::Empty => PaintBounds::Empty,
                            _ => PaintBounds::Unbounded,
                        },
                    };
                    if let Some(parent) = stack.last_mut() {
                        parent.bounds = parent.bounds.union(resolved);
                    }
                }
            }
        }
    }

    while stack.len() > 1 {
        if let Some(frame) = stack.pop()
            && let Some(parent) = stack.last_mut()
        {
            parent.bounds = parent.bounds.union(frame.bounds);
        }
    }
    let bounds = stack.pop().map_or(PaintBounds::Empty, |f| f.bounds);
    if matches!(bounds, PaintBounds::Unbounded) {
        flags.insert(PictureFlags::UNBOUNDED);
    }
    PictureCacheMeta {
        bounds,
        cost,
        flags,
    }
}

#[cfg(test)]
mod tests {
    use super::{Command, LayerTree, Picture, PictureId};
    use crate::scene::{CanvasBody, CanvasImageRef, CanvasIsolation, CanvasList, ContentMode};
    use std::sync::Arc;

    #[test]
    fn image_requirements_merge_canvas_and_required_picture_images() {
        let shared = Arc::<str>::from("shared.png");
        let canvas_only = Arc::<str>::from("canvas.png");
        let image_only = Arc::<str>::from("image.png");
        let canvas = Command::Canvas {
            x: 0.0,
            y: 0.0,
            width: 10.0,
            height: 10.0,
            list: CanvasList {
                body: Arc::new(CanvasBody {
                    ops: Box::new([]),
                    images: Box::new([
                        CanvasImageRef {
                            source: Arc::clone(&shared),
                        },
                        CanvasImageRef {
                            source: Arc::clone(&canvas_only),
                        },
                    ]),
                    isolation: CanvasIsolation::Shared,
                    bytes: 0,
                }),
            },
        };
        let image = |source, required| Command::Image {
            x: 0.0,
            y: 0.0,
            w: 10.0,
            h: 10.0,
            source,
            mode: ContentMode::Fill,
            natural_size: None,
            tint: None,
            required,
        };
        let first = Arc::new(Picture::new(
            PictureId(1),
            1,
            (0.0, 0.0),
            Arc::new([canvas, image(Arc::clone(&shared), false)]),
        ));
        let second = Arc::new(Picture::new(
            PictureId(2),
            1,
            (0.0, 0.0),
            Arc::new([
                image(Arc::clone(&shared), true),
                image(Arc::clone(&image_only), true),
            ]),
        ));
        assert_eq!(
            first.images(),
            &[
                (Arc::clone(&shared), false),
                (Arc::clone(&canvas_only), false)
            ]
        );
        let tree = LayerTree {
            pictures: vec![first, second],
            ..LayerTree::empty()
        };
        assert_eq!(
            tree.image_requirements(),
            vec![(shared, true), (canvas_only, false), (image_only, true)]
        );
    }

    #[test]
    fn validate_topology_and_picture_index_report_bounds_cycles_and_slots() {
        use super::{Layer, LayerId, LayerKind, LayerTreeError};

        assert_eq!(LayerTree::empty().validate_topology(), Ok(()));

        let valid = LayerTree {
            layers: vec![
                Layer {
                    kind: LayerKind::Offset { x: 0.0, y: 0.0 },
                    parent: None,
                    first_child: Some(LayerId(1)),
                    next: None,
                },
                Layer {
                    kind: LayerKind::Picture {
                        picture: PictureId(7),
                    },
                    parent: Some(LayerId(0)),
                    first_child: None,
                    next: None,
                },
            ],
            pictures: vec![
                Arc::new(Picture::new(PictureId(3), 1, (0.0, 0.0), Arc::from([]))),
                Arc::new(Picture::new(PictureId(7), 1, (0.0, 0.0), Arc::from([]))),
            ],
            ..LayerTree::empty()
        };
        assert_eq!(valid.validate_topology(), Ok(()));
        let index = valid.picture_index();
        assert_eq!(index.get(&PictureId(3)), Some(&0));
        assert_eq!(index.get(&PictureId(7)), Some(&1));

        let oob = LayerTree {
            layers: vec![Layer {
                kind: LayerKind::Offset { x: 0.0, y: 0.0 },
                parent: None,
                first_child: Some(LayerId(5)),
                next: None,
            }],
            ..LayerTree::empty()
        };
        assert_eq!(
            oob.validate_topology(),
            Err(LayerTreeError::OutOfBoundsLayer(LayerId(5)))
        );

        let cyclic = LayerTree {
            layers: vec![Layer {
                kind: LayerKind::Offset { x: 0.0, y: 0.0 },
                parent: None,
                first_child: Some(LayerId(0)),
                next: None,
            }],
            ..LayerTree::empty()
        };
        assert_eq!(
            cyclic.validate_topology(),
            Err(LayerTreeError::Cycle(LayerId(0)))
        );
    }

    #[test]
    fn picture_meta_bounds_and_phase1_whitelist() {
        use super::{PaintBounds, PictureFlags};
        use crate::scene::{
            BackdropMaterial, BlendMode, BoxShadow, Command, RectPaint, ShaderProgramId,
        };

        // Empty picture -> PaintBounds::Empty, not cacheable.
        let empty = Picture::new(PictureId(1), 1, (0.0, 0.0), Arc::from([]));
        assert_eq!(empty.bounds(), PaintBounds::Empty);
        assert!(!empty.cache_meta().is_phase1_cacheable());

        // Rect + BoxShadow expands conservative bounds and is cacheable.
        let rect_shadow = RectPaint {
            color: [10, 20, 30, 255],
            box_shadows: Arc::from([BoxShadow {
                offset: [4.0, 6.0],
                blur_sigma: 3.0,
                spread: 2.0,
                color: [0, 0, 0, 128],
                inset: false,
            }]),
            ..Default::default()
        }
        .command([10.0, 20.0, 40.0, 30.0], 4.0, None);
        let pic = Picture::new(PictureId(2), 1, (0.0, 0.0), Arc::from([rect_shadow]));
        let meta = pic.cache_meta();
        assert!(meta.is_phase1_cacheable());
        assert_eq!(meta.flags, PictureFlags::empty());
        let PaintBounds::Finite(b) = meta.bounds else {
            panic!("expected finite bounds for rect+shadow");
        };
        assert!(b[0] < 10.0 && b[1] < 20.0);
        assert!(b[0] + b[2] > 50.0 && b[1] + b[3] > 50.0);

        // Fill -> Unbounded -> rejected from Phase 1 cache.
        let fill_pic = Picture::new(
            PictureId(3),
            1,
            (0.0, 0.0),
            Arc::from([Command::Fill {
                color: [255, 0, 0, 255],
            }]),
        );
        assert_eq!(fill_pic.bounds(), PaintBounds::Unbounded);
        assert!(
            fill_pic
                .cache_meta()
                .flags
                .contains(PictureFlags::UNBOUNDED)
        );
        assert!(!fill_pic.cache_meta().is_phase1_cacheable());

        // Image -> HAS_IMAGES -> rejected from Phase 1 cache.
        let img_pic = Picture::new(
            PictureId(4),
            1,
            (0.0, 0.0),
            Arc::from([Command::Image {
                x: 0.0,
                y: 0.0,
                w: 32.0,
                h: 32.0,
                source: Arc::from("https://example.com/a.png"),
                mode: ContentMode::Fill,
                natural_size: None,
                tint: None,
                required: false,
            }]),
        );
        assert!(
            img_pic
                .cache_meta()
                .flags
                .contains(PictureFlags::HAS_IMAGES)
        );
        assert!(!img_pic.cache_meta().is_phase1_cacheable());

        // ShaderEffect -> HAS_SHADER -> rejected.
        let shader_pic = Picture::new(
            PictureId(5),
            1,
            (0.0, 0.0),
            Arc::from([Command::ShaderEffect {
                bounds: [0.0, 0.0, 50.0, 50.0],
                shader: ShaderProgramId(1),
                uniforms: Arc::from([]),
                textures: Arc::from([]),
            }]),
        );
        assert!(
            shader_pic
                .cache_meta()
                .flags
                .contains(PictureFlags::HAS_SHADER)
        );
        assert!(!shader_pic.cache_meta().is_phase1_cacheable());

        // PushBackdropBlur / PushBackdropMaterial -> READS_BACKDROP -> rejected.
        let backdrop_pic = Picture::new(
            PictureId(6),
            1,
            (0.0, 0.0),
            Arc::from([
                Command::PushBackdropMaterial {
                    bounds: [0.0, 0.0, 40.0, 40.0],
                    corners: None,
                    material: Arc::new(BackdropMaterial {
                        sigma: 10.0,
                        saturation: 1.0,
                        brightness: 1.0,
                        tint: [1.0, 1.0, 1.0, 0.2],
                        taper: 0.0,
                    }),
                },
                Command::Pop,
            ]),
        );
        assert!(
            backdrop_pic
                .cache_meta()
                .flags
                .contains(PictureFlags::READS_BACKDROP)
        );
        assert!(!backdrop_pic.cache_meta().is_phase1_cacheable());

        // Non-SrcOver PushBlend -> rejected.
        let mul_pic = Picture::new(
            PictureId(7),
            1,
            (0.0, 0.0),
            Arc::from([
                Command::PushBlend {
                    x: 0.0,
                    y: 0.0,
                    w: 20.0,
                    h: 20.0,
                    mode: BlendMode::Multiply,
                },
                RectPaint {
                    color: [255, 0, 0, 255],
                    ..Default::default()
                }
                .command([0.0, 0.0, 20.0, 20.0], 0.0, None),
                Command::Pop,
            ]),
        );
        assert!(
            mul_pic
                .cache_meta()
                .flags
                .contains(PictureFlags::HAS_NON_SRCOVER_BLEND)
        );
        assert!(!mul_pic.cache_meta().is_phase1_cacheable());

        // Rotation PushTransform -> HAS_COMPLEX_TRANSFORM -> rejected.
        let rot_pic = Picture::new(
            PictureId(8),
            1,
            (0.0, 0.0),
            Arc::from([
                Command::PushTransform {
                    translate_x: 0.0,
                    translate_y: 0.0,
                    rotate_rad: 0.5,
                    scale_x: 1.0,
                    scale_y: 1.0,
                },
                RectPaint {
                    color: [255, 0, 0, 255],
                    ..Default::default()
                }
                .command([0.0, 0.0, 20.0, 20.0], 0.0, None),
                Command::Pop,
            ]),
        );
        assert!(
            rot_pic
                .cache_meta()
                .flags
                .contains(PictureFlags::HAS_COMPLEX_TRANSFORM)
        );
        assert!(!rot_pic.cache_meta().is_phase1_cacheable());
    }
}
