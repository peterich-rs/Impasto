//! 从已布局的树录制合成层和绘制命令。

mod flat;
mod layers;
mod paint_prep;
mod pass;
mod pictures;
mod retained;
mod state;
#[cfg(test)]
mod tests;

use std::sync::Arc;

use rustc_hash::FxHashMap;

use crate::Error;
use crate::scene::DrawList;

use super::node::{NodeRef, PaintFlags};
use super::{NodeId, Tree};

pub(in crate::tree) use paint_prep::positive_sigma;
use paint_prep::{
    PaintKind, PreparedGradient, RectPaint, intersect, outside, paint_kind, prepared_gradient,
    rect_paint,
};
pub(in crate::tree) use pictures::{invalidate_subtree_layers, sweep_subtree_layers};
use retained::{LayerKey, OwnerCommands};
pub(in crate::tree) use retained::{
    arm_paint_slot_for_motion, begin_text_layout_delta, forget_paint_slot, invalidate_layer_delta,
    queue_list_cell_origin_patch, queue_list_cell_picture_patch, queue_picture_patch,
    queue_scroll_patch, update_clip_path_slot, update_clip_radius, update_opacity_slot,
    update_rect_slot, update_transform_slot, uses_paint_slot,
};
pub(in crate::tree) use state::SceneState;
use state::{FlatList, PaintClip, RecordAt, RunScope, SubtreeLayers, SweepFrame};

impl Tree {
    pub fn canvas_geometry_epoch(&self) -> u64 {
        self.scene.canvas_geometry_epoch
    }

    pub(in crate::tree) fn canvas_geometry_changed(&mut self) {
        self.interaction.mark_hit_dirty();
        self.scene.bump_canvas_geometry_epoch();
    }

    /// True when the content box cannot contribute pixels in the surface or
    /// a paint clip. Rounded clips use their enclosing rectangle.
    pub fn canvas_is_offscreen(&self, id: NodeId) -> bool {
        self.canvas_outside(id, false)
    }

    /// Includes a small scroll buffer and the full range of active compositor tracks.
    pub fn canvas_should_defer(&self, id: NodeId) -> bool {
        self.canvas_outside(id, true)
    }

    fn canvas_outside(&self, id: NodeId, prepare_scroll: bool) -> bool {
        let Some(node) = self.get(id) else {
            return true;
        };
        let mut path = Vec::new();
        let mut current = Some(id);
        while let Some(id) = current {
            let Some(node) = self.get(id) else {
                return false;
            };
            if node.hidden_from_paint() {
                return true;
            }
            path.push((id, node));
            current = node.parent();
        }
        if path.last().map(|(id, _)| *id) != self.store.root {
            return true;
        }
        // Effects that can sample or extend beyond a content box leave the
        // decision to the player, as do transforms other than translation.
        if path.iter().any(|(_, node)| {
            let transform = node.transform();
            (node.paints_transform()
                && (transform.rotate_rad != 0.0
                    || transform.scale_x != 1.0
                    || transform.scale_y != 1.0))
                || node.blur() > 0.0
                || node.backdrop() > 0.0
                || !node.drop_shadows().is_empty()
                || node.blend() != crate::scene::BlendMode::SrcOver
        }) {
            return false;
        }

        let (mut x, mut y) = self.viewport.origin();
        let mut clips = Vec::new();
        let mut reach = [0.0_f32; 4];
        if let Some((clip_x, clip_y, w, h)) = self.viewport.root_clip_rect() {
            clips.push((
                PaintClip {
                    x: clip_x,
                    y: clip_y,
                    w,
                    h,
                },
                reach,
                prepare_scroll,
            ));
        }
        for (ancestor_id, ancestor) in path.into_iter().rev() {
            let mut moving_x = false;
            let mut moving_y = false;
            if prepare_scroll {
                use crate::motion::AnimProp;
                for motion in self
                    .motion
                    .motions
                    .iter()
                    .filter(|motion| motion.node == ancestor_id)
                {
                    match motion.prop {
                        AnimProp::ScrollX => moving_x = true,
                        AnimProp::ScrollY => moving_y = true,
                        AnimProp::TranslateX
                        | AnimProp::TranslateY
                        | AnimProp::Rotate
                        | AnimProp::Scale
                        | AnimProp::ScaleX
                        | AnimProp::ScaleY => return false,
                        _ => {}
                    }
                }
            }
            let effect = paint_kind(ancestor);
            x += ancestor.x();
            y += ancestor.y();
            if effect.transform {
                let transform = ancestor.transform();
                x += transform.translate_x;
                y += transform.translate_y;
            }
            if ancestor.idx == node.idx {
                break;
            }
            if effect.clip || effect.scroll {
                clips.push((
                    PaintClip {
                        x,
                        y,
                        w: ancestor.w(),
                        h: ancestor.h(),
                    },
                    reach,
                    prepare_scroll && effect.scroll,
                ));
            }
            if effect.scroll {
                let (dx, dy) = ancestor.scroll_paint();
                if moving_x || moving_y {
                    let limits = self.scroll_limits(ancestor_id);
                    if moving_x {
                        reach[0] += (dx - limits.0).min(0.0);
                        reach[2] += dx.max(0.0);
                    }
                    if moving_y {
                        let [low, high] = self
                            .motion
                            .list_compositor_windows
                            .get(&ancestor_id)
                            .and_then(Option::as_ref)
                            .map_or([0.0, limits.1], |window| window.bounds);
                        reach[1] += (dy - high).min(0.0);
                        reach[3] += (dy - low).max(0.0);
                    }
                }
                x -= dx;
                y -= dy;
            }
        }
        // Allow for a fractional clip edge sharing a device pixel.
        let edge = self.pixel_scale().recip().max(1.0);
        clips.into_iter().any(|(clip, prefix, buffer)| {
            let (margin_x, margin_y) = if buffer {
                (clip.w * 0.125, clip.h * 0.125)
            } else {
                (0.0, 0.0)
            };
            let left = reach[0] - prefix[0] - edge - margin_x;
            let top = reach[1] - prefix[1] - edge - margin_y;
            let right = reach[2] - prefix[2] + edge + margin_x;
            let bottom = reach[3] - prefix[3] + edge + margin_y;
            outside(
                Some(clip),
                x + node.content_x() + left,
                y + node.content_y() + top,
                node.content_w() + right - left,
                node.content_h() + bottom - top,
            )
        })
    }

