//! The reactive graph and scheduler for signals, memos, effects, owners,
//! and context. A round updates stale owners before their children.
//!
//! The graph is generic over a [`Host`]: what a value, a computation, an
//! equality, a cleanup and a context frame are, and how the graph is
//! reached. Hosts can use script values and functions or Rust values and
//! closures with the same scheduling and ownership rules.
//!
//! Nodes live in an arena with generations; edges are two-way with back
//! indices, so unlinking is a swap-remove. Nothing here holds a reference
//! to the graph across a call into the host (a computation, an equality,
//! a cleanup, or freeing a value), which may re-enter the graph: every
//! function takes a [`Host`] handle and reaches the graph through it with
//! short borrows, and values leave their node before they are freed.

use std::rc::Rc;

/// No node (no listener, no owner).
pub const NONE: u32 = u32::MAX;
/// The owner of nodes made in a root that is never disposed: they are owned
/// by nothing.
pub const UNOWNED: u32 = u32::MAX - 1;
/// The current owner once the owner that was current is disposed while it
/// runs (a listener closing the view it belongs to, then going on): what is
/// made under it is disposed at once, since what it belongs to is gone. Its
/// slot is free to be reused, so the owner is never named by id again.
pub const DISPOSED: u32 = u32::MAX - 2;

/// Whether `owner` names a node (not [`NONE`], [`UNOWNED`] or
/// [`DISPOSED`]).
#[inline]
fn is_node(owner: u32) -> bool {
    owner < DISPOSED
}

const CLEAN: u8 = 0;
const STALE: u8 = 1;
const PENDING: u8 = 2;

/// Runs of computations in one flush before it counts as an infinite loop.
const MAX_RUNS: u64 = 1_000_000;

/// Asynchronous settlement state of a reactive computation node.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum AsyncState {
    /// Synchronously settled (no in-flight async work).
    #[default]
    Ready,
    /// First async load is in flight and no settled value exists yet.
    PendingInitial,
    /// A refresh async load is in flight while keeping the previously settled value.
    PendingRefresh,
}

/// Generation and epoch token passed to [`Host::call`] for async settlement.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct AsyncToken {
    /// Arena slot index of the computation.
    pub id: u32,
    /// Slot generation when the computation started.
    pub generation: u32,
    /// Monotonic async execution epoch of this node.
    pub epoch: u64,
}

/// Outcome of running a computation via [`Host::call`].
pub enum CallOutcome<V> {
    /// Computation produced a synchronous value.
    Value(V),
    /// Computation started an async task that will settle via [`resolve_async`] / [`reject_async`].
    Pending,
    /// Computation aborted early because it read an unsettled (`PendingInitial`) upstream node.
    Suspended,
    /// Computation threw a real user error (handled by the host).
    Failed,
}

/// Outcome of reading a node via [`read_outcome`].
pub enum ReadOutcome<V> {
    /// A value is available (or probing pending state without suspending).
    Value(V),
    /// The node is still in [`AsyncState::PendingInitial`]; caller should suspend.
    Suspended,
}

/// What a node is.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind {
    /// A value that is written.
    Signal,
    /// A value computed from others, cached.
    Memo,
    /// A render effect (runs as soon as possible, before user effects).
    Effect,
    /// A user effect (after the render effects).
    UserEffect,
    /// An effect deferred until the host paint phase.
    Paint,
    /// An owner that runs nothing.
    Root,
    /// A freed slot.
    Free,
}

/// When a signal or memo counts as changed.
#[derive(Debug)]
pub enum Equals<C> {
    /// The host's default ([`Host::same`]).
    Default,
    /// Always (every write notifies).
    Never,
    /// The same truthiness ([`Host::truthy`]): a condition.
    Truthiness,
    /// The host's comparison `C` ([`Host::custom_changed`]).
    Custom(C),
}

/// What a graph stores and runs, and how its functions reach it.
///
/// # Safety
///
/// [`Host::graph`] returns the graph this handle names, and the
/// implementation guarantees that the graph's functions are its only users
/// while they hold the reference. Duplication, equality and truthiness must
/// never access the graph, directly or indirectly. Borrows end before any
/// host operation that can access the graph.
#[allow(
    unsafe_code,
    reason = "Host::graph projects the single-threaded context opaque pointer"
)]
pub unsafe trait Host: Copy + 'static {
    /// A signal's or memo's value. Owned: [`Host::dup`] makes another
    /// reference, [`Host::free`] releases one.
    type Value;
    /// A computation's function.
    type Func;
    /// A custom comparison ([`Equals::Custom`]).
    type Equals;
    /// A function run when its owner runs again or is disposed.
    type Cleanup;
    /// A context frame's content (its key and value); dropping it releases
    /// them.
    type Context;
    /// The host's own state, kept in the graph ([`Graph::data`]).
    type Data;

    /// The graph.
    ///
    /// # Safety
    ///
    /// The caller holds no other reference to the graph.
    unsafe fn graph<'a>(self) -> &'a mut Graph<Self>;
    /// The value of a node that has none (JS: `undefined`).
    fn empty() -> Self::Value;
    /// Another reference to `v`.
    fn dup(self, v: &Self::Value) -> Self::Value;
    /// Releases `v` (may re-enter the graph).
    fn free(self, v: Self::Value);
    /// Another reference to `f`.
    fn dup_func(self, f: &Self::Func) -> Self::Func;
    /// Releases `f`.
    fn free_func(self, f: Self::Func);
    /// Another reference to `e`.
    fn dup_equals(self, e: &Self::Equals) -> Self::Equals;
    /// Releases `e`.
    fn free_equals(self, e: Self::Equals);
    /// Runs computation `f` with its previous value (owned) and an [`AsyncToken`]
    /// for async settlement.
    fn call(self, f: &Self::Func, prev: Self::Value, token: AsyncToken)
    -> CallOutcome<Self::Value>;
    /// Notifies the host whenever a computation enters or leaves the suspended state.
    #[inline]
    fn on_suspend_change(self, _id: u32, _generation: u32, _suspended: bool) {}
    /// Whether `a` and `b` are the same under [`Equals::Default`] (runs no
    /// user code).
    fn same(self, a: &Self::Value, b: &Self::Value) -> bool;
    /// `v`'s truthiness, for [`Equals::Truthiness`] (runs no user code).
    fn truthy(self, v: &Self::Value) -> bool;
    /// Whether `next` counts as a change from `prev` (owned) under `e`.
    fn custom_changed(self, e: &Self::Equals, prev: Self::Value, next: &Self::Value) -> bool;
    /// Runs and releases cleanup `f`.
    fn run_cleanup(self, f: Self::Cleanup);
    /// Releases cleanup `f` without running it (a teardown).
    fn free_cleanup(self, f: Self::Cleanup);
    /// A flush ran away (an effect keeps changing what it reads): keep the
    /// error to report.
    fn runaway(self);
    /// Whether a flush should stop before running the next computation.
    #[inline]
    fn should_abort(self) -> bool {
        false
    }
    /// Notifies the host that pending updates or effects need a [`flush`].
    /// Called outside any borrow of the graph, at most once until [`flush`] starts.
    #[inline]
    fn schedule_flush(self) {}
}

