//! Ordered draw encoding and lifetimes for frame-local attachments.

use super::{
    Attachment, CompositeDraw, Coverage, DrawList, DrawPipeline, Frame, Image, PassBinding,
    draw_count, extent, intersect_pixels,
};
use crate::Status;
use crate::arena::{DynamicGroup, FrameArena};
use crate::gpu::{Gpu, command_allocations};
use crate::pipelines::PipelineCache;
use crate::profiler::{Capture, GpuPassKind, GpuPassSource};

pub(super) struct DrawPass {
    format: wgpu::TextureFormat,
    target: Attachment,
    size: [u32; 2],
    pub(super) list: DrawList,
    pub(super) draws: u32,
    pub(super) shader: Option<engine::scene::ShaderProgramId>,
    dirty: DirtyAreas,
}

#[derive(Default)]
pub(super) struct DirtyAreas(smallvec::SmallVec<[[u32; 4]; 8]>);

impl DirtyAreas {
    pub(super) fn insert(&mut self, mut area: [u32; 4]) {
        self.0.retain(|previous| {
            let previous = *previous;
            if intersect_pixels(previous, area).is_some() {
                area = union_pixels(previous, area);
                false
            } else {
                true
            }
        });
        if self.0.len() == self.0.inline_size() {
            area = self.0.drain(..).fold(area, union_pixels);
        }
        self.0.push(area);
    }

    pub(super) fn intersects(&self, area: [u32; 4]) -> bool {
        self.0
            .iter()
            .any(|&dirty| intersect_pixels(dirty, area).is_some())
    }
}

pub(super) fn union_pixels(a: [u32; 4], b: [u32; 4]) -> [u32; 4] {
    let x = a[0].min(b[0]);
    let y = a[1].min(b[1]);
    [
        x,
        y,
        (a[0] + a[2]).max(b[0] + b[2]) - x,
        (a[1] + a[3]).max(b[1] + b[3]) - y,
    ]
}

#[derive(Default)]
pub(super) struct PassInputs {
    reads: std::collections::HashSet<Attachment>,
    retired: Vec<Image>,
}

impl PassInputs {
    pub(super) fn read(&mut self, view: Attachment) {
        self.reads.insert(view);
    }
}

pub(super) struct DeferredRootPass {
    pub(super) list: DrawList,
    size: [u32; 2],
    load: wgpu::LoadOp<wgpu::Color>,
    stamps: Option<PassStamps>,
}

impl DeferredRootPass {
    pub(super) fn encode(
        &self,
        command: &mut wgpu::CommandEncoder,
        output: &wgpu::TextureView,
        pipelines: &PipelineCache,
    ) {
        let stamps = self.stamps.as_ref().map(PassStamps::render);
        command_allocations(|| {
            let mut pass = render(command, output, self.load, stamps);
            self.list.encode(&mut pass, output, self.size, pipelines);
        });
    }
}

pub(super) struct PassStamps {
    pub(super) queries: wgpu::QuerySet,
    pub(super) begin: Option<u32>,
    pub(super) end: Option<u32>,
}

impl From<wgpu::RenderPassTimestampWrites<'_>> for PassStamps {
    fn from(stamps: wgpu::RenderPassTimestampWrites<'_>) -> Self {
        Self {
            queries: stamps.query_set.clone(),
            begin: stamps.beginning_of_pass_write_index,
            end: stamps.end_of_pass_write_index,
        }
    }
}

impl PassStamps {
    pub(super) fn render(&self) -> wgpu::RenderPassTimestampWrites<'_> {
        wgpu::RenderPassTimestampWrites {
            query_set: &self.queries,
            beginning_of_pass_write_index: self.begin,
            end_of_pass_write_index: self.end,
        }
    }
}

pub(super) fn frame_encoder(gpu: &Gpu) -> wgpu::CommandEncoder {
    command_allocations(|| {
        gpu.device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("impasto frame"),
            })
    })
}

