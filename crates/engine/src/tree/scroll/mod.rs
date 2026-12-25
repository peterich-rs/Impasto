//! Scroll offsets, physics, chaining, pull-to-refresh, fling, and scroll rules.

mod chain;
mod motion_list;
mod physics;
mod program;
mod pull;
mod rules;
mod tick;

pub(in crate::tree) use chain::{
    arm_chained_overscroll_spring, arm_chained_wheel_return, cancel_chained_scroll_motion,
    chained_scroll_targets, has_pre_scroll_ancestor, overscroll_target,
};
pub use motion_list::ScrollSample;
pub(in crate::tree) use motion_list::{ActiveMotion, BindingSource, MotionScrollEngine};
pub(in crate::tree) use physics::{
    apply_drag_desired, axis_of, has_overscroll_motion, resolve_wheel_drag, scroll_limits,
    unclamped_scroll_offset,
};
pub(in crate::tree) use program::{bounce_wheel, shift_scroll_anchor};
pub(in crate::tree) use pull::{
    commit_edge_pull, configure_list_pull, note_edge_pull, note_overscroll_pull,
    set_list_container_extent, set_list_content_extent,
};
pub(in crate::tree) use rules::{
    binding_values, effective_transform, forget_scroll_rules, scroll_channel_from,
    scroll_threshold_range_from,
};
pub(in crate::tree) use tick::{
    after_scroll_motion, apply_overscroll, apply_scroll, merge_wheel, note_scroll_phase,
    scroll_driver_epoch, settle_scroll_pixels, sync_scroll_phase,
};

use super::{Gesture, NodeId, Tree};
use crate::Error;
use crate::scene::{ScrollCurve, ScrollSource, ScrollTargetProp, ScrollThreshold};

impl Tree {
    pub fn take_scroll_paint_updates(&mut self) -> u32 {
        tick::take_scroll_paint_updates(self)
    }

    pub fn overscroll(&self, id: NodeId) -> Result<(f32, f32), Error> {
        physics::overscroll(self, id)
    }

    /// Scroll paint offset in scene points. Does not run Taffy.
    ///
    /// Hit testing and `record` apply the offset. A later `layout` keeps the
    /// cached boxes when this was the only change. The value is resolved by
    /// [`Tree::resolve_scroll`]. A locked drag on this node continues from the
    /// requested position, not from the clamped offset.
    pub fn set_scroll_offset(&mut self, id: NodeId, dx: f32, dy: f32) -> Result<(), Error> {
        physics::set_scroll_offset(self, id, dx, dy)
    }

    /// The only clamp. Drag, wheel, and [`Tree::set_scroll_offset`] all call this.
    ///
    /// Offset stays inside the limits. Overscroll is the stretch of whatever
    /// this call did not clamp away. Motion samples do not stretch again.
    pub fn resolve_scroll(
        &mut self,
        id: NodeId,
        desired_x: f32,
        desired_y: f32,
    ) -> Result<ScrollSample, Error> {
        physics::resolve_scroll(self, id, desired_x, desired_y)
    }

    /// 4-phase incremental delta distribution across nested scroll containers:
    /// 1) PreScroll ancestors consume forward deltas up to `[min, max]`,
    /// 2) `id` consumes remaining delta inside `[0, limits]`,
    /// 3) chained ancestors consume remaining delta inside `[min, limits]`,
    /// 4) only the final receiver enters overscroll.
    pub fn apply_chained_delta(
        &mut self,
        id: NodeId,
        dx: f32,
        dy: f32,
    ) -> Result<ScrollSample, Error> {
        chain::apply_chained_delta(self, id, dx, dy)
    }

    /// Floor used by `Tree::scroll_limits`. Does not run layout.
    pub fn set_content_min(&mut self, id: NodeId, min: f32) -> Result<(), Error> {
        pull::set_content_min(self, id, min)
    }

    /// Refresh threshold. `Overscroll` commits at idle. `Edge` commits on drag end.
    pub fn set_scroll_pull(
        &mut self,
        id: NodeId,
        mode: crate::motion::PullMode,
        threshold: f32,
    ) -> Result<(), Error> {
        pull::set_scroll_pull(self, id, mode, threshold)
    }

    pub fn take_refresh(&mut self) -> Vec<NodeId> {
        pull::take_refresh(self)
    }

    /// Starts coasting. Speeds are scene points per millisecond.
    ///
    /// The finger velocity is negated: a positive drag speed decreases the offset,
    /// matching the previous step. A slow release stops.
    pub fn arm_fling(&mut self, id: NodeId, vx: f32, vy: f32) -> Result<(), Error> {
        program::arm_fling(self, id, vx, vy)
    }