/// A context frame set by a provider, and the frame it shadows.
pub struct Frame<H: Host> {
    /// The frame it shadows.
    pub parent: Option<Rc<Frame<H>>>,
    /// Its key and value.
    pub data: H::Context,
}

struct Node<H: Host> {
    kind: Kind,
    /// Bumped when the slot is reused: handles of the old node go stale.
    generation: u32,
    state: u8,
    value: H::Value,
    func: Option<H::Func>,
    equals: Equals<H::Equals>,
    /// The exec round of the last run (`None`: never ran).
    updated_at: Option<u64>,
    /// (source, its index in the source's observers)
    sources: Vec<(u32, u32)>,
    /// (observer, its index in the observer's sources)
    observers: Vec<(u32, u32)>,
    /// The owner (for a root, the one it was made under: context and
    /// `runTop` look through it, but it does not own the root).
    owner: u32,
    /// The owner's generation when the node was made under it. A root
    /// outlives the owner it was made under (that owner does not own it):
    /// once the owner is freed its slot may name another node, which the
    /// root must not take for its owner in `runTop` ([`Graph::owner_of`]).
    owner_generation: u32,
    owned: Vec<u32>,
    cleanups: Vec<H::Cleanup>,
    context: Option<Rc<Frame<H>>>,
    /// Something outside the graph names the node (a JS object, a Rust
    /// handle): its slot is freed when that goes ([`Graph::drop_handle`]).
    handle: bool,
    /// Disposed: runs no more (a memo keeps its value for its handle).
    disposed: bool,
    /// Being disposed (what it owns goes, its cleanups run): until that
    /// ends, the node is the graph's, not its handle's.
    disposing: bool,
    /// Last run of this memo failed; orthogonal to `state` so upstream
    /// invalidation still propagates through it while direct reads retry.
    failed: bool,
    /// A root or native handle can outlive the run that obtained its owner.
    owner_exported: bool,
    /// Monotonic run token of the latest started execution of this node.
    last_run: u64,
    /// Number of active downstream observer edges keeping this node alive for push updates.
    active_observers: u32,
    /// Explicit external keep-alive pin count (e.g. selector drivers).
    active_pins: u32,
    /// Asynchronous settlement state of this node.
    async_state: AsyncState,
    /// Whether this computation has ever produced a settled value.
    has_settled: bool,
    /// Monotonic per-node epoch used to discard superseded async settlements.
    async_epoch: u64,
    /// Whether this computation called [`probe_pending`] on its last run.
    tracks_pending: bool,
    /// Whether this computation is currently suspended waiting on an unsettled upstream.
    suspended: bool,
}

impl<H: Host> Node<H> {
    fn new(kind: Kind, generation: u32) -> Self {
        Node {
            kind,
            generation,
            state: CLEAN,
            value: H::empty(),
            func: None,
            equals: Equals::Default,
            updated_at: None,
            sources: Vec::new(),
            observers: Vec::new(),
            owner: NONE,
            owner_generation: 0,
            owned: Vec::new(),
            cleanups: Vec::new(),
            context: None,
            handle: false,
            disposed: false,
            disposing: false,
            failed: false,
            owner_exported: false,
            last_run: 0,
            active_observers: 0,
            active_pins: 0,
            async_state: AsyncState::Ready,
            has_settled: false,
            async_epoch: 0,
            tracks_pending: false,
            suspended: false,
        }
    }

    fn is_computation(&self) -> bool {
        matches!(
            self.kind,
            Kind::Memo | Kind::Effect | Kind::UserEffect | Kind::Paint
        )
    }

    #[inline]
    fn is_sink(&self) -> bool {
        matches!(self.kind, Kind::Effect | Kind::UserEffect | Kind::Paint)
    }

    #[inline]
    fn is_active(&self) -> bool {
        !self.disposed && (self.is_sink() || self.active_observers > 0 || self.active_pins > 0)
    }
}

/// What a freed node held, released by [`Held::free`] once the graph is no
/// longer borrowed.
#[must_use]
pub struct Held<H: Host> {
    /// The node's owned value.
    pub value: H::Value,
    /// The node's owned computation, if present.
    pub func: Option<H::Func>,
    /// The node's owned comparator, if custom.
    pub equals: Option<H::Equals>,
    /// The context held by the node.
    pub context: Option<Rc<Frame<H>>>,
}

