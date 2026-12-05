//! Draw batches. The compiler turns commands into ordered batches of
//! instance records; the compositor binds textures and encodes them.
//!
//! A batch is one pipeline, one texture set, and one clip state. Adjacent
//! draws with the same key merge so a row of rectangles is one draw call.

use engine::scene::{BlendMode, ColorStop, ContentMode, FillRule, Gradient, PathVerb};

/// A segment with adjacent unit bisectors, or zero vectors at open ends.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, bytemuck::Pod, bytemuck::Zeroable)]
pub struct StrokeInstance {
    pub start: [f32; 2],
    pub end: [f32; 2],
    pub half_width: f32,
    pub arc_offset: f32,
    pub dash_period: f32,
    pub dash_on: f32,
    pub previous: [f32; 2],
    pub next: [f32; 2],
    pub color: [u16; 4],
    pub flags: u32,
    pub miter_limit: f32,
}

const _: () = assert!(size_of::<StrokeInstance>() == 64);

/// Compiled rectangle paint in scene points.
#[derive(Clone, Debug, PartialEq)]
pub struct RectInstance {
    pub rect: [f32; 4],
    pub radius: f32,
    pub corners: Option<engine::scene::CornerShape>,
    pub stroke_width: f32,
    pub kind: u32,
    pub flags: u32,
    pub color: [f32; 4],
    pub stroke_color: [f32; 4],
    pub gradient_a: [f32; 4],
    pub gradient_b: [f32; 4],
    pub shadow: [f32; 4],
}

/// Optional paint fields shared by glyphs, rectangles and mesh brushes.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, bytemuck::Pod, bytemuck::Zeroable)]
pub struct PaintExtra {
    pub geometry: [f32; 4],
    pub gradient: [f32; 4],
    pub shadow: [f32; 4],
    pub stroke: [f32; 4],
    pub corners: [f32; 4],
}

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, bytemuck::Pod, bytemuck::Zeroable)]
pub struct RectVertex {
    pub rect: [f32; 4],
    pub shape: [f32; 4],
    pub color: [f32; 4],
    pub opacity: f32,
    pub paint: u32,
    pub padding: [u32; 2],
}

impl RectInstance {
    pub fn extra(&self, first: f32) -> Option<PaintExtra> {
        let has_gradient = self.flags & RECT_GRADIENT != 0;
        (self.corners.is_some()
            || has_gradient
            || matches!(
                self.kind,
                RECT_STROKE | RECT_FILL_STROKE | RECT_SHADOW | RECT_BORDER_SIDES
            ))
        .then(|| {
            let mut gradient = self.gradient_b;
            gradient[1] = first;
            PaintExtra {
                geometry: self.gradient_a,
                gradient,
                shadow: self.shadow,
                stroke: self.stroke_color,
                corners: self.corners.map_or([0.0; 4], |shape| shape.radii),
            }
        })
    }

    pub fn vertex(&self, paint: u32) -> RectVertex {
        RectVertex {
            rect: self.rect,
            shape: [
                self.radius,
                self.stroke_width,
                self.kind as f32,
                (self.flags
                    | if self.corners.is_some() {
                        RECT_SHAPED
                    } else {
                        0
                    }) as f32,
            ],
            color: self.color,
            opacity: self.gradient_b[3],
            paint,
            padding: [0, self.corners.map_or(0, |shape| shape.curve.to_bits())],
        }
    }
}

pub const RECT_FILL: u32 = 0;
pub const RECT_STROKE: u32 = 1;
pub const RECT_FILL_STROKE: u32 = 2;
pub fn is_shadow(vertex: &RectVertex) -> bool {
    vertex.shape[2] == RECT_SHADOW as f32
}

#[expect(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "shape flags were packed from u32"
)]
pub fn has_gradient(vertex: &RectVertex) -> bool {
    (vertex.shape[3] as u32 & RECT_GRADIENT) != 0
}

pub fn has_shaped_shadow(vertices: &[RectVertex]) -> bool {
    vertices
        .iter()
        .any(|vertex| is_shadow(vertex) && vertex.shape[3] >= RECT_SHAPED as f32)
}

pub fn rect_pipeline_runs(vertices: &[RectVertex]) -> impl Iterator<Item = &[RectVertex]> {
    vertices.chunk_by(|a, b| is_shadow(a) == is_shadow(b))
}

