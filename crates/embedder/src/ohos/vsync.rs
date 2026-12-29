//! HarmonyOS NEXT frame clock supporting `OH_DisplaySoloist`, window-associated `OH_NativeVSync`,
//! XComponent HGM frame-rate voting, DVSync, and touch-primed VSync.
//!
//! Ownership and ordering follow Impasto's `VsyncOwnership` protocol:
//! - Monotonic `order` rejects stale async requests and propagates cancellations (`None`) cleanly.
//! - Touch priming (`TOUCH_VSYNC = FrameToken(0)`) consumes pending tokens and advances `order`
//!   atomically so older queued updates cannot clobber newer requests.
//! - Strong ownership flows strictly one way (`OhosFrameClock -> OhosVsyncDriver`; driver holds
//!   `Weak<OhosFrameClock>`), eliminating reference cycles on host detach.
//! - Expected frame-rate range votes are cached per target instance (`Soloist`, `NativeVsync`,
//!   `XComponent`) and only stored when the NDK call returns success (`0`).

use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};

use crate::{FrameRateHint, FrameTime, FrameToken, Vsync};

use super::ndk::ExpectedRateRange;

/// Reserved token used when touch priming fires VSync ahead of a queued `FrameToken` update.
pub const TOUCH_VSYNC: FrameToken = FrameToken(0);

/// Clock backend selection for P1.5 controlled A/B benchmarking on HarmonyOS devices.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum OhosClockMode {
    /// `OH_DisplaySoloist_Create(true)` (exclusive high-priority VSync thread + exact targetTimestamp).
    #[default]
    SoloistExclusive,
    /// `OH_DisplaySoloist_Create(false)` (shared/main-loop Soloist callback).
    SoloistShared,
    /// `OH_NativeVSync_Create_ForAssociatedWindow(window_id)` (API 14+, falls back to `Create`).
    AssociatedWindowVsync,
    /// Baseline `OH_NativeVSync_Create("impasto-vsync")`.
    NativeVsync,
}

impl OhosClockMode {
    pub fn parse(raw: Option<&str>) -> Self {
        match raw.map(str::trim) {
            Some("native") => Self::NativeVsync,
            Some("window") => Self::AssociatedWindowVsync,
            Some("soloist-shared" | "soloist-main") => Self::SoloistShared,
            Some("soloist" | "soloist-exclusive") | None | Some("") => Self::SoloistExclusive,
            Some(_) => Self::SoloistExclusive,
        }
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::SoloistExclusive => "soloist-exclusive",
            Self::SoloistShared => "soloist-shared",
            Self::AssociatedWindowVsync => "window-vsync",
            Self::NativeVsync => "native-vsync",
        }
    }
}

/// Explicit configuration knobs for OHOS VSync/HGM behavior (all overridable via Want/env for A/B).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct OhosVsyncConfig {
    pub mode: OhosClockMode,
    pub vote_xcomponent_rate: bool,
    pub dvsync: bool,
    pub prime_touch: bool,
}

impl Default for OhosVsyncConfig {
    fn default() -> Self {
        Self {
            mode: OhosClockMode::SoloistExclusive,
            vote_xcomponent_rate: true,
            dvsync: false,
            prime_touch: true,
        }
    }
}

type Schedule = dyn Fn(u64, Option<(FrameToken, ExpectedRateRange)>) + Send + Sync;
type VsyncCallback = Arc<dyn Fn(FrameToken, FrameTime) + Send + Sync>;

#[derive(Default)]
struct ClockState {
    post: Option<VsyncCallback>,
    pending: Option<FrameToken>,
    order: u64,
}

/// Five-state display cadence tracker separating physical peak capability from instantaneous LTPO rate.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DisplayCadenceState {
    pub supported_rates_hz: Vec<u32>,
    pub peak_supported_hz: u32,
    pub current_refresh_hz: u32,
}

impl DisplayCadenceState {
    pub fn new(supported_rates_hz: &[u32], current_refresh_hz: u32) -> Self {
        let current = current_refresh_hz.clamp(30, 240);
        // Never cap `peak_supported_hz` to an LTPO-idled `current_refresh_hz` (e.g. 60Hz) when
        // `supported_rates_hz` is unavailable (API 12..=19); default to >= 120Hz so HGM clamps
        // cleanly to the panel's true physical maximum.
        let peak = supported_rates_hz
            .iter()
            .copied()
            .filter(|&r| (30..=240).contains(&r))
            .max()
            .unwrap_or_else(|| current.max(120));
        Self {
            supported_rates_hz: supported_rates_hz.to_vec(),
            peak_supported_hz: peak,
            current_refresh_hz: current,
        }
    }
}

/// Token-checked vsync clock shared between HarmonyOS native drivers and cross-platform unit tests.
pub struct OhosFrameClock {
    state: Mutex<ClockState>,
    schedule: Arc<Schedule>,
    peak_supported_hz: AtomicU32,
    current_refresh_hz: AtomicU32,
}

impl OhosFrameClock {
    #[cfg(test)]
    pub fn new(schedule: Arc<Schedule>) -> Arc<Self> {
        Self::with_rates(schedule, &[], 60)
    }

    pub fn with_rates(
        schedule: Arc<Schedule>,
        supported_rates_hz: &[u32],
        current_refresh_hz: u32,
    ) -> Arc<Self> {
        let cadence = DisplayCadenceState::new(supported_rates_hz, current_refresh_hz);
        Arc::new(Self {
            state: Mutex::new(ClockState::default()),
            schedule,
            peak_supported_hz: AtomicU32::new(cadence.peak_supported_hz),
            current_refresh_hz: AtomicU32::new(cadence.current_refresh_hz),
        })
    }

    /// Updates supported physical refresh rates (from low-frequency ArkTS API 20+ query) without
    /// letting an LTPO-idled `current_refresh_hz` self-limit future HGM votes.
    pub fn update_supported_rates(&self, supported_rates_hz: &[u32]) {
        if let Some(max_hz) = supported_rates_hz
            .iter()
            .copied()
            .filter(|&r| (30..=240).contains(&r))
            .max()
        {
            self.peak_supported_hz.store(max_hz, Ordering::Release);
        }
    }

    /// Updates instantaneous active display refresh rate (e.g. from `OH_NativeDisplayManager`).
    /// Raises `peak_supported_hz` if a higher physical mode is observed (e.g. unfolding a display),
    /// but never lowers `peak_supported_hz` when LTPO idles down to 60Hz.
    pub fn update_current_refresh_rate(&self, current_hz: u32) {
        if (30..=240).contains(&current_hz) {
            self.current_refresh_hz.store(current_hz, Ordering::Release);
            self.peak_supported_hz
                .fetch_max(current_hz, Ordering::AcqRel);
        }
    }

    #[cfg(test)]
    pub fn peak_supported_hz(&self) -> u32 {
        self.peak_supported_hz.load(Ordering::Acquire)
    }

    #[cfg(test)]
    pub fn current_refresh_hz(&self) -> u32 {
        self.current_refresh_hz.load(Ordering::Acquire)
    }

