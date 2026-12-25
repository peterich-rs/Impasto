//! Owner cleanup, disposal, reactive primitives, and scoped execution.

use super::*;

pub(super) struct Cleaning {
    id: u32,
    generation: u32,
    companions: Vec<(u32, u32)>,
    disposing: bool,
}

impl Cleaning {
    pub(super) fn start<H: Backend>(
        graph: &mut Graph<H>,
        id: u32,
        disposing: bool,
    ) -> (Self, bool) {
        let generation = graph.generation(id);
        let was_active = graph.nodes[id as usize].is_active();
        let mut was_suspended = false;
        if disposing {
            let key = NodeKey::new(id, generation);
            graph.set_async_state(id, AsyncState::Ready);
            graph.set_tracks_pending(id, false);
            let node = &mut graph.nodes[id as usize];
            graph
                .scheduler
                .on_dispose(node.kind, key, was_active, &mut node.sched);
            node.set_disposed(true);
            node.set_disposing(true);
            node.async_epoch = node.async_epoch.wrapping_add(1);
            was_suspended = node.swap_suspended(false);
            if graph.owner == id {
                graph.owner = DISPOSED;
            }
            graph.finish_tracking(id, true, was_active);
        } else {
            graph.enter_speculative_tracking(id);
        }
        (
            Self {
                id,
                generation,
                companions: graph.companions.remove(&id).unwrap_or_default(),
                disposing,
            },
            was_suspended,
        )
    }
}

pub(super) fn clean_node<H: Backend>(h: H, id: u32) {
    clean_tree(h, id, false);
}

pub(super) fn clean_tree<H: Backend>(h: H, id: u32, disposing: bool) {
    let mut parents = Vec::new();
    let (mut frame, was_suspended) = Cleaning::start(g(h), id, disposing);
    if was_suspended {
        h.on_suspend_change(frame.id, frame.generation, false);
    }
    loop {
        let graph = g(h);
        let id = frame.id;
        if let Some((child, generation)) = frame.companions.pop() {
            if !graph.left(child, generation) && !graph.disposed(child) {
                parents.push(frame);
                let (next_frame, child_suspended) = Cleaning::start(graph, child, true);
                frame = next_frame;
                if child_suspended {
                    h.on_suspend_change(frame.id, frame.generation, false);
                }
            }
            continue;
        }
        if !graph.left(id, frame.generation) {
            let node = &mut graph.nodes[id as usize];
            if let Some(child) = node.owned.pop() {
                if !graph.disposed(child) {
                    parents.push(frame);
                    let (next_frame, child_suspended) = Cleaning::start(graph, child, true);
                    frame = next_frame;
                    if child_suspended {
                        h.on_suspend_change(frame.id, frame.generation, false);
                    }
                }
                continue;
            }
            if let Some(cleanup) = node.cleanups.pop() {
                h.run_cleanup(cleanup);
                continue;
            }
            if frame.disposing {
                finish_disposal(h, id);
            } else {
                let active = node.is_active();
                graph
                    .scheduler
                    .mark_clean(node.kind, active, &mut node.sched);
            }
        }
        let Some(parent) = parents.pop() else { break };
        frame = parent;
    }
}

/// Disposes node `id`. A node with a handle keeps its value until the handle goes.
pub fn dispose<H: Backend>(h: H, id: u32) {
    if is_node(id)
        && g(h)
            .nodes
            .get(id as usize)
            .is_some_and(|n| !n.is_disposed())
    {
        clean_tree(h, id, true);
    }
}

pub(super) fn finish_disposal<H: Backend>(h: H, id: u32) {
    let (generation, func, context, released) = {
        let graph = g(h);
        let generation = graph.generation(id);
        graph.unlink_observers(id);
        let node = &mut graph.nodes[id as usize];
        node.set_disposing(false);
        if node.has_handle() {
            let func = node.func.take();
            let context = node.context.take();
            (generation, func, context, None)
        } else {
            (generation, None, None, Some(graph.release(id)))
        }
    };
    if let Some(func) = func {
        h.free_func(func);
    }
    drop(context);
    if let Some(released) = released {
        released.free(h);
    }
    h.on_node_disposed(id, generation);
}

/// Disposes a just-created computation and removes it from its parent's owned list.
pub fn rollback_computation<H: Backend>(h: H, id: u32) {
    let graph = g(h);
    let owner = graph.owner_of(id);
    if is_node(owner) {
        let owned = &mut graph.nodes[owner as usize].owned;
        if owned.last() == Some(&id) {
            owned.pop();
        } else {
            owned.retain(|&child| child != id);
        }
    }
    dispose(h, id);
}

/// Runs a render binding once, retaining its computation only when it has
/// dependencies or owns state that has to survive until disposal.
pub fn render_binding<H: Backend>(h: H, func: H::Func) {
    let graph = g(h);
    if graph.owner == DISPOSED {
        h.free_func(func);
        return;
    }
    let id = graph.computation(Kind::Effect, func, H::empty());
    let generation = graph.generation(id);
    update_computation_with_cause(h, id, RunCause::Scheduled);

    let graph = g(h);
    if graph.left(id, generation) {
        return;
    }
    let node = &graph.nodes[id as usize];
    if graph.edges.has_sources(graph.nodes.as_slice(), id)
        || ActiveScheduler::dirty_state(&node.sched) != DirtyState::Clean
    {
        return;
    }
    if node.owned.is_empty()
        && node.cleanups.is_empty()
        && !node.is_owner_exported()
        && !node.has_handle()
        && !graph.companions.contains_key(&id)
    {
        rollback_computation(h, id);
    } else if let Some(func) = graph.nodes[id as usize].func.take() {
        h.free_func(func);
    }
}

