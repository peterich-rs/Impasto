//! Direct invalidation scheduler with FIFO memo queue, dedup flags, and memo-source verification gating.

use super::{DirtyState, NodeKey, ScheduleAction, ScheduleStates, Scheduler};
use crate::reactive::Kind;
use crate::reactive::graph::arena::{recycle_buf, shrink_spare, take_buf};

pub(crate) const FLAG_IN_QUEUE: u8 = 1 << 0;
pub(crate) const FLAG_IN_PENDING: u8 = 1 << 1;
pub(crate) const FLAG_HAS_MEMO_SOURCE: u8 = 1 << 2;

/// Per-node scheduling state for [`DirectFifoScheduler`].
#[derive(Clone, Copy, Debug)]
pub(crate) struct DirectFifoState {
    pub(crate) state: DirtyState,
    pub(crate) flags: u8,
    pub(crate) verified_at: u64,
    pub(crate) updated_at: u64,
}

const _: () = assert!(size_of::<DirectFifoState>() == 24);

#[cfg(test)]
impl DirectFifoState {
    #[inline]
    pub(crate) fn in_queue(&self) -> bool {
        self.flags & FLAG_IN_QUEUE != 0
    }

    #[inline]
    pub(crate) fn in_pending(&self) -> bool {
        self.flags & FLAG_IN_PENDING != 0
    }
}

/// Direct invalidation scheduler with FIFO queue, `FLAG_HAS_MEMO_SOURCE`, and `verify_upstream`.
pub(crate) struct DirectFifoScheduler {
    updates: Option<Vec<NodeKey>>,
    updates_cursor: usize,
    updates_spare: Vec<NodeKey>,
    pub(crate) pending_updates: Vec<(NodeKey, u64)>,
    epoch: u64,
    dirty_active_memos: u32,
    dirty_total_memos: u32,
}

impl DirectFifoScheduler {
    #[inline]
    fn inc_dirty_total(&mut self) {
        debug_assert!(
            self.dirty_total_memos < u32::MAX,
            "dirty_total_memos overflow"
        );
        self.dirty_total_memos += 1;
    }

    #[inline]
    fn inc_dirty_active(&mut self) {
        debug_assert!(
            self.dirty_active_memos < u32::MAX,
            "dirty_active_memos overflow"
        );
        self.dirty_active_memos += 1;
    }

    #[inline]
    fn dec_dirty_total(&mut self) {
        debug_assert!(self.dirty_total_memos > 0, "dirty_total_memos underflow");
        self.dirty_total_memos -= 1;
    }

    #[inline]
    fn dec_dirty_active(&mut self) {
        debug_assert!(self.dirty_active_memos > 0, "dirty_active_memos underflow");
        self.dirty_active_memos -= 1;
    }

    /// Returns `(dirty_total_memos, dirty_active_memos)` for full-scan parity assertions.
    #[cfg(test)]
    #[inline]
    pub(crate) fn dirty_counts(&self) -> (u32, u32) {
        (self.dirty_total_memos, self.dirty_active_memos)
    }
}

impl Scheduler for DirectFifoScheduler {
    type NodeState = DirectFifoState;

    fn new() -> Self {
        Self {
            updates: None,
            updates_cursor: 0,
            updates_spare: Vec::new(),
            pending_updates: Vec::new(),
            epoch: 0,
            dirty_active_memos: 0,
            dirty_total_memos: 0,
        }
    }

    #[inline]
    fn new_node_state(&mut self, kind: Kind, initial_dirty: bool) -> Self::NodeState {
        if kind == Kind::Memo && initial_dirty {
            // Newly allocated nodes start inactive.
            self.inc_dirty_total();
        }
        DirectFifoState {
            state: if initial_dirty {
                DirtyState::Dirty
            } else {
                DirtyState::Clean
            },
            flags: 0,
            verified_at: 0,
            updated_at: 0,
        }
    }

    #[inline]
    fn dirty_state(state: &Self::NodeState) -> DirtyState {
        state.state
    }

    #[inline]
    fn updated_at(state: &Self::NodeState) -> u64 {
        state.updated_at
    }

    #[inline]
    fn set_updated_at(state: &mut Self::NodeState, exec: u64) {
        state.updated_at = exec;
    }

    #[inline]
    fn mark_clean(&mut self, kind: Kind, is_active: bool, state: &mut Self::NodeState) {
        if state.state == DirtyState::Dirty && kind == Kind::Memo {
            self.dec_dirty_total();
            if is_active {
                self.dec_dirty_active();
            }
        }
        state.state = DirtyState::Clean;
        state.flags &= !FLAG_IN_PENDING;
    }

