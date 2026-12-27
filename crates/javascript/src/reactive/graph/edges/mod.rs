//! Dependency edge storage trait, node slice projection, active backend alias, and Graph helpers.

use super::*;
use crate::reactive::graph::arena::{recycle_buf, take_buf};

pub(crate) mod arena;

/// Active dependency storage implementation.
pub(crate) type ActiveEdges = arena::EdgeArena;

/// Slice projection over per-node edge storage so [`DependencyStorage`] never borrows `Graph<H>`.
pub(crate) trait HasNodeEdges<E> {
    fn edges(&self, id: u32) -> &E;
    fn edges_mut(&mut self, id: u32) -> &mut E;
    fn is_memo(&self, id: u32) -> bool;
}

impl<H: Backend> HasNodeEdges<<ActiveEdges as DependencyStorage>::NodeEdges> for [Node<H>] {
    #[inline]
    fn edges(&self, id: u32) -> &<ActiveEdges as DependencyStorage>::NodeEdges {
        &self[id as usize].edges
    }

    #[inline]
    fn edges_mut(&mut self, id: u32) -> &mut <ActiveEdges as DependencyStorage>::NodeEdges {
        &mut self[id as usize].edges
    }

    #[inline]
    fn is_memo(&self, id: u32) -> bool {
        self[id as usize].kind == Kind::Memo
    }
}

/// Outcome of recording a `listener -> source` dependency edge.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum TrackResult {
    AlreadyConfirmed,
    ReusedSpeculative { source_is_memo: bool },
    InsertedNew,
}

/// Accounting delta returned by [`DependencyStorage::finish_tracking`].
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct TrackingDelta {
    pub(crate) dropped_speculative_memos: u32,
}

/// Cardinality of an observer's source list for zero-allocation tail-loop propagation.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum SingleSource {
    Empty,
    One(u32),
    Many,
}

/// Orthogonal dependency edge storage, speculative tracking settlement, and cursor iteration.
pub(crate) trait DependencyStorage {
    type NodeEdges;
    type SourceCursor: Copy + Default;
    type ObserverCursor: Copy + Default;

    fn new() -> Self;
    fn new_node_edges() -> Self::NodeEdges;
    fn is_tracking(edges: &Self::NodeEdges) -> bool;

    fn enter_speculative_tracking<N: HasNodeEdges<Self::NodeEdges> + ?Sized>(
        &mut self,
        nodes: &mut N,
        observer: u32,
    ) -> u32;

    fn track<N: HasNodeEdges<Self::NodeEdges> + ?Sized>(
        &mut self,
        nodes: &mut N,
        listener: u32,
        source: u32,
    ) -> TrackResult;

    /// Atomically captures the tracking boundary, resets the cursor, removes the unconfirmed tail
    /// (or all sources if `drop_all`), invokes `on_removed_src` for each removed edge, and reports
    /// dropped speculative memo edges.
    fn finish_tracking<N: HasNodeEdges<Self::NodeEdges> + ?Sized>(
        &mut self,
        nodes: &mut N,
        observer: u32,
        drop_all: bool,
        on_removed_src: &mut impl FnMut(u32),
    ) -> TrackingDelta;

    /// Unlinks all observer edges of `source` and returns dropped unconfirmed memo edge count.
    fn unlink_observers<N: HasNodeEdges<Self::NodeEdges> + ?Sized>(
        &mut self,
        nodes: &mut N,
        source: u32,
    ) -> u32;

    fn has_sources<N: HasNodeEdges<Self::NodeEdges> + ?Sized>(
        &self,
        nodes: &N,
        observer: u32,
    ) -> bool;
    fn has_observers<N: HasNodeEdges<Self::NodeEdges> + ?Sized>(
        &self,
        nodes: &N,
        source: u32,
    ) -> bool;
    fn single_source<N: HasNodeEdges<Self::NodeEdges> + ?Sized>(
        &self,
        nodes: &N,
        observer: u32,
    ) -> SingleSource;
    fn for_each_source<N: HasNodeEdges<Self::NodeEdges> + ?Sized>(
        &self,
        nodes: &N,
        observer: u32,
        f: impl FnMut(u32),
    );
    fn for_each_confirmed_source<N: HasNodeEdges<Self::NodeEdges> + ?Sized>(
        &self,
        nodes: &N,
        observer: u32,
        f: impl FnMut(u32),
    );
    fn next_confirmed_source<N: HasNodeEdges<Self::NodeEdges> + ?Sized>(
        &self,
        nodes: &N,
        observer: u32,
        cursor: &mut Self::SourceCursor,
    ) -> Option<u32>;
    fn next_observer<N: HasNodeEdges<Self::NodeEdges> + ?Sized>(
        &self,
        nodes: &N,
        source: u32,
        cursor: &mut Self::ObserverCursor,
    ) -> Option<(u32, bool)>;

