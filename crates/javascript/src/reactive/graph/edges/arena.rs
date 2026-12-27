//! Arena-backed doubly linked dependency edge storage with versioned cross-Backend source cursors.

use super::{DependencyStorage, HasNodeEdges, SingleSource, TrackResult, TrackingDelta};
use crate::reactive::NONE;
use crate::reactive::graph::arena::shrink_spare;

const CONFIRMED_BIT: u32 = 1 << 31;
const OBSERVER_MASK: u32 = !CONFIRMED_BIT;
const NOT_TRACKING: u32 = u32::MAX - 1;

/// Doubly linked edge entry stored in [`EdgeArena::edges`].
#[derive(Clone, Copy, Debug)]
struct Edge {
    /// Source node ID, or [`NONE`] when this slot is on the free list.
    source: u32,
    /// Observer node ID in the lower 31 bits and confirmed flag in bit 31.
    observer_and_confirmed: u32,
    /// Previous edge in observer's source list.
    prev_source: u32,
    /// Next edge in observer's source list.
    next_source: u32,
    /// Previous edge in source's observer list.
    prev_observer: u32,
    /// Next edge in source's observer list.
    next_observer: u32,
}

const _: () = assert!(size_of::<Edge>() == 24);

impl Edge {
    #[inline]
    fn is_free(self) -> bool {
        self.source == NONE
    }

    #[inline]
    fn observer(self) -> u32 {
        self.observer_and_confirmed & OBSERVER_MASK
    }

    #[inline]
    fn is_confirmed(self) -> bool {
        self.observer_and_confirmed & CONFIRMED_BIT != 0
    }

    #[inline]
    fn set_confirmed(&mut self, confirmed: bool) {
        if confirmed {
            self.observer_and_confirmed |= CONFIRMED_BIT;
        } else {
            self.observer_and_confirmed &= OBSERVER_MASK;
        }
    }
}

/// Compact 24-byte per-node edge list header for [`EdgeArena`].
#[derive(Clone, Copy, Debug)]
pub(crate) struct EdgeArenaNodeHeader {
    sources_head: u32,
    sources_tail: u32,
    /// [`NOT_TRACKING`] when idle, edge ID of next unconfirmed edge while tracking, or [`NONE`] when confirmed through tail.
    sources_cursor: u32,
    observers_head: u32,
    observers_tail: u32,
    /// Bumped whenever this node's source list structure or confirmed prefix changes.
    source_version: u32,
}

const _: () = assert!(size_of::<EdgeArenaNodeHeader>() == 24);

/// Versioned cursor safe across re-entrant [`Backend::call`](crate::reactive::Backend::call) edge mutations.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct EdgeSourceCursor {
    next_edge: u32,
    expected_version: u32,
    confirmed_offset: u32,
    started: bool,
}

/// Observer list cursor used during synchronous, non-reentrant traversals.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct EdgeObserverCursor {
    next_edge: u32,
    started: bool,
}

/// Arena-allocated bidirectional doubly linked dependency graph storage.
#[derive(Default)]
pub(crate) struct EdgeArena {
    edges: Vec<Edge>,
    free_edges: Vec<u32>,
}