    /// Deliver one vsync callback with `token` and monotonic timestamps in nanoseconds.
    ///
    /// Consumes `state.pending` when `token == TOUCH_VSYNC || pending == token`.
    /// When `TOUCH_VSYNC` consumes a pending token, advances `state.order` and returns the
    /// resulting order so the driver invalidates any stale queued update.
    /// Returns `0` when no pending token was consumed.
    pub fn on_vsync(
        &self,
        token: FrameToken,
        timestamp_ns: i64,
        target_timestamp_ns: i64,
        period_ns: i64,
    ) -> u64 {
        let (consumed_token, post, consumed_order) = {
            let mut state = self.state.lock().unwrap_or_else(|error| error.into_inner());
            let Some(pending) = state.pending else {
                return 0;
            };
            if token != TOUCH_VSYNC && pending != token {
                return 0;
            }
            state.pending = None;
            if token == TOUCH_VSYNC {
                state.order = state.order.wrapping_add(1);
            }
            (pending, state.post.clone(), state.order)
        };
        let Some(post) = post else {
            return consumed_order;
        };
        let vsync_ms = timestamp_ns as f64 / 1_000_000.0;
        let target_ms_raw = target_timestamp_ns as f64 / 1_000_000.0;
        let fallback_hz = f64::from(self.current_refresh_hz.load(Ordering::Acquire).max(60));
        let interval_ms = if period_ns > 0 {
            period_ns as f64 / 1_000_000.0
        } else if target_ms_raw > vsync_ms && (target_ms_raw - vsync_ms) < 200.0 {
            target_ms_raw - vsync_ms
        } else {
            1000.0 / fallback_hz
        };
        let target_ms = if target_ms_raw > vsync_ms && (target_ms_raw - vsync_ms) < 200.0 {
            target_ms_raw
        } else {
            vsync_ms + interval_ms
        };
        post(
            consumed_token,
            FrameTime {
                vsync_ms,
                target_ms,
                interval_ms,
                mono_ms: 0.0,
            },
        );
        consumed_order
    }

    fn publish(&self, request: Option<(FrameToken, FrameRateHint)>, cancel: Option<FrameToken>) {
        let peak_hz = self.peak_supported_hz.load(Ordering::Acquire);
        let mapped =
            request.map(|(token, hint)| (token, ExpectedRateRange::from_hint(hint, peak_hz)));
        let order = {
            let mut state = self.state.lock().unwrap_or_else(|error| error.into_inner());
            if cancel.is_some() && cancel != state.pending {
                return;
            }
            state.pending = mapped.map(|(token, _)| token);
            state.order = state.order.wrapping_add(1);
            state.order
        };
        (self.schedule)(order, mapped);
    }
}

impl Vsync for OhosFrameClock {
    fn bind(&self, post_frame: VsyncCallback) {
        self.state
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .post = Some(post_frame);
    }

    fn request_frame(&self, token: FrameToken) {
        self.request_frame_with_rate(token, FrameRateHint::Display);
    }

    fn request_frame_with_rate(&self, token: FrameToken, hint: FrameRateHint) {
        self.publish(Some((token, hint)), None);
    }

    fn cancel_if_token(&self, token: FrameToken) {
        self.publish(None, Some(token));
    }
}

/// Unsigned monotonic order comparison matching `FrameScheduler.kt`: true iff `next > current`.
#[inline]
pub fn order_is_newer(next: u64, current: u64) -> bool {
    next != current && (next.wrapping_sub(current) as i64) > 0
}

/// Per-voter instance cache ensuring rate votes only fire on change AND only cache on success.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RateVoteCache {
    instance_id: u64,
    last_succeeded: Option<ExpectedRateRange>,
}

impl RateVoteCache {
    pub const fn new(instance_id: u64) -> Self {
        Self {
            instance_id,
            last_succeeded: None,
        }
    }

    pub fn should_vote(&self, instance_id: u64, desired: ExpectedRateRange) -> bool {
        self.instance_id != instance_id || self.last_succeeded != Some(desired)
    }

    pub fn record_result(&mut self, instance_id: u64, desired: ExpectedRateRange, ok: bool) {
        if self.instance_id != instance_id {
            self.instance_id = instance_id;
            self.last_succeeded = None;
        }
        if ok {
            self.last_succeeded = Some(desired);
        }
    }
}

#[cfg(any(target_env = "ohos", test))]
mod driver_core {
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{Arc, Mutex};
    use std::thread::ThreadId;

    use crate::{FrameToken, TaskRunner};

    use super::super::ndk::ExpectedRateRange;
    use super::{TOUCH_VSYNC, order_is_newer};

    /// Keep continuous `OH_DisplaySoloist` alive for a short idle grace period (matching iOS and
    /// macOS `CADisplayLink` cooldown) so active scrolling, flinging, and `CompositorMode`
    /// handoffs never hammer `OH_DisplaySoloist_Start` / `Stop` on every frame.
    pub(super) const SOLOIST_IDLE_TICKS: u8 = 4;

    /// Pure-Rust scheduling state shared between `OhosVsyncDriver` and host unit tests.
    pub(super) struct TickerScheduleState {
        pub(super) latest_order: u64,
        pub(super) pending: Option<FrameToken>,
        pub(super) primed_by_touch: bool,
        pub(super) idle_ticks: u8,
        pub(super) desired_rate: Option<ExpectedRateRange>,
        pub(super) native_request_needed: bool,
        pub(super) native_armed: bool,
        pub(super) is_soloist: bool,
    }

    impl TickerScheduleState {
        pub(super) fn new(is_soloist: bool) -> Self {
            Self {
                latest_order: 0,
                pending: None,
                primed_by_touch: false,
                idle_ticks: 0,
                desired_rate: None,
                native_request_needed: false,
                native_armed: false,
                is_soloist,
            }
        }

        pub(super) fn on_ticker_rebound(&mut self, is_soloist: bool) {
            self.is_soloist = is_soloist;
            self.native_armed = false;
            if self.pending.is_some() || self.primed_by_touch {
                self.idle_ticks = SOLOIST_IDLE_TICKS;
                if !is_soloist {
                    self.native_request_needed = true;
                }
            }
        }

        pub(super) fn apply_update(
            &mut self,
            order: u64,
            request: Option<(FrameToken, ExpectedRateRange)>,
        ) -> bool {
            if !order_is_newer(order, self.latest_order) {
                return false;
            }
            self.latest_order = order;

            let Some((token, range)) = request else {
                // Cancellation: clear pending & touch prime. Keep `OH_DisplaySoloist` warm
                // through its short idle cooldown (`SOLOIST_IDLE_TICKS`) so immediate
                // `CompositorMode::stop -> arm()` handoffs avoid Stop/Start NDK churn.
                self.pending = None;
                self.primed_by_touch = false;
                self.native_request_needed = false;
                return false;
            };

            self.pending = Some(token);
            self.primed_by_touch = false;
            self.idle_ticks = SOLOIST_IDLE_TICKS;
            self.desired_rate = Some(range);
            if !self.is_soloist {
                self.native_request_needed = true;
            }
            true
        }

        pub(super) fn prime_touch(&mut self, allow_touch_prime: bool) -> bool {
            if self.pending.is_some() {
                if self.native_armed {
                    return false;
                }
                // Retry failed native arming for the existing pending token without replacing it
                // or switching into `primed_by_touch`.
                self.idle_ticks = SOLOIST_IDLE_TICKS;
                if !self.is_soloist {
                    self.native_request_needed = true;
                }
                return true;
            }
            if !allow_touch_prime {
                return false;
            }
            if self.primed_by_touch {
                self.idle_ticks = SOLOIST_IDLE_TICKS;
                if self.native_armed {
                    return false;
                }
                if !self.is_soloist {
                    self.native_request_needed = true;
                }
                return true;
            }
            self.primed_by_touch = true;
            self.idle_ticks = SOLOIST_IDLE_TICKS;
            if !self.is_soloist {
                self.native_request_needed = true;
            }
            true
        }

