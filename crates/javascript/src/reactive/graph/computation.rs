//! Computation execution, dependency tracking guard, and outcome handling.

use super::*;

struct TrackingGuard<H: Backend> {
    backend: H,
    id: u32,
    generation: u32,
    expected_run: Option<u64>,
    armed: bool,
}

impl<H: Backend> TrackingGuard<H> {
    fn enter(backend: H, id: u32, generation: u32) -> Self {
        g(backend).tracking_depth += 1;
        Self {
            backend,
            id,
            generation,
            expected_run: None,
            armed: true,
        }
    }

    fn settle(&mut self) {
        if !self.armed {
            return;
        }
        self.armed = false;
        let graph = g(self.backend);
        graph.tracking_depth -= 1;
        if graph.left(self.id, self.generation) {
            return;
        }
        let (disposed, last_run, is_active, is_tracking) = {
            let n = &graph.nodes[self.id as usize];
            (
                n.is_disposed(),
                n.last_run,
                n.is_active(),
                ActiveEdges::is_tracking(&n.edges),
            )
        };
        if self.expected_run.is_some_and(|run| last_run != run) {
            return;
        }
        if disposed {
            graph.finish_tracking(self.id, true, is_active);
            return;
        }
        if self.expected_run.is_none() && !is_tracking {
            return;
        }
        graph.finish_tracking(self.id, !is_tracking, is_active);
        if graph.nodes[self.id as usize].is_computation() {
            let mut has_memo_src = false;
            let mut cursor = Default::default();
            while let Some(src) =
                graph
                    .edges
                    .next_confirmed_source(graph.nodes.as_slice(), self.id, &mut cursor)
            {
                if graph.nodes[src as usize].kind == Kind::Memo {
                    has_memo_src = true;
                    break;
                }
            }
            ActiveScheduler::set_has_memo_source(
                &mut graph.nodes[self.id as usize].sched,
                has_memo_src,
            );
        }
    }
}

impl<H: Backend> Drop for TrackingGuard<H> {
    fn drop(&mut self) {
        self.settle();
    }
}

/// Reason a computation is being executed.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum RunCause {
    /// Scheduled by an update round, paint phase, or initial effect creation.
    Scheduled,
    /// Synchronously pulled from an already-invalidated memo.
    Pull,
    /// Explicitly refreshed via public [`update_computation`].
    ExplicitRefresh,
    /// Retried after a previous run failed.
    FailedRetry,
}

/// Cleans the node and runs it again.
pub fn update_computation<H: Backend>(h: H, id: u32) {
    update_computation_with_cause(h, id, RunCause::ExplicitRefresh);
}

/// Internal computation execution entry point carrying an explicit [`RunCause`].
pub(super) fn update_computation_with_cause<H: Backend>(h: H, id: u32, cause: RunCause) {
    let (generation, was_failed) = {
        let graph = g(h);
        let n = &mut graph.nodes[id as usize];
        if n.is_disposed() || n.kind == Kind::Free {
            return;
        }
        let was_failed = n.is_failed();
        n.set_failed(false);
        (n.generation, was_failed)
    };
    let mut tracking = TrackingGuard::enter(h, id, generation);
    clean_node(h, id);
    // A cleanup let the node go: nothing runs in its slot.
    let gone = {
        let graph = g(h);
        graph.left(id, generation) || graph.nodes[id as usize].is_disposed()
    };
    if gone {
        tracking.settle();
        return;
    }
    let exec = g(h).exec;
    run_computation(h, id, exec, cause, was_failed, &mut tracking);
}

struct FunctionGuard<H: Backend>(H, Option<H::Func>);

impl<H: Backend> Drop for FunctionGuard<H> {
    fn drop(&mut self) {
        if let Some(func) = self.1.take() {
            self.0.free_func(func);
        }
    }
}

struct PreparedRun<H: Backend> {
    function: FunctionGuard<H>,
    scope: Scope<H>,
    prev: H::Value,
    generation: u32,
    run: u64,
    start_epoch: u64,
    token: AsyncToken,
}

