//! Window-scoped display callbacks deliver one armed frame token.

#![allow(deprecated, reason = "CVDisplayLink supports systems before macOS 14")]

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::ffi::c_void;
use std::ptr::{self, NonNull};
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use objc2::rc::Retained;
use objc2::{DefinedClass, MainThreadMarker, MainThreadOnly, available, define_class, sel};
use objc2_app_kit::NSWindow;
use objc2_foundation::{NSObject, NSObjectProtocol, NSRunLoop, NSRunLoopCommonModes};
use objc2_quartz_core::{CACurrentMediaTime, CADisplayLink, CAFrameRateRange};

use crate::{FrameRateHint, FrameTime, FrameToken, Vsync, sanitize_vsync_frame_time};
use objc2_core_foundation::CFRetained;
use objc2_core_video::{
    CVDisplayLink, CVDisplayLinkOutputCallback, CVGetHostClockFrequency, CVTimeStamp,
    kCVReturnSuccess,
};

type VsyncCallback = Arc<dyn Fn(FrameToken, FrameTime) + Send + Sync>;

pub enum DisplayLink {
    Window(WindowClock),
    Legacy(LegacyLink),
}

impl DisplayLink {
    pub fn new() -> anyhow::Result<Self> {
        if available!(macos = 14.0) {
            Ok(Self::Window(WindowClock::new()))
        } else {
            LegacyLink::new().map(Self::Legacy)
        }
    }

    pub fn attach_or_update(&self, window: &NSWindow, mtm: MainThreadMarker, max_rate: u32) {
        if let Self::Window(clock) = self {
            clock.attach_or_update(window, mtm, max_rate);
        }
    }

    pub fn update_rate(&self, max_rate: u32) {
        if let Self::Window(clock) = self {
            clock
                .0
                .maximum_rate
                .store(max_rate.max(1), Ordering::Relaxed);
            clock.dispatch_update();
        }
    }

    fn backend(&self) -> &dyn Vsync {
        match self {
            Self::Window(clock) => clock,
            Self::Legacy(clock) => clock,
        }
    }
}

impl Vsync for DisplayLink {
    fn bind(&self, callback: VsyncCallback) {
        self.backend().bind(callback);
    }

    fn request_frame(&self, token: FrameToken) {
        self.backend().request_frame(token);
    }

    fn request_frame_with_rate(&self, token: FrameToken, hint: FrameRateHint) {
        self.backend().request_frame_with_rate(token, hint);
    }

    fn cancel_if_token(&self, token: FrameToken) {
        self.backend().cancel_if_token(token);
    }
}

const IDLE_TICKS: u8 = 4;

#[derive(Clone, Copy, Default)]
struct PendingLink {
    request: Option<(FrameToken, FrameRateHint)>,
    last_hint: FrameRateHint,
}

struct WindowState {
    id: u64,
    maximum_rate: AtomicU32,
    post: Mutex<Option<VsyncCallback>>,
    pending: Mutex<PendingLink>,
}

pub struct WindowClock(Arc<WindowState>);

struct MainLinkEntry {
    link: Retained<CADisplayLink>,
    target: Retained<WindowTarget>,
}

thread_local! {
    static WINDOW_LINKS: RefCell<HashMap<u64, MainLinkEntry>> = RefCell::default();
    static EVENT_DISPATCH_DEPTH: Cell<u32> = const { Cell::new(0) };
    static STAGED_SHORT_CIRCUITS: RefCell<Vec<Arc<WindowState>>> = const { RefCell::new(Vec::new()) };
}

/// Lexical scope marking synchronous AppKit input event dispatch on the main thread.
///
/// When a paused `CADisplayLink` is woken synchronously inside this scope, the first frame
/// is pulsed immediately as the outermost scope exits (instead of waiting an entire VSync
/// period for the newly unpaused display link to start ticking).
pub(crate) struct EventDispatchGuard {
    active: bool,
}

pub(crate) fn enter_event_dispatch() -> EventDispatchGuard {
    enter_event_dispatch_checked(MainThreadMarker::new().is_some())
}

