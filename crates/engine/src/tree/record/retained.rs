//! Tracks picture and layer changes without rebuilding unchanged subtrees.

use std::sync::Arc;

use rustc_hash::{FxHashMap, FxHashSet};

use super::{NodeId, NodeRef, PaintFlags, Tree, rect_paint};

/// The last retained scene changes, relative to the preceding layer snapshot.
pub(super) fn take_scene_delta(tree: &mut Tree) -> Option<crate::scene::SceneDelta> {
    tree.scene.retained.delta.take()
}

pub(in crate::tree) fn begin_text_layout_delta(tree: &mut Tree) {
    if !tree.scene.retained.invalid
        && matches!(
            tree.scene.retained.text_layout,
            TextLayout::None | TextLayout::BatchQueued
        )
    {
        tree.scene.retained.text_layout = TextLayout::AwaitingPicture;
    } else {
        invalidate_layer_delta(tree);
    }
}

pub(in crate::tree) fn invalidate_layer_delta(tree: &mut Tree) {
    tree.scene.retained.invalidate();
}

pub(in crate::tree) fn uses_retained_rect(tree: &Tree, id: NodeId) -> bool {
    tree.scene.retained.paint_nodes.contains(&id)
        && tree.get(id).is_some_and(slot_compatible)
        && !tree.motion.scroll_bindings.contains_key(&id)
}

pub(in crate::tree) fn forget_retained_rect(tree: &mut Tree, id: NodeId) {
    tree.scene.retained.paint_nodes.remove(&id);
}

pub(in crate::tree) fn update_retained_rect(tree: &mut Tree, id: NodeId) -> bool {
    crate::tree::repaint::stage_repaint(tree, id, super::super::RepaintReason::STYLE_PAINT);
    if tree.store.platform_views.contains(&id) {
        return false;
    }
    let Some(node) = tree.get(id) else {
        return false;
    };
    if !slot_compatible(node) || tree.motion.scroll_bindings.contains_key(&id) {
        return false;
    }
    if let Some(patched) = try_patch_existing_retained_rect(tree, id) {
        return patched;
    }
    try_register_retained_rect(tree, id)
}

pub(super) fn try_patch_existing_retained_rect(tree: &mut Tree, id: NodeId) -> Option<bool> {
    let &layer = tree.scene.retained.paint.get(&id)?;
    let crate::scene::LayerKind::Paint(previous) = tree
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
    let Ok(rect) = tree.rect(id) else {
        return Some(false);
    };
    let bounds = [rect.x, rect.y, rect.w, rect.h];
    if prev_bounds != bounds {
        return Some(false);
    }
    let node = tree.get(id)?;
    let slot = retained_rect(node, bounds);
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
            if subtree_has_platform_view(tree, id)
                || tree.scene.retained.tracked_layers.contains(&layer)
            {
                return Some(false);
            }
            let Some((clip, shape)) = clip_slot(tree, id) else {
                return Some(false);
            };
            if !can_patch_scene(tree) || tree.scene.retained.tracked_layers.contains(&clip) {
                return Some(false);
            }
            clip_patch = Some((clip, shape));
        }
    }
    if !queue_layer_patch(tree, layer, crate::scene::LayerKind::Paint(slot)) {
        return Some(false);
    }
    if let Some((clip, shape)) = clip_patch {
        queue_layer_value(tree, clip, shape);
    }
    Some(true)
}

pub(super) fn try_register_retained_rect(tree: &mut Tree, id: NodeId) -> bool {
    let Some(node) = tree.get(id) else {
        return false;
    };
    if node.fill().is_none() && !node.has_border() {
        return false;
    }
    if tree.layout.laid_out && tree.scene.retained.paint_nodes.insert(id) {
        tree.repaint_ancestors(id);
        return true;
    }
    false
}

