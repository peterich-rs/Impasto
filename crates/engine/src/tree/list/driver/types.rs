use crate::scene::CompositorTrackId;
use crate::tree::{NodeId, Tree};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum ListAxis {
    #[default]
    Vertical,
    Horizontal,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ListAlign {
    #[default]
    Start,
    Center,
    End,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ListLayoutMode {
    #[default]
    Linear,
    Masonry,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ListSeparator {
    pub thickness: f32,
    pub color: [u8; 4],
    pub inset_start: f32,
    pub inset_end: f32,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ListLayout {
    pub axis: ListAxis,
    pub columns: std::num::NonZeroU16,
    pub main_gap: f32,
    pub cross_gap: f32,
    pub rtl: bool,
    pub follow_end: bool,
    pub header_extent: f32,
    pub footer_extent: f32,
    pub mode: ListLayoutMode,
    pub inverted: bool,
    pub snap_to_item: Option<ListAlign>,
    pub separator: Option<ListSeparator>,
}

impl ListLayout {
    #[doc(hidden)]
    pub fn validate(self) -> Result<(), ListConfigError> {
        if !self.main_gap.is_finite()
            || self.main_gap < 0.0
            || !self.cross_gap.is_finite()
            || self.cross_gap < 0.0
        {
            return Err(ListConfigError::InvalidGap);
        }
        if !self.header_extent.is_finite()
            || self.header_extent < 0.0
            || !self.footer_extent.is_finite()
            || self.footer_extent < 0.0
        {
            return Err(ListConfigError::InvalidExtent);
        }
        if let Some(sep) = self.separator
            && (!sep.thickness.is_finite()
                || sep.thickness < 0.0
                || !sep.inset_start.is_finite()
                || sep.inset_start < 0.0
                || !sep.inset_end.is_finite()
                || sep.inset_end < 0.0)
        {
            return Err(ListConfigError::InvalidExtent);
        }
        Ok(())
    }
}

impl Default for ListLayout {
    fn default() -> Self {
        Self {
            axis: ListAxis::Vertical,
            columns: std::num::NonZeroU16::MIN,
            main_gap: 0.0,
            cross_gap: 0.0,
            rtl: false,
            follow_end: false,
            header_extent: 0.0,
            footer_extent: 0.0,
            mode: ListLayoutMode::Linear,
            inverted: false,
            snap_to_item: None,
            separator: None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ListConfigError {
    InvalidGap,
    InvalidExtent,
}

impl ListAxis {
    pub(super) fn for_viewport(tree: &Tree, viewport: NodeId) -> Self {
        if crate::tree::scroll::axis_of(&tree.store, viewport)
            == crate::motion::ScrollAxis::Horizontal
        {
            Self::Horizontal
        } else {
            Self::Vertical
        }
    }

    pub(in crate::tree::list) fn dimensions(self, x: f32, y: f32) -> (f32, f32) {
        match self {
            Self::Vertical => (y, x),
            Self::Horizontal => (x, y),
        }
    }
}

#[derive(Clone, Copy, Debug, Default)]
pub struct ListNodes {
    pub viewport: Option<NodeId>,
    pub content: Option<NodeId>,
    pub header: Option<NodeId>,
    pub footer: Option<NodeId>,
    pub empty: Option<NodeId>,
    pub pin: Option<NodeId>,
    pub v_thumb: Option<NodeId>,
    pub h_thumb: Option<NodeId>,
}

/// References the previous item order without crossing into the VM's key representation.
#[derive(Debug)]
pub enum ListDiff {
    Splice {
        at: u32,
        removed: u32,
        added: u32,
        new_len: u32,
    },
    /// One old index per new item. `u32::MAX` denotes a new item.
    Map { old_indices: Vec<u32> },
    /// O(1) single-item reorder.
    Move { from: u32, to: u32 },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ListTypePatch {
    Splice {
        at: u32,
        removed: u32,
        added: Vec<u16>,
    },
    Set {
        index: u32,
        type_id: u16,
    },
    Move {
        from: u32,
        to: u32,
    },
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ListAnimationConfig {
    pub enabled: bool,
    pub stiffness: f32,
    pub damping: f32,
    pub insert: bool,
    pub remove: bool,
    pub move_items: bool,
}

impl Default for ListAnimationConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            stiffness: 300.0,
            damping: 28.0,
            insert: true,
            remove: true,
            move_items: true,
        }
    }
}

pub(super) struct DyingSlot {
    pub(super) slot: u32,
    pub(super) node: NodeId,
    pub(super) type_id: u16,
    pub(super) x: f32,
    pub(super) y: f32,
    pub(super) track: CompositorTrackId,
}

pub(super) const SCROLL_TO_PASSES: u8 = 8;
pub const PIN_SLOT: u32 = u32::MAX;
pub const DEFAULT_MAX_POOL_PER_TYPE: u16 = 16;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ListSlotBind {
    pub slot: u32,
    pub index: i32,
    pub type_id: u16,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ListRangeUpdate {
    pub visible: std::ops::Range<u32>,
    pub mounted: std::ops::Range<u32>,
    pub prefetch: std::ops::Range<u32>,
    pub direction: i8,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ListViewabilityConfig {
    pub item_visible_percent_threshold: f32,
    pub minimum_view_time_ms: f64,
    pub wait_for_interaction: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ListViewabilityUpdate {
    pub viewable: Vec<u32>,
    pub entered: Vec<u32>,
    pub exited: Vec<u32>,
}

#[derive(Default)]
pub(super) struct Slot {
    pub(super) node: Option<NodeId>,
    pub(super) index: Option<u32>,
    pub(super) rendered: Option<u32>,
    pub(super) type_id: u16,
    pub(super) retired: bool,
}

impl Slot {
    pub(super) fn bound(&self) -> Option<(u32, NodeId)> {
        let index = self.index?;
        (self.rendered == Some(index)).then_some((index, self.node?))
    }
}

pub(super) struct PendingScrollToIndex {
    pub(super) index: u32,
    pub(super) align: ListAlign,
    pub(super) animated: bool,
    pub(super) passes_left: u8,
}
