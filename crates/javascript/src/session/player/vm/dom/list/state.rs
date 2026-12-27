//! Per-list state, keys, type interning, and driver index.

use std::cell::Cell;

use impasto::ui::tree::list::{DriverId, ListLayout, PIN_SLOT};
use rustc_hash::FxHashMap;

use super::super::js;
use super::super::kernel::{AtomId, EdgeMut, EdgeSlot, GcAtom, ValueIdentity};
use super::super::*;
use super::parse::parse_pool_type_key;
use super::pool::PoolTypeKey;
use super::range::RangeSource;

pub(super) struct SlotCell {
    pub(super) root: reactive::Owner,
    pub(super) viewport_id: Rc<Cell<impasto::ui::NodeId>>,
    pub(super) index: EdgeSlot,
    pub(super) version: EdgeSlot,
    pub(super) current_index: i32,
    pub(super) version_num: i32,
    pub(super) node: impasto::ui::NodeId,
    pub(super) type_id: u16,
    pub(super) attached: bool,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub(super) enum KeyId {
    Atom(AtomId),
    BigInt(AtomId),
    Number(u64),
    Value(ValueIdentity),
}

pub(super) enum ItemKey {
    Atom(GcAtom),
    BigInt(GcAtom),
    Number(u64),
    Value(ValueIdentity, EdgeSlot),
}

impl ItemKey {
    pub(super) fn id(&self) -> KeyId {
        match self {
            Self::Atom(atom) => KeyId::Atom(atom.id()),
            Self::BigInt(atom) => KeyId::BigInt(atom.id()),
            Self::Number(bits) => KeyId::Number(*bits),
            Self::Value(id, _) => KeyId::Value(*id),
        }
    }

    pub(super) fn release(self, edges: &mut EdgeMut<'_>, ctx: &Ctx<'_>) -> js::Result<()> {
        if let Self::Value(_, slot) = self {
            edges.remove(ctx, slot)?;
        }
        Ok(())
    }
}

pub(super) enum StagedKey<'js> {
    Atom(GcAtom),
    BigInt(GcAtom),
    Number(u64),
    Value(ValueIdentity, Value<'js>),
}

impl StagedKey<'_> {
    pub(super) fn id(&self) -> KeyId {
        match self {
            Self::Atom(atom) => KeyId::Atom(atom.id()),
            Self::BigInt(atom) => KeyId::BigInt(atom.id()),
            Self::Number(bits) => KeyId::Number(*bits),
            Self::Value(id, _) => KeyId::Value(*id),
        }
    }

    pub(super) fn into_item_key(
        self,
        ctx: &Ctx<'_>,
        edges: &mut EdgeMut<'_>,
    ) -> js::Result<ItemKey> {
        Ok(match self {
            Self::Atom(atom) => ItemKey::Atom(atom),
            Self::BigInt(atom) => ItemKey::BigInt(atom),
            Self::Number(bits) => ItemKey::Number(bits),
            Self::Value(id, value) => ItemKey::Value(id, edges.push(ctx, &value)?),
        })
    }
}

pub(in crate::session::player::vm::dom) struct ListData {
    pub(super) id: DriverId,
    pub(super) owner: reactive::Owner,
    pub(super) releases: Weak<RefCell<Vec<DriverId>>>,
    pub(super) viewport_id: impasto::ui::NodeId,
    pub(super) content_id: impasto::ui::NodeId,
    pub(super) props: EdgeSlot,
    pub(super) content: EdgeSlot,
    pub(super) stack: impasto::ui::NodeId,
    pub(super) pin: Option<EdgeSlot>,
    pub(super) pinned_cell: Option<SlotCell>,
    pub(super) items_signal: EdgeSlot,
    pub(super) items_value: EdgeSlot,
    pub(super) items_gen: i32,
    pub(super) empty_signal: Option<EdgeSlot>,
    pub(super) pool: Option<EdgeSlot>,
    pub(super) store: Option<EdgeSlot>,
    pub(super) store_filter: Option<EdgeSlot>,
    pub(super) store_projection: Option<Vec<u32>>,
    pub(super) store_raw_len: u32,
    pub(super) store_len: u32,
    pub(super) store_epoch: u64,
    pub(super) store_initialized: bool,
    pub(super) store_dirty: bool,
    pub(super) keys: Vec<ItemKey>,
    pub(super) type_interner: FxHashMap<KeyId, u16>,
    pub(super) type_values: Vec<EdgeSlot>,
    pub(super) type_pool_keys: Vec<PoolTypeKey>,
    pub(super) last_item_types: Vec<u16>,
    pub(super) last_spans: Vec<u16>,
    pub(super) source: Option<RangeSource>,
    pub(super) last_layout: Option<ListLayout>,
    pub(super) cells: Vec<Option<SlotCell>>,
}

