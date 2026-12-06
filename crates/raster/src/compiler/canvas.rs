//! Canvas command replay and path tessellation during picture compilation.

use std::sync::Arc;

use rayon::prelude::{IntoParallelRefIterator, ParallelIterator};

use engine::scene::{
    CanvasBrush, CanvasComposite, CanvasImageOp, CanvasIsolation, CanvasList, CanvasOp,
    CanvasTextOp, LineCap, LineJoin,
};

use super::{
    ClipMesh, ClipPathKey, ClipShape, Compiler, Draw, Effect, PictureBounds, RunPaint,
    append_glyphs, compose, mesh_bounds, positive_box, scale_color, solid_rect,
};
use crate::batch::{
    self, Brush, ImageInstance, Mesh, MeshFringe, MeshVertex, StrokeInstance, pack_canvas_gradient,
};
use crate::color::linear_premultiplied;
use crate::pipelines::BlendKey;
use crate::status::Status;
use crate::textures::Load;

use super::path::{PreparedPath, prepare_asset, prepare_path};

enum CanvasGeometry {
    Local(PreparedPath),
    Asset(Arc<super::Tessellation>),
}

fn prepare_geometry(
    op: &CanvasOp,
    tolerance: f32,
    transform: super::Affine,
    scale: f32,
) -> Result<Option<CanvasGeometry>, Status> {
    match op {
        CanvasOp::Vector {
            asset,
            transform: local,
            paint,
            ..
        } if matches!(paint.brush, CanvasBrush::Color(_))
            && paint.composite == CanvasComposite::SourceOver =>
        {
            prepare_asset(asset, compose(transform, *local), scale)
                .map(CanvasGeometry::Asset)
                .map(Some)
        }
        CanvasOp::Fill { path, paint } | CanvasOp::Vector { path, paint, .. } => {
            let direct =
                (paint.composite == CanvasComposite::SourceOver).then_some((transform, scale));
            prepare_path(path, tolerance, direct)
                .map(CanvasGeometry::Local)
                .map(Some)
        }
        CanvasOp::Clip { path } if !path.verbs.is_empty() => prepare_path(path, tolerance, None)
            .map(CanvasGeometry::Local)
            .map(Some),
        _ => Ok(None),
    }
}

