//! Active observer propagation, keep-alive pinning, and logical activation caching.

use super::*;

impl<H: Backend> Graph<H> {
    #[inline]
    pub(super) fn begin_logical_cache(&mut self) {
        self.logical_cache = LogicalCache::Armed;
    }

    #[inline]
    pub(super) fn end_logical_cache(&mut self) {
        self.logical_cache = LogicalCache::Inactive;
    }

    pub(crate) fn is_logically_active(&mut self, id: u32) -> bool {
        let node = &self.nodes[id as usize];
        if !node.is_active() {
            return false;
        }
        if self.speculative_memo_edges == 0 || node.is_sink() || node.active_pins > 0 {
            return true;
        }
        self.has_logical_active_sink(id)
    }

    fn has_logical_active_sink(&mut self, root: u32) -> bool {
        let epoch = match self.logical_cache {
            LogicalCache::Active(e) => e,
            LogicalCache::Armed => {
                let e = self.next_visit_epoch();
                self.logical_cache = LogicalCache::Active(e);
                e
            }
            LogicalCache::Inactive => self.next_visit_epoch(),
        };
        let false_tag = epoch << 1;
        let true_tag = false_tag | 1;
        let root_mark = self.nodes[root as usize].visited_epoch;
        if root_mark == true_tag {
            return true;
        }
        if root_mark == false_tag {
            return false;
        }
        self.logical_stack.clear();
        self.nodes[root as usize].visited_epoch = false_tag;
        self.logical_stack.push((root, Default::default()));
        while let Some(&(curr, mut cursor)) = self.logical_stack.last() {
            if let Some((o, confirmed)) =
                self.edges
                    .next_observer(self.nodes.as_slice(), curr, &mut cursor)
            {
                let top = self.logical_stack.len() - 1;
                self.logical_stack[top].1 = cursor;
                record_logical_activation_visit();
                let obs = &mut self.nodes[o as usize];
                if obs.is_disposed() || obs.kind == Kind::Free || !confirmed {
                    continue;
                }
                if obs.is_sink() || obs.active_pins > 0 || obs.visited_epoch == true_tag {
                    for (path_node, _) in self.logical_stack.drain(..) {
                        self.nodes[path_node as usize].visited_epoch = true_tag;
                    }
                    return true;
                }
                if obs.kind == Kind::Memo && obs.is_active() && (obs.visited_epoch >> 1) != epoch {
                    obs.visited_epoch = false_tag;
                    self.logical_stack.push((o, Default::default()));
                }
            } else {
                self.logical_stack.pop();
            }
        }
        false
    }

    #[inline]
    fn handle_activation_flip(&mut self, id: u32, now_active: bool) {
        let node = &mut self.nodes[id as usize];
        let key = NodeKey::new(id, node.generation);
        let action =
            self.scheduler
                .on_activation_change(node.kind, key, now_active, &mut node.sched);
        if action != ScheduleAction::Ignore {
            let run_token = node.last_run;
            self.scheduler.enqueue_memo(key, run_token, &mut node.sched);
        }
    }

    pub(crate) fn activate_upstream(&mut self, source: u32) {
        let mut current = source;
        loop {
            record_activation_visit();
            let (flipped, next) = {
                let node = &mut self.nodes[current as usize];
                if node.is_disposed() || node.kind == Kind::Free {
                    return;
                }
                let was_active = node.is_active();
                node.active_observers = node.active_observers.saturating_add(1);
                let flipped = !was_active;
                let is_memo = node.kind == Kind::Memo;
                let next = if flipped && is_memo {
                    match self.edges.single_source(self.nodes.as_slice(), current) {
                        SingleSource::Empty => SingleSource::Empty,
                        SingleSource::One(only_src) => SingleSource::One(only_src),
                        SingleSource::Many => {
                            debug_assert!(self.activation_stack.is_empty());
                            self.edges
                                .for_each_source(self.nodes.as_slice(), current, |src| {
                                    self.activation_stack.push(src)
                                });
                            SingleSource::Many
                        }
                    }
                } else {
                    SingleSource::Empty
                };
                (flipped, next)
            };
            if flipped {
                self.handle_activation_flip(current, true);
            }
            match next {
                SingleSource::One(only_src) => current = only_src,
                SingleSource::Empty => return,
                SingleSource::Many => {
                    self.drain_activation_stack();
                    return;
                }
            }
        }
    }

    fn drain_activation_stack(&mut self) {
        while let Some(id) = self.activation_stack.pop() {
            record_activation_visit();
            let flipped = {
                let node = &mut self.nodes[id as usize];
                if node.is_disposed() || node.kind == Kind::Free {
                    continue;
                }
                let was_active = node.is_active();
                node.active_observers = node.active_observers.saturating_add(1);
                let is_memo = node.kind == Kind::Memo;
                if !was_active && is_memo {
                    self.edges
                        .for_each_source(self.nodes.as_slice(), id, |src| {
                            self.activation_stack.push(src);
                        });
                }
                !was_active
            };
            if flipped {
                self.handle_activation_flip(id, true);
            }
        }
    }

