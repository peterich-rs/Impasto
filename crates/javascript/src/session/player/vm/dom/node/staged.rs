//! Atomic pre-staging of DOM mirror edge mutations before `impasto::ui::Tree` topology updates.

use super::*;

#[cfg(test)]
thread_local! {
    static FAIL_STAGE_EDGE: Cell<bool> = const { Cell::new(false) };
}

#[cfg(test)]
pub(crate) fn test_set_fail_stage_edge(fail: bool) {
    FAIL_STAGE_EDGE.with(|c| c.set(fail));
}

#[cfg(test)]
fn take_fail_stage_edge() -> bool {
    FAIL_STAGE_EDGE.with(|c| c.replace(false))
}

fn unlink(node: &mut NodeData, child: impasto::ui::NodeId) -> Option<EdgeSlot> {
    let position = node.children.iter().position(|&(id, _)| id == child)?;
    Some(node.children.remove(position).1)
}

pub(in crate::session::player::vm::dom) struct StagedInsert {
    parent_inst: Option<InstanceHandle<NodeData>>,
    old_inst: Option<InstanceHandle<NodeData>>,
    child: impasto::ui::NodeId,
    new_slot: Option<EdgeSlot>,
    same_parent: bool,
}

impl StagedInsert {
    /// Validates runtime & borrows, pre-reserves `parent.children`, and allocates `EdgeSlot`
    /// BEFORE `impasto::ui::Tree::insert` runs (0 FFI calls when `old == Some(parent)`!).
    pub(in crate::session::player::vm::dom) fn prepare(
        host: &Host,
        ctx: &Ctx<'_>,
        parent: impasto::ui::NodeId,
        child: impasto::ui::NodeId,
        old: Option<impasto::ui::NodeId>,
    ) -> js::Result<Self> {
        #[cfg(test)]
        if take_fail_stage_edge() {
            return Err(js::Error::Allocation);
        }
        let (child_inst, old_inst, parent_inst) = {
            let index = host.dom.index.borrow();
            let Some(child_inst) = index.get(child) else {
                return Ok(Self {
                    parent_inst: None,
                    old_inst: None,
                    child,
                    new_slot: None,
                    same_parent: false,
                });
            };
            (
                child_inst,
                old.and_then(|id| index.get(id)),
                index.get(parent),
            )
        };
        if old == Some(parent)
            && let Some(parent_inst) = &parent_inst
        {
            let already_tracked = parent_inst.borrow(ctx, |data, _| {
                Ok(data.children.iter().any(|&(c, _)| c == child))
            })?;
            if already_tracked {
                return Ok(Self {
                    parent_inst: Some(parent_inst.clone()),
                    old_inst: None,
                    child,
                    new_slot: None,
                    same_parent: true,
                });
            }
        }
        let child_val = child_inst.value(ctx)?;
        if let Some(old_inst) = &old_inst {
            old_inst.borrow(ctx, |_, _| Ok(()))?;
        }
        let new_slot = if let Some(parent_inst) = &parent_inst {
            Some(parent_inst.borrow_mut(ctx, |data, edges| {
                data.children
                    .try_reserve(1)
                    .map_err(|_| js::Error::Allocation)?;
                edges.push(ctx, &child_val)
            })?)
        } else {
            None
        };
        Ok(Self {
            parent_inst,
            old_inst,
            child,
            new_slot,
            same_parent: false,
        })
    }

