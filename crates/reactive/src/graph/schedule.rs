//! Update rounds, topological scheduling, computation execution, and observer notifications.

use super::*;

/// Runs `f`, then the queued computations and
/// effects (unless a round is running already: they join it). `init` (a
/// root, `runWithOwner`): what `f` makes runs at once rather than queued;
/// only effects wait for the end.
pub fn run_updates<H: Host, R>(h: H, init: bool, f: impl FnOnce() -> R) -> R {
    let effects_before = g(h).effects.as_ref().map_or(0, Vec::len);
    let Some(wait) = begin_updates(h, init) else {
        return f();
    };
    let mut round = UpdateRound {
        host: h,
        effects_before,
        wait,
        complete: false,
    };
    let result = f();
    end_updates(h, init, wait);
    round.complete = true;
    result
}

pub(super) struct UpdateRound<H: Host> {
    host: H,
    effects_before: usize,
    wait: bool,
    complete: bool,
}

impl<H: Host> Drop for UpdateRound<H> {
    fn drop(&mut self) {
        if self.complete {
            return;
        }
        let notify = {
            let graph = g(self.host);
            for id in graph.updates.take().into_iter().flatten() {
                if let Some(node) = graph.nodes.get(id as usize)
                    && !node.disposed
                    && node.state != CLEAN
                {
                    graph.pending_updates.push((id, node.generation));
                }
            }
            let mut effects = graph.effects.take().unwrap_or_default();
            let keep = if self.wait {
                self.effects_before.min(effects.len())
            } else {
                0
            };
            for id in effects.drain(keep..) {
                if let Some(node) = graph.nodes.get(id as usize)
                    && !node.disposed
                    && node.state != CLEAN
                {
                    graph.pending_effects.push((id, node.generation));
                }
            }
            if self.wait {
                graph.effects = Some(effects);
                false
            } else {
                graph.reset_runs();
                graph.take_flush_trigger()
            }
        };
        if notify {
            self.host.schedule_flush();
        }
    }
}

/// The start of a [`run_updates`] round, out of line so the generic
/// function is little more than its closure (one per closure, hundreds in
/// all): `None` inside a running round, else whether the effects wait for
/// an outer round.
#[cfg_attr(target_arch = "wasm32", inline(never))]
pub(super) fn begin_updates<H: Host>(h: H, init: bool) -> Option<bool> {
    let graph = g(h);
    if graph.updates.is_some() {
        return None;
    }
    if init {
        let wait = if graph.effects.is_some() {
            true
        } else {
            graph.effects = Some(Vec::new());
            false
        };
        graph.exec += 1;
        return Some(wait);
    }
    graph.flush_scheduled = false;
    if graph.pending_updates.is_empty() {
        graph.updates = Some(Vec::new());
    } else {
        let mut updates = Vec::new();
        for (id, generation) in std::mem::take(&mut graph.pending_updates) {
            if graph.live(id, generation, u32::MAX) && !graph.disposed(id) {
                updates.push(id);
            }
        }
        graph.updates = Some(updates);
    }
    let wait = if let Some(mut existing) = graph.effects.take() {
        for (id, generation) in std::mem::take(&mut graph.pending_effects) {
            if graph.live(id, generation, u32::MAX) && !graph.disposed(id) {
                existing.push(id);
            }
        }
        graph.effects = Some(existing);
        true
    } else if graph.pending_effects.is_empty() {
        graph.effects = Some(Vec::new());
        false
    } else {
        let mut effects = Vec::new();
        for (id, generation) in std::mem::take(&mut graph.pending_effects) {
            if graph.live(id, generation, u32::MAX) && !graph.disposed(id) {
                effects.push(id);
            }
        }
        graph.effects = Some(effects);
        false
    };
    graph.exec += 1;
    Some(wait)
}

/// The end of a [`run_updates`] round.
#[cfg_attr(target_arch = "wasm32", inline(never))]
pub(super) fn end_updates<H: Host>(h: H, init: bool, wait: bool) {
    complete_updates(h, init, wait);
    if !wait {
        // The round ended: the runaway count starts over. The JS host also
        // resets it when a call returns; Rust components make no such call.
        g(h).reset_runs();
    }
}

