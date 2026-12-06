//! Session-owned list and scroll drivers. Handles are an index plus a generation.

use std::cell::{Cell, OnceCell, RefCell};
use std::rc::Rc;

use crate::tree::{NodeId, Tree};

use super::controller::{DragStep, ParentLink, ScrollController};
use super::driver::{ListDiff, ListDriver, ListNodes};
use crate::motion::PullMode;

/// Pull threshold, rubber band, and content floor for one scroll driver.
#[derive(Clone, Copy, Debug)]
pub struct ScrollConfig {
    pub content_min: f32,
    pub pull_mode: PullMode,
    pub threshold: f32,
    pub rubber: bool,
    pub factor: f32,
}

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
    pub binds: Vec<(u32, i32)>,
    pub pin_index: Option<i32>,
    pub end_reached: bool,
}

impl ListBindBatch {
    pub fn is_empty(&self) -> bool {
        self.binds.is_empty() && self.pin_index.is_none() && !self.end_reached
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
pub(crate) struct DriverIds {
    lists: DriverSlots,
    scrolls: DriverSlots,
}

impl DriverIds {
    pub(crate) fn reserve_list(&self) -> DriverId {
        self.lists.reserve()
    }

    pub(crate) fn reserve_scroll(&self) -> DriverId {
        self.scrolls.reserve()
    }

    #[cfg(feature = "js")]
    pub(crate) fn cancel_scroll(&self, id: DriverId) {
        self.scrolls.recycle(id);
    }
}

#[derive(Default)]
pub struct DriverSet {
    lists: Vec<Entry<ListDriver>>,
    scrolls: Vec<Entry<ScrollController>>,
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

    #[cfg(feature = "js")]
    pub(crate) fn ids(&self) -> Rc<DriverIds> {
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
    ) -> bool {
        let Some(driver) = get_mut(&mut self.lists, id) else {
            return false;
        };
        driver.configure(estimate, overscan, blocked);
        self.dirty = true;
        true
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
            driver.set_sticky(sticky);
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

    #[cfg(feature = "js")]
    pub(crate) fn hide_failed_list_binds(&mut self, tree: &mut Tree, batches: &[ListBindBatch]) {
        for batch in batches {
            if let Some(driver) = get_mut(&mut self.lists, batch.id) {
                for &(slot, _) in &batch.binds {
                    driver.hide_failed_bind(tree, slot);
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

    pub fn scroll_create(&mut self) -> DriverId {
        let id = self.ids.get_or_init(Rc::default).reserve_scroll();
        self.scroll_install(id);
        id
    }

    pub(crate) fn scroll_install(&mut self, id: DriverId) {
        install(&mut self.scrolls, id, ScrollController::default());
    }

    pub fn scroll_release(&mut self, id: DriverId) -> bool {
        let removed = release(
            &mut self.scrolls,
            &self.ids.get_or_init(Rc::default).scrolls,
            id,
        );
        self.dirty |= removed;
        removed
    }

    pub fn scroll_bind(
        &mut self,
        id: DriverId,
        viewport: Option<NodeId>,
        content: Option<NodeId>,
        tree: &Tree,
    ) -> bool {
        let Some(controller) = get_mut(&mut self.scrolls, id) else {
            return false;
        };
        controller.bind(viewport, content, tree);
        self.dirty = true;
        true
    }

    pub fn scroll_unbind(&mut self, id: DriverId) -> bool {
        let Some(controller) = get_mut(&mut self.scrolls, id) else {
            return false;
        };
        controller.unbind();
        self.dirty = true;
        true
    }

    pub fn scroll_configure(
        &mut self,
        id: DriverId,
        config: ScrollConfig,
        parent: Option<DriverId>,
        tree: &mut Tree,
    ) -> bool {
        let link = parent.filter(|parent| {
            self.scrolls
                .get(parent.index as usize)
                .is_some_and(|entry| entry.generation == parent.generation && entry.value.is_some())
        });
        let Some(controller) = get_mut(&mut self.scrolls, id) else {
            return false;
        };
        controller.configure(
            config.content_min,
            config.pull_mode,
            config.threshold,
            config.rubber,
            config.factor,
            link.map(|parent| ParentLink {
                index: parent.index,
                generation: parent.generation,
            }),
        );
        self.dirty = true;
        let Some(viewport) = controller.viewport() else {
            return true;
        };
        let _ = tree.set_content_min(viewport, config.content_min);
        let _ = tree.set_scroll_pull(viewport, config.pull_mode, config.threshold);
        true
    }

    pub fn scroll_drag_by(
        &mut self,
        id: DriverId,
        tree: &mut Tree,
        dx: f32,
        dy: f32,
    ) -> Option<DragStep> {
        let parent = get_mut(&mut self.scrolls, id)?.parent;
        let step = get_mut(&mut self.scrolls, id)?.drag_by(tree, dx, dy);
        if !step.pending {
            return Some(step);
        }
        if let Some(parent) = parent
            && self.consume_at(parent, tree, step.overflow_x, step.overflow_y)
        {
            let _ = get_mut(&mut self.scrolls, id).is_some_and(|controller| {
                controller.finish_drag(tree, true);
                true
            });
            return Some(DragStep {
                pending: false,
                ..step
            });
        }
        Some(step)
    }

    pub fn scroll_finish(&mut self, id: DriverId, tree: &mut Tree, taken: bool) -> Option<bool> {
        let controller = get_mut(&mut self.scrolls, id)?;
        let refresh = controller.finish_drag(tree, taken);
        if refresh && let Some(viewport) = controller.viewport() {
            self.events.push(DriverEvent::Refresh { viewport });
        }
        Some(refresh)
    }

    pub fn scroll_drag_end(&mut self, id: DriverId) -> Option<bool> {
        let controller = get_mut(&mut self.scrolls, id)?;
        let refresh = controller.drag_end();
        if refresh && let Some(viewport) = controller.viewport() {
            self.events.push(DriverEvent::Refresh { viewport });
        }
        Some(refresh)
    }

    pub fn scroll_wheel(&mut self, id: DriverId, tree: &mut Tree, dx: f32, dy: f32) -> bool {
        let Some(controller) = get_mut(&mut self.scrolls, id) else {
            return false;
        };
        controller.wheel(tree, dx, dy);
        true
    }

    pub fn scroll_query(&self, id: DriverId, tree: &Tree, cmd: i32) -> Option<(f32, f32)> {
        let entry = self.scrolls.get(id.index as usize)?;
        if entry.generation != id.generation {
            return None;
        }
        entry
            .value
            .as_ref()
            .map(|controller| controller.query(tree, cmd))
    }

    pub fn scroll_consume(
        &mut self,
        id: DriverId,
        tree: &mut Tree,
        ox: f32,
        oy: f32,
    ) -> Option<bool> {
        Some(get_mut(&mut self.scrolls, id)?.consume(tree, ox, oy))
    }

    pub fn tick(&mut self, tree: &mut Tree) {
        let pending = tree.take_refresh();
        let epoch = tree.scroll_driver_epoch();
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
        for controller in self
            .scrolls
            .iter_mut()
            .filter_map(|entry| entry.value.as_mut())
        {
            if controller.tick(tree)
                && let Some(viewport) = controller.viewport()
            {
                self.events.push(DriverEvent::Refresh { viewport });
            }
        }
    }

    /// Revalidates coverage after prefetch rows have mounted and been laid out.
    pub fn refresh_compositor_windows(&self, tree: &mut Tree) {
        tree.list_compositor_windows.retain(|node, _| {
            self.lists
                .iter()
                .any(|entry| entry.value.as_ref().and_then(ListDriver::viewport) == Some(*node))
        });
        for driver in self.lists.iter().filter_map(|entry| entry.value.as_ref()) {
            if let Some(node) = driver.viewport() {
                let window = driver.compositor_window(tree);
                if tree.list_compositor_windows.insert(node, window) != Some(window) {
                    tree.canvas_geometry_changed();
                }
            }
        }
    }

    fn consume_at(&mut self, parent: ParentLink, tree: &mut Tree, ox: f32, oy: f32) -> bool {
        let id = DriverId {
            index: parent.index,
            generation: parent.generation,
        };
        get_mut(&mut self.scrolls, id).is_some_and(|controller| controller.consume(tree, ox, oy))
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
