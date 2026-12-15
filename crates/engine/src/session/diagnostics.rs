//! Cross-boundary diagnostic, repaint, and debug error overlay DTOs.

use crate::geometry::{NodeId, Rect};
use crate::scene::PictureId;

/// The recording work actually kept by the scene.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum PaintPath {
    FastLayerPatch,
    PicturePatch,
    FullPictureRebuild,
    CanvasRedraw,
}

impl PaintPath {
    pub fn name(self) -> &'static str {
        match self {
            Self::FastLayerPatch => "fast_layer_patch",
            Self::PicturePatch => "picture_patch",
            Self::FullPictureRebuild => "full_picture_rebuild",
            Self::CanvasRedraw => "canvas_redraw",
        }
    }
}

bitflags::bitflags! {
    /// Coalesced changes that preceded a recorded view.
    #[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
    pub struct RepaintReason: u16 {
        const STYLE_PAINT = 1 << 0;
        const LAYOUT_GEOMETRY = 1 << 1;
        const TEXT_CONTENT = 1 << 2;
        const TRANSFORM_OR_OPACITY = 1 << 3;
        const CLIP_OR_RADIUS = 1 << 4;
        const EFFECT_LAYER = 1 << 5;
        const CANVAS_CALLBACK = 1 << 6;
        const ANCESTOR_INVALIDATED = 1 << 7;
        const TREE_STRUCTURE = 1 << 8;
        const INITIAL_MOUNT = 1 << 9;
    }
}

/// Cumulative work for one generation of a view.
#[derive(Clone, Debug)]
pub struct NodeRepaintStats {
    pub node: NodeId,
    pub total_repaints: u64,
    pub total_layouts: u64,
    pub path_counts: [u64; 4],
    pub last_frame: u64,
    pub last_path: Option<PaintPath>,
    pub last_reason: RepaintReason,
    pub recent_mask: u64,
}

/// One view's coalesced recording work in a frame.
#[derive(Clone, Debug)]
pub struct FrameRepaintRecord {
    pub node: NodeId,
    pub kind: &'static str,
    pub rect: Rect,
    pub path: PaintPath,
    pub reason: RepaintReason,
    pub picture_id: Option<PictureId>,
    pub command_count: usize,
    pub source: Option<(String, String, u32, u32)>,
}

pub const FRAME_REPAINT_CAP: usize = 256;

/// Bounded details and untruncated counts from one UI record.
#[derive(Clone, Debug)]
pub struct FrameRepaintBatch {
    pub frame_number: u64,
    pub total_repainted_views: usize,
    pub overflow_count: usize,
    pub path_counts: [usize; 4],
    pub entries: Vec<FrameRepaintRecord>,
}

/// Independent controls for the diagnostic scene suffix.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RemoteOverlayConfig {
    pub highlight: Option<NodeId>,
    pub pick_mode: bool,
    pub repaint_rainbow: bool,
    pub layout_scan: bool,
}

/// Latest scene hit while a remote client owns pointer picking.
#[derive(Clone, Debug)]
pub struct PickedViewEvent {
    pub chain: Vec<NodeId>,
    pub x: f32,
    pub y: f32,
    pub final_pick: bool,
}

/// Origin of an error displayed in a debug application.
#[cfg(debug_assertions)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DevErrorCategory {
    Build,
    Linker,
    Native,
    HmrRejected,
    Runtime,
}

/// Error details owned by the UI session and recorded in the existing overlay picture.
#[cfg(debug_assertions)]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DevErrorOverlay {
    pub category: DevErrorCategory,
    pub title: String,
    pub message: String,
    pub location: Option<String>,
    pub stack: Vec<String>,
    pub snippet: Option<String>,
    pub collapsed: bool,
}