fn enter_event_dispatch_checked(is_main_thread: bool) -> EventDispatchGuard {
    if !is_main_thread {
        return EventDispatchGuard { active: false };
    }
    EVENT_DISPATCH_DEPTH.with(|depth| depth.set(depth.get().saturating_add(1)));
    EventDispatchGuard { active: true }
}

impl Drop for EventDispatchGuard {
    fn drop(&mut self) {
        if !self.active {
            return;
        }
        let outermost = EVENT_DISPATCH_DEPTH.with(|depth| {
            let next = depth.get().saturating_sub(1);
            depth.set(next);
            next == 0
        });
        if !outermost {
            return;
        }
        let staged = STAGED_SHORT_CIRCUITS.with_borrow_mut(std::mem::take);
        for state in staged {
            state.flush_staged_short_circuit();
        }
    }
}

struct WindowTargetState {
    clock: Arc<WindowState>,
    idle_ticks: Cell<u8>,
    unpaused_in_event: Cell<bool>,
    short_circuit_floor: Cell<f64>,
}

define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[ivars = WindowTargetState]
    struct WindowTarget;

    // SAFETY: NSObject methods are inherited. The callback stays on AppKit's main run loop.
    unsafe impl NSObjectProtocol for WindowTarget {}

    impl WindowTarget {
        #[unsafe(method(tick:))]
        fn tick(&self, link: &CADisplayLink) {
            let target = self.ivars();
            let floor = target.short_circuit_floor.get();
            if floor > 0.0 {
                let ts = link.timestamp();
                if ts.is_finite() && ts > 0.0 && ts < floor {
                    return;
                }
                target.short_circuit_floor.set(0.0);
            }
            let state = &target.clock;
            let request = state
                .pending
                .lock()
                .unwrap_or_else(|error| error.into_inner())
                .request
                .take();
            let Some((token, _)) = request else {
                let remaining = target.idle_ticks.get().saturating_sub(1);
                target.idle_ticks.set(remaining);
                if remaining == 0 {
                    link.setPaused(true);
                }
                return;
            };
            target.idle_ticks.set(IDLE_TICKS);
            let callback = state.post.lock().unwrap_or_else(|error| error.into_inner()).clone();
            if let Some(callback) = callback {
                let fallback_hz = f64::from(state.maximum_rate.load(Ordering::Relaxed));
                let time = sanitize_vsync_frame_time(
                    link.timestamp(),
                    link.targetTimestamp(),
                    CACurrentMediaTime(),
                    fallback_hz,
                );
                callback(token, time);
            }
        }
    }
);

impl WindowClock {
    fn new() -> Self {
        static NEXT_ID: AtomicU64 = AtomicU64::new(1);
        Self(Arc::new(WindowState {
            id: NEXT_ID.fetch_add(1, Ordering::Relaxed),
            maximum_rate: AtomicU32::new(60),
            post: Mutex::new(None),
            pending: Mutex::new(PendingLink::default()),
        }))
    }

    fn attach_or_update(&self, window: &NSWindow, mtm: MainThreadMarker, max_rate: u32) {
        self.0
            .maximum_rate
            .store(max_rate.max(1), Ordering::Relaxed);
        let already_attached = WINDOW_LINKS.with_borrow(|links| links.contains_key(&self.0.id));
        if !already_attached {
            let target = WindowTarget::alloc(mtm).set_ivars(WindowTargetState {
                clock: Arc::clone(&self.0),
                idle_ticks: Cell::new(0),
                unpaused_in_event: Cell::new(false),
                short_circuit_floor: Cell::new(0.0),
            });
            // SAFETY: WindowTarget is a valid NSObject subclass and its tick selector accepts CADisplayLink.
            let target: Retained<WindowTarget> = unsafe { objc2::msg_send![super(target), init] };
            // SAFETY: the target is retained by the display link for this selector.
            let link = unsafe { window.displayLinkWithTarget_selector(&target, sel!(tick:)) };
            link.setPaused(true);
            // SAFETY: This code runs on the main thread and the AppKit link is scoped to its window.
            unsafe {
                link.addToRunLoop_forMode(&NSRunLoop::currentRunLoop(), NSRunLoopCommonModes)
            };
            WINDOW_LINKS.with_borrow_mut(|links| {
                links.insert(self.0.id, MainLinkEntry { link, target });
            });
        }
        self.0.update_link();
    }

