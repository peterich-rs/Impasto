//! Arena slot allocation, compaction, handle ownership, and shared graph helpers.

use super::*;

impl<H: Backend> Graph<H> {
    /// An empty graph with the backend's state `data`.
    pub fn new(data: H::Data) -> Self {
        Graph {
            nodes: Vec::new(),
            free: Vec::new(),
            listener: NONE,
            owner: NONE,
            scheduler: ActiveScheduler::new(),
            edges: ActiveEdges::new(),
            effects: None,
            pending_effects: Vec::new(),
            paint_deferred: Vec::new(),
            paints: Vec::new(),
            paint_nodes: 0,
            painting: false,
            paint_blocked: false,
            activation_stack: Vec::new(),
            effects_spare: Vec::new(),
            effects_batch_spare: Vec::new(),
            upstream_stack_spare: Vec::new(),
            paints_spare: Vec::new(),
            ancestors_spare: Vec::new(),
            paint_to_verify_spare: Vec::new(),
            flush_scheduled: false,
            flushes: 0,
            exec: 1,
            runs: 0,
            run_seq: 0,
            floor: 1,
            companions: rustc_hash::FxHashMap::default(),
            pending_probe: None,
            tracking_depth: 0,
            speculative_memo_edges: 0,
            visit_epoch: 0,
            pending_async_nodes: 0,
            pending_trackers: 0,
            dfs_stack: Vec::new(),
            removed_sources_spare: Vec::new(),
            pending_wake_buf: Vec::new(),
            logical_cache: LogicalCache::Inactive,
            logical_stack: Vec::new(),
            data,
        }
    }

