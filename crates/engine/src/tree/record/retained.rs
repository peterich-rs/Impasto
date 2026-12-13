//! Tracks picture and layer changes without rebuilding unchanged subtrees.

use std::sync::Arc;

use rustc_hash::{FxHashMap, FxHashSet};

use super::{NodeId, NodeRef, PaintFlags, Tree, rect_paint};

impl Tree {
    /// The last retained scene changes, relative to the preceding layer snapshot.
    pub fn take_scene_delta(&mut self) -> Option<crate::scene::SceneDelta> {
        self.scene.retained.delta.take()
    }

    pub(in crate::tree) fn invalidate_layer_delta(&mut self) {
        // queue_text_measure enqueues the text before invalidating layout. Its
        // probe can reuse the previous boxes. A dirtied boundary invalidates
        // again after draining changed_text, forcing a full record.
        if !self.scene.retained.invalid
            && self.scene.retained.text_layout == TextLayout::None
            && self.needs_layout()
            && self.layout.metrics.pending_layout_cause == super::super::layout::LayoutCause::Text
            && let [text] = self.layout.changed_text.as_slice()
            && self.list_cell_ancestor(*text).is_none()
        {
            self.scene.retained.text_layout = TextLayout::AwaitingPicture;
            return;
        }
        self.scene.retained.invalidate();
    }

    pub(in crate::tree) fn uses_paint_slot(&self, id: NodeId) -> bool {
        self.scene.retained.paint_nodes.contains(&id)
            && self.get(id).is_some_and(slot_compatible)
            && !self.motion.scroll_bindings.contains_key(&id)
    }

    pub(in crate::tree) fn forget_paint_slot(&mut self, id: NodeId) {
        self.scene.retained.paint_nodes.remove(&id);
    }

    pub(in crate::tree) fn update_rect_slot(&mut self, id: NodeId) -> bool {
        self.stage_repaint(id, super::super::RepaintReason::STYLE_PAINT);
        if self.store.platform_views.contains(&id) {
            return false;
        }
        let Some(node) = self.get(id) else {
            return false;
        };
        if !slot_compatible(node) || self.motion.scroll_bindings.contains_key(&id) {
            return false;
        }
        if let Some(patched) = self.try_patch_existing_rect_slot(id) {
            return patched;
        }
        self.try_register_rect_slot(id)
    }

    fn try_patch_existing_rect_slot(&mut self, id: NodeId) -> Option<bool> {
        let &layer = self.scene.retained.paint.get(&id)?;
        let crate::scene::LayerKind::Paint(previous) = self
            .scene
            .layers
            .layers
            .get(layer.0 as usize)
            .map(|entry| &entry.kind)?
        else {
            return None;
        };
        let prev_bounds = previous.bounds;
        let prev_radius = previous.radius;
        let prev_corners = previous.corners;
        let Ok(rect) = self.rect(id) else {
            return Some(false);
        };
        let bounds = [rect.x, rect.y, rect.w, rect.h];
        if prev_bounds != bounds {
            return Some(false);
        }
        let node = self.get(id)?;
        let slot = rect_slot(node, bounds);
        let radius_changed = prev_radius != slot.radius || prev_corners != slot.corners;
        let mut clip_patch = None;
        if radius_changed {
            if node
                .paint_props()
                .is_some_and(|paint| paint.outline_width > 0.0)
            {
                return Some(false);
            }
            if node.paint_flags().contains(PaintFlags::CLIP) {
                if self.subtree_has_platform_view(id)
                    || self.scene.retained.tracked_layers.contains(&layer)
                {
                    return Some(false);
                }
                let Some((clip, shape)) = self.clip_slot(id) else {
                    return Some(false);
                };
                if !self.can_patch_scene() || self.scene.retained.tracked_layers.contains(&clip) {
                    return Some(false);
                }
                clip_patch = Some((clip, shape));
            }
        }
        if !self.queue_layer_patch(layer, crate::scene::LayerKind::Paint(slot)) {
            return Some(false);
        }
        if let Some((clip, shape)) = clip_patch {
            self.queue_layer_value(clip, shape);
        }
        Some(true)
    }

    fn try_register_rect_slot(&mut self, id: NodeId) -> bool {
        let Some(node) = self.get(id) else {
            return false;
        };
        if node.fill().is_none() && !node.has_border() {
            return false;
        }
        if self.layout.laid_out && self.scene.retained.paint_nodes.insert(id) {
            self.repaint_ancestors(id);
            return true;
        }
        false
    }

    pub(in crate::tree) fn update_clip_radius(&mut self, id: NodeId) -> bool {
        self.stage_repaint(id, super::super::RepaintReason::CLIP_OR_RADIUS);
        if self.subtree_has_platform_view(id) {
            return false;
        }
        self.get(id).is_some_and(|node| {
            node.fill().is_none()
                && !node.has_border()
                && node.gradient().is_none()
                && node.shadow().is_none()
                && node.box_shadows().is_empty()
                && node
                    .paint_props()
                    .is_none_or(|paint| paint.outline_width <= 0.0)
        }) && self
            .clip_slot(id)
            .is_some_and(|(layer, kind)| self.queue_layer_patch(layer, kind))
    }

    pub(in crate::tree) fn arm_paint_slot_for_motion(&mut self, id: NodeId) {
        if self.layout.laid_out
            && self.get(id).is_some_and(slot_compatible)
            && self.scene.retained.paint_nodes.insert(id)
        {
            self.repaint_ancestors(id);
        }
    }

