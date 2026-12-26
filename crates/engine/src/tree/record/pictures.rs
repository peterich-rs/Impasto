use std::sync::Arc;

use super::flat::translate_command;
use super::retained::{LayerKey, OwnerCommands, RecordedOwner};
use super::{FlatList, PaintClip, RecordAt, SubtreeLayers, SweepFrame};
use crate::scene::Command;
use crate::tree::node::PaintFlags;
use crate::tree::{NodeId, PaintPath, Tree};

pub(in crate::tree) fn sweep_subtree_layers(tree: &mut Tree, id: NodeId) -> bool {
    tree.scene.scratch.sweep_stack.clear();
    tree.scene.scratch.sweep_stack.push(SweepFrame {
        id,
        expanded: false,
    });
    while let Some(frame) = tree.scene.scratch.sweep_stack.pop() {
        if !frame.expanded {
            if tree.scene.subtree_layers.contains_key(&frame.id) {
                continue;
            }
            tree.scene.scratch.sweep_stack.push(SweepFrame {
                id: frame.id,
                expanded: true,
            });
            tree.scene.scratch.sweep_children.clear();
            let mut child = tree.get(frame.id).and_then(|node| node.first_child());
            while let Some(current) = child {
                tree.scene.scratch.sweep_children.push(current);
                child = tree.get(current).and_then(|node| node.next());
            }
            for child in tree.scene.scratch.sweep_children.iter().rev() {
                tree.scene.scratch.sweep_stack.push(SweepFrame {
                    id: *child,
                    expanded: false,
                });
            }
            continue;
        }
        let mut any = false;
        let mut owners = false;
        let mut pvs = false;
        let mut child = tree.get(frame.id).and_then(|node| node.first_child());
        while let Some(current) = child {
            let stored = tree
                .scene
                .subtree_layers
                .get(&current)
                .copied()
                .unwrap_or_default();
            let renders = tree
                .get(current)
                .is_some_and(|node| node.renders_layers(stored.requires_clip_layer()));
            let is_pv = tree.store.platform_views.contains(&current);
            pvs |= stored.platform_views || is_pv;
            any |= stored.effects
                || renders
                || is_pv
                || tree.motion.scroll_bindings.contains_key(&current)
                || super::retained::uses_retained_rect(tree, current)
                || tree.has_compositor_motion_layer(current);
            owners |= stored.picture_owners || tree.is_picture_owner(current);
            child = tree.get(current).and_then(|node| node.next());
        }
        tree.scene.subtree_layers.insert(
            frame.id,
            SubtreeLayers {
                effects: any,
                picture_owners: owners,
                platform_views: pvs,
            },
        );
    }
    tree.renders_layer_node(id) || !subtree_flat(tree, id)
}

pub(in crate::tree) fn invalidate_subtree_layers(tree: &mut Tree, id: NodeId) {
    let mut current = Some(id);
    while let Some(id) = current {
        if tree.scene.subtree_layers.remove(&id).is_none() {
            break;
        }
        current = tree.get(id).and_then(|node| node.parent());
    }
}

pub(super) fn subtree_flat(tree: &Tree, id: NodeId) -> bool {
    !tree
        .scene
        .subtree_layers
        .get(&id)
        .is_some_and(|value| value.effects)
}

pub(super) fn picture_fresh(tree: &Tree, id: NodeId, origin: (f32, f32)) -> bool {
    !tree.is_repaint_dirty(id)
        && tree
            .scene
            .pictures
            .get(&id)
            .is_some_and(|picture| picture.origin == origin)
}

