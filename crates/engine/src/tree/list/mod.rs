//! List window, scroll clamp, and the driver state machines.
//!
//! The VM supplies index diffs and binds the slots requested by the driver.

mod driver;
mod layout_engine;
mod prefix;
mod set;
mod window;

#[doc(hidden)]
pub use driver::PIN_SLOT;
pub use driver::{
    ListAlign, ListAnimationConfig, ListAxis, ListConfigError, ListDiff, ListLayout,
    ListLayoutMode, ListNodes, ListRangeUpdate, ListSeparator, ListSlotBind, ListTypePatch,
    ListViewabilityConfig, ListViewabilityUpdate,
};
#[cfg(feature = "test-support")]
#[doc(hidden)]
pub use prefix::PrefixHeights;
#[doc(hidden)]
pub use set::DriverIds;
pub use set::{DriverEvent, DriverId, DriverSet, ListBindBatch};
pub(super) use window::REFRESH_THRESHOLD;
pub(crate) use window::pull_delta;

#[cfg(test)]
mod tests;