pub const RECT_SHADOW: u32 = 3;
pub const RECT_BORDER_SIDES: u32 = 6;
pub const RECT_GRADIENT: u32 = 1;
pub const RECT_SHAPED: u32 = 2;

#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
pub struct GlyphVertex {
    pub rect: [f32; 4],
    pub uv: [u16; 4],
    pub color: [u16; 4],
    pub flags_and_layer: u32,
    pub paint: u32,
}

const _: () = assert!(size_of::<RectVertex>() == 64);
const _: () = assert!(size_of::<GlyphVertex>() == 40);
pub const PAINT_EXTRA_BYTES: u32 = 80;
const _: () = assert!(size_of::<PaintExtra>() == PAINT_EXTRA_BYTES as usize);

pub const GLYPH_COLOR: u32 = 1;
pub const GLYPH_GRADIENT: u32 = 2;
pub const GLYPH_DECORATION: u32 = 4;
pub const GLYPH_GAMMA: u32 = 8;
pub const GLYPH_TEMPORARY_PAGE: u32 = 32;

#[derive(Clone, Debug, PartialEq)]
pub struct ImageInstance {
    pub rect: [f32; 4],
    pub uv: [f32; 4],
    pub color: [f32; 4],
    pub flags: u32,
}

#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
pub struct ImageVertex {
    pub rect: [f32; 4],
    pub uv: [f32; 4],
    pub color: [f32; 4],
    pub meta: [u32; 4],
}

impl ImageInstance {
    pub fn vertex(&self, premultiplied_srgb: bool, transform_bits: u32) -> ImageVertex {
        let flags = self.flags
            | if premultiplied_srgb {
                IMAGE_PREMULTIPLIED_SRGB
            } else {
                0
            };
        ImageVertex {
            rect: self.rect,
            uv: self.uv,
            color: self.color,
            meta: [flags, 0, transform_bits, 0],
        }
    }
}

pub const IMAGE_NEAREST: u32 = 1;
pub const IMAGE_PREMULTIPLIED_SRGB: u32 = 2;
pub const IMAGE_BASE_LEVEL: u32 = 4;
pub const IMAGE_TINT: u32 = 32;
// This CPU proof is independent of the mip flags in bits 3 and 4.

impl ImageVertex {}

/// Position and coverage with a paint slot local to the compiled picture.
#[repr(C)]
#[derive(Clone, Copy, Debug, bytemuck::Pod, bytemuck::Zeroable)]
pub struct MeshVertex {
    pub position: [f32; 3],
    pub paint_slot: u32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GpuMeshBuffer {
    pub vertices: crate::arena::VertexSlice,
    pub indices: crate::arena::VertexSlice,
}

impl GpuMeshBuffer {
    pub fn upload(
        gpu: &crate::gpu::Gpu,
        vertices: &[MeshVertex],
        indices: &[u32],
    ) -> Result<Self, crate::Status> {
        use crate::{arena::VertexSlice, pipelines};
        gpu.hot_validation(|| {
            Ok(Self {
                vertices: VertexSlice::whole(pipelines::buffer_from(
                    gpu,
                    "mesh vertices",
                    bytemuck::cast_slice(vertices),
                    wgpu::BufferUsages::VERTEX,
                )?),
                indices: VertexSlice::whole(pipelines::buffer_from(
                    gpu,
                    "mesh indices",
                    bytemuck::cast_slice(indices),
                    wgpu::BufferUsages::INDEX,
                )?),
            })
        })
    }
}

#[derive(Debug)]
pub enum MeshBuffer {
    Resident(GpuMeshBuffer),
    Streamed {
        id: u64,
        vertices: Box<[MeshVertex]>,
        indices: Box<[u32]>,
        resident: std::sync::OnceLock<GpuMeshBuffer>,
    },
}

impl PartialEq for MeshBuffer {
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Resident(a), Self::Resident(b)) => a == b,
            (Self::Streamed { id: a, .. }, Self::Streamed { id: b, .. }) => a == b,
            _ => false,
        }
    }
}

impl MeshBuffer {
    pub fn resident(&self) -> Option<&GpuMeshBuffer> {
        match self {
            Self::Resident(buffer) => Some(buffer),
            Self::Streamed { resident, .. } => resident.get(),
        }
    }
}