    /// Locks `id` to `axis`. The other component's offset, overscroll, and motions go to zero.
    pub fn set_scroll_axis(
        &mut self,
        id: NodeId,
        axis: crate::motion::ScrollAxis,
    ) -> Result<(), Error> {
        physics::set_scroll_axis(self, id, axis)
    }

    pub fn scroll_axis(&self, id: NodeId) -> Result<crate::motion::ScrollAxis, Error> {
        physics::scroll_axis(self, id)
    }

    /// Stores physics on `id`. Unknown nodes and non-scrolls fail.
    pub fn set_scroll_physics(
        &mut self,
        id: NodeId,
        physics: crate::motion::ScrollPhysics,
    ) -> Result<(), Error> {
        physics::set_scroll_physics(self, id, physics)
    }

    /// `false` keeps a coast that hits the edge on this scroll.
    /// The default is `true`.
    pub fn set_scroll_chain(&mut self, id: NodeId, chain: bool) -> Result<(), Error> {
        physics::set_scroll_chain(self, id, chain)
    }

    pub fn set_scroll_chain_mode(
        &mut self,
        id: NodeId,
        mode: super::ScrollChainMode,
    ) -> Result<(), Error> {
        physics::set_scroll_chain_mode(self, id, mode)
    }

    /// Stops coast, snap, and overscroll springs on `id` only.
    pub fn stop_scroll(&mut self, id: NodeId) -> Result<(), Error> {
        program::stop_scroll(self, id)
    }

    /// Springs the offset to `(x, y)` using this scroll's spring, or the given pair when set.
    pub fn set_page_anchor(&mut self, id: NodeId, page: Option<u32>) -> Result<(), Error> {
        program::set_page_anchor(self, id, page)
    }

    pub fn scroll_to(
        &mut self,
        id: NodeId,
        x: f32,
        y: f32,
        motion: crate::motion::ScrollMotion,
    ) -> Result<(), Error> {
        program::scroll_to(self, id, x, y, motion)
    }

    /// Friction asymptote clamped to the scroll limits. `None` when this scroll
    /// is not coasting. Callers treat the pair as an upper bound on the offset.
    pub fn fling_target(&self, id: NodeId) -> Option<(f32, f32)> {
        program::fling_target(self, id)
    }

    /// Springs the nearest scroll ancestors so `id` sits on `edge`.
    /// `Ok(false)` when nothing in the parent chain can scroll.
    pub fn scroll_into_view(&mut self, id: NodeId, edge: super::ScrollEdge) -> Result<bool, Error> {
        program::scroll_into_view(self, id, edge)
    }

    pub fn clear_fling(&mut self) {
        program::clear_fling(self)
    }

    /// Advances the clock by `dt_ms` and samples. Tests use this; the session
    /// passes [`Tree::tick_motions`] an absolute timestamp.
    pub fn tick_fling(&mut self, dt_ms: f64) -> bool {
        tick::tick_fling(self, dt_ms)
    }

    pub fn take_scroll_notices(&mut self) -> Vec<Gesture> {
        tick::take_scroll_notices(self)
    }

    /// Maximum logical scroll offsets on each axis.
    pub fn scroll_limits(&self, id: NodeId) -> (f32, f32) {
        scroll_limits(&self.store, &self.layout, id)
    }

    pub fn scroll_offset(&self, id: NodeId) -> Result<(f32, f32), Error> {
        physics::scroll_offset(self, id)
    }

    /// Coast, drag, or settle. The pull machine reads this after layout.
    pub fn scroll_phase(&self, id: NodeId) -> Result<crate::motion::ScrollPhase, Error> {
        physics::scroll_phase(self, id)
    }

    pub fn add_scroll_threshold(
        &mut self,
        node: NodeId,
        rule: ScrollThreshold,
    ) -> Result<u32, Error> {
        rules::add_scroll_threshold(self, node, rule)
    }

    pub fn remove_scroll_threshold(&mut self, id: u32) {
        rules::remove_scroll_threshold(self, id)
    }

    /// Initializes rules after layout and returns each edge once.
    pub fn update_scroll_thresholds(&mut self) -> Vec<(u32, bool)> {
        rules::update_scroll_thresholds(self)
    }

    pub fn add_scroll_binding(
        &mut self,
        source: NodeId,
        channel: ScrollSource,
        target: NodeId,
        prop: ScrollTargetProp,
        curve: ScrollCurve,
    ) -> Result<u32, Error> {
        rules::add_scroll_binding(self, source, channel, target, prop, curve)
    }

    pub fn bind_back_progress_opacity(
        &mut self,
        target: NodeId,
        curve: crate::scene::PiecewiseMap,
    ) -> Result<u32, Error> {
        rules::bind_back_progress_opacity(self, target, curve)
    }

    pub fn set_back_progress(&mut self, progress: f32) {
        rules::set_back_progress(self, progress)
    }