    fn dispatch_update(&self) {
        let state = Arc::clone(&self.0);
        crate::macos::app::on_main(Box::new(move || state.update_link()));
    }
}

impl WindowState {
    fn update_link(self: &Arc<Self>) {
        let state = *self
            .pending
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        let dispatching_event = EVENT_DISPATCH_DEPTH.with(Cell::get) > 0;
        let mut stage_short_circuit = false;
        WINDOW_LINKS.with_borrow(|links| {
            let Some(entry) = links.get(&self.id) else {
                return;
            };
            let hint = state
                .request
                .map_or(state.last_hint, |(_, requested)| requested);
            let [minimum, maximum, preferred] =
                hint.range(self.maximum_rate.load(Ordering::Relaxed) as f32);
            let range = CAFrameRateRange {
                minimum,
                maximum,
                preferred,
            };
            if entry.link.preferredFrameRateRange() != range {
                entry.link.setPreferredFrameRateRange(range);
            }
            if state.request.is_some() {
                entry.target.ivars().idle_ticks.set(IDLE_TICKS);
                if entry.link.isPaused() {
                    entry.link.setPaused(false);
                    if dispatching_event {
                        entry.target.ivars().unpaused_in_event.set(true);
                    }
                }
                if dispatching_event && entry.target.ivars().unpaused_in_event.get() {
                    stage_short_circuit = true;
                }
            }
        });
        if stage_short_circuit {
            STAGED_SHORT_CIRCUITS.with_borrow_mut(|staged| {
                if !staged.iter().any(|existing| existing.id == self.id) {
                    staged.push(Arc::clone(self));
                }
            });
        }
    }

    fn flush_staged_short_circuit(&self) {
        let mut live = false;
        WINDOW_LINKS.with_borrow(|links| {
            if let Some(entry) = links.get(&self.id) {
                entry.target.ivars().unpaused_in_event.set(false);
                live = true;
            }
        });
        if !live {
            return;
        }
        let request = self
            .pending
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .request
            .take();
        let Some((token, _)) = request else {
            return;
        };
        let now = CACurrentMediaTime();
        WINDOW_LINKS.with_borrow(|links| {
            if let Some(entry) = links.get(&self.id) {
                entry.target.ivars().idle_ticks.set(IDLE_TICKS);
                entry.target.ivars().short_circuit_floor.set(now);
            }
        });
        let callback = self
            .post
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .clone();
        if let Some(callback) = callback {
            let fallback_hz = f64::from(self.maximum_rate.load(Ordering::Relaxed)).max(1.0);
            let time = sanitize_vsync_frame_time(now, now + 1.0 / fallback_hz, now, fallback_hz);
            callback(token, time);
        }
    }
}

impl Vsync for WindowClock {
    fn bind(&self, callback: VsyncCallback) {
        *self
            .0
            .post
            .lock()
            .unwrap_or_else(|error| error.into_inner()) = Some(callback);
    }

    fn request_frame(&self, token: FrameToken) {
        self.request_frame_with_rate(token, FrameRateHint::Display);
    }

    fn request_frame_with_rate(&self, token: FrameToken, hint: FrameRateHint) {
        {
            let mut pending = self
                .0
                .pending
                .lock()
                .unwrap_or_else(|error| error.into_inner());
            pending.request = Some((token, hint));
            pending.last_hint = hint;
        }
        self.dispatch_update();
    }