impl ListData {
    pub(super) fn cell(&self, slot: u32) -> Option<&SlotCell> {
        if slot == PIN_SLOT {
            self.pinned_cell.as_ref()
        } else {
            self.cells.get(slot as usize)?.as_ref()
        }
    }

    pub(super) fn cell_slot_mut(&mut self, slot: u32) -> &mut Option<SlotCell> {
        if slot == PIN_SLOT {
            &mut self.pinned_cell
        } else {
            let slot = slot as usize;
            if self.cells.len() <= slot {
                self.cells.resize_with(slot + 1, || None);
            }
            &mut self.cells[slot]
        }
    }

    pub(super) fn invalidate_cached_config(&mut self) {
        self.last_layout = None;
        self.last_item_types.clear();
        self.last_spans.clear();
    }
}

impl Drop for ListData {
    fn drop(&mut self) {
        if let Some(releases) = self.releases.upgrade() {
            releases.borrow_mut().push(self.id);
        }
    }
}

pub(super) fn pool_key_for_type(list: &ListData, type_id: u16) -> PoolTypeKey {
    list.type_pool_keys
        .get(type_id as usize)
        .cloned()
        .unwrap_or(PoolTypeKey::Default)
}

pub(super) fn intern_type_value<'js>(
    ctx: &Ctx<'js>,
    viewport: &Value<'js>,
    value: &Value<'js>,
) -> js::Result<u16> {
    let (kid, pkey) = parse_pool_type_key(ctx, value)?;
    node::with_list_mut(ctx, viewport, |list, edges| {
        if let Some(&tid) = list.type_interner.get(&kid) {
            return Ok(tid);
        }
        let tid = u16::try_from(list.type_values.len())
            .map_err(|_| type_error(ctx, "<List> itemType exceeds maximum distinct types"))?;
        let slot = edges.push(ctx, value)?;
        list.type_interner.insert(kid, tid);
        list.type_values.push(slot);
        list.type_pool_keys.push(pkey);
        Ok(tid)
    })?
    .ok_or_else(|| type_error(ctx, "expected a List viewport"))
}

#[derive(Default)]
pub(in crate::session::player::vm::dom) struct ListIndex {
    slots: Vec<Option<(DriverId, impasto::ui::NodeId)>>,
}

impl ListIndex {
    pub(super) fn insert(&mut self, driver: DriverId, node: impasto::ui::NodeId) -> js::Result<()> {
        let index = driver.index as usize;
        if index >= self.slots.len() {
            self.slots
                .try_reserve(index + 1 - self.slots.len())
                .map_err(|_| js::Error::Allocation)?;
            self.slots.resize(index + 1, None);
        }
        self.slots[index] = Some((driver, node));
        Ok(())
    }

    pub(super) fn get(&self, driver: DriverId) -> Option<impasto::ui::NodeId> {
        let (current, node) = self.slots.get(driver.index as usize).copied().flatten()?;
        (current == driver).then_some(node)
    }

    pub(in crate::session::player::vm::dom) fn remove(&mut self, driver: DriverId) {
        if self.get(driver).is_some() {
            self.slots[driver.index as usize] = None;
        }
    }
}