        pub(super) fn should_run(&self) -> bool {
            self.pending.is_some() || self.primed_by_touch || self.idle_ticks > 0
        }

        pub(super) fn note_soloist_running(&mut self, running: bool) {
            self.native_armed = running;
        }

        pub(super) fn claim_native_request(&mut self) -> bool {
            if self.native_request_needed {
                self.native_request_needed = false;
                self.native_armed = true;
                true
            } else {
                false
            }
        }

        pub(super) fn note_native_request_failed(&mut self) {
            self.native_armed = false;
            if self.pending.is_some() || self.primed_by_touch {
                self.native_request_needed = true;
            }
        }

        pub(super) fn consume_callback_token(&mut self) -> Option<FrameToken> {
            if !self.is_soloist {
                self.native_armed = false;
            }
            let token = if self.primed_by_touch {
                Some(TOUCH_VSYNC)
            } else {
                self.pending
            };
            self.primed_by_touch = false;
            self.pending = None;
            token
        }

        pub(super) fn note_callback_outcome(&mut self, delivered: bool, has_clock: bool) -> bool {
            if delivered {
                self.idle_ticks = SOLOIST_IDLE_TICKS;
                false
            } else if has_clock {
                self.idle_ticks = self.idle_ticks.saturating_sub(1);
                self.is_soloist && self.idle_ticks == 0
            } else {
                self.idle_ticks = 0;
                self.is_soloist
            }
        }

        pub(super) fn note_consumed_order(&mut self, consumed_order: u64) {
            if consumed_order > 0 && order_is_newer(consumed_order, self.latest_order) {
                self.latest_order = consumed_order;
            }
        }
    }

    struct PostedDestroy<T: Send + 'static> {
        item: Option<T>,
        callback_thread: ThreadId,
        queue: Arc<DeferredDestroyQueue<T>>,
        destroy: fn(&mut T),
    }

    impl<T: Send + 'static> Drop for PostedDestroy<T> {
        fn drop(&mut self) {
            let Some(mut item) = self.item.take() else {
                return;
            };
            if std::thread::current().id() == self.callback_thread {
                self.queue.enqueue(item);
            } else {
                (self.destroy)(&mut item);
                self.queue.drain_off_callback(self.destroy);
            }
        }
    }

    /// Off-callback deferred destruction queue that never leaks handles if scheduling fails.
    pub(super) struct DeferredDestroyQueue<T: Send + 'static> {
        pending: Mutex<Vec<T>>,
        worker_active: AtomicBool,
    }

    impl<T: Send + 'static> DeferredDestroyQueue<T> {
        pub(super) fn new() -> Arc<Self> {
            Arc::new(Self {
                pending: Mutex::new(Vec::new()),
                worker_active: AtomicBool::new(false),
            })
        }

        fn enqueue(&self, item: T) {
            self.pending
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .push(item);
        }

        #[cfg(test)]
        pub(super) fn pending_len(&self) -> usize {
            self.pending.lock().unwrap_or_else(|e| e.into_inner()).len()
        }

        pub(super) fn drain_off_callback(&self, destroy: fn(&mut T)) {
            let batch = {
                let mut pending = self.pending.lock().unwrap_or_else(|e| e.into_inner());
                if pending.is_empty() {
                    return;
                }
                std::mem::take(&mut *pending)
            };
            for mut item in batch {
                destroy(&mut item);
            }
        }

        fn worker_loop(self: &Arc<Self>, destroy: fn(&mut T)) {
            loop {
                let batch = {
                    let mut pending = self.pending.lock().unwrap_or_else(|e| e.into_inner());
                    std::mem::take(&mut *pending)
                };
                if batch.is_empty() {
                    self.worker_active.store(false, Ordering::Release);
                    let has_more = !self
                        .pending
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .is_empty();
                    if has_more
                        && self
                            .worker_active
                            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
                            .is_ok()
                    {
                        continue;
                    }
                    break;
                }
                for mut item in batch {
                    destroy(&mut item);
                }
            }
        }

        fn try_spawn_cleanup<F>(self: &Arc<Self>, destroy: fn(&mut T), spawn_worker: F)
        where
            F: FnOnce(Box<dyn FnOnce() + Send>) -> std::io::Result<()>,
        {
            if self
                .worker_active
                .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
                .is_err()
            {
                return;
            }
            let queue = Arc::clone(self);
            if let Err(err) = spawn_worker(Box::new(move || queue.worker_loop(destroy))) {
                self.worker_active.store(false, Ordering::Release);
                let pending = self.pending.lock().unwrap_or_else(|e| e.into_inner()).len();
                tracing::warn!(
                    target: "impasto::shell",
                    %err,
                    pending,
                    "failed to spawn ohos-vsync-drop thread; retaining ticker handle for deferred cleanup"
                );
            }
        }

        #[cfg(target_env = "ohos")]
        pub(super) fn retire(
            self: &Arc<Self>,
            item: T,
            on_callback_thread: bool,
            platform_runner: &Arc<dyn TaskRunner>,
            destroy: fn(&mut T),
        ) {
            self.retire_with_spawner(item, on_callback_thread, platform_runner, destroy, |task| {
                std::thread::Builder::new()
                    .name("ohos-vsync-drop".to_owned())
                    .spawn(task)
                    .map(|_| ())
            });
        }

        pub(super) fn retire_with_spawner<F>(
            self: &Arc<Self>,
            mut item: T,
            on_callback_thread: bool,
            platform_runner: &Arc<dyn TaskRunner>,
            destroy: fn(&mut T),
            spawn_worker: F,
        ) where
            F: FnOnce(Box<dyn FnOnce() + Send>) -> std::io::Result<()>,
        {
            if !on_callback_thread {
                destroy(&mut item);
                self.drain_off_callback(destroy);
                return;
            }
            let queue = Arc::clone(self);
            let mut guard = PostedDestroy {
                item: Some(item),
                callback_thread: std::thread::current().id(),
                queue: Arc::clone(self),
                destroy,
            };
            let posted = platform_runner.post(Box::new(move || {
                if let Some(mut item) = guard.item.take() {
                    destroy(&mut item);
                }
                queue.drain_off_callback(destroy);
            }));
            if !posted {
                self.try_spawn_cleanup(destroy, spawn_worker);
            }
        }
    }
}

#[cfg(target_env = "ohos")]
mod native {
    use std::collections::HashMap;
    use std::ffi::{c_longlong, c_void};
    use std::ptr::NonNull;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use std::sync::{Arc, LazyLock, Mutex, Weak};
    use std::thread::ThreadId;

    use crate::{FrameToken, TaskRunner};

    use super::super::ndk::{ExpectedRateRange, OH_DisplaySoloist, OhosNdkVTable};
    use super::super::sys;
    use super::driver_core::{DeferredDestroyQueue, TickerScheduleState};
    use super::{OhosClockMode, OhosFrameClock, OhosVsyncConfig, RateVoteCache};

