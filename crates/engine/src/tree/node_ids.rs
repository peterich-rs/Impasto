//! Allocates scene identities before their slots and layout nodes exist.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use crate::{Error, NodeId};

#[derive(Default)]
pub(crate) struct NodeIds {
    next: Cell<u64>,
    free: RefCell<Vec<NodeId>>,
}

impl NodeIds {
    pub(crate) fn reserve(self: &Rc<Self>) -> Result<ReservedNodeId, Error> {
        let id = if let Some(id) = self.free.borrow_mut().pop() {
            id
        } else {
            let next = self.next.get();
            let index = u32::try_from(next).map_err(|_| Error::NodeIdsExhausted)?;
            self.next.set(next + 1);
            NodeId {
                index,
                generation: 1,
            }
        };
        Ok(ReservedNodeId {
            id,
            owner: Some(Rc::clone(self)),
        })
    }

    pub(super) fn recycle(&self, id: NodeId) {
        self.free.borrow_mut().push(id);
    }
}

/// An unpublished identity. Dropping the reservation returns it to its allocator.
pub(crate) struct ReservedNodeId {
    id: NodeId,
    owner: Option<Rc<NodeIds>>,
}

impl ReservedNodeId {
    pub(crate) fn id(&self) -> NodeId {
        self.id
    }

    pub(super) fn consume(mut self, ids: &Rc<NodeIds>) -> Result<NodeId, Error> {
        if !self
            .owner
            .as_ref()
            .is_some_and(|owner| Rc::ptr_eq(owner, ids))
        {
            return Err(Error::UnknownNode);
        }
        self.owner = None;
        Ok(self.id)
    }
}

impl Drop for ReservedNodeId {
    fn drop(&mut self) {
        if let Some(owner) = self.owner.take() {
            owner.recycle(self.id);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reports_exhaustion_after_the_last_index() {
        let ids = Rc::new(NodeIds {
            next: Cell::new(u64::from(u32::MAX)),
            ..NodeIds::default()
        });
        let last = ids.reserve().unwrap();
        assert_eq!(last.id().index, u32::MAX);
        assert!(matches!(ids.reserve(), Err(Error::NodeIdsExhausted)));
        let unpublished = last.id();
        drop(last);
        assert_eq!(ids.reserve().unwrap().id(), unpublished);
    }
}
