//! The reactive graph and scheduler for signals, memos, effects, owners,
//! and context. A round updates stale owners before their children.
//!
//! The graph is generic over a [`Backend`]: what a value, a computation, an
//! equality, a cleanup and a context frame are, and how the graph is
//! reached. Hosts can use script values and functions or Rust values and
//! closures with the same scheduling and ownership rules.
//!
//! Nodes live in an arena with generations; edges are two-way with back
//! indices, so unlinking is a swap-remove. Nothing here holds a reference
//! to the graph across a call into the backend (a computation, an equality,
//! a cleanup, or freeing a value), which may re-enter the graph: every
//! function takes a [`Backend`] handle and reaches the graph through it with
//! short borrows, and values leave their node before they are freed.

use std::rc::Rc;

/// No node (no listener, no owner).
pub const NONE: u32 = u32::MAX;
/// The owner of nodes made in a root that is never disposed: they are owned
/// by nothing.
pub const UNOWNED: u32 = u32::MAX - 1;
/// The current owner once the owner that was current is disposed while it
/// runs (a listener closing the view it belongs to, then going on): what is
/// made under it is disposed at once, since what it belongs to is gone. Its
/// slot is free to be reused, so the owner is never named by id again.
pub const DISPOSED: u32 = u32::MAX - 2;

/// Whether `owner` names a node (not [`NONE`], [`UNOWNED`] or
/// [`DISPOSED`]).
#[inline]
fn is_node(owner: u32) -> bool {
    owner < DISPOSED
}

/// Runs of computations in one flush before it counts as an infinite loop.
const MAX_RUNS: u64 = 1_000_000;

/// Asynchronous settlement state of a reactive computation node.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum AsyncState {
    /// Synchronously settled (no in-flight async work).
    #[default]
    Ready,
    /// First async load is in flight and no settled value exists yet.
    PendingInitial,
    /// A refresh async load is in flight while keeping the previously settled value.
    PendingRefresh,
}

/// Generation and epoch token passed to [`Backend::call`] for async settlement.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct AsyncToken {
    /// Arena slot index of the computation.
    pub id: u32,
    /// Slot generation when the computation started.
    pub generation: u32,
    /// Monotonic async execution epoch of this node.
    pub epoch: u64,
}

/// Outcome of running a computation via [`Backend::call`].
pub enum CallOutcome<V> {
    /// Computation produced a synchronous value.
    Value(V),
    /// Computation started an async task that will settle via [`resolve_async`] / [`reject_async`].
    Pending,
    /// Computation aborted early because it read an unsettled (`PendingInitial`) upstream node.
    Suspended,
    /// Computation threw a real user error (handled by the backend).
    Failed,
}

/// Outcome of reading a node via [`read_outcome`].
pub enum ReadOutcome<V> {
    /// A value is available (or probing pending state without suspending).
    Value(V),
    /// The node is still in [`AsyncState::PendingInitial`]; caller should suspend.
    Suspended,
}

/// What a node is.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind {
    /// A value that is written.
    Signal,
    /// A value computed from others, cached.
    Memo,
    /// A render effect (runs as soon as possible, before user effects).
    Effect,
    /// A user effect (after the render effects).
    UserEffect,
    /// An effect deferred until the backend paint phase.
    Paint,
    /// An owner that runs nothing.
    Root,
    /// A freed slot.
    Free,
}

/// When a signal or memo counts as changed.
#[derive(Debug)]
pub enum Equals<C> {
    /// The backend's default ([`Backend::same`]).
    Default,
    /// Always (every write notifies).
    Never,
    /// The same truthiness ([`Backend::truthy`]): a condition.
    Truthiness,
    /// The backend's comparison `C` ([`Backend::custom_changed`]).
    Custom(C),
}