impl EdgeArena {
    #[allow(
        clippy::cast_possible_truncation,
        reason = "edge arena indices fit in u32"
    )]
    #[inline]
    fn alloc_edge(&mut self, source: u32, observer: u32, confirmed: bool) -> u32 {
        debug_assert!(source < CONFIRMED_BIT && observer < CONFIRMED_BIT);
        let observer_and_confirmed = observer | if confirmed { CONFIRMED_BIT } else { 0 };
        let edge = Edge {
            source,
            observer_and_confirmed,
            prev_source: NONE,
            next_source: NONE,
            prev_observer: NONE,
            next_observer: NONE,
        };
        if let Some(id) = self.free_edges.pop() {
            self.edges[id as usize] = edge;
            id
        } else {
            let len = self.edges.len();
            assert!(len < NONE as usize, "edge arena exceeded u32 index space");
            self.edges.push(edge);
            len as u32
        }
    }

    #[inline]
    fn free_edge(&mut self, edge_id: u32) {
        self.edges[edge_id as usize].source = NONE;
        self.free_edges.push(edge_id);
    }

    #[inline]
    fn insert_source_before(&mut self, hdr: &mut EdgeArenaNodeHeader, edge_id: u32, before: u32) {
        if before == NONE {
            let tail = hdr.sources_tail;
            self.edges[edge_id as usize].prev_source = tail;
            self.edges[edge_id as usize].next_source = NONE;
            if tail != NONE {
                self.edges[tail as usize].next_source = edge_id;
            } else {
                hdr.sources_head = edge_id;
            }
            hdr.sources_tail = edge_id;
        } else {
            let prev = self.edges[before as usize].prev_source;
            self.edges[edge_id as usize].prev_source = prev;
            self.edges[edge_id as usize].next_source = before;
            self.edges[before as usize].prev_source = edge_id;
            if prev != NONE {
                self.edges[prev as usize].next_source = edge_id;
            } else {
                hdr.sources_head = edge_id;
            }
        }
    }

    #[inline]
    fn unlink_source(&mut self, hdr: &mut EdgeArenaNodeHeader, edge_id: u32) {
        let prev = self.edges[edge_id as usize].prev_source;
        let next = self.edges[edge_id as usize].next_source;
        if prev != NONE {
            self.edges[prev as usize].next_source = next;
        } else {
            hdr.sources_head = next;
        }
        if next != NONE {
            self.edges[next as usize].prev_source = prev;
        } else {
            hdr.sources_tail = prev;
        }
        self.edges[edge_id as usize].prev_source = NONE;
        self.edges[edge_id as usize].next_source = NONE;
    }

    #[inline]
    fn push_observer_tail(&mut self, hdr: &mut EdgeArenaNodeHeader, edge_id: u32) {
        let tail = hdr.observers_tail;
        self.edges[edge_id as usize].prev_observer = tail;
        self.edges[edge_id as usize].next_observer = NONE;
        if tail != NONE {
            self.edges[tail as usize].next_observer = edge_id;
        } else {
            hdr.observers_head = edge_id;
        }
        hdr.observers_tail = edge_id;
    }

    #[inline]
    fn unlink_observer(&mut self, hdr: &mut EdgeArenaNodeHeader, edge_id: u32) {
        let prev = self.edges[edge_id as usize].prev_observer;
        let next = self.edges[edge_id as usize].next_observer;
        if prev != NONE {
            self.edges[prev as usize].next_observer = next;
        } else {
            hdr.observers_head = next;
        }
        if next != NONE {
            self.edges[next as usize].prev_observer = prev;
        } else {
            hdr.observers_tail = prev;
        }
        self.edges[edge_id as usize].prev_observer = NONE;
        self.edges[edge_id as usize].next_observer = NONE;
    }

    #[inline]
    fn find_edge<N: HasNodeEdges<EdgeArenaNodeHeader> + ?Sized>(
        &self,
        nodes: &N,
        listener: u32,
        source: u32,
    ) -> Option<u32> {
        let mut src_it = nodes.edges(listener).sources_head;
        let mut obs_it = nodes.edges(source).observers_head;
        while src_it != NONE && obs_it != NONE {
            let se = &self.edges[src_it as usize];
            if se.source == source {
                return Some(src_it);
            }
            src_it = se.next_source;

            let oe = &self.edges[obs_it as usize];
            if oe.observer() == listener {
                return Some(obs_it);
            }
            obs_it = oe.next_observer;
        }
        None
    }

    #[cfg(test)]
    pub(crate) fn arena_stats(&self) -> (usize, usize) {
        let total = self.edges.len();
        let free = self.free_edges.len();
        (total.saturating_sub(free), total)
    }
}

impl DependencyStorage for EdgeArena {
    type NodeEdges = EdgeArenaNodeHeader;
    type SourceCursor = EdgeSourceCursor;
    type ObserverCursor = EdgeObserverCursor;

    #[inline]
    fn new() -> Self {
        Self::default()
    }

    #[inline]
    fn new_node_edges() -> Self::NodeEdges {
        EdgeArenaNodeHeader {
            sources_head: NONE,
            sources_tail: NONE,
            sources_cursor: NOT_TRACKING,
            observers_head: NONE,
            observers_tail: NONE,
            source_version: 0,
        }
    }

    #[inline]
    fn is_tracking(edges: &Self::NodeEdges) -> bool {
        edges.sources_cursor != NOT_TRACKING
    }

    fn enter_speculative_tracking<N: HasNodeEdges<Self::NodeEdges> + ?Sized>(
        &mut self,
        nodes: &mut N,
        observer: u32,
    ) -> u32 {
        let (head, end) = {
            let hdr = nodes.edges(observer);
            let end = if hdr.sources_cursor == NOT_TRACKING {
                NONE
            } else {
                hdr.sources_cursor
            };
            (hdr.sources_head, end)
        };
        let mut added = 0_u32;
        let mut changed = false;
        let mut e = head;
        while e != end {
            let edge = &mut self.edges[e as usize];
            debug_assert!(edge.is_confirmed());
            edge.set_confirmed(false);
            changed = true;
            let src = edge.source;
            let next = edge.next_source;
            if nodes.is_memo(src) {
                added = added.saturating_add(1);
            }
            e = next;
        }
        let hdr = nodes.edges_mut(observer);
        hdr.sources_cursor = hdr.sources_head;
        if changed {
            hdr.source_version = hdr.source_version.wrapping_add(1);
        }
        added
    }