pub(super) fn capture(
    tree: &mut Tree,
    id: NodeId,
    parent_abs: (f32, f32),
    out: &mut FlatList<'_>,
    clip: Option<PaintClip>,
) {
    let space = tree
        .scene
        .scratch
        .run
        .scope
        .map(|scope| scope.base)
        .unwrap_or((0.0, 0.0));
    let mut buf = std::mem::take(&mut tree.scene.scratch.run.commands);
    let before = buf.len();
    let _ = super::flat::record_node(
        tree,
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
    if tree.scene.scratch.run.first.is_none() && buf.len() > before {
        tree.scene.scratch.run.first = Some(id);
    }
    if buf.len() > before
        && let Some(tracker) = tree.debug.repaint.as_mut()
    {
        tracker.run_members.push(id);
    }
    mirror_tail(tree, before, &buf, out, clip);
    tree.scene.scratch.run.commands = buf;
}

pub(super) fn mirror_tail(
    tree: &Tree,
    before: usize,
    buf: &[Command],
    out: &mut FlatList<'_>,
    clip: Option<PaintClip>,
) {
    let (Some(scope), Some(out)) = (tree.scene.scratch.run.scope.as_ref(), out.0.as_deref_mut())
    else {
        return;
    };
    super::flat::replay_commands(
        tree,
        &buf[before..],
        scope.mirror.0,
        scope.mirror.1,
        clip,
        out,
    );
}

pub(super) fn local_xy(tree: &Tree, abs: (f32, f32)) -> (f32, f32) {
    let base = tree
        .scene
        .scratch
        .run
        .scope
        .map(|scope| scope.base)
        .unwrap_or((0.0, 0.0));
    (abs.0 - base.0, abs.1 - base.1)
}

pub(super) fn push_run_bracket(
    tree: &mut Tree,
    source: Option<NodeId>,
    command: Command,
    out: &mut FlatList<'_>,
) {
    if tree.scene.scratch.run.first.is_none()
        && let Some(source) = source
    {
        tree.scene.scratch.run.first = Some(source);
    }
    if let Some(out) = out.0.as_mut() {
        let mirror = tree
            .scene
            .scratch
            .run
            .scope
            .map_or((0.0, 0.0), |scope| scope.mirror);
        out.push(translate_command(&command, mirror.0, mirror.1));
    }
    tree.scene.scratch.run.commands.push(command);
}

pub(super) fn close_run(tree: &mut Tree) {
    let Some(scope) = tree.scene.scratch.run.scope else {
        return;
    };
    let members = tree
        .debug
        .repaint
        .as_mut()
        .map(|tracker| std::mem::take(&mut tracker.run_members));
    let first = tree.scene.scratch.run.first.take();
    if tree.scene.scratch.run.commands.is_empty() {
        return;
    }
    let Some(first) = first else {
        debug_assert!(false, "run with commands has a first node");
        tree.scene.scratch.run.commands.clear();
        return;
    };
    let mut captured = std::mem::take(&mut tree.scene.scratch.run.commands);
    let index = scope.segment;
    if let Some(slot) = tree.scene.scratch.run.scope.as_mut() {
        slot.segment = index + 1;
    }
    let picture_id = crate::tree::picture_id::self_picture_id(first);
    let dirty = tree.is_repaint_dirty(scope.owner);
    if !dirty
        && let Some(matched) = tree
            .scene
            .runs
            .get(&scope.owner)
            .and_then(|runs| runs.get(index))
        && matched.id == picture_id
        && matched.origin == scope.base
        && matched.commands().as_ref() == captured.as_slice()
    {
        adopt_picture(tree, Arc::clone(matched));
        captured.clear();
        tree.scene.scratch.run.commands = captured;
        if let (Some(tracker), Some(mut members)) = (tree.debug.repaint.as_mut(), members) {
            members.clear();
            tracker.run_members = members;
        }
        return;
    }
    if let Some(mut members) = members {
        crate::tree::repaint::commit_repaint(
            tree,
            scope.owner,
            PaintPath::FullPictureRebuild,
            Some(picture_id),
            captured.len(),
        );
        for node in members.drain(..) {
            crate::tree::repaint::commit_repaint(
                tree,
                node,
                PaintPath::FullPictureRebuild,
                Some(picture_id),
                captured.len(),
            );
        }
        if let Some(tracker) = tree.debug.repaint.as_mut() {
            tracker.run_members = members;
        }
    }
    tree.scene.picture_writes = tree.scene.picture_writes.saturating_add(captured.len());
    let commands = captured.drain(..).collect();
    tree.scene.scratch.run.commands = captured;
    let picture = Arc::new(crate::scene::Picture::new(
        picture_id,
        tree.scene.layer_epoch,
        scope.base,
        commands,
    ));
    store_run(tree, scope.owner, index, Arc::clone(&picture));
    adopt_picture(tree, picture);
}

pub(super) fn store_run(
    tree: &mut Tree,
    owner: NodeId,
    index: usize,
    picture: Arc<crate::scene::Picture>,
) {
    let runs = tree.scene.runs.entry(owner).or_default();
    if index == 0 {
        runs.clear();
    } else {
        runs.truncate(index);
    }
    runs.push(picture);
}

pub(super) fn leave_owner(tree: &mut Tree, owner: NodeId) {
    let end = tree
        .scene
        .scratch
        .run
        .scope
        .map(|scope| scope.segment)
        .unwrap_or(0);
    if end == 0 {
        tree.scene.runs.remove(&owner);
    } else if let Some(runs) = tree.scene.runs.get_mut(&owner) {
        runs.truncate(end);
        tree.scene.scratch.finished_owners.insert(owner);
    }
    clear_repaint(tree, owner);
}

pub(super) fn record_children(tree: &mut Tree, id: NodeId, abs: (f32, f32)) -> Vec<Command> {
    let mut commands = std::mem::take(&mut tree.scene.scratch.run.commands);
    let at = RecordAt {
        parent: abs,
        offset: (0.0, 0.0),
        space: abs,
        clip: None,
        descend: true,
    };
    let mut child = tree.get(id).and_then(|node| node.first_child());
    while let Some(current) = child {
        let next = tree.get(current).and_then(|node| node.next());
        super::flat::record_node(tree, current, &mut commands, at);
        child = next;
    }
    commands
}

pub(super) fn remember_owner(
    tree: &mut Tree,
    id: NodeId,
    commands: OwnerCommands,
    picture: usize,
    layer: usize,
) {
    if tree.scene.layers.pictures.len() > picture {
        tree.scene.retained.owners.insert(
            id,
            RecordedOwner {
                commands,
                picture,
                layer: crate::scene::LayerId(crate::cast::u32_from_usize(layer)),
            },
        );
    }
}

pub(super) fn emit_picture_owner(
    tree: &mut Tree,
    id: NodeId,
    out: &mut FlatList<'_>,
    parent_abs: (f32, f32),
    ancestor_scroll: (f32, f32),
    clip: Option<PaintClip>,
) {
    let Some((x, y)) = tree.get(id).map(|node| (node.x(), node.y())) else {
        return;
    };
    let abs = (parent_abs.0 + x, parent_abs.1 + y);
    // The parent's commands before this owner must stay below its picture.
    close_run(tree);
    // Scroll clips in scene space and only translates by the scroll offset.
    // `local_xy` is relative to that scroll, so using it parks the row above
    // the clip by whatever chrome sits over the list.
    let offset_layer = push_layer(
        tree,
        id,
        crate::scene::LayerKind::Offset { x: abs.0, y: abs.1 },
    );
    let picture_index = tree.scene.layers.pictures.len();
    let layer_index = tree.scene.layers.layers.len();
    if !picture_fresh(tree, id, (0.0, 0.0)) {
        fill_owner(tree, id);
    } else if let Some(picture) = tree.scene.pictures.get(&id).cloned() {
        adopt_picture(tree, picture);
    }
    remember_owner(
        tree,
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
    super::flat::blit(tree, id, out, dx, dy, clip);
    pop_layers(tree, 1);
}

/// Row-local commands. The caller's `Offset` layer places the picture.
pub(super) fn fill_owner(tree: &mut Tree, id: NodeId) {
    let commands = record_owner(tree, id);
    // The offset layer places these commands in the scene.
    store_picture(tree, id, commands, (0.0, 0.0));
}

pub(super) fn record_owner(tree: &mut Tree, id: NodeId) -> Vec<Command> {
    let Some((x, y)) = tree.get(id).map(|node| (node.x(), node.y())) else {
        return Vec::new();
    };
    let mut commands = std::mem::take(&mut tree.scene.scratch.run.commands);
    let visits = super::flat::record_node(
        tree,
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
    tree.scene.layer_record_visits = tree
        .scene
        .layer_record_visits
        .saturating_add(crate::cast::u32_from_usize(visits));
    commands
}

pub(super) fn store_picture(
    tree: &mut Tree,
    id: NodeId,
    mut commands: Vec<Command>,
    origin: (f32, f32),
) {
    if let Some(previous) = tree.scene.pictures.get(&id)
        && previous.origin == origin
        && previous.commands().as_ref() == commands.as_slice()
    {
        adopt_picture(tree, Arc::clone(previous));
        clear_repaint(tree, id);
        commands.clear();
        tree.scene.scratch.run.commands = commands;
        return;
    }
    tree.scene.picture_writes = tree.scene.picture_writes.saturating_add(commands.len());
    let picture_id = crate::tree::picture_id::child_picture_id(id);
    crate::tree::repaint::commit_picture_repaint(
        tree,
        id,
        PaintPath::FullPictureRebuild,
        picture_id,
        commands.len(),
    );
    let picture = Arc::new(crate::scene::Picture::new(
        picture_id,
        tree.scene.layer_epoch,
        origin,
        commands.drain(..).collect(),
    ));
    tree.scene.scratch.run.commands = commands;
    tree.scene.pictures.insert(id, Arc::clone(&picture));
    adopt_picture(tree, picture);
    clear_repaint(tree, id);
}

pub(super) fn adopt_picture(tree: &mut Tree, picture: Arc<crate::scene::Picture>) {
    let id = picture.id;
    tree.scene.layers.pictures.push(picture);
    append_layer(
        tree,
        LayerKey::Picture(id),
        crate::scene::LayerKind::Picture { picture: id },
    );
}

pub(super) fn emit_platform_view(tree: &mut Tree, id: NodeId, abs: (f32, f32)) {
    let pv_ctx =
        crate::tree::platform_view::PlatformViewCtx::new(&tree.store, &tree.layout, tree.hit_ctx());
    if crate::tree::platform_view::records_platform_view(pv_ctx, id)
        && let Some((w, h)) = tree.get(id).map(|node| (node.w(), node.h()))
    {
        close_run(tree);
        note_layer(
            tree,
            id,
            crate::scene::LayerKind::PlatformView {
                node: id.to_raw(),
                bounds: [abs.0, abs.1, w, h],
            },
        );
    }
}

pub(super) fn clear_repaint(tree: &mut Tree, id: NodeId) {
    if let Ok(mut node) = tree.node_mut(id) {
        node.paint_flags_mut().remove(PaintFlags::REPAINT_DIRTY);
    }
}

pub(super) fn note_layer(
    tree: &mut Tree,
    node: NodeId,
    kind: crate::scene::LayerKind,
) -> crate::scene::LayerId {
    append_layer(
        tree,
        LayerKey::Node(node, std::mem::discriminant(&kind)),
        kind,
    )
}

pub(super) fn append_layer(
    tree: &mut Tree,
    key: LayerKey,
    kind: crate::scene::LayerKind,
) -> crate::scene::LayerId {
    tree.scene.retained.keys.push(key);
    let id = crate::scene::LayerId(crate::cast::u32_from_usize(tree.scene.layers.layers.len()));
    let parent = tree.scene.scratch.layer_stack.last().copied();
    tree.scene.layers.layers.push(crate::scene::Layer {
        kind,
        parent,
        first_child: None,
        next: None,
    });
    tree.scene.scratch.layer_tail.push(None);
    if let Some(parent) = parent {
        attach_layer_child(tree, parent, id);
    } else if let Some(tail) = tree.scene.scratch.layer_top {
        tree.scene.layers.layers[tail.0 as usize].next = Some(id);
        tree.scene.scratch.layer_top = Some(id);
    } else {
        tree.scene.layers.root = id;
        tree.scene.scratch.layer_top = Some(id);
    }
    id
}

pub(super) fn attach_layer_child(
    tree: &mut Tree,
    parent: crate::scene::LayerId,
    child: crate::scene::LayerId,
) {
    let slot = parent.0 as usize;
    if let Some(tail) = tree.scene.scratch.layer_tail[slot] {
        tree.scene.layers.layers[tail.0 as usize].next = Some(child);
    } else {
        tree.scene.layers.layers[slot].first_child = Some(child);
    }
    tree.scene.scratch.layer_tail[slot] = Some(child);
}

pub(super) fn push_layer(
    tree: &mut Tree,
    node: NodeId,
    kind: crate::scene::LayerKind,
) -> crate::scene::LayerId {
    let id = note_layer(tree, node, kind);
    tree.scene.scratch.layer_stack.push(id);
    id
}

pub(super) fn pop_layers(tree: &mut Tree, count: usize) {
    for _ in 0..count {
        tree.scene.scratch.layer_stack.pop();
    }
}
