//! Per-surface `CompositorMode` state decoupled from legacy `UiEngine`.
//!
//! Each [`SurfaceCore`](super::SurfaceCore) owns one [`SurfaceCompositorState`] shared
//! with its [`SurfaceRasterSlot`](super::shared_raster) so off-thread compositor tracks
//! can drive `SurfaceVsync` directly on the `"impasto-raster"` thread while upholding
//! `SingleVsyncOwner`, `NoOrphanedCompositorToken`, and `CompositorOwnershipConsistent`.

use std::sync::atomic::{AtomicU8, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};

use embedder::{AttachmentGeneration, FrameRateHint, FrameTime, FrameToken, Vsync};

use crate::scene::{
    CompositorProp, CompositorSnapshot, CompositorTrack, LayerTree, PlatformViewPlacement,
};
use crate::session::FrameRatePolicy;

// Keep callback tokens positive on platforms that transport them as signed 64-bit integers.
const RASTER_TOKEN: u64 = 1 << 62;

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

#[derive(Default)]
pub(super) struct FrameCadence {
    policy: FrameRatePolicy,
    requested: FrameRateHint,
    candidate: FrameRateHint,
    frames: u8,
}

impl FrameCadence {
    pub(super) fn update_for_policy(
        &mut self,
        policy: FrameRatePolicy,
        hint: FrameRateHint,
    ) -> FrameRateHint {
        if policy != self.policy {
            self.policy = policy;
            self.candidate = hint;
            self.frames = 0;
            if hint != self.requested {
                self.requested = hint;
                tracing::event!(
                    name: "frame_cadence",
                    target: "impasto::frame",
                    tracing::Level::DEBUG,
                    trace_event = true,
                    cadence = ?hint
                );
            }
            return self.requested;
        }
        self.update(hint)
    }

    pub(super) fn update(&mut self, hint: FrameRateHint) -> FrameRateHint {
        if hint != self.candidate {
            self.candidate = hint;
            self.frames = 0;
        }
        self.frames = self.frames.saturating_add(1);
        if hint != self.requested
            && (hint.priority() > self.requested.priority() || self.frames >= 3)
        {
            self.requested = hint;
            tracing::event!(
                name: "frame_cadence",
                target: "impasto::frame",
                tracing::Level::DEBUG,
                trace_event = true,
                cadence = ?hint
            );
        }
        self.requested
    }
}

pub(super) fn frame_rate(tracks: &[CompositorTrack], target_ms: f64) -> FrameRateHint {
    if tracks.is_empty() {
        return FrameRateHint::Display;
    }
    tracks
        .iter()
        .map(|track| {
            let velocity = track.speed(target_ms);
            match track.prop {
                CompositorProp::ScrollX | CompositorProp::ScrollY if velocity < 24.0 => {
                    FrameRateHint::Hz30
                }
                CompositorProp::ScrollX | CompositorProp::ScrollY if velocity < 160.0 => {
                    FrameRateHint::Hz60
                }
                CompositorProp::Opacity if velocity <= 0.9 => FrameRateHint::Hz30,
                CompositorProp::Opacity => FrameRateHint::Hz60,
                _ => FrameRateHint::Interactive,
            }
        })
        .max_by_key(|rate| rate.priority())
        .unwrap_or_default()
}

pub(super) fn compositor_rate(
    policy: FrameRatePolicy,
    tracks: &[CompositorTrack],
    target_ms: f64,
) -> FrameRateHint {
    match policy {
        FrameRatePolicy::High => {
            if tracks.is_empty() {
                FrameRateHint::Display
            } else {
                FrameRateHint::Interactive
            }
        }
        FrameRatePolicy::Display => FrameRateHint::Display,
        FrameRatePolicy::Adaptive => frame_rate(tracks, target_ms),
        FrameRatePolicy::Hz60 => FrameRateHint::Hz60,
        FrameRatePolicy::Hz30 => FrameRateHint::Hz30,
        FrameRatePolicy::Hz24 => FrameRateHint::Low,
    }
}

