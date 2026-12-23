//! Async memo resolution/rejection, pending probes, and signal/memo read-write operations.

use super::*;

/// Settles an in-flight async computation (`token`) with its resolved `value`.
/// Stale settlements whose `epoch` no longer matches are discarded.
pub fn resolve_async<H: Backend>(h: H, token: AsyncToken, value: H::Value) {
    let graph = g(h);
    if !graph.live(token.id, token.generation, u32::MAX) {
        h.free(value);
        return;
    }
    {
        let node = &graph.nodes[token.id as usize];
        if node.is_disposed() || node.async_epoch != token.epoch {
            h.free(value);
            return;
        }
    }
    let prev_async = graph.set_async_state(token.id, AsyncState::Ready);
    let exec = graph.exec;
    let node = &mut graph.nodes[token.id as usize];
    let was_settled = node.swap_has_settled(true);
    node.set_failed(false);
    ActiveScheduler::set_updated_at(&mut node.sched, exec);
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
pub fn propagate_async_error<H: Backend>(h: H, id: u32, generation: u32) {
    if g(h).live(id, generation, u32::MAX) {
        notify_all_observers(h, id);
    }
}

/// Marks an in-flight async computation (`token`) as failed.
/// Stale rejections whose `epoch` no longer matches are ignored.
pub fn reject_async<H: Backend>(h: H, token: AsyncToken) -> bool {
    let graph = g(h);
    if !graph.live(token.id, token.generation, u32::MAX) {
        return false;
    }
    {
        let node = &graph.nodes[token.id as usize];
        if node.is_disposed() || node.async_epoch != token.epoch {
            return false;
        }
    }
    graph.set_async_state(token.id, AsyncState::Ready);
    let exec = graph.exec;
    let node = &mut graph.nodes[token.id as usize];
    node.set_failed(true);
    ActiveScheduler::set_updated_at(&mut node.sched, exec);
    notify_all_observers(h, token.id);
    true
}

/// Runs `f` while recording whether any read touches a pending async node or subgraph,
/// without suspending. Returns `(result, is_pending)`.
pub fn probe_pending<H: Backend, R>(h: H, f: impl FnOnce() -> R) -> (R, bool) {
    struct ProbeGuard<H: Backend> {
        backend: H,
        previous: Option<bool>,
    }
    impl<H: Backend> Drop for ProbeGuard<H> {
        fn drop(&mut self) {
            g(self.backend).pending_probe = self.previous;
        }
    }
    let previous = g(h).pending_probe.replace(false);
    let mut guard = ProbeGuard {
        backend: h,
        previous,
    };
    let result = f();
    let saw_pending = g(h).pending_probe.unwrap_or(false);
    if saw_pending && guard.previous.is_some() {
        guard.previous = Some(true);
    }
    drop(guard);
    (result, saw_pending)
}

/// Whether `next` counts as a change from node `id`'s value.
pub(super) fn changed<H: Backend>(h: H, id: u32, next: &H::Value) -> bool {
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
pub fn write<H: Backend>(h: H, id: u32, next: H::Value) {
    write_value(h, id, next, true);
}

/// Writes `next` into `id`; `bump_epoch` is `true` for root mutations (signals, async
/// settlements, external writes, and failed-memo retries) and `false` for normal
/// memo-to-observer output propagation within the same root epoch.
pub(super) fn write_value<H: Backend>(h: H, id: u32, next: H::Value, bump_epoch: bool) {
    let graph = g(h);
    if graph.painting && graph.nodes[id as usize].kind != Kind::Memo {
        graph.paint_blocked = true;
        h.free(next);
        return;
    }
    let node = &graph.nodes[id as usize];
    let (generation, run, kind) = (node.generation, node.last_run, node.kind);
    if !changed(h, id, &next) {
        #[cfg(test)]
        if kind == Kind::Memo && !g(h).left(id, generation) {
            scheduler::record_memo_value_unchanged();
            let graph = g(h);
            let mut skipped = 0_u64;
            let mut cursor = Default::default();
            while let Some((obs, confirmed)) =
                graph
                    .edges
                    .next_observer(graph.nodes.as_slice(), id, &mut cursor)
            {
                if confirmed && !graph.nodes[obs as usize].is_disposed() {
                    skipped += 1;
                }
            }
            scheduler::record_skipped_downstream_nodes(skipped);
        }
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
    if node.is_disposed() || node.last_run != run {
        h.free(next);
        return;
    }
    #[cfg(test)]
    if kind == Kind::Memo {
        scheduler::record_memo_value_changed();
    }
    let _ = kind;
    let old = std::mem::replace(&mut node.value, next);
    let observed = graph.edges.has_observers(graph.nodes.as_slice(), id);
    h.free(old);
    if !observed || g(h).left(id, generation) {
        return;
    }
    let notify = {
        let graph = g(h);
        // Advance exec when writing outside a round or writing a signal so lazy
        // memo reads before flush() see `updated_at < exec` in `verify_upstream`.
        let is_signal = graph.nodes[id as usize].kind == Kind::Signal;
        if !graph.scheduler.in_round() || is_signal {
            graph.exec += 1;
        }
        propagate_direct_change(graph, id, bump_epoch || is_signal);
        graph.take_flush_trigger()
    };
    if notify {
        h.schedule_flush();
    }
}

/// Reports whether memo `id`'s actual upstream dependencies have been invalidated.
/// Verifies only `id`'s own upstream subgraph and never runs `id` itself.
pub fn is_dependency_invalidated<H: Backend>(h: H, id: u32) -> bool {
    let (generation, need_verify) = {
        let graph = g(h);
        let n = &graph.nodes[id as usize];
        if n.is_disposed() || n.kind != Kind::Memo {
            return false;
        }
        match ActiveScheduler::dirty_state(&n.sched) {
            DirtyState::Dirty => return true,
            DirtyState::Clean => {
                if !graph
                    .scheduler
                    .may_need_verification(&n.sched, n.is_active())
                {
                    return false;
                }
                (n.generation, true)
            }
        }
    };
    if need_verify {
        verify_upstream(h, id, NONE);
    }
    let graph = g(h);
    !graph.left(id, generation) && {
        let n = &graph.nodes[id as usize];
        !n.is_disposed() && ActiveScheduler::dirty_state(&n.sched) == DirtyState::Dirty
    }
}

/// Brings a memo up to date without tracking a dependency edge.
pub fn ensure_current<H: Backend>(h: H, id: u32) {
    let (generation, state, failed, need_verify) = {
        let graph = g(h);
        if !graph.needs_refresh(id) {
            return;
        }
        let n = &graph.nodes[id as usize];
        (
            n.generation,
            ActiveScheduler::dirty_state(&n.sched),
            n.is_failed(),
            graph
                .scheduler
                .may_need_verification(&n.sched, n.is_active()),
        )
    };
    if state == DirtyState::Dirty {
        let is_active = g(h).nodes[id as usize].is_active();
        if is_active {
            prepare_dirty_upstream(h, id);
            let still_dirty = {
                let graph = g(h);
                !graph.left(id, generation) && {
                    let n = &graph.nodes[id as usize];
                    !n.is_disposed()
                        && (ActiveScheduler::dirty_state(&n.sched) == DirtyState::Dirty
                            || (failed && n.is_failed()))
                }
            };
            if !still_dirty {
                return;
            }
        }
        let cause = if failed {
            RunCause::FailedRetry
        } else {
            RunCause::Pull
        };
        update_computation_with_cause(h, id, cause);
    } else if need_verify {
        verify_upstream(h, id, NONE);
        let run_cause = {
            let graph = g(h);
            if graph.left(id, generation) {
                None
            } else {
                let n = &graph.nodes[id as usize];
                if n.is_disposed() {
                    None
                } else if failed && n.is_failed() {
                    Some(RunCause::FailedRetry)
                } else if ActiveScheduler::dirty_state(&n.sched) == DirtyState::Dirty {
                    Some(RunCause::Pull)
                } else {
                    None
                }
            }
        };
        if let Some(cause) = run_cause {
            update_computation_with_cause(h, id, cause);
        }
    } else if failed {
        update_computation_with_cause(h, id, RunCause::FailedRetry);
    }
}

/// Brings a memo up to date, tracks, and returns either its value or [`ReadOutcome::Suspended`]
/// when reading an unsettled (`PendingInitial`) async node outside [`probe_pending`].
pub fn read_outcome<H: Backend>(h: H, id: u32) -> ReadOutcome<H::Value> {
    let graph = g(h);
    if graph.needs_refresh(id) {
        let n = &graph.nodes[id as usize];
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
/// (returning [`Backend::empty`] if the node is suspended).
pub fn read<H: Backend>(h: H, id: u32) -> H::Value {
    match read_outcome(h, id) {
        ReadOutcome::Value(v) => v,
        ReadOutcome::Suspended => H::empty(),
    }
}

pub(super) fn track_value_outcome<H: Backend>(h: H, id: u32) -> ReadOutcome<H::Value> {
    let graph = g(h);
    if !graph.nodes[id as usize].is_disposed() {
        graph.track(id);
    }
    if graph.pending_probe.is_some() {
        let l = graph.listener;
        if is_node(l) {
            graph.set_tracks_pending(l, true);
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