    /// Records a flattened command view for inspection and comparison in tests.
    pub fn record(&mut self) -> Result<DrawList, Error> {
        let mut commands = Vec::new();
        self.record_scene(FlatList(Some(&mut commands)))?;
        Ok(DrawList { commands })
    }

    /// Records the compositing layers and their pictures for the current frame.
    pub fn record_layers(&mut self) -> Result<(), Error> {
        self.record_scene(FlatList(None))
    }

    fn hidden_image_demand(&self, id: NodeId) -> Option<crate::scene::HiddenImageDemand> {
        use super::node::PaintFlags;

        let root = self.store.root?;
        let node = self.get(id)?;
        let image = node.image()?;
        if crate::scene::image::is_inline_source(&image.source) {
            return None;
        }
        let bounds = self.scene_rect(id).ok()?;
        let mut current = id;
        loop {
            let ancestor = self.get(current)?;
            if ancestor.hidden_from_paint() {
                return None;
            }
            if current == root
                || ancestor.is_scroll()
                || ancestor.paint_flags().contains(PaintFlags::CLIP)
            {
                let clip = self.scene_rect(current).ok()?;
                if bounds.x + bounds.w <= clip.x
                    || bounds.y + bounds.h <= clip.y
                    || bounds.x >= clip.x + clip.w
                    || bounds.y >= clip.y + clip.h
                {
                    return None;
                }
            }
            if current == root {
                break;
            }
            current = ancestor.parent()?;
        }
        let width = if node.content_w() > 0.0 {
            node.content_w()
        } else {
            node.w()
        };
        let height = if node.content_h() > 0.0 {
            node.content_h()
        } else {
            node.h()
        };
        let extent = (!image.mode.needs_natural_size() && width > 0.0 && height > 0.0).then(|| {
            [
                width * (bounds.w / node.w()).max(1.0),
                height * (bounds.h / node.h()).max(1.0),
            ]
        });
        Some(crate::scene::HiddenImageDemand {
            source: Arc::clone(&image.source),
            required: image.required,
            extent,
        })
    }