pub(in crate::tree) fn update_clip_radius(tree: &mut Tree, id: NodeId) -> bool {
    crate::tree::repaint::stage_repaint(tree, id, super::super::RepaintReason::CLIP_OR_RADIUS);
    if subtree_has_platform_view(tree, id) {
        return false;
    }
    tree.get(id).is_some_and(|node| {
        node.fill().is_none()
            && !node.has_border()
            && node.gradient().is_none()
            && node.shadow().is_none()
            && node.box_shadows().is_empty()
            && node
                .paint_props()
                .is_none_or(|paint| paint.outline_width <= 0.0)
    }) && clip_slot(tree, id).is_some_and(|(layer, kind)| queue_layer_patch(tree, layer, kind))
}

pub(in crate::tree) fn arm_retained_rect_for_motion(tree: &mut Tree, id: NodeId) {
    if tree.layout.laid_out
        && tree.get(id).is_some_and(slot_compatible)
        && tree.scene.retained.paint_nodes.insert(id)
    {
        tree.repaint_ancestors(id);
    }
}

pub(super) fn clip_slot(
    tree: &Tree,
    id: NodeId,
) -> Option<(crate::scene::LayerId, crate::scene::LayerKind)> {
    let &(layer, bounds) = tree.scene.retained.clips.get(&id)?;
    let node = tree.get(id)?;
    Some((
        layer,
        clip_kind(bounds, node.corner_radius(), node.corners()),
    ))
}

pub(super) fn parent_perspective(
    tree: &Tree,
    id: NodeId,
    parent_abs: (f32, f32),
) -> Option<(f32, f32, f32)> {
    let pid = tree.get(id)?.parent()?;
    let parent = tree.get(pid)?;
    let d = parent.transform_geom()?.child_perspective?;
    Some((
        d,
        parent_abs.0 + parent.w() * 0.5,
        parent_abs.1 + parent.h() * 0.5,
    ))
}

pub(in crate::tree) fn update_clip_path_slot(tree: &mut Tree, id: NodeId) -> bool {
    crate::tree::repaint::stage_repaint(tree, id, super::super::RepaintReason::CLIP_OR_RADIUS);
    if subtree_has_platform_view(tree, id) {
        return false;
    }
    let Some(&(layer, [x, y, w, h])) = tree.scene.retained.clip_paths.get(&id) else {
        return false;
    };
    let Some(crate::style::effects::ClipShape::Inset(inset)) =
        tree.get(id).and_then(|node| node.clip_shape())
    else {
        return false;
    };
    let (bounds, corners) = super::layers::resolve_clip_inset(inset, x, y, w, h);
    queue_layer_patch(
        tree,
        layer,
        crate::scene::LayerKind::ClipPath { bounds, corners },
    )
}