    fn clip_slot(&self, id: NodeId) -> Option<(crate::scene::LayerId, crate::scene::LayerKind)> {
        let &(layer, bounds) = self.scene.retained.clips.get(&id)?;
        let node = self.get(id)?;
        Some((
            layer,
            clip_kind(bounds, node.corner_radius(), node.corners()),
        ))
    }

    pub(in crate::tree) fn parent_perspective(
        &self,
        id: NodeId,
        parent_abs: (f32, f32),
    ) -> Option<(f32, f32, f32)> {
        let pid = self.get(id)?.parent()?;
        let parent = self.get(pid)?;
        let d = parent.transform_geom()?.child_perspective?;
        Some((
            d,
            parent_abs.0 + parent.w() * 0.5,
            parent_abs.1 + parent.h() * 0.5,
        ))
    }

    pub(in crate::tree) fn update_clip_path_slot(&mut self, id: NodeId) -> bool {
        self.stage_repaint(id, super::super::RepaintReason::CLIP_OR_RADIUS);
        if self.subtree_has_platform_view(id) {
            return false;
        }
        let Some(&(layer, [x, y, w, h])) = self.scene.retained.clip_paths.get(&id) else {
            return false;
        };
        let Some(style::effects::ClipShape::Inset(inset)) =
            self.get(id).and_then(|node| node.clip_shape())
        else {
            return false;
        };
        let (bounds, corners) = super::layers::resolve_clip_inset(inset, x, y, w, h);
        self.queue_layer_patch(layer, crate::scene::LayerKind::ClipPath { bounds, corners })
    }

    pub(in crate::tree) fn update_transform_slot(&mut self, id: NodeId) -> bool {
        self.stage_repaint(id, super::super::RepaintReason::TRANSFORM_OR_OPACITY);
        if self.subtree_has_platform_view(id) {
            return false;
        }
        let Some(&(layer, [x, y, w, h])) = self.scene.retained.transforms.get(&id) else {
            return false;
        };
        let Some(node) = self.get(id) else {
            return false;
        };
        let base = node.transform();
        let parent_abs = (x - node.x(), y - node.y());
        let parent_perspective = self.parent_perspective(id, parent_abs);
        let is_matrix_layer = matches!(
            self.scene
                .layers
                .layers
                .get(layer.0 as usize)
                .map(|l| &l.kind),
            Some(crate::scene::LayerKind::TransformMatrix { .. })
        );
        if let Some(matrix) = base.placed_matrix4(x, y, w, h, parent_perspective) {
            if !is_matrix_layer {
                return false;
            }
            self.canvas_geometry_changed();
            return self.queue_layer_patch(
                layer,
                crate::scene::LayerKind::TransformMatrix {
                    matrix,
                    backface_hidden: base.backface_hidden,
                },
            );
        }
        if is_matrix_layer {
            return false;
        }
        let geom = base.placed(x, y, w, h);
        self.canvas_geometry_changed();
        self.queue_layer_patch(
            layer,
            crate::scene::LayerKind::Transform {
                translate_x: geom.translate_x,
                translate_y: geom.translate_y,
                rotate_rad: geom.rotate_rad,
                scale_x: geom.scale_x,
                scale_y: geom.scale_y,
            },
        )
    }

    pub(in crate::tree) fn update_opacity_slot(&mut self, id: NodeId, alpha: u8) -> bool {
        self.stage_repaint(id, super::super::RepaintReason::TRANSFORM_OR_OPACITY);
        if self.subtree_has_platform_view(id) {
            return false;
        }
        let Some(&layer) = self.scene.retained.opacity.get(&id) else {
            return false;
        };
        let Some(crate::scene::LayerKind::Opacity { x, y, w, h, .. }) = self
            .scene
            .layers
            .layers
            .get(layer.0 as usize)
            .map(|layer| layer.kind.clone())
        else {
            return false;
        };
        self.queue_layer_patch(
            layer,
            crate::scene::LayerKind::Opacity { alpha, x, y, w, h },
        )
    }

    pub(in crate::tree) fn queue_picture_patch(&mut self, owner: NodeId) -> bool {
        let Some(owner_rec) = self.scene.retained.owners.get(&owner).copied() else {
            return false;
        };
        if !self.can_patch_retained_values()
            || !self.motion.scroll_bindings.is_empty()
            || (self.needs_layout()
                && self.scene.retained.text_layout != TextLayout::AwaitingPicture)
            || self.subtree_has_platform_view(owner)
            || self
                .scene
                .retained
                .tracked_layers
                .contains(&owner_rec.layer)
            || matches!(
                owner_rec.commands,
                OwnerCommands::Local { offset_layer, .. }
                    if self.scene.retained.tracked_layers.contains(&offset_layer)
            )
        {
            return false;
        }
        if self.scene.retained.text_layout == TextLayout::AwaitingPicture {
            self.scene.retained.text_layout = TextLayout::PictureQueued;
        }
        self.scene.retained.picture_patches.insert(owner);
        self.scene.bump_layer_epoch();
        self.scene.needs_paint = true;
        true
    }

    pub(in crate::tree) fn queue_list_cell_picture_patch(&mut self, cell: NodeId) -> bool {
        self.is_picture_owner(cell) && self.subtree_flat(cell) && self.queue_picture_patch(cell)
    }

