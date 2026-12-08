//! Explicit commit boundaries between the VM and scene.

use crate::tree::ops::{Op, Reply, SyncOp};
use crate::{Error, NodeId};

use super::{Host, nodes::dispatch_gestures};

impl Host {
    pub(super) fn enqueue(&self, op: Op) {
        self.ops.borrow_mut().push(op);
    }

    pub(super) fn commit_pending(&self) -> Result<(), Error> {
        loop {
            let batch = {
                let mut ops = self.ops.borrow_mut();
                if self.is_halted() {
                    ops.clear();
                    return Err(Error::LayoutRequired);
                }
                if ops.is_empty() {
                    return Ok(());
                }
                let inner = self.inner();
                let marks = &inner.marks;
                let started = marks.trace_enabled.get().then(std::time::Instant::now);
                let mut tree = inner.tree.borrow_mut();
                let batch = tree.apply_ops(&mut ops);
                self.interaction.set(tree.interaction_targets());
                let add = |cell: &std::cell::Cell<u32>, n| cell.set(cell.get().saturating_add(n));
                add(&marks.nodes_created, batch.created);
                add(&marks.sets, batch.sets);
                if let Some(started) = started {
                    add(&marks.mutation_calls, batch.calls);
                    add(&marks.mutation_equal, batch.equal);
                    add(&marks.text_writes, batch.text_writes);
                    marks
                        .mutation_time
                        .set(marks.mutation_time.get() + started.elapsed());
                }
                if batch.structural {
                    inner.nodes_changed_since_gc.set(true);
                }
                batch
            };
            if let Some(error) = batch.error {
                self.halt_scene(&error);
                return Err(error);
            }
            if !batch.retired.is_empty() {
                self.mark_retired(&batch.retired);
            }
            for (id, text) in batch.input_baselines {
                self.update_input_baseline(id, text);
            }
            if batch.refresh_ime {
                let _ = self.focus_changed();
            }
            if let Err(message) = dispatch_gestures(self, batch.gestures) {
                (self.inner().log)(3, &message);
            }
            if !batch.retired.is_empty() {
                let ids: Vec<_> = batch.retired.into_iter().map(NodeId::to_raw).collect();
                self.forget_ids(&ids);
            }
        }
    }

    pub(super) fn execute_sync(&self, op: SyncOp) -> Result<Reply, Error> {
        self.commit_pending()?;
        if let SyncOp::Animate { prop, .. } = &op {
            use crate::motion::AnimProp;
            if matches!(
                prop,
                AnimProp::Opacity
                    | AnimProp::TranslateX
                    | AnimProp::TranslateY
                    | AnimProp::Rotate
                    | AnimProp::Scale
                    | AnimProp::ScaleX
                    | AnimProp::ScaleY
                    | AnimProp::BorderRadius
            ) {
                let gestures = {
                    let mut tree = self.inner().tree.borrow_mut();
                    tree.flush_styles()?;
                    self.interaction.set(tree.interaction_targets());
                    tree.take_style_gestures()
                };
                dispatch_gestures(self, gestures).map_err(|_| Error::LayoutRequired)?;
                self.commit_pending()?;
            }
        }
        let reply = {
            let mut tree = self.inner().tree.borrow_mut();
            let reply = tree.apply_sync(op)?;
            self.interaction.set(tree.interaction_targets());
            reply
        };
        if let Reply::Gestures(gestures) = reply {
            dispatch_gestures(self, gestures).map_err(|_| Error::LayoutRequired)?;
            return Ok(Reply::Done);
        }
        Ok(reply)
    }
}

/// Commits pending style and layout work before reading a rectangle.
pub(super) fn commit_geometry(host: &Host) -> bool {
    if host.commit_pending().is_err() {
        return false;
    }
    let inner = host.inner();
    let marks = &inner.marks;
    let mut styles_settled = false;
    for _ in 0..super::MAX_SETTLE_PASSES {
        let notices = {
            let mut tree = inner.tree.borrow_mut();
            let mut flush_ms = 0.;
            let result = super::frame::measure(&mut flush_ms, || {
                let _trace =
                    tracing::trace_span!(target: "impasto::layout", "sync_styles").entered();
                tree.flush_styles()
            });
            marks
                .sync_layout_ms
                .set(marks.sync_layout_ms.get() + flush_ms);
            if result.is_err() {
                return false;
            }
            host.interaction.set(tree.interaction_targets());
            tree.take_style_gestures()
        };
        if notices.is_empty() {
            styles_settled = true;
            break;
        }
        if dispatch_gestures(host, notices).is_err() || host.commit_pending().is_err() {
            return false;
        }
    }
    if !styles_settled {
        return false;
    }
    let mut tree = inner.tree.borrow_mut();
    let before = tree.layout_work_ms();
    let mut sync_ms = 0.;
    let result = super::frame::measure(&mut sync_ms, || {
        let _trace = tracing::debug_span!(target: "impasto::layout", "sync_geometry").entered();
        if tree.needs_layout() {
            tree.layout()?;
        }
        tree.layout_and_measure_lists().map(|_| ())
    });
    let layout_ms = (tree.layout_work_ms() - before).max(0.);
    marks
        .sync_layout_ms
        .set(marks.sync_layout_ms.get() + sync_ms);
    marks
        .sync_layout_work_ms
        .set(marks.sync_layout_work_ms.get() + layout_ms);
    super::frame::bump(&marks.sync_layout_count);
    result.is_ok()
}