    pub fn remove_scroll_binding(&mut self, id: u32) {
        rules::remove_scroll_binding(self, id)
    }

    /// Reconcile linked offsets before list measurement or input sees the tree.
    pub fn sync_scroll_offsets(&mut self) {
        rules::sync_scroll_offsets(self)
    }

    /// Writes each motion's end value, then drops it.
    pub fn finish_motions(&mut self) {
        super::layout::finish_motions(self)
    }

    pub fn finish_motions_with(&mut self, reason: crate::motion::MotionEndReason) {
        super::layout::finish_motions_with(self, reason)
    }

    /// A spring, coast, timeline, or overscroll return is still sampling.
    pub fn motion_active(&self) -> bool {
        super::layout::motion_active(self)
    }

    /// Current sample of the motion on this property, if it is still running.
    pub fn motion_position(&self, id: NodeId, prop: crate::motion::AnimProp) -> Option<f32> {
        super::layout::motion_position(self, id, prop)
    }

    /// Current `(position, velocity_per_ms)` of an active motion on `(id, prop)`.
    pub fn motion_state(&self, id: NodeId, prop: crate::motion::AnimProp) -> Option<(f32, f32)> {
        super::layout::motion_state(self, id, prop)
    }

    /// Updates the time base for new motions without sampling existing ones.
    pub fn set_motion_clock(&mut self, target_ms: f64) {
        super::layout::set_motion_clock(self, target_ms)
    }

    /// Samples every active motion at `target_ms`. Returns whether any remain.
    pub fn tick_motions(&mut self, target_ms: f64) -> bool {
        super::layout::tick_motions(self, target_ms)
    }

    /// Motions that naturally completed or finished since the last take.
    pub fn take_motion_ends(&mut self) -> Vec<(NodeId, crate::motion::AnimProp)> {
        super::layout::take_motion_ends(self)
    }

    #[doc(hidden)]
    pub fn take_motion_end_ids(
        &mut self,
    ) -> Vec<(
        crate::scene::CompositorTrackId,
        NodeId,
        crate::motion::AnimProp,
    )> {
        super::layout::take_motion_end_ids(self)
    }

    /// All motion termination events (completed, cancelled, interrupted, removed, reduced).
    pub fn take_motion_end_events(&mut self) -> Vec<crate::motion::MotionEndEvent> {
        super::layout::take_motion_end_events(self)
    }

    /// Replaces any motion of `prop` on `id`, starting at the current motion clock.
    pub fn animate(
        &mut self,
        id: NodeId,
        prop: crate::motion::AnimProp,
        simulation: Box<dyn crate::motion::Simulation>,
    ) -> crate::scene::CompositorTrackId {
        super::layout::animate(self, id, prop, simulation)
    }

    /// Starts a fixed-duration motion using the same scene clock as springs.
    pub fn animate_timing(
        &mut self,
        node: NodeId,
        prop: crate::motion::AnimProp,
        tween: crate::motion::Tween,
        delay_ms: f64,
    ) -> Result<crate::scene::CompositorTrackId, Error> {
        super::layout::animate_timing(self, node, prop, tween, delay_ms)
    }