struct ActiveCompositor {
    generation: u64,
    attach_generation: AttachmentGeneration,
    tree: Arc<LayerTree>,
    platform_views: Arc<[PlatformViewPlacement]>,
    latest: Option<Arc<CompositorSnapshot>>,
    last_vsync: Option<FrameTime>,
    cadence: FrameCadence,
}

pub(super) struct CompositorFrameInput {
    pub(super) generation: u64,
    pub(super) attach_generation: AttachmentGeneration,
    pub(super) tree: Arc<LayerTree>,
    pub(super) platform_views: Arc<[PlatformViewPlacement]>,
}

pub(super) struct StoppedCompositor {
    pub(super) attach_generation: AttachmentGeneration,
    pub(super) has_motion_tracks: bool,
    pub(super) latest: Option<Arc<CompositorSnapshot>>,
    pub(super) last_vsync: Option<FrameTime>,
}

/// Callback routing word (`0` on UI, expected Raster token on Raster) plus per-surface active plan.
#[derive(Default)]
pub(super) struct SurfaceCompositorState {
    expected: AtomicU64,
    next: AtomicU64,
    policy: AtomicU8,
    active: Mutex<Option<ActiveCompositor>>,
    callback_gate: Mutex<()>,
}

impl SurfaceCompositorState {
    pub(super) fn is_raster_token(token: FrameToken) -> bool {
        token.0 & RASTER_TOKEN != 0
    }

    pub(super) fn set_policy(&self, policy: FrameRatePolicy) {
        self.policy.store(policy.to_u8(), Ordering::Release);
    }

    pub(super) fn policy(&self) -> FrameRatePolicy {
        FrameRatePolicy::from_u8(self.policy.load(Ordering::Acquire))
    }

    pub(super) fn expects(&self, token: FrameToken) -> bool {
        self.expected.load(Ordering::Acquire) == token.0
    }

    #[cfg(test)]
    pub(super) fn running(&self) -> bool {
        self.expected.load(Ordering::Acquire) != 0
    }

    fn next_token(&self) -> FrameToken {
        FrameToken(RASTER_TOKEN | (self.next.fetch_add(1, Ordering::Relaxed) & (RASTER_TOKEN - 1)))
    }

