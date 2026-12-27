//! Paint-phase effect scheduling and dependency checks.

use super::*;
use arena::{recycle_buf, take_buf};

/// Queues a paint effect under the current owner.
pub fn paint_effect<H: Backend>(h: H, func: H::Func, value: H::Value) -> u32 {
    let graph = g(h);
    let gone = graph.owner == DISPOSED;
    let id = graph.computation(Kind::Paint, func, value);
    if gone {
        dispose(h, id);
    } else {
        graph.paints.push((id, graph.generation(id)));
    }
    id
}

/// Runs the paints already queued. Work created during paint waits for the next call.
pub fn run_paints<H: Backend>(h: H) {
    struct Painting<H: Backend>(H);

    impl<H: Backend> Drop for Painting<H> {
        fn drop(&mut self) {
            g(self.0).painting = false;
        }
    }

    let graph = g(h);
    if graph.painting {
        return;
    }
    graph.painting = true;
    let _painting = Painting(h);
    let mut taken = std::mem::replace(&mut graph.paints, take_buf(&mut graph.paints_spare));
    let mut idx = 0;
    while idx < taken.len() {
        if h.should_abort() {
            let mut rest = taken.split_off(idx);
            let graph = g(h);
            rest.append(&mut graph.paints);
            let old = std::mem::replace(&mut graph.paints, rest);
            recycle_buf(&mut graph.paints_spare, old);
            break;
        }
        let (id, generation) = taken[idx];
        idx += 1;
        let graph = g(h);
        if graph.left(id, generation) || graph.nodes[id as usize].is_disposed() {
            continue;
        }
        let mut owner = graph.owner_of(id);
        while is_node(owner) && !graph.outdated(owner) {
            owner = graph.owner_of(owner);
        }
        let node = &graph.nodes[id as usize];
        let state = ActiveScheduler::dirty_state(&node.sched);
        if is_node(owner) {
            graph.paints.push((id, generation));
        } else if state == DirtyState::Dirty {
            update_computation_with_cause(h, id, RunCause::Scheduled);
        }
    }
    let notify = {
        let graph = g(h);
        if graph.paints.is_empty() && taken.capacity() > graph.paints.capacity() {
            taken.clear();
            let old = std::mem::replace(&mut graph.paints, taken);
            recycle_buf(&mut graph.paints_spare, old);
        } else {
            recycle_buf(&mut graph.paints_spare, taken);
        }
        for (id, generation) in std::mem::take(&mut graph.paint_deferred) {
            if graph.left(id, generation) || graph.nodes[id as usize].is_disposed() {
                continue;
            }
            let mut owner = graph.owner_of(id);
            while is_node(owner) {
                let n = &graph.nodes[owner as usize];
                if n.kind == Kind::Paint
                    && ActiveScheduler::dirty_state(&n.sched) != DirtyState::Clean
                    && !n.is_disposed()
                {
                    break;
                }
                owner = graph.owner_of(owner);
            }
            if is_node(owner) {
                graph.paint_deferred.push((id, generation));
            } else if graph.kind(id) == Kind::Memo {
                let key = NodeKey::new(id, generation);
                let n = &mut graph.nodes[id as usize];
                let run_token = n.last_run;
                graph.scheduler.enqueue_memo(key, run_token, &mut n.sched);
            } else {
                graph.pending_effects.push(NodeKey::new(id, generation));
            }
        }
        graph.take_flush_trigger()
    };
    if notify {
        h.schedule_flush();
    }
}