    fn cancel_if_token(&self, token: FrameToken) {
        {
            let mut pending = self
                .0
                .pending
                .lock()
                .unwrap_or_else(|error| error.into_inner());
            if pending
                .request
                .as_ref()
                .is_none_or(|(current, _)| *current != token)
            {
                return;
            }
            pending.request = None;
        }
        self.dispatch_update();
    }
}

impl Drop for WindowClock {
    fn drop(&mut self) {
        let id = self.0.id;
        crate::macos::app::on_main(Box::new(move || {
            if let Some(entry) = WINDOW_LINKS.with_borrow_mut(|links| links.remove(&id)) {
                entry.link.invalidate();
            }
        }));
    }
}

struct Callback {
    post: Mutex<Option<VsyncCallback>>,
    token: Mutex<Option<FrameToken>>,
}

pub struct LegacyLink {
    link: CFRetained<CVDisplayLink>,
    callback: *mut Callback,
    control: Mutex<()>,
}

#[allow(
    unsafe_code,
    reason = "Send follows the CVDisplayLink contract on the next line"
)]
// SAFETY: The host hands start/request ownership between UI and raster serial queues.
// CoreVideo's stop waits until the callback has returned before the context is released.
unsafe impl Send for LegacyLink {}
#[allow(
    unsafe_code,
    reason = "Sync follows the CVDisplayLink contract on the next line"
)]
// SAFETY: The host serializes start and stop, and all callback state is protected by mutexes.
unsafe impl Sync for LegacyLink {}

impl LegacyLink {
    pub fn new() -> anyhow::Result<Self> {
        let mut raw = ptr::null_mut();
        let status = {
            // SAFETY: `raw` is a stack slot CoreVideo writes; success returns one owned reference.
            unsafe { CVDisplayLink::create_with_active_cg_displays(NonNull::from(&mut raw)) }
        };
        if status != kCVReturnSuccess {
            anyhow::bail!("CVDisplayLink was not created: {status}");
        }
        let Some(raw) = NonNull::new(raw) else {
            anyhow::bail!("CVDisplayLink was not created");
        };
        // SAFETY: raw is the +1 reference from a successful create.
        let link = unsafe { CFRetained::from_raw(raw) };
        let callback = Box::into_raw(Box::new(Callback {
            post: Mutex::new(None),
            token: Mutex::new(None),
        }));
        // SAFETY: callback lives until Drop stops the link.
        let set = unsafe {
            CVDisplayLink::set_output_callback(&link, Some(on_frame), callback.cast::<c_void>())
        };
        if set != kCVReturnSuccess {
            // SAFETY: the callback was not installed, so CoreVideo does not hold this box.
            drop(unsafe { Box::from_raw(callback) });
            anyhow::bail!("CVDisplayLink callback was not set: {set}");
        }
        Ok(Self {
            link,
            callback,
            control: Mutex::default(),
        })
    }
}

impl Vsync for LegacyLink {
    fn bind(&self, post_frame: Arc<dyn Fn(FrameToken, FrameTime) + Send + Sync>) {
        // SAFETY: `callback` was allocated in `new` and is freed in `Drop` only after `stop`.
        let callback = unsafe { &*self.callback };
        *callback
            .post
            .lock()
            .unwrap_or_else(|error| error.into_inner()) = Some(post_frame);
    }

    fn request_frame(&self, token: FrameToken) {
        let _control = self
            .control
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        // SAFETY: `callback` was allocated in `new` and is freed in `Drop` only after `stop`.
        let callback = unsafe { &*self.callback };
        *callback
            .token
            .lock()
            .unwrap_or_else(|error| error.into_inner()) = Some(token);
        if self.link.is_running() {
            return;
        }
        let _ = self.link.start();
    }

    fn cancel_if_token(&self, token: FrameToken) {
        let _control = self
            .control
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        {
            // SAFETY: the callback box is owned by this link until Drop.
            let callback = unsafe { &*self.callback };
            let mut pending = callback
                .token
                .lock()
                .unwrap_or_else(|error| error.into_inner());
            if *pending != Some(token) {
                return;
            }
            *pending = None;
        }
        if self.link.is_running() {
            let _ = self.link.stop();
        }
    }
}

