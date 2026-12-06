//! List window, scroll clamp, and the driver state machines.
//!
//! The VM supplies index diffs and binds the slots requested by the driver.

mod controller;
mod driver;
mod prefix;
mod set;
mod window;

#[cfg(feature = "js")]
pub(crate) use driver::PIN_SLOT;
pub use driver::{ListAlign, ListAxis, ListConfigError, ListDiff, ListLayout, ListNodes};
#[cfg(feature = "js")]
pub(crate) use set::DriverIds;
pub use set::{DriverEvent, DriverId, DriverSet, ListBindBatch, ScrollConfig};
#[cfg(feature = "js")]
pub(super) use window::REFRESH_THRESHOLD;
pub(crate) use window::pull_delta;

#[cfg(test)]
mod tests;
