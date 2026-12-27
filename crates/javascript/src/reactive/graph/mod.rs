//! Graph arena, edges, activation, propagation, scheduler, rounds, computation, paint, async, and owner submodules.

use crate::reactive::*;

mod activation;
mod arena;
mod async_ops;
mod computation;
mod edges;
mod owner;
mod paint;
mod propagation;
mod round;
pub(crate) mod scheduler;

#[cfg(test)]
pub(crate) use activation::{ACTIVATION_VISITS, LOGICAL_ACTIVATION_VISITS};
pub(crate) use arena::g;
use async_ops::write_value;
use computation::{RunCause, update_computation_with_cause};
#[cfg(test)]
pub(crate) use edges::TrackResult;
pub(crate) use edges::{ActiveEdges, DependencyStorage, SingleSource};
use owner::*;
use propagation::{notify_all_observers, notify_pending_observers, propagate_direct_change};
pub(crate) use round::UpstreamFrame;
use round::prepare_dirty_upstream;
#[cfg(test)]
pub(crate) use round::verify_upstream;
#[cfg(not(test))]
use round::verify_upstream;
pub(crate) use scheduler::{ActiveScheduler, DirtyState, NodeKey, ScheduleAction, Scheduler};

pub use async_ops::{
    ensure_current, is_dependency_invalidated, probe_pending, propagate_async_error, read,
    read_outcome, reject_async, resolve_async, write,
};
pub use computation::update_computation;
pub use owner::{
    dispose, dispose_owner, dispose_with, effect, is_owner_live, memo, render_binding,
    rollback_computation, untracked, with_owner, with_root, with_root_under,
};
pub use paint::{paint_effect, run_paints};
pub use round::{flush, flush_with, run_updates};