/// What a graph stores and runs, and how its functions reach it.
///
/// # Safety
///
/// [`Backend::graph`] returns the graph this handle names, and the
/// implementation guarantees that the graph's functions are its only users
/// while they hold the reference. Duplication, equality and truthiness must
/// never access the graph, directly or indirectly. Borrows end before any
/// backend operation that can access the graph.
#[allow(
    unsafe_code,
    reason = "Backend::graph projects the single-threaded context opaque pointer"
)]
pub unsafe trait Backend: Copy + 'static {
    /// A signal's or memo's value. Owned: [`Backend::dup`] makes another
    /// reference, [`Backend::free`] releases one.
    type Value;
    /// A computation's function.
    type Func;
    /// A custom comparison ([`Equals::Custom`]).
    type Equals;
    /// A function run when its owner runs again or is disposed.
    type Cleanup;
    /// A context frame's content (its key and value); dropping it releases
    /// them.
    type Context;
    /// The backend's own state, kept in the graph ([`Graph::data`]).
    type Data;

    /// The graph.
    ///
    /// # Safety
    ///
    /// The caller holds no other reference to the graph.
    unsafe fn graph<'a>(self) -> &'a mut Graph<Self>;
    /// The value of a node that has none (JS: `undefined`).
    fn empty() -> Self::Value;
    /// Another reference to `v`.
    fn dup(self, v: &Self::Value) -> Self::Value;
    /// Releases `v` (may re-enter the graph).
    fn free(self, v: Self::Value);
    /// Another reference to `f`.
    fn dup_func(self, f: &Self::Func) -> Self::Func;
    /// Releases `f`.
    fn free_func(self, f: Self::Func);
    /// Another reference to `e`.
    fn dup_equals(self, e: &Self::Equals) -> Self::Equals;
    /// Releases `e`.
    fn free_equals(self, e: Self::Equals);
    /// Runs computation `f` with its previous value (owned) and an [`AsyncToken`]
    /// for async settlement.
    fn call(self, f: &Self::Func, prev: Self::Value, token: AsyncToken)
    -> CallOutcome<Self::Value>;
    /// Notifies the backend whenever a computation enters or leaves the suspended state.
    #[inline]
    fn on_suspend_change(self, _id: u32, _generation: u32, _suspended: bool) {}
    /// Invoked outside any graph borrow after node `(id, generation)` finishes disposal.
    #[inline]
    fn on_node_disposed(self, _id: u32, _generation: u32) {}
    /// Whether `a` and `b` are the same under [`Equals::Default`] (runs no
    /// user code).
    fn same(self, a: &Self::Value, b: &Self::Value) -> bool;
    /// `v`'s truthiness, for [`Equals::Truthiness`] (runs no user code).
    fn truthy(self, v: &Self::Value) -> bool;
    /// Whether `next` counts as a change from `prev` (owned) under `e`.
    fn custom_changed(self, e: &Self::Equals, prev: Self::Value, next: &Self::Value) -> bool;
    /// Runs and releases cleanup `f`.
    fn run_cleanup(self, f: Self::Cleanup);
    /// Releases cleanup `f` without running it (a teardown).
    fn free_cleanup(self, f: Self::Cleanup);
    /// A flush ran away (an effect keeps changing what it reads): keep the
    /// error to report.
    fn runaway(self);
    /// Whether a flush should stop before running the next computation.
    #[inline]
    fn should_abort(self) -> bool {
        false
    }
    /// Notifies the backend that pending updates or effects need a [`flush`].
    /// Called outside any borrow of the graph, at most once until [`flush`] starts.
    #[inline]
    fn schedule_flush(self) {}
}

/// A context frame set by a provider, and the frame it shadows.
pub struct Frame<H: Backend> {
    /// The frame it shadows.
    pub parent: Option<Rc<Frame<H>>>,
    /// Its key and value.
    pub data: H::Context,
}

/// Compact bitflags for per-node lifecycle and async state.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub(crate) struct NodeFlags(u16);