    pub(super) fn deactivate_upstream(&mut self, source: u32) {
        let mut current = source;
        loop {
            record_activation_visit();
            let (flipped, next) = {
                let node = &mut self.nodes[current as usize];
                if node.kind == Kind::Free {
                    return;
                }
                let was_active = node.is_active();
                node.active_observers = node.active_observers.saturating_sub(1);
                let flipped = was_active && !node.is_active();
                let is_memo = node.kind == Kind::Memo;
                let next = if flipped && is_memo {
                    match self.edges.single_source(self.nodes.as_slice(), current) {
                        SingleSource::Empty => SingleSource::Empty,
                        SingleSource::One(only_src) => SingleSource::One(only_src),
                        SingleSource::Many => {
                            debug_assert!(self.activation_stack.is_empty());
                            self.edges
                                .for_each_source(self.nodes.as_slice(), current, |src| {
                                    self.activation_stack.push(src)
                                });
                            SingleSource::Many
                        }
                    }
                } else {
                    SingleSource::Empty
                };
                (flipped, next)
            };
            if flipped {
                self.handle_activation_flip(current, false);
            }
            match next {
                SingleSource::One(only_src) => current = only_src,
                SingleSource::Empty => return,
                SingleSource::Many => {
                    self.drain_deactivation_stack();
                    return;
                }
            }
        }
    }

    fn drain_deactivation_stack(&mut self) {
        while let Some(id) = self.activation_stack.pop() {
            record_activation_visit();
            let flipped = {
                let node = &mut self.nodes[id as usize];
                if node.kind == Kind::Free {
                    continue;
                }
                let was_active = node.is_active();
                node.active_observers = node.active_observers.saturating_sub(1);
                let flipped = was_active && !node.is_active();
                let is_memo = node.kind == Kind::Memo;
                if flipped && is_memo {
                    self.edges
                        .for_each_source(self.nodes.as_slice(), id, |src| {
                            self.activation_stack.push(src);
                        });
                }
                flipped
            };
            if flipped {
                self.handle_activation_flip(id, false);
            }
        }
    }

    /// Pins node `id` as active so push updates schedule it even without downstream sinks.
    pub fn pin_active(&mut self, id: u32) {
        let (flipped, single_source) = {
            let node = &mut self.nodes[id as usize];
            if node.is_disposed() || node.kind == Kind::Free {
                return;
            }
            let was_active = node.is_active();
            node.active_pins = node.active_pins.saturating_add(1);
            if was_active {
                return;
            }
            if node.kind != Kind::Memo {
                (true, SingleSource::Empty)
            } else {
                let single_source = match self.edges.single_source(self.nodes.as_slice(), id) {
                    SingleSource::Empty => SingleSource::Empty,
                    SingleSource::One(only_src) => SingleSource::One(only_src),
                    SingleSource::Many => {
                        debug_assert!(self.activation_stack.is_empty());
                        self.edges
                            .for_each_source(self.nodes.as_slice(), id, |src| {
                                self.activation_stack.push(src);
                            });
                        SingleSource::Many
                    }
                };
                (true, single_source)
            }
        };
        if flipped {
            self.handle_activation_flip(id, true);
        }
        match single_source {
            SingleSource::One(only_src) => self.activate_upstream(only_src),
            SingleSource::Empty => {}
            SingleSource::Many => self.drain_activation_stack(),
        }
    }

    /// Releases a keep-alive pin acquired with [`Self::pin_active`].
    pub fn unpin_active(&mut self, id: u32) {
        let (flipped, single_source) = {
            let node = &mut self.nodes[id as usize];
            if node.kind == Kind::Free {
                return;
            }
            let was_active = node.is_active();
            node.active_pins = node.active_pins.saturating_sub(1);
            if !was_active || node.is_active() {
                return;
            }
            if node.kind != Kind::Memo {
                (true, SingleSource::Empty)
            } else {
                let single_source = match self.edges.single_source(self.nodes.as_slice(), id) {
                    SingleSource::Empty => SingleSource::Empty,
                    SingleSource::One(only_src) => SingleSource::One(only_src),
                    SingleSource::Many => {
                        debug_assert!(self.activation_stack.is_empty());
                        self.edges
                            .for_each_source(self.nodes.as_slice(), id, |src| {
                                self.activation_stack.push(src);
                            });
                        SingleSource::Many
                    }
                };
                (true, single_source)
            }
        };
        if flipped {
            self.handle_activation_flip(id, false);
        }
        match single_source {
            SingleSource::One(only_src) => self.deactivate_upstream(only_src),
            SingleSource::Empty => {}
            SingleSource::Many => self.drain_deactivation_stack(),
        }
    }
}

#[cfg(test)]
thread_local! {
    pub(crate) static ACTIVATION_VISITS: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
    pub(crate) static LOGICAL_ACTIVATION_VISITS: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

#[inline]
fn record_activation_visit() {
    #[cfg(test)]
    ACTIVATION_VISITS.with(|c| c.set(c.get() + 1));
}

#[inline]
fn record_logical_activation_visit() {
    #[cfg(test)]
    LOGICAL_ACTIVATION_VISITS.with(|c| c.set(c.get() + 1));
}