impl Drop for LegacyLink {
    fn drop(&mut self) {
        if self.link.is_running() {
            let _ = self.link.stop();
        }
        // SAFETY: `stop` has returned, so this is the only remaining owner of the callback box.
        drop(unsafe { Box::from_raw(self.callback) });
    }
}

// SAFETY: CoreVideo calls this with the pointer passed to `set_output_callback`.
unsafe extern "C-unwind" fn on_frame(
    _link: NonNull<CVDisplayLink>,
    _now: NonNull<CVTimeStamp>,
    output: NonNull<CVTimeStamp>,
    _flags_in: u64,
    _flags_out: NonNull<u64>,
    context: *mut c_void,
) -> i32 {
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        // SAFETY: `context` is the Callback box installed as the display-link output callback.
        let callback = unsafe { &*context.cast::<Callback>() };
        let token = callback
            .token
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .take();
        let Some(token) = token else {
            return;
        };
        let frequency = CVGetHostClockFrequency();
        // SAFETY: CoreVideo passes live timestamps for this callback invocation.
        let now = unsafe { _now.as_ref() };
        // SAFETY: `output` is the frame timestamp CoreVideo passes beside `_now`.
        let shown = unsafe { output.as_ref() };
        let now_secs = host_secs(now, frequency);
        let target_secs = host_secs(shown, frequency);
        let nominal_hz = refresh_hz(shown).unwrap_or(60.0);
        let time =
            sanitize_vsync_frame_time(now_secs, target_secs, CACurrentMediaTime(), nominal_hz);
        let post = callback
            .post
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .clone();
        if let Some(post) = post {
            post(token, time);
        }
    }));
    if result.is_err() {
        tracing::error!(target: "impasto::shell", "CVDisplayLink callback panicked");
    }
    kCVReturnSuccess
}

fn host_secs(stamp: &CVTimeStamp, frequency: f64) -> f64 {
    if frequency > 0.0 {
        stamp.hostTime as f64 / frequency
    } else {
        0.0
    }
}

fn refresh_hz(stamp: &CVTimeStamp) -> Option<f64> {
    if stamp.videoTimeScale <= 0 || stamp.videoRefreshPeriod <= 0 {
        return None;
    }
    Some(f64::from(stamp.videoTimeScale) / stamp.videoRefreshPeriod as f64)
}

// The generated binding's callback alias includes `CVOptionFlags`.
const _: CVDisplayLinkOutputCallback = Some(on_frame);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn event_dispatch_guard_tracks_nested_depth_and_ignores_off_main_callers() {
        assert_eq!(EVENT_DISPATCH_DEPTH.with(Cell::get), 0);
        {
            let _off_main = enter_event_dispatch_checked(false);
            assert_eq!(EVENT_DISPATCH_DEPTH.with(Cell::get), 0);
        }
        {
            let _outer = enter_event_dispatch_checked(true);
            assert_eq!(EVENT_DISPATCH_DEPTH.with(Cell::get), 1);
            {
                let _inner = enter_event_dispatch_checked(true);
                assert_eq!(EVENT_DISPATCH_DEPTH.with(Cell::get), 2);
            }
            assert_eq!(EVENT_DISPATCH_DEPTH.with(Cell::get), 1);
        }
        assert_eq!(EVENT_DISPATCH_DEPTH.with(Cell::get), 0);
    }

    #[test]
    fn window_clock_cancel_ignores_stale_token_and_clears_matching_token() {
        let clock = WindowClock::new();
        clock.request_frame_with_rate(FrameToken(1), FrameRateHint::Interactive);
        clock.cancel_if_token(FrameToken(99));
        assert_eq!(
            clock.0.pending.lock().unwrap().request,
            Some((FrameToken(1), FrameRateHint::Interactive))
        );
        clock.cancel_if_token(FrameToken(1));
        assert_eq!(clock.0.pending.lock().unwrap().request, None);
    }
}