impl<H: Host> Held<H> {
    /// Releases what the node held.
    pub fn free(self, h: H) {
        h.free(self.value);
        if let Some(f) = self.func {
            h.free_func(f);
        }
        if let Some(e) = self.equals {
            h.free_equals(e);
        }
        drop(self.context);
    }
}

/// The owner or listener that was current before a run
/// ([`Graph::enter_owner`]), with its generation and run token.
#[derive(Clone, Copy, Debug)]
pub struct SavedOwner {
    id: u32,
    generation: u32,
    last_run: u64,
}

/// The nodes and the scheduler's state.
pub struct Graph<H: Host> {
    nodes: Vec<Node<H>>,
    free: Vec<u32>,
    listener: u32,
    owner: u32,
    /// Computations to run in this round (`None`: not
    /// in a round).
    updates: Option<Vec<u32>>,
    effects: Option<Vec<u32>>,
    /// Queued memo updates waiting for the next [`flush`].
    pending_updates: Vec<(u32, u32)>,
    /// Queued effects waiting for the next [`flush`].
    pending_effects: Vec<(u32, u32)>,
    /// Update work waiting for an ancestor to settle in the paint phase.
    paint_deferred: Vec<(u32, u32)>,
    paints: Vec<(u32, u32)>,
    paint_nodes: u32,
    painting: bool,
    paint_blocked: bool,
    /// Whether [`Host::schedule_flush`] was already notified for the current pending work.
    flush_scheduled: bool,
    /// Non-empty outer flushes completed since the last [`Graph::take_flush_count`].
    flushes: u32,
    exec: u64,
    runs: u64,
    /// Monotonic per-run counter used to ignore superseded failure rollbacks.
    run_seq: u64,
    /// The generation a slot added at the end starts at: above every
    /// generation of the slots [`Graph::compact`] dropped, so a handle of a
    /// dropped node never names the node made in its place.
    floor: u32,
    /// Roots disposed with an owner other than the one they were made
    /// under, by that owner, each with its generation ([`dispose_with`]).
    companions: rustc_hash::FxHashMap<u32, Vec<(u32, u32)>>,
    /// Active [`probe_pending`] state (`Some(saw_pending)` while probing).
    pending_probe: Option<bool>,
    /// The host's own state.
    pub data: H::Data,
}

impl<H: Host> Graph<H> {
    /// An empty graph with the host's state `data`.
    pub fn new(data: H::Data) -> Self {
        Graph {
            nodes: Vec::new(),
            free: Vec::new(),
            listener: NONE,
            owner: NONE,
            updates: None,
            effects: None,
            pending_updates: Vec::new(),
            pending_effects: Vec::new(),
            paint_deferred: Vec::new(),
            paints: Vec::new(),
            paint_nodes: 0,
            painting: false,
            paint_blocked: false,
            flush_scheduled: false,
            flushes: 0,
            exec: 0,
            runs: 0,
            run_seq: 0,
            floor: 1,
            companions: rustc_hash::FxHashMap::default(),
            pending_probe: None,
            data,
        }
    }

