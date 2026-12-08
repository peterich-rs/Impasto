//! Builds upload-free pictures and installs their geometry on the raster queue.

use std::sync::{
    Arc, OnceLock,
    atomic::{AtomicU64, Ordering},
};

use engine::scene::{BlendMode, CanvasComposite, Picture};

use super::{
    CompiledPicture, Compiler, Draw, Effect, Group, IDENTITY, PictureBounds, SCOPES_PER_BLOCK,
    Scope, root_state, summarize_bounds,
};
use crate::batch::{GpuMeshBuffer, MeshBuffer, MeshVertex};
use crate::gpu::Gpu;
use crate::status::Status;
use crate::textures::Load;

pub(super) fn next_geometry_id() -> u64 {
    static NEXT_ID: AtomicU64 = AtomicU64::new(1);
    NEXT_ID.fetch_add(1, Ordering::Relaxed)
}

/// Inputs used while resolving picture images.
pub struct CompileContext<'a, 'store, 'pixels> {
    pub gpu: &'a Gpu,
    pub device_generation: u64,
    pub fonts: &'a crate::FontLibrary,
    pub resolve: &'a mut dyn FnMut(&str) -> Option<crate::ImagePixels<'pixels>>,
    pub textures: &'a mut crate::textures::TextureTransaction<'store>,
    pub point_scale: f32,
    pub stream_mesh: bool,
}

/// Compiles one picture.
pub fn compile(
    picture: &Picture,
    context: &mut CompileContext<'_, '_, '_>,
    pool: Option<&rayon::ThreadPool>,
) -> Result<CompiledPicture, Status> {
    let prepared = prepare(
        picture,
        context.fonts,
        context.point_scale,
        pool,
        &mut |source| context.textures.load(context.gpu, source, context.resolve),
    )?;
    prepared.install(context.gpu, context.device_generation, context.stream_mesh)
}

/// Upload-free geometry prepared on a worker and installed in paint order.
pub struct PreparedPicture {
    compiled: CompiledPicture,
    vertices: Vec<MeshVertex>,
    indices: Vec<u32>,
}

impl PreparedPicture {
    // The only caller is the macOS system-font bounds test, so Linux
    // `cfg(test)` builds must not compile this accessor.
    #[cfg(all(test, target_os = "macos"))]
    pub(crate) fn bounds(&self) -> PictureBounds {
        self.compiled.bounds
    }

    pub fn install(
        mut self,
        gpu: &Gpu,
        device: u64,
        stream_mesh: bool,
    ) -> Result<CompiledPicture, Status> {
        self.compiled.device = device;
        self.compiled.resident_id = next_geometry_id();
        if !self.indices.is_empty() {
            use crate::arena::FrameArena;
            let mesh = if stream_mesh
                && self.vertices.len() <= FrameArena::vertex_limit::<MeshVertex>(gpu)
                && self.indices.len() <= FrameArena::vertex_limit::<u32>(gpu)
            {
                MeshBuffer::Streamed {
                    id: self.compiled.resident_id,
                    vertices: self.vertices.into_boxed_slice(),
                    indices: self.indices.into_boxed_slice(),
                    resident: OnceLock::new(),
                }
            } else {
                MeshBuffer::Resident(GpuMeshBuffer::upload(gpu, &self.vertices, &self.indices)?)
            };
            self.compiled
                .mesh_buffer
                .set(mesh)
                .map_err(|_| Status::BadScene)?;
        }
        Ok(self.compiled)
    }
}

