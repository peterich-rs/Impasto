//! Scroll offsets, physics, chaining, pull-to-refresh, fling, and scroll rules.

mod chain;
mod motion_list;
mod physics;
mod program;
mod pull;
mod rules;
mod tick;

pub use motion_list::ScrollSample;
pub(in crate::tree) use motion_list::{ActiveMotion, BindingSource, MotionScrollEngine};
pub(in crate::tree) use physics::scroll_limits;
pub(in crate::tree) use rules::effective_transform;

use super::node::TransformGeom;
use super::{Gesture, NodeId, Tree};
use crate::Error;
use crate::scene::{
    CompositorProp, ScrollCurve, ScrollSource, ScrollTargetProp, ScrollThreshold, ScrollValue,
};

impl Tree {
    pub fn take_scroll_paint_updates(&mut self) -> u32 {
        tick::take_scroll_paint_updates(self)
    }

    pub(super) fn scroll_driver_epoch(&self) -> (u64, u64) {
        tick::scroll_driver_epoch(self)
    }

    pub fn overscroll(&self, id: NodeId) -> Result<(f32, f32), Error> {
        physics::overscroll(self, id)
    }

    /// Unclamped desired offset matching current scroll offset plus unstretched overscroll.
    pub(super) fn unclamped_scroll_offset(&self, id: NodeId) -> (f32, f32) {
        physics::unclamped_scroll_offset(self, id)
    }

    pub(super) fn resolve_wheel_drag(&mut self, id: NodeId, dx: f32, dy: f32) {
        physics::resolve_wheel_drag(self, id, dx, dy)
    }