fn prepare_computation_run<H: Backend>(
    h: H,
    id: u32,
    tracking: &mut TrackingGuard<H>,
) -> Option<PreparedRun<H>> {
    let (func, prev, generation) = {
        let n = &g(h).nodes[id as usize];
        if n.is_disposed() {
            return None;
        }
        let func = n.func.as_ref()?;
        (h.dup_func(func), h.dup(&n.value), n.generation)
    };
    let graph = g(h);
    // Save the previous listener/owner before advancing `last_run` so a
    // re-entrant run of `id` captures the outer run's token and restores
    // `NONE`/`DISPOSED` when it returns.
    let listener = graph.enter_listener(id);
    let owner = graph.enter_owner(id);
    let start_epoch = graph.scheduler.epoch();
    graph.run_seq += 1;
    let run = graph.run_seq;
    graph.enter_speculative_tracking(id);
    graph.set_tracks_pending(id, false);
    let n = &mut graph.nodes[id as usize];
    n.set_failed(false);
    n.last_run = run;
    n.async_epoch = n.async_epoch.wrapping_add(1);
    tracking.expected_run = Some(run);
    let token = AsyncToken {
        id,
        generation,
        epoch: n.async_epoch,
    };
    let scope = Scope {
        backend: h,
        owner: Some(owner),
        listener: Some(listener),
    };
    let function = FunctionGuard(h, Some(func));
    Some(PreparedRun {
        function,
        scope,
        prev,
        generation,
        run,
        start_epoch,
        token,
    })
}

fn clear_suspended_if_live<H: Backend>(h: H, id: u32, generation: u32) -> bool {
    let was_suspended = g(h).nodes[id as usize].swap_suspended(false);
    if was_suspended {
        h.on_suspend_change(id, generation, false);
    }
    !g(h).left(id, generation)
}