    fn track<N: HasNodeEdges<Self::NodeEdges> + ?Sized>(
        &mut self,
        nodes: &mut N,
        listener: u32,
        source: u32,
    ) -> TrackResult {
        let cursor = nodes.edges(listener).sources_cursor;
        let tracking = cursor != NOT_TRACKING;

        // 1. Positional fast path (O(1), zero list relinking).
        if tracking && cursor != NONE && self.edges[cursor as usize].source == source {
            let edge = &mut self.edges[cursor as usize];
            edge.set_confirmed(true);
            let next = edge.next_source;
            let hdr = nodes.edges_mut(listener);
            hdr.sources_cursor = next;
            hdr.source_version = hdr.source_version.wrapping_add(1);
            return TrackResult::ReusedSpeculative {
                source_is_memo: nodes.is_memo(source),
            };
        }

        // 2. Existing edge lookup (interleaved lockstep scan, O(min(deg_in, deg_out))).
        if let Some(edge_id) = self.find_edge(nodes, listener, source) {
            if self.edges[edge_id as usize].is_confirmed() {
                return TrackResult::AlreadyConfirmed;
            }
            debug_assert!(tracking);
            self.edges[edge_id as usize].set_confirmed(true);
            let hdr = nodes.edges_mut(listener);
            if edge_id == cursor {
                hdr.sources_cursor = self.edges[edge_id as usize].next_source;
            } else {
                self.unlink_source(hdr, edge_id);
                self.insert_source_before(hdr, edge_id, cursor);
            }
            hdr.source_version = hdr.source_version.wrapping_add(1);
            return TrackResult::ReusedSpeculative {
                source_is_memo: nodes.is_memo(source),
            };
        }

        // 3. New dependency edge: append to source's observer list, insert before cursor in listener's source list.
        let edge_id = self.alloc_edge(source, listener, true);
        self.push_observer_tail(nodes.edges_mut(source), edge_id);
        let before = if tracking { cursor } else { NONE };
        let lhdr = nodes.edges_mut(listener);
        self.insert_source_before(lhdr, edge_id, before);
        lhdr.source_version = lhdr.source_version.wrapping_add(1);
        TrackResult::InsertedNew
    }

    fn finish_tracking<N: HasNodeEdges<Self::NodeEdges> + ?Sized>(
        &mut self,
        nodes: &mut N,
        observer: u32,
        drop_all: bool,
        on_removed_src: &mut impl FnMut(u32),
    ) -> TrackingDelta {
        let start = {
            let hdr = nodes.edges_mut(observer);
            let s = if drop_all {
                hdr.sources_head
            } else if hdr.sources_cursor == NOT_TRACKING {
                NONE
            } else {
                hdr.sources_cursor
            };
            hdr.sources_cursor = NOT_TRACKING;
            s
        };
        let mut dropped_speculative_memos = 0_u32;
        let mut removed_any = false;
        let mut e = start;
        while e != NONE {
            let edge = self.edges[e as usize];
            let src = edge.source;
            let was_confirmed = edge.is_confirmed();
            let next = edge.next_source;
            if !was_confirmed && nodes.is_memo(src) {
                dropped_speculative_memos = dropped_speculative_memos.saturating_add(1);
            }
            self.unlink_source(nodes.edges_mut(observer), e);
            self.unlink_observer(nodes.edges_mut(src), e);
            self.free_edge(e);
            removed_any = true;
            on_removed_src(src);
            e = next;
        }
        if removed_any {
            let hdr = nodes.edges_mut(observer);
            hdr.source_version = hdr.source_version.wrapping_add(1);
        }
        TrackingDelta {
            dropped_speculative_memos,
        }
    }

