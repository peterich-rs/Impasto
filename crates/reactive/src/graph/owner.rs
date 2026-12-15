//! Owner cleanup, disposal, reactive primitives, paint effects, and scoped execution.

use super::*;

pub(super) struct Cleaning {
    id: u32,
    generation: u32,
    companions: Vec<(u32, u32)>,
    disposing: bool,
}

impl Cleaning {
    pub(super) fn start<H: Host>(graph: &mut Graph<H>, id: u32, disposing: bool) -> (Self, bool) {
        let generation = graph.generation(id);
        let was_active = graph.nodes[id as usize].is_active();
        let mut was_suspended = false;
        if disposing {
            let node = &mut graph.nodes[id as usize];
            node.disposed = true;
            node.disposing = true;
            node.async_epoch = node.async_epoch.wrapping_add(1);
            was_suspended = std::mem::replace(&mut node.suspended, false);
            if graph.owner == id {
                graph.owner = DISPOSED;
            }
        }
        graph.unlink_sources_with_active(id, was_active);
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

pub(super) fn clean_node<H: Host>(h: H, id: u32) {
    clean_tree(h, id, false);
}

pub(super) fn clean_tree<H: Host>(h: H, id: u32, disposing: bool) {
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
            node.state = CLEAN;
            if frame.disposing {
                finish_disposal(h, id);
            }
        }
        let Some(parent) = parents.pop() else { break };
        frame = parent;
    }
}

/// Disposes node `id`. A node with a handle keeps its value until the handle goes.
pub fn dispose<H: Host>(h: H, id: u32) {
    if is_node(id) && g(h).nodes.get(id as usize).is_some_and(|n| !n.disposed) {
        clean_tree(h, id, true);
    }
}

pub(super) fn finish_disposal<H: Host>(h: H, id: u32) {
    let graph = g(h);
    graph.unlink_observers(id);
    let node = &mut graph.nodes[id as usize];
    node.disposing = false;
    if node.handle {
        let func = node.func.take();
        let context = node.context.take();
        if let Some(func) = func {
            h.free_func(func);
        }
        drop(context);
    } else {
        graph.release(id).free(h);
    }
}

/// Disposes a just-created computation and removes it from its parent's owned list.
pub fn rollback_computation<H: Host>(h: H, id: u32) {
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
pub fn render_binding<H: Host>(h: H, func: H::Func) {
    let graph = g(h);
    if graph.owner == DISPOSED {
        h.free_func(func);
        return;
    }
    let id = graph.computation(Kind::Effect, func, H::empty());
    let generation = graph.generation(id);
    update_computation(h, id);

    let graph = g(h);
    if graph.left(id, generation) {
        return;
    }
    let node = &graph.nodes[id as usize];
    if !node.sources.is_empty() || node.state != CLEAN {
        return;
    }
    if node.owned.is_empty()
        && node.cleanups.is_empty()
        && !node.owner_exported
        && !node.handle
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
pub fn memo<H: Host>(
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
    graph.nodes[id as usize].handle = handle;
    if gone {
        dispose(h, id);
    }
    id
}

/// Makes an effect of `func` under the current owner. A render effect runs
/// at once (inside a round too); a user effect waits for the round to end
/// or is queued for the next [`flush`].
pub fn effect<H: Host>(h: H, kind: Kind, func: H::Func, value: H::Value) -> u32 {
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
                graph.pending_effects.push((id, generation));
                graph.take_flush_trigger()
            }
        };
        if notify {
            h.schedule_flush();
        }
    } else {
        update_computation(h, id);
    }
    id
}