    fn record_scene(&mut self, mut out: FlatList<'_>) -> Result<(), Error> {
        self.flush_styles()?;
        if self.needs_layout() {
            return Err(Error::LayoutRequired);
        }
        if let Some(commands) = out.0.as_mut() {
            commands.clear();
        }
        self.sync_scroll_offsets();
        self.solve_post_layout_constraints()?;
        self.sync_metrics();
        self.finish_measure();
        // Retained pictures can be reused across scroll and opacity updates.
        // Evaluate the tracked leaves against this frame's viewport independently.
        self.scene.layers.hidden_image_demands = self
            .scene
            .zero_alpha_images
            .iter()
            .filter_map(|&id| self.hidden_image_demand(id))
            .collect();
        let had_overlay = self
            .scene
            .layers
            .pictures
            .last()
            .is_some_and(|picture| picture.id == super::repaint::OVERLAY_PICTURE_ID);
        if out.0.is_none()
            && !had_overlay
            && !self.debug.overlay_visible()
            && retained::apply_layer_patches(self)
        {
            super::repaint::finish_repaints(self);
            return Ok(());
        }
        let mut previous = std::mem::take(&mut self.scene.retained.spare);
        std::mem::swap(&mut previous.layers, &mut self.scene.layers.layers);
        std::mem::swap(&mut previous.pictures, &mut self.scene.layers.pictures);
        std::mem::swap(&mut previous.keys, &mut self.scene.retained.keys);
        self.scene.retained.begin();
        self.scene.picture_writes = 0;
        self.scene.layer_record_visits = 0;
        self.scene.layers.layers.clear();
        self.scene.layers.pictures.clear();
        self.scene.retained.keys.clear();
        self.scene.layers.shader_uniforms.clear();
        self.scene.scratch.reset();
        super::compositor_motion::begin_compositor_record(self);
        let root = self.store.root.ok_or(Error::NoRoot)?;
        let _ = sweep_subtree_layers(self, root);
        let origin = self.viewport.origin();
        self.scene.scratch.run.scope = Some(RunScope {
            owner: root,
            base: origin,
            mirror: origin,
            segment: 0,
        });
        layers::emit_node(self, root, &mut out, origin, (0.0, 0.0), None);
        pictures::close_run(self);
        if out.0.is_none()
            && !self.renders_layer_node(root)
            && !self.is_picture_owner(root)
            && self.scene.layers.pictures.len() == 1
            && self.scene.layers.layers.len() == 1
            && !retained::subtree_has_platform_view(self, root)
            && pictures::subtree_flat(self, root)
            && let Some(node) = self.get(root)
            && node.paint_props().is_none()
            && !paint_kind(node).clip
            && (node.is_view() || node.is_stack())
            && node.canvas().is_none()
            && node.external().is_none()
            && !self.scene.retained.owners.contains_key(&root)
        {
            let root_abs = (origin.0 + node.x(), origin.1 + node.y());
            pictures::remember_owner(
                self,
                root,
                OwnerCommands::Run {
                    origin: root_abs,
                    segment: 0,
                },
                0,
                0,
            );
        }
        pictures::leave_owner(self, root);
        self.scene.scratch.run.scope = None;
        super::compositor_motion::finish_compositor_record(self);
        if self.debug.repaint.is_some() {
            let prior: FxHashMap<_, _> = previous
                .keys
                .iter()
                .zip(&previous.layers)
                .map(|(key, layer)| (*key, &layer.kind))
                .collect();
            for index in 0..self.scene.layers.layers.len() {
                let key = self.scene.retained.keys[index];
                let LayerKey::Node(node, _) = key else {
                    continue;
                };
                if prior
                    .get(&key)
                    .is_none_or(|kind| **kind != self.scene.layers.layers[index].kind)
                {
                    super::repaint::commit_repaint(
                        self,
                        node,
                        super::PaintPath::FullPictureRebuild,
                        None,
                        0,
                    );
                }
            }
        }
        super::repaint::finish_repaints(self);
        if self.debug.overlay_visible() {
            let commands = super::repaint::overlay_commands(self);
            if !commands.is_empty() {
                pictures::adopt_picture(
                    self,
                    Arc::new(crate::scene::Picture::new(
                        super::repaint::OVERLAY_PICTURE_ID,
                        self.scene.layer_epoch,
                        (0.0, 0.0),
                        commands.into(),
                    )),
                );
            }
        }
        self.scene
            .runs
            .retain(|id, _| self.scene.scratch.finished_owners.contains(id));
        debug_assert!(self.scene.scratch.layer_stack.is_empty());
        if self.scene.layers.epoch != self.scene.layer_epoch {
            self.scene.retained.delta =
                previous.changes(&self.scene.layers, &self.scene.retained.keys);
        }
        previous.layers.clear();
        previous.pictures.clear();
        previous.keys.clear();
        self.scene.retained.spare = previous;
        self.scene.layers.epoch = self.scene.layer_epoch;
        self.scene.retained.invalid = false;
        debug_assert_eq!(self.scene.layers.validate_topology(), Ok(()));
        Ok(())
    }

