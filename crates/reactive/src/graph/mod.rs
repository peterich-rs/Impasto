//! Graph arena, scheduler, async operations, and owner lifecycle submodules.

use crate::*;

mod arena;
mod async_ops;
mod owner;
mod schedule;

pub(crate) use arena::g;
use owner::*;
use schedule::*;

pub use async_ops::{
    ensure_current, probe_pending, propagate_async_error, read, read_outcome, reject_async,
    resolve_async, write,
};
pub use owner::{
    dispose, dispose_owner, dispose_with, effect, flush, flush_with, is_owner_live, memo,
    paint_effect, render_binding, rollback_computation, run_paints, untracked, with_owner,
    with_root, with_root_under,
};
pub use schedule::{run_updates, update_computation};
