//! Update rounds, effect batching, top-down scheduling, and upstream verification.

use super::*;
use arena::{recycle_buf, take_buf};

#[inline]
fn take_effects_buf<H: Backend>(graph: &mut Graph<H>) -> Vec<NodeKey> {
    if graph.effects_spare.capacity() == 0 && graph.effects_batch_spare.capacity() > 0 {
        std::mem::swap(&mut graph.effects_spare, &mut graph.effects_batch_spare);
    }
    take_buf(&mut graph.effects_spare)
}

#[inline]
fn is_live_undisposed<H: Backend>(nodes: &[Node<H>], key: NodeKey) -> bool {
    nodes
        .get(key.id as usize)
        .is_some_and(|n| n.generation == key.generation && n.kind != Kind::Free && !n.is_disposed())
}

/// Runs `f`, then the queued computations and
/// effects (unless a round is running already: they join it). `init` (a
/// root, `runWithOwner`): what `f` makes runs at once rather than queued;
/// only effects wait for the end.
pub fn run_updates<H: Backend, R>(h: H, init: bool, f: impl FnOnce() -> R) -> R {
    let effects_before = g(h).effects.as_ref().map_or(0, Vec::len);
    let Some(wait) = begin_updates(h, init) else {
        return f();
    };
    let mut round = UpdateRound {
        backend: h,
        effects_before,
        wait,
        complete: false,
    };
    let result = f();
    end_updates(h, init, wait);
    round.complete = true;
    result
}

pub(super) struct UpdateRound<H: Backend> {
    backend: H,
    effects_before: usize,
    wait: bool,
    complete: bool,
}

impl<H: Backend> Drop for UpdateRound<H> {
    fn drop(&mut self) {
        if self.complete {
            return;
        }
        let notify = {
            let graph = g(self.backend);
            graph.scheduler.defer_remaining(graph.nodes.as_mut_slice());
            let mut effects = graph
                .effects
                .take()
                .unwrap_or_else(|| take_buf(&mut graph.effects_spare));
            let keep = if self.wait {
                self.effects_before.min(effects.len())
            } else {
                0
            };
            for key in effects.drain(keep..) {
                if is_live_undisposed(&graph.nodes, key)
                    && ActiveScheduler::dirty_state(&graph.nodes[key.id as usize].sched)
                        != DirtyState::Clean
                {
                    graph.pending_effects.push(key);
                }
            }
            if self.wait {
                graph.effects = Some(effects);
                false
            } else {
                recycle_buf(&mut graph.effects_spare, effects);
                graph.reset_runs();
                graph.take_flush_trigger()
            }
        };
        if notify {
            self.backend.schedule_flush();
        }
    }
}