    pub(in crate::tree) fn queue_list_cell_origin_patch(
        &mut self,
        cell: NodeId,
        x: f32,
        y: f32,
    ) -> bool {
        if !self.can_patch_scene() || self.subtree_has_platform_view(cell) {
            return false;
        }
        let Some(OwnerCommands::Local {
            parent_abs,
            offset_layer,
        }) = self
            .scene
            .retained
            .owners
            .get(&cell)
            .map(|owner| owner.commands)
        else {
            return false;
        };
        if self.scene.retained.tracked_layers.contains(&offset_layer) {
            return false;
        }
        self.queue_layer_value(
            offset_layer,
            crate::scene::LayerKind::Offset {
                x: parent_abs.0 + x,
                y: parent_abs.1 + y,
            },
        );
        true
    }

    pub(in crate::tree) fn queue_scroll_patch(&mut self, id: NodeId) -> bool {
        if !self.can_patch_retained_geometry()
            || self.scene.pictures.contains_key(&id)
            || self.has_scroll_bindings_for(id)
            || self.subtree_has_platform_view(id)
        {
            return false;
        }
        let Some(&layer) = self.scene.retained.scrolls.get(&id) else {
            return false;
        };
        if self.scene.retained.tracked_layers.contains(&layer) {
            return false;
        }
        let Some(node) = self.get(id) else {
            return false;
        };
        let (x, y) = node.scroll_paint();
        self.queue_layer_value(layer, crate::scene::LayerKind::Offset { x: -x, y: -y });
        true
    }

    fn has_scroll_bindings_for(&self, id: NodeId) -> bool {
        self.motion.scroll_bindings.contains_key(&id)
            || self
                .motion
                .scroll_bindings
                .values()
                .any(|rules| rules.values().any(|rule| rule.source.on_node(id)))
    }

    pub(in crate::tree) fn subtree_has_platform_view(&self, id: NodeId) -> bool {
        !self.store.platform_views.is_empty()
            && self
                .store
                .platform_views
                .iter()
                .any(|&pv| pv == id || self.contains(id, pv))
    }

    fn can_patch_scene(&self) -> bool {
        self.can_patch_retained_geometry() && self.motion.scroll_bindings.is_empty()
    }

    fn can_patch_retained_geometry(&self) -> bool {
        !self.needs_layout()
            && self.scene.retained.text_layout != TextLayout::AwaitingPicture
            && self.can_patch_retained_values()
    }

    fn can_patch_retained_values(&self) -> bool {
        !self.scene.retained.invalid
            && !self.motion.motions.tracks_stale()
            && !self.motion.graph_engine.programs_stale
    }

    fn queue_layer_patch(
        &mut self,
        layer: crate::scene::LayerId,
        value: crate::scene::LayerKind,
    ) -> bool {
        if !self.can_patch_scene() || self.scene.retained.tracked_layers.contains(&layer) {
            return false;
        }
        self.queue_layer_value(layer, value);
        true
    }

    fn queue_layer_value(&mut self, layer: crate::scene::LayerId, value: crate::scene::LayerKind) {
        self.scene.retained.pending.insert(layer, value);
        self.scene.bump_layer_epoch();
        self.scene.needs_paint = true;
    }

    pub(super) fn apply_layer_patches(&mut self) -> bool {
        if !self.can_patch_retained_geometry()
            || (self.scene.retained.pending.is_empty()
                && self.scene.retained.picture_patches.is_empty())
        {
            return false;
        }
        self.scene.picture_writes = 0;
        self.scene.layer_record_visits = 0;
        self.scene.retained.text_layout = TextLayout::None;
        let mut updated = Vec::new();
        let mut changed_layers = Vec::with_capacity(
            self.scene.retained.pending.len() + self.scene.retained.picture_patches.len(),
        );
        let mut owners = std::mem::take(&mut self.scene.retained.picture_patches);
        let mut replacements = Vec::new();
        for &node in &owners {
            let owner = self.scene.retained.owners[&node];
            let mut commands = match owner.commands {
                OwnerCommands::Local { .. } => self.record_owner(node),
                OwnerCommands::Run { origin, segment } => {
                    self.scene.scratch.run.scope = Some(super::RunScope {
                        owner: node,
                        base: origin,
                        mirror: origin,
                        segment,
                    });
                    self.emit_children(node, &mut super::FlatList(None), origin, (0.0, 0.0), None);
                    self.scene.scratch.run.scope = None;
                    if let Some(tracker) = self.debug.repaint.as_mut() {
                        tracker.run_members.clear();
                    }
                    let first = self
                        .scene
                        .scratch
                        .run
                        .first
                        .take()
                        .map(crate::tree::picture_id::self_picture_id);
                    if first != Some(self.scene.layers.pictures[owner.picture].id) {
                        self.scene.scratch.run.commands.clear();
                        self.scene.retained.picture_patches = owners;
                        return false;
                    }
                    std::mem::take(&mut self.scene.scratch.run.commands)
                }
            };
            let prior = &self.scene.layers.pictures[owner.picture];
            if prior.commands().as_ref() != commands.as_slice() {
                let picture = Arc::new(crate::scene::Picture::new(
                    prior.id,
                    self.scene.layer_epoch,
                    prior.origin,
                    commands.drain(..).collect(),
                ));
                replacements.push((node, owner, picture));
            }
            commands.clear();
            self.scene.scratch.run.commands = commands;
        }
        for node in owners.drain() {
            self.clear_repaint(node);
        }
        self.scene.retained.picture_patches = owners;
        for (node, owner, picture) in replacements {
            self.scene.picture_writes = self
                .scene
                .picture_writes
                .saturating_add(picture.commands().len());
            updated.push(crate::scene::PictureUpdate {
                index: owner.picture,
                id: picture.id,
            });
            self.commit_picture_repaint(
                node,
                super::super::PaintPath::PicturePatch,
                picture.id,
                picture.commands().len(),
            );
            self.scene.layers.pictures[owner.picture] = Arc::clone(&picture);
            match owner.commands {
                OwnerCommands::Local { .. } => {
                    self.scene.pictures.insert(node, picture);
                }
                OwnerCommands::Run { segment, .. } => {
                    self.scene.runs.entry(node).or_default()[segment] = picture;
                }
            }
            changed_layers.push(owner.layer);
        }
        let mut pending = std::mem::take(&mut self.scene.retained.pending);
        for (id, kind) in pending.drain() {
            let layer = &mut self.scene.layers.layers[id.0 as usize];
            if layer.kind != kind {
                layer.kind = kind;
                changed_layers.push(id);
                if let Some(LayerKey::Node(node, _)) = self.scene.retained.keys.get(id.0 as usize) {
                    self.commit_repaint(*node, super::super::PaintPath::FastLayerPatch, None, 0);
                }
            }
        }
        self.scene.retained.pending = pending;
        changed_layers.sort_unstable_by_key(|layer| layer.0);
        changed_layers.dedup();
        let changed: Arc<[_]> = changed_layers.into();
        self.scene.retained.delta = Some(crate::scene::SceneDelta {
            base_epoch: self.scene.layers.epoch,
            removed_or_changed: Arc::clone(&changed),
            inserted_or_changed: changed,
            changes: if updated.is_empty() {
                crate::scene::SceneChanges::LayerValues
            } else {
                updated.sort_unstable_by_key(|update| update.index);
                crate::scene::SceneChanges::Pictures(updated.into())
            },
        });
        self.scene.layers.epoch = self.scene.layer_epoch;
        true
    }
}