    #[allow(
        clippy::cast_possible_truncation,
        reason = "node indices fit in the graph ID space"
    )]
    fn alloc(&mut self, kind: Kind) -> u32 {
        if kind == Kind::Paint {
            self.paint_nodes += 1;
        }
        match self.free.pop() {
            Some(id) => {
                let generation = self.nodes[id as usize].generation.wrapping_add(1).max(1);
                self.nodes[id as usize] = Node::new(kind, generation);
                id
            }
            None => {
                let len = self.nodes.len();
                assert!(
                    len < DISPOSED as usize,
                    "reactive arena exceeded its node ID space"
                );
                self.nodes.push(Node::new(kind, self.floor));
                len as u32
            }
        }
    }

    /// Gives back the slots a large tree used once it is gone: drops the
    /// free slots at the end of the arena, then lets the arena's spare
    /// room go. Freed slots are reused lowest first from then on, so those
    /// near the end empty out and go at the next compaction. Call when no
    /// round runs (the engine does when it is idle); a no-op otherwise.
    pub fn compact(&mut self) {
        if self.updates.is_some()
            || self.effects.is_some()
            || self.painting
            || !self.pending_updates.is_empty()
            || !self.pending_effects.is_empty()
            || self.free.is_empty()
        {
            return;
        }
        while let Some(n) = self.nodes.last() {
            if n.kind != Kind::Free {
                break;
            }
            self.floor = self.floor.max(n.generation.wrapping_add(1).max(1));
            self.nodes.pop();
        }
        let len = self.nodes.len();
        self.free.retain(|&id| (id as usize) < len);
        // `alloc` pops from the end: the lowest ids go first.
        self.free.sort_unstable_by(|a, b| b.cmp(a));
        shrink_spare(&mut self.nodes);
        shrink_spare(&mut self.free);
    }

    /// A new signal holding `value` (owned), compared by `equals`, named by
    /// a handle (freed with [`Graph::drop_handle`]).
    pub fn signal(&mut self, value: H::Value, equals: Equals<H::Equals>) -> u32 {
        let id = self.alloc(Kind::Signal);
        let n = &mut self.nodes[id as usize];
        let old = std::mem::replace(&mut n.value, value);
        n.equals = equals;
        n.handle = true;
        // A new node's value is empty: nothing to release.
        drop(old);
        id
    }

    /// A new signal holding `value` (owned), compared by `equals`, owned by
    /// the current owner: disposed with it (with no owner, it lives as long
    /// as the graph).
    pub fn owned_signal(&mut self, value: H::Value, equals: Equals<H::Equals>) -> u32 {
        let id = self.alloc(Kind::Signal);
        let owner = self.owner;
        let n = &mut self.nodes[id as usize];
        let old = std::mem::replace(&mut n.value, value);
        n.equals = equals;
        n.owner = if is_node(owner) { owner } else { NONE };
        drop(old);
        if is_node(owner) {
            self.nodes[id as usize].owner_generation = self.nodes[owner as usize].generation;
            self.nodes[owner as usize].owned.push(id);
        }
        id
    }

    /// Makes a computation running `func` under the current owner, with
    /// first value `value`; it has not run yet ([`update_computation`]).
    pub fn computation(&mut self, kind: Kind, func: H::Func, value: H::Value) -> u32 {
        let id = self.alloc(kind);
        let owner = self.owner;
        let context = self.context_of(owner);
        let n = &mut self.nodes[id as usize];
        n.func = Some(func);
        let old = std::mem::replace(&mut n.value, value);
        drop(old);
        n.state = STALE;
        n.owner = if is_node(owner) { owner } else { NONE };
        n.context = context;
        if is_node(owner) {
            self.nodes[id as usize].owner_generation = self.nodes[owner as usize].generation;
            self.nodes[owner as usize].owned.push(id);
        }
        id
    }

    /// A new root owner under the current owner (context passes through
    /// it; the current owner does not own it).
    pub fn root(&mut self) -> u32 {
        let current = self.export_owner();
        let id = self.alloc(Kind::Root);
        let context = self.context_of(current);
        let n = &mut self.nodes[id as usize];
        n.owner = if current == DISPOSED { NONE } else { current };
        n.context = context;
        if is_node(current) {
            self.nodes[id as usize].owner_generation = self.nodes[current as usize].generation;
        }
        id
    }

    /// The context frames owner `owner` sees, innermost first (none for
    /// [`NONE`], [`UNOWNED`] and [`DISPOSED`]).
    pub fn context_of(&self, owner: u32) -> Option<Rc<Frame<H>>> {
        if !is_node(owner) {
            return None;
        }
        self.nodes[owner as usize].context.clone()
    }

    /// The context frames the current owner sees, innermost first.
    pub fn context(&self) -> Option<Rc<Frame<H>>> {
        self.context_of(self.owner)
    }

    /// Sets a context frame on the current owner: it and what is made under
    /// it from now on see `data`. Returns the frame it replaced, to drop
    /// once the graph is no longer borrowed (`None` without an owner, and
    /// `data` comes back).
    pub fn provide(&mut self, data: H::Context) -> Result<Option<Rc<Frame<H>>>, H::Context> {
        let owner = self.owner;
        if !is_node(owner) {
            return Err(data);
        }
        let parent = self.nodes[owner as usize].context.clone();
        let frame = Rc::new(Frame { parent, data });
        Ok(self.nodes[owner as usize].context.replace(frame))
    }

    /// Whether handle (`id`, `generation`) still names its node; `mask`
    /// keeps the bits of the generation a handle holds.
    pub fn live(&self, id: u32, generation: u32, mask: u32) -> bool {
        self.nodes
            .get(id as usize)
            .is_some_and(|n| n.generation & mask == generation & mask && n.kind != Kind::Free)
    }

    /// The slots in use and all slots (freed ones are reused).
    pub fn slots(&self) -> (usize, usize) {
        (self.nodes.len() - self.free.len(), self.nodes.len())
    }

    /// Node `id`'s generation (for a handle).
    pub fn generation(&self, id: u32) -> u32 {
        self.nodes[id as usize].generation
    }

    /// The owner of node `id` (for a root, the slot it was made under: an
    /// owner that re-makes its root in place, as a region does, is found
    /// through it again).
    pub fn parent(&self, id: u32) -> u32 {
        self.nodes[id as usize].owner
    }

    /// Node `id`'s owner for `runTop`, or [`NONE`] once the slot it named
    /// was freed (a root whose owner went: the slot may name another node
    /// now, maybe one under the root itself, which would close the walk up
    /// the owners into a loop).
    fn owner_of(&self, id: u32) -> u32 {
        let n = &self.nodes[id as usize];
        let owner = n.owner;
        if !is_node(owner) {
            return owner;
        }
        if self.live(owner, n.owner_generation, u32::MAX) {
            owner
        } else {
            NONE
        }
    }

    /// Node `id`'s kind.
    pub fn kind(&self, id: u32) -> Kind {
        self.nodes[id as usize].kind
    }

    /// Whether node `id` was disposed.
    pub fn disposed(&self, id: u32) -> bool {
        self.nodes[id as usize].disposed
    }

    /// Whether computation `id` is to run again before its value is
    /// current (what it reads changed, here or upstream).
    pub fn outdated(&self, id: u32) -> bool {
        self.nodes[id as usize].state != CLEAN
    }

    /// Whether slot `id` no longer holds the node of generation
    /// `generation`: freed, or made another node since.
    fn left(&self, id: u32, generation: u32) -> bool {
        !self.live(id, generation, u32::MAX)
    }

    /// Node `id`'s value (untracked; a disposed memo keeps its last one).
    pub fn value(&self, id: u32) -> &H::Value {
        &self.nodes[id as usize].value
    }

    /// Replaces node `id`'s value with `value`, without notifying: the old
    /// one, to change and write back ([`write`]).
    pub fn replace_value(&mut self, id: u32, value: H::Value) -> H::Value {
        std::mem::replace(&mut self.nodes[id as usize].value, value)
    }

    /// Node `id`'s custom comparison, if it has one.
    pub fn custom_equals(&self, id: u32) -> Option<&H::Equals> {
        match &self.nodes[id as usize].equals {
            Equals::Custom(e) => Some(e),
            _ => None,
        }
    }

    /// Node `id`'s comparison.
    pub fn set_equals(&mut self, id: u32, equals: Equals<H::Equals>) -> Equals<H::Equals> {
        std::mem::replace(&mut self.nodes[id as usize].equals, equals)
    }

    /// Marks node `id` as already having a settled initial value (e.g. `initialValue`).
    pub fn mark_settled(&mut self, id: u32) {
        self.nodes[id as usize].has_settled = true;
    }

    /// Whether a [`probe_pending`] call is currently active on the graph.
    pub fn is_probing_pending(&self) -> bool {
        self.pending_probe.is_some()
    }

    /// Node `id`'s current [`AsyncState`].
    pub fn async_state(&self, id: u32) -> AsyncState {
        self.nodes[id as usize].async_state
    }

    /// Whether `token` still names the live, undisposed, latest async epoch of its node.
    pub fn is_async_token_live(&self, token: AsyncToken) -> bool {
        self.live(token.id, token.generation, u32::MAX) && {
            let n = &self.nodes[token.id as usize];
            !n.disposed && n.async_epoch == token.epoch
        }
    }

    /// Tracks `id` into the current listener without re-running `id`.
    pub fn track_node(&mut self, id: u32) {
        if !self.nodes[id as usize].disposed {
            self.track(id);
        }
    }

    /// Whether `(id, generation)` is a live memo that currently has downstream observers.
    pub fn is_memo_with_observers(&self, id: u32, generation: u32) -> bool {
        self.live(id, generation, u32::MAX) && {
            let n = &self.nodes[id as usize];
            !n.disposed && n.kind == Kind::Memo && !n.observers.is_empty()
        }
    }

    /// Whether `id` or any transitive source computation is currently pending.
    fn has_pending_in_subgraph(&self, root: u32) -> bool {
        if self.nodes[root as usize].async_state != AsyncState::Ready {
            return true;
        }
        let mut stack = vec![root];
        let mut visited = rustc_hash::FxHashSet::default();
        visited.insert(root);
        while let Some(node_id) = stack.pop() {
            let entry = &self.nodes[node_id as usize];
            if entry.disposed || entry.kind == Kind::Free {
                continue;
            }
            for &(src, _) in &entry.sources {
                if !visited.insert(src) {
                    continue;
                }
                let s = &self.nodes[src as usize];
                if s.disposed || s.kind == Kind::Free {
                    continue;
                }
                if s.async_state != AsyncState::Ready {
                    return true;
                }
                if s.kind == Kind::Memo {
                    stack.push(src);
                }
            }
        }
        false
    }

    /// Marks node `id` as named by a handle.
    pub fn set_handle(&mut self, id: u32) {
        self.nodes[id as usize].handle = true;
    }

    /// Whether node `id`'s handle owns what the node holds: it is freed with
    /// the handle ([`Self::drop_handle`]), as a signal or a disposed
    /// computation is. A live computation belongs to its owner and outlives
    /// its handle, so what it holds is not the handle's (a garbage collector
    /// must not count it among the handle's children); so does one being
    /// disposed, until that ends ([`dispose`] frees it then).
    pub fn held_by_handle(&self, id: u32) -> bool {
        let n = &self.nodes[id as usize];
        n.kind == Kind::Signal || (n.disposed && !n.disposing)
    }

    /// The handle of node `id` went: a signal, or a disposed computation,
    /// is freed now (what it held comes back, to free once the graph is no
    /// longer borrowed).
    pub fn drop_handle(&mut self, id: u32) -> Option<Held<H>> {
        self.nodes[id as usize].handle = false;
        if self.held_by_handle(id) {
            self.unlink_observers(id);
            Some(self.release(id))
        } else {
            None
        }
    }

    /// The current owner.
    pub fn owner(&self) -> u32 {
        self.owner
    }

    /// Keeps the current owner live when a native caller retains its identity.
    pub fn export_owner(&mut self) -> u32 {
        let owner = self.owner;
        if is_node(owner) {
            self.nodes[owner as usize].owner_exported = true;
        }
        owner
    }

    /// Sets the current owner; returns the previous one.
    pub fn set_owner(&mut self, owner: u32) -> u32 {
        std::mem::replace(&mut self.owner, owner)
    }

    /// Makes `owner` current for a run; returns the previous owner, to put
    /// back with [`Self::leave_owner`].
    pub fn enter_owner(&mut self, owner: u32) -> SavedOwner {
        let previous = std::mem::replace(&mut self.owner, owner);
        self.save(previous)
    }

    /// Puts back the owner [`Self::enter_owner`] saved: [`DISPOSED`] if it
    /// was disposed meanwhile (its slot may name another node now).
    pub fn leave_owner(&mut self, saved: SavedOwner) {
        self.owner = self.kept(saved, DISPOSED);
    }

    /// `id` with its generation and run token, to tell after a run whether
    /// its slot still holds that same execution ([`Self::kept`]).
    fn save(&self, id: u32) -> SavedOwner {
        let (generation, last_run) = if is_node(id) {
            let n = &self.nodes[id as usize];
            (n.generation, n.last_run)
        } else {
            (0, 0)
        };
        SavedOwner {
            id,
            generation,
            last_run,
        }
    }

    /// The node `saved` names, or `gone` if it was disposed or superseded by
    /// a newer run since it was saved.
    fn kept(&self, saved: SavedOwner, gone: u32) -> u32 {
        if !is_node(saved.id) {
            return saved.id;
        }
        let n = &self.nodes[saved.id as usize];
        if n.generation == saved.generation && !n.disposed && n.last_run == saved.last_run {
            saved.id
        } else {
            gone
        }
    }

    /// The current listener (what reads track into).
    pub fn listener(&self) -> u32 {
        self.listener
    }

    /// Sets the current listener; returns the previous one.
    pub fn set_listener(&mut self, listener: u32) -> u32 {
        std::mem::replace(&mut self.listener, listener)
    }

    /// Makes `listener` current for a run; returns the previous listener,
    /// to put back with [`Self::leave_listener`].
    fn enter_listener(&mut self, listener: u32) -> SavedOwner {
        let previous = std::mem::replace(&mut self.listener, listener);
        self.save(previous)
    }

    /// Puts back the listener [`Self::enter_listener`] saved: [`NONE`] if
    /// it was disposed meanwhile. Its slot may hold another computation by
    /// then, which the rest of the disposed one's run would track into.
    fn leave_listener(&mut self, saved: SavedOwner) {
        self.listener = self.kept(saved, NONE);
    }

    /// Whether a live owner owns what runs now.
    pub fn has_owner(&self) -> bool {
        self.is_live_owner(self.owner)
    }

    /// Whether node `id` is a live owner (not disposed).
    pub fn is_live_owner(&self, id: u32) -> bool {
        is_node(id)
            && self
                .nodes
                .get(id as usize)
                .is_some_and(|n| n.kind != Kind::Free && !n.disposed)
    }

    /// Adds cleanup `f` to the current owner; gives it back without one
    /// (and under [`DISPOSED`], where the host runs it at once).
    pub fn on_cleanup(&mut self, f: H::Cleanup) -> Result<(), H::Cleanup> {
        if !is_node(self.owner) {
            return Err(f);
        }
        self.nodes[self.owner as usize].cleanups.push(f);
        Ok(())
    }

    /// Removes from owner `id` the first cleanup `matches` accepts, which
    /// then never runs: what it was to undo ended by itself.
    pub fn remove_cleanup(
        &mut self,
        id: u32,
        matches: impl Fn(&H::Cleanup) -> bool,
    ) -> Option<H::Cleanup> {
        if !is_node(id) {
            return None;
        }
        let cleanups = &mut self.nodes.get_mut(id as usize)?.cleanups;
        let at = cleanups.iter().position(matches)?;
        Some(cleanups.remove(at))
    }

    /// Whether a round is running (its end reports errors).
    pub fn in_round(&self) -> bool {
        self.updates.is_some()
    }

    /// Whether effects are being collected (a new user effect waits for
    /// them).
    pub fn collecting_effects(&self) -> bool {
        self.effects.is_some()
    }

    /// A round ended: the runaway count starts over.
    pub fn reset_runs(&mut self) {
        self.runs = 0;
    }

    /// Queues user effect `id` after the render effects of the round.
    pub fn queue_effect(&mut self, id: u32) {
        match &mut self.effects {
            Some(q) => q.push(id),
            None => self.effects = Some(vec![id]),
        }
    }

    /// Whether there is paint work waiting for the host.
    pub fn has_paints(&self) -> bool {
        !self.paints.is_empty()
    }

    /// Whether updates or effects are queued for the next [`flush`].
    pub fn has_pending(&self) -> bool {
        !self.pending_updates.is_empty() || !self.pending_effects.is_empty()
    }

    /// Whether updates, effects, or paint-blocked work remain deferred.
    pub fn has_deferred(&self) -> bool {
        self.has_pending() || !self.paint_deferred.is_empty()
    }

    /// Returns and clears the count of non-empty outer flushes.
    pub fn take_flush_count(&mut self) -> u32 {
        std::mem::take(&mut self.flushes)
    }

    fn take_flush_trigger(&mut self) -> bool {
        if self.updates.is_none() && self.has_pending() && !self.flush_scheduled {
            self.flush_scheduled = true;
            true
        } else {
            false
        }
    }

    /// Whether the host is running deferred paint work.
    pub fn is_painting(&self) -> bool {
        self.painting
    }

    /// Whether a write was rejected during paint since the last call.
    pub fn take_paint_blocked(&mut self) -> bool {
        std::mem::take(&mut self.paint_blocked)
    }

    fn queue_observer(&mut self, id: u32) {
        let node = &self.nodes[id as usize];
        if node.kind == Kind::Memo && !node.is_active() {
            return;
        }
        if self.updates.is_some() {
            match self.kind(id) {
                Kind::Memo => self.queue_update(id),
                Kind::Paint => self.paints.push((id, self.generation(id))),
                _ => self.queue_effect(id),
            }
        } else {
            let generation = self.generation(id);
            match self.kind(id) {
                Kind::Memo => self.pending_updates.push((id, generation)),
                Kind::Paint => self.paints.push((id, generation)),
                _ => self.pending_effects.push((id, generation)),
            }
        }
    }

    fn activate_upstream(&mut self, source: u32) {
        let mut stack = vec![source];
        while let Some(id) = stack.pop() {
            let node = &mut self.nodes[id as usize];
            if node.disposed || node.kind == Kind::Free {
                continue;
            }
            let was_active = node.is_active();
            node.active_observers = node.active_observers.saturating_add(1);
            if !was_active && node.kind == Kind::Memo {
                stack.extend(node.sources.iter().map(|&(src, _)| src));
            }
        }
    }

    fn deactivate_upstream(&mut self, source: u32) {
        let mut stack = vec![source];
        while let Some(id) = stack.pop() {
            let node = &mut self.nodes[id as usize];
            if node.kind == Kind::Free {
                continue;
            }
            let was_active = node.is_active();
            node.active_observers = node.active_observers.saturating_sub(1);
            if was_active && !node.is_active() && node.kind == Kind::Memo {
                stack.extend(node.sources.iter().map(|&(src, _)| src));
            }
        }
    }

    /// Pins node `id` as active so push updates schedule it even without downstream sinks.
    pub fn pin_active(&mut self, id: u32) {
        let node = &mut self.nodes[id as usize];
        if node.disposed || node.kind == Kind::Free {
            return;
        }
        let was_active = node.is_active();
        node.active_pins = node.active_pins.saturating_add(1);
        if !was_active && node.kind == Kind::Memo {
            let sources: Vec<u32> = node.sources.iter().map(|&(src, _)| src).collect();
            for src in sources {
                self.activate_upstream(src);
            }
        }
    }

    /// Releases a keep-alive pin acquired with [`Self::pin_active`].
    pub fn unpin_active(&mut self, id: u32) {
        let node = &mut self.nodes[id as usize];
        if node.kind == Kind::Free {
            return;
        }
        let was_active = node.is_active();
        node.active_pins = node.active_pins.saturating_sub(1);
        if was_active && !node.is_active() && node.kind == Kind::Memo {
            let sources: Vec<u32> = node.sources.iter().map(|&(src, _)| src).collect();
            for src in sources {
                self.deactivate_upstream(src);
            }
        }
    }

    fn queue_update(&mut self, id: u32) {
        match &mut self.updates {
            Some(q) => q.push(id),
            None => self.updates = Some(vec![id]),
        }
    }

    #[allow(
        clippy::cast_possible_truncation,
        reason = "reverse edge indices fit in the graph ID space"
    )]
    fn track(&mut self, id: u32) {
        let l = self.listener;
        if l == NONE || l == UNOWNED {
            return;
        }
        // Only a live computation takes sources: it unlinks them before its
        // slot is freed (when it runs again or is disposed). One disposed
        // during its own run stays the listener until the run returns; one
        // disposed in a nested run is not put back (`leave_listener`), as
        // its slot may hold another node by then.
        let n = &self.nodes[l as usize];
        if n.disposed || !n.is_computation() {
            return;
        }
        // Repeated reads of the same source make one edge.
        let observers = &self.nodes[id as usize].observers;
        let repeated = if n.sources.len() <= observers.len() {
            n.sources.iter().any(|&(source, _)| source == id)
        } else {
            observers.iter().any(|&(observer, _)| observer == l)
        };
        if repeated {
            return;
        }
        let slot = observers.len() as u32;
        let back = self.nodes[l as usize].sources.len() as u32;
        self.nodes[l as usize].sources.push((id, slot));
        self.nodes[id as usize].observers.push((l, back));
        if self.nodes[l as usize].is_active() {
            self.activate_upstream(id);
        }
    }

    fn unlink_sources_with_active(&mut self, id: u32, was_active: bool) {
        while let Some((src, slot)) = self.nodes[id as usize].sources.pop() {
            let obs = &mut self.nodes[src as usize].observers;
            let Some(last) = obs.pop() else { continue };
            if (slot as usize) < obs.len() {
                obs[slot as usize] = last;
                self.nodes[last.0 as usize].sources[last.1 as usize].1 = slot;
            }
            if was_active {
                self.deactivate_upstream(src);
            }
        }
    }

    fn unlink_observers(&mut self, id: u32) {
        self.nodes[id as usize].active_observers = 0;
        while let Some((o, slot)) = self.nodes[id as usize].observers.pop() {
            let srcs = &mut self.nodes[o as usize].sources;
            let Some(last) = srcs.pop() else { continue };
            if (slot as usize) < srcs.len() {
                srcs[slot as usize] = last;
                self.nodes[last.0 as usize].observers[last.1 as usize].1 = slot;
            }
        }
    }

    /// Frees slot `id`: what it held, to be freed by the caller once no
    /// borrow of the graph is live.
    fn release(&mut self, id: u32) -> Held<H> {
        let n = &mut self.nodes[id as usize];
        if n.kind == Kind::Paint {
            self.paint_nodes = self.paint_nodes.saturating_sub(1);
        }
        let held = Held {
            value: std::mem::replace(&mut n.value, H::empty()),
            func: n.func.take(),
            equals: match std::mem::replace(&mut n.equals, Equals::Default) {
                Equals::Custom(e) => Some(e),
                _ => None,
            },
            context: n.context.take(),
        };
        n.kind = Kind::Free;
        n.handle = false;
        n.disposed = true;
        self.free.push(id);
        held
    }

    fn mark_downstream(&mut self, id: u32) {
        let mut stack = Vec::new();
        let (mut source, mut index) = (id, 0);
        loop {
            let Some(&(observer, _)) = self.nodes[source as usize].observers.get(index) else {
                let Some(parent) = stack.pop() else { break };
                (source, index) = parent;
                continue;
            };
            index += 1;
            let node = &mut self.nodes[observer as usize];
            if node.state == CLEAN && !node.disposed {
                node.state = PENDING;
                let downstream = !node.observers.is_empty();
                self.queue_observer(observer);
                if downstream {
                    stack.push((source, index));
                    (source, index) = (observer, 0);
                }
            }
        }
    }

    /// Frees every value the graph holds, for a teardown (no host code runs
    /// from here on but releasing).
    pub fn free_all(&mut self, h: H) {
        for n in &mut self.nodes {
            if n.kind == Kind::Free {
                continue;
            }
            h.free(std::mem::replace(&mut n.value, H::empty()));
            if let Some(f) = n.func.take() {
                h.free_func(f);
            }
            if let Equals::Custom(e) = std::mem::replace(&mut n.equals, Equals::Default) {
                h.free_equals(e);
            }
            for f in n.cleanups.drain(..) {
                h.free_cleanup(f);
            }
            n.context = None;
            n.kind = Kind::Free;
        }
        self.paints.clear();
        self.paint_nodes = 0;
        self.pending_updates.clear();
        self.pending_effects.clear();
        self.paint_deferred.clear();
        self.flush_scheduled = false;
        self.flushes = 0;
        self.companions.clear();
    }

    /// Makes live root `root` go with live owner `owner` ([`dispose_with`]).
    fn add_companion(&mut self, root: u32, owner: u32) {
        if !self.is_live_owner(root) || !self.is_live_owner(owner) || root == owner {
            return;
        }
        let entry = (root, self.nodes[root as usize].generation);
        let list = self.companions.entry(owner).or_default();
        // Those that went on their own are dropped as the list grows.
        if list.len() == list.capacity() {
            let nodes = &self.nodes;
            list.retain(|&(id, generation)| {
                nodes.get(id as usize).is_some_and(|n| {
                    n.kind != Kind::Free && n.generation == generation && !n.disposed
                })
            });
        }
        list.push(entry);
    }
}