/// A tessellated path's range in its picture's geometry.
#[derive(Clone, Debug, PartialEq)]
pub struct Mesh {
    pub buffer: std::sync::Arc<std::sync::OnceLock<MeshBuffer>>,
    pub indices: std::ops::Range<u32>,
    pub paint_slot: u32,
    pub fringe: Option<MeshFringe>,
    pub bounds: [f32; 4],
    pub brush: Brush,
    pub composite: engine::scene::CanvasComposite,
}

/// Precomputed coverage geometry keyed by its local-to-pixel linear transform.
#[derive(Clone, Debug, PartialEq)]
pub struct MeshFringe {
    pub indices: std::ops::Range<u32>,
    pub axes: [f32; 4],
}

impl MeshFringe {
    pub fn axes(transform: crate::compiler::Affine, scale: f32) -> [f32; 4] {
        [transform[0], transform[1], transform[2], transform[3]].map(|value| value * scale)
    }
}

/// Brush of a mesh or decoration.
#[derive(Clone, Debug, PartialEq)]
pub enum Brush {
    Solid([f32; 4]),
    Gradient(PackedGradient),
}

impl Brush {
    /// The solid color, or white for a gradient (the shader samples it).
    pub fn solid(&self) -> [f32; 4] {
        match self {
            Self::Solid(color) => *color,
            Self::Gradient(_) => [1.0, 1.0, 1.0, 1.0],
        }
    }
}

/// Gradient geometry shared by every pipeline. `stops` are packed pairs.
#[derive(Clone, Debug, PartialEq)]
pub struct PackedGradient {
    pub kind: u32,
    /// Linear: start xy, end xy. Radial: center xy, rx, ry.
    /// Conical: start xy, end xy. Sweep: center xy, start angle, end angle.
    pub a: [f32; 4],
    pub radial_radii: [f32; 2],
    /// Stop pairs: premultiplied color, `(offset, 0, 0, 0)`.
    pub stops: Vec<[f32; 4]>,
}

pub const GRADIENT_REPEATING: u32 = 8;
pub const INLINE_LINEAR_GRADIENT: u32 = 4;

impl PackedGradient {
    fn new(kind: u32, a: [f32; 4], radial_radii: [f32; 2], stops: Vec<[f32; 4]>) -> Self {
        Self {
            kind,
            a,
            radial_radii,
            stops,
        }
    }

    pub fn geometry_at(&self, [x, y]: [f32; 2]) -> [f32; 4] {
        let [left, top, right, bottom] = self.a;
        if matches!(self.kind & 7, 0 | 3) {
            [left + x, top + y, right + x, bottom + y]
        } else {
            [left + x, top + y, right, bottom]
        }
    }

    pub fn inline_pair(&self) -> Option<[[f32; 4]; 2]> {
        match self.stops.as_slice() {
            [start, start_offset, end, end_offset]
                if self.kind == 0 && start_offset[0] == 0.0 && end_offset[0] == 1.0 =>
            {
                Some([*start, *end])
            }
            _ => None,
        }
    }
}

/// A gradient with its unit-square geometry mapped into scene points.
pub fn pack_gradient(
    gradient: &Gradient,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    alpha: u8,
) -> Option<PackedGradient> {
    let (kind, a, radial_radii, stops) = match gradient {
        Gradient::Linear { start, end, stops } => (
            0,
            [
                x + start[0] * w,
                y + start[1] * h,
                x + end[0] * w,
                y + end[1] * h,
            ],
            [0.0; 2],
            stops,
        ),
        Gradient::Radial {
            center,
            radii,
            repeat,
            stops,
        } => {
            let (kind, repeat_params) = match repeat {
                Some([first, period])
                    if first.is_finite() && period.is_finite() && *period > 0.0 =>
                {
                    (1 | GRADIENT_REPEATING, [*first, *period])
                }
                _ => (1, [0.0; 2]),
            };
            (
                kind,
                [
                    x + center[0] * w,
                    y + center[1] * h,
                    radii[0] * w,
                    radii[1] * h,
                ],
                repeat_params,
                stops,
            )
        }
        Gradient::Sweep {
            center,
            start_angle_rad,
            end_angle_rad,
            stops,
        } => (
            2,
            [
                x + center[0] * w,
                y + center[1] * h,
                *start_angle_rad,
                *end_angle_rad,
            ],
            [0.0; 2],
            stops,
        ),
    };
    Some(PackedGradient::new(
        kind,
        a,
        radial_radii,
        pack_stops(stops, alpha)?,
    ))
}