    fn unlink_observers<N: HasNodeEdges<Self::NodeEdges> + ?Sized>(
        &mut self,
        nodes: &mut N,
        source: u32,
    ) -> u32 {
        let source_is_memo = nodes.is_memo(source);
        let mut dropped_speculative_memos = 0_u32;
        loop {
            let e = nodes.edges(source).observers_head;
            if e == NONE {
                break;
            }
            let edge = self.edges[e as usize];
            let obs = edge.observer();
            let was_confirmed = edge.is_confirmed();
            let next_src = edge.next_source;
            self.unlink_observer(nodes.edges_mut(source), e);
            let obs_hdr = nodes.edges_mut(obs);
            if obs_hdr.sources_cursor == e {
                obs_hdr.sources_cursor = next_src;
            }
            self.unlink_source(obs_hdr, e);
            obs_hdr.source_version = obs_hdr.source_version.wrapping_add(1);
            if !was_confirmed && source_is_memo {
                dropped_speculative_memos = dropped_speculative_memos.saturating_add(1);
            }
            self.free_edge(e);
        }
        dropped_speculative_memos
    }

    #[inline]
    fn has_sources<N: HasNodeEdges<Self::NodeEdges> + ?Sized>(
        &self,
        nodes: &N,
        observer: u32,
    ) -> bool {
        nodes.edges(observer).sources_head != NONE
    }

    #[inline]
    fn has_observers<N: HasNodeEdges<Self::NodeEdges> + ?Sized>(
        &self,
        nodes: &N,
        source: u32,
    ) -> bool {
        nodes.edges(source).observers_head != NONE
    }

    #[inline]
    fn single_source<N: HasNodeEdges<Self::NodeEdges> + ?Sized>(
        &self,
        nodes: &N,
        observer: u32,
    ) -> SingleSource {
        let head = nodes.edges(observer).sources_head;
        if head == NONE {
            SingleSource::Empty
        } else {
            let edge = &self.edges[head as usize];
            if edge.next_source == NONE {
                SingleSource::One(edge.source)
            } else {
                SingleSource::Many
            }
        }
    }

    #[inline]
    fn for_each_source<N: HasNodeEdges<Self::NodeEdges> + ?Sized>(
        &self,
        nodes: &N,
        observer: u32,
        mut f: impl FnMut(u32),
    ) {
        let mut e = nodes.edges(observer).sources_head;
        while e != NONE {
            let edge = &self.edges[e as usize];
            f(edge.source);
            e = edge.next_source;
        }
    }

    #[inline]
    fn for_each_confirmed_source<N: HasNodeEdges<Self::NodeEdges> + ?Sized>(
        &self,
        nodes: &N,
        observer: u32,
        mut f: impl FnMut(u32),
    ) {
        let mut e = nodes.edges(observer).sources_head;
        while e != NONE {
            let edge = &self.edges[e as usize];
            if !edge.is_confirmed() {
                break;
            }
            f(edge.source);
            e = edge.next_source;
        }
    }

    #[inline]
    fn next_confirmed_source<N: HasNodeEdges<Self::NodeEdges> + ?Sized>(
        &self,
        nodes: &N,
        observer: u32,
        cursor: &mut Self::SourceCursor,
    ) -> Option<u32> {
        let hdr = nodes.edges(observer);
        let edge_id = if cursor.started && cursor.expected_version == hdr.source_version {
            cursor.next_edge
        } else {
            let mut e = hdr.sources_head;
            let mut remaining = cursor.confirmed_offset;
            while e != NONE && remaining > 0 {
                let edge = &self.edges[e as usize];
                if !edge.is_confirmed() {
                    e = NONE;
                    break;
                }
                e = edge.next_source;
                remaining -= 1;
            }
            cursor.started = true;
            cursor.expected_version = hdr.source_version;
            e
        };
        if edge_id == NONE {
            cursor.next_edge = NONE;
            return None;
        }
        let edge = &self.edges[edge_id as usize];
        if !edge.is_confirmed() {
            cursor.next_edge = NONE;
            return None;
        }
        cursor.next_edge = edge.next_source;
        cursor.confirmed_offset = cursor.confirmed_offset.saturating_add(1);
        Some(edge.source)
    }

    #[inline]
    fn next_observer<N: HasNodeEdges<Self::NodeEdges> + ?Sized>(
        &self,
        nodes: &N,
        source: u32,
        cursor: &mut Self::ObserverCursor,
    ) -> Option<(u32, bool)> {
        let edge_id = if cursor.started {
            cursor.next_edge
        } else {
            cursor.started = true;
            nodes.edges(source).observers_head
        };
        if edge_id == NONE {
            cursor.next_edge = NONE;
            return None;
        }
        let edge = &self.edges[edge_id as usize];
        cursor.next_edge = edge.next_observer;
        Some((edge.observer(), edge.is_confirmed()))
    }