impl Compiler<'_> {
    pub(super) fn canvas(
        &mut self,
        x: f32,
        y: f32,
        width: f32,
        height: f32,
        list: &CanvasList,
    ) -> Result<(), Status> {
        if list.ops().is_empty() || !positive_box(x, y, width, height) {
            return Ok(());
        }
        let entry = self.stack.len();
        let isolated = list.isolation() == CanvasIsolation::Isolated;
        if isolated {
            self.push_effect(Effect::Isolation, 1.0, 0.0, None);
        }
        self.push_clip(x, y, width, height, 0.0, None);
        self.push_transform(x, y, 0.0, 1.0, 1.0);
        let floor = self.stack.len();
        let ops = list.ops();
        let tolerance = self.tessellation_tolerance();
        let transform = self.current().transform;
        let scale = self.point_scale;
        let geometry = |op| prepare_geometry(op, tolerance, transform, scale);
        if let Some(pool) = self.pool.filter(|_| crate::prepare::path_count(ops) >= 16) {
            let prepared: Vec<_> = pool.install(|| ops.par_iter().map(geometry).collect());
            for (op, buffers) in ops.iter().zip(prepared) {
                self.canvas_op(op, floor, buffers?)?;
            }
        } else {
            for op in ops {
                self.canvas_op(op, floor, geometry(op)?)?;
            }
        }
        self.stack.truncate(entry);
        self.boundary();
        Ok(())
    }

    fn mesh(
        &mut self,
        brush: Brush,
        composite: CanvasComposite,
        prepared: PreparedPath,
    ) -> Result<Mesh, Status> {
        let PreparedPath { buffers, fringe } = prepared;
        let bounds = mesh_bounds(&buffers.vertices);
        let paint_slot = self.mesh_paint_slot;
        self.mesh_paint_slot = paint_slot.checked_add(1).ok_or(Status::BadScene)?;
        let indices = self.append_mesh(buffers, paint_slot, false)?;
        let fringe = fringe
            .map(|(geometry, axes)| {
                Ok(MeshFringe {
                    indices: self.append_mesh(geometry, paint_slot, true)?,
                    axes,
                })
            })
            .transpose()?;
        Ok(Mesh {
            buffer: Arc::clone(&self.meshes),
            indices,
            paint_slot,
            fringe,
            bounds,
            brush,
            composite,
        })
    }

    /// Keep the cached tessellation in asset space and write its instances into
    /// contiguous picture geometry in painter order.
    fn vector_mesh(
        &mut self,
        asset: &super::Tessellation,
        transform: super::Affine,
        brush: Brush,
        composite: CanvasComposite,
    ) -> Result<Mesh, Status> {
        let base = u32::try_from(self.vertices.len()).map_err(|_| Status::BadScene)?;
        let start = u32::try_from(self.indices.len()).map_err(|_| Status::BadScene)?;
        let paint_slot = self.mesh_paint_slot;
        self.mesh_paint_slot = paint_slot.checked_add(1).ok_or(Status::BadScene)?;
        for &index in &asset.indices {
            self.indices
                .push(base.checked_add(index).ok_or(Status::BadScene)?);
        }
        let end = u32::try_from(self.indices.len()).map_err(|_| Status::BadScene)?;
        let bounds = mesh_bounds(&asset.vertices);
        let bounds = match PictureBounds::rect(bounds).transform(transform) {
            PictureBounds::Rect(bounds) => bounds,
            _ => [0.0; 4],
        };
        self.vertices
            .extend(asset.vertices.iter().map(|&[x, y, coverage]| {
                let (x, y) = super::apply(transform, x, y);
                MeshVertex {
                    position: [x, y, coverage],
                    paint_slot,
                }
            }));
        Ok(Mesh {
            buffer: Arc::clone(&self.meshes),
            indices: start..end,
            paint_slot,
            fringe: None,
            bounds,
            brush,
            composite,
        })
    }

    fn append_mesh(
        &mut self,
        geometry: super::Tessellation,
        paint_slot: u32,
        fringe: bool,
    ) -> Result<std::ops::Range<u32>, Status> {
        let base = u32::try_from(self.vertices.len()).map_err(|_| Status::BadScene)?;
        let indices = if fringe {
            &mut self.fringe_indices
        } else {
            &mut self.indices
        };
        let start = u32::try_from(indices.len()).map_err(|_| Status::BadScene)?;
        for index in geometry.indices {
            indices.push(base.checked_add(index).ok_or(Status::BadScene)?);
        }
        let end = u32::try_from(indices.len()).map_err(|_| Status::BadScene)?;
        self.vertices
            .extend(geometry.vertices.into_iter().map(|position| MeshVertex {
                position,
                paint_slot,
            }));
        Ok(start..end)
    }

    fn canvas_op(
        &mut self,
        op: &CanvasOp,
        floor: usize,
        buffers: Option<CanvasGeometry>,
    ) -> Result<(), Status> {
        match op {
            CanvasOp::Save => {
                self.stack.push(self.current().clone());
                self.boundary();
            }
            CanvasOp::Restore => {
                if self.stack.len() > floor {
                    self.pop();
                }
            }
            CanvasOp::Clip { path } => {
                let transform = self.current().transform;
                if path.verbs.is_empty() {
                    let clip = &mut self.current_mut().clip;
                    clip.scissor = Some([0.0; 4]);
                    clip.hard_scissor = Some([0.0; 4]);
                } else {
                    let Some(CanvasGeometry::Local(geometry)) = buffers else {
                        return Err(Status::BadScene);
                    };
                    let mesh = self.mesh(
                        Brush::Solid([1.0; 4]),
                        CanvasComposite::SourceOver,
                        geometry,
                    )?;
                    let key = ClipPathKey::new(path, self.tessellation_tolerance());
                    Arc::make_mut(&mut self.current_mut().clip.shapes).push(ClipShape {
                        rect: mesh.bounds,
                        radius: 0.0,
                        corners: None,
                        transform,
                        mesh: Some(Arc::new(ClipMesh { mesh, key })),
                    });
                }
                self.boundary();
            }
            CanvasOp::Fill { paint, .. } | CanvasOp::Vector { paint, .. } => {
                let brush = match &paint.brush {
                    CanvasBrush::Color(color) => {
                        Brush::Solid(linear_premultiplied(*color, paint.alpha).unwrap_or([0.0; 4]))
                    }
                    gradient => Brush::Gradient(
                        pack_canvas_gradient(gradient, paint.alpha).ok_or(Status::BadScene)?,
                    ),
                };
                let mesh = match (op, buffers) {
                    (CanvasOp::Vector { transform, .. }, Some(CanvasGeometry::Asset(asset))) => {
                        self.vector_mesh(&asset, *transform, brush, paint.composite)?
                    }
                    (_, Some(CanvasGeometry::Local(geometry))) => {
                        self.mesh(brush, paint.composite, geometry)?
                    }
                    _ => return Err(Status::BadScene),
                };
                let isolated = paint.composite == CanvasComposite::Multiply
                    && self.push_canvas_composite(paint.composite);
                if !mesh.indices.is_empty() {
                    self.push_draw(Draw::Mesh(mesh));
                }
                if isolated {
                    self.pop();
                }
            }
            CanvasOp::SolidRect {
                bounds,
                radius,
                color,
                alpha,
            } => {
                let [x, y, w, h] = *bounds;
                if positive_box(x, y, w, h)
                    && let Some(color) = linear_premultiplied(*color, *alpha)
                {
                    let mut instance = solid_rect(*bounds, color);
                    instance.radius = radius.clamp(0.0, w.min(h) * 0.5);
                    self.push_rects([instance], None, BlendKey::SrcOver);
                }
            }
            CanvasOp::RectBatch {
                bounds,
                radius,
                color,
                alpha,
            } => {
                if let Some(color) = linear_premultiplied(*color, *alpha) {
                    let instances = bounds.iter().copied().filter_map(|rect| {
                        let [x, y, w, h] = rect;
                        if !positive_box(x, y, w, h) {
                            return None;
                        }
                        let mut instance = solid_rect(rect, color);
                        instance.radius = radius.clamp(0.0, w.min(h) * 0.5);
                        Some(instance)
                    });
                    self.push_rects(instances, None, BlendKey::SrcOver);
                }
            }
            CanvasOp::StrokeSegments { .. } => self.canvas_strokes(op)?,
            CanvasOp::Text(text) => self.canvas_text(text),
            CanvasOp::Image(image) => self.canvas_image(image)?,
            CanvasOp::Clear { x, y, w, h, ctm } => {
                let mut state = self.current().clone();
                state.transform = compose(state.transform, *ctm);
                self.stack.push(state);
                self.push_rects(
                    [solid_rect([*x, *y, *w, *h], [1.0; 4])],
                    None,
                    BlendKey::DstOut,
                );
                self.pop();
            }
        }
        Ok(())
    }

    fn canvas_strokes(&mut self, op: &CanvasOp) -> Result<(), Status> {
        let CanvasOp::StrokeSegments {
            points,
            polyline,
            closed,
            width,
            cap,
            join,
            miter_limit,
            dash,
            paint,
        } = op
        else {
            return Err(Status::BadScene);
        };
        if paint.composite != CanvasComposite::SourceOver {
            return Err(Status::BadScene);
        }
        let (color, gradient) = match &paint.brush {
            CanvasBrush::Color(rgba) => {
                let Some(color) = linear_premultiplied(*rgba, paint.alpha) else {
                    return Ok(());
                };
                (color, None)
            }
            gradient => {
                let Some(gradient) = pack_canvas_gradient(gradient, paint.alpha) else {
                    return Ok(());
                };
                ([1.0; 4], Some(gradient))
            }
        };
        if points.len() < 2 || *width <= 0.0 {
            return Ok(());
        }
        let color = color.map(|channel| half::f16::from_f32(channel).to_bits());
        let cap = match cap {
            LineCap::Butt => 0,
            LineCap::Round => 1,
            LineCap::Square => 2,
        };
        let join = match join {
            LineJoin::Miter => 0,
            LineJoin::Round => 1,
            LineJoin::Bevel => 2,
        };
        let point_count = points.len();
        let segments = if *polyline {
            point_count - usize::from(!closed)
        } else {
            point_count / 2
        };
        let endpoints = |index: usize| {
            if *polyline {
                (points[index], points[(index + 1) % point_count])
            } else {
                (points[index * 2], points[index * 2 + 1])
            }
        };
        let vector = |index| {
            let (a, b) = endpoints(index);
            let delta = [b[0] - a[0], b[1] - a[1]];
            let length = delta[0].hypot(delta[1]);
            if length > 0.0 && length.is_finite() {
                ([delta[0] / length, delta[1] / length], length)
            } else {
                ([0.0; 2], 0.0)
            }
        };
        let bisector = |before: [f32; 2], after: [f32; 2]| {
            let [x, y] = [before[0] + after[0], before[1] + after[1]];
            let length = x.hypot(y);
            if length > 1e-5 {
                [x / length, y / length]
            } else {
                [0.0; 2]
            }
        };
        let mut instances = Vec::with_capacity(segments);
        let mut bounds = PictureBounds::Empty;
        let mut arc = 0.0;
        let period = dash.map_or(0.0, |dash| dash.on + dash.off);
        let half_width = 0.5 * width;
        let miter_limit = miter_limit.max(1.0);
        for index in 0..segments {
            let (start, end) = endpoints(index);
            let (direction, length) = vector(index);
            if length <= 0.0 {
                continue;
            }
            let previous = if *polyline && (index > 0 || *closed) {
                bisector(vector((index + segments - 1) % segments).0, direction)
            } else {
                [0.0; 2]
            };
            let next = if *polyline && (index + 1 < segments || *closed) {
                bisector(direction, vector((index + 1) % segments).0)
            } else {
                [0.0; 2]
            };
            let extent = half_width
                * if join == 0 && *polyline {
                    miter_limit
                } else {
                    1.5
                };
            bounds = bounds.union(PictureBounds::rect([
                start[0].min(end[0]) - extent,
                start[1].min(end[1]) - extent,
                (end[0] - start[0]).abs() + extent * 2.0,
                (end[1] - start[1]).abs() + extent * 2.0,
            ]));
            instances.push(StrokeInstance {
                start,
                end,
                half_width,
                arc_offset: if *polyline { arc } else { 0.0 }
                    + dash.map_or(0.0, |dash| dash.offset),
                dash_period: period,
                dash_on: dash.map_or(0.0, |dash| dash.on),
                previous,
                next,
                color,
                flags: cap | join << 2,
                miter_limit,
            });
            if period > 0.0 {
                arc = (arc + length).rem_euclid(period);
            }
        }
        if !instances.is_empty() {
            self.push_draw(Draw::Strokes {
                instances,
                bounds,
                gradient,
            });
        }
        Ok(())
    }

    fn canvas_text(&mut self, text: &CanvasTextOp) {
        if let Some(shaped) = &text.shaped {
            let Some(paint) = canvas_brush(&text.paint.brush, text.paint.alpha, 1.0) else {
                return;
            };
            let isolated = self.push_canvas_composite(text.paint.composite);
            let mut state = self.current().clone();
            let squeeze = [
                text.compress,
                0.0,
                0.0,
                1.0,
                text.anchor_x * (1.0 - text.compress),
                0.0,
            ];
            let transform = compose(state.transform, compose(text.ctm, squeeze));
            let translation = text.compress == 1.0
                && text.ctm[..4] == super::IDENTITY[..4]
                && paint.gradient.is_none();
            let transformed = !translation && state.transform != transform;
            if transformed {
                state.transform = transform;
                self.stack.push(state);
            }
            let mut glyphs = Vec::new();
            for run in &shaped.runs {
                let (x, y) = if translation {
                    (text.x + text.ctm[4], text.y + text.ctm[5])
                } else {
                    (text.x, text.y)
                };
                let ink_extent = self.face_ink_extent(&run.face, &run.normalized_coords);
                append_glyphs(&mut glyphs, run, x, y, &paint, ink_extent);
            }
            if !glyphs.is_empty() {
                self.push_draw(Draw::Glyphs(super::GlyphRun::new(glyphs)));
            }
            if transformed {
                self.pop();
            }
            if isolated {
                self.pop();
            }
        }
    }

    fn canvas_image(&mut self, image: &CanvasImageOp) -> Result<(), Status> {
        let load = (self.load)(&image.source);
        match load {
            Load::Ready {
                width: tex_w,
                height: tex_h,
                ..
            } => {
                let Some((rect, uv)) = canvas_image_sample(image, tex_w, tex_h) else {
                    return Ok(());
                };
                let blend = BlendKey::from_mode(batch::canvas_composite(image.composite));
                let isolated = blend.is_none() && self.push_canvas_composite(image.composite);
                let mut state = self.current().clone();
                state.transform = compose(state.transform, image.ctm);
                self.stack.push(state);
                let alpha = f32::from(image.alpha) / 255.0;
                self.remember_image(&image.source, false);
                self.push_draw(Draw::Images {
                    source: Arc::clone(&image.source),
                    blend: blend.unwrap_or_default(),
                    instances: vec![ImageInstance {
                        rect,
                        uv,
                        color: [alpha, alpha, alpha, alpha],
                        flags: batch::IMAGE_BASE_LEVEL
                            | if image.smoothing {
                                0
                            } else {
                                batch::IMAGE_NEAREST
                            },
                    }],
                });
                self.pop();
                if isolated {
                    self.pop();
                }
            }
            Load::Missing => {
                if !image
                    .source
                    .starts_with(engine::scene::image::EXTERNAL_TEXTURE_PREFIX)
                {
                    self.waiting.push(Arc::clone(&image.source));
                }
            }
            Load::Empty => self.waiting.push(Arc::clone(&image.source)),
            Load::Failed => return Err(Status::BadScene),
        }
        Ok(())
    }
}