/// A canvas gradient already in canvas space.
pub fn pack_canvas_gradient(
    brush: &engine::scene::CanvasBrush,
    alpha: u8,
) -> Option<PackedGradient> {
    let (kind, a, radii, stops) = match brush {
        engine::scene::CanvasBrush::Color(color) => {
            let color = crate::color::linear_premultiplied(*color, alpha)?;
            (
                0,
                [0.0; 4],
                [0.0; 2],
                vec![color, [0.0; 4], color, [1.0, 0.0, 0.0, 0.0]],
            )
        }
        engine::scene::CanvasBrush::Linear { start, end, stops } => (
            0,
            [start[0], start[1], end[0], end[1]],
            [0.0; 2],
            pack_stops(stops, alpha)?,
        ),
        engine::scene::CanvasBrush::Radial {
            start,
            start_radius,
            end,
            end_radius,
            stops,
        } => (
            3,
            [start[0], start[1], end[0], end[1]],
            [*start_radius, *end_radius],
            pack_stops(stops, alpha)?,
        ),
        engine::scene::CanvasBrush::Conic {
            center,
            angle,
            stops,
        } => (
            2,
            [center[0], center[1], *angle, *angle + std::f32::consts::TAU],
            [0.0; 2],
            pack_stops(stops, alpha)?,
        ),
    };
    Some(PackedGradient::new(kind, a, radii, stops))
}

/// Stop pairs as the shaders read them.
pub fn pack_stops(stops: &[ColorStop], alpha: u8) -> Option<Vec<[f32; 4]>> {
    if stops.len() < 2 || stops.len() > crate::pipelines::MAX_STOPS {
        return None;
    }
    let mut packed = Vec::with_capacity(stops.len() * 2);
    for stop in stops {
        if !stop.offset.is_finite() {
            return None;
        }
        packed.push(crate::color::gradient_stop(stop, alpha));
        packed.push([stop.offset, 0.0, 0.0, 0.0]);
    }
    Some(packed)
}

type ImageSlice = ([f32; 4], [f32; 4]);

/// Maps a content mode to destination rectangles in scene points and source
/// rectangles in normalized UV. Nine-slice yields up to nine pairs.
pub fn image_slices(
    mode: ContentMode,
    [x, y, w, h]: [f32; 4],
    [tex_w, tex_h]: [f32; 2],
    [source_w, source_h]: [f32; 2],
    natural_size: Option<[f32; 2]>,
) -> Option<Vec<ImageSlice>> {
    let fill = ([x, y, w, h], [0.0, 0.0, 1.0, 1.0]);
    match mode {
        ContentMode::Fill => Some(vec![fill]),
        ContentMode::Fit | ContentMode::Crop | ContentMode::None | ContentMode::ScaleDown => {
            if !(tex_w > 0.0 && tex_h > 0.0 && w > 0.0 && h > 0.0) {
                return Some(Vec::new());
            }
            let natural =
                natural_size.filter(|size| size.iter().all(|v| v.is_finite() && *v > 0.0));
            let [source_w, source_h] = if mode.needs_natural_size() {
                natural.unwrap_or([tex_w, tex_h])
            } else {
                [tex_w, tex_h]
            };
            let scale_w = w / source_w;
            let scale_h = h / source_h;
            let scale = match mode {
                ContentMode::Fit => scale_w.min(scale_h),
                ContentMode::Crop => scale_w.max(scale_h),
                ContentMode::None => 1.0,
                _ => scale_w.min(scale_h).min(1.0),
            };
            let (dw, dh) = (source_w * scale, source_h * scale);
            let (dx, dy) = ((w - dw) * 0.5, (h - dh) * 0.5);
            if dw <= w && dh <= h {
                return Some(vec![([x + dx, y + dy, dw, dh], [0.0, 0.0, 1.0, 1.0])]);
            }
            // Clip the destination to the box and map the visible part back
            // to source UV so the sampler never reads outside the image.
            let left = (-dx / dw).max(0.0);
            let top = (-dy / dh).max(0.0);
            let right = ((w - dx) / dw).min(1.0);
            let bottom = ((h - dy) / dh).min(1.0);
            Some(vec![(
                [x + dx.max(0.0), y + dy.max(0.0), w.min(dw), h.min(dh)],
                [left, top, right, bottom],
            )])
        }
        ContentMode::NineSlice {
            left,
            top,
            right,
            bottom,
        } => {
            if ![left, top, right, bottom, source_w, source_h]
                .into_iter()
                .all(|value| value.is_finite() && value >= 0.0)
                || !w.is_finite()
                || !h.is_finite()
                || source_w <= 0.0
                || source_h <= 0.0
                || left + right > source_w
                || top + bottom > source_h
            {
                return None;
            }
            if w <= 0.0 || h <= 0.0 {
                return Some(Vec::new());
            }
            let sl = left / source_w;
            let st = top / source_h;
            let sr = (source_w - right) / source_w;
            let sb = (source_h - bottom) / source_h;
            let [natural_w, natural_h] = natural_size
                .filter(|size| size.iter().all(|v| v.is_finite() && *v > 0.0))
                .unwrap_or([source_w, source_h]);
            let (scale_x, scale_y) = (natural_w / source_w, natural_h / source_h);
            let (mut left, mut top, mut right, mut bottom) = (
                left * scale_x,
                top * scale_y,
                right * scale_x,
                bottom * scale_y,
            );
            if left + right > w {
                let scale = w / (left + right);
                left *= scale;
                right = w - left;
            }
            if top + bottom > h {
                let scale = h / (top + bottom);
                top *= scale;
                bottom = h - top;
            }
            let xs = [
                (x, left, 0.0, sl),
                (x + left, w - left - right, sl, sr),
                (x + w - right, right, sr, 1.0),
            ];
            let ys = [
                (y, top, 0.0, st),
                (y + top, h - top - bottom, st, sb),
                (y + h - bottom, bottom, sb, 1.0),
            ];
            let mut out = Vec::with_capacity(9);
            for (dy, dh, v0, v1) in ys {
                for (dx, dw, u0, u1) in xs {
                    if dw > 0.0 && dh > 0.0 && u1 > u0 && v1 > v0 {
                        out.push(([dx, dy, dw, dh], [u0, v0, u1, v1]));
                    }
                }
            }
            Some(out)
        }
    }
}

