//! Replays runtime effects alongside normal draws using the scene's coverage state.

use std::sync::Arc;

use bytemuck::Zeroable;
use engine::scene::{BACKDROP_TEXTURE, MAX_SHADER_TEXTURES, ShaderProgramId};

use super::{Coverage, DrawPipeline, Frame, Image, pipelines};
use crate::Status;
use crate::arena::Extra;
use crate::compiler::{Affine, PictureBounds};
use crate::runtime_effect::EffectParams;

pub(super) struct TextureGroup {
    pub group: wgpu::BindGroup,
    pub backdrops: [bool; MAX_SHADER_TEXTURES],
}

impl Frame<'_> {
    #[expect(
        clippy::too_many_arguments,
        reason = "each recorded effect owns its inputs and scene coverage"
    )]
    pub(super) fn shader_effect(
        &mut self,
        target: &Image,
        transform: Affine,
        clip: &Coverage,
        bounds: [f32; 4],
        id: ShaderProgramId,
        uniforms: &[u8],
        textures: &[Arc<str>],
        overrides: Option<&[Option<f32>; 32]>,
    ) -> Result<(), Status> {
        let Some(area) = self.area(PictureBounds::rect(bounds).transform(transform), target) else {
            return Ok(());
        };
        let Some(program) = self.scene.tree.shader_program(id) else {
            return Ok(());
        };
        let Some(pipeline) = self.compositor.runtime_effects.pipeline(
            self.gpu,
            &self.compositor.pipelines.layouts,
            program,
            target.format,
        ) else {
            return Ok(());
        };
        let backdrop = textures
            .iter()
            .take(MAX_SHADER_TEXTURES)
            .any(|source| source.as_ref() == BACKDROP_TEXTURE)
            .then(|| self.snapshot(target, area))
            .transpose()?;
        let mut params = EffectParams::zeroed();
        let (uniform_words, _) = uniforms.as_chunks::<4>();
        for (value, bytes) in params.uniforms.iter_mut().flatten().zip(uniform_words) {
            let parsed = f32::from_le_bytes(*bytes);
            if parsed.is_finite() {
                *value = parsed;
            }
        }
        if let Some(overrides) = overrides {
            for (value, animated) in params.uniforms.iter_mut().flatten().zip(overrides) {
                if let Some(animated) = animated {
                    *value = *animated;
                }
            }
        }
        let compositor = &mut self.compositor;
        let mut views = std::array::from_fn(|_| compositor.white.clone());
        let mut backdrops = [false; MAX_SHADER_TEXTURES];
        for (index, source) in textures.iter().take(MAX_SHADER_TEXTURES).enumerate() {
            if source.as_ref() == BACKDROP_TEXTURE {
                if let Some(backdrop) = &backdrop {
                    views[index] = backdrop.view.clone();
                    backdrops[index] = true;
                    params.mappings[index] = backdrop.uv_bounds();
                    params.sample_modes[index] = 1;
                }
            } else if let Some(image) = self.scene.textures.get(source)
                && image.nv12().is_none()
            {
                views[index] = image.view().clone();
                params.mappings[index] = [0.0, 0.0, 1.0, 1.0];
                params.sample_modes[index] = if image.premultiplied_srgb { 2 } else { 1 };
            }
        }
        let material = self.runtime_texture_group(views, backdrops);
        let time = if program.animated {
            self.compositor.effect_seconds
        } else {
            0.0
        };
        let view = self.geometry_uniform(target, transform, clip, time)?;
        let uniforms = self.uniform(&params)?;
        let globals = self.globals(view, Extra::RuntimeEffect(uniforms));
        let mask = self.mask_group(clip);

        // Normal draws share the enclosing render pass. During a capture the
        // effect gets timestamp boundaries so its cost can be attributed.
        let measuring = self.capture.is_some() && !(self.late_acquire && target.view == self.root);
        if measuring {
            self.flush_target(&target.view);
        }
        self.read_mask(target, clip);
        self.track_main_write(target, area);
        self.record(
            target,
            DrawPipeline::Runtime(pipeline),
            globals,
            material,
            Some(mask),
            &[bounds],
            clip.scissor,
            6,
        )?;
        self.compositor.render_stats.shader_effect_passes += 1;
        if measuring {
            self.pending_pass(target).shader = Some(id);
        }
        if measuring || backdrop.is_some() {
            self.flush_target(&target.view);
        }
        if let Some(backdrop) = backdrop {
            self.release(backdrop);
        }
        Ok(())
    }
    pub(super) fn runtime_texture_group(
        &mut self,
        views: [wgpu::TextureView; MAX_SHADER_TEXTURES],
        backdrops: [bool; MAX_SHADER_TEXTURES],
    ) -> wgpu::BindGroup {
        let compositor = &mut self.compositor;
        const MAX_TEXTURE_GROUPS: usize = 128;
        if compositor.runtime_texture_groups.len() >= MAX_TEXTURE_GROUPS
            && !compositor.runtime_texture_groups.contains_key(&views)
        {
            compositor.runtime_texture_groups.clear();
        }
        let cached = compositor
            .runtime_texture_groups
            .entry(views)
            .or_insert_with_key(|views| {
                compositor.render_stats.bind_groups_created += 1;
                TextureGroup {
                    group: pipelines::bind_group(
                        self.gpu,
                        &compositor.pipelines.layouts.runtime_textures,
                        &[
                            wgpu::BindingResource::TextureView(&views[0]),
                            wgpu::BindingResource::TextureView(&views[1]),
                            wgpu::BindingResource::TextureView(&views[2]),
                            wgpu::BindingResource::TextureView(&views[3]),
                            wgpu::BindingResource::Sampler(&compositor.linear),
                        ],
                    ),
                    backdrops,
                }
            });
        cached.group.clone()
    }
}