    struct CallbackThreadGuard<'a> {
        state: &'a Mutex<DriverState>,
        prev: Option<ThreadId>,
    }

    impl<'a> CallbackThreadGuard<'a> {
        fn enter(state: &'a Mutex<DriverState>) -> Self {
            let current = std::thread::current().id();
            let mut guard = state.lock().unwrap_or_else(|e| e.into_inner());
            let prev = guard.callback_thread.replace(current);
            guard.last_callback_thread = Some(current);
            drop(guard);
            Self { state, prev }
        }
    }

    impl Drop for CallbackThreadGuard<'_> {
        fn drop(&mut self) {
            let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
            guard.callback_thread = self.prev;
        }
    }

    enum TickerHandle {
        Soloist {
            raw: NonNull<OH_DisplaySoloist>,
            running: bool,
            vote_cache: RateVoteCache,
        },
        NativeVsync {
            raw: NonNull<sys::OH_NativeVSync>,
            window_id: Option<u64>,
            vote_cache: RateVoteCache,
        },
    }

    /// Moves a uniquely owned `TickerHandle` off the VSync callback thread during deferred drop.
    struct OwnedTicker(TickerHandle);

    // SAFETY: `OwnedTicker` is only constructed when uniquely extracted from `TickerControl`
    // during `OhosVsyncDriver::drop` (strong count 0) so no other thread can access the handle.
    unsafe impl Send for OwnedTicker {}

    struct XComponentVoter {
        binding_id: u64,
        component: NonNull<sys::OH_NativeXComponent>,
        vote_cache: RateVoteCache,
    }

    /// Pure-Rust scheduling state guarded by `OhosVsyncDriver::state` (leaf lock).
    ///
    /// Lock ordering invariant (strict DAG, deadlock-free):
    /// `ticker_ctl` (`M_ctl`) -> OpenHarmony `RSDisplaySoloist::mtx_` -> `state` (`M_state`).
    ///
    /// NEVER hold `state` across any `OH_DisplaySoloist_*`, `OH_NativeVSync_*`,
    /// `OH_NativeXComponent_*`, or `OhosFrameClock::on_vsync` call, and NEVER acquire
    /// `ticker_ctl` from inside `on_callback` (`IN_VSYNC_CALLBACK == true`).
    struct DriverState {
        clock: Weak<OhosFrameClock>,
        sched: TickerScheduleState,
        cached_native_period_ns: i64,
        callback_thread: Option<ThreadId>,
        last_callback_thread: Option<ThreadId>,
        last_callback_ts_ns: i64,
        callback_count: u64,
    }

    /// NDK ticker and XComponent HGM handles serialized by `ticker_ctl`.
    /// Only acquired off the VSync callback thread (`!IN_VSYNC_CALLBACK`).
    struct TickerControl {
        ticker: Option<TickerHandle>,
        xcomponent: Option<XComponentVoter>,
    }

    pub(crate) struct OhosVsyncDriver {
        id: usize,
        config: OhosVsyncConfig,
        platform_runner: Arc<dyn TaskRunner>,
        reconcile_queued: AtomicBool,
        state: Mutex<DriverState>,
        ticker_ctl: Mutex<TickerControl>,
    }

    // SAFETY: All accesses to `OH_DisplaySoloist*`, `OH_NativeVSync*`, and `OH_NativeXComponent*`
    // inside `TickerControl` are serialized by `ticker_ctl: Mutex<TickerControl>`, and lifetimes
    // are bounded by `Drop` / `bind_xcomponent(None)`.
    unsafe impl Send for OhosVsyncDriver {}
    // SAFETY: See `Send` impl above.
    unsafe impl Sync for OhosVsyncDriver {}

    static NEXT_DRIVER_ID: AtomicUsize = AtomicUsize::new(1);
    static DRIVERS: LazyLock<Mutex<HashMap<usize, Weak<OhosVsyncDriver>>>> =
        LazyLock::new(|| Mutex::new(HashMap::new()));
    static DEFERRED_DROPS: LazyLock<Arc<DeferredDestroyQueue<OwnedTicker>>> =
        LazyLock::new(DeferredDestroyQueue::new);

    fn destroy_owned_ticker(owned: &mut OwnedTicker) {
        destroy_ticker(&mut owned.0);
    }

    fn create_native_vsync_handle(
        window_id: Option<u64>,
        dvsync: bool,
    ) -> Result<NonNull<sys::OH_NativeVSync>, String> {
        let name = b"impasto-vsync";
        let len = std::ffi::c_uint::try_from(name.len()).unwrap_or(0);
        let vtable = OhosNdkVTable::get();
        let raw = if let (Some(wid), Some(create_win)) =
            (window_id, vtable.vsync_ext.create_for_window)
        {
            // SAFETY: `name` is valid UTF-8 of length `len`.
            let h = unsafe { create_win(wid, name.as_ptr().cast(), len) };
            if !h.is_null() {
                h
            } else {
                // SAFETY: fallback to global NativeVSync if associated window creation fails.
                unsafe { sys::OH_NativeVSync_Create(name.as_ptr().cast(), len) }
            }
        } else {
            // SAFETY: `name` is valid UTF-8 of length `len`.
            unsafe { sys::OH_NativeVSync_Create(name.as_ptr().cast(), len) }
        };
        let Some(handle) = NonNull::new(raw) else {
            return Err("OH_NativeVSync_Create returned null".to_owned());
        };
        if dvsync && let Some(switch_fn) = vtable.vsync_ext.dvsync_switch {
            // SAFETY: `handle` is a live `OH_NativeVSync*`.
            let status = unsafe { switch_fn(handle.as_ptr(), true) };
            tracing::info!(
                target: "impasto::shell",
                status,
                "OH_NativeVSync_DVSyncSwitch(true) configured"
            );
        }
        Ok(handle)
    }

    fn create_ticker(
        config: OhosVsyncConfig,
        window_id: Option<u64>,
        instance_id: u64,
    ) -> Result<TickerHandle, String> {
        let vtable = OhosNdkVTable::get();
        match config.mode {
            OhosClockMode::SoloistExclusive | OhosClockMode::SoloistShared => {
                if let Some(soloist) = vtable.soloist.as_ref() {
                    let exclusive = config.mode == OhosClockMode::SoloistExclusive;
                    // SAFETY: `OH_DisplaySoloist_Create` takes a boolean thread-mode flag.
                    let raw = unsafe { (soloist.create)(exclusive) };
                    if let Some(ptr) = NonNull::new(raw) {
                        tracing::info!(
                            target: "impasto::shell",
                            mode = config.mode.as_str(),
                            exclusive,
                            "created OH_DisplaySoloist frame ticker"
                        );
                        return Ok(TickerHandle::Soloist {
                            raw: ptr,
                            running: false,
                            vote_cache: RateVoteCache::new(instance_id),
                        });
                    }
                    tracing::warn!(
                        target: "impasto::shell",
                        "OH_DisplaySoloist_Create returned null; falling back to OH_NativeVSync"
                    );
                }
            }
            OhosClockMode::AssociatedWindowVsync | OhosClockMode::NativeVsync => {}
        }
        let requested_wid = (config.mode == OhosClockMode::AssociatedWindowVsync)
            .then_some(window_id)
            .flatten();
        let raw = create_native_vsync_handle(requested_wid, config.dvsync)?;
        tracing::info!(
            target: "impasto::shell",
            mode = config.mode.as_str(),
            window_id = ?requested_wid,
            dvsync = config.dvsync,
            "created OH_NativeVSync frame ticker"
        );
        Ok(TickerHandle::NativeVsync {
            raw,
            window_id: requested_wid,
            vote_cache: RateVoteCache::new(instance_id),
        })
    }

    fn query_native_period_raw(raw: NonNull<sys::OH_NativeVSync>) -> i64 {
        let mut period: c_longlong = 0;
        // SAFETY: `raw` is live under `TickerControl` lock or before installation.
        let ok = unsafe { sys::OH_NativeVSync_GetPeriod(raw.as_ptr(), &mut period) };
        if ok == 0 && period > 0 {
            period as i64
        } else {
            0
        }
    }

    fn query_native_period(ticker: &TickerHandle) -> i64 {
        match ticker {
            TickerHandle::Soloist { .. } => 0,
            TickerHandle::NativeVsync { raw, .. } => query_native_period_raw(*raw),
        }
    }

    fn destroy_ticker(ticker: &mut TickerHandle) {
        let vtable = OhosNdkVTable::get();
        match ticker {
            TickerHandle::Soloist { raw, running, .. } => {
                if let Some(soloist) = vtable.soloist.as_ref() {
                    if *running {
                        // SAFETY: `raw` is live until `destroy` below.
                        let _ = unsafe { (soloist.stop)(raw.as_ptr()) };
                        *running = false;
                    }
                    // SAFETY: `raw` was created by `OH_DisplaySoloist_Create` and is uniquely owned.
                    let _ = unsafe { (soloist.destroy)(raw.as_ptr()) };
                }
            }
            TickerHandle::NativeVsync { raw, .. } => {
                // SAFETY: `raw` was created by `OH_NativeVSync_Create*` and is uniquely owned.
                unsafe { sys::OH_NativeVSync_Destroy(raw.as_ptr()) };
            }
        }
    }

    unsafe extern "C" fn soloist_trampoline(
        timestamp: c_longlong,
        target_timestamp: c_longlong,
        data: *mut c_void,
    ) {
        let id = data as usize;
        if id == 0 {
            return;
        }
        let driver = DRIVERS
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&id)
            .and_then(Weak::upgrade);
        let Some(driver) = driver else {
            return;
        };
        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _guard = CallbackThreadGuard::enter(&driver.state);
            driver.on_callback(timestamp as i64, target_timestamp as i64);
        }));
    }

    unsafe extern "C" fn native_vsync_trampoline(timestamp: c_longlong, data: *mut c_void) {
        let id = data as usize;
        if id == 0 {
            return;
        }
        let driver = DRIVERS
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&id)
            .and_then(Weak::upgrade);
        let Some(driver) = driver else {
            return;
        };
        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _guard = CallbackThreadGuard::enter(&driver.state);
            driver.on_callback(timestamp as i64, 0);
        }));
    }

    impl OhosVsyncDriver {
        pub(crate) fn new(
            config: OhosVsyncConfig,
            window_id: Option<u64>,
            platform_runner: Arc<dyn TaskRunner>,
        ) -> Result<Arc<Self>, String> {
            DEFERRED_DROPS.drain_off_callback(destroy_owned_ticker);
            let id = NEXT_DRIVER_ID.fetch_add(1, Ordering::Relaxed);
            let ticker = create_ticker(config, window_id, id as u64)?;
            let is_soloist = matches!(ticker, TickerHandle::Soloist { .. });
            let cached_native_period_ns = query_native_period(&ticker);
            let driver = Arc::new(Self {
                id,
                config,
                platform_runner,
                reconcile_queued: AtomicBool::new(false),
                state: Mutex::new(DriverState {
                    clock: Weak::new(),
                    sched: TickerScheduleState::new(is_soloist),
                    cached_native_period_ns,
                    callback_thread: None,
                    last_callback_thread: None,
                    last_callback_ts_ns: 0,
                    callback_count: 0,
                }),
                ticker_ctl: Mutex::new(TickerControl {
                    ticker: Some(ticker),
                    xcomponent: None,
                }),
            });
            DRIVERS
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert(id, Arc::downgrade(&driver));
            Ok(driver)
        }

        /// Binds the `Weak<OhosFrameClock>` back-reference without creating a reference cycle.
        pub(crate) fn bind_clock(&self, clock: &Arc<OhosFrameClock>) {
            let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
            state.clock = Arc::downgrade(clock);
        }

        /// Rebinds `OH_NativeVSync_Create_ForAssociatedWindow` if the window ID arrives after attach
        /// and `AssociatedWindowVsync` mode is active.
        pub(crate) fn bind_window(self: &Arc<Self>, window_id: u64) {
            if self.config.mode != OhosClockMode::AssociatedWindowVsync {
                return;
            }
            let rebound = {
                let mut ctl = self.ticker_ctl.lock().unwrap_or_else(|e| e.into_inner());
                let already_bound = matches!(
                    ctl.ticker,
                    Some(TickerHandle::NativeVsync {
                        window_id: Some(existing),
                        ..
                    }) if existing == window_id
                );
                if already_bound {
                    return;
                }
                let next_instance = (self.id as u64).wrapping_mul(1000).wrapping_add(window_id);
                if let Ok(new_ticker) = create_ticker(self.config, Some(window_id), next_instance) {
                    let is_soloist = matches!(new_ticker, TickerHandle::Soloist { .. });
                    let period_ns = query_native_period(&new_ticker);
                    if let Some(mut old_ticker) = ctl.ticker.replace(new_ticker) {
                        destroy_ticker(&mut old_ticker);
                    }
                    let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
                    state.sched.on_ticker_rebound(is_soloist);
                    state.cached_native_period_ns = period_ns;
                    true
                } else {
                    false
                }
            };
            if rebound {
                self.reconcile_or_defer();
            }
        }

        /// Registers or clears the active `OH_NativeXComponent*` HGM rate voter.
        /// Serialized under `ticker_ctl` so `bind_xcomponent(_, None)` drains any in-flight HGM
        /// vote before ArkUI tears down the native XComponent.
        pub(crate) fn bind_xcomponent(
            &self,
            binding_id: u64,
            component: Option<NonNull<sys::OH_NativeXComponent>>,
        ) {
            let mut ctl = self.ticker_ctl.lock().unwrap_or_else(|e| e.into_inner());
            ctl.xcomponent = component.map(|ptr| XComponentVoter {
                binding_id,
                component: ptr,
                vote_cache: RateVoteCache::new(binding_id),
            });
        }

        /// Monotonically applies `(order, request)` from `OhosFrameClock::publish`.
        pub(crate) fn update(
            self: &Arc<Self>,
            order: u64,
            request: Option<(FrameToken, ExpectedRateRange)>,
        ) {
            let should_reconcile = {
                let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
                state.sched.apply_update(order, request)
            };
            if should_reconcile {
                self.reconcile_or_defer();
            }
        }

        /// Touch-primed VSync: arms the next callback immediately on touch `DOWN`/`MOVE`
        /// when synchronous main-thread arming has not already populated `state.pending`
        /// (for example during `ui-boot` handoff or while an earlier frame is in flight),
        /// and retries a previously failed native arm without replacing `state.pending`.
        pub(crate) fn prime_touch(self: &Arc<Self>) {
            let should_reconcile = {
                let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
                state.sched.prime_touch(self.config.prime_touch)
            };
            if should_reconcile {
                self.reconcile_or_defer();
            }
        }

        fn reconcile_or_defer(self: &Arc<Self>) {
            let in_callback = {
                let state = self.state.lock().unwrap_or_else(|e| e.into_inner());
                state.callback_thread == Some(std::thread::current().id())
            };
            if in_callback {
                self.schedule_reconcile();
            } else {
                self.reconcile_ticker();
            }
        }

        fn schedule_reconcile(self: &Arc<Self>) {
            if self
                .reconcile_queued
                .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
                .is_ok()
            {
                let weak = Arc::downgrade(self);
                self.platform_runner.post(Box::new(move || {
                    if let Some(driver) = weak.upgrade() {
                        driver.reconcile_queued.store(false, Ordering::Release);
                        driver.reconcile_ticker();
                    }
                }));
            }
        }

        /// Reconciles actual NDK ticker state (`OH_DisplaySoloist_Start`/`Stop`,
        /// `OH_NativeVSync_RequestFrame`, and HGM rate votes) against `self.state`.
        ///
        /// Runs exclusively off the VSync callback thread under `ticker_ctl` (`M_ctl`) and
        /// releases `self.state` (`M_state`) BEFORE every NDK call so `RSDisplaySoloist::mtx_`
        /// can never form an AB-BA lock cycle with `on_callback`.
        fn reconcile_ticker(&self) {
            DEFERRED_DROPS.drain_off_callback(destroy_owned_ticker);
            let mut ctl = self.ticker_ctl.lock().unwrap_or_else(|e| e.into_inner());
            let opaque_id = self.id as *mut c_void;
            let vtable = OhosNdkVTable::get();

            for _ in 0..4 {
                let (should_run, want_native_request, desired_rate) = {
                    let state = self.state.lock().unwrap_or_else(|e| e.into_inner());
                    (
                        state.sched.should_run(),
                        state.sched.native_request_needed,
                        state.sched.desired_rate,
                    )
                };

                // 1. Vote HGM expected frame rate range on XComponent and ticker outside `state`.
                if let Some(range) = desired_rate {
                    self.apply_rate_votes_ctl(&mut ctl, range);
                }

                let Some(ticker) = ctl.ticker.as_mut() else {
                    break;
                };

                // 2. Reconcile ticker Start/Stop or one-shot RequestFrame outside `state`.
                match ticker {
                    TickerHandle::Soloist { raw, running, .. } => {
                        if should_run && !*running {
                            let Some(soloist) = vtable.soloist.as_ref() else {
                                break;
                            };
                            // SAFETY: `raw` is live under `ticker_ctl` and `opaque_id` is a registry key.
                            let status = unsafe {
                                (soloist.start)(raw.as_ptr(), soloist_trampoline, opaque_id)
                            };
                            if status == 0 {
                                *running = true;
                                self.state
                                    .lock()
                                    .unwrap_or_else(|e| e.into_inner())
                                    .sched
                                    .note_soloist_running(true);
                            } else {
                                self.state
                                    .lock()
                                    .unwrap_or_else(|e| e.into_inner())
                                    .sched
                                    .note_soloist_running(false);
                                tracing::warn!(
                                    target: "impasto::shell",
                                    status,
                                    "OH_DisplaySoloist_Start failed"
                                );
                                break;
                            }
                        } else if !should_run && *running {
                            let Some(soloist) = vtable.soloist.as_ref() else {
                                break;
                            };
                            // SAFETY: `raw` is live under `ticker_ctl`.
                            let _ = unsafe { (soloist.stop)(raw.as_ptr()) };
                            *running = false;
                            self.state
                                .lock()
                                .unwrap_or_else(|e| e.into_inner())
                                .sched
                                .note_soloist_running(false);
                        } else {
                            break;
                        }
                    }
                    TickerHandle::NativeVsync { raw, .. } => {
                        if !want_native_request {
                            break;
                        }
                        let claimed = self
                            .state
                            .lock()
                            .unwrap_or_else(|e| e.into_inner())
                            .sched
                            .claim_native_request();
                        if !claimed {
                            break;
                        }
                        let period_ns = query_native_period_raw(*raw);
                        if period_ns > 0 {
                            let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
                            state.cached_native_period_ns = period_ns;
                        }
                        // SAFETY: `raw` is live under `ticker_ctl` and `opaque_id` is a registry key.
                        let status = unsafe {
                            sys::OH_NativeVSync_RequestFrame(
                                raw.as_ptr(),
                                native_vsync_trampoline,
                                opaque_id,
                            )
                        };
                        if status != 0 {
                            self.state
                                .lock()
                                .unwrap_or_else(|e| e.into_inner())
                                .sched
                                .note_native_request_failed();
                            tracing::warn!(
                                target: "impasto::shell",
                                status,
                                "OH_NativeVSync_RequestFrame failed"
                            );
                            break;
                        }
                    }
                }
            }
        }

        fn apply_rate_votes_ctl(&self, ctl: &mut TickerControl, mut range: ExpectedRateRange) {
            let vtable = OhosNdkVTable::get();

            // 1. Vote on the XComponent surface/node (API 11+, primary HGM window voter).
            if self.config.vote_xcomponent_rate
                && let Some(set_xc_rate) = vtable.xcomponent_ext.set_expected_rate_range
                && let Some(xc) = ctl.xcomponent.as_mut()
                && xc.vote_cache.should_vote(xc.binding_id, range)
            {
                // SAFETY: `xc.component` is live under `ticker_ctl` (cleared before surface destroy).
                let status = unsafe { set_xc_rate(xc.component.as_ptr(), &mut range) };
                xc.vote_cache
                    .record_result(xc.binding_id, range, status == 0);
                tracing::info!(
                    target: "impasto::shell",
                    status,
                    min = range.min,
                    max = range.max,
                    expected = range.expected,
                    "voted OH_NativeXComponent expected frame rate range"
                );
            }

            // 2. Vote on the active VSync / Soloist ticker instance (per-instance deduplicated).
            let Some(ticker) = ctl.ticker.as_mut() else {
                return;
            };
            match ticker {
                TickerHandle::Soloist {
                    raw, vote_cache, ..
                } => {
                    let instance_id = raw.as_ptr() as usize as u64;
                    if let Some(soloist) = vtable.soloist.as_ref()
                        && vote_cache.should_vote(instance_id, range)
                    {
                        // SAFETY: `raw` is live under `ticker_ctl`.
                        let status =
                            unsafe { (soloist.set_expected_rate_range)(raw.as_ptr(), &mut range) };
                        vote_cache.record_result(instance_id, range, status == 0);
                        tracing::info!(
                            target: "impasto::shell",
                            status,
                            min = range.min,
                            max = range.max,
                            expected = range.expected,
                            "voted OH_DisplaySoloist expected frame rate range"
                        );
                    }
                }
                TickerHandle::NativeVsync {
                    raw, vote_cache, ..
                } => {
                    let instance_id = raw.as_ptr() as usize as u64;
                    if let Some(set_rate) = vtable.vsync_ext.set_expected_rate_range
                        && vote_cache.should_vote(instance_id, range)
                    {
                        // SAFETY: `raw` is live under `ticker_ctl`.
                        let status = unsafe { set_rate(raw.as_ptr(), &mut range) };
                        vote_cache.record_result(instance_id, range, status == 0);
                        tracing::info!(
                            target: "impasto::shell",
                            status,
                            min = range.min,
                            max = range.max,
                            expected = range.expected,
                            "voted OH_NativeVSync expected frame rate range"
                        );
                    }
                }
            }
        }

        fn on_callback(self: &Arc<Self>, timestamp_ns: i64, target_timestamp_ns: i64) {
            let (delivered, need_stop_reconcile) = {
                let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
                let prev_ts = state.last_callback_ts_ns;
                state.last_callback_ts_ns = timestamp_ns;
                let measured_delta = if prev_ts > 0 && timestamp_ns > prev_ts {
                    let delta = timestamp_ns - prev_ts;
                    (delta < 200_000_000).then_some(delta)
                } else {
                    None
                };
                state.callback_count = state.callback_count.saturating_add(1);

                let token = state.sched.consume_callback_token();

                let period_ns = if state.sched.is_soloist {
                    if target_timestamp_ns > timestamp_ns
                        && (target_timestamp_ns - timestamp_ns) < 200_000_000
                    {
                        target_timestamp_ns - timestamp_ns
                    } else {
                        measured_delta.unwrap_or(0)
                    }
                } else if state.cached_native_period_ns > 0 {
                    state.cached_native_period_ns
                } else {
                    measured_delta.unwrap_or(0)
                };

                match (token, state.clock.upgrade()) {
                    (Some(token), Some(clock)) => (
                        Some((clock, token, period_ns)),
                        state.sched.note_callback_outcome(true, true),
                    ),
                    (None, Some(_)) => (None, state.sched.note_callback_outcome(false, true)),
                    (_, None) => (None, state.sched.note_callback_outcome(false, false)),
                }
            };

            let Some((clock, token, period_ns)) = delivered else {
                if need_stop_reconcile {
                    self.schedule_reconcile();
                }
                return;
            };

            let consumed_order =
                clock.on_vsync(token, timestamp_ns, target_timestamp_ns, period_ns);

            self.state
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .sched
                .note_consumed_order(consumed_order);
        }
    }

    impl Drop for OhosVsyncDriver {
        fn drop(&mut self) {
            DRIVERS
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .remove(&self.id);
            let ticker = self
                .ticker_ctl
                .get_mut()
                .unwrap_or_else(|e| e.into_inner())
                .ticker
                .take();
            let on_callback_thread = self
                .state
                .get_mut()
                .unwrap_or_else(|e| e.into_inner())
                .last_callback_thread
                == Some(std::thread::current().id());
            let Some(ticker) = ticker else {
                if !on_callback_thread {
                    DEFERRED_DROPS.drain_off_callback(destroy_owned_ticker);
                }
                return;
            };
            DEFERRED_DROPS.retire(
                OwnedTicker(ticker),
                on_callback_thread,
                &self.platform_runner,
                destroy_owned_ticker,
            );
        }
    }
}

