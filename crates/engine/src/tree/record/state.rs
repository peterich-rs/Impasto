use std::cell::Cell;
use std::sync::Arc;

use rustc_hash::{FxHashMap, FxHashSet};

use super::retained::RetainedLayers;
use crate::scene::Command;
use crate::tree::NodeId;

/// One node in the iterative layer sweep. `expanded` means its children are already stacked.
#[derive(Clone, Copy)]
pub(super) struct SweepFrame {
    pub(super) id: NodeId,
    pub(super) expanded: bool,
}

/// Properties of strict descendants that affect the owner's recording.
#[derive(Clone, Copy, Default)]
pub(in crate::tree) struct SubtreeLayers {
    pub(in crate::tree) effects: bool,
    pub(in crate::tree) picture_owners: bool,
    pub(in crate::tree) platform_views: bool,
}

impl SubtreeLayers {
    pub(in crate::tree) fn requires_clip_layer(self) -> bool {
        // A descendant's picture boundary closes the current command run.
        self.effects || self.picture_owners
    }
}

/// Axis-aligned clip in paint space. `None` means a transform ancestor made culling unsafe.
#[derive(Clone, Copy)]
pub(super) struct PaintClip {
    pub(super) x: f32,
    pub(super) y: f32,
    pub(super) w: f32,
    pub(super) h: f32,
}

/// Parent origin, scroll offset, and clip for one `record_node` visit.
#[derive(Clone, Copy)]
pub(super) struct RecordAt {
    pub(super) parent: (f32, f32),
    pub(super) offset: (f32, f32),
    pub(super) space: (f32, f32),
    pub(super) clip: Option<PaintClip>,
    pub(super) descend: bool,
}

/// Coordinate frame of the run currently being captured.
#[derive(Clone, Copy)]
pub(super) struct RunScope {
    pub(super) owner: NodeId,
    /// Picture origin. Content commands are relative to this point.
    pub(super) base: (f32, f32),
    /// Added to captured commands when writing the flat list.
    pub(super) mirror: (f32, f32),
    /// Next segment index for `owner` in this frame.
    pub(super) segment: usize,
}

/// In-progress run. `scope` is `None` outside [`Tree::record_layers`].
pub(super) struct RunState {
    pub(super) scope: Option<RunScope>,
    pub(super) commands: Vec<Command>,
    pub(super) first: Option<NodeId>,
}

impl RunState {
    pub(super) fn new() -> Self {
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
    pub(super) finished_owners: FxHashSet<NodeId>,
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
            finished_owners: FxHashSet::default(),
            layer_stack: Vec::new(),
            layer_tail: Vec::new(),
            layer_top: None,
            sweep_stack: Vec::new(),
            sweep_children: Vec::new(),
        }
    }

    pub(super) fn reset(&mut self) {
        self.layer_stack.clear();
        self.layer_tail.clear();
        self.layer_top = None;
        self.finished_owners.clear();
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::tree) struct PvConflictKey {
    pub(in crate::tree) structure_epoch: u64,
    pub(in crate::tree) euler_version: u64,
    pub(in crate::tree) motion_epoch: u64,
    pub(in crate::tree) layout_epoch: u64,
}

type PvConflictCache = Option<(PvConflictKey, Option<(NodeId, NodeId)>)>;

/// Owned scene snapshots, picture caches, shader bindings, repaint flags, and recording scratch.
pub(in crate::tree) struct SceneState {
    pub(super) scratch: RecordScratch,
    pub(in crate::tree) motion_layers:
        FxHashMap<NodeId, crate::tree::compositor_motion::MotionLayers>,
    /// Laid-out images omitted solely because of zero opacity.
    pub(in crate::tree) zero_alpha_images: FxHashSet<NodeId>,
    /// Child picture of a scroll or boundary. Keyed by the owner node.
    pub(in crate::tree) pictures: FxHashMap<NodeId, Arc<crate::scene::Picture>>,
    /// Runs keyed by the owner that closed them, in paint order.
    pub(in crate::tree) runs: FxHashMap<NodeId, Vec<Arc<crate::scene::Picture>>>,
    /// Layer and picture ownership summaries, invalidated along changed paths.
    pub(in crate::tree) subtree_layers: FxHashMap<NodeId, SubtreeLayers>,
    /// Cached per-frame platform view conflict analysis keyed by `(structure, euler, motion, layout)`.
    pub(in crate::tree) cached_pv_conflict: Cell<PvConflictCache>,
    /// Commands written into pictures by the latest `record`.
    pub(in crate::tree) picture_writes: usize,
    pub(in crate::tree) layer_record_visits: u32,
    /// Bumps when a picture is rebuilt or a layer property changes.
    pub(in crate::tree) layer_epoch: u64,
    pub(in crate::tree) canvas_geometry_epoch: u64,
    pub(in crate::tree) layers: crate::scene::LayerTree,
    pub(in crate::tree) retained: RetainedLayers,
    /// Shader effects are sparse. Regular nodes do not carry a shader slot.
    pub(in crate::tree) shader_effects: FxHashMap<NodeId, crate::scene::ShaderEffect>,
    /// Paint changed. Layout boxes stay valid.
    pub(in crate::tree) needs_paint: bool,
    pub(in crate::tree) repaint_boundaries_dirtied: u32,
}

impl SceneState {
    pub(in crate::tree) fn new() -> Self {
        Self {
            scratch: RecordScratch::new(),
            motion_layers: FxHashMap::default(),
            zero_alpha_images: FxHashSet::default(),
            pictures: FxHashMap::default(),
            runs: FxHashMap::default(),
            subtree_layers: FxHashMap::default(),
            cached_pv_conflict: Cell::new(None),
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

    pub(in crate::tree) fn bump_layer_epoch(&mut self) {
        self.layer_epoch = self.layer_epoch.wrapping_add(1);
    }

    pub(in crate::tree) fn bump_canvas_geometry_epoch(&mut self) {
        self.canvas_geometry_epoch = self.canvas_geometry_epoch.wrapping_add(1);
    }

    pub(in crate::tree) fn retire_node(&mut self, id: NodeId) {
        self.zero_alpha_images.remove(&id);
        self.pictures.remove(&id);
        self.runs.remove(&id);
        self.subtree_layers.remove(&id);
    }

    pub(in crate::tree) fn picture_cache_len(&self) -> usize {
        self.pictures.len() + self.runs.values().map(Vec::len).sum::<usize>()
    }

    pub(in crate::tree) fn take_repaint_boundaries_dirtied(&mut self) -> u32 {
        std::mem::take(&mut self.repaint_boundaries_dirtied)
    }
}

pub(super) struct FlatList<'a>(pub(super) Option<&'a mut Vec<Command>>);

impl FlatList<'_> {
    pub(super) fn push(&mut self, command: Command) {
        if let Some(out) = self.0.as_mut() {
            out.push(command);
        }
    }
}
