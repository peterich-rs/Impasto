//! Structural checks shared by the Tree and the script-side links.

use crate::{Error, NodeId};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Links {
    pub(crate) parent: Option<NodeId>,
    pub(crate) first: Option<NodeId>,
    pub(crate) last: Option<NodeId>,
    pub(crate) prev: Option<NodeId>,
    pub(crate) next: Option<NodeId>,
}

pub(crate) trait Topology {
    fn links(&self, id: NodeId) -> Result<Links, Error>;
    fn can_parent(&self, id: NodeId) -> Result<bool, Error>;

    fn pending_discard(&self, _id: NodeId) -> bool {
        false
    }

    fn under(&self, mut id: NodeId, ancestor: NodeId) -> Result<bool, Error> {
        loop {
            if id == ancestor {
                return Ok(true);
            }
            let Some(parent) = self.links(id)?.parent else {
                return Ok(false);
            };
            id = parent;
        }
    }

    fn plan_insert(
        &self,
        parent: NodeId,
        child: NodeId,
        before: Option<NodeId>,
    ) -> Result<InsertPlan, Error> {
        if self.under(parent, child)? {
            return Err(Error::NotAChild);
        }
        if !self.can_parent(parent)? {
            return Err(Error::NotAParent);
        }
        let child_links = self.links(child)?;
        let before = before.filter(|&anchor| anchor == child || !self.pending_discard(anchor));
        if let Some(anchor) = before {
            if anchor == child {
                return if child_links.parent == Some(parent) {
                    Ok(InsertPlan::AlreadyHere)
                } else {
                    Err(Error::NotAChild)
                };
            }
            if self.links(anchor)?.parent != Some(parent) {
                return Err(Error::NotAChild);
            }
        }
        if child_links.parent == Some(parent)
            && child_links.next == before
            && !self.pending_discard(child)
        {
            return Ok(InsertPlan::AlreadyHere);
        }
        Ok(InsertPlan::Place { before })
    }

    #[cfg(feature = "js")]
    fn plan_range(
        &self,
        parent: NodeId,
        previous: &[NodeId],
        next: &[NodeId],
        before: Option<NodeId>,
    ) -> Result<RangePlan, Error> {
        use rustc_hash::FxHashSet;

        let retained: FxHashSet<_> = next.iter().copied().collect();
        let mut attached = Vec::new();
        let mut fallback =
            retained.len() != next.len() || before.is_some_and(|anchor| retained.contains(&anchor));
        for &child in next {
            match self.links(child)?.parent {
                None => attached.push(child),
                Some(owner) => fallback |= owner != parent,
            }
        }
        let mut removed_set = FxHashSet::default();
        let removed: Vec<_> = previous
            .iter()
            .copied()
            .filter(|child| {
                !retained.contains(child)
                    && self
                        .links(*child)
                        .is_ok_and(|links| links.parent == Some(parent))
                    && removed_set.insert(*child)
            })
            .collect();
        if fallback || before.is_some_and(|anchor| removed_set.contains(&anchor)) {
            return Ok(RangePlan::Fallback { removed });
        }
        if !self.can_parent(parent)? {
            return Err(Error::NotAParent);
        }
        if let Some(anchor) = before
            && self.links(anchor)?.parent != Some(parent)
        {
            return Err(Error::NotAChild);
        }
        if next.is_empty() && removed.is_empty() {
            return Ok(RangePlan::AlreadyHere);
        }
        for &child in &attached {
            if self.under(parent, child)? {
                return Err(Error::NotAChild);
            }
        }
        let mut desired = Vec::new();
        let mut existing = Vec::new();
        let mut cursor = self.links(parent)?.first;
        while let Some(child) = cursor {
            if Some(child) == before {
                desired.extend_from_slice(next);
            }
            if !retained.contains(&child) && !removed_set.contains(&child) {
                desired.push(child);
            }
            existing.push(child);
            cursor = self.links(child)?.next;
        }
        if before.is_none() {
            desired.extend_from_slice(next);
        }
        Ok(if desired == existing {
            RangePlan::AlreadyHere
        } else {
            RangePlan::Replace {
                desired,
                attached,
                removed,
            }
        })
    }
}

pub(crate) enum InsertPlan {
    AlreadyHere,
    Place { before: Option<NodeId> },
}

#[cfg(feature = "js")]
pub(crate) enum RangePlan {
    AlreadyHere,
    Fallback {
        removed: Vec<NodeId>,
    },
    Replace {
        desired: Vec<NodeId>,
        attached: Vec<NodeId>,
        removed: Vec<NodeId>,
    },
}