pub(super) fn complete_updates<H: Host>(h: H, init: bool, wait: bool) {
    if !wait && !init {
        let graph = g(h);
        let has_work = graph.updates.as_ref().is_some_and(|u| !u.is_empty())
            || graph.effects.as_ref().is_some_and(|e| !e.is_empty());
        if has_work {
            graph.flushes = graph.flushes.saturating_add(1);
        }
    }
    run_queued_updates(h);
    if wait {
        return;
    }
    loop {
        let effects = g(h).effects.take().unwrap_or_default();
        if effects.is_empty() {
            break;
        }
        if h.should_abort() {
            let notify = {
                let graph = g(h);
                for e in effects {
                    if let Some(n) = graph.nodes.get(e as usize)
                        && n.kind != Kind::Free
                        && !n.disposed
                    {
                        graph.pending_effects.push((e, n.generation));
                    }
                }
                graph.take_flush_trigger()
            };
            if notify {
                h.schedule_flush();
            }
            break;
        }
        // `run_updates(false, || run_effects(..))` at the end of a round:
        // no round runs, and the effects were taken.
        let graph = g(h);
        graph.updates = Some(Vec::new());
        graph.effects = Some(Vec::new());
        graph.exec += 1;
        run_effects(h, &effects);
        if h.should_abort() {
            run_queued_updates(h);
            let notify = {
                let graph = g(h);
                if let Some(pending) = graph.effects.take() {
                    for e in pending {
                        if let Some(n) = graph.nodes.get(e as usize)
                            && n.kind != Kind::Free
                            && !n.disposed
                        {
                            graph.pending_effects.push((e, n.generation));
                        }
                    }
                }
                graph.take_flush_trigger()
            };
            if notify {
                h.schedule_flush();
            }
            break;
        }
        run_queued_updates(h);
    }
}

/// Runs the computations queued in the round, and ends it.
pub(super) fn run_queued_updates<H: Host>(h: H) {
    let mut i = 0;
    let mut aborted = false;
    while let Some(next) = g(h).updates.as_ref().and_then(|q| q.get(i).copied()) {
        if h.should_abort() {
            aborted = true;
            break;
        }
        i += 1;
        if !count_run(h) {
            break;
        }
        run_top(h, next);
    }
    let notify = {
        let graph = g(h);
        if let Some(q) = graph.updates.take()
            && aborted
            && i < q.len()
        {
            for &id in &q[i..] {
                if let Some(n) = graph.nodes.get(id as usize)
                    && n.kind != Kind::Free
                    && !n.disposed
                {
                    graph.pending_updates.push((id, n.generation));
                }
            }
        }
        aborted && graph.take_flush_trigger()
    };
    if notify {
        h.schedule_flush();
    }
}

/// Counts a run; false (with an error) once a flush runs away.
pub(super) fn count_run<H: Host>(h: H) -> bool {
    let graph = g(h);
    graph.runs += 1;
    if graph.runs <= MAX_RUNS {
        return true;
    }
    graph.updates = Some(Vec::new());
    graph.effects = None;
    h.runaway();
    false
}

pub(super) fn defer_remaining_effects<H: Host>(
    graph: &mut Graph<H>,
    effects: &[u32],
    user: bool,
    idx: usize,
) {
    let defer = |graph: &mut Graph<H>, e: u32| {
        if let Some(n) = graph.nodes.get(e as usize)
            && n.kind != Kind::Free
            && !n.disposed
        {
            graph.pending_effects.push((e, n.generation));
        }
    };
    if !user {
        for &earlier in &effects[..idx] {
            if graph
                .nodes
                .get(earlier as usize)
                .is_some_and(|n| n.kind == Kind::UserEffect)
            {
                defer(graph, earlier);
            }
        }
        for &remaining in &effects[idx..] {
            defer(graph, remaining);
        }
    } else {
        for &remaining in &effects[idx..] {
            if graph
                .nodes
                .get(remaining as usize)
                .is_some_and(|n| n.kind == Kind::UserEffect)
            {
                defer(graph, remaining);
            }
        }
    }
}

pub(super) struct EffectsGuard<'a, H: Host> {
    host: H,
    effects: &'a [u32],
    user: bool,
    next_idx: usize,
    complete: bool,
}

impl<H: Host> Drop for EffectsGuard<'_, H> {
    fn drop(&mut self) {
        if !self.complete {
            defer_remaining_effects(g(self.host), self.effects, self.user, self.next_idx);
        }
    }
}

