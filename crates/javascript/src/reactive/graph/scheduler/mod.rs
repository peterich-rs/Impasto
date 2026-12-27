//! Scheduler trait, node scheduling state projection, and active scheduler alias.

use crate::reactive::{Kind, Node};

mod direct_fifo;

/// Active scheduler implementation.
pub(crate) type ActiveScheduler = direct_fifo::DirectFifoScheduler;

/// Generation-tagged handle to a node slot inside [`Graph::nodes`](crate::reactive::Graph).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) struct NodeKey {
    pub(crate) id: u32,
    pub(crate) generation: u32,
}

impl NodeKey {
    #[inline]
    pub(crate) fn new(id: u32, generation: u32) -> Self {
        Self { id, generation }
    }
}

/// Dirty state of a reactive computation node.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[repr(u8)]
pub(crate) enum DirtyState {
    Clean = 0,
    /// Direct dependency changed.
    Dirty = 1,
}

/// Follow-up action requested by the scheduler after a state transition.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum ScheduleAction {
    Ignore,
    EnqueueOnly,
}

/// Slice projection over node scheduling states so `Scheduler` never borrows `Graph<H>`.
pub(crate) trait ScheduleStates<S> {
    fn get_live_mut(&mut self, key: NodeKey) -> Option<&mut S>;

    /// Returns `(state, kind, is_active, is_disposed)` for `defer_remaining` / `abort_round`.
    fn get_slot_mut(&mut self, key: NodeKey) -> Option<(&mut S, Kind, bool, bool)>;

    /// Returns the node's monotonic `last_run` token if `key` names a live, undisposed slot.
    fn last_run(&self, key: NodeKey) -> Option<u64>;
}

impl<H: crate::reactive::Backend> ScheduleStates<<ActiveScheduler as Scheduler>::NodeState>
    for [Node<H>]
{
    #[inline]
    fn get_live_mut(
        &mut self,
        key: NodeKey,
    ) -> Option<&mut <ActiveScheduler as Scheduler>::NodeState> {
        let n = self.get_mut(key.id as usize)?;
        (n.generation == key.generation && n.kind != Kind::Free && !n.is_disposed())
            .then_some(&mut n.sched)
    }

    #[inline]
    fn get_slot_mut(
        &mut self,
        key: NodeKey,
    ) -> Option<(
        &mut <ActiveScheduler as Scheduler>::NodeState,
        Kind,
        bool,
        bool,
    )> {
        let n = self.get_mut(key.id as usize)?;
        if n.generation == key.generation && n.kind != Kind::Free {
            let active = n.is_active();
            let disposed = n.is_disposed();
            let kind = n.kind;
            Some((&mut n.sched, kind, active, disposed))
        } else {
            None
        }
    }

    #[inline]
    fn last_run(&self, key: NodeKey) -> Option<u64> {
        let n = self.get(key.id as usize)?;
        (n.generation == key.generation && n.kind != Kind::Free && !n.is_disposed())
            .then_some(n.last_run)
    }
}

/// Orthogonal invalidation policy and memo update queue interface.
pub(crate) trait Scheduler {
    type NodeState: Copy;

    fn new() -> Self;

    // ── A. Node lifecycle & state queries (InvalidationPolicy) ─────────────
    fn new_node_state(&mut self, kind: Kind, initial_dirty: bool) -> Self::NodeState;
    fn dirty_state(state: &Self::NodeState) -> DirtyState;
    fn updated_at(state: &Self::NodeState) -> u64;
    fn set_updated_at(state: &mut Self::NodeState, exec: u64);
    fn mark_clean(&mut self, kind: Kind, is_active: bool, state: &mut Self::NodeState);

    /// Conservative O(1) check for whether a clean memo may need upstream verification.
    fn may_need_verification(&self, state: &Self::NodeState, is_active: bool) -> bool;

    /// Conservative O(1) check for whether a computation may have any *other* dirty upstream memo.
    fn may_have_dirty_upstream(&self, kind: Kind, state: &Self::NodeState, is_active: bool)
    -> bool;

    fn epoch(&self) -> u64;
    fn bump_epoch(&mut self);
    fn mark_verified(&self, state: &mut Self::NodeState, checked_epoch: u64);

    fn invalidate(
        &mut self,
        kind: Kind,
        is_active: bool,
        state: &mut Self::NodeState,
    ) -> ScheduleAction;

    /// Records that `observer` tracked a source edge of kind `source_kind`.
    fn on_source_tracked(source_kind: Kind, observer_state: &mut Self::NodeState);

    /// Updates cached memo-source presence on `observer` after tracking settles.
    fn set_has_memo_source(observer_state: &mut Self::NodeState, has_memo_source: bool);

    /// Fast O(1) hint for whether `observer` may have any `Kind::Memo` source.
    fn has_memo_source(state: &Self::NodeState) -> bool;

    fn on_activation_change(
        &mut self,
        kind: Kind,
        key: NodeKey,
        now_active: bool,
        state: &mut Self::NodeState,
    ) -> ScheduleAction;

    fn on_dispose(
        &mut self,
        kind: Kind,
        key: NodeKey,
        was_active: bool,
        state: &mut Self::NodeState,
    );

    // ── B. Update round & memo queue lifecycle (UpdateQueue) ───────────────
    /// Whether an active memo round is currently open (remains `true` while a computation runs).
    fn in_round(&self) -> bool;
    fn has_active_work(&self) -> bool;
    fn has_pending_work(&self) -> bool;