    fn compact(&mut self) {
        while let Some(e) = self.edges.last() {
            if !e.is_free() {
                break;
            }
            self.edges.pop();
        }
        let len = self.edges.len();
        self.free_edges.retain(|&id| (id as usize) < len);
        self.free_edges.sort_unstable_by(|a, b| b.cmp(a));
        shrink_spare(&mut self.edges);
        shrink_spare(&mut self.free_edges);
    }

    fn clear_all(&mut self) {
        self.edges.clear();
        self.free_edges.clear();
    }

    #[cfg(test)]
    fn assert_invariants<N: HasNodeEdges<Self::NodeEdges> + ?Sized>(
        &self,
        nodes: &N,
        node_id: u32,
    ) {
        let hdr = nodes.edges(node_id);
        let mut seen_sources = std::collections::HashSet::new();
        let mut prev = NONE;
        let mut e = hdr.sources_head;
        let mut saw_unconfirmed = false;
        let mut saw_cursor = hdr.sources_cursor == NOT_TRACKING || hdr.sources_cursor == NONE;
        while e != NONE {
            let edge = self.edges[e as usize];
            assert!(!edge.is_free(), "freed edge {e} in sources of {node_id}");
            assert_eq!(edge.observer(), node_id, "edge {e} observer mismatch");
            assert_eq!(edge.prev_source, prev, "edge {e} prev_source mismatch");
            assert!(
                seen_sources.insert(edge.source),
                "node {node_id} has duplicate source {}",
                edge.source
            );
            if e == hdr.sources_cursor {
                saw_cursor = true;
                saw_unconfirmed = true;
            }
            if hdr.sources_cursor == NOT_TRACKING {
                assert!(
                    edge.is_confirmed(),
                    "edge {e} unconfirmed while {node_id} not tracking"
                );
            } else if saw_unconfirmed {
                assert!(
                    !edge.is_confirmed(),
                    "edge {e} confirmed after sources_cursor on {node_id}"
                );
            } else {
                assert!(
                    edge.is_confirmed(),
                    "edge {e} unconfirmed before sources_cursor on {node_id}"
                );
            }
            prev = e;
            e = edge.next_source;
        }
        assert_eq!(prev, hdr.sources_tail, "sources_tail mismatch on {node_id}");
        assert!(saw_cursor, "sources_cursor not found on {node_id}");

        let mut prev = NONE;
        let mut e = hdr.observers_head;
        while e != NONE {
            let edge = self.edges[e as usize];
            assert!(!edge.is_free(), "freed edge {e} in observers of {node_id}");
            assert_eq!(edge.source, node_id, "edge {e} source mismatch");
            assert_eq!(edge.prev_observer, prev, "edge {e} prev_observer mismatch");
            prev = e;
            e = edge.next_observer;
        }
        assert_eq!(
            prev, hdr.observers_tail,
            "observers_tail mismatch on {node_id}"
        );
    }

    #[cfg(test)]
    fn source_ids<N: HasNodeEdges<Self::NodeEdges> + ?Sized>(
        &self,
        nodes: &N,
        observer: u32,
    ) -> Vec<u32> {
        let mut out = Vec::new();
        self.for_each_source(nodes, observer, |src| out.push(src));
        out
    }

    #[cfg(test)]
    fn observer_ids<N: HasNodeEdges<Self::NodeEdges> + ?Sized>(
        &self,
        nodes: &N,
        source: u32,
    ) -> Vec<u32> {
        let mut out = Vec::new();
        let mut cursor = EdgeObserverCursor::default();
        while let Some((obs, _)) = self.next_observer(nodes, source, &mut cursor) {
            out.push(obs);
        }
        out
    }

    #[cfg(test)]
    fn is_source_confirmed<N: HasNodeEdges<Self::NodeEdges> + ?Sized>(
        &self,
        nodes: &N,
        observer: u32,
        source: u32,
    ) -> Option<bool> {
        let edge_id = self.find_edge(nodes, observer, source)?;
        Some(self.edges[edge_id as usize].is_confirmed())
    }

    #[cfg(test)]
    fn assert_global_invariants(&self) {
        let mut free = self.free_edges.clone();
        free.sort_unstable();
        for w in free.windows(2) {
            assert_ne!(w[0], w[1], "duplicate free edge slot {}", w[0]);
        }
        let mut free_count = 0usize;
        for (i, e) in self.edges.iter().enumerate() {
            if e.is_free() {
                free_count += 1;
                assert!(
                    free.binary_search(&(u32::try_from(i).expect("test edge index")))
                        .is_ok(),
                    "free edge {i} missing from free_edges"
                );
            }
        }
        assert_eq!(
            free_count,
            self.free_edges.len(),
            "free_edges count mismatch"
        );
    }
}
