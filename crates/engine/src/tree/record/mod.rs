//! 从已布局的树录制合成层和绘制命令。

use std::sync::Arc;

use rustc_hash::{FxHashMap, FxHashSet};

use crate::scene::{Command, DrawList};

use super::node::{NodeRef, PaintFlags};
use super::{NodeId, Tree};
use crate::Error;

mod flat;
mod layers;
mod pass;
mod retained;

use flat::translate_command;
pub(super) use retained::RetainedLayers;
use retained::{LayerKey, OwnerCommands, RecordedOwner};

/// One node in the iterative layer sweep. `expanded` means its children are already stacked.
#[derive(Clone, Copy)]
pub(super) struct SweepFrame {
    id: NodeId,
    expanded: bool,
}

/// Properties of strict descendants that affect the owner's recording.
#[derive(Clone, Copy, Default)]
pub(super) struct SubtreeLayers {
    pub(super) effects: bool,
    pub(super) picture_owners: bool,
}

impl SubtreeLayers {
    pub(super) fn requires_clip_layer(self) -> bool {
        // A descendant's picture boundary closes the current command run.
        self.effects || self.picture_owners
    }
}

/// Axis-aligned clip in paint space. `None` means a transform ancestor made culling unsafe.
#[derive(Clone, Copy)]
pub(super) struct PaintClip {
    x: f32,
    y: f32,
    w: f32,
    h: f32,
}

/// Parent origin, scroll offset, and clip for one `record_node` visit.
#[derive(Clone, Copy)]
struct RecordAt {
    parent: (f32, f32),
    offset: (f32, f32),
    space: (f32, f32),
    clip: Option<PaintClip>,
    descend: bool,
}

/// Coordinate frame of the run currently being captured.
#[derive(Clone, Copy)]
pub(super) struct RunScope {
    owner: NodeId,
    /// Picture origin. Content commands are relative to this point.
    base: (f32, f32),
    /// Added to captured commands when writing the flat list.
    mirror: (f32, f32),
    /// Next segment index for `owner` in this frame.
    segment: usize,
}

/// In-progress run. `scope` is `None` outside [`Tree::record_layers`].
pub(super) struct RunState {
    scope: Option<RunScope>,
    commands: Vec<Command>,
    first: Option<NodeId>,
}

impl RunState {
    fn new() -> Self {
        Self {
            scope: None,
            commands: Vec::new(),
            first: None,
        }
    }
}

/// Scratch buffers used strictly during one recording or sweep pass.
pub(super) struct RecordScratch {
    /// Capture in progress. Empty outside `record_layers`.
    pub(super) run: RunState,
    /// Owners whose runs were sealed by the current `record_layers`.
    pub(super) finished_owners: Vec<NodeId>,
    /// Parent layer while `record` is linking the layer tree.
    pub(super) layer_stack: Vec<crate::scene::LayerId>,
    /// Last sibling linked under each layer, indexed by [`crate::scene::LayerId`].
    pub(super) layer_tail: Vec<Option<crate::scene::LayerId>>,
    /// Last layer linked with no parent. Its `next` is the following top-level layer.
    pub(super) layer_top: Option<crate::scene::LayerId>,
    /// Reused by [`Tree::sweep_subtree_layers`].
    pub(super) sweep_stack: Vec<SweepFrame>,
    pub(super) sweep_children: Vec<NodeId>,
}

impl RecordScratch {
    pub(super) fn new() -> Self {
        Self {
            run: RunState::new(),
            finished_owners: Vec::new(),
            layer_stack: Vec::new(),
            layer_tail: Vec::new(),
            layer_top: None,
            sweep_stack: Vec::new(),
            sweep_children: Vec::new(),
        }
    }

    fn reset(&mut self) {
        self.layer_stack.clear();
        self.layer_tail.clear();
        self.layer_top = None;
        self.finished_owners.clear();
    }
}

/// Owned scene snapshots, picture caches, shader bindings, repaint flags, and recording scratch.
pub(super) struct SceneState {
    pub(super) scratch: RecordScratch,
    pub(super) motion_layers: FxHashMap<NodeId, super::compositor_motion::MotionLayers>,
    /// Laid-out images omitted solely because of zero opacity.
    pub(super) zero_alpha_images: FxHashSet<NodeId>,
    /// Child picture of a scroll or boundary. Keyed by the owner node.
    pub(super) pictures: FxHashMap<NodeId, Arc<crate::scene::Picture>>,
    /// Runs keyed by the owner that closed them, in paint order.
    pub(super) runs: FxHashMap<NodeId, Vec<Arc<crate::scene::Picture>>>,
    /// Layer and picture ownership summaries, invalidated along changed paths.
    pub(super) subtree_layers: FxHashMap<NodeId, SubtreeLayers>,
    /// Commands written into pictures by the latest `record`.
    pub(super) picture_writes: usize,
    pub(super) layer_record_visits: u32,
    /// Bumps when a picture is rebuilt or a layer property changes.
    pub(super) layer_epoch: u64,
    pub(super) canvas_geometry_epoch: u64,
    pub(super) layers: crate::scene::LayerTree,
    pub(super) retained: RetainedLayers,
    /// Shader effects are sparse. Regular nodes do not carry a shader slot.
    pub(super) shader_effects: FxHashMap<NodeId, crate::scene::ShaderEffect>,
    /// Paint changed. Layout boxes stay valid.
    pub(super) needs_paint: bool,
    pub(super) repaint_boundaries_dirtied: u32,
}