    /// Opens a memo round by draining `pending_updates`.
    fn begin_round<N: ScheduleStates<Self::NodeState> + ?Sized>(&mut self, nodes: &mut N);
    /// Opens an empty active memo round (e.g. while executing an effect batch).
    fn begin_empty_round(&mut self);
    fn enqueue_memo(&mut self, key: NodeKey, run_token: u64, state: &mut Self::NodeState);
    fn pop_next_memo<N: ScheduleStates<Self::NodeState> + ?Sized>(
        &mut self,
        nodes: &mut N,
    ) -> Option<NodeKey>;
    /// Closes the current memo round and recycles its buffer.
    fn finish_round(&mut self);
    /// Returns remaining live dirty memos to `pending_updates` and closes the current round.
    fn defer_remaining<N: ScheduleStates<Self::NodeState> + ?Sized>(&mut self, nodes: &mut N);
    /// Clears the current round queue on runaway abort while keeping `in_round` for outer cleanup.
    fn abort_round<N: ScheduleStates<Self::NodeState> + ?Sized>(&mut self, nodes: &mut N);

    fn compact(&mut self);
    fn clear_all(&mut self);
}

/// Per-thread scheduler queue and verification telemetry (test builds only).
#[cfg(test)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct SchedStats {
    pub(crate) queue_attempts: u64,
    pub(crate) queue_pushes: u64,
    pub(crate) queue_pops: u64,
    pub(crate) skipped_clean: u64,
    pub(crate) skipped_disposed: u64,
    pub(crate) duplicate_queue_entries: u64,
    pub(crate) upstream_checks: u64,
    pub(crate) memo_invalidations: u64,
    pub(crate) memo_recomputations: u64,
    pub(crate) memo_value_changed: u64,
    pub(crate) memo_value_unchanged: u64,
    pub(crate) downstream_fanout: u64,
    pub(crate) skipped_downstream_nodes: u64,
}

#[cfg(test)]
thread_local! {
    static SCHED_STATS: std::cell::Cell<SchedStats> = const {
        std::cell::Cell::new(SchedStats {
            queue_attempts: 0,
            queue_pushes: 0,
            queue_pops: 0,
            skipped_clean: 0,
            skipped_disposed: 0,
            duplicate_queue_entries: 0,
            upstream_checks: 0,
            memo_invalidations: 0,
            memo_recomputations: 0,
            memo_value_changed: 0,
            memo_value_unchanged: 0,
            downstream_fanout: 0,
            skipped_downstream_nodes: 0,
        })
    };
}

#[cfg(test)]
pub(crate) fn reset_sched_stats() {
    SCHED_STATS.with(|s| s.set(SchedStats::default()));
}

#[cfg(test)]
pub(crate) fn sched_stats() -> SchedStats {
    SCHED_STATS.with(std::cell::Cell::get)
}

#[inline]
pub(crate) fn record_queue_attempt() {
    #[cfg(test)]
    SCHED_STATS.with(|s| {
        let mut st = s.get();
        st.queue_attempts += 1;
        s.set(st);
    });
}

#[inline]
pub(crate) fn record_queue_push() {
    #[cfg(test)]
    SCHED_STATS.with(|s| {
        let mut st = s.get();
        st.queue_pushes += 1;
        s.set(st);
    });
}

#[inline]
pub(crate) fn record_queue_pop() {
    #[cfg(test)]
    SCHED_STATS.with(|s| {
        let mut st = s.get();
        st.queue_pops += 1;
        s.set(st);
    });
}

#[inline]
pub(crate) fn record_skipped_clean() {
    #[cfg(test)]
    SCHED_STATS.with(|s| {
        let mut st = s.get();
        st.skipped_clean += 1;
        s.set(st);
    });
}

#[inline]
pub(crate) fn record_skipped_disposed() {
    #[cfg(test)]
    SCHED_STATS.with(|s| {
        let mut st = s.get();
        st.skipped_disposed += 1;
        s.set(st);
    });
}

#[inline]
pub(crate) fn record_duplicate_queue_entry() {
    #[cfg(test)]
    SCHED_STATS.with(|s| {
        let mut st = s.get();
        st.duplicate_queue_entries += 1;
        s.set(st);
    });
}

#[inline]
pub(crate) fn record_upstream_check() {
    #[cfg(test)]
    SCHED_STATS.with(|s| {
        let mut st = s.get();
        st.upstream_checks += 1;
        s.set(st);
    });
}

#[inline]
pub(crate) fn record_memo_invalidation() {
    #[cfg(test)]
    SCHED_STATS.with(|s| {
        let mut st = s.get();
        st.memo_invalidations += 1;
        s.set(st);
    });
}

#[cfg(test)]
#[inline]
pub(crate) fn record_memo_recomputation() {
    SCHED_STATS.with(|s| {
        let mut st = s.get();
        st.memo_recomputations += 1;
        s.set(st);
    });
}

#[cfg(test)]
#[inline]
pub(crate) fn record_memo_value_changed() {
    SCHED_STATS.with(|s| {
        let mut st = s.get();
        st.memo_value_changed += 1;
        s.set(st);
    });
}

#[cfg(test)]
#[inline]
pub(crate) fn record_memo_value_unchanged() {
    SCHED_STATS.with(|s| {
        let mut st = s.get();
        st.memo_value_unchanged += 1;
        s.set(st);
    });
}

#[inline]
pub(crate) fn record_downstream_fanout(_count: u64) {
    #[cfg(test)]
    SCHED_STATS.with(|s| {
        let mut st = s.get();
        st.downstream_fanout += _count;
        s.set(st);
    });
}

#[cfg(test)]
#[inline]
pub(crate) fn record_skipped_downstream_nodes(count: u64) {
    SCHED_STATS.with(|s| {
        let mut st = s.get();
        st.skipped_downstream_nodes += count;
        s.set(st);
    });
}
