//! Render-thread reactive arena. Values stay in the embedding runtime; edges
//! are paired indices. No arena borrow survives a call into user code.
//! Render effects run their second phase only when the computed value changes.
//! The effect body runs under its render effect's owner so consumers such as
//! Portal and FocusTrap can attach children and cleanup to that phase.
use std::cell::{Cell, RefCell};
use std::marker::PhantomData;
use std::rc::Rc;

pub const NONE: u32 = u32::MAX;
// Raw identities must stay exact in a JavaScript Number. Exhausted slots retire.
const MAX_GENERATION: u32 = (1 << 21) - 1;
const MAX_NODE_RUNS_PER_FLUSH: u16 = 100;
const MAX_FLUSH_PASSES: u32 = 1_000;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind {
    Signal,
    Memo,
    RenderEffect,
    TrackedEffect,
    Root,
    Free,
}

#[derive(Clone, Copy, Debug)]
pub struct Edge {
    pub node: u32,
    pub index: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Id {
    index: u32,
    generation: u32,
}
impl Id {
    pub fn to_raw(self) -> u64 {
        (u64::from(self.generation) << 32) | u64::from(self.index)
    }
    pub fn from_raw(raw: u64) -> Self {
        let [a, b, c, d, e, f, g, h] = raw.to_le_bytes();
        Self {
            index: u32::from_le_bytes([a, b, c, d]),
            generation: u32::from_le_bytes([e, f, g, h]),
        }
    }
}

pub enum CallResult<V, C> {
    Value {
        value: Option<V>,
        cleanup: Option<C>,
    },
    Failed,
}

/// `prev` is owned by the call. Functions and cleanup registrations are owned
/// by the arena. Implementations can re-enter `graph`, including from cleanup.
pub trait Eval: Copy + 'static {
    type Value;
    type Func;
    type Cleanup;
    fn dup(self, value: &Self::Value) -> Self::Value;
    fn free(self, value: Self::Value);
    fn call(
        self,
        graph: &Graph<Self>,
        func: &Self::Func,
        prev: Option<Self::Value>,
    ) -> CallResult<Self::Value, Self::Cleanup>;
    fn effect(
        self,
        graph: &Graph<Self>,
        func: &Self::Func,
        prev: Option<Self::Value>,
    ) -> CallResult<Self::Value, Self::Cleanup> {
        self.call(graph, func, prev)
    }
    fn same(self, a: &Self::Value, b: &Self::Value) -> bool;
    fn run_cleanup(self, graph: &Graph<Self>, cleanup: Self::Cleanup);
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum State {
    Clean,
    Check,
    Dirty,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum OwnerList {
    None,
    Compute,
    Effect,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Phase {
    Update = 0,
    Paint = 1,
}

impl Phase {
    #[inline]
    fn idx(self) -> usize {
        self as usize
    }
}

#[derive(Clone, Copy)]
enum Queue {
    Render,
    Pending,
    Tracked,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum TopStatus {
    Ready,
    Doomed,
    Deferred,
}

struct Teardown<E: Eval> {
    index: u32,
    recycle: bool,
    effect_cleanups: Vec<E::Cleanup>,
    cleanups: Vec<E::Cleanup>,
    effect_cleanup: Option<E::Cleanup>,
    value: Option<E::Value>,
    func: Option<E::Func>,
    effect: Option<E::Func>,
}

enum DisposeStep {
    Visit(Id),
    Emit(usize),
}

pub struct Node<V, F, C> {
    pub kind: Kind,
    pub generation: u32,
    pub value: Option<V>,
    pub func: Option<F>,
    pub effect: Option<F>,
    pub owner: u32,
    pub sources: Vec<Edge>,
    pub observers: Vec<Edge>,
    pub cleanups: Vec<C>,
    first_child: u32,
    last_child: u32,
    effect_first_child: u32,
    effect_last_child: u32,
    prev_sibling: u32,
    next_sibling: u32,
    owner_list: OwnerList,
    owner_depth: u32,
    has_context: bool,
    nearest_context: u32,
    effect_cleanups: Vec<C>,
    state: State,
    phase: Phase,
    running: bool,
    in_compute: bool,
    queued: bool,
    effect_pending: bool,
    effect_cleanup: Option<C>,
    last_flush: u64,
    compute_runs: u16,
    effect_runs: u16,
}
struct Arena<E: Eval> {
    nodes: Vec<Node<E::Value, E::Func, E::Cleanup>>,
    free: Vec<u32>,
    live_count: u64,
    render_queues: [Vec<Id>; 2],
    render_effect_queues: [Vec<Id>; 2],
    tracked_queues: [Vec<Id>; 2],
    dirty_render_count: [u32; 2],
    pending_effect_count: [u32; 2],
    dirty_tracked_count: [u32; 2],
    invalidate_stack: Vec<(u32, State)>,
}

pub struct Graph<E: Eval> {
    arena: RefCell<Arena<E>>,
    owner: Cell<Option<Id>>,
    reader: Cell<Option<Id>>,
    depth: Cell<u32>,
    batch_depth: Cell<u32>,
    updates: Cell<u32>,
    phase: Cell<Phase>,
    paint_blocked: Cell<bool>,
    cycle_exceeded: Cell<bool>,
    flush_id: Cell<u64>,
    // Both the graph and the embedding's values are confined to the render thread.
    thread: PhantomData<Rc<()>>,
}
impl<E: Eval> Default for Graph<E> {
    fn default() -> Self {
        Self::new()
    }
}
impl<E: Eval> Graph<E> {
    pub fn new() -> Self {
        Self {
            arena: RefCell::new(Arena {
                nodes: Vec::new(),
                free: Vec::new(),
                live_count: 0,
                render_queues: Default::default(),
                render_effect_queues: Default::default(),
                tracked_queues: Default::default(),
                dirty_render_count: [0; 2],
                pending_effect_count: [0; 2],
                dirty_tracked_count: [0; 2],
                invalidate_stack: Vec::new(),
            }),
            owner: Cell::new(None),
            reader: Cell::new(None),
            depth: Cell::new(0),
            batch_depth: Cell::new(0),
            updates: Cell::new(0),
            phase: Cell::new(Phase::Update),
            paint_blocked: Cell::new(false),
            cycle_exceeded: Cell::new(false),
            flush_id: Cell::new(0),
            thread: PhantomData,
        }
    }
    pub fn node_count(&self) -> u64 {
        self.arena.borrow().live_count
    }
    /// Marks a live owner as a context provider.
    pub fn mark_context(&self, id: Id) {
        let mut arena = self.arena.borrow_mut();
        if !arena.live(id) || arena.nodes[id.index as usize].has_context {
            return;
        }
        arena.nodes[id.index as usize].has_context = true;
        // Existing descendants can also see a context registered after allocation.
        let mut stack = Vec::new();
        arena.push_children(id.index, &mut stack);
        while let Some(index) = stack.pop() {
            let node = &mut arena.nodes[index as usize];
            node.nearest_context = id.index;
            if !node.has_context {
                arena.push_children(index, &mut stack);
            }
        }
    }
    /// Returns the nearest live ancestor marked as a context provider.
    pub fn context_owner(&self, id: Id) -> Option<Id> {
        let arena = self.arena.borrow();
        if !arena.live(id) {
            return None;
        }
        arena.id(arena.nodes[id.index as usize].nearest_context)
    }
    /// Takes and clears the flush execution limit flag.
    pub fn take_cycle_exceeded(&self) -> bool {
        self.cycle_exceeded.replace(false)
    }
    pub fn owner(&self) -> Option<Id> {
        self.owner.get().filter(|id| self.live(*id))
    }
    pub fn owner_parent(&self, id: Id) -> Option<Id> {
        let arena = self.arena.borrow();
        let node = arena.nodes.get(id.index as usize)?;
        if node.generation != id.generation || node.kind == Kind::Free {
            return None;
        }
        arena.id(node.owner)
    }
    pub fn is_live(&self, id: Id) -> bool {
        self.live(id)
    }
    pub fn push_owner(&self, owner: Option<Id>) -> Option<Id> {
        self.owner.replace(owner.filter(|id| self.live(*id)))
    }
    pub fn open_root(&self) -> Id {
        self.alloc(Kind::Root)
    }
    pub fn create_root(&self, _eval: E, scope: impl FnOnce(&Self)) -> Id {
        let id = self.open_root();
        self.run_with_owner(Some(id), scope);
        id
    }
    pub fn run_with_owner<T>(&self, owner: Option<Id>, scope: impl FnOnce(&Self) -> T) -> T {
        let previous = self.push_owner(owner);
        let reader = self.push_untrack();
        let _restore = Scope {
            graph: self,
            owner: previous,
            reader,
        };
        scope(self)
    }
    pub fn push_untrack(&self) -> Option<Id> {
        self.reader.replace(None)
    }
    pub fn pop_reader(&self, reader: Option<Id>) {
        self.reader.set(reader.filter(|id| self.live(*id)));
    }
    pub fn untrack<T>(&self, read: impl FnOnce(&Self) -> T) -> T {
        let reader = self.push_untrack();
        let _restore = Scope {
            graph: self,
            owner: self.owner.get(),
            reader,
        };
        read(self)
    }
    pub fn on_cleanup(&self, cleanup: E::Cleanup) {
        if let Some(owner) = self.owner() {
            let mut arena = self.arena.borrow_mut();
            let node = &mut arena.nodes[owner.index as usize];
            if node.kind == Kind::RenderEffect && !node.in_compute {
                node.effect_cleanups.push(cleanup);
            } else {
                node.cleanups.push(cleanup);
            }
        }
    }
    pub fn create_signal(&self, value: E::Value) -> Id {
        let id = self.alloc(Kind::Signal);
        self.arena.borrow_mut().nodes[id.index as usize].value = Some(value);
        id
    }
    pub fn create_memo(&self, func: E::Func) -> Id {
        let id = self.alloc(Kind::Memo);
        let mut arena = self.arena.borrow_mut();
        let node = &mut arena.nodes[id.index as usize];
        node.func = Some(func);
        node.state = State::Dirty;
        id
    }
    pub fn create_render_effect(&self, eval: E, compute: E::Func, effect: E::Func) {
        self.render_effect(eval, compute, effect, false);
    }
    /// Runs the effect body under its own owner only when the compute value changes.
    pub fn render_effect(&self, eval: E, compute: E::Func, effect: E::Func, scheduled: bool) {
        let id = self.alloc(Kind::RenderEffect);
        {
            let mut arena = self.arena.borrow_mut();
            let node = &mut arena.nodes[id.index as usize];
            node.func = Some(compute);
            node.effect = Some(effect);
            node.state = State::Dirty;
        }
        if !scheduled && !self.is_painting() {
            if self.update_node(eval, id, false) && self.live(id) {
                self.run_effect_body(eval, id);
            }
        } else {
            self.arena.borrow_mut().enqueue_dirty(id.index);
        }
    }
    pub fn create_tracked_effect(&self, func: E::Func) {
        self.tracked_effect(func, Phase::Update);
    }
    /// Creates an owned, tracked effect that first runs during `run_paints`.
    pub fn create_paint_effect(&self, func: E::Func) -> Id {
        self.tracked_effect(func, Phase::Paint)
    }
    fn tracked_effect(&self, func: E::Func, phase: Phase) -> Id {
        let id = self.alloc(Kind::TrackedEffect);
        let mut arena = self.arena.borrow_mut();
        let node = &mut arena.nodes[id.index as usize];
        node.func = Some(func);
        node.state = State::Dirty;
        node.phase = phase;
        arena.enqueue_dirty(id.index);
        id
    }
    pub fn get(&self, eval: E, id: Id) -> Option<E::Value> {
        if !self.live(id) {
            return None;
        }
        self.update(eval, id);
        if !self.live(id) {
            return None;
        }
        if let Some(reader) = self.reader.get().filter(|r| self.live(*r) && *r != id) {
            self.arena.borrow_mut().subscribe(id.index, reader.index);
        }
        self.arena.borrow().nodes[id.index as usize]
            .value
            .as_ref()
            .map(|v| eval.dup(v))
    }
    /// A setter only invalidates. Shell owns the two frame flush points.
    /// During paint it frees the incoming value and records a rejected write.
    pub fn set(&self, eval: E, id: Id, next: E::Value) -> bool {
        if self.is_painting() {
            self.paint_blocked.set(true);
            eval.free(next);
            return false;
        }
        if !self.live(id) {
            eval.free(next);
            return false;
        }
        let changed = {
            let arena = self.arena.borrow();
            let node = &arena.nodes[id.index as usize];
            node.kind == Kind::Signal && node.value.as_ref().is_none_or(|v| !eval.same(v, &next))
        };
        if !changed {
            eval.free(next);
            return false;
        }
        let previous = self.arena.borrow_mut().nodes[id.index as usize]
            .value
            .replace(next);
        if let Some(previous) = previous {
            eval.free(previous);
        }
        self.arena.borrow_mut().invalidate(id.index, State::Dirty);
        true
    }
    pub fn push_batch(&self) {
        self.batch_depth.set(self.batch_depth.get() + 1);
    }
    pub fn pop_batch(&self, eval: E) {
        self.pop_batch_without_flush();
        if self.batch_depth.get() == 0 {
            self.run_updates(eval);
        }
    }
    /// Ends a batch whose caller owns the next flush point.
    pub fn pop_batch_without_flush(&self) {
        self.batch_depth
            .set(self.batch_depth.get().saturating_sub(1));
    }
    pub fn batch(&self, eval: E, scope: impl FnOnce(&Self)) {
        self.push_batch();
        scope(self);
        self.pop_batch(eval);
    }
    pub fn has_updates(&self) -> bool {
        self.has_work(Phase::Update)
    }
    /// Reports dirty or pending paint effects, including their first run.
    pub fn has_paints(&self) -> bool {
        self.has_work(Phase::Paint)
    }
    /// Reports whether the graph is currently flushing paint effects.
    pub fn is_painting(&self) -> bool {
        self.phase.get() == Phase::Paint
    }
    /// Takes and clears the rejected paint-write flag.
    pub fn take_paint_blocked(&self) -> bool {
        self.paint_blocked.replace(false)
    }
    fn has_work(&self, phase: Phase) -> bool {
        let arena = self.arena.borrow();
        let p = phase.idx();
        arena.dirty_render_count[p] > 0
            || arena.pending_effect_count[p] > 0
            || arena.dirty_tracked_count[p] > 0
    }
    pub fn take_update_count(&self) -> u32 {
        self.updates.replace(0)
    }
    pub fn run_updates(&self, eval: E) {
        self.run_effects(eval, Phase::Update);
    }
    /// Flushes only paint effects through the existing effect execution order.
    /// Reentrant flushes and flushes inside a batch wait for a later call.
    pub fn run_paints(&self, eval: E) {
        self.run_effects(eval, Phase::Paint);
    }
    fn run_effects(&self, eval: E, phase: Phase) {
        if self.depth.get() > 0 || self.batch_depth.get() > 0 {
            return;
        }
        if !self.has_work(phase) {
            return;
        }
        if phase == Phase::Update {
            self.updates.set(self.updates.get().saturating_add(1));
        }
        let next_flush = self.flush_id.get().wrapping_add(1);
        self.flush_id
            .set(if next_flush == 0 { 1 } else { next_flush });
        self.depth.set(1);
        self.phase.set(phase);
        let _depth = Depth(&self.depth, &self.phase);
        let mut batch = Vec::new();
        let mut deferred_dirty = Vec::new();
        let mut deferred_pending = Vec::new();
        let mut passes = 0u32;
        while self.has_work(phase) {
            if passes >= MAX_FLUSH_PASSES {
                self.cycle_exceeded.set(true);
                break;
            }
            passes += 1;
            self.run_batch(
                eval,
                phase,
                Queue::Render,
                &mut batch,
                &mut deferred_dirty,
                &mut deferred_pending,
            );
            self.run_batch(
                eval,
                phase,
                Queue::Pending,
                &mut batch,
                &mut deferred_dirty,
                &mut deferred_pending,
            );
            if !self.has_dirty_render_effects(phase) {
                self.run_batch(
                    eval,
                    phase,
                    Queue::Tracked,
                    &mut batch,
                    &mut deferred_dirty,
                    &mut deferred_pending,
                );
            }
        }
        if !deferred_dirty.is_empty() || !deferred_pending.is_empty() {
            let mut arena = self.arena.borrow_mut();
            for id in deferred_dirty {
                if arena.live(id) && arena.nodes[id.index as usize].state != State::Clean {
                    arena.enqueue_dirty(id.index);
                }
            }
            for id in deferred_pending {
                if arena.live(id) {
                    arena.enqueue_effect_pending(id.index);
                }
            }
        }
    }
    fn run_batch(
        &self,
        eval: E,
        phase: Phase,
        queue: Queue,
        batch: &mut Vec<Id>,
        deferred_dirty: &mut Vec<Id>,
        deferred_pending: &mut Vec<Id>,
    ) {
        self.arena.borrow_mut().drain(phase, queue, batch);
        let mut remaining = batch.drain(..);
        for id in remaining.by_ref() {
            if !self.live(id) {
                continue;
            }
            match queue {
                Queue::Pending => match self.run_top(eval, id, phase) {
                    TopStatus::Doomed => {}
                    TopStatus::Deferred => deferred_pending.push(id),
                    TopStatus::Ready => {
                        let state = {
                            let arena = self.arena.borrow();
                            if !arena.live(id) {
                                continue;
                            }
                            arena.nodes[id.index as usize].state
                        };
                        if state == State::Check {
                            self.resolve_check(eval, id);
                        }
                        let status = {
                            let arena = self.arena.borrow();
                            if !arena.live(id) {
                                None
                            } else {
                                let node = &arena.nodes[id.index as usize];
                                Some((node.state == State::Dirty, node.queued))
                            }
                        };
                        match status {
                            None => {}
                            Some((true, queued)) => {
                                if queued {
                                    self.arena.borrow_mut().enqueue_effect_pending(id.index);
                                }
                            }
                            Some((false, _)) => self.run_effect_body(eval, id),
                        }
                    }
                },
                Queue::Render | Queue::Tracked => match self.run_top(eval, id, phase) {
                    TopStatus::Doomed => {}
                    TopStatus::Deferred => deferred_dirty.push(id),
                    TopStatus::Ready => self.update(eval, id),
                },
            }
            if matches!(queue, Queue::Tracked) && self.has_dirty_render_effects(phase) {
                break;
            }
        }
        let mut arena = self.arena.borrow_mut();
        for id in remaining {
            if arena.live(id) {
                match queue {
                    Queue::Pending => arena.enqueue_effect_pending(id.index),
                    Queue::Render | Queue::Tracked => {
                        if arena.nodes[id.index as usize].state != State::Clean {
                            arena.enqueue_dirty(id.index);
                        }
                    }
                }
            }
        }
    }
    fn run_top(&self, eval: E, id: Id, phase: Phase) -> TopStatus {
        let mut ancestors = [(id, false); 16];
        let mut overflow = Vec::new();
        let (len, target) = {
            let arena = self.arena.borrow();
            let mut child = &arena.nodes[id.index as usize];
            let target = child.kind;
            let mut len = 0;
            while let Some(owner) = arena.id(child.owner) {
                let entry = (owner, child.owner_list == OwnerList::Effect);
                if let Some(slot) = ancestors.get_mut(len) {
                    *slot = entry;
                    len += 1;
                } else {
                    overflow.push(entry);
                }
                child = &arena.nodes[owner.index as usize];
            }
            (len, target)
        };
        for (ancestor, through_effect) in overflow
            .into_iter()
            .rev()
            .chain(ancestors[..len].iter().rev().copied())
        {
            let (kind, ancestor_phase, state, pending) = {
                let arena = self.arena.borrow();
                if !arena.live(ancestor) {
                    return TopStatus::Doomed;
                }
                let node = &arena.nodes[ancestor.index as usize];
                (node.kind, node.phase, node.state, node.effect_pending)
            };
            if kind == Kind::RenderEffect && pending && through_effect {
                return if ancestor_phase == phase {
                    TopStatus::Doomed
                } else {
                    TopStatus::Deferred
                };
            }
            if state == State::Clean {
                continue;
            }
            match kind {
                Kind::Memo => {
                    self.update(eval, ancestor);
                    let arena = self.arena.borrow();
                    if !arena.live(ancestor)
                        || !arena.live(id)
                        || arena.nodes[ancestor.index as usize].state == State::Dirty
                    {
                        return TopStatus::Doomed;
                    }
                }
                Kind::RenderEffect if ancestor_phase == phase => {
                    self.update(eval, ancestor);
                    let arena = self.arena.borrow();
                    if !arena.live(ancestor)
                        || !arena.live(id)
                        || (through_effect && arena.nodes[ancestor.index as usize].effect_pending)
                        || arena.nodes[ancestor.index as usize].state != State::Clean
                    {
                        return TopStatus::Doomed;
                    }
                }
                Kind::TrackedEffect if ancestor_phase == phase => {
                    if target == Kind::TrackedEffect {
                        self.update(eval, ancestor);
                        let arena = self.arena.borrow();
                        if !arena.live(ancestor)
                            || !arena.live(id)
                            || arena.nodes[ancestor.index as usize].state != State::Clean
                        {
                            return TopStatus::Doomed;
                        }
                    } else {
                        if state == State::Check {
                            self.resolve_check(eval, ancestor);
                        }
                        let arena = self.arena.borrow();
                        if !arena.live(ancestor)
                            || !arena.live(id)
                            || arena.nodes[ancestor.index as usize].state == State::Dirty
                        {
                            return TopStatus::Doomed;
                        }
                    }
                }
                Kind::RenderEffect | Kind::TrackedEffect => {
                    if state == State::Check {
                        self.resolve_check(eval, ancestor);
                    }
                    let arena = self.arena.borrow();
                    if !arena.live(ancestor) || !arena.live(id) {
                        return TopStatus::Doomed;
                    }
                    if arena.nodes[ancestor.index as usize].state == State::Dirty {
                        return TopStatus::Deferred;
                    }
                }
                _ => {}
            }
        }
        if self.live(id) {
            TopStatus::Ready
        } else {
            TopStatus::Doomed
        }
    }
    pub fn dispose(&self, eval: E, id: Id) {
        if self.live(id) {
            self.dispose_nodes(eval, [id]);
        }
    }
    fn dispose_nodes(&self, eval: E, roots: impl IntoIterator<Item = Id>) {
        let mut roots_vec: Vec<Id> = roots.into_iter().collect();
        if roots_vec.is_empty() {
            return;
        }
        // Retire the whole closing subtree before running cleanups so re-entrant
        // flushes cannot invoke a doomed node after it lost its owner link.
        let ordered = {
            let mut arena = self.arena.borrow_mut();
            let mut stack = Vec::with_capacity(roots_vec.len());
            for id in roots_vec.drain(..).rev() {
                stack.push(DisposeStep::Visit(id));
            }
            let mut slots: Vec<Option<Teardown<E>>> = Vec::new();
            let mut ordered: Vec<Teardown<E>> = Vec::new();
            while let Some(step) = stack.pop() {
                match step {
                    DisposeStep::Emit(slot) => {
                        if let Some(item) = slots[slot].take() {
                            ordered.push(item);
                        }
                    }
                    DisposeStep::Visit(id) => {
                        if !arena.live(id) {
                            continue;
                        }
                        arena.clear_queued(id.index);
                        arena.clear_effect_pending(id.index);
                        arena.unlink_child(id.index);
                        arena.clear_sources(id.index);
                        arena.clear_observers(id.index);
                        arena.live_count -= 1;
                        let effect_children = arena.take_children(id.index, OwnerList::Effect);
                        let children = arena.take_children(id.index, OwnerList::Compute);
                        let node = &mut arena.nodes[id.index as usize];
                        let recycle = node.generation < MAX_GENERATION;
                        node.kind = Kind::Free;
                        node.state = State::Clean;
                        node.phase = Phase::Update;
                        node.running = false;
                        node.in_compute = false;
                        node.has_context = false;
                        node.nearest_context = NONE;
                        node.last_flush = 0;
                        node.compute_runs = 0;
                        node.effect_runs = 0;
                        node.generation += 1;
                        let slot = slots.len();
                        slots.push(Some(Teardown {
                            index: id.index,
                            recycle,
                            effect_cleanups: std::mem::take(&mut node.effect_cleanups),
                            cleanups: std::mem::take(&mut node.cleanups),
                            effect_cleanup: node.effect_cleanup.take(),
                            value: node.value.take(),
                            func: node.func.take(),
                            effect: node.effect.take(),
                        }));
                        stack.push(DisposeStep::Emit(slot));
                        for child in children.into_iter().rev() {
                            stack.push(DisposeStep::Visit(child));
                        }
                        for child in effect_children.into_iter().rev() {
                            stack.push(DisposeStep::Visit(child));
                        }
                    }
                }
            }
            ordered
        };
        let mut recycled = Vec::with_capacity(ordered.len());
        for item in ordered {
            for cleanup in item
                .effect_cleanups
                .into_iter()
                .rev()
                .chain(item.cleanups.into_iter().rev())
            {
                eval.run_cleanup(self, cleanup);
            }
            if let Some(cleanup) = item.effect_cleanup {
                eval.run_cleanup(self, cleanup);
            }
            if let Some(value) = item.value {
                eval.free(value);
            }
            drop((item.func, item.effect));
            if item.recycle {
                recycled.push(item.index);
            }
        }
        if !recycled.is_empty() {
            self.arena.borrow_mut().free.extend(recycled);
        }
    }
    pub fn clear(&self, eval: E) {
        let ids: Vec<_> = {
            let arena = self.arena.borrow();
            (0..arena.nodes.len())
                .filter_map(|i| arena.id(arena_index(i)))
                .collect()
        };
        self.dispose_nodes(eval, ids);
    }
    fn update(&self, eval: E, id: Id) {
        let state = {
            let arena = self.arena.borrow();
            if !arena.live(id) {
                return;
            }
            let node = &arena.nodes[id.index as usize];
            if node.running
                || (matches!(node.kind, Kind::RenderEffect | Kind::TrackedEffect)
                    && node.phase != self.phase.get())
            {
                return;
            }
            node.state
        };
        if state == State::Dirty || (state == State::Check && self.resolve_check(eval, id)) {
            self.update_node(eval, id, true);
        }
    }
    fn resolve_check(&self, eval: E, id: Id) -> bool {
        let mut sources = [id; 8];
        let mut overflow = Vec::new();
        let len = {
            let arena = self.arena.borrow();
            let mut len = 0;
            for source in arena.nodes[id.index as usize]
                .sources
                .iter()
                .filter_map(|e| arena.id(e.node))
            {
                if let Some(slot) = sources.get_mut(len) {
                    *slot = source;
                    len += 1;
                } else {
                    overflow.push(source);
                }
            }
            len
        };
        for source in sources[..len].iter().copied().chain(overflow) {
            self.update(eval, source);
            let arena = self.arena.borrow();
            if !arena.live(id) {
                return false;
            }
            if arena.nodes[id.index as usize].state == State::Dirty {
                return true;
            }
        }
        let mut arena = self.arena.borrow_mut();
        if arena.live(id) && arena.nodes[id.index as usize].state == State::Check {
            arena.nodes[id.index as usize].state = State::Clean;
            arena.clear_queued(id.index);
        }
        false
    }
    fn reserve_run(&self, id: Id, is_effect: bool) -> bool {
        if self.depth.get() == 0 {
            return true;
        }
        let flush = self.flush_id.get();
        let mut arena = self.arena.borrow_mut();
        if !arena.live(id) {
            return false;
        }
        let exhausted = {
            let node = &mut arena.nodes[id.index as usize];
            if node.last_flush != flush {
                node.last_flush = flush;
                node.compute_runs = 0;
                node.effect_runs = 0;
            }
            let count = if is_effect {
                &mut node.effect_runs
            } else {
                &mut node.compute_runs
            };
            if *count >= MAX_NODE_RUNS_PER_FLUSH {
                true
            } else {
                *count += 1;
                false
            }
        };
        if exhausted {
            self.cycle_exceeded.set(true);
            arena.clear_queued(id.index);
            arena.clear_effect_pending(id.index);
            arena.nodes[id.index as usize].state = State::Clean;
            return false;
        }
        true
    }
    fn cancel_run(&self, id: Id, is_effect: bool) {
        if self.depth.get() == 0 {
            return;
        }
        let flush = self.flush_id.get();
        let mut arena = self.arena.borrow_mut();
        if !arena.live(id) {
            return;
        }
        let node = &mut arena.nodes[id.index as usize];
        if node.last_flush == flush {
            let count = if is_effect {
                &mut node.effect_runs
            } else {
                &mut node.compute_runs
            };
            *count = count.saturating_sub(1);
        }
    }

    fn update_node(&self, eval: E, id: Id, enqueue_pending: bool) -> bool {
        if !self.reserve_run(id, false) {
            return false;
        }
        let (func, prev, kind, children, cleanups, cleanup) = {
            let mut arena = self.arena.borrow_mut();
            arena.clear_queued(id.index);
            let children = arena.take_children(id.index, OwnerList::Compute);
            let node = &mut arena.nodes[id.index as usize];
            node.state = State::Clean;
            node.running = true;
            node.in_compute = node.kind == Kind::RenderEffect;
            let result = (
                node.func.take(),
                node.value.take(),
                node.kind,
                children,
                std::mem::take(&mut node.cleanups),
                if node.in_compute {
                    None
                } else {
                    node.effect_cleanup.take()
                },
            );
            arena.clear_sources(id.index);
            result
        };
        if !children.is_empty() {
            self.dispose_nodes(eval, children);
        }
        for cleanup in cleanups.into_iter().rev() {
            eval.run_cleanup(self, cleanup);
        }
        if let Some(cleanup) = cleanup {
            eval.run_cleanup(self, cleanup);
        }
        let func = match func {
            Some(func) if self.live(id) => func,
            _ => {
                self.cancel_run(id, false);
                if let Some(prev) = prev {
                    eval.free(prev);
                }
                return false;
            }
        };
        let result = {
            let _scope = Scope {
                graph: self,
                owner: self.owner.replace(Some(id)),
                reader: self.reader.replace(Some(id)),
            };
            let argument = prev.as_ref().map(|v| eval.dup(v));
            if kind == Kind::TrackedEffect {
                eval.effect(self, &func, argument)
            } else {
                eval.call(self, &func, argument)
            }
        };
        if !self.live(id) {
            if let Some(prev) = prev {
                eval.free(prev);
            }
            if let CallResult::Value { value, cleanup } = result {
                if let Some(value) = value {
                    eval.free(value);
                }
                if let Some(cleanup) = cleanup {
                    eval.run_cleanup(self, cleanup);
                }
            }
            return false;
        }
        let mut next = prev;
        let mut returned_cleanup = None;
        let mut changed = false;
        if let CallResult::Value { value, cleanup } = result {
            returned_cleanup = cleanup;
            if let Some(value) = value {
                changed = next.as_ref().is_none_or(|v| !eval.same(v, &value));
                if let Some(previous) = next.replace(value) {
                    eval.free(previous);
                }
            }
        }
        let mut arena = self.arena.borrow_mut();
        let node = &mut arena.nodes[id.index as usize];
        node.func = Some(func);
        node.value = next;
        node.running = false;
        node.in_compute = false;
        if kind == Kind::TrackedEffect {
            node.effect_cleanup = returned_cleanup;
        }
        if kind == Kind::RenderEffect && changed && enqueue_pending {
            arena.enqueue_effect_pending(id.index);
        }
        if kind == Kind::Memo && changed {
            arena.invalidate(id.index, State::Dirty);
        }
        changed
    }
    fn run_effect_body(&self, eval: E, id: Id) {
        if !self.reserve_run(id, true) {
            return;
        }
        let (func, value, children, cleanups, cleanup) = {
            let mut arena = self.arena.borrow_mut();
            arena.clear_effect_pending(id.index);
            let children = arena.take_children(id.index, OwnerList::Effect);
            let node = &mut arena.nodes[id.index as usize];
            (
                node.effect.take(),
                node.value.as_ref().map(|v| eval.dup(v)),
                children,
                std::mem::take(&mut node.effect_cleanups),
                node.effect_cleanup.take(),
            )
        };
        if !children.is_empty() {
            self.dispose_nodes(eval, children);
        }
        for cleanup in cleanups.into_iter().rev() {
            eval.run_cleanup(self, cleanup);
        }
        if let Some(cleanup) = cleanup {
            eval.run_cleanup(self, cleanup);
        }
        let func = match func {
            Some(func) if self.live(id) => func,
            _ => {
                self.cancel_run(id, true);
                if let Some(value) = value {
                    eval.free(value);
                }
                return;
            }
        };
        let result = self.run_with_owner(Some(id), |graph| eval.effect(graph, &func, value));
        let cleanup = match result {
            CallResult::Value { value, cleanup } => {
                if let Some(value) = value {
                    eval.free(value);
                }
                cleanup
            }
            CallResult::Failed => None,
        };
        if self.live(id) {
            let mut arena = self.arena.borrow_mut();
            let node = &mut arena.nodes[id.index as usize];
            node.effect = Some(func);
            node.effect_cleanup = cleanup;
        } else if let Some(cleanup) = cleanup {
            eval.run_cleanup(self, cleanup);
        }
    }
    fn has_dirty_render_effects(&self, phase: Phase) -> bool {
        let arena = self.arena.borrow();
        arena.dirty_render_count[phase.idx()] > 0 || arena.pending_effect_count[phase.idx()] > 0
    }
    fn live(&self, id: Id) -> bool {
        self.arena.borrow().live(id)
    }
    fn alloc(&self, kind: Kind) -> Id {
        let mut arena = self.arena.borrow_mut();
        let index = arena.free.pop().unwrap_or_else(|| {
            let index = arena_index(arena.nodes.len());
            arena.nodes.push(Node {
                kind: Kind::Free,
                generation: 1,
                value: None,
                func: None,
                effect: None,
                owner: NONE,
                sources: vec![],
                observers: vec![],
                cleanups: vec![],
                first_child: NONE,
                last_child: NONE,
                effect_first_child: NONE,
                effect_last_child: NONE,
                prev_sibling: NONE,
                next_sibling: NONE,
                owner_list: OwnerList::None,
                owner_depth: 0,
                has_context: false,
                nearest_context: NONE,
                effect_cleanups: Vec::new(),
                state: State::Clean,
                phase: Phase::Update,
                running: false,
                in_compute: false,
                queued: false,
                effect_pending: false,
                effect_cleanup: None,
                last_flush: 0,
                compute_runs: 0,
                effect_runs: 0,
            });
            index
        });
        let owner = self.owner.get().filter(|id| arena.live(*id));
        let node = &mut arena.nodes[index as usize];
        node.kind = kind;
        node.owner_depth = 0;
        node.running = false;
        node.state = State::Clean;
        node.phase = Phase::Update;
        node.last_flush = 0;
        node.compute_runs = 0;
        node.effect_runs = 0;
        let id = Id {
            index,
            generation: node.generation,
        };
        arena.live_count += 1;
        if let Some(owner) = owner {
            arena.link_child(owner.index, index);
        }
        id
    }
}
impl<E: Eval> Arena<E> {
    fn live(&self, id: Id) -> bool {
        self.nodes
            .get(id.index as usize)
            .is_some_and(|n| n.kind != Kind::Free && n.generation == id.generation)
    }
    fn id(&self, index: u32) -> Option<Id> {
        self.nodes
            .get(index as usize)
            .filter(|n| n.kind != Kind::Free)
            .map(|n| Id {
                index,
                generation: n.generation,
            })
    }
    fn link_child(&mut self, owner: u32, index: u32) {
        let parent = &self.nodes[owner as usize];
        let list = if parent.kind == Kind::RenderEffect && !parent.in_compute {
            OwnerList::Effect
        } else {
            OwnerList::Compute
        };
        let previous = match list {
            OwnerList::Compute => parent.last_child,
            OwnerList::Effect => parent.effect_last_child,
            OwnerList::None => NONE,
        };
        let depth = parent.owner_depth + 1;
        let context = if parent.has_context {
            owner
        } else {
            parent.nearest_context
        };
        let child = &mut self.nodes[index as usize];
        child.owner = owner;
        child.owner_depth = depth;
        child.nearest_context = context;
        child.owner_list = list;
        child.prev_sibling = previous;
        if let Some(previous) = self.nodes.get_mut(previous as usize) {
            previous.next_sibling = index;
        }
        let parent = &mut self.nodes[owner as usize];
        let (first, last) = match list {
            OwnerList::Compute => (&mut parent.first_child, &mut parent.last_child),
            OwnerList::Effect => (
                &mut parent.effect_first_child,
                &mut parent.effect_last_child,
            ),
            OwnerList::None => return,
        };
        if *first == NONE {
            *first = index;
        }
        *last = index;
    }
    fn unlink_child(&mut self, index: u32) {
        let child = &mut self.nodes[index as usize];
        let owner = std::mem::replace(&mut child.owner, NONE);
        let list = std::mem::replace(&mut child.owner_list, OwnerList::None);
        let previous = std::mem::replace(&mut child.prev_sibling, NONE);
        let next = std::mem::replace(&mut child.next_sibling, NONE);
        if let Some(sibling) = self.nodes.get_mut(previous as usize) {
            sibling.next_sibling = next;
        }
        if let Some(sibling) = self.nodes.get_mut(next as usize) {
            sibling.prev_sibling = previous;
        }
        if let Some(parent) = self.nodes.get_mut(owner as usize) {
            let (first, last) = match list {
                OwnerList::Compute => (&mut parent.first_child, &mut parent.last_child),
                OwnerList::Effect => (
                    &mut parent.effect_first_child,
                    &mut parent.effect_last_child,
                ),
                OwnerList::None => return,
            };
            if *first == index {
                *first = next;
            }
            if *last == index {
                *last = previous;
            }
        }
    }
    fn take_children(&mut self, owner: u32, list: OwnerList) -> Vec<Id> {
        let mut children = Vec::new();
        loop {
            let parent = &self.nodes[owner as usize];
            let tail = match list {
                OwnerList::Compute => parent.last_child,
                OwnerList::Effect => parent.effect_last_child,
                OwnerList::None => NONE,
            };
            let Some(id) = self.id(tail) else {
                return children;
            };
            self.unlink_child(tail);
            children.push(id);
        }
    }
    fn push_children(&self, index: u32, stack: &mut Vec<u32>) {
        let node = &self.nodes[index as usize];
        for mut child in [node.first_child, node.effect_first_child] {
            while child != NONE {
                stack.push(child);
                child = self.nodes[child as usize].next_sibling;
            }
        }
    }
    fn enqueue_dirty(&mut self, index: u32) {
        match self.nodes[index as usize].kind {
            Kind::RenderEffect => self.enqueue(index, Queue::Render),
            Kind::TrackedEffect => self.enqueue(index, Queue::Tracked),
            _ => {}
        }
    }
    fn clear_queued(&mut self, index: u32) {
        match self.nodes[index as usize].kind {
            Kind::RenderEffect => self.clear_queue_entry(index, Queue::Render),
            Kind::TrackedEffect => self.clear_queue_entry(index, Queue::Tracked),
            _ => {}
        }
    }
    fn enqueue_effect_pending(&mut self, index: u32) {
        self.enqueue(index, Queue::Pending);
    }
    fn clear_effect_pending(&mut self, index: u32) {
        self.clear_queue_entry(index, Queue::Pending);
    }
    fn queue(&mut self, phase: Phase, queue: Queue) -> (&mut Vec<Id>, &mut u32) {
        let p = phase.idx();
        match queue {
            Queue::Render => (&mut self.render_queues[p], &mut self.dirty_render_count[p]),
            Queue::Pending => (
                &mut self.render_effect_queues[p],
                &mut self.pending_effect_count[p],
            ),
            Queue::Tracked => (
                &mut self.tracked_queues[p],
                &mut self.dirty_tracked_count[p],
            ),
        }
    }
    fn queue_flag(node: &mut Node<E::Value, E::Func, E::Cleanup>, queue: Queue) -> &mut bool {
        match queue {
            Queue::Pending => &mut node.effect_pending,
            Queue::Render | Queue::Tracked => &mut node.queued,
        }
    }
    fn enqueue(&mut self, index: u32, queue: Queue) {
        let node = &mut self.nodes[index as usize];
        let phase = node.phase;
        let generation = node.generation;
        if std::mem::replace(Self::queue_flag(node, queue), true) {
            return;
        }
        let (entries, count) = self.queue(phase, queue);
        *count += 1;
        if entries.len() > 256 && entries.len() > (*count as usize) * 4 {
            let mut compacted = std::mem::take(entries);
            compacted.retain(|id| {
                id.index != index
                    && self.live(*id)
                    && std::mem::replace(
                        Self::queue_flag(&mut self.nodes[id.index as usize], queue),
                        false,
                    )
            });
            for id in &compacted {
                *Self::queue_flag(&mut self.nodes[id.index as usize], queue) = true;
            }
            *self.queue(phase, queue).0 = compacted;
        }
        self.queue(phase, queue).0.push(Id { index, generation });
    }
    fn clear_queue_entry(&mut self, index: u32, queue: Queue) {
        let node = &mut self.nodes[index as usize];
        let phase = node.phase;
        if std::mem::replace(Self::queue_flag(node, queue), false) {
            let (entries, count) = self.queue(phase, queue);
            *count -= 1;
            if *count == 0 {
                entries.clear();
            }
        }
    }
    fn drain(&mut self, phase: Phase, queue: Queue, batch: &mut Vec<Id>) {
        let (entries, count) = self.queue(phase, queue);
        if *count == 0 {
            return;
        }
        *count = 0;
        std::mem::swap(entries, batch);
        batch.retain(|id| {
            self.live(*id)
                && std::mem::replace(
                    Self::queue_flag(&mut self.nodes[id.index as usize], queue),
                    false,
                )
        });
        // Preserve slot order between peers while ensuring owners precede descendants.
        batch.sort_unstable_by_key(|id| (self.nodes[id.index as usize].owner_depth, id.index));
    }
    fn subscribe(&mut self, source: u32, reader: u32) {
        let sources = &self.nodes[reader as usize].sources;
        if sources.last().is_some_and(|edge| edge.node == source)
            || sources.iter().any(|edge| edge.node == source)
        {
            return;
        }
        let oi = arena_index(self.nodes[source as usize].observers.len());
        let si = arena_index(self.nodes[reader as usize].sources.len());
        self.nodes[source as usize].observers.push(Edge {
            node: reader,
            index: si,
        });
        self.nodes[reader as usize].sources.push(Edge {
            node: source,
            index: oi,
        });
    }
    fn invalidate(&mut self, source: u32, state: State) {
        self.invalidate_stack.extend(
            self.nodes[source as usize]
                .observers
                .iter()
                .map(|e| (e.node, state)),
        );
        while let Some((index, state)) = self.invalidate_stack.pop() {
            let node = &mut self.nodes[index as usize];
            let old = node.state;
            if old == State::Dirty || (old == State::Check && state == State::Check) {
                continue;
            }
            node.state = state;
            self.enqueue_dirty(index);
            if old == State::Clean {
                self.invalidate_stack.extend(
                    self.nodes[index as usize]
                        .observers
                        .iter()
                        .map(|e| (e.node, State::Check)),
                );
            }
        }
    }
    fn clear_sources(&mut self, index: u32) {
        while let Some(edge) = self.nodes[index as usize].sources.pop() {
            let observers = &mut self.nodes[edge.node as usize].observers;
            observers.swap_remove(edge.index as usize);
            if let Some(moved) = observers.get(edge.index as usize).copied() {
                self.nodes[moved.node as usize].sources[moved.index as usize].index = edge.index;
            }
        }
    }
    fn clear_observers(&mut self, index: u32) {
        while let Some(edge) = self.nodes[index as usize].observers.pop() {
            let sources = &mut self.nodes[edge.node as usize].sources;
            sources.swap_remove(edge.index as usize);
            if let Some(moved) = sources.get(edge.index as usize).copied() {
                self.nodes[moved.node as usize].observers[moved.index as usize].index = edge.index;
            }
        }
    }
}
struct Scope<'a, E: Eval> {
    graph: &'a Graph<E>,
    owner: Option<Id>,
    reader: Option<Id>,
}
impl<E: Eval> Drop for Scope<'_, E> {
    fn drop(&mut self) {
        self.graph.owner.set(self.owner);
        self.graph.reader.set(self.reader);
    }
}
struct Depth<'a>(&'a Cell<u32>, &'a Cell<Phase>);
impl Drop for Depth<'_> {
    fn drop(&mut self) {
        self.0.set(0);
        self.1.set(Phase::Update);
    }
}

fn arena_index(value: usize) -> u32 {
    match u32::try_from(value) {
        Ok(index) => index,
        Err(_) => panic!("reactive arena exceeded its u32 address space"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Clone, Copy)]
    struct TestEval;

    impl Eval for TestEval {
        type Value = u32;
        type Func = fn(&Graph<Self>, Option<u32>) -> CallResult<u32, ()>;
        type Cleanup = ();

        fn dup(self, value: &u32) -> u32 {
            *value
        }
        fn free(self, _value: u32) {}
        fn call(
            self,
            graph: &Graph<Self>,
            func: &Self::Func,
            prev: Option<u32>,
        ) -> CallResult<u32, ()> {
            func(graph, prev)
        }
        fn same(self, a: &u32, b: &u32) -> bool {
            a == b
        }
        fn run_cleanup(self, _graph: &Graph<Self>, (): ()) {}
    }

    #[test]
    fn mount_dispose_churn_leaves_all_worklists_empty_until_a_real_update() {
        let graph = Graph::new();
        let source = graph.create_signal(0);
        for _ in 0..100_000 {
            let root = graph.create_root(TestEval, |graph| {
                graph.create_render_effect(
                    TestEval,
                    |_, _| CallResult::Value {
                        value: Some(1),
                        cleanup: None,
                    },
                    |_, _| CallResult::Value {
                        value: None,
                        cleanup: None,
                    },
                );
                graph.render_effect(
                    TestEval,
                    |_, _| panic!("disposed compute"),
                    |_, _| panic!("disposed effect"),
                    true,
                );
                graph.create_tracked_effect(|_, _| panic!("disposed tracked"));
                graph.create_paint_effect(|_, _| panic!("disposed paint"));
            });
            graph.dispose(TestEval, root);
        }
        {
            let arena = graph.arena.borrow();
            assert_eq!(arena.nodes.len(), 6);
            assert_eq!(arena.live_count, 1);
            for queues in [
                &arena.render_queues,
                &arena.render_effect_queues,
                &arena.tracked_queues,
            ] {
                assert!(queues.iter().all(Vec::is_empty));
                assert!(queues.iter().all(|queue| queue.capacity() <= 4));
            }
            assert_eq!(arena.dirty_render_count, [0; 2]);
            assert_eq!(arena.pending_effect_count, [0; 2]);
            assert_eq!(arena.dirty_tracked_count, [0; 2]);
        }
        assert!(!graph.has_updates());
        assert!(!graph.has_paints());
        assert_eq!(graph.take_update_count(), 0);
        thread_local! { static CALLS: Cell<u32> = const { Cell::new(0) }; }
        graph.create_render_effect(
            TestEval,
            |graph, _| CallResult::Value {
                value: graph.get(
                    TestEval,
                    Id {
                        index: 0,
                        generation: 1,
                    },
                ),
                cleanup: None,
            },
            |_, _| {
                CALLS.with(|calls| calls.set(calls.get() + 1));
                CallResult::Value {
                    value: None,
                    cleanup: None,
                }
            },
        );
        assert_eq!(CALLS.with(|calls| calls.replace(0)), 1);
        graph.set(TestEval, source, 1);
        assert!(graph.has_updates());
        graph.run_updates(TestEval);
        assert_eq!(CALLS.with(Cell::get), 1);
        assert!(!graph.has_updates());
        assert!(!graph.has_paints());
    }

    #[test]
    fn max_flush_passes_preserves_remaining_independent_work_for_continuation() {
        thread_local! {
            static SPAWNED: Cell<u32> = const { Cell::new(0) };
        }
        fn spawn_next(graph: &Graph<TestEval>, _: Option<u32>) -> CallResult<u32, ()> {
            let count = SPAWNED.with(|c| {
                let next = c.get() + 1;
                c.set(next);
                next
            });
            if count <= MAX_FLUSH_PASSES + 5 {
                graph.create_tracked_effect(
                    spawn_next as fn(&Graph<TestEval>, Option<u32>) -> CallResult<u32, ()>,
                );
            }
            CallResult::Value {
                value: None,
                cleanup: None,
            }
        }

        SPAWNED.with(|c| c.set(0));
        let graph = Graph::new();
        let root = graph.open_root();
        graph.run_with_owner(Some(root), |g| {
            g.create_tracked_effect(
                spawn_next as fn(&Graph<TestEval>, Option<u32>) -> CallResult<u32, ()>,
            );
        });
        graph.run_updates(TestEval);
        assert!(graph.take_cycle_exceeded());
        assert_eq!(SPAWNED.with(Cell::get), MAX_FLUSH_PASSES);
        assert!(graph.has_updates());

        // Queued tail was preserved rather than wiped to Clean; next flush finishes it.
        graph.run_updates(TestEval);
        assert!(!graph.take_cycle_exceeded());
        assert_eq!(SPAWNED.with(Cell::get), MAX_FLUSH_PASSES + 6);
        assert!(!graph.has_updates());
        graph.dispose(TestEval, root);
    }
}