    pub(in crate::session::player::vm::dom) fn commit(
        self,
        ctx: &Ctx<'_>,
        before: Option<impasto::ui::NodeId>,
    ) -> js::Result<()> {
        if self.same_parent {
            if let Some(parent_inst) = self.parent_inst {
                parent_inst.borrow_mut(ctx, |node, _| {
                    if let Some(slot) = unlink(node, self.child) {
                        let position = before
                            .and_then(|id| node.children.iter().position(|&(c, _)| c == id))
                            .unwrap_or(node.children.len());
                        node.children.insert(position, (self.child, slot));
                    }
                    Ok(())
                })?;
            }
            return Ok(());
        }
        if let Some(old_inst) = self.old_inst
            && let Err(err) = old_inst.borrow_mut(ctx, |data, edges| {
                if let Some(slot) = unlink(data, self.child) {
                    edges.remove(ctx, slot)?;
                }
                Ok(())
            })
        {
            if let Some(parent_inst) = self.parent_inst
                && let Some(slot) = self.new_slot
            {
                let _ = parent_inst.edges_mut(ctx, |edges| edges.remove(ctx, slot));
            }
            return Err(err);
        }
        if let Some(parent_inst) = self.parent_inst
            && let Some(slot) = self.new_slot
        {
            parent_inst.borrow_mut(ctx, |node, _| {
                let position = before
                    .and_then(|id| node.children.iter().position(|&(c, _)| c == id))
                    .unwrap_or(node.children.len());
                node.children.insert(position, (self.child, slot));
                Ok(())
            })?;
        }
        Ok(())
    }

    pub(in crate::session::player::vm::dom) fn rollback(self, ctx: &Ctx<'_>) {
        if let Some(parent_inst) = self.parent_inst
            && let Some(slot) = self.new_slot
        {
            let _ = parent_inst.edges_mut(ctx, |edges| edges.remove(ctx, slot));
        }
    }
}

pub(in crate::session::player::vm::dom) struct StagedDetach {
    parent_inst: Option<InstanceHandle<NodeData>>,
    removed: Option<(usize, impasto::ui::NodeId, EdgeSlot)>,
}

impl StagedDetach {
    pub(in crate::session::player::vm::dom) fn prepare(
        host: &Host,
        ctx: &Ctx<'_>,
        parent: impasto::ui::NodeId,
        child: impasto::ui::NodeId,
    ) -> js::Result<Self> {
        let Some(parent_inst) = host.dom.index.borrow().get(parent) else {
            return Ok(Self {
                parent_inst: None,
                removed: None,
            });
        };
        let removed = parent_inst.borrow(ctx, |data, _| {
            Ok(data
                .children
                .iter()
                .position(|&(id, _)| id == child)
                .map(|pos| (pos, child, data.children[pos].1)))
        })?;
        Ok(Self {
            parent_inst: Some(parent_inst),
            removed,
        })
    }

    pub(in crate::session::player::vm::dom) fn commit(self, ctx: &Ctx<'_>) -> js::Result<()> {
        if let Some(parent_inst) = self.parent_inst
            && let Some((pos, child, slot)) = self.removed
        {
            parent_inst.borrow_mut(ctx, |data, edges| {
                let actual = if data.children.get(pos) == Some(&(child, slot)) {
                    data.children.remove(pos).1
                } else if let Some(found) = unlink(data, child) {
                    found
                } else {
                    return Ok(());
                };
                edges.remove(ctx, actual)
            })?;
        }
        Ok(())
    }