#[derive(Default)]
pub(in crate::tree) struct RetainedLayers {
    pub(super) invalid: bool,
    paint_nodes: FxHashSet<NodeId>,
    pub(super) paint: FxHashMap<NodeId, crate::scene::LayerId>,
    pub(super) transforms: FxHashMap<NodeId, (crate::scene::LayerId, [f32; 4])>,
    pub(super) opacity: FxHashMap<NodeId, crate::scene::LayerId>,
    pub(super) clips: FxHashMap<NodeId, (crate::scene::LayerId, [f32; 4])>,
    pub(super) clip_paths: FxHashMap<NodeId, (crate::scene::LayerId, [f32; 4])>,
    pub(super) scrolls: FxHashMap<NodeId, crate::scene::LayerId>,
    pub(in crate::tree) tracked_layers: FxHashSet<crate::scene::LayerId>,
    pending: FxHashMap<crate::scene::LayerId, crate::scene::LayerKind>,
    pub(super) delta: Option<crate::scene::SceneDelta>,
    pub(super) keys: Vec<LayerKey>,
    pub(super) spare: RecordedScene,
    pub(super) owners: FxHashMap<NodeId, RecordedOwner>,
    picture_patches: FxHashSet<NodeId>,
    text_layout: TextLayout,
}

#[derive(Default, PartialEq, Eq)]
enum TextLayout {
    #[default]
    None,
    AwaitingPicture,
    PictureQueued,
}

#[derive(Clone, Copy)]
pub(super) struct RecordedOwner {
    pub(super) commands: OwnerCommands,
    pub(super) picture: usize,
    pub(super) layer: crate::scene::LayerId,
}

#[derive(Clone, Copy)]
pub(super) enum OwnerCommands {
    Local {
        parent_abs: (f32, f32),
        offset_layer: crate::scene::LayerId,
    },
    Run {
        origin: (f32, f32),
        segment: usize,
    },
}

impl RetainedLayers {
    fn invalidate(&mut self) {
        self.invalid = true;
        self.text_layout = TextLayout::None;
        self.pending.clear();
        self.picture_patches.clear();
    }

    pub(super) fn begin(&mut self) {
        self.invalidate();
        self.paint.clear();
        self.transforms.clear();
        self.opacity.clear();
        self.clips.clear();
        self.clip_paths.clear();
        self.scrolls.clear();
        self.tracked_layers.clear();
        self.owners.clear();
        self.delta = None;
    }
}

/// Dense layer addresses may shift when siblings are mounted or moved.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub(super) enum LayerKey {
    Node(NodeId, std::mem::Discriminant<crate::scene::LayerKind>),
    Picture(crate::scene::PictureId),
}

#[derive(Default)]
pub(super) struct RecordedScene {
    pub(super) layers: Vec<crate::scene::Layer>,
    pub(super) pictures: Vec<Arc<crate::scene::Picture>>,
    pub(super) keys: Vec<LayerKey>,
}