impl NodeFlags {
    pub(crate) const EMPTY: Self = Self(0);
    /// Something outside the graph names the node (a JS object, a Rust
    /// handle): its slot is freed when that goes ([`Graph::drop_handle`]).
    pub(crate) const HANDLE: u16 = 1 << 0;
    /// Disposed: runs no more (a memo keeps its value for its handle).
    pub(crate) const DISPOSED: u16 = 1 << 1;
    /// Being disposed (what it owns goes, its cleanups run): until that
    /// ends, the node is the graph's, not its handle's.
    pub(crate) const DISPOSING: u16 = 1 << 2;
    /// Last run of this memo failed; orthogonal to `state` so upstream
    /// invalidation still propagates through it while direct reads retry.
    pub(crate) const FAILED: u16 = 1 << 3;
    /// A root or native handle can outlive the run that obtained its owner.
    pub(crate) const OWNER_EXPORTED: u16 = 1 << 4;
    /// Whether this computation has ever produced a settled value.
    pub(crate) const HAS_SETTLED: u16 = 1 << 5;
    /// Whether this computation called [`probe_pending`] on its last run.
    pub(crate) const TRACKS_PENDING: u16 = 1 << 6;
    /// Whether this computation is currently suspended waiting on an unsettled upstream.
    pub(crate) const SUSPENDED: u16 = 1 << 7;
    /// Whether this node is currently on an active `verify_upstream` DFS path.
    pub(crate) const VERIFYING: u16 = 1 << 8;

    #[inline]
    pub(crate) const fn has(self, bit: u16) -> bool {
        self.0 & bit != 0
    }

    #[inline]
    pub(crate) fn set(&mut self, bit: u16, value: bool) {
        if value {
            self.0 |= bit;
        } else {
            self.0 &= !bit;
        }
    }

    #[inline]
    pub(crate) fn swap(&mut self, bit: u16, value: bool) -> bool {
        let prev = self.has(bit);
        self.set(bit, value);
        prev
    }
}

struct Node<H: Backend> {
    kind: Kind,
    /// Bumped when the slot is reused: handles of the old node go stale.
    generation: u32,
    sched: <ActiveScheduler as Scheduler>::NodeState,
    value: H::Value,
    func: Option<H::Func>,
    equals: Equals<H::Equals>,
    edges: <ActiveEdges as DependencyStorage>::NodeEdges,
    /// The owner (for a root, the one it was made under: context and
    /// `runTop` look through it, but it does not own the root).
    owner: u32,
    /// The owner's generation when the node was made under it. A root
    /// outlives the owner it was made under (that owner does not own it):
    /// once the owner is freed its slot may name another node, which the
    /// root must not take for its owner in `runTop` ([`Graph::owner_of`]).
    owner_generation: u32,
    owned: Vec<u32>,
    cleanups: Vec<H::Cleanup>,
    context: Option<Rc<Frame<H>>>,
    /// Compact lifecycle and async bitflags.
    flags: NodeFlags,
    /// Asynchronous settlement state of this node.
    async_state: AsyncState,
    /// Monotonic run token of the latest started execution of this node.
    last_run: u64,
    /// Number of active downstream observer edges keeping this node alive for push updates.
    active_observers: u32,
    /// Explicit external keep-alive pin count (e.g. selector drivers).
    active_pins: u32,
    /// Monotonic per-node epoch used to discard superseded async settlements.
    async_epoch: u64,
    /// Traversal visit stamp packed as `(epoch << 1) | result_bit` used with [`Graph::visit_epoch`].
    visited_epoch: u32,
}

impl<H: Backend> Node<H> {
    fn new(kind: Kind, generation: u32, sched: <ActiveScheduler as Scheduler>::NodeState) -> Self {
        Node {
            kind,
            generation,
            sched,
            value: H::empty(),
            func: None,
            equals: Equals::Default,
            edges: ActiveEdges::new_node_edges(),
            owner: NONE,
            owner_generation: 0,
            owned: Vec::new(),
            cleanups: Vec::new(),
            context: None,
            flags: NodeFlags::EMPTY,
            async_state: AsyncState::Ready,
            last_run: 0,
            active_observers: 0,
            active_pins: 0,
            async_epoch: 0,
            visited_epoch: 0,
        }
    }

    #[inline]
    pub(crate) fn has_handle(&self) -> bool {
        self.flags.has(NodeFlags::HANDLE)
    }

    #[inline]
    pub(crate) fn set_handle(&mut self, value: bool) {
        self.flags.set(NodeFlags::HANDLE, value);
    }

    #[inline]
    pub(crate) fn is_disposed(&self) -> bool {
        self.flags.has(NodeFlags::DISPOSED)
    }