fn run_computation<H: Backend>(
    h: H,
    id: u32,
    time: u64,
    cause: RunCause,
    was_failed: bool,
    tracking: &mut TrackingGuard<H>,
) {
    let Some(prepared) = prepare_computation_run(h, id, tracking) else {
        return;
    };
    // Destructure `scope` before `function` so `function` drops before `scope` even on unwind.
    let PreparedRun {
        scope,
        function,
        prev,
        generation,
        run,
        start_epoch,
        token,
    } = prepared;
    let outcome = match function.1.as_ref() {
        Some(func) => {
            #[cfg(test)]
            if g(h).nodes[id as usize].kind == Kind::Memo {
                scheduler::record_memo_recomputation();
            }
            h.call(func, prev, token)
        }
        None => {
            h.free(prev);
            CallOutcome::Failed
        }
    };
    drop(function);
    drop(scope);
    tracking.settle();
    let graph = g(h);
    // The run let the node go (its owner was disposed: a list letting a
    // cell's content go) and its slot was freed, maybe made another node
    // since: the result is no one's.
    // If this node was freed/reused OR a newer re-entrant execution of this
    // same node already started while `h.call` was on the stack, discard this
    // stale run's outcome without touching its value, `failed`, or `owned`.
    if graph.left(id, generation) || graph.nodes[id as usize].last_run != run {
        if let CallOutcome::Value(next) = outcome {
            h.free(next);
        }
        return;
    }
    match outcome {
        CallOutcome::Failed => {
            if !clear_suspended_if_live(h, id, generation) {
                return;
            }
            let graph = g(h);
            // Keep `state == Clean` so dependency writes and `mark_downstream`
            // still propagate through this memo normally; `failed` separately
            // tells direct reads to retry.
            let is_memo = graph.nodes[id as usize].kind == Kind::Memo;
            if is_memo {
                let owned = std::mem::take(&mut graph.nodes[id as usize].owned);
                for c in owned {
                    dispose(h, c);
                }
            }
            let graph = g(h);
            if graph.left(id, generation) {
                return;
            }
            let prev_async = {
                let prev = graph.set_async_state(id, AsyncState::Ready);
                let n = &mut graph.nodes[id as usize];
                // Only publish failure if no newer execution of this node has run
                // during child rollback (e.g. a cleanup writing a signal and reading it).
                if n.last_run == run {
                    if is_memo && !n.is_disposed() {
                        n.set_failed(true);
                    }
                    ActiveScheduler::set_updated_at(&mut n.sched, time);
                }
                prev
            };
            if prev_async != AsyncState::Ready {
                notify_pending_observers(h, id);
            }
        }
        CallOutcome::Suspended => {
            let (disposed, kind, has_settled) = {
                let n = &graph.nodes[id as usize];
                (n.is_disposed(), n.kind, n.has_settled())
            };
            if disposed {
                return;
            }
            if kind == Kind::Memo {
                if !has_settled {
                    let changed_state = graph.set_async_state(id, AsyncState::PendingInitial)
                        != AsyncState::PendingInitial;
                    ActiveScheduler::set_updated_at(&mut graph.nodes[id as usize].sched, time);
                    if changed_state {
                        notify_all_observers(h, id);
                    }
                } else {
                    let changed_state = graph.set_async_state(id, AsyncState::PendingRefresh)
                        != AsyncState::PendingRefresh;
                    ActiveScheduler::set_updated_at(&mut graph.nodes[id as usize].sched, time);
                    if changed_state {
                        notify_pending_observers(h, id);
                    }
                }
            } else {
                let n = &mut graph.nodes[id as usize];
                let became_suspended = !n.swap_suspended(true);
                ActiveScheduler::set_updated_at(&mut n.sched, time);
                if became_suspended {
                    h.on_suspend_change(id, generation, true);
                }
            }
        }
        CallOutcome::Pending => {
            if !clear_suspended_if_live(h, id, generation) {
                return;
            }
            let graph = g(h);
            let (disposed, has_settled) = {
                let n = &graph.nodes[id as usize];
                (n.is_disposed(), n.has_settled())
            };
            if disposed {
                return;
            }
            let next_async = if has_settled {
                AsyncState::PendingRefresh
            } else {
                AsyncState::PendingInitial
            };
            let changed_state = graph.set_async_state(id, next_async) != next_async;
            let n = &mut graph.nodes[id as usize];
            n.set_failed(false);
            ActiveScheduler::set_updated_at(&mut n.sched, time);
            if changed_state {
                if next_async == AsyncState::PendingInitial {
                    notify_all_observers(h, id);
                } else {
                    notify_pending_observers(h, id);
                }
            }
        }
        CallOutcome::Value(next) => {
            if !clear_suspended_if_live(h, id, generation) {
                h.free(next);
                return;
            }
            let graph = g(h);
            if graph.nodes[id as usize].is_disposed() {
                // Disposed while running (its owner re-ran).
                h.free(next);
                return;
            }
            let prev_async = graph.set_async_state(id, AsyncState::Ready);
            let current_epoch = graph.scheduler.epoch();
            let n = &mut graph.nodes[id as usize];
            n.set_has_settled(true);
            // If no root mutation (signal write / async settlement / failed retry) occurred
            // while `h.call` ran and `id` stayed clean, all of `id`'s confirmed sources were
            // already verified up to date for `start_epoch`.
            if current_epoch == start_epoch
                && ActiveScheduler::dirty_state(&n.sched) == DirtyState::Clean
            {
                graph.scheduler.mark_verified(&mut n.sched, start_epoch);
            }
            let prev_updated_at = ActiveScheduler::updated_at(&n.sched);
            if prev_updated_at == 0 || prev_updated_at <= time {
                let notify = prev_updated_at != 0 && n.kind == Kind::Memo;
                n.set_failed(false);
                ActiveScheduler::set_updated_at(&mut n.sched, time);
                if notify {
                    if prev_async == AsyncState::PendingInitial {
                        let old = std::mem::replace(&mut n.value, next);
                        h.free(old);
                        if !g(h).left(id, generation) {
                            notify_all_observers(h, id);
                        }
                    } else {
                        let bump_epoch =
                            matches!(cause, RunCause::ExplicitRefresh | RunCause::FailedRetry)
                                || was_failed;
                        write_value(h, id, next, bump_epoch);
                        if prev_async == AsyncState::PendingRefresh && !g(h).left(id, generation) {
                            notify_pending_observers(h, id);
                        }
                    }
                } else {
                    let old = std::mem::replace(&mut n.value, next);
                    h.free(old);
                }
            } else {
                h.free(next);
            }
        }
    }
}