impl RecordedScene {
    pub(super) fn changes(
        &mut self,
        next: &crate::scene::LayerTree,
        keys: &[LayerKey],
    ) -> Option<crate::scene::SceneDelta> {
        use crate::scene::{Layer, LayerId};

        if self.layers.is_empty() {
            return None;
        }
        let mut previous = FxHashMap::with_capacity_and_hasher(self.keys.len(), Default::default());
        for (index, &key) in self.keys.iter().enumerate() {
            if previous.insert(key, index).is_some() {
                return None;
            }
        }
        let previous_pictures: FxHashMap<_, _> = self
            .pictures
            .drain(..)
            .map(|picture| (picture.id, picture))
            .collect();
        let changed_pictures: FxHashSet<_> = next
            .pictures
            .iter()
            .filter(|picture| {
                previous_pictures
                    .get(&picture.id)
                    .is_none_or(|prior| !Arc::ptr_eq(prior, picture))
            })
            .map(|picture| picture.id)
            .collect();
        let layer_id = |index| LayerId(crate::cast::u32_from_usize(index));
        let links = |layer: &Layer, keys: &[LayerKey]| {
            [layer.parent, layer.first_child, layer.next].map(|id| id.map(|id| keys[id.0 as usize]))
        };
        // If two runs swap places, the interior of each run may keep its
        // original links even though their overlapping pixels change order.
        let matched: Vec<_> = keys.iter().map(|key| previous.get(key).copied()).collect();
        let mut reordered = vec![false; keys.len()];
        let mut highest = 0;
        for (index, prior) in matched.iter().copied().enumerate() {
            if let Some(prior) = prior {
                reordered[index] = prior < highest;
                highest = highest.max(prior);
            }
        }
        let mut lowest = usize::MAX;
        for (index, prior) in matched.into_iter().enumerate().rev() {
            if let Some(prior) = prior {
                reordered[index] |= prior > lowest;
                lowest = lowest.min(prior);
            }
        }
        let mut before = Vec::new();
        let mut after = Vec::new();
        for (index, &key) in keys.iter().enumerate() {
            let Some(prior) = previous.remove(&key) else {
                after.push(layer_id(index));
                continue;
            };
            let old = &self.layers[prior];
            let new = &next.layers[index];
            if old.kind != new.kind
                || reordered[index]
                || links(old, &self.keys) != links(new, keys)
                || matches!(key, LayerKey::Picture(picture) if changed_pictures.contains(&picture))
            {
                before.push(layer_id(prior));
                after.push(layer_id(index));
            }
        }
        before.extend(previous.into_values().map(layer_id));
        before.sort_unstable_by_key(|id| id.0);
        Some(crate::scene::SceneDelta {
            base_epoch: next.epoch,
            removed_or_changed: before.into(),
            inserted_or_changed: after.into(),
            changes: crate::scene::SceneChanges::Topology,
        })
    }
}

pub(super) fn clip_kind(
    bounds: [f32; 4],
    radius: f32,
    corners: Option<crate::scene::CornerShape>,
) -> crate::scene::LayerKind {
    if let Some(corners) = corners {
        crate::scene::LayerKind::CornerClip { bounds, corners }
    } else {
        let [x, y, w, h] = bounds;
        crate::scene::LayerKind::Clip {
            x,
            y,
            w,
            h,
            corner_radius: radius,
        }
    }
}

fn slot_compatible(node: NodeRef<'_>) -> bool {
    let borders = node.borders();
    node.gradient().is_none()
        && node.shadow().is_none()
        && node.box_shadows().is_empty()
        && (borders.is_empty() || borders.uniform().is_some())
}

pub(super) fn rect_slot(node: NodeRef<'_>, bounds: [f32; 4]) -> crate::scene::PaintSlot {
    let paint = rect_paint(node);
    let (stroke_width, stroke_color) = paint.borders.uniform().unwrap_or((0.0, [0; 4]));
    crate::scene::PaintSlot {
        bounds,
        radius: node.corner_radius(),
        corners: node.corners(),
        color: paint.fill.unwrap_or([0; 4]),
        stroke_width,
        stroke_color,
        stroke_style: paint.borders.style,
    }
}

#[cfg(test)]
mod retained_tests {
    use crate::motion::ScrollAxis;
    use crate::scene::{LayerTree, SceneChanges, ScrollCurve, ScrollSource, ScrollTargetProp};
    use crate::text::MonoShaper;
    use crate::tree::Tree;

    impl Tree {
        pub(in crate::tree) fn assert_full_scene_matches(&mut self) -> Result<(), crate::Error> {
            let mut patched = self.layer_tree();
            self.invalidate_layer_delta();
            self.scene.pictures.clear();
            self.record_layers()?;
            let mut fresh = self.layer_tree();
            let ignore_epochs = |tree: &mut LayerTree| {
                tree.epoch = 0;
                for picture in &mut tree.pictures {
                    std::sync::Arc::make_mut(picture).generation = 0;
                }
            };
            ignore_epochs(&mut fresh);
            ignore_epochs(&mut patched);
            assert_eq!(patched, fresh);
            Ok(())
        }
    }

    #[test]
    fn scroll_offset_only_moves_layers_and_refreshes_hidden_image_demand()
    -> Result<(), crate::Error> {
        let mut tree = Tree::new(MonoShaper::new());
        let viewport = tree.scroll_with(ScrollAxis::Vertical)?;
        tree.set_viewport(0.0, 0.0, 80.0, 40.0)?;
        tree.set_size(viewport, 80.0, 40.0)?;
        let content = tree.column(0.0)?;
        let layer = tree.opacity(128)?;
        let spacer = tree.sized(80.0, 100.0)?;
        let image = tree.image("hidden.png", 12.0, 12.0)?;
        tree.set_class_str(image, "opacity-0")?;
        tree.add_child(viewport, content)?;
        tree.add_child(content, layer)?;
        tree.add_child(layer, spacer)?;
        tree.add_child(content, image)?;
        tree.layout()?;
        tree.record_layers()?;
        let before = tree.layer_tree();
        assert!(before.hidden_image_demands.is_empty());

        tree.set_scroll_offset(viewport, 0.0, 80.0)?;
        tree.record_layers()?;
        let delta = tree.take_scene_delta().expect("scroll layer delta");
        assert_eq!(delta.changes, SceneChanges::LayerValues);
        assert_eq!(delta.inserted_or_changed.len(), 1);
        assert_eq!(delta.base_epoch, before.epoch);
        assert_eq!(tree.layer_record_visits(), 0);
        assert_eq!(
            tree.layer_tree().hidden_image_demands[0].source.as_ref(),
            "hidden.png"
        );
        tree.assert_full_scene_matches()
    }

