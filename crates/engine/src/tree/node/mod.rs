//! Node identity, gesture names, and the private SoA node payload.

mod arena;
mod geom;
mod payload;
mod types;
mod view;

pub(in crate::tree) use arena::{
    EulerSpan, NodeArena, NodePresenceFlags, SlotIdx, TopoFlags, TopoSlot,
};
pub(in crate::tree) use geom::TransformGeom;
pub(in crate::tree) use payload::{
    CompiledClipPath, Content, ImagePayload, Kind, LayoutFlags, PaintFlags, PaintProps, TextPayload,
};
pub use types::{
    Alignment, AxisSize, BoxEdge, Discarded, DragClaim, Edges, FocusDirection, Gesture, GridLine,
    Inset, Justify, PanelAlign, RowCrossAlign, ScrollChainMode, ScrollEdge, SubtreeSpace,
    TrackSize,
};
pub(in crate::tree) use view::{NodeMut, NodeRef};