    #[allow(
        clippy::cast_possible_truncation,
        reason = "node indices fit in the graph ID space"
    )]
    pub(super) fn alloc(&mut self, kind: Kind, initial_dirty: bool) -> u32 {
        if kind == Kind::Paint {
            self.paint_nodes += 1;
        }
        let sched = self.scheduler.new_node_state(kind, initial_dirty);
        match self.free.pop() {
            Some(id) => {
                debug_assert_eq!(self.nodes[id as usize].async_state, AsyncState::Ready);
                debug_assert!(!self.nodes[id as usize].tracks_pending());
                let generation = self.nodes[id as usize].generation.wrapping_add(1).max(1);
                self.nodes[id as usize] = Node::new(kind, generation, sched);
                id
            }
            None => {
                let len = self.nodes.len();
                assert!(len < (1 << 31), "reactive arena exceeded its node ID space");
                self.nodes.push(Node::new(kind, self.floor, sched));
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
        if self.scheduler.in_round()
            || self.effects.is_some()
            || self.painting
            || self.scheduler.has_pending_work()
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
        self.scheduler.compact();
        self.edges.compact();
        shrink_spare(&mut self.pending_effects);
        shrink_spare(&mut self.paints);
        shrink_spare(&mut self.paint_deferred);
        shrink_spare(&mut self.activation_stack);
        shrink_spare(&mut self.effects_spare);
        shrink_spare(&mut self.effects_batch_spare);
        shrink_spare(&mut self.upstream_stack_spare);
        shrink_spare(&mut self.paints_spare);
        shrink_spare(&mut self.ancestors_spare);
        shrink_spare(&mut self.paint_to_verify_spare);
        shrink_spare(&mut self.dfs_stack);
        shrink_spare(&mut self.removed_sources_spare);
        shrink_spare(&mut self.pending_wake_buf);
        shrink_spare(&mut self.logical_stack);
    }

    /// Returns `(size_of::<Node<H>>(), size_of::<NodeEdges>(), size_of::<ActiveEdges>(), size_of::<NodeState>())`.
    #[doc(hidden)]
    pub const fn layout_sizes() -> (usize, usize, usize, usize) {
        (
            size_of::<Node<H>>(),
            size_of::<<ActiveEdges as DependencyStorage>::NodeEdges>(),
            size_of::<ActiveEdges>(),
            size_of::<<ActiveScheduler as Scheduler>::NodeState>(),
        )
    }

    /// A new signal holding `value` (owned), compared by `equals`, named by
    /// a handle (freed with [`Graph::drop_handle`]).
    pub fn signal(&mut self, value: H::Value, equals: Equals<H::Equals>) -> u32 {
        let id = self.alloc(Kind::Signal, false);
        let n = &mut self.nodes[id as usize];
        let old = std::mem::replace(&mut n.value, value);
        n.equals = equals;
        n.set_handle(true);
        // A new node's value is empty: nothing to release.
        drop(old);
        id
    }

    /// A new signal holding `value` (owned), compared by `equals`, owned by
    /// the current owner: disposed with it (with no owner, it lives as long
    /// as the graph).
    pub fn owned_signal(&mut self, value: H::Value, equals: Equals<H::Equals>) -> u32 {
        let id = self.alloc(Kind::Signal, false);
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
        let id = self.alloc(kind, true);
        let owner = self.owner;
        let context = self.context_of(owner);
        let n = &mut self.nodes[id as usize];
        n.func = Some(func);
        let old = std::mem::replace(&mut n.value, value);
        drop(old);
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
        let id = self.alloc(Kind::Root, false);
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
    pub(super) fn owner_of(&self, id: u32) -> u32 {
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
        self.nodes[id as usize].is_disposed()
    }

    #[cfg(test)]
    #[inline]
    pub(crate) fn dirty_state(&self, id: u32) -> DirtyState {
        self.nodes[id as usize].dirty_state()
    }

    #[inline]
    pub(crate) fn needs_refresh(&self, id: u32) -> bool {
        let n = &self.nodes[id as usize];
        n.kind == Kind::Memo
            && !n.is_disposed()
            && (n.is_failed()
                || ActiveScheduler::dirty_state(&n.sched) != DirtyState::Clean
                || self
                    .scheduler
                    .may_need_verification(&n.sched, n.is_active()))
    }

    /// Whether computation `id` is to run again before its value is
    /// current (what it reads changed, here or upstream).
    pub fn outdated(&self, id: u32) -> bool {
        let n = &self.nodes[id as usize];
        if ActiveScheduler::dirty_state(&n.sched) != DirtyState::Clean {
            return true;
        }
        if !self
            .scheduler
            .may_need_verification(&n.sched, n.is_active())
        {
            return false;
        }
        self.has_dirty_upstream(id)
    }

    fn has_dirty_upstream(&self, root: u32) -> bool {
        let mut stack = Vec::new();
        let mut visited = std::collections::HashSet::new();
        self.edges
            .for_each_confirmed_source(self.nodes.as_slice(), root, |src| {
                if visited.insert(src) {
                    stack.push(src);
                }
            });
        while let Some(curr) = stack.pop() {
            let entry = &self.nodes[curr as usize];
            if entry.is_disposed() || entry.kind != Kind::Memo {
                continue;
            }
            if ActiveScheduler::dirty_state(&entry.sched) != DirtyState::Clean {
                return true;
            }
            if self
                .scheduler
                .may_need_verification(&entry.sched, entry.is_active())
            {
                self.edges
                    .for_each_confirmed_source(self.nodes.as_slice(), curr, |src| {
                        if visited.insert(src) {
                            stack.push(src);
                        }
                    });
            }
        }
        false
    }

    /// Whether slot `id` no longer holds the node of generation
    /// `generation`: freed, or made another node since.
    pub(super) fn left(&self, id: u32, generation: u32) -> bool {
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
        self.nodes[id as usize].set_has_settled(true);
    }

    /// Centralized `async_state` transition keeping `pending_async_nodes` exact.
    #[inline]
    pub(super) fn set_async_state(&mut self, id: u32, next: AsyncState) -> AsyncState {
        let prev = std::mem::replace(&mut self.nodes[id as usize].async_state, next);
        let was_pending = prev != AsyncState::Ready;
        let is_pending = next != AsyncState::Ready;
        if was_pending && !is_pending {
            #[cfg(any(test, debug_assertions))]
            {
                assert!(
                    self.pending_async_nodes > 0,
                    "pending_async_nodes underflow"
                );
                self.pending_async_nodes -= 1;
            }
            #[cfg(not(any(test, debug_assertions)))]
            {
                self.pending_async_nodes = self.pending_async_nodes.saturating_sub(1);
            }
        } else if !was_pending && is_pending {
            debug_assert!(
                self.pending_async_nodes < u32::MAX,
                "pending_async_nodes overflow"
            );
            self.pending_async_nodes = self.pending_async_nodes.saturating_add(1);
        }
        prev
    }

    /// Centralized `TRACKS_PENDING` transition keeping `pending_trackers` exact.
    #[inline]
    pub(super) fn set_tracks_pending(&mut self, id: u32, tracks: bool) {
        let prev = self.nodes[id as usize]
            .flags
            .swap(NodeFlags::TRACKS_PENDING, tracks);
        if prev && !tracks {
            #[cfg(any(test, debug_assertions))]
            {
                assert!(self.pending_trackers > 0, "pending_trackers underflow");
                self.pending_trackers -= 1;
            }
            #[cfg(not(any(test, debug_assertions)))]
            {
                self.pending_trackers = self.pending_trackers.saturating_sub(1);
            }
        } else if !prev && tracks {
            debug_assert!(
                self.pending_trackers < u32::MAX,
                "pending_trackers overflow"
            );
            self.pending_trackers = self.pending_trackers.saturating_add(1);
        }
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
            !n.is_disposed() && n.async_epoch == token.epoch
        }
    }

    /// Tracks `id` into the current listener without re-running `id`.
    pub fn track_node(&mut self, id: u32) {
        if !self.nodes[id as usize].is_disposed() {
            let n = &self.nodes[id as usize];
            let unverified = ActiveScheduler::dirty_state(&n.sched) != DirtyState::Clean
                || self
                    .scheduler
                    .may_need_verification(&n.sched, n.is_active());
            if unverified {
                self.scheduler.bump_epoch();
            }
            self.track(id);
        }
    }

    /// Whether `(id, generation)` is a live memo that currently has downstream observers.
    pub fn is_memo_with_observers(&self, id: u32, generation: u32) -> bool {
        self.live(id, generation, u32::MAX) && {
            let n = &self.nodes[id as usize];
            if n.is_disposed() || n.kind != Kind::Memo {
                return false;
            }
            if self.tracking_depth == 0 {
                return self.edges.has_observers(self.nodes.as_slice(), id);
            }
            let mut cursor = Default::default();
            while let Some((o, confirmed)) =
                self.edges
                    .next_observer(self.nodes.as_slice(), id, &mut cursor)
            {
                if confirmed && !self.nodes[o as usize].is_disposed() {
                    return true;
                }
            }
            false
        }
    }

    /// Whether `root` or any transitive source computation is currently pending.
    pub(super) fn has_pending_in_subgraph(&mut self, root: u32) -> bool {
        if self.pending_async_nodes == 0 {
            return false;
        }
        let root_node = &self.nodes[root as usize];
        if root_node.async_state != AsyncState::Ready {
            return true;
        }
        if root_node.kind == Kind::Signal || root_node.is_disposed() || root_node.kind == Kind::Free
        {
            return false;
        }
        let epoch = self.next_visit_epoch();
        let mark = epoch << 1;
        self.dfs_stack.clear();
        self.nodes[root as usize].visited_epoch = mark;
        self.dfs_stack.push(root);
        while let Some(node_id) = self.dfs_stack.pop() {
            let entry = &self.nodes[node_id as usize];
            if entry.is_disposed() || entry.kind == Kind::Free {
                continue;
            }
            let mut found_pending = false;
            let mut cursor = Default::default();
            while let Some(src) =
                self.edges
                    .next_confirmed_source(self.nodes.as_slice(), node_id, &mut cursor)
            {
                let s = &mut self.nodes[src as usize];
                if (s.visited_epoch >> 1) == epoch {
                    continue;
                }
                s.visited_epoch = mark;
                if s.is_disposed() || s.kind == Kind::Free {
                    continue;
                }
                if s.async_state != AsyncState::Ready {
                    found_pending = true;
                    break;
                }
                if s.kind == Kind::Memo {
                    self.dfs_stack.push(src);
                }
            }
            if found_pending {
                self.dfs_stack.clear();
                return true;
            }
        }
        false
    }

    /// Marks node `id` as named by a handle.
    pub fn set_handle(&mut self, id: u32) {
        self.nodes[id as usize].set_handle(true);
    }

    /// Whether node `id`'s handle owns what the node holds: it is freed with
    /// the handle ([`Self::drop_handle`]), as a signal or a disposed
    /// computation is. A live computation belongs to its owner and outlives
    /// its handle, so what it holds is not the handle's (a garbage collector
    /// must not count it among the handle's children); so does one being
    /// disposed, until that ends ([`dispose`] frees it then).
    pub fn held_by_handle(&self, id: u32) -> bool {
        let n = &self.nodes[id as usize];
        n.kind == Kind::Signal || (n.is_disposed() && !n.is_disposing())
    }

    /// The handle of node `id` went: a signal, or a disposed computation,
    /// is freed now (what it held comes back, to free once the graph is no
    /// longer borrowed).
    pub fn drop_handle(&mut self, id: u32) -> Option<Held<H>> {
        self.nodes[id as usize].set_handle(false);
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
            self.nodes[owner as usize].set_owner_exported(true);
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
    pub(super) fn save(&self, id: u32) -> SavedOwner {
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
    pub(super) fn kept(&self, saved: SavedOwner, gone: u32) -> u32 {
        if !is_node(saved.id) {
            return saved.id;
        }
        let n = &self.nodes[saved.id as usize];
        if n.generation == saved.generation && !n.is_disposed() && n.last_run == saved.last_run {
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
    pub(super) fn enter_listener(&mut self, listener: u32) -> SavedOwner {
        let previous = std::mem::replace(&mut self.listener, listener);
        self.save(previous)
    }

    /// Puts back the listener [`Self::enter_listener`] saved: [`NONE`] if
    /// it was disposed meanwhile. Its slot may hold another computation by
    /// then, which the rest of the disposed one's run would track into.
    pub(super) fn leave_listener(&mut self, saved: SavedOwner) {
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
                .is_some_and(|n| n.kind != Kind::Free && !n.is_disposed())
    }

    /// Adds cleanup `f` to the current owner; gives it back without one
    /// (and under [`DISPOSED`], where the backend runs it at once).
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
        self.scheduler.in_round()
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
        let key = NodeKey::new(id, self.generation(id));
        match &mut self.effects {
            Some(q) => q.push(key),
            None => {
                let mut q = take_buf(&mut self.effects_spare);
                q.push(key);
                self.effects = Some(q);
            }
        }
    }

    /// Whether there is paint work waiting for the backend.
    pub fn has_paints(&self) -> bool {
        !self.paints.is_empty()
    }

    /// Whether updates or effects are queued for the next [`flush`].
    pub fn has_pending(&self) -> bool {
        self.scheduler.has_pending_work() || !self.pending_effects.is_empty()
    }

    /// Whether updates, effects, or paint-blocked work remain deferred.
    pub fn has_deferred(&self) -> bool {
        self.has_pending() || !self.paint_deferred.is_empty()
    }

    /// Returns and clears the count of non-empty outer flushes.
    pub fn take_flush_count(&mut self) -> u32 {
        std::mem::take(&mut self.flushes)
    }

    pub(super) fn take_flush_trigger(&mut self) -> bool {
        if !self.scheduler.in_round() && self.has_pending() && !self.flush_scheduled {
            self.flush_scheduled = true;
            true
        } else {
            false
        }
    }

    /// Whether the backend is running deferred paint work.
    pub fn is_painting(&self) -> bool {
        self.painting
    }

    /// Whether a write was rejected during paint since the last call.
    pub fn take_paint_blocked(&mut self) -> bool {
        std::mem::take(&mut self.paint_blocked)
    }

    pub(super) fn next_visit_epoch(&mut self) -> u32 {
        let next = self.visit_epoch.wrapping_add(1) & 0x7fff_ffff;
        if next == 0 {
            for node in &mut self.nodes {
                node.visited_epoch = 0;
            }
            self.visit_epoch = 1;
            1
        } else {
            self.visit_epoch = next;
            next
        }
    }

    /// Frees slot `id`: what it held, to be freed by the caller once no
    /// borrow of the graph is live.
    pub(super) fn release(&mut self, id: u32) -> Held<H> {
        self.set_async_state(id, AsyncState::Ready);
        self.set_tracks_pending(id, false);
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
        n.set_handle(false);
        n.set_disposed(true);
        self.free.push(id);
        held
    }

    /// Frees every value the graph holds, for a teardown (no backend code runs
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
            n.edges = ActiveEdges::new_node_edges();
            n.async_state = AsyncState::Ready;
            n.flags.set(NodeFlags::TRACKS_PENDING, false);
            n.kind = Kind::Free;
        }
        self.scheduler.clear_all();
        self.edges.clear_all();
        self.paints.clear();
        self.paint_nodes = 0;
        self.pending_effects.clear();
        self.paint_deferred.clear();
        self.activation_stack.clear();
        self.effects_spare.clear();
        self.effects_batch_spare.clear();
        self.upstream_stack_spare.clear();
        self.paints_spare.clear();
        self.ancestors_spare.clear();
        self.paint_to_verify_spare.clear();
        self.pending_async_nodes = 0;
        self.pending_trackers = 0;
        self.dfs_stack.clear();
        self.removed_sources_spare.clear();
        self.pending_wake_buf.clear();
        self.speculative_memo_edges = 0;
        self.logical_cache = LogicalCache::Inactive;
        self.logical_stack.clear();
        self.flush_scheduled = false;
        self.flushes = 0;
        self.companions.clear();
    }

    /// Makes live root `root` go with live owner `owner` ([`dispose_with`]).
    pub(super) fn add_companion(&mut self, root: u32, owner: u32) {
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
                    n.kind != Kind::Free && n.generation == generation && !n.is_disposed()
                })
            });
        }
        list.push(entry);
    }
}

#[inline]
pub(super) fn take_buf<T>(slot: &mut Vec<T>) -> Vec<T> {
    let mut buf = std::mem::take(slot);
    buf.clear();
    buf
}

#[inline]
pub(super) fn recycle_buf<T>(slot: &mut Vec<T>, mut buf: Vec<T>) {
    buf.clear();
    if buf.capacity() > slot.capacity() {
        *slot = buf;
    }
}

/// Lets `v`'s room go when it is more than twice what it holds (and more
/// than a small arena's), keeping a quarter more for growth.
pub(super) fn shrink_spare<T>(v: &mut Vec<T>) {
    const SMALL: usize = 1024;
    if v.capacity() > SMALL && v.capacity() > 2 * v.len() {
        v.shrink_to((v.len() + v.len() / 4).max(SMALL));
    }
}

/// The graph of `h`, for one short borrow.
#[inline]
#[allow(
    unsafe_code,
    reason = "Backend::graph projects the single-threaded context opaque pointer"
)]
pub(crate) fn g<'a, H: Backend>(h: H) -> &'a mut Graph<H> {
    // SAFETY: borrows are short and end before a backend call can access the graph.
    unsafe { h.graph() }
}