    #[test]
    fn scroll_with_cached_content_or_a_scroll_binding_rebuilds_scene() -> Result<(), crate::Error> {
        let mut tree = Tree::new(MonoShaper::new());
        let viewport = tree.scroll_with(ScrollAxis::Vertical)?;
        tree.set_viewport(0.0, 0.0, 80.0, 40.0)?;
        tree.set_size(viewport, 80.0, 40.0)?;
        let content = tree.sized(80.0, 100.0)?;
        tree.set_class_str(content, "bg-blue-500")?;
        tree.add_child(viewport, content)?;
        tree.layout()?;
        tree.record_layers()?;
        tree.set_scroll_offset(viewport, 0.0, 10.0)?;
        tree.record_layers()?;
        assert!(tree.layer_record_visits() > 0);
        tree.assert_full_scene_matches()?;

        tree.add_scroll_binding(
            viewport,
            ScrollSource::Y,
            content,
            ScrollTargetProp::TranslateY,
            ScrollCurve::Linear {
                factor: -0.5,
                offset: 0.0,
                maximum: None,
            },
        )?;
        tree.record_layers()?;
        let before = tree.layer_tree();
        tree.set_scroll_offset(viewport, 0.0, 20.0)?;
        tree.record_layers()?;
        assert!(tree.layer_record_visits() > 0);
        let after = tree.layer_tree();
        assert!(
            before
                .layers
                .iter()
                .zip(&after.layers)
                .any(|(before, after)| {
                    matches!(after.kind, crate::scene::LayerKind::Transform { .. })
                        && before.kind != after.kind
                })
        );
        tree.assert_full_scene_matches()
    }

    #[test]
    fn changed_picture_owner_records_only_its_own_commands() -> Result<(), crate::Error> {
        let mut tree = Tree::new(MonoShaper::new());
        let root = tree.stack()?;
        let first = tree.text("first", 16.0, [0, 0, 0, 255])?;
        let second = tree.text("second", 16.0, [0, 0, 0, 255])?;
        for row in [first, second] {
            tree.add_child(root, row)?;
            tree.set_picture_owner(row, true)?;
        }
        tree.layout()?;
        tree.record_layers()?;
        tree.clear_paint();
        let before = tree.layer_tree();
        tree.set_color(second, [0, 0, 255, 255])?;
        tree.record_layers()?;
        let delta = tree.take_scene_delta().expect("picture delta");
        let SceneChanges::Pictures(updates) = delta.changes else {
            panic!("expected a picture replacement");
        };
        assert_eq!(updates.len(), 1);
        assert_eq!(delta.base_epoch, before.epoch);
        assert_eq!(tree.layer_record_visits(), 1);
        let after = tree.layer_tree();
        assert!(std::sync::Arc::ptr_eq(
            &before.pictures[0],
            &after.pictures[0]
        ));
        assert!(!std::sync::Arc::ptr_eq(
            &before.pictures[1],
            &after.pictures[1]
        ));

        let third = tree.text("third", 16.0, [0, 0, 0, 255])?;
        tree.add_child(root, third)?;
        tree.layout()?;
        tree.record_layers()?;
        let delta = tree.take_scene_delta().expect("topology delta");
        assert_eq!(delta.changes, SceneChanges::Topology);
        Ok(())
    }

    #[test]
    fn same_size_text_replaces_only_its_standalone_picture() -> Result<(), crate::Error> {
        let mut tree = Tree::new(MonoShaper::new());
        tree.set_viewport(0.0, 0.0, 200.0, 80.0)?;
        let root = tree.column(0.0)?;
        let card = tree.decorated([10, 20, 30, 255], 4.0)?;
        let title = tree.text("One", 14.0, [255; 4])?;
        tree.add_child(card, title)?;
        tree.add_child(root, card)?;
        for _ in 0..20 {
            let sibling = tree.text("Sibling", 14.0, [255; 4])?;
            tree.add_child(root, sibling)?;
        }
        tree.layout()?;
        tree.record_layers()?;
        tree.set_color(card, [30, 20, 10, 255])?;
        tree.record_layers()?;
        let before = tree.layer_tree();
        let title_bounds = tree.rect(title)?;

        tree.set_text(title, "Two")?;
        tree.layout()?;
        tree.record_layers()?;
        let Some(delta) = tree.take_scene_delta() else {
            panic!("same-size text produced no scene change");
        };
        let SceneChanges::Pictures(pictures) = delta.changes else {
            panic!("same-size text must replace its picture");
        };
        assert_eq!(pictures.len(), 1);
        assert_eq!(delta.base_epoch, before.epoch);
        assert_eq!(tree.layer_record_visits(), 1);
        assert_eq!(tree.rect(title)?, title_bounds);
        tree.assert_full_scene_matches()?;

        tree.set_text(title, "Six")?;
        let inserted = tree.sized(24.0, 24.0)?;
        tree.add_child(root, inserted)?;
        tree.layout()?;
        tree.record_layers()?;
        assert!(tree.layer_record_visits() > 1);
        tree.assert_full_scene_matches()?;

        tree.set_text(title, "Text that wraps onto the next line")?;
        tree.layout()?;
        tree.record_layers()?;
        assert_ne!(tree.rect(title)?, title_bounds);
        assert!(tree.layer_record_visits() > 1);
        tree.assert_full_scene_matches()
    }