    /// Starts a fixed-duration color motion in premultiplied linear sRGB space.
    #[expect(
        clippy::too_many_arguments,
        reason = "matches animate_timing parameters with separate start/end RGBA colors"
    )]
    pub fn animate_color(
        &mut self,
        node: NodeId,
        prop: crate::motion::AnimProp,
        from: [u8; 4],
        to: [u8; 4],
        duration_ms: f64,
        easing: crate::motion::Easing,
        delay_ms: f64,
    ) -> Result<crate::scene::CompositorTrackId, Error> {
        super::layout::animate_color(self, node, prop, from, to, duration_ms, easing, delay_ms)
    }

    pub fn cancel_motion(&mut self, id: crate::scene::CompositorTrackId) {
        super::layout::cancel_motion(self, id)
    }

    pub fn has_motion(&self, id: crate::scene::CompositorTrackId) -> bool {
        super::layout::has_motion(self, id)
    }

    /// Paint transform. Scale is uniform. Rotation is clockwise radians.
    ///
    /// Does not mark Taffy dirty. Hit testing inverts this transform.
    pub fn set_transform(
        &mut self,
        id: NodeId,
        translate_x: f32,
        translate_y: f32,
        rotate_rad: f32,
        scale: f32,
    ) -> Result<(), Error> {
        super::layout::set_transform(self, id, translate_x, translate_y, rotate_rad, scale)
    }

    /// Creates a mutable native scalar `MotionValue` slot.
    pub fn create_motion_value(&mut self, initial: f32) -> crate::motion::ValueId {
        self.motion.graph_engine.create_motion_value(initial)
    }

    /// Creates a pure native `DerivedValue` node in the tree's `MotionGraph`.
    pub fn create_derived_value(
        &mut self,
        op: crate::motion::DerivedOp,
    ) -> Option<crate::motion::ValueId> {
        self.motion.graph_engine.create_derived_value(op)
    }

    /// Releases a `MotionValue` or `DerivedValue`.
    pub fn release_motion_value(&mut self, id: crate::motion::ValueId) {
        self.motion.graph_engine.release_motion_value(id)
    }

    /// Reads the current live scalar value of a view/shader property in normalized public units.
    pub fn read_motion_prop(&self, node: NodeId, prop: crate::motion::AnimProp) -> f32 {
        super::motion_graph::read_motion_prop(self, node, prop)
    }

    /// Reads the current evaluated scalar value of a `MotionValue` or `DerivedValue`.
    pub fn motion_value_get(&self, id: crate::motion::ValueId) -> Option<f32> {
        self.motion.graph_engine.motion_value_get(id)
    }

    /// Writes a scalar value into a `MotionValue`.
    pub fn motion_value_set(&mut self, id: crate::motion::ValueId, value: f32) {
        super::motion_graph::motion_value_set(self, id, value)
    }

    pub fn motion_value_set_offset(&mut self, id: crate::motion::ValueId, offset: f32) {
        super::motion_graph::motion_value_set_offset(self, id, offset)
    }

    pub fn motion_value_flatten_offset(&mut self, id: crate::motion::ValueId) {
        self.motion.graph_engine.motion_value_flatten_offset(id)
    }

    pub fn motion_value_extract_offset(&mut self, id: crate::motion::ValueId) {
        self.motion.graph_engine.motion_value_extract_offset(id)
    }

    /// Binds a `MotionValue` / `DerivedValue` directly to a View or Shader property.
    pub fn bind_motion(
        &mut self,
        value: crate::motion::ValueId,
        node: NodeId,
        prop: crate::motion::AnimProp,
    ) -> Result<super::MotionBindingId, Error> {
        super::motion_graph::bind_motion(self, value, node, prop)
    }

    pub fn unbind_motion(&mut self, id: super::MotionBindingId) {
        self.motion.graph_engine.unbind_motion(id)
    }

    /// Binds a Scroll node's live offset/overscroll/paint channel into a mutable `MotionValue`.
    pub fn bind_scroll_value(
        &mut self,
        scroll_node: NodeId,
        source: crate::scene::ScrollValueSource,
        target: crate::motion::ValueId,
    ) -> Result<super::MotionBindingId, Error> {
        super::motion_graph::bind_scroll_value(self, scroll_node, source, target)
    }

    /// Starts an immutable [`crate::motion::TimelineSpec`] on the tree's motion clock.
    pub fn play_timeline(
        &mut self,
        spec: crate::motion::TimelineSpec,
        start_policy: crate::motion::StartPolicy,
        frame_rate_hz: Option<f32>,
        owned_values: Vec<crate::motion::ValueId>,
        owned_bindings: Vec<super::MotionBindingId>,
    ) -> crate::motion::TimelineId {
        super::motion_graph::play_timeline(
            self,
            spec,
            start_policy,
            frame_rate_hz,
            owned_values,
            owned_bindings,
        )
    }

    /// Stops an active timeline (`finished: false`, `reason: Cancelled`).
    pub fn stop_timeline(&mut self, id: crate::motion::TimelineId) {
        self.motion.graph_engine.stop_timeline(id)
    }

    /// Forces a finite timeline to its end state.
    pub fn finish_timeline(&mut self, id: crate::motion::TimelineId) {
        super::motion_graph::finish_timeline(self, id)
    }

    /// Whether any timeline termination events are waiting to be drained.
    pub fn has_timeline_end_events(&self) -> bool {
        self.motion.graph_engine.has_timeline_end_events()
    }

    /// Drains all completed/cancelled/interrupted/removed/reduced timeline events.
    pub fn take_timeline_end_events(&mut self) -> Vec<super::TimelineEndEvent> {
        self.motion.graph_engine.take_timeline_end_events()
    }

    /// Earliest finite completion deadline (in motion clock ms).
    pub fn next_motion_deadline_ms(&self) -> Option<f64> {
        super::motion_graph::next_motion_deadline_ms(self)
    }

    /// Highest explicitly requested frame rate (Hz) across active timelines.
    pub fn active_timeline_frame_rate_hz(&self) -> Option<f32> {
        self.motion.graph_engine.active_timeline_frame_rate_hz()
    }

    pub fn live_motion_value_count(&self) -> usize {
        self.motion.graph_engine.live_motion_value_count()
    }

    pub fn active_timeline_count(&self) -> usize {
        self.motion.graph_engine.active_timeline_count()
    }
}