    pub(in crate::session::player::vm::dom) fn rollback(self, _ctx: &Ctx<'_>) {}
}

pub(in crate::session::player::vm::dom) struct StagedRange {
    parent_inst: Option<InstanceHandle<NodeData>>,
    next_children: Vec<(impasto::ui::NodeId, EdgeSlot)>,
    added_slots: Vec<EdgeSlot>,
    removed_slots: Vec<EdgeSlot>,
}

impl StagedRange {
    /// Incremental diff against `parent`'s existing `data.children`:
    /// reuses surviving `(NodeId, EdgeSlot)` pairs (0 `dup_value`/`free_value`),
    /// pushes `EdgeSlot`s ONLY for new `NodeId`s, and defers freeing `removed_slots` to `commit()`.
    pub(in crate::session::player::vm::dom) fn prepare(
        host: &Host,
        ctx: &Ctx<'_>,
        parent: impasto::ui::NodeId,
        desired: &[impasto::ui::NodeId],
    ) -> js::Result<Self> {
        #[cfg(test)]
        if take_fail_stage_edge() {
            return Err(js::Error::Allocation);
        }
        let Some(parent_inst) = host.dom.index.borrow().get(parent) else {
            return Ok(Self {
                parent_inst: None,
                next_children: Vec::new(),
                added_slots: Vec::new(),
                removed_slots: Vec::new(),
            });
        };
        let existing_ids: Vec<(impasto::ui::NodeId, EdgeSlot)> =
            parent_inst.borrow(ctx, |data, _| Ok(data.children.clone()))?;
        let mut existing_map: Option<FxHashMap<impasto::ui::NodeId, usize>> = None;
        if existing_ids.len() > 16 {
            let mut map =
                FxHashMap::with_capacity_and_hasher(existing_ids.len(), Default::default());
            for (idx, &(id, _)) in existing_ids.iter().enumerate() {
                map.entry(id).or_insert(idx);
            }
            existing_map = Some(map);
        }
        let find_existing = |id: impasto::ui::NodeId| -> Option<usize> {
            if let Some(map) = &existing_map {
                map.get(&id).copied()
            } else {
                existing_ids.iter().position(|&(c, _)| c == id)
            }
        };

        let mut missing_vals = Vec::new();
        {
            let index = host.dom.index.borrow();
            for &id in desired {
                if find_existing(id).is_none()
                    && let Some(child_inst) = index.get(id)
                {
                    missing_vals.push((id, child_inst.value(ctx)?));
                }
            }
        }

        let (next_children, added_slots, removed_slots) =
            parent_inst.borrow_mut(ctx, |data, edges| {
                let mut next_children = Vec::new();
                next_children
                    .try_reserve(desired.len())
                    .map_err(|_| js::Error::Allocation)?;
                let mut added_slots = Vec::new();
                let mut kept = vec![false; data.children.len()];
                let mut missing_iter = missing_vals.into_iter().peekable();
                let mut current_map: Option<FxHashMap<impasto::ui::NodeId, usize>> = None;
                if data.children.len() > 16 {
                    let mut map = FxHashMap::with_capacity_and_hasher(
                        data.children.len(),
                        Default::default(),
                    );
                    for (idx, &(id, _)) in data.children.iter().enumerate() {
                        map.entry(id).or_insert(idx);
                    }
                    current_map = Some(map);
                }

                for &id in desired {
                    let found_idx = if let Some(map) = &current_map {
                        map.get(&id).copied().filter(|&idx| !kept[idx])
                    } else {
                        data.children
                            .iter()
                            .enumerate()
                            .find(|&(idx, &(c, _))| c == id && !kept[idx])
                            .map(|(idx, _)| idx)
                    };
                    if let Some(idx) = found_idx {
                        kept[idx] = true;
                        next_children.push(data.children[idx]);
                        continue;
                    }
                    let val = if missing_iter.peek().is_some_and(|(mid, _)| *mid == id) {
                        missing_iter.next().map(|(_, v)| v)
                    } else {
                        None
                    };
                    if let Some(val) = val {
                        match edges.push(ctx, &val) {
                            Ok(slot) => {
                                added_slots.push(slot);
                                next_children.push((id, slot));
                            }
                            Err(err) => {
                                for slot in added_slots {
                                    let _ = edges.remove(ctx, slot);
                                }
                                return Err(err);
                            }
                        }
                    }
                }
                let mut removed_slots = Vec::new();
                for (idx, &(_, slot)) in data.children.iter().enumerate() {
                    if !kept[idx] {
                        removed_slots.push(slot);
                    }
                }
                Ok((next_children, added_slots, removed_slots))
            })?;

        Ok(Self {
            parent_inst: Some(parent_inst),
            next_children,
            added_slots,
            removed_slots,
        })
    }

    pub(in crate::session::player::vm::dom) fn commit(self, ctx: &Ctx<'_>) -> js::Result<()> {
        if let Some(parent_inst) = self.parent_inst {
            parent_inst.borrow_mut(ctx, |data, edges| {
                data.children = self.next_children;
                for slot in self.removed_slots {
                    edges.remove(ctx, slot)?;
                }
                Ok(())
            })?;
        }
        Ok(())
    }

    pub(in crate::session::player::vm::dom) fn rollback(self, ctx: &Ctx<'_>) {
        if let Some(parent_inst) = self.parent_inst {
            let _ = parent_inst.edges_mut(ctx, |edges| {
                for slot in self.added_slots {
                    let _ = edges.remove(ctx, slot);
                }
                Ok(())
            });
        }
    }
}