pub(in crate::tree) fn update_transform_slot(tree: &mut Tree, id: NodeId) -> bool {
    crate::tree::repaint::stage_repaint(
        tree,
        id,
        super::super::RepaintReason::TRANSFORM_OR_OPACITY,
    );
    if subtree_has_platform_view(tree, id) {
        return false;
    }
    let Some(&(layer, [x, y, w, h])) = tree.scene.retained.transforms.get(&id) else {
        return false;
    };
    let Some(node) = tree.get(id) else {
        return false;
    };
    let base = node.transform();
    let parent_abs = (x - node.x(), y - node.y());
    let parent_perspective = parent_perspective(tree, id, parent_abs);
    let is_matrix_layer = matches!(
        tree.scene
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
        tree.canvas_geometry_changed();
        return queue_layer_patch(
            tree,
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
    tree.canvas_geometry_changed();
    queue_layer_patch(
        tree,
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

pub(in crate::tree) fn update_opacity_slot(tree: &mut Tree, id: NodeId, alpha: u8) -> bool {
    crate::tree::repaint::stage_repaint(
        tree,
        id,
        super::super::RepaintReason::TRANSFORM_OR_OPACITY,
    );
    if subtree_has_platform_view(tree, id) {
        return false;
    }
    let Some(&layer) = tree.scene.retained.opacity.get(&id) else {
        return false;
    };
    let Some(crate::scene::LayerKind::Opacity { x, y, w, h, .. }) = tree
        .scene
        .layers
        .layers
        .get(layer.0 as usize)
        .map(|layer| layer.kind.clone())
    else {
        return false;
    };
    queue_layer_patch(
        tree,
        layer,
        crate::scene::LayerKind::Opacity { alpha, x, y, w, h },
    )
}

pub(in crate::tree) fn queue_picture_patch(tree: &mut Tree, owner: NodeId, target: NodeId) -> bool {
    let Some(owner_rec) = tree.scene.retained.owners.get(&owner).copied() else {
        return false;
    };
    if !can_patch_retained_values(tree)
        || !tree.motion.scroll_bindings.is_empty()
        || (tree.needs_layout()
            && !matches!(
                tree.scene.retained.text_layout,
                TextLayout::AwaitingPicture | TextLayout::BatchQueued
            ))
        || subtree_has_platform_view(tree, owner)
        || tree
            .scene
            .retained
            .tracked_layers
            .contains(&owner_rec.layer)
        || matches!(
            owner_rec.commands,
            OwnerCommands::Local { offset_layer, .. }
                if tree.scene.retained.tracked_layers.contains(&offset_layer)
        )
        || matches!(
            owner_rec.commands,
            OwnerCommands::Run { kind, .. }
                if target == owner || !can_patch_run_owner(tree, owner, kind)
        )
    {
        return false;
    }
    if matches!(
        tree.scene.retained.text_layout,
        TextLayout::AwaitingPicture | TextLayout::BatchQueued
    ) {
        tree.scene.retained.text_layout = TextLayout::BatchQueued;
    }
    tree.scene.retained.picture_patches.insert(owner);
    tree.scene.bump_layer_epoch();
    tree.scene.needs_paint = true;
    true
}

pub(in crate::tree) fn queue_list_cell_picture_patch(tree: &mut Tree, cell: NodeId) -> bool {
    tree.is_picture_owner(cell)
        && super::pictures::subtree_flat(tree, cell)
        && queue_picture_patch(tree, cell, cell)
}

pub(in crate::tree) fn queue_list_cell_origin_patch(
    tree: &mut Tree,
    cell: NodeId,
    x: f32,
    y: f32,
) -> bool {
    if !can_patch_scene(tree) || subtree_has_platform_view(tree, cell) {
        return false;
    }
    let Some(OwnerCommands::Local {
        parent_abs,
        offset_layer,
    }) = tree
        .scene
        .retained
        .owners
        .get(&cell)
        .map(|owner| owner.commands)
    else {
        return false;
    };
    if tree.scene.retained.tracked_layers.contains(&offset_layer) {
        return false;
    }
    queue_layer_value(
        tree,
        offset_layer,
        crate::scene::LayerKind::Offset {
            x: parent_abs.0 + x,
            y: parent_abs.1 + y,
        },
    );
    true
}

pub(in crate::tree) fn queue_scroll_patch(tree: &mut Tree, id: NodeId) -> bool {
    if !can_patch_retained_geometry(tree)
        || tree.scene.pictures.contains_key(&id)
        || has_scroll_bindings_for(tree, id)
        || subtree_has_platform_view(tree, id)
    {
        return false;
    }
    let Some(&layer) = tree.scene.retained.scrolls.get(&id) else {
        return false;
    };
    if tree.scene.retained.tracked_layers.contains(&layer) {
        return false;
    }
    let Some(node) = tree.get(id) else {
        return false;
    };
    let (x, y) = node.scroll_paint();
    queue_layer_value(
        tree,
        layer,
        crate::scene::LayerKind::Offset { x: -x, y: -y },
    );
    true
}

pub(super) fn has_scroll_bindings_for(tree: &Tree, id: NodeId) -> bool {
    tree.motion.scroll_bindings.contains_key(&id)
        || tree
            .motion
            .scroll_bindings
            .values()
            .any(|rules| rules.values().any(|rule| rule.source.on_node(id)))
}

pub(super) fn subtree_has_platform_view(tree: &Tree, id: NodeId) -> bool {
    if tree.store.platform_views.is_empty() {
        return false;
    }
    if tree.store.platform_views.contains(&id) {
        return true;
    }
    if let Some(stored) = tree.scene.subtree_layers.get(&id) {
        return stored.platform_views;
    }
    tree.store
        .platform_views
        .iter()
        .any(|&pv| tree.store.nodes.contains(id, pv))
}

pub(super) fn can_patch_scene(tree: &Tree) -> bool {
    can_patch_retained_geometry(tree) && tree.motion.scroll_bindings.is_empty()
}

pub(super) fn can_patch_retained_geometry(tree: &Tree) -> bool {
    !tree.needs_layout()
        && tree.scene.retained.text_layout != TextLayout::AwaitingPicture
        && can_patch_retained_values(tree)
}

pub(super) fn can_patch_retained_values(tree: &Tree) -> bool {
    !tree.scene.retained.invalid
        && !tree.motion.motions.tracks_stale()
        && !tree.motion.graph_engine.programs_topology_dirty
        && (!tree.motion.graph_engine.programs_constants_dirty
            || (tree.motion.motions.is_empty() && tree.motion.graph_engine.timelines.is_empty()))
}

pub(super) fn queue_layer_patch(
    tree: &mut Tree,
    layer: crate::scene::LayerId,
    value: crate::scene::LayerKind,
) -> bool {
    if !can_patch_scene(tree) || tree.scene.retained.tracked_layers.contains(&layer) {
        return false;
    }
    queue_layer_value(tree, layer, value);
    true
}

pub(super) fn queue_layer_value(
    tree: &mut Tree,
    layer: crate::scene::LayerId,
    value: crate::scene::LayerKind,
) {
    tree.scene.retained.pending.insert(layer, value);
    tree.scene.bump_layer_epoch();
    tree.scene.needs_paint = true;
}

pub(super) fn apply_layer_patches(tree: &mut Tree) -> bool {
    if !can_patch_retained_geometry(tree)
        || (tree.scene.retained.pending.is_empty()
            && tree.scene.retained.picture_patches.is_empty())
    {
        return false;
    }
    let layer_count = tree.scene.layers.layers.len();
    let picture_count = tree.scene.layers.pictures.len();
    for &node in &tree.scene.retained.picture_patches {
        let Some(&owner) = tree.scene.retained.owners.get(&node) else {
            tree.scene.retained.invalidate();
            return false;
        };
        if owner.picture >= picture_count || (owner.layer.0 as usize) >= layer_count {
            tree.scene.retained.invalidate();
            return false;
        }
        if let OwnerCommands::Run { segment, .. } = owner.commands
            && tree
                .scene
                .runs
                .get(&node)
                .is_none_or(|runs| segment >= runs.len())
        {
            tree.scene.retained.invalidate();
            return false;
        }
    }
    for &id in tree.scene.retained.pending.keys() {
        if (id.0 as usize) >= layer_count {
            tree.scene.retained.invalidate();
            return false;
        }
    }

    tree.scene.picture_writes = 0;
    tree.scene.layer_record_visits = 0;
    tree.scene.retained.text_layout = TextLayout::None;
    let mut updated = Vec::new();
    let mut changed_layers = Vec::with_capacity(
        tree.scene.retained.pending.len() + tree.scene.retained.picture_patches.len(),
    );
    let mut owners = std::mem::take(&mut tree.scene.retained.picture_patches);
    let mut replacements = Vec::new();
    for &node in &owners {
        let Some(&owner) = tree.scene.retained.owners.get(&node) else {
            tree.scene.retained.picture_patches = owners;
            tree.scene.retained.invalidate();
            return false;
        };
        let mut commands = match owner.commands {
            OwnerCommands::Local { .. } => super::pictures::record_owner(tree, node),
            OwnerCommands::Run {
                space,
                child_abs,
                segment,
                kind,
            } => {
                if !can_patch_run_owner(tree, node, kind) {
                    tree.scene.retained.picture_patches = owners;
                    return false;
                }
                tree.scene.scratch.run.scope = Some(super::RunScope {
                    owner: node,
                    base: space,
                    mirror: space,
                    segment,
                });
                super::layers::emit_children(
                    tree,
                    node,
                    &mut super::FlatList(None),
                    child_abs,
                    (0.0, 0.0),
                    None,
                );
                tree.scene.scratch.run.scope = None;
                if let Some(tracker) = tree.debug.repaint.as_mut() {
                    tracker.run_members.clear();
                }
                let first = tree
                    .scene
                    .scratch
                    .run
                    .first
                    .take()
                    .map(crate::tree::picture_id::self_picture_id);
                let expected = tree
                    .scene
                    .layers
                    .pictures
                    .get(owner.picture)
                    .map(|picture| picture.id);
                if first.is_none() || first != expected {
                    tree.scene.scratch.run.commands.clear();
                    tree.scene.retained.picture_patches = owners;
                    if expected.is_none() {
                        tree.scene.retained.invalidate();
                    }
                    return false;
                }
                std::mem::take(&mut tree.scene.scratch.run.commands)
            }
        };
        let Some(prior) = tree.scene.layers.pictures.get(owner.picture) else {
            tree.scene.retained.picture_patches = owners;
            tree.scene.retained.invalidate();
            return false;
        };
        if prior.commands().as_ref() != commands.as_slice() {
            let picture = Arc::new(crate::scene::Picture::new(
                prior.id,
                tree.scene.layer_epoch,
                prior.origin,
                commands.drain(..).collect(),
            ));
            replacements.push((node, owner, picture));
        }
        commands.clear();
        tree.scene.scratch.run.commands = commands;
    }
    for node in owners.drain() {
        super::pictures::clear_repaint(tree, node);
    }
    tree.scene.retained.picture_patches = owners;
    for (node, owner, picture) in replacements {
        let Some(slot) = tree.scene.layers.pictures.get_mut(owner.picture) else {
            tree.scene.retained.invalidate();
            return false;
        };
        tree.scene.picture_writes = tree
            .scene
            .picture_writes
            .saturating_add(picture.commands().len());
        updated.push(crate::scene::PictureUpdate {
            index: owner.picture,
            id: picture.id,
        });
        *slot = Arc::clone(&picture);
        crate::tree::repaint::commit_picture_repaint(
            tree,
            node,
            super::super::PaintPath::PicturePatch,
            picture.id,
            picture.commands().len(),
        );
        match owner.commands {
            OwnerCommands::Local { .. } => {
                tree.scene.pictures.insert(node, picture);
            }
            OwnerCommands::Run { segment, .. } => {
                let Some(run_slot) = tree
                    .scene
                    .runs
                    .get_mut(&node)
                    .and_then(|runs| runs.get_mut(segment))
                else {
                    tree.scene.retained.invalidate();
                    return false;
                };
                *run_slot = picture;
            }
        }
        changed_layers.push(owner.layer);
    }
    let mut pending = std::mem::take(&mut tree.scene.retained.pending);
    for (id, kind) in pending.drain() {
        let Some(layer) = tree.scene.layers.layers.get_mut(id.0 as usize) else {
            tree.scene.retained.invalidate();
            return false;
        };
        if layer.kind != kind {
            layer.kind = kind;
            changed_layers.push(id);
            if let Some(LayerKey::Node(node, _)) = tree.scene.retained.keys.get(id.0 as usize) {
                crate::tree::repaint::commit_repaint(
                    tree,
                    *node,
                    super::super::PaintPath::FastLayerPatch,
                    None,
                    0,
                );
            }
        }
    }
    tree.scene.retained.pending = pending;
    changed_layers.sort_unstable_by_key(|layer| layer.0);
    changed_layers.dedup();
    let changed: Arc<[_]> = changed_layers.into();
    tree.scene.retained.delta = Some(crate::scene::SceneDelta {
        base_epoch: tree.scene.layers.epoch,
        removed_or_changed: Arc::clone(&changed),
        inserted_or_changed: changed,
        changes: if updated.is_empty() {
            crate::scene::SceneChanges::LayerValues
        } else {
            updated.sort_unstable_by_key(|update| update.index);
            crate::scene::SceneChanges::Pictures(updated.into())
        },
    });
    tree.scene.layers.epoch = tree.scene.layer_epoch;
    if tree.motion.motions.is_empty() && tree.motion.graph_engine.timelines.is_empty() {
        tree.motion.graph_engine.programs_constants_dirty = false;
    }
    true
}

#[derive(Default)]
pub(in crate::tree) struct RetainedLayers {
    pub(super) invalid: bool,
    pub(in crate::tree) paint_nodes: FxHashSet<NodeId>,
    pub(super) paint: FxHashMap<NodeId, crate::scene::LayerId>,
    pub(super) transforms: FxHashMap<NodeId, (crate::scene::LayerId, [f32; 4])>,
    pub(super) opacity: FxHashMap<NodeId, crate::scene::LayerId>,
    pub(super) clips: FxHashMap<NodeId, (crate::scene::LayerId, [f32; 4])>,
    pub(super) clip_paths: FxHashMap<NodeId, (crate::scene::LayerId, [f32; 4])>,
    pub(super) scrolls: FxHashMap<NodeId, crate::scene::LayerId>,
    pub(in crate::tree) tracked_layers: FxHashSet<crate::scene::LayerId>,
    pub(super) pending: FxHashMap<crate::scene::LayerId, crate::scene::LayerKind>,
    pub(super) delta: Option<crate::scene::SceneDelta>,
    pub(super) keys: Vec<LayerKey>,
    pub(super) spare: RecordedScene,
    pub(super) owners: FxHashMap<NodeId, RecordedOwner>,
    pub(super) picture_patches: FxHashSet<NodeId>,
    text_layout: TextLayout,
}

#[derive(Default, PartialEq, Eq)]
enum TextLayout {
    #[default]
    None,
    AwaitingPicture,
    BatchQueued,
}

#[derive(Clone, Copy)]
pub(super) struct RecordedOwner {
    pub(super) commands: OwnerCommands,
    pub(super) picture: usize,
    pub(super) layer: crate::scene::LayerId,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum RunOwnerKind {
    /// Unpainted flat root whose single picture holds its descendants in viewport space.
    Root,
    /// Paint-slot layer node whose single child run holds its descendants in node-local space.
    RetainedRect,
}

#[derive(Clone, Copy)]
pub(super) enum OwnerCommands {
    Local {
        parent_abs: (f32, f32),
        offset_layer: crate::scene::LayerId,
    },
    Run {
        space: (f32, f32),
        child_abs: (f32, f32),
        segment: usize,
        kind: RunOwnerKind,
    },
}

pub(super) fn is_flat_root_run_candidate(tree: &Tree, root: NodeId) -> bool {
    !tree.renders_layer_node(root)
        && !tree.is_picture_owner(root)
        && !subtree_has_platform_view(tree, root)
        && super::pictures::subtree_flat(tree, root)
        && tree.get(root).is_some_and(|node| {
            !node.paint_flags().contains(PaintFlags::CULL_PAINT)
                && !node.layout_flags().intersects(
                    crate::tree::node::LayoutFlags::HIDDEN
                        | crate::tree::node::LayoutFlags::INLINE_HIDDEN
                        | crate::tree::node::LayoutFlags::LIST_SPARE,
                )
                && node.alpha() != Some(0)
                && node.paint_props().is_none()
                && !super::paint_kind(node).clip
                && (node.is_view() || node.is_stack())
                && node.canvas().is_none()
                && node.external().is_none()
        })
}

fn can_patch_run_owner(tree: &Tree, node: NodeId, kind: RunOwnerKind) -> bool {
    match kind {
        RunOwnerKind::Root => is_flat_root_run_candidate(tree, node),
        RunOwnerKind::RetainedRect => {
            uses_retained_rect(tree, node)
                && !subtree_has_platform_view(tree, node)
                && super::pictures::subtree_flat(tree, node)
        }
    }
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

pub(super) fn retained_rect(node: NodeRef<'_>, bounds: [f32; 4]) -> crate::scene::RetainedRect {
    let paint = rect_paint(node);
    let (stroke_width, stroke_color) = paint.borders.uniform().unwrap_or((0.0, [0; 4]));
    crate::scene::RetainedRect {
        bounds,
        radius: node.corner_radius(),
        corners: node.corners(),
        color: paint.fill.unwrap_or([0; 4]),
        stroke_width,
        stroke_color,
        stroke_style: paint.borders.style,
    }
}