fn canvas_brush(brush: &CanvasBrush, alpha: u8, opacity: f32) -> Option<RunPaint> {
    let coverage = crate::color::coverage_alpha(alpha, opacity);
    match brush {
        CanvasBrush::Color(color) => Some(RunPaint {
            solid: linear_premultiplied(*color, alpha)?,
            gradient: None,
        })
        .map(|mut paint| {
            paint.solid = scale_color(paint.solid, opacity);
            paint
        }),
        gradient => {
            let packed = pack_canvas_gradient(gradient, alpha)?;
            let solid = [0.0, 0.0, 0.0, coverage];
            Some(RunPaint {
                solid,
                gradient: Some(Arc::new(packed)),
            })
        }
    }
}

fn canvas_image_sample(
    image: &CanvasImageOp,
    width: f32,
    height: f32,
) -> Option<([f32; 4], [f32; 4])> {
    let [x, y, w, h] = image.src.unwrap_or([0.0, 0.0, width, height]);
    let [dw, dh] = [image.w.unwrap_or(w), image.h.unwrap_or(h)];
    if !positive_box(x, y, w, h) || !positive_box(image.x, image.y, dw, dh) {
        return None;
    }
    let left = x.max(0.0);
    let top = y.max(0.0);
    let right = (x + w).min(width);
    let bottom = (y + h).min(height);
    if right <= left || bottom <= top {
        return None;
    }
    let rect = [
        image.x + (left - x) * dw / w,
        image.y + (top - y) * dh / h,
        (right - left) * dw / w,
        (bottom - top) * dh / h,
    ];
    let uv = [left / width, top / height, right / width, bottom / height];
    Some((rect, uv))
}
