//! Records instance runs in painter order.

use super::{DrawPipeline, Frame, Image, PassBinding, single};
use crate::{
    Status,
    arena::Extra,
    pipelines::{BlendKey, PipelineKind, ViewUniform},
};

impl Frame<'_> {
    #[expect(
        clippy::too_many_arguments,
        reason = "records typed instances and their shared draw state"
    )]
    pub(super) fn record_instances<T: bytemuck::Pod>(
        &mut self,
        target: &Image,
        view: ViewUniform,
        scissor: Option<[u32; 4]>,
        kind: PipelineKind,
        blend: BlendKey,
        extra: Extra,
        material: impl Into<PassBinding>,
        mask: Option<PassBinding>,
        vertices: &[T],
        vertex_count: u32,
    ) -> Result<(), Status> {
        if vertices.is_empty() {
            return Ok(());
        }
        let view = self.compositor.arena.view(self.gpu, &view)?;
        let globals = self.globals(view, extra);
        let pipeline =
            self.compositor
                .pipelines
                .get(self.gpu, single(target.format), kind, blend)?;
        self.record(
            target,
            DrawPipeline::Standard(pipeline),
            globals,
            material,
            mask,
            vertices,
            scissor,
            vertex_count,
        )
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "resident instances use their current pipeline, clip and textures"
    )]
    pub(super) fn record_resident_instances(
        &mut self,
        target: &Image,
        view: ViewUniform,
        scissor: Option<[u32; 4]>,
        kind: PipelineKind,
        blend: BlendKey,
        extra: Extra,
        material: impl Into<PassBinding>,
        mask: Option<PassBinding>,
        vertices: crate::arena::VertexSlice,
        instances: usize,
    ) -> Result<(), Status> {
        let view = self.compositor.arena.view(self.gpu, &view)?;
        let globals = self.globals(view, extra);
        let pipeline =
            self.compositor
                .pipelines
                .get(self.gpu, single(target.format), kind, blend)?;
        let material = self.resolve_binding(material.into())?;
        let mask = mask.map(|mask| self.resolve_binding(mask)).transpose()?;
        let scissor = scissor.map_or([0, 0, target.logical[0], target.logical[1]], |area| {
            target.local(area)
        });
        let added = self.record_instance_slice(
            target,
            &DrawPipeline::Standard(pipeline),
            &globals,
            &material,
            mask.as_ref(),
            scissor,
            vertices,
            6,
            super::draw_count(instances)?,
        )?;
        self.compositor.render_stats.resident_draws += u32::from(added);
        Ok(())
    }
}