pub(super) fn run_effects<H: Host>(h: H, effects: &[u32]) {
    let mut guard = EffectsGuard {
        host: h,
        effects,
        user: false,
        next_idx: 0,
        complete: false,
    };
    let mut has_user = false;
    for user in [false, true] {
        if user && !has_user {
            break;
        }
        guard.user = user;
        guard.next_idx = 0;
        for (idx, &e) in effects.iter().enumerate() {
            if h.should_abort() {
                defer_remaining_effects(g(h), effects, user, idx);
                guard.complete = true;
                return;
            }
            let kind = g(h).nodes[e as usize].kind;
            if kind == Kind::UserEffect {
                has_user = true;
            }
            if (kind == Kind::UserEffect) == user {
                if !count_run(h) {
                    guard.complete = true;
                    return;
                }
                guard.next_idx = idx + 1;
                run_top(h, e);
            }
        }
    }
    guard.complete = true;
}

/// Reports whether `root` directly or transitively depends on `target` through computation sources.
pub(super) fn paint_depends_on<H: Host>(graph: &Graph<H>, root: u32, target: u32) -> bool {
    let mut stack = Vec::new();
    let mut visited = rustc_hash::FxHashSet::default();
    for &(source, _) in &graph.nodes[root as usize].sources {
        if source == target {
            return true;
        }
        if visited.insert(source) {
            stack.push(source);
        }
    }
    while let Some(node) = stack.pop() {
        let entry = &graph.nodes[node as usize];
        if entry.disposed || entry.kind == Kind::Free {
            continue;
        }
        for &(source, _) in &entry.sources {
            if source == target {
                return true;
            }
            if visited.insert(source) {
                stack.push(source);
            }
        }
    }
    false
}

pub(super) fn run_top<H: Host>(h: H, id: u32) {
    let graph = g(h);
    let node = &graph.nodes[id as usize];
    if node.state == CLEAN || node.disposed || !node.is_computation() {
        return;
    }
    let (state, generation) = (node.state, node.generation);
    let exec = graph.exec;
    let mut ancestors = Vec::new();
    if graph.paint_nodes == 0 {
        if state == PENDING {
            look_upstream(h, id, NONE);
            let rerun = {
                let graph = g(h);
                !graph.left(id, generation) && {
                    let n = &graph.nodes[id as usize];
                    !n.disposed && n.state == STALE
                }
            };
            if rerun {
                run_top(h, id);
            }
            return;
        }
        let mut at = graph.owner_of(id);
        while is_node(at) {
            let n = &graph.nodes[at as usize];
            if n.updated_at.is_some_and(|t| t >= exec) {
                break;
            }
            if n.state != CLEAN && n.is_computation() && !n.disposed {
                ancestors.push((at, n.generation));
            }
            at = graph.owner_of(at);
        }
    } else {
        // Owners needing an update run outermost first, then the node itself.
        // A dirty paint owner may dispose the node when the host runs paints.
        let mut collect = state == STALE;
        let mut at = graph.owner_of(id);
        while is_node(at) {
            let n = &graph.nodes[at as usize];
            if n.state != CLEAN && n.kind == Kind::Paint && !n.disposed {
                let allow_pending_memo = node.kind == Kind::Memo
                    && n.state == PENDING
                    && paint_depends_on(graph, at, id);
                if !allow_pending_memo {
                    graph.paint_deferred.push((id, generation));
                    return;
                }
            }
            collect &= n.updated_at.is_none_or(|t| t < exec);
            if collect && n.state != CLEAN && n.is_computation() && !n.disposed {
                ancestors.push((at, n.generation));
            }
            at = graph.owner_of(at);
        }
        if state == PENDING {
            look_upstream(h, id, NONE);
            let rerun = {
                let graph = g(h);
                !graph.left(id, generation) && {
                    let n = &graph.nodes[id as usize];
                    !n.disposed && n.state == STALE
                }
            };
            if rerun {
                run_top(h, id);
            }
            return;
        }
    }
    for (node, generation) in ancestors
        .into_iter()
        .rev()
        .chain(std::iter::once((id, generation)))
    {
        let graph = g(h);
        if graph.left(node, generation) || graph.nodes[node as usize].disposed {
            continue;
        }
        let n = &graph.nodes[node as usize];
        if n.state == STALE {
            update_computation(h, node);
        } else if n.state == PENDING {
            look_upstream(h, node, id);
            let rerun = {
                let graph = g(h);
                !graph.left(node, generation) && {
                    let n = &graph.nodes[node as usize];
                    !n.disposed && n.state == STALE
                }
            };
            if rerun {
                update_computation(h, node);
            }
        }
    }
}