    /// Atomically retires any pre-armed UI token and activates Raster compositor ownership.
    #[expect(
        clippy::too_many_arguments,
        reason = "explicit per-surface compositor handoff parameters"
    )]
    pub(super) fn activate(
        &self,
        vsync: &dyn Vsync,
        cancel_ui_token: Option<FrameToken>,
        attach_generation: AttachmentGeneration,
        tree: Arc<LayerTree>,
        platform_views: Arc<[PlatformViewPlacement]>,
        policy: FrameRatePolicy,
        last_vsync_ms: f64,
    ) -> FrameToken {
        let _gate = lock(&self.callback_gate);
        if let Some(ui_token) = cancel_ui_token {
            vsync.cancel_if_token(ui_token);
        }
        self.set_policy(policy);
        let initial_rate = compositor_rate(policy, &tree.tracks, last_vsync_ms);
        let token = self.next_token();
        *lock(&self.active) = Some(ActiveCompositor {
            generation: token.0,
            attach_generation,
            tree,
            platform_views,
            latest: None,
            last_vsync: None,
            cadence: FrameCadence {
                policy,
                requested: initial_rate,
                candidate: initial_rate,
                frames: 0,
            },
        });
        self.expected.store(token.0, Ordering::Release);
        vsync.request_frame_with_rate(token, initial_rate);
        token
    }

    /// Cancels any expected Raster token on `vsync` first and extracts the active run.
    pub(super) fn cancel_and_take(
        &self,
        vsync: &dyn Vsync,
        expected_generation: u64,
    ) -> Option<StoppedCompositor> {
        {
            let _gate = lock(&self.callback_gate);
            let token = self.expected.swap(0, Ordering::AcqRel);
            if token != 0 {
                vsync.cancel_if_token(FrameToken(token));
            }
        }
        let active = lock(&self.active)
            .take()
            .filter(|run| run.generation == expected_generation)?;
        let has_motion_tracks = !active.tree.tracks.is_empty()
            || !active.tree.programs.is_empty()
            || !active.tree.scroll_programs.is_empty();
        Some(StoppedCompositor {
            attach_generation: active.attach_generation,
            has_motion_tracks,
            latest: active.latest,
            last_vsync: active.last_vsync,
        })
    }

    pub(super) fn begin_frame(&self, token: FrameToken) -> Option<CompositorFrameInput> {
        if !self.expects(token) {
            return None;
        }
        lock(&self.active).as_ref().map(|run| CompositorFrameInput {
            generation: run.generation,
            attach_generation: run.attach_generation,
            tree: Arc::clone(&run.tree),
            platform_views: Arc::clone(&run.platform_views),
        })
    }

    pub(super) fn record_shown(
        &self,
        generation: u64,
        time: FrameTime,
        export: impl FnOnce(&mut CompositorSnapshot),
    ) -> FrameRateHint {
        let mut active = lock(&self.active);
        let Some(run) = active.as_mut().filter(|run| run.generation == generation) else {
            return FrameRateHint::Display;
        };
        run.last_vsync = Some(time);
        let policy = self.policy();
        let rate = run.cadence.update_for_policy(
            policy,
            compositor_rate(policy, &run.tree.tracks, time.target_ms),
        );
        if !run.tree.tracks.is_empty()
            || !run.tree.programs.is_empty()
            || !run.tree.scroll_programs.is_empty()
        {
            let latest = run.latest.get_or_insert_with(|| {
                Arc::new(CompositorSnapshot {
                    target_ms: time.target_ms,
                    samples: Vec::new(),
                    program_samples: Vec::new(),
                    scroll_program_samples: Vec::new(),
                })
            });
            export(Arc::make_mut(latest));
        }
        rate
    }

    pub(super) fn continue_or_cancel(
        &self,
        vsync: &dyn Vsync,
        token: FrameToken,
        rate: FrameRateHint,
    ) -> bool {
        let _gate = lock(&self.callback_gate);
        let next = self.next_token();
        if self
            .expected
            .compare_exchange(token.0, next.0, Ordering::AcqRel, Ordering::Acquire)
            .is_ok()
        {
            vsync.request_frame_with_rate(next, rate);
            true
        } else {
            false
        }
    }

    pub(super) fn cancel_callback(&self, token: FrameToken) -> bool {
        self.expected
            .compare_exchange(token.0, 0, Ordering::AcqRel, Ordering::Acquire)
            .is_ok()
    }

    pub(super) fn handoff_snapshot(
        &self,
        token: FrameToken,
        generation: u64,
    ) -> Option<(AttachmentGeneration, Option<Arc<CompositorSnapshot>>)> {
        if !self.cancel_callback(token) {
            return None;
        }
        let active = lock(&self.active);
        let run = active.as_ref().filter(|run| run.generation == generation)?;
        Some((run.attach_generation, run.latest.clone()))
    }
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use embedder::{AttachmentGeneration, FrameRateHint, FrameToken, Vsync};

    use crate::motion::{AnimProp, Easing, Tween};
    use crate::scene::LayerTree;
    use crate::session::FrameRatePolicy;
    use crate::text::MonoShaper;
    use crate::tree::Tree;

    use super::{FrameCadence, SurfaceCompositorState, compositor_rate};

    #[derive(Default)]
    struct MockVsync {
        events: Mutex<Vec<(&'static str, FrameToken)>>,
    }

    impl Vsync for MockVsync {
        fn bind(&self, _: Arc<dyn Fn(FrameToken, embedder::FrameTime) + Send + Sync>) {}

        fn request_frame(&self, token: FrameToken) {
            self.request_frame_with_rate(token, FrameRateHint::Display);
        }

        fn request_frame_with_rate(&self, token: FrameToken, _: FrameRateHint) {
            self.events.lock().unwrap().push(("request", token));
        }

        fn cancel_if_token(&self, token: FrameToken) {
            self.events.lock().unwrap().push(("cancel", token));
        }
    }

    #[test]
    fn stale_and_cancelled_callbacks_cannot_rearm_raster() {
        let vsync = MockVsync::default();
        let state = SurfaceCompositorState::default();
        let ui_tok = FrameToken(7);
        let first = state.activate(
            &vsync,
            Some(ui_tok),
            AttachmentGeneration(1),
            Arc::new(LayerTree::empty()),
            Arc::default(),
            FrameRatePolicy::High,
            0.0,
        );
        assert!(SurfaceCompositorState::is_raster_token(first));
        assert!(state.running());
        assert!(state.expects(first));
        {
            let events = vsync.events.lock().unwrap();
            assert_eq!(events[0], ("cancel", ui_tok));
            assert_eq!(events[1], ("request", first));
        }

        assert!(state.continue_or_cancel(&vsync, first, FrameRateHint::Interactive));
        let second = vsync.events.lock().unwrap().last().unwrap().1;
        assert_ne!(first, second);
        assert!(!state.expects(first));
        assert!(state.expects(second));

        assert!(state.cancel_callback(second));
        assert!(!state.running());
        assert!(!state.expects(second));
        assert!(!state.continue_or_cancel(&vsync, second, FrameRateHint::Interactive));

        let resumed = state.activate(
            &vsync,
            None,
            AttachmentGeneration(2),
            Arc::new(LayerTree::empty()),
            Arc::default(),
            FrameRatePolicy::High,
            0.0,
        );
        assert_ne!(resumed, second);
        assert!(!state.cancel_callback(second));
        assert!(state.expects(resumed));
    }

    #[test]
    fn compositor_rate_respects_policy_and_updates_cadence_immediately() {
        let mut tree = Tree::new(MonoShaper::default());
        let root = tree.column(0.0).unwrap();
        let node = tree.opacity(200).unwrap();
        let child = tree.decorated([200, 0, 0, 255], 0.0).unwrap();
        tree.set_size(child, 40.0, 40.0).unwrap();
        tree.add_child(node, child).unwrap();
        tree.add_child(root, node).unwrap();
        tree.layout().unwrap();
        tree.animate(
            node,
            AnimProp::Opacity,
            Box::new(Tween {
                from: 0.2,
                to: 0.7,
                duration_ms: 1000.0,
                easing: Easing::Linear,
            }),
        );
        tree.record_layers().unwrap();
        let scene = tree.layer_tree();
        assert_eq!(scene.tracks.len(), 1);

        assert_eq!(
            compositor_rate(FrameRatePolicy::High, &scene.tracks, 100.0),
            FrameRateHint::Interactive
        );
        assert_eq!(
            compositor_rate(FrameRatePolicy::High, &[], 100.0),
            FrameRateHint::Display
        );
        assert_eq!(
            compositor_rate(FrameRatePolicy::Display, &scene.tracks, 100.0),
            FrameRateHint::Display
        );
        assert_eq!(
            compositor_rate(FrameRatePolicy::Adaptive, &scene.tracks, 100.0),
            FrameRateHint::Hz30
        );
        assert_eq!(
            compositor_rate(FrameRatePolicy::Hz60, &scene.tracks, 100.0),
            FrameRateHint::Hz60
        );
        assert_eq!(
            compositor_rate(FrameRatePolicy::Hz30, &scene.tracks, 100.0),
            FrameRateHint::Hz30
        );
        assert_eq!(
            compositor_rate(FrameRatePolicy::Hz24, &scene.tracks, 100.0),
            FrameRateHint::Low
        );

        let state = SurfaceCompositorState::default();
        assert_eq!(state.policy(), FrameRatePolicy::High);
        state.set_policy(FrameRatePolicy::Display);
        assert_eq!(state.policy(), FrameRatePolicy::Display);
        state.set_policy(FrameRatePolicy::Hz30);
        assert_eq!(state.policy(), FrameRatePolicy::Hz30);

        let mut cadence = FrameCadence::default();
        assert_eq!(
            cadence.update_for_policy(FrameRatePolicy::High, FrameRateHint::Interactive),
            FrameRateHint::Interactive
        );
        assert_eq!(
            cadence.update_for_policy(FrameRatePolicy::High, FrameRateHint::Display),
            FrameRateHint::Interactive
        );
        assert_eq!(
            cadence.update_for_policy(FrameRatePolicy::Hz30, FrameRateHint::Hz30),
            FrameRateHint::Hz30
        );
    }
}
