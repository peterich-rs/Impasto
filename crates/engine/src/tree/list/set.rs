//! Session-owned list drivers. Handles are an index plus a generation.

use std::cell::{Cell, OnceCell, RefCell};
use std::rc::Rc;

use crate::tree::{NodeId, Tree};

use super::driver::{
    ListAnimationConfig, ListDiff, ListDriver, ListNodes, ListRangeUpdate, ListSlotBind,
    ListTypePatch, ListViewabilityConfig, ListViewabilityUpdate,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct DriverId {
    pub index: u32,
    pub generation: u32,
}

#[derive(Clone, Debug)]
pub enum DriverEvent {
    Refresh { viewport: NodeId },
}

#[derive(Debug)]
pub struct ListBindBatch {
    pub id: DriverId,
    pub window: std::ops::Range<u32>,
    pub binds: Vec<ListSlotBind>,
    pub pin_index: Option<(i32, u16)>,
    pub retired: Vec<u32>,
    pub end_reached: bool,
    pub range_update: Option<ListRangeUpdate>,
    pub viewability: Option<ListViewabilityUpdate>,
}

impl ListBindBatch {
    pub fn is_empty(&self) -> bool {
        self.binds.is_empty()
            && self.pin_index.is_none()
            && self.retired.is_empty()
            && !self.end_reached
            && self.range_update.is_none()
            && self.viewability.is_none()
    }
}

struct Entry<T> {
    generation: u32,
    value: Option<T>,
}

#[derive(Default)]
struct DriverSlots {
    next: Cell<usize>,
    free: RefCell<Vec<DriverId>>,
}

impl DriverSlots {
    fn reserve(&self) -> DriverId {
        self.free.borrow_mut().pop().unwrap_or_else(|| {
            let index = self.next.get();
            self.next.set(index + 1);
            DriverId {
                index: crate::cast::u32_from_usize(index),
                generation: 1,
            }
        })
    }

    fn recycle(&self, id: DriverId) {
        self.free.borrow_mut().push(id);
    }
}

#[derive(Default)]
#[doc(hidden)]
pub struct DriverIds {
    lists: DriverSlots,
}

impl DriverIds {
    pub fn reserve_list(&self) -> DriverId {
        self.lists.reserve()
    }
}

#[derive(Default)]
pub struct DriverSet {
    lists: Vec<Entry<ListDriver>>,
    ids: OnceCell<Rc<DriverIds>>,
    events: Vec<DriverEvent>,
    dirty: bool,
    geometry_epoch: Option<(u64, u64)>,
}

impl DriverSet {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn wants_frame(&self, tree: &Tree) -> bool {
        self.lists
            .iter()
            .filter_map(|entry| entry.value.as_ref())
            .any(|driver| driver.wants_frame(tree))
    }

    pub fn next_wake_ms(&self) -> Option<f64> {
        self.lists
            .iter()
            .filter_map(|entry| entry.value.as_ref()?.next_wake_ms())
            .min_by(f64::total_cmp)
    }

    pub fn take_events(&mut self) -> Vec<DriverEvent> {
        std::mem::take(&mut self.events)
    }

    pub fn list_create(&mut self, overscan: i32, estimate: f32) -> DriverId {
        let id = self.ids.get_or_init(Rc::default).reserve_list();
        self.list_install(id, overscan, estimate);
        id
    }

    pub(crate) fn list_install(&mut self, id: DriverId, overscan: i32, estimate: f32) {
        install(&mut self.lists, id, ListDriver::new(overscan, estimate));
    }

    pub fn ids(&self) -> Rc<DriverIds> {
        Rc::clone(self.ids.get_or_init(Rc::default))
    }

    pub fn list_release(&mut self, id: DriverId) -> bool {
        let removed = release(
            &mut self.lists,
            &self.ids.get_or_init(Rc::default).lists,
            id,
        );
        self.dirty |= removed;
        removed
    }

    pub fn list_bind(&mut self, id: DriverId, nodes: ListNodes) -> bool {
        let Some(driver) = get_mut(&mut self.lists, id) else {
            return false;
        };
        driver.bind(nodes);
        self.dirty = true;
        true
    }

    pub fn list_configure(
        &mut self,
        id: DriverId,
        estimate: f32,
        overscan: i32,
        blocked: bool,
        max_pool_per_type: u16,
    ) -> bool {
        let Some(driver) = get_mut(&mut self.lists, id) else {
            return false;
        };
        driver.configure(estimate, overscan, blocked, max_pool_per_type);
        self.dirty = true;
        true
    }

    pub fn set_list_item_types(
        &mut self,
        tree: &mut Tree,
        id: DriverId,
        types: Vec<u16>,
    ) -> Vec<(u32, i32)> {
        self.dirty = true;
        get_mut(&mut self.lists, id)
            .map_or_else(Vec::new, |driver| driver.set_item_types(tree, types))
    }

    pub fn patch_list_item_types(
        &mut self,
        tree: &mut Tree,
        id: DriverId,
        patch: ListTypePatch,
    ) -> Vec<(u32, i32)> {
        self.dirty = true;
        get_mut(&mut self.lists, id)
            .map_or_else(Vec::new, |driver| driver.patch_item_types(tree, patch))
    }

    pub fn set_list_spans(&mut self, id: DriverId, spans: Vec<u16>) {
        if let Some(driver) = get_mut(&mut self.lists, id) {
            self.dirty |= driver.set_spans(spans);
        }
    }

    pub fn patch_list_spans(&mut self, id: DriverId, patch: ListTypePatch) {
        if let Some(driver) = get_mut(&mut self.lists, id) {
            self.dirty |= driver.patch_spans(patch);
        }
    }

    pub fn list_snap_target(
        &self,
        tree: &Tree,
        viewport: NodeId,
        prop: crate::motion::AnimProp,
    ) -> Option<f32> {
        let id = self.driver_for_viewport(viewport)?;
        let entry = self.lists.get(id.index as usize)?;
        if entry.generation != id.generation {
            return None;
        }
        entry.value.as_ref()?.snap_target(tree, prop)
    }

    pub fn set_list_animation(
        &mut self,
        tree: &mut Tree,
        id: DriverId,
        config: ListAnimationConfig,
    ) {
        if let Some(driver) = get_mut(&mut self.lists, id) {
            self.dirty |= driver.set_animation(tree, config);
        }
    }

    pub fn set_list_viewability(&mut self, id: DriverId, config: Option<ListViewabilityConfig>) {
        if let Some(driver) = get_mut(&mut self.lists, id) {
            self.dirty |= driver.set_viewability(config);
        }
    }

    pub fn set_list_observe_range(&mut self, id: DriverId, observe: bool) {
        if let Some(driver) = get_mut(&mut self.lists, id) {
            self.dirty |= driver.set_observe_range(observe);
        }
    }

    pub fn apply_list_diff(
        &mut self,
        tree: &mut Tree,
        id: DriverId,
        diff: ListDiff,
    ) -> Vec<(u32, i32)> {
        self.dirty = true;
        get_mut(&mut self.lists, id).map_or_else(Vec::new, |driver| driver.apply_diff(tree, diff))
    }

    pub fn set_list_sticky(&mut self, id: DriverId, sticky: Vec<u32>) {
        if let Some(driver) = get_mut(&mut self.lists, id) {
            self.dirty |= driver.set_sticky(sticky);
        }
    }

    pub fn set_list_pin(&mut self, id: DriverId, pin: NodeId) {
        if let Some(driver) = get_mut(&mut self.lists, id) {
            driver.set_pin(pin);
            self.dirty = true;
        }
    }

    pub fn note_cell_bound(&mut self, id: DriverId, slot: u32, node: NodeId, index: u32) {
        if let Some(driver) = get_mut(&mut self.lists, id) {
            driver.note_cell_bound(slot, node, index);
        }
    }

    pub fn layout_and_measure_lists(&mut self, tree: &mut Tree) -> Result<bool, crate::Error> {
        if !self.lists.iter().any(|entry| entry.value.is_some()) {
            return Ok(false);
        }
        tree.prepare_list_layout()?;
        let mut changed = false;
        for driver in self
            .lists
            .iter_mut()
            .filter_map(|entry| entry.value.as_mut())
        {
            changed |= driver.layout_and_measure(tree);
        }
        Ok(changed)
    }

    pub fn tick_lists(&mut self, tree: &mut Tree) -> Vec<ListBindBatch> {
        let mut batches = Vec::new();
        for (index, entry) in self.lists.iter_mut().enumerate() {
            if let Some(driver) = entry.value.as_mut() {
                let id = DriverId {
                    index: crate::cast::u32_from_usize(index),
                    generation: entry.generation,
                };
                let batch = driver.tick(tree, id);
                if !batch.is_empty() {
                    batches.push(batch);
                }
            }
        }
        batches
    }

    pub fn hide_failed_list_binds(&mut self, tree: &mut Tree, batches: &[ListBindBatch]) {
        for batch in batches {
            if let Some(driver) = get_mut(&mut self.lists, batch.id) {
                for bind in &batch.binds {
                    driver.hide_failed_bind(tree, bind.slot);
                }
            }
        }
    }

    pub fn list_configure_layout(
        &mut self,
        id: DriverId,
        layout: super::driver::ListLayout,
    ) -> Result<bool, super::driver::ListConfigError> {
        let Some(driver) = get_mut(&mut self.lists, id) else {
            return Ok(false);
        };
        driver.configure_layout(layout)?;
        self.dirty = true;
        Ok(true)
    }

    pub fn driver_for_viewport(&self, viewport: NodeId) -> Option<DriverId> {
        self.lists.iter().enumerate().find_map(|(index, entry)| {
            let driver = entry.value.as_ref()?;
            (driver.viewport() == Some(viewport)).then_some(DriverId {
                index: crate::cast::u32_from_usize(index),
                generation: entry.generation,
            })
        })
    }

    pub fn list_visible_range(&self, id: DriverId, tree: &Tree) -> Option<std::ops::Range<u32>> {
        let entry = self.lists.get(id.index as usize)?;
        if entry.generation != id.generation {
            return None;
        }
        entry.value.as_ref()?.visible_range(tree)
    }

    pub fn list_scroll_to_index(
        &mut self,
        id: DriverId,
        tree: &mut Tree,
        index: usize,
        align: super::driver::ListAlign,
        animated: bool,
    ) -> bool {
        let Some(driver) = get_mut(&mut self.lists, id) else {
            return false;
        };
        let Some(viewport) = driver.viewport() else {
            return false;
        };
        let accepted = driver.scroll_to_index(tree, viewport, index, align, animated);
        self.dirty |= accepted;
        accepted
    }

    pub fn tick(&mut self, tree: &mut Tree) {
        let pending = tree.take_refresh();
        let epoch = crate::tree::scroll::scroll_driver_epoch(tree);
        if pending.is_empty() && !self.dirty && self.geometry_epoch == Some(epoch) {
            return;
        }
        self.dirty = false;
        self.geometry_epoch = Some(epoch);
        self.events.extend(
            pending
                .into_iter()
                .map(|viewport| DriverEvent::Refresh { viewport }),
        );
    }

    /// Revalidates coverage after prefetch rows have mounted and been laid out.
    pub fn refresh_compositor_windows(&self, tree: &mut Tree) {
        tree.motion.list_compositor_windows.retain(|node, _| {
            self.lists
                .iter()
                .any(|entry| entry.value.as_ref().and_then(ListDriver::viewport) == Some(*node))
        });
        for driver in self.lists.iter().filter_map(|entry| entry.value.as_ref()) {
            if let Some(node) = driver.viewport() {
                let window = driver.compositor_window(tree);
                if tree.motion.list_compositor_windows.insert(node, window) != Some(window) {
                    tree.canvas_geometry_changed();
                }
            }
        }
    }
}

fn install<T>(entries: &mut Vec<Entry<T>>, id: DriverId, value: T) {
    let index = id.index as usize;
    entries.resize_with(entries.len().max(index + 1), || Entry {
        generation: 1,
        value: None,
    });
    let entry = &mut entries[index];
    debug_assert_eq!(entry.generation, id.generation);
    debug_assert!(entry.value.is_none(), "driver {id:?} is already installed");
    entry.value = Some(value);
}

fn release<T>(entries: &mut [Entry<T>], slots: &DriverSlots, id: DriverId) -> bool {
    let Some(entry) = entries.get_mut(id.index as usize) else {
        return false;
    };
    if entry.generation != id.generation || entry.value.is_none() {
        return false;
    }
    entry.value = None;
    entry.generation = entry.generation.wrapping_add(1).max(1);
    slots.recycle(DriverId {
        generation: entry.generation,
        ..id
    });
    true
}

fn get_mut<T>(entries: &mut [Entry<T>], id: DriverId) -> Option<&mut T> {
    let entry = entries.get_mut(id.index as usize)?;
    if entry.generation != id.generation {
        return None;
    }
    entry.value.as_mut()
}