    #[inline]
    pub(crate) fn set_disposed(&mut self, value: bool) {
        self.flags.set(NodeFlags::DISPOSED, value);
    }

    #[inline]
    pub(crate) fn is_disposing(&self) -> bool {
        self.flags.has(NodeFlags::DISPOSING)
    }

    #[inline]
    pub(crate) fn set_disposing(&mut self, value: bool) {
        self.flags.set(NodeFlags::DISPOSING, value);
    }

    #[inline]
    pub(crate) fn is_failed(&self) -> bool {
        self.flags.has(NodeFlags::FAILED)
    }

    #[inline]
    pub(crate) fn set_failed(&mut self, value: bool) {
        self.flags.set(NodeFlags::FAILED, value);
    }

    #[inline]
    pub(crate) fn is_owner_exported(&self) -> bool {
        self.flags.has(NodeFlags::OWNER_EXPORTED)
    }

    #[inline]
    pub(crate) fn set_owner_exported(&mut self, value: bool) {
        self.flags.set(NodeFlags::OWNER_EXPORTED, value);
    }

    #[inline]
    pub(crate) fn has_settled(&self) -> bool {
        self.flags.has(NodeFlags::HAS_SETTLED)
    }

    #[inline]
    pub(crate) fn set_has_settled(&mut self, value: bool) {
        self.flags.set(NodeFlags::HAS_SETTLED, value);
    }

    #[inline]
    pub(crate) fn swap_has_settled(&mut self, value: bool) -> bool {
        self.flags.swap(NodeFlags::HAS_SETTLED, value)
    }

    #[inline]
    pub(crate) fn tracks_pending(&self) -> bool {
        self.flags.has(NodeFlags::TRACKS_PENDING)
    }

    #[inline]
    pub(crate) fn swap_suspended(&mut self, value: bool) -> bool {
        self.flags.swap(NodeFlags::SUSPENDED, value)
    }

    #[inline]
    pub(crate) fn is_verifying(&self) -> bool {
        self.flags.has(NodeFlags::VERIFYING)
    }

    #[inline]
    pub(crate) fn set_verifying(&mut self, value: bool) {
        self.flags.set(NodeFlags::VERIFYING, value);
    }

    #[cfg(test)]
    #[inline]
    pub(crate) fn dirty_state(&self) -> DirtyState {
        ActiveScheduler::dirty_state(&self.sched)
    }

    fn is_computation(&self) -> bool {
        matches!(
            self.kind,
            Kind::Memo | Kind::Effect | Kind::UserEffect | Kind::Paint
        )
    }

    #[inline]
    fn is_sink(&self) -> bool {
        matches!(self.kind, Kind::Effect | Kind::UserEffect | Kind::Paint)
    }

    #[inline]
    fn is_active(&self) -> bool {
        !self.is_disposed() && (self.is_sink() || self.active_observers > 0 || self.active_pins > 0)
    }
}

/// What a freed node held, released by [`Held::free`] once the graph is no
/// longer borrowed.
#[must_use]
pub struct Held<H: Backend> {
    /// The node's owned value.
    pub value: H::Value,
    /// The node's owned computation, if present.
    pub func: Option<H::Func>,
    /// The node's owned comparator, if custom.
    pub equals: Option<H::Equals>,
    /// The context held by the node.
    pub context: Option<Rc<Frame<H>>>,
}

impl<H: Backend> Held<H> {
    /// Releases what the node held.
    pub fn free(self, h: H) {
        h.free(self.value);
        if let Some(f) = self.func {
            h.free_func(f);
        }
        if let Some(e) = self.equals {
            h.free_equals(e);
        }
        drop(self.context);
    }
}

/// The owner or listener that was current before a run
/// ([`Graph::enter_owner`]), with its generation and run token.
#[derive(Clone, Copy, Debug)]
pub struct SavedOwner {
    id: u32,
    generation: u32,
    last_run: u64,
}

/// Per-propagation cache state for [`Graph::is_logically_active`].
#[derive(Clone, Copy, Debug)]
enum LogicalCache {
    Inactive,
    Armed,
    Active(u32),
}

