//! Canvas Lyon meshes, direct coverage fringes, and on-demand MSAA.

use super::{
    Coverage, DrawPipeline, Frame, Image, ImageSource, intersect_pixels, pass_timestamps,
    set_rect_gradient, single,
};
use crate::Status;
use crate::arena::{Address, Extra, FrameArena};
use crate::batch::{self, ImageInstance, Mesh, PaintExtra};
use crate::compiler::{self, Affine, Draw, IDENTITY, PictureBounds};
use crate::gpu::{Gpu, command_allocations};
use crate::pipelines::{BlendKey, PipelineKind, Target};
use crate::profiler::GpuPassKind;
use std::sync::Arc;

struct CanvasTarget {
    area: [u32; 4],
    resolved: Image,
    multisample: Option<Image>,
    mask_target: bool,
}

/// Frame-local coverage for independent SourceOver meshes in the main pass.
pub(super) struct CanvasAtlas {
    resolved: Image,
    multisample: Option<Image>,
    commands: super::DrawList,
    draws: u32,
    shelf: AtlasShelf,
}

#[derive(Default)]
pub(super) struct AtlasShelf {
    x: u32,
    y: u32,
    height: u32,
}

impl AtlasShelf {
    pub(super) fn place(
        &mut self,
        [w, h]: [u32; 2],
        [width, height]: [u32; 2],
    ) -> Option<[u32; 4]> {
        let (x, y, shelf_height) = if self.x + width <= w {
            (self.x, self.y, self.height)
        } else {
            (0, self.y + self.height, 0)
        };
        if width > w || y + height > h {
            return None;
        }
        self.x = x + width;
        self.y = y;
        self.height = shelf_height.max(height);
        Some([x, y, width, height])
    }
}

/// A contiguous batch in the compiler's draw list, or a clip's single mesh.
#[derive(Clone, Copy)]
pub(super) struct Meshes<'a> {
    first: Option<&'a Mesh>,
    rest: &'a [Draw],
}

impl<'a> Meshes<'a> {
    pub(super) fn new(first: &'a Mesh, rest: &'a [Draw]) -> Self {
        Self {
            first: Some(first),
            rest,
        }
    }

    fn slice(self, range: std::ops::Range<usize>) -> Self {
        let prefix = usize::from(self.first.is_some());
        Self {
            first: if range.start == 0 && range.end > 0 {
                self.first
            } else {
                None
            },
            rest: &self.rest[range.start.saturating_sub(prefix)..range.end.saturating_sub(prefix)],
        }
    }

    fn len(self) -> usize {
        usize::from(self.first.is_some()) + self.rest.len()
    }

    fn iter(self) -> impl DoubleEndedIterator<Item = &'a Mesh> + Clone {
        self.first
            .into_iter()
            .chain(self.rest.iter().filter_map(|draw| match draw {
                Draw::Mesh(mesh) => Some(mesh),
                _ => None,
            }))
    }
}

struct CanvasMeshRun<'a> {
    first: &'a Mesh,
    stop_page: Address,
    indices: std::ops::Range<u32>,
    paints: smallvec::SmallVec<[PaintExtra; 8]>,
}

impl<'a> CanvasMeshRun<'a> {
    // The GLES fallback exposes 128 paint entries per page.
    const MAX_PAINTS: usize = 128;

    fn new(mesh: &'a Mesh, stops: Address, indices: std::ops::Range<u32>) -> Self {
        Self {
            first: mesh,
            stop_page: stops,
            indices,
            paints: smallvec::SmallVec::new(),
        }
    }

    fn extends(&self, mesh: &Mesh, stops: Address, first_index: u32) -> bool {
        self.paints.len() < Self::MAX_PAINTS
            && Arc::ptr_eq(&self.first.buffer, &mesh.buffer)
            && self.indices.end == first_index
            && self.stop_page.same_slab(stops)
            && mesh
                .paint_slot
                .checked_sub(self.first.paint_slot)
                .and_then(|index| usize::try_from(index).ok())
                == Some(self.paints.len())
    }
}