    #[test]
    fn unrelated_node_fast_patches_while_compositor_track_active() -> Result<(), crate::Error> {
        use crate::motion::{AnimProp, Easing, Tween};

        let mut tree = Tree::new(MonoShaper::new());
        let root = tree.column(8.0)?;
        let animated = tree.sized(60.0, 40.0)?;
        tree.set_class_str(animated, "opacity-50")?;
        let sibling = tree.sized(60.0, 40.0)?;
        tree.set_class_str(sibling, "bg-red-500")?;
        tree.add_child(root, animated)?;
        tree.add_child(root, sibling)?;
        tree.layout()?;
        tree.animate(
            animated,
            AnimProp::Opacity,
            Box::new(Tween {
                from: 0.5,
                to: 1.0,
                duration_ms: 300.0,
                easing: Easing::Linear,
            }),
        );
        tree.record_layers()?;
        tree.set_color(sibling, [10, 20, 30, 255])?;
        tree.record_layers()?;
        let before = tree.layer_tree();
        assert!(!before.tracks.is_empty());

        tree.set_color(sibling, [0, 0, 255, 255])?;
        tree.record_layers()?;
        let delta = tree.take_scene_delta().expect("sibling fast patch delta");
        assert_eq!(delta.changes, SceneChanges::LayerValues);
        assert_eq!(tree.layer_record_visits(), 0);
        assert_eq!(delta.base_epoch, before.epoch);
        tree.assert_full_scene_matches()
    }

    #[test]
    fn tracked_layer_and_binding_target_fall_back_to_full_record() -> Result<(), crate::Error> {
        use crate::motion::{AnimProp, Easing, Tween};
        use crate::tree::compositor_motion::{ListCompositorLink, ListCompositorWindow};

        let mut tree = Tree::new(MonoShaper::new());
        let root = tree.column(8.0)?;
        let animated = tree.sized(60.0, 40.0)?;
        tree.set_class_str(animated, "opacity-50")?;
        let scroll = tree.scroll_with(ScrollAxis::Vertical)?;
        tree.set_size(scroll, 80.0, 40.0)?;
        let content = tree.sized(80.0, 200.0)?;
        let thumb = tree.sized(6.0, 20.0)?;
        tree.add_child(root, animated)?;
        tree.add_child(root, scroll)?;
        tree.add_child(scroll, content)?;
        tree.add_child(root, thumb)?;
        tree.layout()?;
        tree.set_scroll_offset(scroll, 0.0, 10.0)?;
        tree.set_transform(thumb, 1.0, 0.0, 0.0, 1.0)?;

        tree.motion.list_compositor_windows.insert(
            scroll,
            Some(ListCompositorWindow {
                bounds: [0.0, 160.0],
                viewability_bounds: None,
                prefetch_edges: [None; 2],
                horizontal_thumb: None,
                vertical_thumb: Some(ListCompositorLink {
                    node: thumb,
                    factor: 0.25,
                    offset: 0.0,
                    maximum: Some(20.0),
                }),
                sticky: None,
            }),
        );
        tree.animate(
            animated,
            AnimProp::Opacity,
            Box::new(Tween {
                from: 0.5,
                to: 1.0,
                duration_ms: 300.0,
                easing: Easing::Linear,
            }),
        );
        tree.animate(
            scroll,
            AnimProp::ScrollY,
            Box::new(Tween {
                from: 10.0,
                to: 120.0,
                duration_ms: 400.0,
                easing: Easing::Linear,
            }),
        );
        tree.record_layers()?;
        let scene = tree.layer_tree();
        assert_eq!(scene.tracks.len(), 2);
        let binding_layer = scene
            .tracks
            .iter()
            .find_map(|track| track.scroll_bindings.first().map(|b| b.layer))
            .expect("list compositor thumb binding");
        assert!(tree.scene.retained.tracked_layers.contains(&binding_layer));

        // Mutating the node whose own layer is tracked must fall back to full rebuild.
        tree.set_alpha(animated, 190)?;
        tree.record_layers()?;
        assert!(tree.layer_record_visits() > 0);
        tree.assert_full_scene_matches()?;

        // Mutating the scroll_bindings target node must also fall back to full rebuild.
        tree.set_transform(thumb, 12.0, 0.0, 0.0, 1.0)?;
        tree.record_layers()?;
        assert!(tree.layer_record_visits() > 0);
        tree.assert_full_scene_matches()
    }

