//! Async memo resolution/rejection, pending probes, and signal/memo read-write operations.

use super::*;

/// Settles an in-flight async computation (`token`) with its resolved `value`.
/// Stale settlements whose `epoch` no longer matches are discarded.
pub fn resolve_async<H: Host>(h: H, token: AsyncToken, value: H::Value) {
    let graph = g(h);
    if !graph.live(token.id, token.generation, u32::MAX) {
        h.free(value);
        return;
    }
    let node = &mut graph.nodes[token.id as usize];
    if node.disposed || node.async_epoch != token.epoch {
        h.free(value);
        return;
    }
    let prev_async = std::mem::replace(&mut node.async_state, AsyncState::Ready);
    let was_settled = std::mem::replace(&mut node.has_settled, true);
    node.failed = false;
    let exec = graph.exec;
    node.updated_at = Some(exec);
    if !was_settled || prev_async == AsyncState::PendingInitial {
        let old = std::mem::replace(&mut node.value, value);
        h.free(old);
        if !g(h).left(token.id, token.generation) {
            notify_all_observers(h, token.id);
        }
    } else {
        write(h, token.id, value);
        if prev_async == AsyncState::PendingRefresh && !g(h).left(token.id, token.generation) {
            notify_pending_observers(h, token.id);
        }
    }
}

/// Wakes observers of memo `(id, generation)` so a forwarded async error reaches
/// downstream error boundaries.
pub fn propagate_async_error<H: Host>(h: H, id: u32, generation: u32) {
    if g(h).live(id, generation, u32::MAX) {
        notify_all_observers(h, id);
    }
}

/// Marks an in-flight async computation (`token`) as failed.
/// Stale rejections whose `epoch` no longer matches are ignored.
pub fn reject_async<H: Host>(h: H, token: AsyncToken) -> bool {
    let graph = g(h);
    if !graph.live(token.id, token.generation, u32::MAX) {
        return false;
    }
    let node = &mut graph.nodes[token.id as usize];
    if node.disposed || node.async_epoch != token.epoch {
        return false;
    }
    node.async_state = AsyncState::Ready;
    node.failed = true;
    let exec = graph.exec;
    node.updated_at = Some(exec);
    notify_all_observers(h, token.id);
    true
}

/// Runs `f` while recording whether any read touches a pending async node or subgraph,
/// without suspending. Returns `(result, is_pending)`.
pub fn probe_pending<H: Host, R>(h: H, f: impl FnOnce() -> R) -> (R, bool) {
    struct ProbeGuard<H: Host> {
        host: H,
        previous: Option<bool>,
    }
    impl<H: Host> Drop for ProbeGuard<H> {
        fn drop(&mut self) {
            g(self.host).pending_probe = self.previous;
        }
    }
    let previous = g(h).pending_probe.replace(false);
    let mut guard = ProbeGuard { host: h, previous };
    let result = f();
    let saw_pending = g(h).pending_probe.unwrap_or(false);
    if saw_pending && guard.previous.is_some() {
        guard.previous = Some(true);
    }
    drop(guard);
    (result, saw_pending)
}

/// Whether `next` counts as a change from node `id`'s value.
pub(super) fn changed<H: Host>(h: H, id: u32, next: &H::Value) -> bool {
    let (equals, prev) = {
        let n = &g(h).nodes[id as usize];
        match &n.equals {
            Equals::Default => return !h.same(&n.value, next),
            Equals::Never => return true,
            Equals::Truthiness => return h.truthy(&n.value) != h.truthy(next),
            Equals::Custom(e) => (h.dup_equals(e), h.dup(&n.value)),
        }
    };
    let changed = h.custom_changed(&equals, prev, next);
    h.free_equals(equals);
    changed
}

