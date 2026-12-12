use std::cell::Cell;

use super::{LayoutCause, LayoutTrace, RootLayoutTrigger, TextProbeTrace};

/// Layout pass counters, timings, and text measurement probe traces.
pub(in crate::tree) struct LayoutMetrics {
    pub(in crate::tree) layout_passes: u64,
    sync_visited: u32,
    sync_synced: u32,
    sync_ms: f64,
    taffy_ms: f64,
    /// Sum of `layout` bodies since the last [`LayoutMetrics::take_trace`].
    layout_work_ms: f64,
    /// `layout` calls that entered Taffy since the last trace.
    layout_entries: u32,
    root_layouts: u32,
    root_layout_trigger: Option<RootLayoutTrigger>,
    local_layouts: u32,
    same_text_layouts: u32,
    /// First reason `needs_layout` became true since the last trace.
    layout_cause: LayoutCause,
    pub(in crate::tree) pending_layout_cause: LayoutCause,
    pub(super) text_reused: Cell<u32>,
    pub(super) text_shaped: Cell<u32>,
    pub(super) trace_text_probes: bool,
    pub(super) text_probes: TextProbeTrace,
}

impl LayoutMetrics {
    pub(in crate::tree) fn new() -> Self {
        Self {
            layout_passes: 0,
            sync_visited: 0,
            sync_synced: 0,
            sync_ms: 0.0,
            taffy_ms: 0.0,
            layout_work_ms: 0.0,
            layout_entries: 0,
            root_layouts: 0,
            root_layout_trigger: None,
            local_layouts: 0,
            same_text_layouts: 0,
            layout_cause: LayoutCause::None,
            pending_layout_cause: LayoutCause::None,
            text_reused: Cell::new(0),
            text_shaped: Cell::new(0),
            trace_text_probes: false,
            text_probes: TextProbeTrace::default(),
        }
    }

    pub(super) fn note_cause(&mut self, cause: LayoutCause) {
        if self.layout_cause == LayoutCause::None {
            self.layout_cause = cause;
        }
        if self.pending_layout_cause == LayoutCause::None {
            self.pending_layout_cause = cause;
        }
    }

    pub(super) fn take_trace(&mut self, cache_hits: u32, cache_misses: u32) -> LayoutTrace {
        let trace = LayoutTrace {
            laywork_ms: self.layout_work_ms,
            passes: self.layout_entries,
            root_layouts: self.root_layouts,
            local_layouts: self.local_layouts,
            same_text_layouts: self.same_text_layouts,
            text_reused: self.text_reused.take(),
            text_shaped: self.text_shaped.take(),
            text_probes: std::mem::take(&mut self.text_probes),
            cause: self.layout_cause,
            root_trigger: self.root_layout_trigger.take(),
            cache_hits,
            cache_misses,
        };
        self.layout_work_ms = 0.0;
        self.layout_entries = 0;
        self.root_layouts = 0;
        self.local_layouts = 0;
        self.same_text_layouts = 0;
        self.layout_cause = LayoutCause::None;
        trace
    }

    pub(in crate::tree) fn reset_sync_stats(&mut self) {
        self.sync_visited = 0;
        self.sync_synced = 0;
        self.sync_ms = 0.0;
        self.taffy_ms = 0.0;
    }

    pub(in crate::tree) fn sync_counts(&self) -> (u32, u32) {
        (self.sync_visited, self.sync_synced)
    }

    pub(super) fn timing_ms(&self) -> (f64, f64) {
        (self.taffy_ms, self.sync_ms)
    }

    pub(super) fn work_ms(&self) -> f64 {
        self.layout_work_ms
    }

    pub(in crate::tree) fn record_sync_visit(&mut self, synced: bool) {
        self.sync_visited = self.sync_visited.saturating_add(1);
        if synced {
            self.sync_synced = self.sync_synced.saturating_add(1);
        }
    }

    pub(in crate::tree) fn add_sync_ms(&mut self, ms: f64) {
        self.sync_ms += ms;
    }

    pub(super) fn add_taffy_ms(&mut self, ms: f64) {
        self.taffy_ms += ms;
    }

    pub(super) fn add_layout_work_ms(&mut self, ms: f64) {
        self.layout_work_ms += ms;
    }

    pub(super) fn record_root_layout(&mut self, trigger: RootLayoutTrigger) {
        self.root_layout_trigger.get_or_insert(trigger);
        self.root_layouts = self.root_layouts.saturating_add(1);
    }

    pub(super) fn record_local_layouts(&mut self, count: usize) {
        self.local_layouts = self
            .local_layouts
            .saturating_add(crate::cast::u32_from_usize(count));
    }

    pub(super) fn record_pass(&mut self) {
        self.layout_passes = self.layout_passes.saturating_add(1);
        self.layout_entries = self.layout_entries.saturating_add(1);
    }

    pub(super) fn record_same_text_layout(&mut self) {
        self.same_text_layouts = self.same_text_layouts.saturating_add(1);
    }

    pub(super) fn clear_pending_cause(&mut self) {
        self.pending_layout_cause = LayoutCause::None;
    }
}