    pub(super) fn has_overscroll_motion(&self, id: NodeId) -> bool {
        physics::has_overscroll_motion(self, id)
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

    /// Writes a finger's unclamped desired offset. Ancestors on the fling chain
    /// take the remainder. What nobody takes stretches on the end of that chain.
    pub(super) fn apply_drag_desired(
        &mut self,
        id: NodeId,
        desired_x: f32,
        desired_y: f32,
    ) -> Result<ScrollSample, Error> {
        physics::apply_drag_desired(self, id, desired_x, desired_y)
    }

    pub(super) fn chained_scroll_targets(&self, id: NodeId) -> Vec<NodeId> {
        chain::chained_scroll_targets(self, id)
    }

    pub(super) fn has_pre_scroll_ancestor(&self, id: NodeId) -> bool {
        chain::has_pre_scroll_ancestor(self, id)
    }

    pub(super) fn overscroll_target(&self, id: NodeId) -> Option<NodeId> {
        chain::overscroll_target(self, id)
    }

    pub(super) fn cancel_chained_scroll_motion(&mut self, id: NodeId) {
        chain::cancel_chained_scroll_motion(self, id)
    }

    pub(super) fn arm_chained_overscroll_spring(&mut self, id: NodeId, vx: f32, vy: f32) {
        chain::arm_chained_overscroll_spring(self, id, vx, vy)
    }

    pub(super) fn arm_chained_wheel_return(&mut self, id: NodeId, vx: f32, vy: f32) {
        chain::arm_chained_wheel_return(self, id, vx, vy)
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

    pub(super) fn set_list_content_extent(
        &mut self,
        viewport: NodeId,
        content: NodeId,
        w: f32,
        h: f32,
    ) {
        pull::set_list_content_extent(self, viewport, content, w, h)
    }

    pub(super) fn set_list_container_extent(&mut self, id: NodeId, w: f32, h: f32) {
        pull::set_list_container_extent(self, id, w, h)
    }

    pub(super) fn configure_list_pull(
        &mut self,
        viewport: NodeId,
        enabled: bool,
    ) -> Result<(), Error> {
        pull::configure_list_pull(self, viewport, enabled)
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

    /// Edge-mode loss at the top. Called with the unclamped desired and the clamp.
    pub(super) fn note_edge_pull(&mut self, id: NodeId, raw_y: f32, next_y: f32) {
        pull::note_edge_pull(self, id, raw_y, next_y)
    }

    pub(super) fn note_overscroll_pull(&mut self, id: NodeId) {
        pull::note_overscroll_pull(self, id)
    }

    pub(super) fn commit_edge_pull(&mut self, id: NodeId) {
        pull::commit_edge_pull(self, id)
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

    pub(super) fn reveal(
        &mut self,
        id: NodeId,
        scroll: NodeId,
        edge: super::ScrollEdge,
    ) -> Result<(), Error> {
        program::reveal(self, id, scroll, edge)
    }

    pub(super) fn spring_scroll(
        &mut self,
        id: NodeId,
        prop: crate::motion::AnimProp,
        from: f32,
        to: f32,
    ) {
        program::spring_scroll(self, id, prop, from, to)
    }

    pub fn clear_fling(&mut self) {
        program::clear_fling(self)
    }

    /// Advances the clock by `dt_ms` and samples. Tests use this; the session
    /// passes [`Tree::tick_motions`] an absolute timestamp.
    pub fn tick_fling(&mut self, dt_ms: f64) -> bool {
        tick::tick_fling(self, dt_ms)
    }

    /// Drops coast and overscroll springs on `id`. A locked drag owns both.
    pub(super) fn cancel_scroll_motion(&mut self, id: NodeId) {
        program::cancel_scroll_motion(self, id)
    }

    pub(in crate::tree) fn shift_scroll_anchor(&mut self, id: NodeId, dx: f32, dy: f32) -> bool {
        program::shift_scroll_anchor(self, id, dx, dy)
    }

    /// Adds wheel speed into a coast already running on `id`.
    pub(super) fn merge_wheel(&mut self, id: NodeId, dx: f32, dy: f32) {
        tick::merge_wheel(self, id, dx, dy)
    }

    pub(super) fn kick_scroll(&mut self, id: NodeId, prop: crate::motion::AnimProp, delta: f32) {
        tick::kick_scroll(self, id, prop, delta)
    }

    pub(super) fn rebase_scroll(&mut self, id: NodeId, x: f32, y: f32) {
        tick::rebase_scroll(self, id, x, y)
    }

    pub(super) fn apply_scroll(
        &mut self,
        id: NodeId,
        prop: crate::motion::AnimProp,
        value: f32,
    ) -> bool {
        tick::apply_scroll(self, id, prop, value)
    }

    pub(super) fn apply_overscroll(
        &mut self,
        id: NodeId,
        prop: crate::motion::AnimProp,
        value: f32,
    ) -> bool {
        tick::apply_overscroll(self, id, prop, value)
    }

    /// `finger_vx` and `finger_vy` are scene points per millisecond, the same
    /// sign as pointer movement. A positive finger speed decreases offset, so
    /// the overscroll derivative is the negation times the band slope.
    pub(super) fn arm_overscroll_spring(&mut self, id: NodeId, finger_vx: f32, finger_vy: f32) {
        program::arm_overscroll_spring(self, id, finger_vx, finger_vy)
    }

    pub(super) fn arm_wheel_return(&mut self, id: NodeId, vx: f32, vy: f32) {
        program::arm_wheel_return(self, id, vx, vy)
    }

    pub fn take_scroll_notices(&mut self) -> Vec<Gesture> {
        tick::take_scroll_notices(self)
    }

    /// Maximum logical scroll offsets on each axis.
    pub fn scroll_limits(&self, id: NodeId) -> (f32, f32) {
        scroll_limits(&self.store, &self.layout, id)
    }

    pub(super) fn axis_of(&self, id: NodeId) -> crate::motion::ScrollAxis {
        physics::axis_of(&self.store, id)
    }

    pub fn scroll_offset(&self, id: NodeId) -> Result<(f32, f32), Error> {
        physics::scroll_offset(self, id)
    }

    /// Coast, drag, or settle. The pull machine reads this after layout.
    pub fn scroll_phase(&self, id: NodeId) -> Result<crate::motion::ScrollPhase, Error> {
        physics::scroll_phase(self, id)
    }

    pub(super) fn after_scroll_motion(
        &mut self,
        id: NodeId,
        prop: crate::motion::AnimProp,
        velocity: f32,
        snap: bool,
    ) {
        tick::after_scroll_motion(self, id, prop, velocity, snap)
    }

    pub(super) fn bounce_wheel(
        &mut self,
        id: NodeId,
        prop: crate::motion::AnimProp,
        velocity: f32,
    ) {
        program::bounce_wheel(self, id, prop, velocity)
    }

    pub(super) fn sync_scroll_phase(&mut self, id: NodeId) {
        tick::sync_scroll_phase(self, id)
    }

    pub(super) fn note_scroll_phase(
        &mut self,
        id: NodeId,
        phase: crate::motion::ScrollPhase,
        vx: f32,
        vy: f32,
    ) {
        tick::note_scroll_phase(self, id, phase, vx, vy)
    }

    /// Snap a scroll's offsets to whole device pixels after its motion ends.
    /// A no-op at the default pixel scale of one. Overscroll stays; a fling
    /// that just hit the wall still has leftover velocity to bounce.
    pub(super) fn settle_scroll_pixels(&mut self, id: NodeId) {
        tick::settle_scroll_pixels(self, id)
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

    pub(super) fn scroll_channel(&self, node: NodeId, source: ScrollSource) -> Option<(f32, f32)> {
        rules::scroll_channel(self, node, source)
    }

    /// Initializes rules after layout and returns each edge once.
    pub fn update_scroll_thresholds(&mut self) -> Vec<(u32, bool)> {
        rules::update_scroll_thresholds(self)
    }

    pub(super) fn scroll_threshold_range(
        &self,
        node: NodeId,
        prop: CompositorProp,
    ) -> Option<[f32; 2]> {
        rules::scroll_threshold_range(self, node, prop)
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

    pub(super) fn forget_scroll_rules(&mut self, node: NodeId) {
        rules::forget_scroll_rules(self, node)
    }

    pub(super) fn binding_values(
        &self,
        target: NodeId,
    ) -> impl Iterator<Item = (ScrollTargetProp, ScrollValue)> + '_ {
        rules::binding_values(self, target)
    }

    pub(super) fn effective_transform(&self, id: NodeId) -> Option<TransformGeom> {
        effective_transform(&self.store, &self.layout, &self.motion, id)
    }

    /// Reconcile linked offsets before list measurement or input sees the tree.
    pub fn sync_scroll_offsets(&mut self) {
        rules::sync_scroll_offsets(self)
    }
}