    #[inline]
    fn may_need_verification(&self, state: &Self::NodeState, is_active: bool) -> bool {
        let dirty_count = if is_active {
            self.dirty_active_memos
        } else {
            self.dirty_total_memos
        };
        state.state == DirtyState::Clean
            && (state.flags & FLAG_HAS_MEMO_SOURCE) != 0
            && dirty_count > 0
            && state.verified_at < self.epoch
    }

    #[inline]
    fn may_have_dirty_upstream(
        &self,
        kind: Kind,
        state: &Self::NodeState,
        is_active: bool,
    ) -> bool {
        if (state.flags & FLAG_HAS_MEMO_SOURCE) == 0 {
            return false;
        }
        let dirty_count = if is_active {
            self.dirty_active_memos
        } else {
            self.dirty_total_memos
        };
        let self_dirty = u32::from(kind == Kind::Memo && state.state == DirtyState::Dirty);
        dirty_count > self_dirty
    }

    #[inline]
    fn epoch(&self) -> u64 {
        self.epoch
    }

    #[inline]
    fn bump_epoch(&mut self) {
        self.epoch = self.epoch.wrapping_add(1);
    }

    #[inline]
    fn mark_verified(&self, state: &mut Self::NodeState, checked_epoch: u64) {
        state.verified_at = checked_epoch;
    }

    #[inline]
    fn invalidate(
        &mut self,
        kind: Kind,
        is_active: bool,
        state: &mut Self::NodeState,
    ) -> ScheduleAction {
        if state.state != DirtyState::Dirty {
            state.state = DirtyState::Dirty;
            if kind == Kind::Memo {
                self.inc_dirty_total();
                if is_active {
                    self.inc_dirty_active();
                }
            }
            ScheduleAction::EnqueueOnly
        } else if kind == Kind::Memo && (state.flags & (FLAG_IN_QUEUE | FLAG_IN_PENDING)) == 0 {
            ScheduleAction::EnqueueOnly
        } else {
            ScheduleAction::Ignore
        }
    }

    #[inline]
    fn on_source_tracked(source_kind: Kind, observer_state: &mut Self::NodeState) {
        if source_kind == Kind::Memo {
            observer_state.flags |= FLAG_HAS_MEMO_SOURCE;
        }
    }

    #[inline]
    fn set_has_memo_source(observer_state: &mut Self::NodeState, has_memo_source: bool) {
        if has_memo_source {
            observer_state.flags |= FLAG_HAS_MEMO_SOURCE;
        } else {
            observer_state.flags &= !FLAG_HAS_MEMO_SOURCE;
        }
    }

    #[inline]
    fn has_memo_source(state: &Self::NodeState) -> bool {
        state.flags & FLAG_HAS_MEMO_SOURCE != 0
    }

    #[inline]
    fn on_activation_change(
        &mut self,
        kind: Kind,
        _key: NodeKey,
        now_active: bool,
        state: &mut Self::NodeState,
    ) -> ScheduleAction {
        if kind == Kind::Memo && state.state == DirtyState::Dirty {
            if now_active {
                self.inc_dirty_active();
                if (state.flags & (FLAG_IN_QUEUE | FLAG_IN_PENDING)) == 0 {
                    return ScheduleAction::EnqueueOnly;
                }
            } else {
                self.dec_dirty_active();
            }
        }
        ScheduleAction::Ignore
    }

    #[inline]
    fn on_dispose(
        &mut self,
        kind: Kind,
        _key: NodeKey,
        was_active: bool,
        state: &mut Self::NodeState,
    ) {
        state.flags &= !(FLAG_IN_QUEUE | FLAG_IN_PENDING | FLAG_HAS_MEMO_SOURCE);
        if kind == Kind::Memo && state.state == DirtyState::Dirty {
            self.dec_dirty_total();
            if was_active {
                self.dec_dirty_active();
            }
        }
        state.state = DirtyState::Clean;
    }

    #[inline]
    fn in_round(&self) -> bool {
        self.updates.is_some()
    }

    #[inline]
    fn has_active_work(&self) -> bool {
        self.updates
            .as_ref()
            .is_some_and(|q| self.updates_cursor < q.len())
    }

    #[inline]
    fn has_pending_work(&self) -> bool {
        !self.pending_updates.is_empty()
    }