pub(super) fn look_upstream<H: Host>(h: H, id: u32, ignore: u32) {
    let graph = g(h);
    graph.nodes[id as usize].state = CLEAN;
    let (mut node, mut generation, mut index) = (id, graph.generation(id), 0);
    let mut stack = Vec::new();
    loop {
        let graph = g(h);
        let source = (!graph.left(node, generation))
            .then(|| graph.nodes[node as usize].sources.get(index))
            .flatten()
            .map(|&(source, _)| source);
        let Some(source) = source else {
            let Some(parent) = stack.pop() else { break };
            if !graph.left(node, generation) && should_run_upstream(graph, node, ignore) {
                run_top(h, node);
            }
            (node, generation, index) = parent;
            continue;
        };
        index += 1;
        let entry = &mut graph.nodes[source as usize];
        if entry.disposed || entry.kind != Kind::Memo {
            continue;
        }
        if entry.state == PENDING {
            stack.push((node, generation, index));
            entry.state = CLEAN;
            (node, generation, index) = (source, entry.generation, 0);
        } else if should_run_upstream(graph, source, ignore) {
            run_top(h, source);
        }
    }
}

pub(super) fn should_run_upstream<H: Host>(graph: &Graph<H>, node: u32, ignore: u32) -> bool {
    let entry = &graph.nodes[node as usize];
    node != ignore
        && !entry.disposed
        && entry.state == STALE
        && entry.updated_at.is_none_or(|t| t < graph.exec)
}

/// Cleans the node and runs it again.
pub fn update_computation<H: Host>(h: H, id: u32) {
    let graph = g(h);
    if graph.nodes[id as usize].disposed || graph.nodes[id as usize].kind == Kind::Free {
        return;
    }
    let generation = g(h).nodes[id as usize].generation;
    g(h).nodes[id as usize].failed = false;
    clean_node(h, id);
    // A cleanup let the node go: nothing runs in its slot.
    if g(h).left(id, generation) {
        return;
    }
    let exec = g(h).exec;
    run_computation(h, id, exec);
}

struct FunctionGuard<H: Host>(H, Option<H::Func>);

impl<H: Host> Drop for FunctionGuard<H> {
    fn drop(&mut self) {
        if let Some(func) = self.1.take() {
            self.0.free_func(func);
        }
    }
}

struct PreparedRun<H: Host> {
    function: FunctionGuard<H>,
    scope: Scope<H>,
    prev: H::Value,
    generation: u32,
    run: u64,
    token: AsyncToken,
}

fn prepare_computation_run<H: Host>(h: H, id: u32) -> Option<PreparedRun<H>> {
    let (func, prev, generation) = {
        let n = &g(h).nodes[id as usize];
        let func = n.func.as_ref()?;
        (h.dup_func(func), h.dup(&n.value), n.generation)
    };
    let graph = g(h);
    // Save the previous listener/owner before advancing `last_run` so a
    // re-entrant run of `id` captures the outer run's token and restores
    // `NONE`/`DISPOSED` when it returns.
    let listener = graph.enter_listener(id);
    let owner = graph.enter_owner(id);
    graph.run_seq += 1;
    let run = graph.run_seq;
    let n = &mut graph.nodes[id as usize];
    n.failed = false;
    n.tracks_pending = false;
    n.last_run = run;
    n.async_epoch = n.async_epoch.wrapping_add(1);
    let token = AsyncToken {
        id,
        generation,
        epoch: n.async_epoch,
    };
    let scope = Scope {
        host: h,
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
        token,
    })
}

fn clear_suspended_if_live<H: Host>(h: H, id: u32, generation: u32) -> bool {
    let was_suspended = std::mem::replace(&mut g(h).nodes[id as usize].suspended, false);
    if was_suspended {
        h.on_suspend_change(id, generation, false);
    }
    !g(h).left(id, generation)
}