/// Layer blend mapped to the compositor's blend mode index.
pub fn blend_mode(mode: BlendMode) -> u32 {
    match mode {
        BlendMode::SrcOver => 0,
        BlendMode::Multiply => 1,
        BlendMode::Screen => 2,
    }
}

pub fn canvas_composite(mode: engine::scene::CanvasComposite) -> u32 {
    use engine::scene::CanvasComposite as C;
    match mode {
        C::SourceOver => 0,
        C::Multiply => 1,
        C::Screen => 2,
        C::DestinationOver => 3,
        C::DestinationOut => 4,
        C::Lighter => 5,
        C::Xor => 6,
    }
}

/// Build a lyon path from recorded verbs.
pub fn tessellation_path(verbs: &[PathVerb]) -> lyon_path::Path {
    let mut builder = lyon_path::Path::builder();
    let point = |x: f32, y: f32| lyon_geom::Point::new(x, y);
    let mut open = false;
    for verb in verbs {
        match *verb {
            PathVerb::Move(x, y) => {
                if open {
                    builder.end(false);
                }
                builder.begin(point(x, y));
                open = true;
            }
            PathVerb::Line(x, y) => {
                if !open {
                    builder.begin(point(x, y));
                    open = true;
                } else {
                    builder.line_to(point(x, y));
                }
            }
            PathVerb::Quad(cx, cy, x, y) => {
                if !open {
                    builder.begin(point(cx, cy));
                    open = true;
                }
                builder.quadratic_bezier_to(point(cx, cy), point(x, y));
            }
            PathVerb::Cubic(c1x, c1y, c2x, c2y, x, y) => {
                if !open {
                    builder.begin(point(c1x, c1y));
                    open = true;
                }
                builder.cubic_bezier_to(point(c1x, c1y), point(c2x, c2y), point(x, y));
            }
            PathVerb::Close => {
                if open {
                    builder.end(true);
                    open = false;
                }
            }
        }
    }
    if open {
        builder.end(false);
    }
    builder.build()
}

pub fn lyon_fill_rule(rule: FillRule) -> lyon_tessellation::FillRule {
    match rule {
        FillRule::NonZero => lyon_tessellation::FillRule::NonZero,
        FillRule::EvenOdd => lyon_tessellation::FillRule::EvenOdd,
    }
}