/// Makes a lazy memo of `func` under the current owner. It stays unevaluated
/// until its first [`read`] or [`ensure_current`], and only receives push updates
/// while connected to an active observer or explicit pin. With `handle`,
/// something outside the graph names it and it keeps its value after it is
/// disposed, until [`Graph::drop_handle`]; without, it is freed when disposed.
pub fn memo<H: Backend>(
    h: H,
    func: H::Func,
    value: H::Value,
    equals: Equals<H::Equals>,
    handle: bool,
) -> u32 {
    let graph = g(h);
    let gone = graph.owner == DISPOSED;
    let id = graph.computation(Kind::Memo, func, value);
    graph.nodes[id as usize].equals = equals;
    graph.nodes[id as usize].set_handle(handle);
    if gone {
        dispose(h, id);
    }
    id
}

/// Makes an effect of `func` under the current owner. A render effect runs
/// at once (inside a round too); a user effect waits for the round to end
/// or is queued for the next [`flush`].
pub fn effect<H: Backend>(h: H, kind: Kind, func: H::Func, value: H::Value) -> u32 {
    debug_assert!(matches!(kind, Kind::Effect | Kind::UserEffect));
    let graph = g(h);
    let gone = graph.owner == DISPOSED;
    let id = graph.computation(kind, func, value);
    if gone {
        dispose(h, id);
    } else if kind == Kind::UserEffect {
        let notify = {
            let graph = g(h);
            if graph.effects.is_some() {
                graph.queue_effect(id);
                false
            } else {
                let generation = graph.generation(id);
                graph.pending_effects.push(NodeKey::new(id, generation));
                graph.take_flush_trigger()
            }
        };
        if notify {
            h.schedule_flush();
        }
    } else {
        update_computation_with_cause(h, id, RunCause::Scheduled);
    }
    id
}

pub(super) struct Scope<H: Backend> {
    pub(super) backend: H,
    pub(super) owner: Option<SavedOwner>,
    pub(super) listener: Option<SavedOwner>,
}

impl<H: Backend> Drop for Scope<H> {
    fn drop(&mut self) {
        let graph = g(self.backend);
        if let Some(listener) = self.listener {
            graph.leave_listener(listener);
        }
        if let Some(owner) = self.owner {
            graph.leave_owner(owner);
        }
    }
}

/// Runs `f` with no listener (untracked).
pub fn untracked<H: Backend, R>(h: H, f: impl FnOnce() -> R) -> R {
    let _scope = Scope {
        backend: h,
        owner: None,
        listener: Some(g(h).enter_listener(NONE)),
    };
    f()
}

/// Runs `f` under owner `owner` with no listener, as a root runs (what `f`
/// makes runs at once).
pub fn with_owner<H: Backend, R>(h: H, owner: u32, f: impl FnOnce() -> R) -> R {
    let graph = g(h);
    let _scope = Scope {
        backend: h,
        owner: Some(graph.enter_owner(owner)),
        listener: Some(graph.enter_listener(NONE)),
    };
    run_updates(h, true, f)
}

/// Runs `f` in a new root owner under the current one (context passes
/// through it); returns the root and `f`'s result. The root is disposed
/// with [`dispose_owner`].
///
/// Under [`DISPOSED`] there is no root: `f` runs there too (what it makes
/// goes at once) and the root is `DISPOSED`, which disposing ignores.
pub fn with_root<H: Backend, R>(h: H, f: impl FnOnce() -> R) -> (u32, R) {
    let id = new_root(h);
    (id, with_owner(h, id, f))
}

/// The root [`with_root`] runs under: a new one, or [`DISPOSED`].
#[cfg_attr(target_arch = "wasm32", inline(never))]
pub(super) fn new_root<H: Backend>(h: H) -> u32 {
    let graph = g(h);
    if graph.owner == DISPOSED {
        DISPOSED
    } else {
        graph.root()
    }
}

/// [`with_root`] as if run under `owner`: what is made later (a list's
/// rows) sees that owner's context.
pub fn with_root_under<H: Backend, R>(h: H, owner: u32, f: impl FnOnce() -> R) -> (u32, R) {
    let graph = g(h);
    let live = graph.is_live_owner(owner);
    let _scope = Scope {
        backend: h,
        owner: Some(graph.enter_owner(if live { owner } else { NONE })),
        listener: None,
    };
    with_root(h, f)
}

/// Disposes root `root` with owner `owner` as well, before what `owner`
/// made: a root made under one owner, whose context it sees, that cannot
/// outlive another. Nothing when either is gone. The root may still go
/// first on its own.
pub fn dispose_with<H: Backend>(h: H, root: u32, owner: u32) {
    g(h).add_companion(root, owner);
}

/// Disposes owner `id`, untracked.
pub fn dispose_owner<H: Backend>(h: H, id: u32) {
    untracked(h, || dispose(h, id));
}

/// Whether handle `(id, generation)` names a live, undisposed owner.
pub fn is_owner_live<H: Backend>(h: H, id: u32, generation: u32) -> bool {
    let graph = g(h);
    graph.is_live_owner(id) && graph.live(id, generation, u32::MAX)
}