impl SceneState {
    pub(super) fn new() -> Self {
        Self {
            scratch: RecordScratch::new(),
            motion_layers: FxHashMap::default(),
            zero_alpha_images: FxHashSet::default(),
            pictures: FxHashMap::default(),
            runs: FxHashMap::default(),
            subtree_layers: FxHashMap::default(),
            picture_writes: 0,
            layer_record_visits: 0,
            layer_epoch: 0,
            canvas_geometry_epoch: 0,
            layers: crate::scene::LayerTree::empty(),
            retained: RetainedLayers::default(),
            shader_effects: FxHashMap::default(),
            needs_paint: false,
            repaint_boundaries_dirtied: 0,
        }
    }

    pub(super) fn bump_layer_epoch(&mut self) {
        self.layer_epoch = self.layer_epoch.wrapping_add(1);
    }

    pub(super) fn bump_canvas_geometry_epoch(&mut self) {
        self.canvas_geometry_epoch = self.canvas_geometry_epoch.wrapping_add(1);
    }

    pub(super) fn retire_node(&mut self, id: NodeId) {
        self.zero_alpha_images.remove(&id);
        self.pictures.remove(&id);
        self.runs.remove(&id);
        self.subtree_layers.remove(&id);
    }

    pub(super) fn picture_cache_len(&self) -> usize {
        self.pictures.len() + self.runs.values().map(Vec::len).sum::<usize>()
    }

    pub(super) fn take_repaint_boundaries_dirtied(&mut self) -> u32 {
        std::mem::take(&mut self.repaint_boundaries_dirtied)
    }
}

struct FlatList<'a>(Option<&'a mut Vec<Command>>);