/// Queues a paint effect under the current owner.
pub fn paint_effect<H: Host>(h: H, func: H::Func, value: H::Value) -> u32 {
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
pub fn run_paints<H: Host>(h: H) {
    struct Painting<H: Host>(H);

    impl<H: Host> Drop for Painting<H> {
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
    let mut taken = std::mem::take(&mut graph.paints);
    let mut idx = 0;
    while idx < taken.len() {
        if h.should_abort() {
            let mut rest = taken.split_off(idx);
            let graph = g(h);
            rest.append(&mut graph.paints);
            graph.paints = rest;
            break;
        }
        let (id, generation) = taken[idx];
        idx += 1;
        let graph = g(h);
        if graph.left(id, generation) || graph.nodes[id as usize].disposed {
            continue;
        }
        let mut owner = graph.owner_of(id);
        while is_node(owner) && !graph.outdated(owner) {
            owner = graph.owner_of(owner);
        }
        let node = &graph.nodes[id as usize];
        let pending_sources = node.state == PENDING
            && node
                .sources
                .iter()
                .any(|&(source, _)| graph.outdated(source));
        if is_node(owner) || pending_sources {
            graph.paints.push((id, generation));
        } else if node.state == PENDING {
            // The update phase brought all its sources current without a change.
            graph.nodes[id as usize].state = CLEAN;
        } else if node.state == STALE {
            update_computation(h, id);
        }
    }
    let notify = {
        let graph = g(h);
        for (id, generation) in std::mem::take(&mut graph.paint_deferred) {
            if graph.left(id, generation) || graph.nodes[id as usize].disposed {
                continue;
            }
            let mut owner = graph.owner_of(id);
            while is_node(owner) {
                let n = &graph.nodes[owner as usize];
                if n.kind == Kind::Paint && n.state != CLEAN && !n.disposed {
                    break;
                }
                owner = graph.owner_of(owner);
            }
            let queue = if is_node(owner) {
                &mut graph.paint_deferred
            } else if graph.kind(id) == Kind::Memo {
                &mut graph.pending_updates
            } else {
                &mut graph.pending_effects
            };
            queue.push((id, generation));
        }
        graph.take_flush_trigger()
    };
    if notify {
        h.schedule_flush();
    }
}

/// Drains pending memo updates and effects synchronously.
pub fn flush<H: Host>(h: H) {
    let graph = g(h);
    if graph.updates.is_some() {
        return;
    }
    if !graph.has_pending() {
        graph.flush_scheduled = false;
        return;
    }
    run_updates(h, false, || {});
}

/// Runs `f` with writes auto-batched, then drains pending updates and effects synchronously.
pub fn flush_with<H: Host, R>(h: H, f: impl FnOnce() -> R) -> R {
    run_updates(h, false, f)
}

pub(super) struct Scope<H: Host> {
    pub(super) host: H,
    pub(super) owner: Option<SavedOwner>,
    pub(super) listener: Option<SavedOwner>,
}

impl<H: Host> Drop for Scope<H> {
    fn drop(&mut self) {
        let graph = g(self.host);
        if let Some(listener) = self.listener {
            graph.leave_listener(listener);
        }
        if let Some(owner) = self.owner {
            graph.leave_owner(owner);
        }
    }
}

/// Runs `f` with no listener (untracked).
pub fn untracked<H: Host, R>(h: H, f: impl FnOnce() -> R) -> R {
    let _scope = Scope {
        host: h,
        owner: None,
        listener: Some(g(h).enter_listener(NONE)),
    };
    f()
}

/// Runs `f` under owner `owner` with no listener, as a root runs (what `f`
/// makes runs at once).
pub fn with_owner<H: Host, R>(h: H, owner: u32, f: impl FnOnce() -> R) -> R {
    let graph = g(h);
    let _scope = Scope {
        host: h,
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
pub fn with_root<H: Host, R>(h: H, f: impl FnOnce() -> R) -> (u32, R) {
    let id = new_root(h);
    (id, with_owner(h, id, f))
}

/// The root [`with_root`] runs under: a new one, or [`DISPOSED`].
#[cfg_attr(target_arch = "wasm32", inline(never))]
pub(super) fn new_root<H: Host>(h: H) -> u32 {
    let graph = g(h);
    if graph.owner == DISPOSED {
        DISPOSED
    } else {
        graph.root()
    }
}

/// [`with_root`] as if run under `owner`: what is made later (a list's
/// rows) sees that owner's context.
pub fn with_root_under<H: Host, R>(h: H, owner: u32, f: impl FnOnce() -> R) -> (u32, R) {
    let graph = g(h);
    let live = graph.is_live_owner(owner);
    let _scope = Scope {
        host: h,
        owner: Some(graph.enter_owner(if live { owner } else { NONE })),
        listener: None,
    };
    with_root(h, f)
}

/// Disposes root `root` with owner `owner` as well, before what `owner`
/// made: a root made under one owner, whose context it sees, that cannot
/// outlive another. Nothing when either is gone. The root may still go
/// first on its own.
pub fn dispose_with<H: Host>(h: H, root: u32, owner: u32) {
    g(h).add_companion(root, owner);
}

/// Disposes owner `id`, untracked.
pub fn dispose_owner<H: Host>(h: H, id: u32) {
    untracked(h, || dispose(h, id));
}

/// Whether handle `(id, generation)` names a live, undisposed owner.
pub fn is_owner_live<H: Host>(h: H, id: u32, generation: u32) -> bool {
    let graph = g(h);
    graph.is_live_owner(id) && graph.live(id, generation, u32::MAX)
}