impl Frame<'_> {
    pub(super) fn meshes(
        &mut self,
        target: &Image,
        transform: Affine,
        clip: &Coverage,
        meshes: Meshes<'_>,
    ) -> Result<(), Status> {
        if clip.count != 0 || clip.mask.is_some() || target.format == wgpu::TextureFormat::R8Unorm {
            return self.meshes_msaa(target, transform, clip, meshes);
        }
        let axes = batch::MeshFringe::axes(transform, self.scene.scale);
        let mut pending = 0;
        let mut view = None;
        let mut run: Option<CanvasMeshRun<'_>> = None;
        for (index, mesh) in meshes.iter().enumerate() {
            let Some(fringe) = mesh.fringe.as_ref().filter(|fringe| fringe.axes == axes) else {
                continue;
            };
            if pending != index {
                if let Some(previous) = run.take() {
                    self.direct_mesh(target, clip, view.ok_or(Status::BadScene)?, previous)?;
                }
                self.meshes_msaa(target, transform, clip, meshes.slice(pending..index))?;
            }
            pending = index + 1;
            let address = if let Some(address) = view {
                address
            } else {
                let address = self.transform(target, transform, clip)?;
                view = Some(address);
                address
            };
            let (stops, paint) = self.canvas_paint(&mesh.brush)?;
            if run
                .as_ref()
                .is_some_and(|run| !run.extends(mesh, stops, fringe.indices.start))
                && let Some(previous) = run.take()
            {
                self.direct_mesh(target, clip, address, previous)?;
            }
            let current =
                run.get_or_insert_with(|| CanvasMeshRun::new(mesh, stops, fringe.indices.clone()));
            current.indices.end = fringe.indices.end;
            current.paints.push(paint);
        }
        if let Some(run) = run {
            self.direct_mesh(target, clip, view.ok_or(Status::BadScene)?, run)?;
        }
        if pending < meshes.len() {
            self.meshes_msaa(target, transform, clip, meshes.slice(pending..meshes.len()))?;
        }
        Ok(())
    }

    fn direct_mesh(
        &mut self,
        target: &Image,
        clip: &Coverage,
        address: Address,
        run: CanvasMeshRun<'_>,
    ) -> Result<(), Status> {
        let (page, first_paint) =
            self.compositor
                .arena
                .mesh_paints(self.gpu, run.stop_page, &run.paints)?;
        let globals = self.globals(address, Extra::Paint(page));
        let mask = self.mask_group(clip);
        let material = self.resolve_binding(mask)?;
        let pipeline = self.compositor.pipelines.get(
            self.gpu,
            single(target.format),
            PipelineKind::Mesh,
            BlendKey::SrcOver,
        )?;
        let arena = &mut self.compositor.arena;
        let buffer = run.first.buffer.get().ok_or(Status::BadScene)?;
        let geometry = arena.mesh(self.gpu, buffer)?;
        let resident = buffer.resident().is_some();
        let paint = arena.vertices(self.gpu, &[[first_paint, run.first.paint_slot]])?;
        let area = clip.scissor.unwrap_or_else(|| target.area());
        // The direct AA fringe can extend beyond the original path geometry.
        self.track_main_write(target, area);
        let scissor = target.local(area);
        let pass = self.pending_pass(target);
        pass.list.indexed(
            &DrawPipeline::Standard(pipeline),
            &globals,
            &material,
            scissor,
            geometry,
            paint,
            run.indices,
        )?;
        pass.draws += 1;
        let stats = &mut self.compositor.render_stats;
        stats.draws += 1;
        count_mesh_draw(stats, resident);
        Ok(())
    }

    fn meshes_msaa(
        &mut self,
        target: &Image,
        transform: Affine,
        clip: &Coverage,
        meshes: Meshes<'_>,
    ) -> Result<(), Status> {
        let Some(first) = meshes.iter().next() else {
            return Ok(());
        };
        let Some(mut area) = self.canvas_area(target, transform, clip, meshes) else {
            return Ok(());
        };
        let blend =
            BlendKey::from_mode(batch::canvas_composite(first.composite)).unwrap_or_default();
        if target.view == self.main && target.format != wgpu::TextureFormat::R8Unorm {
            let size = self.canvas_atlas_size(target.size);
            if area[2] <= size[0] && area[3] <= size[1] {
                return self.draw_canvas_tile(target, transform, clip, area, meshes, blend);
            }

            // The cells are disjoint in device pixels. Every cell rasterizes
            // its contributing paths in painter order, including at its edges.
            let step = size.map(|side| (side / 2).max(1));
            let right = area[0] + area[2];
            let bottom = area[1] + area[3];
            let mut y = area[1];
            while y < bottom {
                let mut x = area[0];
                let height = step[1].min(bottom - y);
                while x < right {
                    let width = step[0].min(right - x);
                    let tile = [x, y, width, height];
                    let overlaps = |mesh: &Mesh| {
                        self.area(
                            PictureBounds::rect(mesh.bounds).transform(transform),
                            target,
                        )
                        .is_some_and(|bounds| intersect_pixels(bounds, tile).is_some())
                    };
                    if let Some(first) = meshes.iter().position(overlaps) {
                        let trailing = meshes.iter().rev().position(overlaps).unwrap_or(0);
                        self.draw_canvas_tile(
                            target,
                            transform,
                            clip,
                            tile,
                            meshes.slice(first..meshes.len() - trailing),
                            blend,
                        )?;
                    }
                    x += width;
                }
                y += height;
            }
            return Ok(());
        }
        let mask_target = target.format == wgpu::TextureFormat::R8Unorm;
        let resolved = if mask_target {
            area = target.area();
            target.clone()
        } else {
            self.take_area(area, self.working, 1)
        };
        let samples = sample_count(self.gpu, resolved.format);
        let multisample = (samples > 1)
            .then(|| self.take_attachment(area, resolved.format, samples, resolved.size));
        let mut commands = self.compositor.draw_lists.pop().unwrap_or_default();
        let [width, height] = resolved.logical;
        let draws = self.record_meshes(
            &resolved,
            multisample.as_ref(),
            transform,
            [0, 0, width, height],
            meshes,
            &mut commands,
        )?;
        self.flush_draws();
        self.resolve_canvas(
            &resolved,
            multisample.as_ref(),
            mask_target,
            commands,
            draws,
        );
        self.composite_canvas(
            target,
            clip,
            CanvasTarget {
                area,
                resolved,
                multisample,
                mask_target,
            },
            blend,
        )
    }

    fn canvas_atlas_size(&self, target: [u32; 2]) -> [u32; 2] {
        if target[0] > 2048 || target[1] > 1080 {
            [1024, 384]
        } else {
            [
                target[0].clamp(512, 1024).next_power_of_two(),
                target[1].clamp(512, 768).next_multiple_of(256),
            ]
        }
        .map(|side| side.min(self.gpu.caps.max_texture_2d))
    }

    fn draw_canvas_tile(
        &mut self,
        target: &Image,
        transform: Affine,
        clip: &Coverage,
        area: [u32; 4],
        meshes: Meshes<'_>,
        blend: BlendKey,
    ) -> Result<(), Status> {
        let (mut atlas, tile) = self
            .canvas_tile(target.size, [area[2], area[3]])
            .ok_or(Status::BadScene)?;
        let mut placement = transform;
        placement[4] += (tile[0] as f32 - area[0] as f32) / self.scene.scale;
        placement[5] += (tile[1] as f32 - area[1] as f32) / self.scene.scale;
        atlas.draws += self.record_meshes(
            &atlas.resolved,
            atlas.multisample.as_ref(),
            placement,
            tile,
            meshes,
            &mut atlas.commands,
        )?;
        self.sample_canvas(
            target,
            clip,
            area,
            &atlas.resolved,
            canvas_uv(tile, atlas.resolved.size),
            blend,
        )?;
        self.canvas_atlas = Some(atlas);
        Ok(())
    }

    fn canvas_tile(
        &mut self,
        target_size: [u32; 2],
        tile_size: [u32; 2],
    ) -> Option<(CanvasAtlas, [u32; 4])> {
        let size = self.canvas_atlas_size(target_size);
        if tile_size[0] > size[0] || tile_size[1] > size[1] {
            return None;
        }
        if let Some(mut atlas) = self.canvas_atlas.take() {
            if let Some(tile) = atlas.shelf.place(atlas.resolved.logical, tile_size) {
                return Some((atlas, tile));
            }
            self.finish_canvas_atlas(atlas);
        }
        let area = [0, 0, size[0], size[1]];
        let resolved = self.take_area(area, self.working, 1);
        let samples = sample_count(self.gpu, self.working);
        let multisample =
            (samples > 1).then(|| self.take_attachment(area, self.working, samples, resolved.size));
        let mut atlas = CanvasAtlas {
            resolved,
            multisample,
            commands: self.compositor.draw_lists.pop().unwrap_or_default(),
            draws: 0,
            shelf: AtlasShelf::default(),
        };
        let tile = atlas.shelf.place(atlas.resolved.logical, tile_size)?;
        Some((atlas, tile))
    }

    pub(super) fn flush_canvas_atlas(&mut self) {
        if let Some(atlas) = self.canvas_atlas.take() {
            self.finish_canvas_atlas(atlas);
        }
    }

    fn finish_canvas_atlas(&mut self, atlas: CanvasAtlas) {
        self.resolve_canvas(
            &atlas.resolved,
            atlas.multisample.as_ref(),
            false,
            atlas.commands,
            atlas.draws,
        );
        self.main_inputs.read(atlas.resolved.view.clone());
        self.release(atlas.resolved);
        if let Some(multisample) = atlas.multisample {
            self.release(multisample);
        }
    }

    fn record_meshes(
        &mut self,
        resolved: &Image,
        multisample: Option<&Image>,
        transform: Affine,
        scissor: [u32; 4],
        meshes: Meshes<'_>,
        commands: &mut super::DrawList,
    ) -> Result<u32, Status> {
        let view = self.transform(resolved, transform, &Coverage::default())?;
        let pipeline = self.compositor.pipelines.get(
            self.gpu,
            Target {
                format: resolved.format,
                samples: multisample.map_or(1, |image| image.samples),
            },
            PipelineKind::Mesh,
            BlendKey::SrcOver,
        )?;
        let pipeline = DrawPipeline::Standard(pipeline);
        let mut draws = 0;
        let mut run: Option<CanvasMeshRun<'_>> = None;
        for mesh in meshes.iter().filter(|mesh| !mesh.indices.is_empty()) {
            let (stops, paint) = self.canvas_paint(&mesh.brush)?;
            if run
                .as_ref()
                .is_some_and(|run| !run.extends(mesh, stops, mesh.indices.start))
                && let Some(previous) = run.take()
            {
                self.encode_mesh_run(commands, &pipeline, view, scissor, previous)?;
                draws += 1;
            }
            let current =
                run.get_or_insert_with(|| CanvasMeshRun::new(mesh, stops, mesh.indices.clone()));
            current.indices.end = mesh.indices.end;
            current.paints.push(paint);
        }
        if let Some(run) = run {
            self.encode_mesh_run(commands, &pipeline, view, scissor, run)?;
            draws += 1;
        }
        Ok(draws)
    }

    fn resolve_canvas(
        &mut self,
        resolved: &Image,
        multisample: Option<&Image>,
        mask_target: bool,
        mut commands: super::DrawList,
        draws: u32,
    ) {
        self.take_clear(&resolved.view);
        self.compositor.render_stats.draws += draws;
        let kind = if mask_target {
            GpuPassKind::ClipMask
        } else if multisample.is_some() {
            GpuPassKind::CanvasMsaa
        } else {
            GpuPassKind::OffscreenEffect
        };
        {
            self.count_pass(&resolved.view, kind);
            let stamps = pass_timestamps(&mut self.capture, kind, draws);
            command_allocations(|| {
                let mut pass = self.command.begin_render_pass(&wgpu::RenderPassDescriptor {
                    label: Some("impasto Canvas mesh resolve"),
                    timestamp_writes: stamps,
                    color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                        view: multisample.map_or(&resolved.view, |image| &image.view),
                        depth_slice: None,
                        resolve_target: multisample.map(|_| &resolved.view),
                        ops: wgpu::Operations {
                            load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                            store: if multisample.is_some() {
                                wgpu::StoreOp::Discard
                            } else {
                                wgpu::StoreOp::Store
                            },
                        },
                    })],
                    ..Default::default()
                });
                commands.encode(
                    &mut pass,
                    &resolved.view,
                    resolved.size,
                    &self.compositor.pipelines,
                );
            });
        }
        commands.clear();
        self.compositor.draw_lists.push(commands);
    }

    fn encode_mesh_run(
        &mut self,
        commands: &mut super::DrawList,
        pipeline: &DrawPipeline,
        view: Address,
        scissor: [u32; 4],
        run: CanvasMeshRun<'_>,
    ) -> Result<(), Status> {
        let arena = &mut self.compositor.arena;
        let (page, first_paint) = arena.mesh_paints(self.gpu, run.stop_page, &run.paints)?;
        let buffer = run.first.buffer.get().ok_or(Status::BadScene)?;
        let geometry = arena.mesh(self.gpu, buffer)?;
        let resident = buffer.resident().is_some();
        let paint = arena.vertices(self.gpu, &[[first_paint, run.first.paint_slot]])?;
        let globals = self.globals(view, Extra::Paint(page));
        commands.indexed(
            pipeline,
            &globals,
            &self.compositor.white_mask_group,
            scissor,
            geometry,
            paint,
            run.indices,
        )?;
        count_mesh_draw(&mut self.compositor.render_stats, resident);
        Ok(())
    }

    fn canvas_area(
        &self,
        target: &Image,
        transform: Affine,
        clip: &Coverage,
        meshes: Meshes<'_>,
    ) -> Option<[u32; 4]> {
        let mut bounds = PictureBounds::Empty;
        for mesh in meshes.iter() {
            bounds = bounds.union(PictureBounds::rect(mesh.bounds));
        }
        let area = self.area(bounds.transform(transform), target)?;
        match clip.scissor {
            Some(clip_area) => intersect_pixels(area, clip_area),
            None => Some(area),
        }
    }

    fn canvas_paint(&mut self, brush: &batch::Brush) -> Result<(Address, PaintExtra), Status> {
        use bytemuck::Zeroable;
        let solid = brush.solid();
        let stops = if let batch::Brush::Gradient(gradient) = brush {
            let mut rect = compiler::solid_rect([0.0; 4], solid);
            set_rect_gradient(&mut rect, gradient);
            let stops = self.stops(&gradient.stops)?;
            let mut paint = rect
                .extra(FrameArena::stop_index(stops))
                .ok_or(Status::BadScene)?;
            paint.corners = solid;
            return Ok((stops, paint));
        } else {
            self.stops(&[])?
        };
        Ok((
            stops,
            PaintExtra {
                corners: solid,
                ..PaintExtra::zeroed()
            },
        ))
    }

    fn composite_canvas(
        &mut self,
        target: &Image,
        clip: &Coverage,
        canvas: CanvasTarget,
        blend: BlendKey,
    ) -> Result<(), Status> {
        let CanvasTarget {
            area,
            resolved,
            multisample,
            mask_target,
        } = canvas;
        if mask_target {
            if let Some(multisample) = multisample {
                self.release(multisample);
            }
            return Ok(());
        }
        self.sample_canvas(
            target,
            clip,
            area,
            &resolved,
            canvas_uv([0, 0, area[2], area[3]], resolved.size),
            blend,
        )?;
        if target.view == self.main {
            self.main_inputs.read(resolved.view.clone());
        } else {
            self.flush_draws();
        }
        self.release(resolved);
        if let Some(multisample) = multisample {
            self.release(multisample);
        }
        Ok(())
    }

    fn sample_canvas(
        &mut self,
        target: &Image,
        clip: &Coverage,
        area: [u32; 4],
        resolved: &Image,
        uv: [f32; 4],
        blend: BlendKey,
    ) -> Result<(), Status> {
        let scale = self.scene.scale;
        self.images(
            target,
            IDENTITY,
            clip,
            &[ImageInstance {
                rect: area.map(|component| component as f32 / scale),
                uv,
                color: [1.0; 4],
                flags: batch::IMAGE_NEAREST,
            }],
            ImageSource::Pooled(resolved),
            blend,
            1.0,
        )
    }
}

fn canvas_uv([x, y, w, h]: [u32; 4], [width, height]: [u32; 2]) -> [f32; 4] {
    let [width, height] = [width as f32, height as f32];
    [
        x as f32 / width,
        y as f32 / height,
        (x + w) as f32 / width,
        (y + h) as f32 / height,
    ]
}

pub(super) fn sample_count(gpu: &Gpu, format: wgpu::TextureFormat) -> u32 {
    let features = format.guaranteed_format_features(gpu.device.features());
    if features.flags.contains(
        wgpu::TextureFormatFeatureFlags::MULTISAMPLE_X4
            | wgpu::TextureFormatFeatureFlags::MULTISAMPLE_RESOLVE,
    ) {
        4
    } else {
        1
    }
}

fn count_mesh_draw(stats: &mut super::RenderStats, resident: bool) {
    if resident {
        stats.resident_draws += 1;
    } else {
        stats.streamed_draws += 1;
    }
}
