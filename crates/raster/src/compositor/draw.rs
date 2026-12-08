//! Ordered draw dispatch and adjacent batches.

use std::slice::Iter;

use engine::scene::{CanvasComposite, LayerId};

use super::{Coverage, Frame, Image, ImageSource, canvas::Meshes};
use crate::Status;
use crate::arena::{Extra, FrameArena, PaintPage};
use crate::batch::{self, ImageInstance, RectInstance, RectVertex};
use crate::compiler::{self, Affine, Draw, GlyphRun, IDENTITY, PictureBounds, RectRun};
use crate::pipelines::{BlendKey, PipelineKind, ViewUniform};

type Draws<'a> = Iter<'a, Draw>;

impl Frame<'_> {
    pub(super) fn draws(
        &mut self,
        layer: LayerId,
        target: &Image,
        transform: Affine,
        clip: &Coverage,
        draws: &[Draw],
    ) -> Result<(), Status> {
        let mut draws = draws.iter();
        while let Some((draw, rest)) = draws.as_slice().split_first() {
            draws = rest.iter();
            match draw {
                Draw::Rects(run) => self.draw_rect_runs(target, transform, clip, run, &mut draws),
                Draw::Fill(color) => self.draw_fill(target, clip, *color),
                Draw::Glyphs(glyphs) => {
                    self.draw_glyph_runs(target, transform, clip, glyphs, &mut draws)
                }
                Draw::Images {
                    source,
                    instances,
                    blend,
                } => self.draw_image_runs(
                    target,
                    transform,
                    clip,
                    (source, instances),
                    *blend,
                    &mut draws,
                ),
                Draw::ShaderEffect {
                    bounds,
                    shader,
                    uniforms,
                    textures,
                } => self.shader_effect(
                    target,
                    transform,
                    clip,
                    *bounds,
                    *shader,
                    uniforms,
                    textures,
                    self.scene.shader_uniforms.get(&layer),
                ),
                Draw::Mesh(mesh) => {
                    let count = if mesh.composite == CanvasComposite::SourceOver {
                        rest.iter()
                            .take_while(|draw| {
                                matches!(draw, Draw::Mesh(next)
                            if next.composite == mesh.composite)
                            })
                            .count()
                    } else {
                        0
                    };
                    draws = rest[count..].iter();
                    self.meshes(target, transform, clip, Meshes::new(mesh, &rest[..count]))
                }
                Draw::Strokes {
                    instances,
                    gradient,
                    bounds,
                } => {
                    self.track_main_bounds(
                        target,
                        clip.scissor,
                        bounds.transform(transform).expand(2.0 / self.scene.scale),
                    );
                    self.read_mask(target, clip);
                    let mask = self.mask_group(clip);
                    let (page, brush) = if let Some(gradient) = gradient {
                        let mut rect = compiler::solid_rect([0.0; 4], [1.0; 4]);
                        super::set_rect_gradient(&mut rect, gradient);
                        let stops = self.stops(&gradient.stops)?;
                        let (page, index) =
                            self.paint(stops, rect.extra(FrameArena::stop_index(stops)))?;
                        (page, (index + 1) as f32)
                    } else {
                        let stops = self.stops(&[])?;
                        (self.paint(stops, None)?.0, 0.0)
                    };
                    let mut view = self.geometry_view(target, transform, clip, brush);
                    // The stroke shader owns z=0 vertices and uses the unused z column
                    // to evaluate both sides of each join in framebuffer coordinates.
                    view.transform[2][0] = target.size[0] as f32;
                    view.transform[2][1] = target.size[1] as f32;
                    self.record_instances(
                        target,
                        view,
                        clip.scissor,
                        PipelineKind::Stroke,
                        BlendKey::SrcOver,
                        Extra::Paint(page),
                        mask,
                        None,
                        instances,
                        6,
                    )
                }
            }?;
        }
        Ok(())
    }

    fn draw_glyph_runs(
        &mut self,
        target: &Image,
        transform: Affine,
        clip: &Coverage,
        run: &GlyphRun,
        draws: &mut Draws<'_>,
    ) -> Result<(), Status> {
        let visible = self.local_scissor(target, transform, clip);
        let unbounded = std::cell::Cell::new(0u32);
        let next = std::iter::from_fn(|| {
            let Draw::Glyphs(glyphs) = draws.as_slice().first()? else {
                return None;
            };
            draws.next();
            Some(glyphs)
        });
        let glyphs = std::iter::once(run)
            .chain(next)
            .filter(|run| {
                let keep =
                    visible.is_none_or(|clip| run.bounds.clip(clip) != PictureBounds::Empty);
                if keep && matches!(run.bounds, PictureBounds::Unbounded) {
                    unbounded.set(unbounded.get().saturating_add(1));
                }
                keep
            })
            .flat_map(|run| &run.glyphs);
        let result = self.glyphs(target, transform, clip, glyphs, 1.0);
        self.compositor.render_stats.unbounded_glyph_runs = self
            .compositor
            .render_stats
            .unbounded_glyph_runs
            .saturating_add(unbounded.get());
        result
    }

    fn draw_rect_runs(
        &mut self,
        target: &Image,
        transform: Affine,
        clip: &Coverage,
        run: &RectRun,
        draws: &mut Draws<'_>,
    ) -> Result<(), Status> {
        let blend = run.blend;
        let mut first = Some(run);
        let runs = std::iter::from_fn(|| {
            if first.is_some() {
                return first.take();
            }
            let Draw::Rects(next) = draws.as_slice().first()? else {
                return None;
            };
            if next.blend != blend {
                return None;
            }
            draws.next();
            Some(next)
        });
        let visible = self.local_scissor(target, transform, clip);
        self.prepared_rects(
            target,
            transform,
            clip,
            blend,
            runs.filter(|run| {
                visible.is_none_or(|clip| run.bounds.clip(clip) != PictureBounds::Empty)
            }),
        )
    }

    fn local_scissor(
        &self,
        target: &Image,
        transform: Affine,
        clip: &Coverage,
    ) -> Option<[f32; 4]> {
        if transform[..4] != IDENTITY[..4] {
            return None;
        }
        let [x, y, w, h] = clip.scissor.unwrap_or_else(|| self.target_area(target));
        let scale = self.scene.scale;
        // Keep the antialiasing fringe and snapped glyph origins inside the test.
        let margin = 2.0 / scale;
        Some([
            x as f32 / scale - transform[4] - margin,
            y as f32 / scale - transform[5] - margin,
            w as f32 / scale + 2.0 * margin,
            h as f32 / scale + 2.0 * margin,
        ])
    }

    fn draw_fill(
        &mut self,
        target: &Image,
        clip: &Coverage,
        color: [f32; 4],
    ) -> Result<(), Status> {
        if clip.mask.is_none()
            && clip.scissor.is_none()
            && clip.count == 0
            && if target.view == self.main {
                self.main_pass.is_none()
            } else {
                self.pending.is_none()
            }
            && let Some(clear) = self.clear_color(&target.view)
            && (clear.a == 0.0 || color[3] == 1.0)
        {
            *clear = wgpu::Color {
                r: color[0].into(),
                g: color[1].into(),
                b: color[2].into(),
                a: color[3].into(),
            };
            return Ok(());
        }
        let scale = self.scene.scale;
        let rect = compiler::solid_rect(
            [
                0.0,
                0.0,
                self.size[0] as f32 / scale,
                self.size[1] as f32 / scale,
            ],
            color,
        );
        self.rects(target, IDENTITY, clip, &[rect], &[])
    }

    fn draw_image_runs(
        &mut self,
        target: &Image,
        transform: Affine,
        clip: &Coverage,
        (source, instances): (&str, &[ImageInstance]),
        blend: BlendKey,
        draws: &mut Draws<'_>,
    ) -> Result<(), Status> {
        let next = std::iter::from_fn(|| {
            if let Some(Draw::Images {
                source: next_source,
                instances,
                blend: next_blend,
            }) = draws.as_slice().first()
                && next_source.as_ref() == source
                && *next_blend == blend
            {
                let instances = instances.as_slice();
                draws.next();
                Some(instances)
            } else {
                None
            }
        });
        if let Some(image) = self.scene.textures.get(source) {
            self.images(
                target,
                transform,
                clip,
                instances.iter().chain(next.flatten()),
                ImageSource::External(image),
                blend,
                1.0,
            )?;
        }
        Ok(())
    }

    pub(super) fn rects(
        &mut self,
        target: &Image,
        transform: Affine,
        clip: &Coverage,
        rects: &[RectInstance],
        stops: &[[f32; 4]],
    ) -> Result<(), Status> {
        self.rect_batch_from_paint(target, transform, clip, (rects, stops), 1.0)
    }

    fn prepared_rects<'a>(
        &mut self,
        target: &Image,
        transform: Affine,
        clip: &Coverage,
        blend: BlendKey,
        runs: impl IntoIterator<Item = &'a RectRun>,
    ) -> Result<(), Status> {
        let view = self.rect_view(target, transform, clip, blend);
        let mut batch = std::mem::take(&mut self.compositor.rect_scratch);
        let mut addresses = std::mem::take(&mut self.compositor.paint_scratch);
        let result = (|| {
            let mut active: Option<PaintPage> = None;
            for run in runs {
                if let Some(id) = run.resident_id {
                    if let Some(previous) = active.take() {
                        self.rect_batch(target, clip, view, previous, &batch, blend)?;
                        batch.clear();
                    }
                    self.static_rects(target, clip, view, run, id)?;
                    continue;
                }
                let stops = self.stops(run.stops())?;
                let empty = self.paint(stops, None)?;
                addresses.clear();
                addresses.resize(run.paints.len(), None);
                for &vertex in &run.vertices {
                    let (page, index) = if vertex.paint == u32::MAX {
                        if active.is_some_and(|page| page.same_bindings(empty.0)) {
                            (active.unwrap_or(empty.0), u32::MAX)
                        } else {
                            empty
                        }
                    } else {
                        let offset = vertex.paint as usize;
                        if let Some(address) = addresses[offset] {
                            address
                        } else {
                            let mut paint = run.paints[offset];
                            paint.gradient[1] = FrameArena::stop_index(stops);
                            let address = if self.gpu.caps.paint_storage {
                                self.compositor
                                    .arena
                                    .compiled_paint(self.gpu, stops, paint)?
                            } else {
                                self.paint(stops, Some(paint))?
                            };
                            addresses[offset] = Some(address);
                            address
                        }
                    };
                    if let Some(previous) = active
                        && !page.same_bindings(previous)
                    {
                        self.rect_batch(target, clip, view, previous, &batch, blend)?;
                        batch.clear();
                    }
                    active = Some(page);
                    batch.push(RectVertex {
                        paint: index,
                        ..vertex
                    });
                }
            }
            if let Some(page) = active {
                self.rect_batch(target, clip, view, page, &batch, blend)?;
            }
            Ok(())
        })();
        batch.clear();
        self.compositor.rect_scratch = batch;
        addresses.clear();
        self.compositor.paint_scratch = addresses;
        result
    }

    fn static_rects(
        &mut self,
        target: &Image,
        clip: &Coverage,
        view: ViewUniform,
        run: &RectRun,
        id: u64,
    ) -> Result<(), Status> {
        let stops = self.stops(&[])?;
        let (paint, _) = self.paint(stops, None)?;
        let Some(slice) = self
            .compositor
            .arena
            .resident_rects(self.gpu, id, &run.vertices)?
        else {
            return self.rect_batch(target, clip, view, paint, &run.vertices, run.blend);
        };
        self.read_mask(target, clip);
        let solid = run.solid_only;
        let kind = self.rect_pipeline(target, clip, &[], run.blend, solid);
        let extra = if solid {
            Extra::None
        } else {
            Extra::Paint(paint)
        };
        let mask = self.mask_group(clip);
        self.track_rects(target, clip, view, &run.vertices);
        self.record_resident_instances(
            target,
            view,
            clip.scissor,
            kind,
            run.blend,
            extra,
            mask,
            None,
            slice,
            run.vertices.len(),
        )
    }

    fn rect_view(
        &mut self,
        target: &Image,
        transform: Affine,
        clip: &Coverage,
        blend: BlendKey,
    ) -> ViewUniform {
        let dither =
            target.view == self.root && target.format.is_srgb() && blend == BlendKey::SrcOver;
        self.geometry_view(target, transform, clip, f32::from(dither))
    }

    pub(super) fn rect_batch_from_paint(
        &mut self,
        target: &Image,
        transform: Affine,
        clip: &Coverage,
        (rects, stops): (&[RectInstance], &[[f32; 4]]),
        opacity: f32,
    ) -> Result<(), Status> {
        let blend = BlendKey::SrcOver;
        let view = self.rect_view(target, transform, clip, blend);
        let mut batch = std::mem::take(&mut self.compositor.rect_scratch);
        let result = (|| {
            let mut active = None;
            let stops = self.stops(stops)?;
            for rect in rects {
                let (page, index) = self.paint(stops, rect.extra(FrameArena::stop_index(stops)))?;
                if let Some(previous) = active
                    && !page.same_bindings(previous)
                {
                    self.rect_batch(target, clip, view, previous, &batch, blend)?;
                    batch.clear();
                }
                active = Some(page);
                let mut vertex = rect.vertex(index);
                vertex.opacity *= opacity;
                batch.push(vertex);
            }
            if let Some(page) = active {
                self.rect_batch(target, clip, view, page, &batch, blend)?;
            }
            Ok(())
        })();
        batch.clear();
        self.compositor.rect_scratch = batch;
        result
    }

    pub(super) fn clear_rect(&mut self, target: &Image, scissor: [u32; 4]) -> Result<(), Status> {
        let blend = BlendKey::DstOut;
        let clip = Coverage {
            scissor: Some(scissor),
            ..Coverage::default()
        };
        let view = self.rect_view(target, IDENTITY, &clip, blend);
        let scale = self.scene.scale;
        let rect = compiler::solid_rect(
            [
                -1.0,
                -1.0,
                self.size[0] as f32 / scale + 2.0,
                self.size[1] as f32 / scale + 2.0,
            ],
            [0.0, 0.0, 0.0, 1.0],
        );
        let stops = self.stops(&[])?;
        let (page, index) = self.paint(stops, None)?;
        self.rect_batch(target, &clip, view, page, &[rect.vertex(index)], blend)
    }

    fn rect_batch(
        &mut self,
        target: &Image,
        clip: &Coverage,
        view: ViewUniform,
        page: PaintPage,
        vertices: &[RectVertex],
        blend: BlendKey,
    ) -> Result<(), Status> {
        self.track_rects(target, clip, view, vertices);
        for run in batch::rect_pipeline_runs(vertices) {
            let solid = run
                .iter()
                .all(|rect| rect.shape[2] == 0.0 && rect.paint == u32::MAX);
            let kind = if batch::is_shadow(&run[0]) {
                shadow_pipeline(run)
            } else {
                self.rect_pipeline(target, clip, run, blend, solid)
            };
            self.read_mask(target, clip);
            let mask = self.mask_group(clip);
            let vertex_count = if batch::is_shadow(&run[0]) { 24 } else { 6 };
            self.record_instances(
                target,
                view,
                clip.scissor,
                kind,
                blend,
                if solid {
                    Extra::None
                } else {
                    Extra::Paint(page)
                },
                mask,
                None,
                run,
                vertex_count,
            )?;
        }
        Ok(())
    }

    fn track_rects(
        &mut self,
        target: &Image,
        clip: &Coverage,
        view: ViewUniform,
        rects: &[RectVertex],
    ) {
        let aa = view.meta[0].max(0.001).recip();
        self.track_instance_rects(
            target,
            clip.scissor,
            view,
            rects
                .iter()
                .map(|rect| (rect.rect, aa + rect.shape[1].abs() * 0.5)),
        );
    }

    pub(super) fn rect_pipeline(
        &self,
        target: &Image,
        clip: &Coverage,
        vertices: &[RectVertex],
        blend: BlendKey,
        solid: bool,
    ) -> PipelineKind {
        let unclipped = clip.count == 0 && clip.mask.is_none();
        if solid {
            return if unclipped {
                PipelineKind::RectSolidUnclipped
            } else {
                PipelineKind::RectSolid
            };
        }
        let dither = target.view == self.root
            && target.format.is_srgb()
            && blend == BlendKey::SrcOver
            && vertices.iter().any(batch::has_gradient);
        match (unclipped, dither) {
            (false, false) => PipelineKind::Rect,
            (true, false) => PipelineKind::RectUnclipped,
            (false, true) => PipelineKind::RectDither,
            (true, true) => PipelineKind::RectDitherUnclipped,
        }
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "an image run carries its source, blend and opacity"
    )]
    pub(super) fn images<'a>(
        &mut self,
        target: &Image,
        transform: Affine,
        clip: &Coverage,
        images: impl IntoIterator<Item = &'a ImageInstance>,
        image: ImageSource<'_>,
        blend: BlendKey,
        opacity: f32,
    ) -> Result<(), Status> {
        let view = self.geometry_view(target, transform, clip, 0.0);
        let mask = self.mask_group(clip);
        let kind = if image.nv12().is_some() {
            PipelineKind::ExternalImage
        } else if clip.count == 0 && clip.mask.is_none() {
            PipelineKind::ImageUnclipped
        } else {
            PipelineKind::Image
        };
        let mut vertices = std::mem::take(&mut self.compositor.image_scratch);
        let result = (|| {
            let mut images = images.into_iter().peekable();
            let vertex = |image_instance: &ImageInstance| {
                let mut vertex =
                    image_instance.vertex(image.premultiplied_srgb(), image.transform_bits());
                if opacity != 1.0 {
                    vertex.color = vertex.color.map(|channel| channel * opacity);
                }
                vertex
            };
            while let Some(first) = images.next() {
                let nearest = first.flags & batch::IMAGE_NEAREST;
                vertices.push(vertex(first));
                while let Some(next) =
                    images.next_if(|next| next.flags & batch::IMAGE_NEAREST == nearest)
                {
                    vertices.push(vertex(next));
                }
                if target.view == self.main
                    && let ImageSource::Pooled(input) = image
                {
                    self.main_inputs.read(input.view.clone());
                }
                self.read_mask(target, clip);
                let material = image.material(self, nearest != 0);
                self.track_instance_rects(
                    target,
                    clip.scissor,
                    view,
                    vertices.iter().map(|vertex| (vertex.rect, 0.0)),
                );
                self.record_instances(
                    target,
                    view,
                    clip.scissor,
                    kind,
                    blend,
                    Extra::None,
                    material,
                    Some(mask.clone()),
                    &vertices,
                    6,
                )?;
                vertices.clear();
            }
            Ok(())
        })();
        vertices.clear();
        self.compositor.image_scratch = vertices;
        result
    }
}

pub(super) fn shadow_pipeline(rects: &[RectVertex]) -> PipelineKind {
    if batch::has_shaped_shadow(rects) {
        PipelineKind::RectShadow
    } else {
        PipelineKind::RectCircularShadow
    }
}