/// Lets `v`'s room go when it is more than twice what it holds (and more
/// than a small arena's), keeping a quarter more for growth.
fn shrink_spare<T>(v: &mut Vec<T>) {
    const SMALL: usize = 1024;
    if v.capacity() > SMALL && v.capacity() > 2 * v.len() {
        v.shrink_to((v.len() + v.len() / 4).max(SMALL));
    }
}

/// The graph of `h`, for one short borrow.
#[inline]
#[allow(
    unsafe_code,
    reason = "Host::graph projects the single-threaded context opaque pointer"
)]
fn g<'a, H: Host>(h: H) -> &'a mut Graph<H> {
    // SAFETY: borrows are short and end before a host call can access the graph.
    unsafe { h.graph() }
}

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

struct UpdateRound<H: Host> {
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
fn begin_updates<H: Host>(h: H, init: bool) -> Option<bool> {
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
fn end_updates<H: Host>(h: H, init: bool, wait: bool) {
    complete_updates(h, init, wait);
    if !wait {
        // The round ended: the runaway count starts over. The JS host also
        // resets it when a call returns; Rust components make no such call.
        g(h).reset_runs();
    }
}

fn complete_updates<H: Host>(h: H, init: bool, wait: bool) {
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
            let graph = g(h);
            for e in effects {
                if let Some(n) = graph.nodes.get(e as usize)
                    && n.kind != Kind::Free
                    && !n.disposed
                {
                    graph.pending_effects.push((e, n.generation));
                }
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
            break;
        }
        run_queued_updates(h);
    }
}

/// Runs the computations queued in the round, and ends it.
fn run_queued_updates<H: Host>(h: H) {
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
}

/// Counts a run; false (with an error) once a flush runs away.
fn count_run<H: Host>(h: H) -> bool {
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

fn defer_remaining_effects<H: Host>(graph: &mut Graph<H>, effects: &[u32], user: bool, idx: usize) {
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

struct EffectsGuard<'a, H: Host> {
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

fn run_effects<H: Host>(h: H, effects: &[u32]) {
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
fn paint_depends_on<H: Host>(graph: &Graph<H>, root: u32, target: u32) -> bool {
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

fn run_top<H: Host>(h: H, id: u32) {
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

fn look_upstream<H: Host>(h: H, id: u32, ignore: u32) {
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

fn should_run_upstream<H: Host>(graph: &Graph<H>, node: u32, ignore: u32) -> bool {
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

fn run_computation<H: Host>(h: H, id: u32, time: u64) {
    let (func, prev, generation) = {
        let n = &g(h).nodes[id as usize];
        let Some(func) = n.func.as_ref() else {
            return;
        };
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
    struct Function<H: Host>(H, Option<H::Func>);
    impl<H: Host> Drop for Function<H> {
        fn drop(&mut self) {
            if let Some(func) = self.1.take() {
                self.0.free_func(func);
            }
        }
    }

    let scope = Scope {
        host: h,
        owner: Some(owner),
        listener: Some(listener),
    };
    let function = Function(h, Some(func));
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
            let was_suspended = std::mem::replace(&mut graph.nodes[id as usize].suspended, false);
            if was_suspended {
                h.on_suspend_change(id, generation, false);
            }
            let graph = g(h);
            if graph.left(id, generation) {
                return;
            }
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
            let was_suspended = std::mem::replace(&mut graph.nodes[id as usize].suspended, false);
            if was_suspended {
                h.on_suspend_change(id, generation, false);
            }
            let graph = g(h);
            if graph.left(id, generation) {
                return;
            }
            let n = &mut graph.nodes[id as usize];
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
            let was_suspended = std::mem::replace(&mut graph.nodes[id as usize].suspended, false);
            if was_suspended {
                h.on_suspend_change(id, generation, false);
            }
            let graph = g(h);
            if graph.left(id, generation) {
                h.free(next);
                return;
            }
            let n = &mut graph.nodes[id as usize];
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
fn notify_all_observers<H: Host>(h: H, id: u32) {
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
fn notify_pending_observers<H: Host>(h: H, id: u32) {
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
fn changed<H: Host>(h: H, id: u32, next: &H::Value) -> bool {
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

fn track_value_outcome<H: Host>(h: H, id: u32) -> ReadOutcome<H::Value> {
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

struct Cleaning {
    id: u32,
    generation: u32,
    companions: Vec<(u32, u32)>,
    disposing: bool,
}

impl Cleaning {
    fn start<H: Host>(graph: &mut Graph<H>, id: u32, disposing: bool) -> (Self, bool) {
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

fn clean_node<H: Host>(h: H, id: u32) {
    clean_tree(h, id, false);
}

fn clean_tree<H: Host>(h: H, id: u32, disposing: bool) {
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

fn finish_disposal<H: Host>(h: H, id: u32) {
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

struct Scope<H: Host> {
    host: H,
    owner: Option<SavedOwner>,
    listener: Option<SavedOwner>,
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
fn new_root<H: Host>(h: H) -> u32 {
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

#[cfg(test)]
mod tests;