    fn begin_round<N: ScheduleStates<Self::NodeState> + ?Sized>(&mut self, nodes: &mut N) {
        debug_assert!(self.updates.is_none());
        let mut updates = take_buf(&mut self.updates_spare);
        for (key, run_token) in self.pending_updates.drain(..) {
            if nodes.last_run(key) != Some(run_token) {
                if nodes.get_live_mut(key).is_some() {
                    super::record_skipped_clean();
                } else {
                    super::record_skipped_disposed();
                }
                continue;
            }
            if let Some(state) = nodes.get_live_mut(key) {
                state.flags &= !FLAG_IN_PENDING;
                if state.state == DirtyState::Clean {
                    super::record_skipped_clean();
                    continue;
                }
                if state.flags & FLAG_IN_QUEUE != 0 {
                    super::record_duplicate_queue_entry();
                    continue;
                }
                state.flags |= FLAG_IN_QUEUE;
                updates.push(key);
            } else {
                super::record_skipped_disposed();
            }
        }
        self.updates_cursor = 0;
        self.updates = Some(updates);
    }

    #[inline]
    fn begin_empty_round(&mut self) {
        debug_assert!(self.updates.is_none());
        self.updates_cursor = 0;
        self.updates = Some(take_buf(&mut self.updates_spare));
    }

    #[inline]
    fn enqueue_memo(&mut self, key: NodeKey, run_token: u64, state: &mut Self::NodeState) {
        super::record_queue_attempt();
        if let Some(q) = &mut self.updates {
            if state.flags & FLAG_IN_QUEUE != 0 {
                super::record_duplicate_queue_entry();
                return;
            }
            state.flags |= FLAG_IN_QUEUE;
            super::record_queue_push();
            q.push(key);
        } else {
            if state.flags & FLAG_IN_PENDING != 0 {
                super::record_duplicate_queue_entry();
                return;
            }
            state.flags |= FLAG_IN_PENDING;
            super::record_queue_push();
            self.pending_updates.push((key, run_token));
        }
    }

    #[inline]
    fn pop_next_memo<N: ScheduleStates<Self::NodeState> + ?Sized>(
        &mut self,
        nodes: &mut N,
    ) -> Option<NodeKey> {
        let q = self.updates.as_ref()?;
        let key = q.get(self.updates_cursor).copied()?;
        self.updates_cursor += 1;
        if let Some((state, ..)) = nodes.get_slot_mut(key) {
            state.flags &= !FLAG_IN_QUEUE;
        }
        super::record_queue_pop();
        Some(key)
    }

    #[inline]
    fn finish_round(&mut self) {
        if let Some(q) = self.updates.take() {
            debug_assert!(self.updates_cursor >= q.len());
            self.updates_cursor = 0;
            recycle_buf(&mut self.updates_spare, q);
        }
    }

    fn defer_remaining<N: ScheduleStates<Self::NodeState> + ?Sized>(&mut self, nodes: &mut N) {
        if let Some(mut q) = self.updates.take() {
            let start = self.updates_cursor.min(q.len());
            for key in q.drain(start..) {
                let run_token = nodes.last_run(key);
                match nodes.get_slot_mut(key) {
                    Some((state, _kind, _active, false)) => {
                        state.flags &= !FLAG_IN_QUEUE;
                        if Self::dirty_state(state) != DirtyState::Clean {
                            if state.flags & FLAG_IN_PENDING == 0 {
                                state.flags |= FLAG_IN_PENDING;
                                self.pending_updates.push((key, run_token.unwrap_or(0)));
                            } else {
                                super::record_duplicate_queue_entry();
                            }
                        } else {
                            super::record_skipped_clean();
                        }
                    }
                    Some((state, _kind, _active, true)) => {
                        state.flags &= !FLAG_IN_QUEUE;
                        super::record_skipped_disposed();
                    }
                    None => super::record_skipped_disposed(),
                }
            }
            self.updates_cursor = 0;
            recycle_buf(&mut self.updates_spare, q);
        }
    }

    fn abort_round<N: ScheduleStates<Self::NodeState> + ?Sized>(&mut self, nodes: &mut N) {
        if let Some(updates) = &mut self.updates {
            let start = self.updates_cursor.min(updates.len());
            for key in updates.drain(start..) {
                if let Some((state, ..)) = nodes.get_slot_mut(key) {
                    state.flags &= !FLAG_IN_QUEUE;
                }
            }
            updates.clear();
        } else {
            self.updates = Some(take_buf(&mut self.updates_spare));
        }
        self.updates_cursor = 0;
    }

    fn compact(&mut self) {
        shrink_spare(&mut self.pending_updates);
        shrink_spare(&mut self.updates_spare);
    }

    fn clear_all(&mut self) {
        self.updates = None;
        self.updates_cursor = 0;
        self.updates_spare.clear();
        self.pending_updates.clear();
        self.dirty_active_memos = 0;
        self.dirty_total_memos = 0;
    }
}