/// The start of a [`run_updates`] round, out of line so the generic
/// function is little more than its closure (one per closure, hundreds in
/// all): `None` inside a running round, else whether the effects wait for
/// an outer round.
#[cfg_attr(target_arch = "wasm32", inline(never))]
pub(super) fn begin_updates<H: Backend>(h: H, init: bool) -> Option<bool> {
    let graph = g(h);
    if graph.scheduler.in_round() {
        return None;
    }
    if init {
        let wait = if graph.effects.is_some() {
            true
        } else {
            graph.effects = Some(take_effects_buf(graph));
            false
        };
        graph.exec += 1;
        return Some(wait);
    }
    graph.flush_scheduled = false;
    graph.scheduler.begin_round(graph.nodes.as_mut_slice());
    let wait = if let Some(mut existing) = graph.effects.take() {
        for key in graph.pending_effects.drain(..) {
            if is_live_undisposed(&graph.nodes, key) {
                existing.push(key);
            }
        }
        graph.effects = Some(existing);
        true
    } else {
        let mut effects = take_effects_buf(graph);
        for key in graph.pending_effects.drain(..) {
            if is_live_undisposed(&graph.nodes, key) {
                effects.push(key);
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
pub(super) fn end_updates<H: Backend>(h: H, init: bool, wait: bool) {
    complete_updates(h, init, wait);
    if !wait {
        // The round ended: the runaway count starts over. The JS backend also
        // resets it when a call returns; Rust components make no such call.
        g(h).reset_runs();
    }
}

pub(super) fn complete_updates<H: Backend>(h: H, init: bool, wait: bool) {
    if !wait && !init {
        let graph = g(h);
        let has_work = graph.scheduler.has_active_work()
            || graph.effects.as_ref().is_some_and(|e| !e.is_empty());
        if has_work {
            graph.flushes = graph.flushes.saturating_add(1);
        }
    }
    run_queued_updates(h);
    if wait {
        return;
    }
    struct BatchGuard<H: Backend> {
        backend: H,
        batch: Vec<NodeKey>,
    }

    impl<H: Backend> Drop for BatchGuard<H> {
        fn drop(&mut self) {
            let batch = std::mem::take(&mut self.batch);
            recycle_buf(&mut g(self.backend).effects_batch_spare, batch);
        }
    }

    while let Some(effects) = g(h).effects.take() {
        if effects.is_empty() {
            recycle_buf(&mut g(h).effects_spare, effects);
            break;
        }
        if h.should_abort() {
            let notify = {
                let graph = g(h);
                for &key in &effects {
                    if is_live_undisposed(&graph.nodes, key) {
                        graph.pending_effects.push(key);
                    }
                }
                recycle_buf(&mut graph.effects_spare, effects);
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
        graph.scheduler.begin_empty_round();
        graph.effects = Some(take_effects_buf(graph));
        graph.exec += 1;
        let batch_guard = BatchGuard {
            backend: h,
            batch: effects,
        };
        run_effects(h, &batch_guard.batch);
        drop(batch_guard);
        if h.should_abort() {
            run_queued_updates(h);
            let notify = {
                let graph = g(h);
                if let Some(mut pending) = graph.effects.take() {
                    for key in pending.drain(..) {
                        if is_live_undisposed(&graph.nodes, key) {
                            graph.pending_effects.push(key);
                        }
                    }
                    recycle_buf(&mut graph.effects_spare, pending);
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
pub(super) fn run_queued_updates<H: Backend>(h: H) {
    let mut aborted = false;
    while g(h).scheduler.has_active_work() {
        if h.should_abort() {
            aborted = true;
            break;
        }
        let next = {
            let graph = g(h);
            graph.scheduler.pop_next_memo(graph.nodes.as_mut_slice())
        };
        let Some(key) = next else {
            break;
        };
        let (is_live, dirty_state) = {
            let graph = g(h);
            if !is_live_undisposed(&graph.nodes, key) {
                (false, DirtyState::Clean)
            } else {
                (
                    true,
                    ActiveScheduler::dirty_state(&graph.nodes[key.id as usize].sched),
                )
            }
        };
        if !is_live {
            scheduler::record_skipped_disposed();
            continue;
        }
        if dirty_state == DirtyState::Clean {
            scheduler::record_skipped_clean();
            continue;
        }
        if !count_run(h) {
            break;
        }
        run_top(h, key.id);
    }
    let notify = {
        let graph = g(h);
        if aborted {
            graph.scheduler.defer_remaining(graph.nodes.as_mut_slice());
            graph.take_flush_trigger()
        } else {
            graph.scheduler.finish_round();
            false
        }
    };
    if notify {
        h.schedule_flush();
    }
}

/// Counts a run; false (with an error) once a flush runs away.
pub(super) fn count_run<H: Backend>(h: H) -> bool {
    let graph = g(h);
    graph.runs += 1;
    if graph.runs <= MAX_RUNS {
        return true;
    }
    graph.scheduler.abort_round(graph.nodes.as_mut_slice());
    if let Some(effects) = graph.effects.take() {
        recycle_buf(&mut graph.effects_spare, effects);
    }
    h.runaway();
    false
}

pub(super) fn defer_remaining_effects<H: Backend>(
    graph: &mut Graph<H>,
    effects: &[NodeKey],
    user: bool,
    idx: usize,
) {
    let defer = |graph: &mut Graph<H>, key: NodeKey| {
        if is_live_undisposed(&graph.nodes, key) {
            graph.pending_effects.push(key);
        }
    };
    if !user {
        for &earlier in &effects[..idx] {
            if is_live_undisposed(&graph.nodes, earlier)
                && graph.nodes[earlier.id as usize].kind == Kind::UserEffect
            {
                defer(graph, earlier);
            }
        }
        for &remaining in &effects[idx..] {
            defer(graph, remaining);
        }
    } else {
        for &remaining in &effects[idx..] {
            if is_live_undisposed(&graph.nodes, remaining)
                && graph.nodes[remaining.id as usize].kind == Kind::UserEffect
            {
                defer(graph, remaining);
            }
        }
    }
}

pub(super) struct EffectsGuard<'a, H: Backend> {
    backend: H,
    effects: &'a [NodeKey],
    user: bool,
    next_idx: usize,
    complete: bool,
}

impl<H: Backend> Drop for EffectsGuard<'_, H> {
    fn drop(&mut self) {
        if !self.complete {
            defer_remaining_effects(g(self.backend), self.effects, self.user, self.next_idx);
        }
    }
}

pub(super) fn run_effects<H: Backend>(h: H, effects: &[NodeKey]) {
    let mut guard = EffectsGuard {
        backend: h,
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
        for (idx, &key) in effects.iter().enumerate() {
            if h.should_abort() {
                defer_remaining_effects(g(h), effects, user, idx);
                guard.complete = true;
                return;
            }
            let kind = {
                let graph = g(h);
                if !is_live_undisposed(&graph.nodes, key) {
                    continue;
                }
                graph.nodes[key.id as usize].kind
            };
            if kind == Kind::UserEffect {
                has_user = true;
            }
            if (kind == Kind::UserEffect) == user {
                if !count_run(h) {
                    guard.complete = true;
                    return;
                }
                guard.next_idx = idx + 1;
                run_top(h, key.id);
            }
        }
    }
    guard.complete = true;
}

pub(super) fn run_top<H: Backend>(h: H, id: u32) {
    run_top_inner(h, id, true);
}

fn run_top_inner<H: Backend>(h: H, id: u32, prepare_self_upstream: bool) {
    struct ScratchGuard<H: Backend> {
        backend: H,
        ancestors: Vec<(u32, u32)>,
        paint_to_verify: Vec<(u32, u32)>,
    }

    impl<H: Backend> Drop for ScratchGuard<H> {
        fn drop(&mut self) {
            if self.ancestors.capacity() > 0 || self.paint_to_verify.capacity() > 0 {
                let graph = g(self.backend);
                recycle_buf(
                    &mut graph.ancestors_spare,
                    std::mem::take(&mut self.ancestors),
                );
                recycle_buf(
                    &mut graph.paint_to_verify_spare,
                    std::mem::take(&mut self.paint_to_verify),
                );
            }
        }
    }

    let graph = g(h);
    let node = &graph.nodes[id as usize];
    let state = ActiveScheduler::dirty_state(&node.sched);
    if state == DirtyState::Clean || node.is_disposed() || !node.is_computation() {
        return;
    }
    let generation = node.generation;
    let exec = graph.exec;
    let mut scratch = ScratchGuard {
        backend: h,
        ancestors: take_buf(&mut graph.ancestors_spare),
        paint_to_verify: if graph.paint_nodes > 0 {
            take_buf(&mut graph.paint_to_verify_spare)
        } else {
            Vec::new()
        },
    };
    if graph.paint_nodes == 0 {
        let mut at = graph.owner_of(id);
        while is_node(at) {
            let n = &graph.nodes[at as usize];
            if ActiveScheduler::updated_at(&n.sched) >= exec {
                break;
            }
            let at_state = ActiveScheduler::dirty_state(&n.sched);
            if (at_state != DirtyState::Clean
                || graph
                    .scheduler
                    .may_need_verification(&n.sched, n.is_active()))
                && n.is_computation()
                && !n.is_disposed()
            {
                scratch.ancestors.push((at, n.generation));
            }
            at = graph.owner_of(at);
        }
    } else {
        // Owners needing an update run outermost first, then the node itself.
        // A dirty paint owner may dispose the node when the backend runs paints.
        let mut collect = true;
        let mut at = graph.owner_of(id);
        while is_node(at) {
            let (at_kind, at_disposed, at_state, at_updated_at, at_gen, at_is_comp, at_may_verify) = {
                let n = &graph.nodes[at as usize];
                (
                    n.kind,
                    n.is_disposed(),
                    ActiveScheduler::dirty_state(&n.sched),
                    ActiveScheduler::updated_at(&n.sched),
                    n.generation,
                    n.is_computation(),
                    graph
                        .scheduler
                        .may_need_verification(&n.sched, n.is_active()),
                )
            };
            if at_kind == Kind::Paint && !at_disposed {
                if at_state != DirtyState::Clean {
                    graph.paint_deferred.push((id, generation));
                    return;
                } else if at_may_verify {
                    scratch.paint_to_verify.push((at, at_gen));
                }
            }
            collect &= at_updated_at < exec;
            if collect
                && (at_state != DirtyState::Clean || at_may_verify)
                && at_is_comp
                && !at_disposed
            {
                scratch.ancestors.push((at, at_gen));
            }
            at = graph.owner_of(at);
        }
    }
    let paint_to_verify = std::mem::take(&mut scratch.paint_to_verify);
    for &(p_id, p_gen) in &paint_to_verify {
        let should_verify = {
            let graph = g(h);
            if graph.left(id, generation) || graph.nodes[id as usize].is_disposed() {
                scratch.paint_to_verify = paint_to_verify;
                return;
            }
            !graph.left(p_id, p_gen) && {
                let n = &graph.nodes[p_id as usize];
                !n.is_disposed()
                    && (ActiveScheduler::dirty_state(&n.sched) != DirtyState::Clean
                        || graph
                            .scheduler
                            .may_need_verification(&n.sched, n.is_active()))
            }
        };
        if should_verify {
            verify_upstream(h, p_id, id);
            let graph = g(h);
            if graph.left(id, generation) || graph.nodes[id as usize].is_disposed() {
                scratch.paint_to_verify = paint_to_verify;
                return;
            }
            if !graph.left(p_id, p_gen) {
                let n = &graph.nodes[p_id as usize];
                if !n.is_disposed() && ActiveScheduler::dirty_state(&n.sched) != DirtyState::Clean {
                    graph.paint_deferred.push((id, generation));
                    scratch.paint_to_verify = paint_to_verify;
                    return;
                }
            }
        }
    }
    scratch.paint_to_verify = paint_to_verify;
    let ancestors = std::mem::take(&mut scratch.ancestors);
    for (node, generation) in ancestors
        .iter()
        .copied()
        .rev()
        .chain(std::iter::once((id, generation)))
    {
        let graph = g(h);
        if graph.left(node, generation) || graph.nodes[node as usize].is_disposed() {
            continue;
        }
        let n = &graph.nodes[node as usize];
        let node_state = ActiveScheduler::dirty_state(&n.sched);
        if node_state == DirtyState::Dirty {
            if n.kind == Kind::Memo && n.is_active() && (prepare_self_upstream || node != id) {
                prepare_dirty_upstream(h, node);
                let still_dirty = {
                    let graph = g(h);
                    !graph.left(node, generation) && {
                        let n = &graph.nodes[node as usize];
                        !n.is_disposed()
                            && ActiveScheduler::dirty_state(&n.sched) == DirtyState::Dirty
                    }
                };
                if !still_dirty {
                    continue;
                }
            }
            update_computation_with_cause(h, node, RunCause::Scheduled);
        } else if graph
            .scheduler
            .may_need_verification(&n.sched, n.is_active())
        {
            verify_upstream(h, node, id);
            let rerun = {
                let graph = g(h);
                !graph.left(node, generation) && {
                    let n = &graph.nodes[node as usize];
                    !n.is_disposed() && ActiveScheduler::dirty_state(&n.sched) == DirtyState::Dirty
                }
            };
            if rerun {
                update_computation_with_cause(h, node, RunCause::Scheduled);
            }
        }
    }
    scratch.ancestors = ancestors;
}

/// Stack frame for unified iterative upstream preparation and verification.
#[derive(Clone, Copy)]
pub(crate) struct UpstreamFrame {
    pub(crate) node: u32,
    pub(crate) generation: u32,
    pub(crate) cursor: <ActiveEdges as DependencyStorage>::SourceCursor,
    pub(crate) start_epoch: u64,
    /// True when entered as a `Dirty` active memo preparing its confirmed upstreams.
    pub(crate) is_dirty_prep: bool,
    /// True if any source was skipped due to `ignore`, cycle (`is_verifying`),
    /// ownership exclusion, `active_only`, or an upstream memo remaining non-clean.
    pub(crate) saw_skip: bool,
}

struct UpstreamGuard<H: Backend> {
    backend: H,
    stack: Vec<UpstreamFrame>,
    current: Option<(u32, u32)>,
}

impl<H: Backend> Drop for UpstreamGuard<H> {
    fn drop(&mut self) {
        let graph = g(self.backend);
        if let Some((node, generation)) = self.current.take()
            && !graph.left(node, generation)
        {
            graph.nodes[node as usize].set_verifying(false);
        }
        for frame in self.stack.drain(..) {
            if !graph.left(frame.node, frame.generation) {
                graph.nodes[frame.node as usize].set_verifying(false);
            }
        }
        recycle_buf(
            &mut graph.upstream_stack_spare,
            std::mem::take(&mut self.stack),
        );
    }
}

#[inline]
fn is_owned_by<H: Backend>(graph: &Graph<H>, node: u32, potential_owner: u32) -> bool {
    let mut at = graph.owner_of(node);
    while is_node(at) {
        if at == potential_owner {
            return true;
        }
        at = graph.owner_of(at);
    }
    false
}

#[inline]
fn has_dirty_computation_owner<H: Backend>(graph: &Graph<H>, node: u32) -> bool {
    let mut at = graph.owner_of(node);
    while is_node(at) {
        let n = &graph.nodes[at as usize];
        if n.is_computation()
            && !n.is_disposed()
            && (ActiveScheduler::dirty_state(&n.sched) != DirtyState::Clean
                || graph
                    .scheduler
                    .may_need_verification(&n.sched, n.is_active()))
        {
            return true;
        }
        at = graph.owner_of(at);
    }
    false
}

#[inline]
fn active_source_prepare_action<H: Backend>(
    graph: &Graph<H>,
    root: u32,
    parent: u32,
    source: u32,
) -> Option<(DirtyState, u32, bool)> {
    let entry = &graph.nodes[source as usize];
    if entry.is_disposed() || entry.kind != Kind::Memo || entry.is_verifying() || !entry.is_active()
    {
        return None;
    }
    let st = ActiveScheduler::dirty_state(&entry.sched);
    let descend = match st {
        DirtyState::Dirty => {
            if ActiveScheduler::updated_at(&entry.sched) >= graph.exec {
                return None;
            }
            graph
                .scheduler
                .may_have_dirty_upstream(Kind::Memo, &entry.sched, true)
                && !has_dirty_computation_owner(graph, source)
        }
        DirtyState::Clean => {
            if !graph.scheduler.may_need_verification(&entry.sched, true) {
                return None;
            }
            true
        }
    };
    if is_owned_by(graph, source, parent) || (parent != root && is_owned_by(graph, source, root)) {
        return None;
    }
    Some((st, entry.generation, descend))
}

/// Iteratively evaluates out-of-order dirty/pending confirmed active upstream memos on the heap
/// stack before entering `update_computation_with_cause(h, id, ..)`, keeping Backend callback nesting
/// O(1) under reverse-order batch writes without executing inactive lazy branches.
pub(super) fn prepare_dirty_upstream<H: Backend>(h: H, id: u32) {
    let (start_gen, start_epoch, first_src, first_cursor, first_state, first_gen, first_descend) = {
        let graph = g(h);
        let n = &graph.nodes[id as usize];
        if n.is_disposed()
            || n.is_verifying()
            || !n.is_active()
            || !graph
                .scheduler
                .may_have_dirty_upstream(n.kind, &n.sched, true)
        {
            return;
        }
        let mut cursor = Default::default();
        let mut found = None;
        while let Some(src) =
            graph
                .edges
                .next_confirmed_source(graph.nodes.as_slice(), id, &mut cursor)
        {
            if let Some((st, generation, descend)) =
                active_source_prepare_action(graph, id, id, src)
            {
                found = Some((src, st, generation, descend));
                break;
            }
        }
        let Some((first_src, first_state, first_gen, first_descend)) = found else {
            return;
        };
        (
            n.generation,
            graph.scheduler.epoch(),
            first_src,
            cursor,
            first_state,
            first_gen,
            first_descend,
        )
    };

    let stack = {
        let graph = g(h);
        graph.nodes[id as usize].set_verifying(true);
        take_buf(&mut graph.upstream_stack_spare)
    };

    let root_frame = UpstreamFrame {
        node: id,
        generation: start_gen,
        cursor: first_cursor,
        start_epoch,
        is_dirty_prep: true,
        saw_skip: false,
    };

    let mut guard = UpstreamGuard {
        backend: h,
        stack,
        current: Some((id, start_gen)),
    };

    let initial_frame = if first_descend {
        guard.stack.push(root_frame);
        let next_epoch = {
            let graph = g(h);
            graph.nodes[first_src as usize].set_verifying(true);
            graph.scheduler.epoch()
        };
        guard.current = Some((first_src, first_gen));
        UpstreamFrame {
            node: first_src,
            generation: first_gen,
            cursor: Default::default(),
            start_epoch: next_epoch,
            is_dirty_prep: first_state == DirtyState::Dirty,
            saw_skip: false,
        }
    } else {
        // `first_src` is either a leaf dirty memo (no dirty upstreams) or has a dirty computation owner.
        let run_prepared = !has_dirty_computation_owner(g(h), first_src);
        run_top_inner(h, first_src, !run_prepared);
        root_frame
    };

    traverse_upstream(h, &mut guard, initial_frame, id, true, id);
}

pub(crate) fn verify_upstream<H: Backend>(h: H, id: u32, ignore: u32) {
    let (start_gen, start_epoch, stack) = {
        let graph = g(h);
        if graph.nodes[id as usize].is_verifying() {
            return;
        }
        let start_gen = graph.generation(id);
        graph.nodes[id as usize].set_verifying(true);
        (
            start_gen,
            graph.scheduler.epoch(),
            take_buf(&mut graph.upstream_stack_spare),
        )
    };
    let mut guard = UpstreamGuard {
        backend: h,
        stack,
        current: Some((id, start_gen)),
    };
    let initial_frame = UpstreamFrame {
        node: id,
        generation: start_gen,
        cursor: Default::default(),
        start_epoch,
        is_dirty_prep: false,
        saw_skip: false,
    };
    traverse_upstream(h, &mut guard, initial_frame, ignore, false, NONE);
}

fn traverse_upstream<H: Backend>(
    h: H,
    guard: &mut UpstreamGuard<H>,
    mut frame: UpstreamFrame,
    root_ignore: u32,
    active_only: bool,
    root_id: u32,
) {
    loop {
        let graph = g(h);
        let source = if !graph.left(frame.node, frame.generation) {
            let n = &graph.nodes[frame.node as usize];
            let stop_early = n.is_disposed()
                || (!frame.is_dirty_prep
                    && ActiveScheduler::dirty_state(&n.sched) == DirtyState::Dirty)
                || (frame.is_dirty_prep
                    && guard.stack.is_empty()
                    && !graph
                        .scheduler
                        .may_have_dirty_upstream(n.kind, &n.sched, true));
            if !stop_early && ActiveScheduler::has_memo_source(&n.sched) {
                graph.edges.next_confirmed_source(
                    graph.nodes.as_slice(),
                    frame.node,
                    &mut frame.cursor,
                )
            } else {
                None
            }
        } else {
            None
        };

        let Some(source) = source else {
            let mut rescan = false;
            if !frame.is_dirty_prep && !graph.left(frame.node, frame.generation) {
                let current_epoch = graph.scheduler.epoch();
                let n = &mut graph.nodes[frame.node as usize];
                if !n.is_disposed() && ActiveScheduler::dirty_state(&n.sched) == DirtyState::Clean {
                    if current_epoch == frame.start_epoch {
                        if !frame.saw_skip {
                            graph
                                .scheduler
                                .mark_verified(&mut n.sched, frame.start_epoch);
                        }
                    } else {
                        rescan = true;
                    }
                }
            }
            if rescan {
                if !count_run(h) {
                    break;
                }
                frame.cursor = Default::default();
                frame.start_epoch = g(h).scheduler.epoch();
                frame.saw_skip = false;
                continue;
            }
            let Some(mut parent) = guard.stack.pop() else {
                break;
            };
            let finished_node = frame.node;
            let finished_gen = frame.generation;
            let finished_saw_skip = frame.saw_skip;
            let finished_was_dirty_prep = frame.is_dirty_prep;
            let finished_start_epoch = frame.start_epoch;
            let (live, same_epoch) = {
                let graph = g(h);
                let live = !graph.left(finished_node, finished_gen);
                if live {
                    graph.nodes[finished_node as usize].set_verifying(false);
                }
                (live, graph.scheduler.epoch() == finished_start_epoch)
            };
            guard.current = Some((parent.node, parent.generation));
            let mut ran_child = false;
            if live && should_run_upstream(g(h), finished_node, root_ignore) {
                ran_child = true;
                let prepare_upstream = !(finished_was_dirty_prep && same_epoch);
                run_top_inner(h, finished_node, prepare_upstream);
            }
            let child_not_clean = {
                let graph = g(h);
                !graph.left(finished_node, finished_gen) && {
                    let entry = &graph.nodes[finished_node as usize];
                    !entry.is_disposed()
                        && ActiveScheduler::dirty_state(&entry.sched) != DirtyState::Clean
                }
            };
            if !ran_child {
                parent.saw_skip |= finished_saw_skip;
            }
            if child_not_clean {
                parent.saw_skip = true;
            }
            frame = parent;
            continue;
        };

        scheduler::record_upstream_check();
        let (src_state, src_gen, src_active, src_updated_at, need_verify, dirty_can_descend) = {
            let entry = &graph.nodes[source as usize];
            if entry.is_disposed() || entry.kind != Kind::Memo {
                continue;
            }
            if active_only && !entry.is_active() {
                frame.saw_skip = true;
                continue;
            }
            if entry.is_verifying() {
                frame.saw_skip = true;
                continue;
            }
            if source == root_ignore {
                frame.saw_skip = true;
                continue;
            }
            if (frame.is_dirty_prep && is_owned_by(graph, source, frame.node))
                || (root_id != NONE && frame.node != root_id && is_owned_by(graph, source, root_id))
            {
                frame.saw_skip = true;
                continue;
            }
            let st = ActiveScheduler::dirty_state(&entry.sched);
            let active = entry.is_active();
            let nv = graph.scheduler.may_need_verification(&entry.sched, active);
            let dirty_can_descend = st == DirtyState::Dirty
                && active
                && graph
                    .scheduler
                    .may_have_dirty_upstream(Kind::Memo, &entry.sched, true)
                && !has_dirty_computation_owner(graph, source);
            (
                st,
                entry.generation,
                active,
                ActiveScheduler::updated_at(&entry.sched),
                nv,
                dirty_can_descend,
            )
        };

        if src_state == DirtyState::Dirty {
            if src_updated_at >= graph.exec {
                frame.saw_skip = true;
                continue;
            }
            if dirty_can_descend {
                guard.stack.push(frame);
                let next_epoch = {
                    graph.nodes[source as usize].set_verifying(true);
                    graph.scheduler.epoch()
                };
                frame = UpstreamFrame {
                    node: source,
                    generation: src_gen,
                    cursor: Default::default(),
                    start_epoch: next_epoch,
                    is_dirty_prep: true,
                    saw_skip: false,
                };
                guard.current = Some((source, src_gen));
            } else {
                let run_prepared = src_active
                    && !graph.scheduler.may_have_dirty_upstream(
                        Kind::Memo,
                        &graph.nodes[source as usize].sched,
                        true,
                    );
                run_top_inner(h, source, !run_prepared);
                let graph = g(h);
                if !graph.left(source, src_gen) {
                    let entry = &graph.nodes[source as usize];
                    if !entry.is_disposed()
                        && ActiveScheduler::dirty_state(&entry.sched) != DirtyState::Clean
                    {
                        frame.saw_skip = true;
                    }
                }
            }
        } else if need_verify {
            guard.stack.push(frame);
            let next_epoch = {
                graph.nodes[source as usize].set_verifying(true);
                graph.scheduler.epoch()
            };
            frame = UpstreamFrame {
                node: source,
                generation: src_gen,
                cursor: Default::default(),
                start_epoch: next_epoch,
                is_dirty_prep: false,
                saw_skip: false,
            };
            guard.current = Some((source, src_gen));
        }
    }
}

pub(super) fn should_run_upstream<H: Backend>(graph: &Graph<H>, node: u32, ignore: u32) -> bool {
    let entry = &graph.nodes[node as usize];
    node != ignore
        && !entry.is_disposed()
        && ActiveScheduler::dirty_state(&entry.sched) == DirtyState::Dirty
        && ActiveScheduler::updated_at(&entry.sched) < graph.exec
}

/// Drains pending memo updates and effects synchronously.
pub fn flush<H: Backend>(h: H) {
    let graph = g(h);
    if graph.scheduler.in_round() {
        return;
    }
    if !graph.has_pending() {
        graph.flush_scheduled = false;
        return;
    }
    run_updates(h, false, || {});
}

/// Runs `f` with writes auto-batched, then drains pending updates and effects synchronously.
pub fn flush_with<H: Backend, R>(h: H, f: impl FnOnce() -> R) -> R {
    run_updates(h, false, f)
}