/// Writes the owned value `next`.
pub fn write<H: Host>(h: H, id: u32, next: H::Value) {
    let graph = g(h);
    if graph.painting && graph.nodes[id as usize].kind != Kind::Memo {
        graph.paint_blocked = true;
        h.free(next);
        return;
    }
    let node = &graph.nodes[id as usize];
    let (generation, run) = (node.generation, node.last_run);
    if !changed(h, id, &next) {
        h.free(next);
        return;
    }
    let graph = g(h);
    // A custom comparison can dispose this node or re-enter a memo computation.
    if graph.left(id, generation) {
        h.free(next);
        return;
    }
    let node = &mut graph.nodes[id as usize];
    if node.disposed || node.last_run != run {
        h.free(next);
        return;
    }
    let old = std::mem::replace(&mut node.value, next);
    let observed = !node.observers.is_empty();
    h.free(old);
    if !observed || g(h).left(id, generation) {
        return;
    }
    let notify = {
        let graph = g(h);
        // Advance exec when writing outside a round or writing a signal so lazy
        // memo reads before flush() see `updated_at < exec` in `look_upstream`.
        if graph.updates.is_none() || graph.nodes[id as usize].kind == Kind::Signal {
            graph.exec += 1;
        }
        let mut i = 0;
        while i < graph.nodes[id as usize].observers.len() {
            let o = graph.nodes[id as usize].observers[i].0;
            i += 1;
            if graph.nodes[o as usize].disposed {
                continue;
            }
            if graph.nodes[o as usize].state == CLEAN {
                graph.queue_observer(o);
                if !graph.nodes[o as usize].observers.is_empty() {
                    graph.mark_downstream(o);
                }
            }
            graph.nodes[o as usize].state = STALE;
        }
        graph.take_flush_trigger()
    };
    if notify {
        h.schedule_flush();
    }
}

/// Brings a memo up to date without tracking a dependency edge.
pub fn ensure_current<H: Host>(h: H, id: u32) {
    let n = &g(h).nodes[id as usize];
    if n.kind != Kind::Memo || n.disposed || (n.state == CLEAN && !n.failed) {
        return;
    }
    let (generation, state, failed) = (n.generation, n.state, n.failed);
    if state == STALE {
        update_computation(h, id);
    } else if state == PENDING {
        look_upstream(h, id, NONE);
        let should_run = {
            let graph = g(h);
            !graph.left(id, generation) && {
                let n = &graph.nodes[id as usize];
                !n.disposed && (n.state == STALE || (failed && n.failed))
            }
        };
        if should_run {
            update_computation(h, id);
        }
    } else if failed {
        update_computation(h, id);
    }
}

/// Brings a memo up to date, tracks, and returns either its value or [`ReadOutcome::Suspended`]
/// when reading an unsettled (`PendingInitial`) async node outside [`probe_pending`].
pub fn read_outcome<H: Host>(h: H, id: u32) -> ReadOutcome<H::Value> {
    let n = &g(h).nodes[id as usize];
    if n.kind == Kind::Memo && !n.disposed && (n.state != CLEAN || n.failed) {
        let generation = n.generation;
        let last = h.dup(&n.value);
        ensure_current(h, id);
        // Bringing it up to date let the memo go (what it read disposed its
        // owner, as a list lets a cell's content go) and freed its slot,
        // which another node may hold by now: the reader gets the memo's
        // last value, as a disposed memo keeps it, and nothing to track.
        if g(h).left(id, generation) {
            return ReadOutcome::Value(last);
        }
        let outcome = track_value_outcome(h, id);
        h.free(last);
        return outcome;
    }
    track_value_outcome(h, id)
}

/// Brings a memo up to date, tracks, and returns another reference to the value
/// (returning [`Host::empty`] if the node is suspended).
pub fn read<H: Host>(h: H, id: u32) -> H::Value {
    match read_outcome(h, id) {
        ReadOutcome::Value(v) => v,
        ReadOutcome::Suspended => H::empty(),
    }
}

pub(super) fn track_value_outcome<H: Host>(h: H, id: u32) -> ReadOutcome<H::Value> {
    let graph = g(h);
    if !graph.nodes[id as usize].disposed {
        graph.track(id);
    }
    if graph.pending_probe.is_some() {
        let l = graph.listener;
        if is_node(l) {
            graph.nodes[l as usize].tracks_pending = true;
        }
        if graph.has_pending_in_subgraph(id) {
            graph.pending_probe = Some(true);
        }
        return ReadOutcome::Value(h.dup(&graph.nodes[id as usize].value));
    }
    if graph.nodes[id as usize].async_state == AsyncState::PendingInitial {
        return ReadOutcome::Suspended;
    }
    ReadOutcome::Value(h.dup(&graph.nodes[id as usize].value))
}