pub(super) fn run_computation<H: Host>(h: H, id: u32, time: u64) {
    let Some(prepared) = prepare_computation_run(h, id) else {
        return;
    };
    // Destructure `scope` before `function` so `function` drops before `scope` even on unwind.
    let PreparedRun {
        scope,
        function,
        prev,
        generation,
        run,
        token,
    } = prepared;
    let outcome = match function.1.as_ref() {
        Some(func) => h.call(func, prev, token),
        None => {
            h.free(prev);
            CallOutcome::Failed
        }
    };
    drop(function);
    drop(scope);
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
            // Keep `state == CLEAN` so dependency writes and `mark_downstream`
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
                let n = &mut graph.nodes[id as usize];
                let prev = std::mem::replace(&mut n.async_state, AsyncState::Ready);
                // Only publish failure if no newer execution of this node has run
                // during child rollback (e.g. a cleanup writing a signal and reading it).
                if n.last_run == run {
                    if is_memo && !n.disposed {
                        n.failed = true;
                    }
                    n.updated_at = Some(time);
                }
                prev
            };
            if prev_async != AsyncState::Ready {
                notify_pending_observers(h, id);
            }
        }
        CallOutcome::Suspended => {
            let n = &mut graph.nodes[id as usize];
            if n.disposed {
                return;
            }
            if n.kind == Kind::Memo {
                if !n.has_settled {
                    let changed_state = n.async_state != AsyncState::PendingInitial;
                    n.async_state = AsyncState::PendingInitial;
                    n.updated_at = Some(time);
                    if changed_state {
                        notify_all_observers(h, id);
                    }
                } else {
                    let changed_state = n.async_state != AsyncState::PendingRefresh;
                    n.async_state = AsyncState::PendingRefresh;
                    n.updated_at = Some(time);
                    if changed_state {
                        notify_pending_observers(h, id);
                    }
                }
            } else {
                let became_suspended = !std::mem::replace(&mut n.suspended, true);
                n.updated_at = Some(time);
                if became_suspended {
                    h.on_suspend_change(id, generation, true);
                }
            }
        }
        CallOutcome::Pending => {
            if !clear_suspended_if_live(h, id, generation) {
                return;
            }
            let n = &mut g(h).nodes[id as usize];
            if n.disposed {
                return;
            }
            let next_async = if n.has_settled {
                AsyncState::PendingRefresh
            } else {
                AsyncState::PendingInitial
            };
            let changed_state = n.async_state != next_async;
            n.async_state = next_async;
            n.failed = false;
            n.updated_at = Some(time);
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
            let n = &mut g(h).nodes[id as usize];
            if n.disposed {
                // Disposed while running (its owner re-ran).
                h.free(next);
                return;
            }
            let prev_async = std::mem::replace(&mut n.async_state, AsyncState::Ready);
            n.has_settled = true;
            if n.updated_at.is_none_or(|t| t <= time) {
                let notify = n.updated_at.is_some() && n.kind == Kind::Memo;
                n.failed = false;
                n.updated_at = Some(time);
                if notify {
                    if prev_async == AsyncState::PendingInitial {
                        let old = std::mem::replace(&mut n.value, next);
                        h.free(old);
                        if !g(h).left(id, generation) {
                            notify_all_observers(h, id);
                        }
                    } else {
                        write(h, id, next);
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

/// Marks all direct observers of `id` stale and propagates downstream.
pub(super) fn notify_all_observers<H: Host>(h: H, id: u32) {
    let notify = {
        let graph = g(h);
        if graph.nodes[id as usize].observers.is_empty() {
            return;
        }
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

/// Wakes every transitive observer of `id` that called [`probe_pending`] on its last run,
/// without disturbing ordinary clean memos/effects that keep showing the previous value.
pub(super) fn notify_pending_observers<H: Host>(h: H, id: u32) {
    let notify = {
        let graph = g(h);
        let mut stack = vec![id];
        let mut visited = rustc_hash::FxHashSet::default();
        visited.insert(id);
        let mut woke_any = false;
        while let Some(curr) = stack.pop() {
            let len = graph.nodes[curr as usize].observers.len();
            for i in 0..len {
                let o = graph.nodes[curr as usize].observers[i].0;
                if !visited.insert(o) {
                    continue;
                }
                let node = &graph.nodes[o as usize];
                if node.disposed || node.kind == Kind::Free {
                    continue;
                }
                if node.tracks_pending {
                    if !woke_any && graph.updates.is_none() {
                        graph.exec += 1;
                    }
                    woke_any = true;
                    if graph.nodes[o as usize].state == CLEAN {
                        graph.queue_observer(o);
                        if !graph.nodes[o as usize].observers.is_empty() {
                            graph.mark_downstream(o);
                        }
                    }
                    graph.nodes[o as usize].state = STALE;
                } else if node.kind == Kind::Memo {
                    stack.push(o);
                }
            }
        }
        graph.take_flush_trigger()
    };
    if notify {
        h.schedule_flush();
    }
}