    /// Selection fill and composing underline, in paragraph space.
    pub(super) fn editor_mark_rects(&mut self, id: NodeId) -> Vec<(super::Rect, [u8; 4])> {
        let snapshot = self.get(id).and_then(|node| {
            let text = node.text()?;
            let editor = text.editor.as_ref()?;
            if editor.value().text != text.utf8.as_ref() {
                return None;
            }
            Some((
                editor.value().selection.ordered(),
                editor.value().composing.clone(),
                text.color,
            ))
        });
        let Some(((start, end), composing, color)) = snapshot else {
            return Vec::new();
        };
        let mut marks = Vec::new();
        if start != end
            && let Ok(rects) = self.selection_rects(id, start, end)
        {
            for rect in rects {
                marks.push((rect, [128, 176, 255, 80]));
            }
        }
        if let Some(range) = composing
            && range.end > range.start
            && let Ok(rects) = self.selection_rects(id, range.start, range.end)
        {
            for rect in rects {
                marks.push((
                    super::Rect {
                        x: rect.x,
                        y: (rect.y + rect.h - 2.0).max(rect.y),
                        w: rect.w,
                        h: 2.0_f32.min(rect.h),
                    },
                    color,
                ));
            }
        }
        marks
    }

    /// Commands written into pictures by the last [`Tree::record`]. A replay is zero.
    pub fn picture_writes(&self) -> usize {
        self.scene.picture_writes
    }

    /// Epoch, layer count, and cached picture count from the last record.
    pub fn layer_tree_stats(&self) -> (u64, usize, usize) {
        (
            self.scene.layer_epoch,
            self.scene.layers.layers.len(),
            self.scene.picture_cache_len(),
        )
    }

    /// Entries visited while assembling layers in the last record.
    pub fn layer_record_visits(&self) -> u32 {
        self.scene.layer_record_visits
    }

    #[cfg(test)]
    pub(crate) fn picture_cache_len(&self) -> usize {
        self.scene.picture_cache_len()
    }

    /// Nodes `record` walks, including rows whose clipped children are skipped.
    pub fn record_visit_count(&mut self) -> Result<usize, Error> {
        let mut commands = Vec::new();
        Ok(flat::record_node(
            self,
            self.store.root.ok_or(Error::NoRoot)?,
            &mut commands,
            RecordAt {
                parent: self.viewport.origin(),
                offset: (0.0, 0.0),
                space: (0.0, 0.0),
                clip: None,
                descend: true,
            },
        ))
    }

    /// The last retained scene changes, relative to the preceding layer snapshot.
    pub fn take_scene_delta(&mut self) -> Option<crate::scene::SceneDelta> {
        retained::take_scene_delta(self)
    }

    /// Independent scale for a transform node. Non-finite values or values whose
    /// absolute value is below `1e-4` are rejected and leave the node unchanged.
    pub fn set_scale_xy(&mut self, id: NodeId, scale_x: f32, scale_y: f32) -> Result<(), Error> {
        super::paint_props::set_scale_xy(self, id, scale_x, scale_y)
    }

    /// Center stroke on this node's fill rectangle. Non-positive width clears it.
    pub fn set_stroke(&mut self, id: NodeId, width: f32, color: [u8; 4]) -> Result<(), Error> {
        super::paint_props::set_stroke(self, id, width, color)
    }

    /// Unit-square gradient. Fewer than two legal stops records as a solid fill.
    pub fn set_gradient(
        &mut self,
        id: NodeId,
        gradient: Option<crate::scene::Gradient>,
    ) -> Result<(), Error> {
        super::paint_props::set_gradient(self, id, gradient)
    }

    /// Material shadow. Non-positive elevation records no shadow.
    pub fn set_shadow(
        &mut self,
        id: NodeId,
        shadow: Option<crate::scene::Shadow>,
    ) -> Result<(), Error> {
        super::paint_props::set_shadow(self, id, shadow)
    }

    /// Box shadows drawn before the rectangle, in the same picture.
    pub fn set_box_shadows(
        &mut self,
        id: NodeId,
        shadows: impl Into<Arc<[crate::scene::BoxShadow]>>,
    ) -> Result<(), Error> {
        super::paint_props::set_box_shadows(self, id, shadows.into())
    }