    fn compact(&mut self);
    fn clear_all(&mut self);

    #[cfg(test)]
    fn assert_invariants<N: HasNodeEdges<Self::NodeEdges> + ?Sized>(&self, nodes: &N, node_id: u32);
    #[cfg(test)]
    fn source_ids<N: HasNodeEdges<Self::NodeEdges> + ?Sized>(
        &self,
        nodes: &N,
        observer: u32,
    ) -> Vec<u32>;
    #[cfg(test)]
    fn observer_ids<N: HasNodeEdges<Self::NodeEdges> + ?Sized>(
        &self,
        nodes: &N,
        source: u32,
    ) -> Vec<u32>;
    #[cfg(test)]
    fn is_source_confirmed<N: HasNodeEdges<Self::NodeEdges> + ?Sized>(
        &self,
        nodes: &N,
        observer: u32,
        source: u32,
    ) -> Option<bool>;
    #[cfg(test)]
    fn assert_global_invariants(&self);
}

impl<H: Backend> Graph<H> {
    #[inline]
    pub(crate) fn dec_speculative_memo_edges(&mut self, count: u32) {
        if count > 0 {
            debug_assert!(self.speculative_memo_edges >= count);
            self.speculative_memo_edges = self.speculative_memo_edges.saturating_sub(count);
        }
    }

    pub(crate) fn enter_speculative_tracking(&mut self, id: u32) {
        let added = self
            .edges
            .enter_speculative_tracking(self.nodes.as_mut_slice(), id);
        self.speculative_memo_edges = self.speculative_memo_edges.saturating_add(added);
    }

    pub(crate) fn track(&mut self, id: u32) {
        let l = self.listener;
        if !is_node(l) {
            return;
        }
        let (disposed, is_comp) = {
            let n = &self.nodes[l as usize];
            (n.is_disposed(), n.is_computation())
        };
        if disposed || !is_comp {
            return;
        }
        match self.edges.track(self.nodes.as_mut_slice(), l, id) {
            TrackResult::AlreadyConfirmed => {}
            TrackResult::ReusedSpeculative { source_is_memo } => {
                if source_is_memo {
                    self.dec_speculative_memo_edges(1);
                    ActiveScheduler::on_source_tracked(
                        Kind::Memo,
                        &mut self.nodes[l as usize].sched,
                    );
                }
            }
            TrackResult::InsertedNew => {
                let source_kind = self.nodes[id as usize].kind;
                ActiveScheduler::on_source_tracked(source_kind, &mut self.nodes[l as usize].sched);
                if self.nodes[l as usize].is_active() {
                    self.activate_upstream(id);
                }
            }
        }
    }

    pub(crate) fn finish_tracking(&mut self, id: u32, drop_all: bool, was_active: bool) {
        if was_active {
            let mut removed = take_buf(&mut self.removed_sources_spare);
            let delta =
                self.edges
                    .finish_tracking(self.nodes.as_mut_slice(), id, drop_all, &mut |src| {
                        removed.push(src);
                    });
            self.dec_speculative_memo_edges(delta.dropped_speculative_memos);
            for &src in &removed {
                self.deactivate_upstream(src);
            }
            recycle_buf(&mut self.removed_sources_spare, removed);
        } else {
            let delta =
                self.edges
                    .finish_tracking(self.nodes.as_mut_slice(), id, drop_all, &mut |_| {});
            self.dec_speculative_memo_edges(delta.dropped_speculative_memos);
        }
    }

    pub(super) fn unlink_observers(&mut self, id: u32) {
        self.nodes[id as usize].active_observers = 0;
        let dropped = self.edges.unlink_observers(self.nodes.as_mut_slice(), id);
        self.dec_speculative_memo_edges(dropped);
    }
}
