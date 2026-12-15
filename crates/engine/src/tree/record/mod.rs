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
use retained::{LayerKey, OwnerCommands};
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
            && !self.overlay_visible()
            && retained::apply_layer_patches(self)
        {
            self.finish_repaints();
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
        self.begin_compositor_record();
        let root = self.store.root.ok_or(Error::NoRoot)?;
        let _ = pictures::sweep_subtree_layers(self, root);
        let origin = self.viewport.origin();
        self.scene.scratch.run.scope = Some(RunScope {
            owner: root,
            base: origin,
            mirror: origin,
            segment: 0,
        });
        layers::emit_node(self, root, &mut out, origin, (0.0, 0.0), None);
        pictures::close_run(self);
        pictures::leave_owner(self, root);
        self.scene.scratch.run.scope = None;
        self.finish_compositor_record();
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
                    self.commit_repaint(node, super::PaintPath::FullPictureRebuild, None, 0);
                }
            }
        }
        self.finish_repaints();
        if self.overlay_visible() {
            let commands = self.overlay_commands();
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

    pub(super) fn sweep_subtree_layers(&mut self, id: NodeId) -> bool {
        pictures::sweep_subtree_layers(self, id)
    }

    pub(super) fn invalidate_subtree_layers(&mut self, id: NodeId) {
        pictures::invalidate_subtree_layers(self, id)
    }

    /// The last retained scene changes, relative to the preceding layer snapshot.
    pub fn take_scene_delta(&mut self) -> Option<crate::scene::SceneDelta> {
        retained::take_scene_delta(self)
    }

    pub(in crate::tree) fn invalidate_layer_delta(&mut self) {
        retained::invalidate_layer_delta(self)
    }

    pub(in crate::tree) fn uses_paint_slot(&self, id: NodeId) -> bool {
        retained::uses_paint_slot(self, id)
    }

    pub(in crate::tree) fn forget_paint_slot(&mut self, id: NodeId) {
        retained::forget_paint_slot(self, id)
    }

    pub(in crate::tree) fn update_rect_slot(&mut self, id: NodeId) -> bool {
        retained::update_rect_slot(self, id)
    }

    pub(in crate::tree) fn update_clip_radius(&mut self, id: NodeId) -> bool {
        retained::update_clip_radius(self, id)
    }

    pub(in crate::tree) fn arm_paint_slot_for_motion(&mut self, id: NodeId) {
        retained::arm_paint_slot_for_motion(self, id)
    }

    pub(in crate::tree) fn update_clip_path_slot(&mut self, id: NodeId) -> bool {
        retained::update_clip_path_slot(self, id)
    }

    pub(in crate::tree) fn update_transform_slot(&mut self, id: NodeId) -> bool {
        retained::update_transform_slot(self, id)
    }

    pub(in crate::tree) fn update_opacity_slot(&mut self, id: NodeId, alpha: u8) -> bool {
        retained::update_opacity_slot(self, id, alpha)
    }

    pub(in crate::tree) fn queue_picture_patch(&mut self, owner: NodeId) -> bool {
        retained::queue_picture_patch(self, owner)
    }

    pub(in crate::tree) fn queue_list_cell_picture_patch(&mut self, cell: NodeId) -> bool {
        retained::queue_list_cell_picture_patch(self, cell)
    }

    pub(in crate::tree) fn queue_list_cell_origin_patch(
        &mut self,
        cell: NodeId,
        x: f32,
        y: f32,
    ) -> bool {
        retained::queue_list_cell_origin_patch(self, cell, x, y)
    }

    pub(in crate::tree) fn queue_scroll_patch(&mut self, id: NodeId) -> bool {
        retained::queue_scroll_patch(self, id)
    }

    #[cfg(test)]
    pub(in crate::tree) fn assert_full_scene_matches(&mut self) -> Result<(), Error> {
        let mut patched = self.layer_tree();
        self.invalidate_layer_delta();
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
