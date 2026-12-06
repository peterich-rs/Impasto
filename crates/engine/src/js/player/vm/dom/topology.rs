use crate::tree::topology::{Links, Topology};
use crate::{Error, NodeId};

use super::Tag;

#[derive(Default)]
pub(in crate::js::player::vm) struct Mirror(Vec<Option<(u32, Record)>>);

struct Record {
    tag: Tag,
    links: Links,
    live: bool,
}

impl Mirror {
    pub(super) fn create(&mut self, id: NodeId, tag: Tag) {
        let index = id.slot();
        if index >= self.0.len() {
            self.0.resize_with(index + 1, || None);
        }
        self.0[index] = Some((
            id.generation,
            Record {
                tag,
                links: Links::default(),
                live: true,
            },
        ));
    }

    pub(in crate::js::player::vm) fn mark_retired(&mut self, ids: &[NodeId]) {
        for &id in ids {
            if let Some(record) = self.record_mut(id) {
                record.live = false;
            }
        }
    }

    pub(super) fn forget(&mut self, id: NodeId) {
        if self.record(id).is_some() {
            self.0[id.slot()] = None;
        }
    }

    pub(in crate::js::player::vm) fn tag(&self, id: NodeId) -> Option<Tag> {
        self.record(id)
            .filter(|record| record.live)
            .map(|record| record.tag)
    }

    pub(super) fn detach(&mut self, id: NodeId) {
        let links = *self.edit(id);
        let Some(parent) = links.parent else { return };
        if let Some(prev) = links.prev {
            self.edit(prev).next = links.next;
        } else {
            self.edit(parent).first = links.next;
        }
        if let Some(next) = links.next {
            self.edit(next).prev = links.prev;
        } else {
            self.edit(parent).last = links.prev;
        }
        let child = self.edit(id);
        child.parent = None;
        child.prev = None;
        child.next = None;
    }

    pub(super) fn insert(&mut self, parent: NodeId, child: NodeId, next: Option<NodeId>) {
        self.detach(child);
        let prev = match next {
            Some(next) => self.edit(next).prev,
            None => self.edit(parent).last,
        };
        if let Some(prev) = prev {
            self.edit(prev).next = Some(child);
        } else {
            self.edit(parent).first = Some(child);
        }
        if let Some(next) = next {
            self.edit(next).prev = Some(child);
        } else {
            self.edit(parent).last = Some(child);
        }
        let links = self.edit(child);
        links.parent = Some(parent);
        links.prev = prev;
        links.next = next;
    }

    #[cfg(test)]
    pub(in crate::js::player::vm) fn verify(&self, tree: &crate::tree::Tree) {
        for (index, slot) in self.0.iter().enumerate() {
            if let Some((generation, record)) = slot {
                let id = NodeId {
                    index: crate::cast::u32_from_usize(index),
                    generation: *generation,
                };
                assert_eq!(tree.links(id).unwrap(), record.links, "node {id:?}");
            }
        }
    }

    fn record(&self, id: NodeId) -> Option<&Record> {
        let (generation, record) = self.0.get(id.slot())?.as_ref()?;
        (*generation == id.generation).then_some(record)
    }

    fn record_mut(&mut self, id: NodeId) -> Option<&mut Record> {
        let (generation, record) = self.0.get_mut(id.slot())?.as_mut()?;
        (*generation == id.generation).then_some(record)
    }

    fn edit(&mut self, id: NodeId) -> &mut Links {
        &mut self
            .record_mut(id)
            .unwrap_or_else(|| unreachable!("validated scene node {id:?}"))
            .links
    }
}

impl Topology for Mirror {
    fn links(&self, id: NodeId) -> Result<Links, Error> {
        self.record(id)
            .filter(|record| record.live)
            .map(|record| record.links)
            .ok_or(Error::UnknownNode)
    }

    fn can_parent(&self, id: NodeId) -> Result<bool, Error> {
        Ok(self.tag(id).ok_or(Error::UnknownNode)? != Tag::Image)
    }
}

#[cfg(test)]
mod tests {
    use super::{Error, Links, Mirror, NodeId, Tag, Topology};

    #[test]
    fn retired_generation_cannot_read_or_clear_a_reused_slot() {
        let old = NodeId {
            index: 3,
            generation: 1,
        };
        let new = NodeId {
            generation: 2,
            ..old
        };
        let mut mirror = Mirror::default();
        mirror.create(old, Tag::Image);
        assert!(!mirror.can_parent(old).unwrap());
        mirror.mark_retired(&[old]);
        assert!(matches!(mirror.links(old), Err(Error::UnknownNode)));
        assert!(mirror.tag(old).is_none());
        mirror.create(new, Tag::Image);
        mirror.mark_retired(&[old]);
        mirror.forget(old);
        assert!(matches!(mirror.can_parent(old), Err(Error::UnknownNode)));
        assert_eq!(mirror.links(new).unwrap(), Links::default());
        mirror.forget(new);
        assert!(matches!(mirror.links(new), Err(Error::UnknownNode)));
    }
}
