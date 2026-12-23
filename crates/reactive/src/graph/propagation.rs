//! Direct change propagation, observer invalidation, and pending async wakeups.

use super::*;

impl<H: Backend> Graph<H> {
    pub(super) fn queue_observer(&mut self, id: u32) {
        let (kind, generation) = {
            let n = &self.nodes[id as usize];
            (n.kind, n.generation)
        };
        if kind == Kind::Memo && !self.is_logically_active(id) {
            return;
        }
        match kind {
            Kind::Memo => {
                let key = NodeKey::new(id, generation);
                let n = &mut self.nodes[id as usize];
                let run_token = n.last_run;
                self.scheduler.enqueue_memo(key, run_token, &mut n.sched);
            }
            Kind::Paint => self.paints.push((id, generation)),
            _ => {
                if self.scheduler.in_round() {
                    self.queue_effect(id);
                } else {
                    self.pending_effects.push(NodeKey::new(id, generation));
                }
            }
        }
    }
}

pub(super) fn invalidate_observer<H: Backend>(graph: &mut Graph<H>, observer: u32) {
    let action = {
        let node = &mut graph.nodes[observer as usize];
        if node.is_disposed() || node.kind == Kind::Free {
            return;
        }
        let is_active = node.is_active();
        graph
            .scheduler
            .invalidate(node.kind, is_active, &mut node.sched)
    };
    if action == ScheduleAction::Ignore {
        return;
    }
    if graph.nodes[observer as usize].kind == Kind::Memo {
        scheduler::record_memo_invalidation();
    }
    graph.queue_observer(observer);
}

pub(super) fn propagate_direct_change<H: Backend>(graph: &mut Graph<H>, id: u32, bump_epoch: bool) {
    graph.begin_logical_cache();
    if bump_epoch {
        graph.scheduler.bump_epoch();
    }
    let mut cursor = Default::default();
    while let Some((o, confirmed)) =
        graph
            .edges
            .next_observer(graph.nodes.as_slice(), id, &mut cursor)
    {
        if !confirmed || graph.nodes[o as usize].is_disposed() {
            continue;
        }
        scheduler::record_downstream_fanout(1);
        invalidate_observer(graph, o);
    }
    graph.end_logical_cache();
}

/// Marks all direct observers of `id` stale and propagates downstream.
pub(super) fn notify_all_observers<H: Backend>(h: H, id: u32) {
    let notify = {
        let graph = g(h);
        if !graph.edges.has_observers(graph.nodes.as_slice(), id) {
            return;
        }
        if !graph.scheduler.in_round() || graph.nodes[id as usize].kind == Kind::Signal {
            graph.exec += 1;
        }
        propagate_direct_change(graph, id, true);
        graph.take_flush_trigger()
    };
    if notify {
        h.schedule_flush();
    }
}

/// Wakes every transitive observer of `id` that called [`probe_pending`] on its last run,
/// without disturbing ordinary clean memos/effects that keep showing the previous value.
pub(super) fn notify_pending_observers<H: Backend>(h: H, id: u32) {
    let notify = {
        let graph = g(h);
        if graph.pending_trackers == 0 || !graph.edges.has_observers(graph.nodes.as_slice(), id) {
            return;
        }
        // Phase 1: traverse confirmed live observers using `visit_epoch` and collect trackers.
        let epoch = graph.next_visit_epoch();
        let mark = epoch << 1;
        graph.dfs_stack.clear();
        graph.pending_wake_buf.clear();
        graph.nodes[id as usize].visited_epoch = mark;
        graph.dfs_stack.push(id);
        while let Some(curr) = graph.dfs_stack.pop() {
            let mut cursor = Default::default();
            while let Some((o, confirmed)) =
                graph
                    .edges
                    .next_observer(graph.nodes.as_slice(), curr, &mut cursor)
            {
                let node = &mut graph.nodes[o as usize];
                if !confirmed || node.is_disposed() || node.kind == Kind::Free {
                    continue;
                }
                if (node.visited_epoch >> 1) == epoch {
                    continue;
                }
                node.visited_epoch = mark;
                if node.tracks_pending() {
                    graph.pending_wake_buf.push(o);
                } else if node.kind == Kind::Memo {
                    graph.dfs_stack.push(o);
                }
            }
        }
        // Phase 2: invalidate collected trackers with a fresh logical cache epoch.
        let len = graph.pending_wake_buf.len();
        if len > 0 {
            if !graph.scheduler.in_round() {
                graph.exec += 1;
            }
            graph.scheduler.bump_epoch();
            graph.begin_logical_cache();
            for i in 0..len {
                let target = graph.pending_wake_buf[i];
                invalidate_observer(graph, target);
            }
            graph.end_logical_cache();
            graph.pending_wake_buf.clear();
        }
        graph.take_flush_trigger()
    };
    if notify {
        h.schedule_flush();
    }
}
