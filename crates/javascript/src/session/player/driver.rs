//! Reconcile list and scroll drivers once per frame and deliver their events.

use impasto::ui::tree::list::DriverEvent;

use super::Inner;

pub(super) fn collect_driver_tick(inner: &Inner) -> Vec<DriverEvent> {
    inner.tree.borrow_mut().with_drivers(|drivers, tree| {
        drivers.tick(tree);

        drivers.take_events()
    })
}