#[cfg(target_env = "ohos")]
pub(crate) use native::OhosVsyncDriver;

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use crate::{FrameRateHint, FrameToken, Vsync};

    use super::super::ndk::ExpectedRateRange;
    use super::{DisplayCadenceState, OhosFrameClock, RateVoteCache, TOUCH_VSYNC, order_is_newer};

    #[test]
    fn stale_and_cancelled_tokens_do_not_consume_newer_requests() {
        let delivered = Arc::new(Mutex::new(Vec::new()));
        let scheduled = Arc::new(Mutex::new(Vec::new()));
        let log = Arc::clone(&delivered);
        let sched_log = Arc::clone(&scheduled);
        let clock = OhosFrameClock::with_rates(
            Arc::new(move |order, req| {
                sched_log
                    .lock()
                    .unwrap_or_else(|error| error.into_inner())
                    .push((order, req.map(|(t, _)| t)));
            }),
            &[60, 90, 120],
            120,
        );
        clock.bind(Arc::new(move |token, frame| {
            log.lock().unwrap_or_else(|error| error.into_inner()).push((
                token,
                frame.interval_ms,
                frame.target_ms,
            ));
        }));

        clock.request_frame(FrameToken(1));
        clock.cancel_if_token(FrameToken(1));
        clock.request_frame(FrameToken(2));
        assert_eq!(
            clock.on_vsync(FrameToken(1), 10_000_000, 18_333_333, 8_333_333),
            0
        );
        assert!(clock.on_vsync(FrameToken(2), 18_333_333, 26_666_666, 8_333_333) > 0);
        assert_eq!(
            clock.on_vsync(FrameToken(2), 26_666_666, 35_000_000, 8_333_333),
            0
        );

        let sched = scheduled.lock().unwrap_or_else(|error| error.into_inner());
        assert_eq!(sched.len(), 3);
        assert_eq!(
            sched[1].1, None,
            "cancel must propagate None with newer order"
        );
        assert!(order_is_newer(sched[1].0, sched[0].0));
        assert!(order_is_newer(sched[2].0, sched[1].0));

        let frames = delivered.lock().unwrap_or_else(|error| error.into_inner());
        assert_eq!(frames.len(), 1);
        assert_eq!(frames[0].0, FrameToken(2));
        assert!((frames[0].1 - 8.333_333).abs() < 0.01);
        assert!((frames[0].2 - 26.666_666).abs() < 0.01);
    }

    #[test]
    fn touch_vsync_advances_order_to_invalidate_stale_updates() {
        let scheduled = Arc::new(Mutex::new(Vec::new()));
        let delivered = Arc::new(Mutex::new(Vec::new()));
        let s_log = Arc::clone(&scheduled);
        let d_log = Arc::clone(&delivered);
        let clock = OhosFrameClock::new(Arc::new(move |order, req| {
            s_log
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .push((order, req.map(|(t, _)| t)));
        }));
        clock.bind(Arc::new(move |token, _| {
            d_log.lock().unwrap_or_else(|e| e.into_inner()).push(token);
        }));

        assert_eq!(
            clock.on_vsync(TOUCH_VSYNC, 1_000_000, 9_333_333, 8_333_333),
            0
        );
        clock.request_frame(FrameToken(1));
        let order1 = scheduled.lock().unwrap_or_else(|e| e.into_inner())[0].0;
        let consumed = clock.on_vsync(TOUCH_VSYNC, 9_333_333, 17_666_666, 8_333_333);
        assert!(order_is_newer(consumed, order1));
        assert_eq!(
            *delivered.lock().unwrap_or_else(|e| e.into_inner()),
            [FrameToken(1)]
        );
    }

    #[test]
    fn ltpo_idle_current_rate_never_caps_peak_supported_rate() {
        let cadence = DisplayCadenceState::new(&[], 60);
        assert_eq!(cadence.peak_supported_hz, 120);
        assert_eq!(cadence.current_refresh_hz, 60);

        let clock = OhosFrameClock::with_rates(Arc::new(|_, _| {}), &[60, 90, 120], 120);
        clock.update_current_refresh_rate(60);
        assert_eq!(clock.peak_supported_hz(), 120);
        assert_eq!(clock.current_refresh_hz(), 60);

        clock.update_supported_rates(&[60, 144]);
        assert_eq!(clock.peak_supported_hz(), 144);
    }

    #[test]
    fn rate_vote_cache_deduplicates_only_on_success_and_resets_per_instance() {
        let range = ExpectedRateRange::from_hint(FrameRateHint::Interactive, 120);
        let mut cache = RateVoteCache::new(1);
        assert!(cache.should_vote(1, range));
        // Failed vote must NOT poison the cache.
        cache.record_result(1, range, false);
        assert!(cache.should_vote(1, range));
        // Successful vote deduplicates identical triples (Interactive vs Display both -> 60..120).
        cache.record_result(1, range, true);
        let display_range = ExpectedRateRange::from_hint(FrameRateHint::Display, 120);
        assert!(!cache.should_vote(1, display_range));
        // Recreated window/XComponent (new instance_id = 2) must re-vote even for identical range.
        assert!(cache.should_vote(2, display_range));
    }

    #[test]
    fn soloist_start_failure_retries_on_touch_without_replacing_pending_token() {
        use super::driver_core::TickerScheduleState;

        let range = ExpectedRateRange::from_hint(FrameRateHint::Interactive, 120);
        let mut sched = TickerScheduleState::new(true);
        assert!(sched.apply_update(1, Some((FrameToken(7), range))));
        assert!(sched.should_run());
        assert!(!sched.native_armed);

        // Simulate OH_DisplaySoloist_Start failure: pending stays populated, native_armed stays false.
        sched.note_soloist_running(false);
        assert_eq!(sched.pending, Some(FrameToken(7)));
        assert!(!sched.native_armed);

        // Subsequent touch must retry reconciling even if touch-priming is disabled,
        // without replacing `pending` or switching to `primed_by_touch`.
        assert!(sched.prime_touch(false));
        assert_eq!(sched.pending, Some(FrameToken(7)));
        assert!(!sched.primed_by_touch);

        // Retry succeeds: subsequent touch while armed is a no-op.
        sched.note_soloist_running(true);
        assert!(!sched.prime_touch(true));

        // Callback delivers the original pending token.
        assert_eq!(sched.consume_callback_token(), Some(FrameToken(7)));
        assert!(sched.native_armed, "Soloist stays running until idle stop");
    }

    #[test]
    fn native_vsync_request_failure_restores_request_flag_and_retries_on_touch() {
        use super::driver_core::TickerScheduleState;

        let range = ExpectedRateRange::from_hint(FrameRateHint::Interactive, 120);
        let mut sched = TickerScheduleState::new(false);
        assert!(sched.apply_update(1, Some((FrameToken(9), range))));
        assert!(sched.native_request_needed);
        assert!(sched.claim_native_request());
        assert!(!sched.native_request_needed);
        assert!(sched.native_armed);

        // Simulate OH_NativeVSync_RequestFrame failure.
        sched.note_native_request_failed();
        assert!(!sched.native_armed);
        assert!(
            sched.native_request_needed,
            "failed NativeVSync request must re-arm native_request_needed"
        );
        assert_eq!(sched.pending, Some(FrameToken(9)));

        // Subsequent touch retries without replacing `pending`.
        assert!(sched.prime_touch(true));
        assert_eq!(sched.pending, Some(FrameToken(9)));
        assert!(!sched.primed_by_touch);
        assert!(sched.claim_native_request());

        // Callback delivers the original token and clears one-shot `native_armed`.
        assert_eq!(sched.consume_callback_token(), Some(FrameToken(9)));
        assert!(!sched.native_armed);
    }

    #[test]
    fn deferred_destroy_queue_handles_runner_closed_and_spawn_failure_without_leaking() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        use std::time::Duration;

        use super::driver_core::DeferredDestroyQueue;
        use crate::{Task, TaskHandle, TaskQueueId, TaskRunner};

        struct ManualRunner {
            accept: bool,
            queue_id: TaskQueueId,
            tasks: Mutex<Vec<Task>>,
        }

        impl ManualRunner {
            fn new(accept: bool) -> Self {
                Self {
                    accept,
                    queue_id: TaskQueueId::new(),
                    tasks: Mutex::new(Vec::new()),
                }
            }
        }

        impl TaskRunner for ManualRunner {
            fn post(&self, task: Task) -> bool {
                if !self.accept {
                    return false;
                }
                self.tasks
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .push(task);
                true
            }

            fn post_delayed(&self, _delay: Duration, _task: Task) -> TaskHandle {
                TaskHandle::new()
            }

            fn runs_on_current_thread(&self) -> bool {
                false
            }

            fn queue_id(&self) -> TaskQueueId {
                self.queue_id
            }
        }

        struct FakeTicker {
            id: usize,
            destroyed: Arc<Mutex<Vec<usize>>>,
        }

        fn destroy_fake(ticker: &mut FakeTicker) {
            ticker
                .destroyed
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .push(ticker.id);
        }

        let destroyed = Arc::new(Mutex::new(Vec::new()));
        let queue = DeferredDestroyQueue::<FakeTicker>::new();

        // 1. Off-callback retirement destroys synchronously.
        let open_runner: Arc<dyn TaskRunner> = Arc::new(ManualRunner::new(true));
        queue.retire_with_spawner(
            FakeTicker {
                id: 1,
                destroyed: Arc::clone(&destroyed),
            },
            false,
            &open_runner,
            destroy_fake,
            |_| unreachable!("sync path must not spawn"),
        );
        assert_eq!(*destroyed.lock().unwrap(), [1]);

        // 2. On-callback retirement uses platform_runner when open.
        let manual = Arc::new(ManualRunner::new(true));
        let runner_ref: Arc<dyn TaskRunner> = Arc::clone(&manual) as Arc<dyn TaskRunner>;
        queue.retire_with_spawner(
            FakeTicker {
                id: 2,
                destroyed: Arc::clone(&destroyed),
            },
            true,
            &runner_ref,
            destroy_fake,
            |_| unreachable!("open runner must not spawn"),
        );
        assert_eq!(*destroyed.lock().unwrap(), [1]);
        for task in manual.tasks.lock().unwrap().drain(..) {
            task();
        }
        assert_eq!(*destroyed.lock().unwrap(), [1, 2]);

        // 3. On-callback retirement with closed runner AND failing spawn retains ownership
        //    instead of leaking, and drains on the next off-callback cleanup.
        let closed_runner: Arc<dyn TaskRunner> = Arc::new(ManualRunner::new(false));
        let spawn_attempts = Arc::new(AtomicUsize::new(0));
        let attempts_ref = Arc::clone(&spawn_attempts);
        queue.retire_with_spawner(
            FakeTicker {
                id: 3,
                destroyed: Arc::clone(&destroyed),
            },
            true,
            &closed_runner,
            destroy_fake,
            move |_| {
                attempts_ref.fetch_add(1, Ordering::Relaxed);
                Err(std::io::Error::new(
                    std::io::ErrorKind::WouldBlock,
                    "simulated EAGAIN",
                ))
            },
        );
        assert_eq!(spawn_attempts.load(Ordering::Relaxed), 1);
        assert_eq!(
            queue.pending_len(),
            1,
            "failed spawn must retain ticker ownership in pending cleanup queue"
        );
        assert_eq!(*destroyed.lock().unwrap(), [1, 2]);

        // Next off-callback drain destroys the retained ticker.
        queue.drain_off_callback(destroy_fake);
        assert_eq!(queue.pending_len(), 0);
        assert_eq!(*destroyed.lock().unwrap(), [1, 2, 3]);

        // 4. On-callback retirement with closed runner and succeeding spawn destroys off-thread.
        let (done_tx, done_rx) = std::sync::mpsc::channel();
        queue.retire_with_spawner(
            FakeTicker {
                id: 4,
                destroyed: Arc::clone(&destroyed),
            },
            true,
            &closed_runner,
            destroy_fake,
            move |task| {
                std::thread::spawn(move || {
                    task();
                    let _ = done_tx.send(());
                });
                Ok(())
            },
        );
        done_rx.recv_timeout(Duration::from_secs(5)).unwrap();
        assert_eq!(queue.pending_len(), 0);
        assert_eq!(*destroyed.lock().unwrap(), [1, 2, 3, 4]);
    }
}