pub(super) fn pass_timestamps<'a>(
    capture: &'a mut Option<(&mut Capture, Option<usize>)>,
    kind: GpuPassKind,
    draws: u32,
) -> Option<wgpu::RenderPassTimestampWrites<'a>> {
    let (capture, slice) = capture.as_mut()?;
    capture.pass(kind, *slice, draws)
}

fn render<'a>(
    command: &'a mut wgpu::CommandEncoder,
    view: &wgpu::TextureView,
    load: wgpu::LoadOp<wgpu::Color>,
    timestamp_writes: Option<wgpu::RenderPassTimestampWrites<'_>>,
) -> wgpu::RenderPass<'a> {
    command.begin_render_pass(&wgpu::RenderPassDescriptor {
        label: Some("impasto ordered pass"),
        timestamp_writes,
        color_attachments: &[Some(wgpu::RenderPassColorAttachment {
            view,
            depth_slice: None,
            resolve_target: None,
            ops: wgpu::Operations {
                load,
                store: wgpu::StoreOp::Store,
            },
        })],
        ..Default::default()
    })
}

impl Frame<'_> {
    #[expect(
        clippy::too_many_arguments,
        reason = "an instance run and its render state"
    )]
    pub(super) fn record<T: bytemuck::Pod>(
        &mut self,
        target: &Image,
        pipeline: DrawPipeline,
        globals: DynamicGroup,
        material: impl Into<PassBinding>,
        mask: Option<PassBinding>,
        vertices: &[T],
        scissor: Option<[u32; 4]>,
        vertex_count: u32,
    ) -> Result<(), Status> {
        let material = self.resolve_binding(material.into())?;
        let mask = mask.map(|mask| self.resolve_binding(mask)).transpose()?;
        let limit = FrameArena::vertex_limit::<T>(self.gpu);
        if limit == 0 {
            return Err(Status::OutOfMemory);
        }
        let scissor = scissor.map_or([0, 0, target.logical[0], target.logical[1]], |area| {
            target.local(area)
        });
        for chunk in vertices.chunks(limit) {
            let slice = self.compositor.arena.vertices(self.gpu, chunk)?;
            let added = self.record_instance_slice(
                target,
                &pipeline,
                &globals,
                &material,
                mask.as_ref(),
                scissor,
                slice,
                vertex_count,
                draw_count(chunk.len())?,
            )?;
            self.compositor.render_stats.streamed_draws += u32::from(added);
        }
        Ok(())
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "one draw uses this render state and vertex slice"
    )]
    pub(super) fn record_instance_slice(
        &mut self,
        target: &Image,
        pipeline: &DrawPipeline,
        globals: &DynamicGroup,
        material: &wgpu::BindGroup,
        mask: Option<&wgpu::BindGroup>,
        scissor: [u32; 4],
        slice: crate::arena::VertexSlice,
        vertex_count: u32,
        instances: u32,
    ) -> Result<bool, Status> {
        let pass = self.pending_pass(target);
        let added = pass.list.instanced(
            pipeline,
            globals,
            material,
            mask,
            scissor,
            slice,
            vertex_count,
            instances,
        )?;
        pass.draws += u32::from(added);
        self.compositor.render_stats.draws += u32::from(added);
        Ok(added)
    }

    pub(super) fn track_main_write(&mut self, target: &Image, area: [u32; 4]) {
        if self.track_main_damage && target.view == self.main {
            self.pending_pass(target).dirty.insert(area);
        }
    }

    pub(super) fn track_main_bounds(
        &mut self,
        target: &Image,
        clip: Option<[u32; 4]>,
        bounds: crate::compiler::PictureBounds,
    ) {
        if self.track_main_damage
            && target.view == self.main
            && let Some(area) = self.area(bounds, target)
            && let Some(area) = intersect_pixels(clip.unwrap_or_else(|| target.area()), area)
        {
            self.track_main_write(target, area);
        }
    }

    pub(super) fn track_instance_rects(
        &mut self,
        target: &Image,
        clip: Option<[u32; 4]>,
        view: crate::pipelines::ViewUniform,
        rects: impl IntoIterator<Item = ([f32; 4], f32)>,
    ) {
        if !self.track_main_damage || target.view != self.main {
            return;
        }
        let [width, height] = target.size.map(|side| side as f32 * 0.5 / self.scene.scale);
        let [[a, b, ..], [c, d, ..], _, [x, y, ..]] = view.transform;
        let matrix = [
            a * width,
            -b * height,
            c * width,
            -d * height,
            (x + 1.0) * width + target.origin[0] as f32 / self.scene.scale,
            (1.0 - y) * height + target.origin[1] as f32 / self.scene.scale,
        ];
        for (rect, margin) in rects {
            let bounds = crate::compiler::PictureBounds::rect(rect)
                .expand(margin)
                .transform(matrix)
                .expand(1.0 / self.scene.scale);
            self.track_main_bounds(target, clip, bounds);
        }
    }

    pub(super) fn finish_for_snapshot(&mut self, target: &Image, area: [u32; 4]) {
        if target.view != self.main
            || !self.track_main_damage
            || self.clear_color(&target.view).is_some()
            || self
                .main_pass
                .as_ref()
                .is_some_and(|pass| pass.dirty.intersects(area))
        {
            self.finish(&target.view);
        } else {
            self.flush_draws();
        }
    }

    pub(super) fn read_mask(&mut self, target: &Image, clip: &Coverage) {
        if target.view == self.main
            && let Some(mask) = &clip.mask
        {
            self.main_inputs.read(mask.view.clone());
        }
    }

    pub(super) fn pending_pass(&mut self, target: &Image) -> &mut DrawPass {
        if target.view != self.main
            && !self
                .mask_atlas
                .as_ref()
                .is_some_and(|atlas| atlas.image.view == target.view)
            && self
                .pending
                .as_ref()
                .is_some_and(|pass| pass.target != target.view)
        {
            self.flush_draws();
        }
        let slot = if target.view == self.main {
            &mut self.main_pass
        } else if let Some(atlas) = self
            .mask_atlas
            .as_mut()
            .filter(|atlas| atlas.image.view == target.view)
        {
            &mut atlas.pass
        } else {
            &mut self.pending
        };
        slot.get_or_insert_with(|| DrawPass {
            format: target.format,
            target: target.view.clone(),
            size: target.size,
            list: self.compositor.draw_lists.pop().unwrap_or_default(),
            draws: 0,
            shader: None,
            dirty: DirtyAreas::default(),
        })
    }

    pub(super) fn flush_draws(&mut self) {
        if let Some(batch) = self.pending.take() {
            self.encode_draws(batch);
        }
    }

    pub(super) fn flush_target(&mut self, view: &Attachment) {
        self.flush_draws();
        if *view == self.main {
            self.flush_canvas_atlas();
            self.flush_mask_atlas();
            if let Some(batch) = self.main_pass.take() {
                self.encode_draws(batch);
            }
            self.main_inputs.reads.clear();
            for image in self.main_inputs.retired.drain(..) {
                self.compositor.offscreen_live_bytes -= image.bytes();
                self.compositor.pool.recycle(image);
            }
        }
    }

    pub(super) fn encode_draws(&mut self, batch: DrawPass) {
        let kind = self.pass_kind(&batch.target, batch.format);
        self.encode_pass(batch, kind);
    }

    fn encode_pass(&mut self, batch: DrawPass, kind: GpuPassKind) {
        self.count_pass(&batch.target, kind);
        let load = self.load(&batch.target);
        let stamps = self
            .capture
            .as_mut()
            .and_then(|(capture, slice)| {
                capture.tagged_pass(
                    if batch.shader.is_some() {
                        GpuPassKind::ShaderEffect
                    } else {
                        kind
                    },
                    *slice,
                    batch.draws,
                    batch.shader.map(GpuPassSource::ShaderEffect),
                )
            })
            .map(PassStamps::from);
        let mut pass = DeferredRootPass {
            list: batch.list,
            size: batch.size,
            load,
            stamps,
        };
        if self.late_acquire && batch.target == self.root {
            debug_assert!(
                self.deferred_root.is_none(),
                "the surface has one output pass"
            );
            self.deferred_root = Some(pass);
        } else {
            pass.encode(&mut self.command, &batch.target, &self.compositor.pipelines);
            pass.list.clear();
            if self.compositor.draw_lists.len() < 2 {
                self.compositor.draw_lists.push(pass.list);
            }
        }
    }

    pub(super) fn composite_pass(
        &mut self,
        target: &Image,
        kind: GpuPassKind,
        draw: CompositeDraw,
    ) -> Result<(), Status> {
        let mut list = self.compositor.draw_lists.pop().unwrap_or_default();
        list.composite(draw)?;
        self.encode_pass(
            DrawPass {
                format: target.format,
                target: target.view.clone(),
                size: target.size,
                list,
                draws: 1,
                shader: None,
                dirty: DirtyAreas::default(),
            },
            kind,
        );
        Ok(())
    }

    pub(super) fn resolve_binding(
        &mut self,
        binding: PassBinding,
    ) -> Result<wgpu::BindGroup, Status> {
        match binding {
            PassBinding::Ready(group) => Ok(group),
            PassBinding::Sample(sample) => {
                let cache = sample.cache.as_deref().ok_or(Status::BadScene)?;
                let (group, created) = cache.get(
                    self.gpu,
                    &self.compositor.pipelines.layouts.material,
                    &sample.view,
                    if sample.nearest {
                        &self.compositor.nearest
                    } else {
                        &self.compositor.linear
                    },
                    sample.nearest,
                );
                self.compositor.render_stats.bind_groups_created += u32::from(created);
                Ok(group)
            }
        }
    }

    pub(super) fn pass_kind(&self, view: &Attachment, format: wgpu::TextureFormat) -> GpuPassKind {
        if *view == self.main {
            GpuPassKind::Main
        } else if format == wgpu::TextureFormat::R8Unorm {
            GpuPassKind::ClipMask
        } else {
            GpuPassKind::OffscreenEffect
        }
    }

    pub(super) fn count_pass(&mut self, target: &Attachment, kind: GpuPassKind) {
        let stats = &mut self.compositor.render_stats;
        stats.passes += 1;
        stats.offscreen_passes += u32::from(target != &self.root);
        match kind {
            GpuPassKind::Main => stats.main_passes += 1,
            GpuPassKind::CanvasMsaa => stats.canvas_msaa_passes += 1,
            GpuPassKind::ClipMask => stats.clip_mask_passes += 1,
            GpuPassKind::BackdropBlur => stats.backdrop_passes += 1,
            _ => {}
        }
    }

    fn load(&mut self, target: &Attachment) -> wgpu::LoadOp<wgpu::Color> {
        self.take_clear(target)
            .map_or(wgpu::LoadOp::Load, wgpu::LoadOp::Clear)
    }

    pub(super) fn clear(&mut self, view: &Attachment) {
        if let Some(color) = self.clear_color(view) {
            *color = wgpu::Color::TRANSPARENT;
        } else {
            self.clears.push((view.clone(), wgpu::Color::TRANSPARENT));
        }
    }

    pub(super) fn clear_color(&mut self, view: &Attachment) -> Option<&mut wgpu::Color> {
        self.clears
            .iter_mut()
            .find_map(|(target, color)| (target == view).then_some(color))
    }

    pub(super) fn take_clear(&mut self, view: &Attachment) -> Option<wgpu::Color> {
        let index = self.clears.iter().position(|(target, _)| target == view)?;
        Some(self.clears.swap_remove(index).1)
    }

    pub(super) fn finish(&mut self, view: &Attachment) {
        self.flush_target(view);
        if self.clear_color(view).is_some() {
            let kind = self.pass_kind(view, wgpu::TextureFormat::Rgba8UnormSrgb);
            let size = if *view == self.root {
                self.size
            } else {
                [view.texture().width(), view.texture().height()]
            };
            let list = self.compositor.draw_lists.pop().unwrap_or_default();
            self.encode_pass(
                DrawPass {
                    format: view.texture().format(),
                    target: view.clone(),
                    size,
                    list,
                    draws: 0,
                    shader: None,
                    dirty: DirtyAreas::default(),
                },
                kind,
            );
        }
    }

    pub(super) fn take(&mut self, size: [u32; 2], format: wgpu::TextureFormat) -> Image {
        self.take_area([0, 0, size[0], size[1]], format, 1)
    }

    pub(super) fn take_area(
        &mut self,
        area: [u32; 4],
        format: wgpu::TextureFormat,
        samples: u32,
    ) -> Image {
        self.take_area_with_usage(area, format, samples, Image::usage(samples))
    }

    pub(super) fn take_area_with_usage(
        &mut self,
        area: [u32; 4],
        format: wgpu::TextureFormat,
        samples: u32,
        usage: wgpu::TextureUsages,
    ) -> Image {
        let [_, _, w, h] = area;
        let size = [w, h].map(|side| bucket_side(side).min(self.gpu.caps.max_texture_2d));
        self.take_image(area, size, format, samples, usage)
    }

    fn take_image(
        &mut self,
        area: [u32; 4],
        size: [u32; 2],
        format: wgpu::TextureFormat,
        samples: u32,
        usage: wgpu::TextureUsages,
    ) -> Image {
        let [x, y, w, h] = area;
        let compositor = &mut self.compositor;
        let mut image = compositor
            .pool
            .take(size, format, samples, usage)
            .unwrap_or_else(|| {
                let image = Image::with_usage(self.gpu, size, format, samples, usage);
                compositor.render_stats.offscreen_alloc_bytes += image.bytes();
                image
            });
        compositor.offscreen_live_bytes += image.bytes();
        compositor.render_stats.offscreen_peak_bytes = compositor
            .render_stats
            .offscreen_peak_bytes
            .max(compositor.offscreen_live_bytes);
        image.pixel_scale = [1.0; 2];
        image.logical = [w, h];
        image.origin = [x, y];
        image
    }

    pub(super) fn take_attachment(
        &mut self,
        area: [u32; 4],
        format: wgpu::TextureFormat,
        samples: u32,
        size: [u32; 2],
    ) -> Image {
        use wgpu::TextureUsages as U;
        let mut usage = U::RENDER_ATTACHMENT;
        if self.compositor.transient {
            usage |= U::TRANSIENT_ATTACHMENT;
        }
        let image = self.take_image(area, size, format, samples, usage);
        if self.compositor.transient {
            self.compositor.render_stats.transient_bytes += image.bytes();
        }
        image
    }

    pub(super) fn release(&mut self, image: Image) {
        if self.main_inputs.reads.contains(&image.view) {
            self.main_inputs.retired.push(image);
            return;
        }
        self.compositor.offscreen_live_bytes -= image.bytes();
        self.compositor.pool.recycle(image);
    }

    pub(super) fn copy_attachment(
        &mut self,
        source: &Image,
        target: &Image,
        area: [u32; 4],
    ) -> Result<(), Status> {
        let [x, y, w, h] = source.local(area);
        self.compositor.render_stats.copy_pixels += u64::from(w) * u64::from(h);
        command_allocations(|| {
            self.command.copy_texture_to_texture(
                wgpu::TexelCopyTextureInfo {
                    origin: wgpu::Origin3d { x, y, z: 0 },
                    ..source.view.texture().as_image_copy()
                },
                target.view.texture().as_image_copy(),
                extent([w, h]),
            )
        });
        Ok(())
    }
}

fn bucket_side(side: u32) -> u32 {
    [64, 96, 128, 192, 256, 384, 512]
        .into_iter()
        .find(|&bucket| side <= bucket)
        .unwrap_or_else(|| side.next_multiple_of(256))
}