pub fn prepare(
    picture: &Picture,
    fonts: &crate::FontLibrary,
    point_scale: f32,
    pool: Option<&rayon::ThreadPool>,
    load: &mut dyn FnMut(&Arc<str>) -> Load,
) -> Result<PreparedPicture, Status> {
    let origin = picture.origin;
    let mut compiler = Compiler {
        fonts,
        face_extents: rustc_hash::FxHashMap::default(),
        glyph_extents: Vec::new(),
        load,
        pool,
        point_scale,
        stack: vec![root_state()],
        folded_offset: [0.0; 2],
        folded_commands: 0,
        scopes: vec![Scope {
            state: root_state(),
            draws: Vec::new(),
            bounds: PictureBounds::Empty,
            has_rects: false,
        }],
        images: Vec::new(),
        waiting: Vec::new(),
        groups: Vec::new(),
        meshes: Arc::new(OnceLock::new()),
        vertices: Vec::new(),
        indices: Vec::new(),
        fringe_indices: Vec::new(),
        mesh_paint_slot: 0,
    };
    let mut commands = picture.commands().as_ref();
    while let Some((command, rest)) = commands.split_first() {
        let folded = compiler.fold_translation(commands)?;
        if folded == 0 {
            compiler.command(command)?;
            commands = rest;
        } else {
            commands = &commands[folded..];
        }
    }
    if compiler.stack.len() != 1 {
        // An unbalanced push was rejected at record time. Nothing to do.
        return Err(Status::BadScene);
    }
    let first_fringe = u32::try_from(compiler.indices.len()).map_err(|_| Status::BadScene)?;
    if !compiler.fringe_indices.is_empty() {
        compiler.indices.append(&mut compiler.fringe_indices);
        u32::try_from(compiler.indices.len()).map_err(|_| Status::BadScene)?;
        for draw in compiler
            .scopes
            .iter_mut()
            .flat_map(|scope| &mut scope.draws)
        {
            if let Draw::Mesh(mesh) = draw
                && Arc::ptr_eq(&mesh.buffer, &compiler.meshes)
                && let Some(fringe) = &mut mesh.fringe
            {
                fringe.indices.start += first_fringe;
                fringe.indices.end += first_fringe;
            }
        }
    }
    let DrawSummary {
        has_glyphs,
        has_shader_effect,
        supports_partial,
    } = summarize_draws(&mut compiler.scopes, compiler.groups.is_empty())?;
    let (bounds, scope_blocks) =
        prepare_bounds(&compiler.scopes, &mut compiler.groups, point_scale);
    let compiled = CompiledPicture {
        resident_id: 0,
        generation: picture.generation,
        has_glyphs,
        has_shader_effect,
        has_opaque_cover: compiler.groups.is_empty()
            && compiler.scopes.iter().any(|scope| {
                scope.state.clip.shapes.is_empty()
                    && scope.draws.iter().any(|draw| match draw {
                        Draw::Fill(color) => color[3] == 1.0,
                        Draw::Rects(run) => run.rects.iter().any(|rect| {
                            rect.kind == crate::batch::RECT_FILL
                                && rect.color[3] == 1.0
                                && rect.gradient_b[3] == 1.0
                                && rect.flags == 0
                                && rect.corners.is_none()
                        }),
                        _ => false,
                    })
            }),
        supports_partial,
        device: 0,
        bounds,
        mesh_buffer: compiler.meshes,
        reads_root: compiler.scopes.iter().any(|scope| {
            use engine::scene::shader::BACKDROP_TEXTURE;
            if scope.state.groups.is_empty()
                && scope.draws.iter().any(|draw| {
                    matches!(draw, Draw::ShaderEffect { textures, .. }
                        if textures.iter().any(|source| source.as_ref() == BACKDROP_TEXTURE))
                })
            {
                return true;
            }
            scope.state.groups.first().is_some_and(|&id| {
                matches!(
                    compiler.groups[id].effect,
                    Effect::BackdropBlur
                        | Effect::BackdropMaterial(..)
                        | Effect::Blend(BlendMode::Multiply)
                        | Effect::Canvas(CanvasComposite::Multiply)
                )
            })
        }),
        scale: point_scale,
        origin,
        scopes: compiler.scopes,
        scope_blocks,
        images: compiler.images,
        waiting: compiler.waiting,
        groups: compiler.groups,
    };
    Ok(PreparedPicture {
        compiled,
        vertices: compiler.vertices,
        indices: compiler.indices,
    })
}

struct DrawSummary {
    has_glyphs: bool,
    has_shader_effect: bool,
    supports_partial: bool,
}

fn summarize_draws(scopes: &mut [Scope], ungrouped: bool) -> Result<DrawSummary, Status> {
    let mut has_glyphs = false;
    let mut has_shader_effect = false;
    let mut supports_partial = ungrouped;
    for scope in scopes {
        for draw in &mut scope.draws {
            if let Draw::Rects(run) = draw {
                run.prepare()?;
            }
            if matches!(draw, Draw::Glyphs(_)) {
                has_glyphs = true;
            }
            has_shader_effect |= matches!(draw, Draw::ShaderEffect { .. });
            supports_partial &= matches!(
                draw,
                Draw::Rects(_)
                    | Draw::Images { .. }
                    | Draw::Glyphs(_)
                    | Draw::Fill(_)
                    | Draw::Mesh(_)
                    | Draw::Strokes { .. }
            ) && draw.source_over();
        }
    }
    Ok(DrawSummary {
        has_glyphs,
        has_shader_effect,
        supports_partial,
    })
}

fn prepare_bounds(
    scopes: &[Scope],
    groups: &mut [Group],
    point_scale: f32,
) -> (PictureBounds, Vec<PictureBounds>) {
    let scope_blocks = if groups.is_empty() && scopes.len() > SCOPES_PER_BLOCK {
        scopes
            .chunks(SCOPES_PER_BLOCK)
            .map(|scopes| summarize_bounds(scopes, &[], IDENTITY, point_scale).0)
            .collect::<Vec<_>>()
    } else {
        Vec::new()
    };
    let (bounds, content_by_group) = if scope_blocks.is_empty() {
        summarize_bounds(scopes, groups, IDENTITY, point_scale)
    } else {
        (
            scope_blocks
                .iter()
                .copied()
                .fold(PictureBounds::Empty, PictureBounds::union),
            Vec::new(),
        )
    };
    for (group, content) in groups.iter_mut().zip(content_by_group) {
        group.content = content;
    }
    (bounds, scope_blocks)
}
