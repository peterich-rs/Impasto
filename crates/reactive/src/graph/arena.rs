//! Arena slot allocation, compaction, handle ownership, and edge management.

use super::*;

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
    pub(super) fn alloc(&mut self, kind: Kind) -> u32 {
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
        self.nodes[id as usize].disposed
    }

    /// Whether computation `id` is to run again before its value is
    /// current (what it reads changed, here or upstream).
    pub fn outdated(&self, id: u32) -> bool {
        self.nodes[id as usize].state != CLEAN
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
    pub(super) fn has_pending_in_subgraph(&self, root: u32) -> bool {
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

    pub(super) fn take_flush_trigger(&mut self) -> bool {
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

    pub(super) fn queue_observer(&mut self, id: u32) {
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

    pub(super) fn activate_upstream(&mut self, source: u32) {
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

    pub(super) fn deactivate_upstream(&mut self, source: u32) {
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

    pub(super) fn queue_update(&mut self, id: u32) {
        match &mut self.updates {
            Some(q) => q.push(id),
            None => self.updates = Some(vec![id]),
        }
    }

    #[allow(
        clippy::cast_possible_truncation,
        reason = "reverse edge indices fit in the graph ID space"
    )]
    pub(super) fn track(&mut self, id: u32) {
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

    pub(super) fn unlink_sources_with_active(&mut self, id: u32, was_active: bool) {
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

    pub(super) fn unlink_observers(&mut self, id: u32) {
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
    pub(super) fn release(&mut self, id: u32) -> Held<H> {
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

    pub(super) fn mark_downstream(&mut self, id: u32) {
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
                    n.kind != Kind::Free && n.generation == generation && !n.disposed
                })
            });
        }
        list.push(entry);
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
    reason = "Host::graph projects the single-threaded context opaque pointer"
)]
pub(crate) fn g<'a, H: Host>(h: H) -> &'a mut Graph<H> {
    // SAFETY: borrows are short and end before a host call can access the graph.
    unsafe { h.graph() }
}