    #[test]
    fn platform_view_allows_unrelated_fast_patch_but_blocks_ancestor_clip_or_transform()
    -> Result<(), crate::Error> {
        let mut tree = Tree::new(MonoShaper::new());
        let root = tree.column(8.0)?;
        let container = tree.decorated([20, 40, 60, 255], 4.0)?;
        tree.set_class_str(container, "overflow-hidden")?;
        tree.set_size(container, 80.0, 40.0)?;
        let view = tree.sized(60.0, 20.0)?;
        let sibling = tree.sized(80.0, 40.0)?;
        tree.set_class_str(sibling, "bg-red-500")?;
        tree.add_child(root, container)?;
        tree.add_child(container, view)?;
        tree.add_child(root, sibling)?;
        tree.set_platform_view(view, "native")?;
        tree.layout()?;
        tree.record_layers()?;
        tree.set_color(sibling, [10, 20, 30, 255])?;
        tree.record_layers()?;

        // Unrelated sibling uses fast patch despite the PlatformView elsewhere in the tree.
        tree.set_color(sibling, [0, 255, 0, 255])?;
        tree.record_layers()?;
        let delta = tree.take_scene_delta().expect("sibling fast patch delta");
        assert_eq!(delta.changes, SceneChanges::LayerValues);
        assert_eq!(tree.layer_record_visits(), 0);
        tree.assert_full_scene_matches()?;

        // Ancestor clip-radius change containing the PlatformView must fall back to full rebuild.
        tree.set_radius(container, 12.0)?;
        tree.record_layers()?;
        assert!(tree.layer_record_visits() > 0);
        tree.assert_full_scene_matches()?;

        // Ancestor transform change containing the PlatformView must fall back to full rebuild.
        tree.set_transform(container, 10.0, 0.0, 0.0, 1.0)?;
        tree.record_layers()?;
        assert!(tree.layer_record_visits() > 0);
        tree.set_transform(container, 20.0, 0.0, 0.0, 1.0)?;
        tree.record_layers()?;
        assert!(tree.layer_record_visits() > 0);
        tree.assert_full_scene_matches()
    }

    #[test]
    fn removing_motion_mid_frame_invalidates_pending_patch_and_rebuilds_tracks()
    -> Result<(), crate::Error> {
        use crate::motion::{AnimProp, Easing, Tween};

        let mut tree = Tree::new(MonoShaper::new());
        let root = tree.column(8.0)?;
        let scroll = tree.scroll_with(ScrollAxis::Vertical)?;
        tree.set_size(scroll, 80.0, 40.0)?;
        let content = tree.sized(80.0, 200.0)?;
        let sibling = tree.sized(80.0, 40.0)?;
        tree.set_class_str(sibling, "bg-blue-500")?;
        tree.add_child(root, scroll)?;
        tree.add_child(scroll, content)?;
        tree.add_child(root, sibling)?;
        tree.layout()?;
        tree.record_layers()?;
        tree.set_color(sibling, [10, 20, 30, 255])?;
        tree.record_layers()?;
        tree.animate(
            scroll,
            AnimProp::ScrollY,
            Box::new(Tween {
                from: 0.0,
                to: 100.0,
                duration_ms: 400.0,
                easing: Easing::Linear,
            }),
        );
        tree.record_layers()?;
        assert!(!tree.layer_tree().tracks.is_empty());

        // Queue a valid fast patch for sibling, then remove the scroll motion before recording.
        tree.set_color(sibling, [255, 0, 0, 255])?;
        assert!(!tree.scene.retained.pending.is_empty());
        tree.clear_fling();
        tree.record_layers()?;
        assert!(tree.layer_record_visits() > 0);
        assert!(tree.layer_tree().tracks.is_empty());
        tree.assert_full_scene_matches()
    }

    #[test]
    fn scroll_picture_cache_localized_around_platform_views() -> Result<(), crate::Error> {
        let mut tree = Tree::new(MonoShaper::new());
        tree.set_viewport(0.0, 0.0, 200.0, 100.0)?;
        let root = tree.column(0.0)?;

        let cached_scroll = tree.scroll_with(ScrollAxis::Vertical)?;
        tree.set_size(cached_scroll, 80.0, 40.0)?;
        let cached_content = tree.sized(80.0, 120.0)?;
        tree.set_class_str(cached_content, "bg-blue-500")?;
        tree.add_child(cached_scroll, cached_content)?;

        let pv_scroll = tree.scroll_with(ScrollAxis::Vertical)?;
        tree.set_size(pv_scroll, 80.0, 40.0)?;
        let pv_content = tree.column(0.0)?;
        let pv = tree.sized(80.0, 40.0)?;
        let pv_child = tree.sized(80.0, 80.0)?;
        tree.set_class_str(pv_child, "bg-red-500")?;
        tree.add_child(pv_content, pv)?;
        tree.add_child(pv_content, pv_child)?;
        tree.add_child(pv_scroll, pv_content)?;
        tree.set_platform_view(pv, "native")?;

        tree.add_child(root, cached_scroll)?;
        tree.add_child(root, pv_scroll)?;
        tree.layout()?;
        tree.record_layers()?;
        assert!(tree.scene.pictures.contains_key(&cached_scroll));
        assert!(!tree.scene.pictures.contains_key(&pv_scroll));

        // Seed a stale picture entry to prove `fresh` alone does not bypass the platform-view check.
        if let Some(picture) = tree.scene.pictures.get(&cached_scroll).cloned() {
            tree.scene.pictures.insert(pv_scroll, picture);
        }
        tree.set_scroll_offset(cached_scroll, 0.0, 12.0)?;
        tree.record_layers()?;
        assert!(tree.scene.pictures.contains_key(&cached_scroll));
        assert!(!tree.scene.pictures.contains_key(&pv_scroll));
        tree.assert_full_scene_matches()
    }
}