/// The nodes and the scheduler's state.
pub struct Graph<H: Backend> {
    nodes: Vec<Node<H>>,
    free: Vec<u32>,
    listener: u32,
    owner: u32,
    scheduler: ActiveScheduler,
    edges: ActiveEdges,
    /// Effects to run in this round (`None`: not collecting effects).
    effects: Option<Vec<NodeKey>>,
    /// Queued effects waiting for the next [`flush`].
    pending_effects: Vec<NodeKey>,
    /// Update work waiting for an ancestor to settle in the paint phase.
    paint_deferred: Vec<(u32, u32)>,
    paints: Vec<(u32, u32)>,
    paint_nodes: u32,
    painting: bool,
    paint_blocked: bool,
    /// Scratch stack for non-recursive `activate_upstream` / `deactivate_upstream` / `pin_active` / `unpin_active`.
    activation_stack: Vec<u32>,
    /// Recycled buffers for hot effect/traversal/paint paths.
    effects_spare: Vec<NodeKey>,
    effects_batch_spare: Vec<NodeKey>,
    upstream_stack_spare: Vec<graph::UpstreamFrame>,
    paints_spare: Vec<(u32, u32)>,
    ancestors_spare: Vec<(u32, u32)>,
    paint_to_verify_spare: Vec<(u32, u32)>,
    /// Whether [`Backend::schedule_flush`] was already notified for the current pending work.
    flush_scheduled: bool,
    /// Non-empty outer flushes completed since the last [`Graph::take_flush_count`].
    flushes: u32,
    exec: u64,
    runs: u64,
    /// Monotonic per-run counter used to ignore superseded failure rollbacks.
    run_seq: u64,
    /// The generation a slot added at the end starts at: above every
    /// generation of the slots [`Graph::compact`] dropped, so a handle of a
    /// dropped node never names the node made in its place.
    floor: u32,
    /// Roots disposed with an owner other than the one they were made
    /// under, by that owner, each with its generation ([`dispose_with`]).
    companions: rustc_hash::FxHashMap<u32, Vec<(u32, u32)>>,
    /// Active [`probe_pending`] state (`Some(saw_pending)` while probing).
    pending_probe: Option<bool>,
    /// Number of active [`TrackingGuard`] frames with potential unconfirmed tails.
    tracking_depth: u32,
    /// Exact count of `Kind::Memo` edges currently sitting in unconfirmed tracking tails.
    speculative_memo_edges: u32,
    /// Monotonic 31-bit stamp for zero-allocation graph traversals.
    visit_epoch: u32,
    /// Exact count of nodes whose `async_state != AsyncState::Ready`.
    pending_async_nodes: u32,
    /// Exact count of nodes whose `TRACKS_PENDING` flag is set.
    pending_trackers: u32,
    /// Reusable DFS stack for zero-allocation subgraph traversals.
    dfs_stack: Vec<u32>,
    /// Scratch buffer for removed source IDs needing `deactivate_upstream` after `finish_tracking`.
    removed_sources_spare: Vec<u32>,
    /// Reusable buffer for two-phase `notify_pending_observers` invalidations.
    pending_wake_buf: Vec<u32>,
    /// Per-propagation memoization state for `has_logical_active_sink`.
    logical_cache: LogicalCache,
    /// Scratch stack of `(node_id, observer_cursor)` for iterative post-order `has_logical_active_sink`.
    logical_stack: Vec<(u32, <ActiveEdges as DependencyStorage>::ObserverCursor)>,
    /// The backend's own state.
    pub data: H::Data,
}

mod graph;

#[cfg(test)]
use graph::DirtyState;
use graph::{ActiveEdges, ActiveScheduler, DependencyStorage, NodeKey, Scheduler};

pub use graph::{
    dispose, dispose_owner, dispose_with, effect, ensure_current, flush, flush_with,
    is_dependency_invalidated, is_owner_live, memo, paint_effect, probe_pending,
    propagate_async_error, read, read_outcome, reject_async, render_binding, resolve_async,
    rollback_computation, run_paints, run_updates, untracked, update_computation, with_owner,
    with_root, with_root_under, write,
};

#[cfg(test)]
use graph::g;

#[cfg(test)]
mod tests;