impl FlatList<'_> {
    fn push(&mut self, command: Command) {
        if let Some(out) = self.0.as_mut() {
            out.push(command);
        }
    }
}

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
        if out.0.is_none() && !had_overlay && !self.overlay_visible() && self.apply_layer_patches()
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
        let _ = self.sweep_subtree_layers(root);
        let origin = self.viewport.origin();
        self.scene.scratch.run.scope = Some(RunScope {
            owner: root,
            base: origin,
            mirror: origin,
            segment: 0,
        });
        self.emit_node(root, &mut out, origin, (0.0, 0.0), None);
        self.close_run();
        self.leave_owner(root);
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
                self.adopt_picture(Arc::new(crate::scene::Picture::new(
                    super::repaint::OVERLAY_PICTURE_ID,
                    self.scene.layer_epoch,
                    (0.0, 0.0),
                    commands.into(),
                )));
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
    fn editor_mark_rects(&mut self, id: NodeId) -> Vec<(super::Rect, [u8; 4])> {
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
        Ok(self.record_node(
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

    /// Independent scale for a transform node. Non-finite values or values whose
    /// absolute value is below `1e-4` are rejected and leave the node unchanged.
    pub fn set_scale_xy(&mut self, id: NodeId, scale_x: f32, scale_y: f32) -> Result<(), Error> {
        if !scale_x.is_finite()
            || !scale_y.is_finite()
            || scale_x.abs() < 1.0e-4
            || scale_y.abs() < 1.0e-4
        {
            return Err(Error::BadNumber);
        }
        let was_identity = self.node(id)?.transform().is_identity();
        {
            let mut node = self.node_mut(id)?;
            let Some(geom) = node.transform_mut() else {
                return Err(Error::WrongKind);
            };
            geom.scale_x = scale_x;
            geom.scale_y = scale_y;
        }
        let is_identity = self.node(id)?.transform().is_identity();
        if was_identity == is_identity {
            if !self.update_transform_slot(id) {
                self.paint_layer_value();
            }
        } else {
            self.repaint_ancestors(id);
        }
        Ok(())
    }

    /// Center stroke on this node's fill rectangle. Non-positive width clears it.
    pub fn set_stroke(&mut self, id: NodeId, width: f32, color: [u8; 4]) -> Result<(), Error> {
        {
            let mut node = self.node_mut(id)?;
            node.write_paint(|paint| {
                paint.borders = crate::scene::EdgeBorders {
                    widths: [if width.is_finite() && width > 0.0 {
                        width
                    } else {
                        0.0
                    }; 4],
                    colors: [color; 4],
                    style: crate::scene::StrokeLineStyle::Solid,
                };
            });
        }
        if !self.update_rect_slot(id) {
            self.mark_repaint(id);
        }
        Ok(())
    }

    /// Unit-square gradient. Fewer than two legal stops records as a solid fill.
    pub fn set_gradient(
        &mut self,
        id: NodeId,
        gradient: Option<crate::scene::Gradient>,
    ) -> Result<(), Error> {
        self.node_mut(id)?
            .write_paint(|paint| paint.gradient = gradient);
        self.mark_repaint(id);
        Ok(())
    }

    /// Material shadow. Non-positive elevation records no shadow.
    pub fn set_shadow(
        &mut self,
        id: NodeId,
        shadow: Option<crate::scene::Shadow>,
    ) -> Result<(), Error> {
        self.node_mut(id)?
            .write_paint(|paint| paint.shadow = shadow);
        self.mark_repaint(id);
        Ok(())
    }

    /// Box shadows drawn before the rectangle, in the same picture.
    pub fn set_box_shadows(
        &mut self,
        id: NodeId,
        shadows: impl Into<Arc<[crate::scene::BoxShadow]>>,
    ) -> Result<(), Error> {
        let shadows = shadows.into();
        self.node_mut(id)?
            .write_paint(|paint| paint.box_shadows = shadows);
        self.mark_repaint(id);
        Ok(())
    }

    /// Foreground blur in scene points. Non-positive or non-finite sigma records nothing.
    pub fn set_blur(&mut self, id: NodeId, sigma: f32) -> Result<(), Error> {
        let previous = positive_sigma(self.node(id)?.blur()).is_some();
        self.node_mut(id)?.write_paint(|paint| paint.blur = sigma);
        self.stage_repaint(id, super::RepaintReason::EFFECT_LAYER);
        let next = positive_sigma(self.node(id)?.blur()).is_some();
        if previous == next {
            self.paint_layer_value();
        } else {
            self.repaint_ancestors(id);
        }
        Ok(())
    }

    /// Backdrop blur in scene points. Non-positive or non-finite sigma records nothing.
    pub fn set_backdrop_blur(&mut self, id: NodeId, sigma: f32) -> Result<(), Error> {
        let previous = positive_sigma(self.node(id)?.backdrop()).is_some();
        self.node_mut(id)?
            .write_paint(|paint| paint.backdrop = sigma);
        self.stage_repaint(id, super::RepaintReason::EFFECT_LAYER);
        let next = positive_sigma(self.node(id)?.backdrop()).is_some();
        if previous == next {
            self.paint_layer_value();
        } else {
            self.repaint_ancestors(id);
        }
        Ok(())
    }

    /// Composites the backdrop with a material inside this node's bounds.
    pub fn set_backdrop_material(
        &mut self,
        id: NodeId,
        material: Option<Arc<crate::scene::BackdropMaterial>>,
    ) -> Result<(), Error> {
        if material
            .as_ref()
            .is_some_and(|material| !material.is_valid())
        {
            return Err(Error::BadNumber);
        }
        let old = self.node(id)?.backdrop_material();
        if old == material.as_ref() {
            return Ok(());
        }
        let same_structure = old.is_some() == material.is_some();
        self.node_mut(id)?
            .write_paint(|paint| paint.backdrop_material = material);
        self.stage_repaint(id, super::RepaintReason::EFFECT_LAYER);
        if same_structure {
            self.paint_layer_value();
        } else {
            self.repaint_ancestors(id);
        }
        Ok(())
    }

    /// Filters this node and its descendants after they have been composited.
    pub fn set_color_filter(
        &mut self,
        id: NodeId,
        matrix: Option<Arc<crate::scene::ColorMatrix>>,
    ) -> Result<(), Error> {
        if matrix.as_ref().is_some_and(|matrix| {
            matrix
                .iter()
                .flatten()
                .any(|coefficient| !coefficient.is_finite())
        }) {
            return Err(Error::BadNumber);
        }
        let old = self.node(id)?.color_filter();
        if old == matrix.as_ref() {
            return Ok(());
        }
        let same_structure = old.is_some() == matrix.is_some();
        self.node_mut(id)?
            .write_paint(|paint| paint.color_filter = matrix);
        self.stage_repaint(id, super::RepaintReason::EFFECT_LAYER);
        if same_structure {
            self.paint_layer_value();
        } else {
            self.repaint_ancestors(id);
        }
        Ok(())
    }

    /// Layer blend. [`crate::scene::BlendMode::SrcOver`] records no push and no pop.
    pub fn set_blend(&mut self, id: NodeId, mode: crate::scene::BlendMode) -> Result<(), Error> {
        let previous = self.node(id)?.blend() != crate::scene::BlendMode::SrcOver;
        self.node_mut(id)?.write_paint(|paint| paint.blend = mode);
        self.stage_repaint(id, super::RepaintReason::EFFECT_LAYER);
        let next = self.node(id)?.blend() != crate::scene::BlendMode::SrcOver;
        if previous == next {
            self.paint_layer_value();
        } else {
            self.repaint_ancestors(id);
        }
        Ok(())
    }

    pub(super) fn sweep_subtree_layers(&mut self, id: NodeId) -> bool {
        self.scene.scratch.sweep_stack.clear();
        self.scene.scratch.sweep_stack.push(SweepFrame {
            id,
            expanded: false,
        });
        while let Some(frame) = self.scene.scratch.sweep_stack.pop() {
            if !frame.expanded {
                if self.scene.subtree_layers.contains_key(&frame.id) {
                    continue;
                }
                self.scene.scratch.sweep_stack.push(SweepFrame {
                    id: frame.id,
                    expanded: true,
                });
                self.scene.scratch.sweep_children.clear();
                let mut child = self.get(frame.id).and_then(|node| node.first_child());
                while let Some(current) = child {
                    self.scene.scratch.sweep_children.push(current);
                    child = self.get(current).and_then(|node| node.next());
                }
                for child in self.scene.scratch.sweep_children.iter().rev() {
                    self.scene.scratch.sweep_stack.push(SweepFrame {
                        id: *child,
                        expanded: false,
                    });
                }
                continue;
            }
            let mut any = false;
            let mut owners = false;
            let mut child = self.get(frame.id).and_then(|node| node.first_child());
            while let Some(current) = child {
                let stored = self
                    .scene
                    .subtree_layers
                    .get(&current)
                    .copied()
                    .unwrap_or_default();
                let renders = self
                    .get(current)
                    .is_some_and(|node| node.renders_layers(stored.requires_clip_layer()));
                any |= stored.effects
                    || renders
                    || self.store.platform_views.contains(&current)
                    || self.motion.scroll_bindings.contains_key(&current)
                    || self.uses_paint_slot(current)
                    || self.has_compositor_motion_layer(current);
                owners |= stored.picture_owners || self.is_picture_owner(current);
                child = self.get(current).and_then(|node| node.next());
            }
            self.scene.subtree_layers.insert(
                frame.id,
                SubtreeLayers {
                    effects: any,
                    picture_owners: owners,
                },
            );
        }
        self.renders_layer_node(id) || !self.subtree_flat(id)
    }

    pub(super) fn invalidate_subtree_layers(&mut self, id: NodeId) {
        let mut current = Some(id);
        while let Some(id) = current {
            if self.scene.subtree_layers.remove(&id).is_none() {
                break;
            }
            current = self.get(id).and_then(|node| node.parent());
        }
    }

    fn subtree_flat(&self, id: NodeId) -> bool {
        !self
            .scene
            .subtree_layers
            .get(&id)
            .is_some_and(|value| value.effects)
    }

    fn picture_fresh(&self, id: NodeId, origin: (f32, f32)) -> bool {
        !self.is_repaint_dirty(id)
            && self
                .scene
                .pictures
                .get(&id)
                .is_some_and(|picture| picture.origin == origin)
    }

    fn capture(
        &mut self,
        id: NodeId,
        parent_abs: (f32, f32),
        out: &mut FlatList<'_>,
        clip: Option<PaintClip>,
    ) {
        let space = self
            .scene
            .scratch
            .run
            .scope
            .map(|scope| scope.base)
            .unwrap_or((0.0, 0.0));
        let mut buf = std::mem::take(&mut self.scene.scratch.run.commands);
        let before = buf.len();
        let _ = self.record_node(
            id,
            &mut buf,
            RecordAt {
                parent: parent_abs,
                offset: (0.0, 0.0),
                space,
                clip: None,
                descend: false,
            },
        );
        if self.scene.scratch.run.first.is_none() && buf.len() > before {
            self.scene.scratch.run.first = Some(id);
        }
        if buf.len() > before
            && let Some(tracker) = self.debug.repaint.as_mut()
        {
            tracker.run_members.push(id);
        }
        self.mirror_tail(before, &buf, out, clip);
        self.scene.scratch.run.commands = buf;
    }

    fn mirror_tail(
        &self,
        before: usize,
        buf: &[Command],
        out: &mut FlatList<'_>,
        clip: Option<PaintClip>,
    ) {
        let (Some(scope), Some(out)) =
            (self.scene.scratch.run.scope.as_ref(), out.0.as_deref_mut())
        else {
            return;
        };
        self.replay_commands(&buf[before..], scope.mirror.0, scope.mirror.1, clip, out);
    }

    fn local_xy(&self, abs: (f32, f32)) -> (f32, f32) {
        let base = self
            .scene
            .scratch
            .run
            .scope
            .map(|scope| scope.base)
            .unwrap_or((0.0, 0.0));
        (abs.0 - base.0, abs.1 - base.1)
    }

    fn push_run_bracket(
        &mut self,
        source: Option<NodeId>,
        command: Command,
        out: &mut FlatList<'_>,
    ) {
        if self.scene.scratch.run.first.is_none()
            && let Some(source) = source
        {
            self.scene.scratch.run.first = Some(source);
        }
        if let Some(out) = out.0.as_mut() {
            let mirror = self
                .scene
                .scratch
                .run
                .scope
                .map_or((0.0, 0.0), |scope| scope.mirror);
            out.push(translate_command(&command, mirror.0, mirror.1));
        }
        self.scene.scratch.run.commands.push(command);
    }

    fn close_run(&mut self) {
        let Some(scope) = self.scene.scratch.run.scope else {
            return;
        };
        let members = self
            .debug
            .repaint
            .as_mut()
            .map(|tracker| std::mem::take(&mut tracker.run_members));
        let first = self.scene.scratch.run.first.take();
        if self.scene.scratch.run.commands.is_empty() {
            return;
        }
        let Some(first) = first else {
            debug_assert!(false, "run with commands has a first node");
            self.scene.scratch.run.commands.clear();
            return;
        };
        let mut captured = std::mem::take(&mut self.scene.scratch.run.commands);
        let index = scope.segment;
        if let Some(slot) = self.scene.scratch.run.scope.as_mut() {
            slot.segment = index + 1;
        }
        let picture_id = crate::tree::picture_id::self_picture_id(first);
        let dirty = self.is_repaint_dirty(scope.owner);
        if !dirty
            && let Some(matched) = self
                .scene
                .runs
                .get(&scope.owner)
                .and_then(|runs| runs.get(index))
            && matched.id == picture_id
            && matched.origin == scope.base
            && matched.commands().as_ref() == captured.as_slice()
        {
            self.adopt_picture(Arc::clone(matched));
            captured.clear();
            self.scene.scratch.run.commands = captured;
            if let (Some(tracker), Some(mut members)) = (self.debug.repaint.as_mut(), members) {
                members.clear();
                tracker.run_members = members;
            }
            return;
        }
        if let Some(mut members) = members {
            self.commit_repaint(
                scope.owner,
                super::PaintPath::FullPictureRebuild,
                Some(picture_id),
                captured.len(),
            );
            for node in members.drain(..) {
                self.commit_repaint(
                    node,
                    super::PaintPath::FullPictureRebuild,
                    Some(picture_id),
                    captured.len(),
                );
            }
            if let Some(tracker) = self.debug.repaint.as_mut() {
                tracker.run_members = members;
            }
        }
        self.scene.picture_writes = self.scene.picture_writes.saturating_add(captured.len());
        let commands = captured.drain(..).collect();
        self.scene.scratch.run.commands = captured;
        let picture = Arc::new(crate::scene::Picture::new(
            picture_id,
            self.scene.layer_epoch,
            scope.base,
            commands,
        ));
        self.store_run(scope.owner, index, Arc::clone(&picture));
        self.adopt_picture(picture);
    }

    fn store_run(&mut self, owner: NodeId, index: usize, picture: Arc<crate::scene::Picture>) {
        let runs = self.scene.runs.entry(owner).or_default();
        if index == 0 {
            runs.clear();
        } else {
            runs.truncate(index);
        }
        runs.push(picture);
    }

    fn leave_owner(&mut self, owner: NodeId) {
        let end = self
            .scene
            .scratch
            .run
            .scope
            .map(|scope| scope.segment)
            .unwrap_or(0);
        if end == 0 {
            self.scene.runs.remove(&owner);
        } else if let Some(runs) = self.scene.runs.get_mut(&owner) {
            runs.truncate(end);
            self.scene.scratch.finished_owners.push(owner);
        }
        self.clear_repaint(owner);
    }

    fn record_children(&mut self, id: NodeId, abs: (f32, f32)) -> Vec<Command> {
        let mut commands = std::mem::take(&mut self.scene.scratch.run.commands);
        let at = RecordAt {
            parent: abs,
            offset: (0.0, 0.0),
            space: abs,
            clip: None,
            descend: true,
        };
        let mut child = self.get(id).and_then(|node| node.first_child());
        while let Some(current) = child {
            let next = self.get(current).and_then(|node| node.next());
            self.record_node(current, &mut commands, at);
            child = next;
        }
        commands
    }

    fn remember_owner(
        &mut self,
        id: NodeId,
        commands: OwnerCommands,
        picture: usize,
        layer: usize,
    ) {
        if self.scene.layers.pictures.len() > picture {
            self.scene.retained.owners.insert(
                id,
                RecordedOwner {
                    commands,
                    picture,
                    layer: crate::scene::LayerId(crate::cast::u32_from_usize(layer)),
                },
            );
        }
    }

    fn emit_picture_owner(
        &mut self,
        id: NodeId,
        out: &mut FlatList<'_>,
        parent_abs: (f32, f32),
        ancestor_scroll: (f32, f32),
        clip: Option<PaintClip>,
    ) {
        let Some((x, y)) = self.get(id).map(|node| (node.x(), node.y())) else {
            return;
        };
        let abs = (parent_abs.0 + x, parent_abs.1 + y);
        // The parent's commands before this owner must stay below its picture.
        self.close_run();
        // Scroll clips in scene space and only translates by the scroll offset.
        // `local_xy` is relative to that scroll, so using it parks the row above
        // the clip by whatever chrome sits over the list.
        let offset_layer =
            self.push_layer(id, crate::scene::LayerKind::Offset { x: abs.0, y: abs.1 });
        let picture_index = self.scene.layers.pictures.len();
        let layer_index = self.scene.layers.layers.len();
        if !self.picture_fresh(id, (0.0, 0.0)) {
            self.fill_owner(id);
        } else if let Some(picture) = self.scene.pictures.get(&id).cloned() {
            self.adopt_picture(picture);
        }
        self.remember_owner(
            id,
            OwnerCommands::Local {
                parent_abs,
                offset_layer,
            },
            picture_index,
            layer_index,
        );
        let dx = abs.0 - ancestor_scroll.0;
        let dy = abs.1 - ancestor_scroll.1;
        self.blit(id, out, dx, dy, clip);
        self.pop_layers(1);
    }

    /// Row-local commands. The caller's `Offset` layer places the picture.
    fn fill_owner(&mut self, id: NodeId) {
        let commands = self.record_owner(id);
        // The offset layer places these commands in the scene.
        self.store_picture(id, commands, (0.0, 0.0));
    }

    fn record_owner(&mut self, id: NodeId) -> Vec<Command> {
        let Some((x, y)) = self.get(id).map(|node| (node.x(), node.y())) else {
            return Vec::new();
        };
        let mut commands = std::mem::take(&mut self.scene.scratch.run.commands);
        let visits = self.record_node(
            id,
            &mut commands,
            RecordAt {
                parent: (-x, -y),
                offset: (0.0, 0.0),
                space: (0.0, 0.0),
                clip: None,
                descend: true,
            },
        );
        self.scene.layer_record_visits = self
            .scene
            .layer_record_visits
            .saturating_add(crate::cast::u32_from_usize(visits));
        commands
    }

    fn store_picture(&mut self, id: NodeId, mut commands: Vec<Command>, origin: (f32, f32)) {
        if let Some(previous) = self.scene.pictures.get(&id)
            && previous.origin == origin
            && previous.commands().as_ref() == commands.as_slice()
        {
            self.adopt_picture(Arc::clone(previous));
            self.clear_repaint(id);
            commands.clear();
            self.scene.scratch.run.commands = commands;
            return;
        }
        self.scene.picture_writes = self.scene.picture_writes.saturating_add(commands.len());
        let picture_id = crate::tree::picture_id::child_picture_id(id);
        self.commit_picture_repaint(
            id,
            super::PaintPath::FullPictureRebuild,
            picture_id,
            commands.len(),
        );
        let picture = Arc::new(crate::scene::Picture::new(
            picture_id,
            self.scene.layer_epoch,
            origin,
            commands.drain(..).collect(),
        ));
        self.scene.scratch.run.commands = commands;
        self.scene.pictures.insert(id, Arc::clone(&picture));
        self.adopt_picture(picture);
        self.clear_repaint(id);
    }

    fn adopt_picture(&mut self, picture: Arc<crate::scene::Picture>) {
        let id = picture.id;
        self.scene.layers.pictures.push(picture);
        self.append_layer(
            LayerKey::Picture(id),
            crate::scene::LayerKind::Picture { picture: id },
        );
    }

    fn emit_platform_view(&mut self, id: NodeId, abs: (f32, f32)) {
        if self.records_platform_view(id)
            && let Some((w, h)) = self.get(id).map(|node| (node.w(), node.h()))
        {
            self.close_run();
            self.note_layer(
                id,
                crate::scene::LayerKind::PlatformView {
                    node: id.to_raw(),
                    bounds: [abs.0, abs.1, w, h],
                },
            );
        }
    }

    fn clear_repaint(&mut self, id: NodeId) {
        if let Ok(mut node) = self.node_mut(id) {
            node.paint_flags_mut().remove(PaintFlags::REPAINT_DIRTY);
        }
    }

    fn note_layer(&mut self, node: NodeId, kind: crate::scene::LayerKind) -> crate::scene::LayerId {
        self.append_layer(LayerKey::Node(node, std::mem::discriminant(&kind)), kind)
    }

    fn append_layer(
        &mut self,
        key: LayerKey,
        kind: crate::scene::LayerKind,
    ) -> crate::scene::LayerId {
        self.scene.retained.keys.push(key);
        let id = crate::scene::LayerId(crate::cast::u32_from_usize(self.scene.layers.layers.len()));
        let parent = self.scene.scratch.layer_stack.last().copied();
        self.scene.layers.layers.push(crate::scene::Layer {
            kind,
            parent,
            first_child: None,
            next: None,
        });
        self.scene.scratch.layer_tail.push(None);
        if let Some(parent) = parent {
            self.attach_layer_child(parent, id);
        } else if let Some(tail) = self.scene.scratch.layer_top {
            self.scene.layers.layers[tail.0 as usize].next = Some(id);
            self.scene.scratch.layer_top = Some(id);
        } else {
            self.scene.layers.root = id;
            self.scene.scratch.layer_top = Some(id);
        }
        id
    }

    fn attach_layer_child(&mut self, parent: crate::scene::LayerId, child: crate::scene::LayerId) {
        let slot = parent.0 as usize;
        if let Some(tail) = self.scene.scratch.layer_tail[slot] {
            self.scene.layers.layers[tail.0 as usize].next = Some(child);
        } else {
            self.scene.layers.layers[slot].first_child = Some(child);
        }
        self.scene.scratch.layer_tail[slot] = Some(child);
    }

    fn push_layer(&mut self, node: NodeId, kind: crate::scene::LayerKind) -> crate::scene::LayerId {
        let id = self.note_layer(node, kind);
        self.scene.scratch.layer_stack.push(id);
        id
    }

    fn pop_layers(&mut self, count: usize) {
        for _ in 0..count {
            self.scene.scratch.layer_stack.pop();
        }
    }
}

/// Effects that can sit on one node together.
#[derive(Clone, Copy)]
struct PaintKind {
    scroll: bool,
    clip: bool,
    opacity: bool,
    transform: bool,
    clip_path: bool,
}

fn paint_kind(node: NodeRef<'_>) -> PaintKind {
    PaintKind {
        scroll: node.is_scroll(),
        clip: node.paint_flags().contains(PaintFlags::CLIP),
        opacity: node.pushes_opacity(),
        transform: node.paints_transform(),
        clip_path: node.clip_shape().is_some(),
    }
}

pub(super) fn positive_sigma(sigma: f32) -> Option<f32> {
    if sigma.is_finite() && sigma > 0.0 {
        Some(sigma)
    } else {
        None
    }
}

pub(super) struct RectPaint {
    fill: Option<[u8; 4]>,
    borders: crate::scene::EdgeBorders,
    gradient: Option<crate::scene::Gradient>,
    shadow: Option<crate::scene::Shadow>,
    box_shadows: Arc<[crate::scene::BoxShadow]>,
}

pub(super) fn rect_paint(node: NodeRef<'_>) -> RectPaint {
    let shadow = node
        .shadow()
        .filter(|shadow| shadow.elevation.is_finite() && shadow.elevation > 0.0);
    RectPaint {
        fill: node.fill(),
        borders: node.borders(),
        gradient: node.gradient().cloned(),
        shadow,
        box_shadows: node.box_shadows(),
    }
}

pub(super) enum PreparedGradient {
    Paint(crate::scene::Gradient),
    Solid([u8; 4]),
    Drop,
}

pub(super) fn prepared_gradient(gradient: &crate::scene::Gradient) -> PreparedGradient {
    let stops = match gradient {
        crate::scene::Gradient::Linear { stops, .. }
        | crate::scene::Gradient::Radial { stops, .. }
        | crate::scene::Gradient::Sweep { stops, .. } => stops,
    };
    if stops.len() < 2
        || stops
            .iter()
            .any(|stop| !stop.offset.is_finite() || !(0.0..=1.0).contains(&stop.offset))
    {
        return PreparedGradient::Drop;
    }
    let mut stops = stops.clone();
    stops.sort_by(|left, right| {
        left.offset
            .partial_cmp(&right.offset)
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    match gradient {
        crate::scene::Gradient::Linear { start, end, .. } => {
            if !start
                .iter()
                .chain(end.iter())
                .all(|value| value.is_finite())
            {
                return PreparedGradient::Drop;
            }
            if start == end {
                return PreparedGradient::Solid(
                    stops.last().map(|stop| stop.color).unwrap_or([0, 0, 0, 0]),
                );
            }
            PreparedGradient::Paint(crate::scene::Gradient::Linear {
                start: *start,
                end: *end,
                stops,
            })
        }
        crate::scene::Gradient::Radial {
            center,
            radii,
            repeat,
            ..
        } => {
            if !center[0].is_finite()
                || !center[1].is_finite()
                || !radii[0].is_finite()
                || !radii[1].is_finite()
                || radii[0] < 0.0
                || radii[1] < 0.0
                || repeat.is_some_and(|[first, period]| {
                    !first.is_finite() || !period.is_finite() || period <= 0.0
                })
            {
                return PreparedGradient::Drop;
            }
            if radii[0] == 0.0 || radii[1] == 0.0 {
                return PreparedGradient::Solid(
                    stops.last().map(|stop| stop.color).unwrap_or([0, 0, 0, 0]),
                );
            }
            PreparedGradient::Paint(crate::scene::Gradient::Radial {
                center: *center,
                radii: *radii,
                repeat: *repeat,
                stops,
            })
        }
        crate::scene::Gradient::Sweep {
            center,
            start_angle_rad,
            end_angle_rad,
            ..
        } => {
            if !center[0].is_finite()
                || !center[1].is_finite()
                || !start_angle_rad.is_finite()
                || !end_angle_rad.is_finite()
            {
                return PreparedGradient::Drop;
            }
            if start_angle_rad == end_angle_rad {
                return PreparedGradient::Solid(
                    stops.last().map(|stop| stop.color).unwrap_or([0, 0, 0, 0]),
                );
            }
            PreparedGradient::Paint(crate::scene::Gradient::Sweep {
                center: *center,
                start_angle_rad: *start_angle_rad,
                end_angle_rad: *end_angle_rad,
                stops,
            })
        }
    }
}

fn outside(clip: Option<PaintClip>, x: f32, y: f32, w: f32, h: f32) -> bool {
    let Some(clip) = clip else {
        return false;
    };
    x + w <= clip.x || y + h <= clip.y || x >= clip.x + clip.w || y >= clip.y + clip.h
}

fn intersect(clip: Option<PaintClip>, x: f32, y: f32, w: f32, h: f32) -> Option<PaintClip> {
    let Some(clip) = clip else {
        return Some(PaintClip { x, y, w, h });
    };
    let left = clip.x.max(x);
    let top = clip.y.max(y);
    let right = (clip.x + clip.w).min(x + w);
    let bottom = (clip.y + clip.h).min(y + h);
    if right <= left || bottom <= top {
        None
    } else {
        Some(PaintClip {
            x: left,
            y: top,
            w: right - left,
            h: bottom - top,
        })
    }
}

#[cfg(test)]
mod record_bench {
    use super::*;
    use crate::text::MonoShaper;
    use std::hint::black_box;
    use std::time::{Duration, Instant};

    const WARMUP: usize = 10;
    const SAMPLES: usize = 40;
    const P95_INDEX: usize = 37;

    fn build_rows(n: usize, scrolled: bool) -> Result<(Tree, Option<NodeId>, NodeId), Error> {
        let mut tree = Tree::new(MonoShaper::default());
        let scroll = if scrolled { Some(tree.scroll()?) } else { None };
        let column = tree.column(0.0)?;
        for index in 0..n {
            let row = tree.pointer_region()?;
            let pad = tree.padding(4.0)?;
            let deco = tree.decorated([20, 20, 20, 255], 0.0)?;
            let text = tree.text(format!("Row {index}"), 16.0, [240, 240, 240, 255])?;
            tree.add_child(deco, text)?;
            tree.add_child(pad, deco)?;
            tree.add_child(row, pad)?;
            tree.add_child(column, row)?;
        }
        if let Some(scroll) = scroll {
            tree.add_child(scroll, column)?;
        }
        Ok((tree, scroll, column))
    }

    fn p95(samples: &mut [Duration]) -> Duration {
        samples.sort();
        samples[P95_INDEX]
    }

    fn sample_pass(tree: &mut Tree, previous: &DrawList) -> (Duration, Duration, Duration) {
        let started = Instant::now();
        tree.layout().unwrap();
        let layout = started.elapsed();
        let started = Instant::now();
        let list = tree.record().unwrap();
        let record = started.elapsed();
        let started = Instant::now();
        let _ = black_box(previous == &list);
        let compare = started.elapsed();
        black_box(list);
        (layout, record, compare)
    }

    fn run_samples(n: usize, viewport_h: f32) -> Result<(Duration, Duration, Duration), Error> {
        let (mut tree, _, _) = build_rows(n, false)?;
        tree.set_viewport(0.0, 0.0, 360.0, viewport_h)?;
        tree.layout()?;
        let mut previous = tree.record()?;
        let mut layouts = Vec::with_capacity(SAMPLES);
        let mut records = Vec::with_capacity(SAMPLES);
        let mut compares = Vec::with_capacity(SAMPLES);
        for index in 0..WARMUP + SAMPLES {
            let (layout, record, compare) = sample_pass(&mut tree, &previous);
            previous = tree.record()?;
            if index >= WARMUP {
                layouts.push(layout);
                records.push(record);
                compares.push(compare);
            }
        }
        Ok((p95(&mut layouts), p95(&mut records), p95(&mut compares)))
    }

    #[test]
    #[ignore]
    fn record_bench() {
        for n in [100usize, 1000, 5000] {
            let height = 1_000_000.0;
            let (layout, record, compare) = run_samples(n, height).expect("bench tree");
            println!(
                "visible n={n} layout_p95={:.3}ms record_p95={:.3}ms compare_p95={:.3}ms",
                layout.as_secs_f64() * 1000.0,
                record.as_secs_f64() * 1000.0,
                compare.as_secs_f64() * 1000.0
            );
            if n == 5000 && cfg!(all(target_os = "macos", target_arch = "aarch64")) {
                assert!(
                    record.as_secs_f64() * 1000.0 <= 2.0,
                    "record p95 {}ms",
                    record.as_secs_f64() * 1000.0
                );
                assert!(
                    compare.as_secs_f64() * 1000.0 <= 1.0,
                    "compare p95 {}ms",
                    compare.as_secs_f64() * 1000.0
                );
            }
        }

        let (mut tree, scroll, column) = build_rows(5000, true).expect("scroll tree");
        let scroll = scroll.expect("scroll");
        tree.set_viewport(0.0, 0.0, 360.0, 640.0).expect("viewport");
        tree.layout().expect("layout");
        let content = tree.rect(column).expect("content");
        tree.set_scroll_offset(scroll, 0.0, (content.h * 0.5 - 320.0).max(0.0))
            .expect("offset");
        let started = Instant::now();
        let visits = tree.record_visit_count().expect("visits");
        let record = started.elapsed();
        println!(
            "scroll 5000 visits={visits} record={:.3}ms",
            record.as_secs_f64() * 1000.0
        );
    }
}