    /// Foreground blur in scene points. Non-positive or non-finite sigma records nothing.
    pub fn set_blur(&mut self, id: NodeId, sigma: f32) -> Result<(), Error> {
        super::paint_props::set_blur(self, id, sigma)
    }

    /// Backdrop blur in scene points. Non-positive or non-finite sigma records nothing.
    pub fn set_backdrop_blur(&mut self, id: NodeId, sigma: f32) -> Result<(), Error> {
        super::paint_props::set_backdrop_blur(self, id, sigma)
    }

    /// Composites the backdrop with a material inside this node's bounds.
    pub fn set_backdrop_material(
        &mut self,
        id: NodeId,
        material: Option<Arc<crate::scene::BackdropMaterial>>,
    ) -> Result<(), Error> {
        super::paint_props::set_backdrop_material(self, id, material)
    }

    /// Filters this node and its descendants after they have been composited.
    pub fn set_color_filter(
        &mut self,
        id: NodeId,
        matrix: Option<Arc<crate::scene::ColorMatrix>>,
    ) -> Result<(), Error> {
        super::paint_props::set_color_filter(self, id, matrix)
    }

    /// Layer blend. [`crate::scene::BlendMode::SrcOver`] records no push and no pop.
    pub fn set_blend(&mut self, id: NodeId, mode: crate::scene::BlendMode) -> Result<(), Error> {
        super::paint_props::set_blend(self, id, mode)
    }

    /// Registers SkSL for this session and reuses an ID for identical registrations.
    pub fn register_shader_program(
        &mut self,
        source: &str,
        clock: crate::scene::ShaderClock,
    ) -> Result<crate::scene::ShaderProgramId, crate::scene::ShaderError> {
        super::shader::register_shader_program(self, source, clock)
    }

    /// Installs or updates a declarative offscreen 2D canvas on this tree's layer snapshot.
    pub fn set_offscreen_canvas(&mut self, spec: crate::scene::OffscreenCanvasSpec) {
        super::shader::set_offscreen_canvas(self, spec)
    }

    /// Removes a declarative offscreen 2D canvas from this tree's layer snapshot.
    pub fn remove_offscreen_canvas(&mut self, id: &str) {
        super::shader::remove_offscreen_canvas(self, id)
    }

    /// Assigns an effect to the content box of a node without invalidating layout.
    pub fn set_shader_effect(
        &mut self,
        id: NodeId,
        effect: Option<crate::scene::ShaderEffect>,
    ) -> Result<(), Error> {
        super::shader::set_shader_effect(self, id, effect)
    }

    /// Animates one shader parameter from its current value using the scene clock.
    pub fn animate_shader_uniform(
        &mut self,
        id: NodeId,
        index: u8,
        to: f32,
        duration_ms: f64,
        easing: crate::motion::Easing,
    ) -> Result<(), Error> {
        super::shader::animate_shader_uniform(self, id, index, to, duration_ms, easing)
    }

    pub fn observes_compositor_motion(&self, node: NodeId) -> bool {
        super::compositor_motion::CompositorCtx::from_tree(self).observes_compositor_motion(node)
    }

    /// Whether all active source motions still match the installed layer tracks.
    pub fn compositor_eligibility(
        &self,
        tracks: &[crate::scene::CompositorTrack],
        scroll_observed: impl Fn(NodeId) -> bool,
    ) -> crate::scene::CompositorEligibility {
        super::compositor_motion::CompositorCtx::from_tree(self)
            .compositor_eligibility(tracks, scroll_observed)
    }

    /// Align the tree with the last frame actually shown before delivering input.
    pub fn commit_compositor_state(&mut self, snapshot: &crate::scene::CompositorSnapshot) {
        super::compositor_motion::commit_compositor_state(self, snapshot)
    }

    #[cfg(test)]
    pub(in crate::tree) fn assert_full_scene_matches(&mut self) -> Result<(), Error> {
        let mut patched = self.layer_tree();
        invalidate_layer_delta(self);
        self.scene.pictures.clear();
        self.record_layers()?;
        let mut fresh = self.layer_tree();
        let ignore_epochs = |tree: &mut crate::scene::LayerTree| {
            tree.epoch = 0;
            for picture in &mut tree.pictures {
                Arc::make_mut(picture).generation = 0;
            }
        };
        ignore_epochs(&mut fresh);
        ignore_epochs(&mut patched);
        assert_eq!(patched, fresh);
        Ok(())
    }
}
