//! Android ADPF (`APerformanceHintManager` / `APerformanceHintSession`) integration.
//!
//! Dynamically resolves `APerformanceHint_*` from `libandroid.so` (API 31+, optional
//! `setThreads` on API 34+ and `sendHint` on API 35+) and binds the Android main/UI
//! thread together with the Impasto raster thread into one frame-deadline session.

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use embedder::FramePerformanceHint;

const MIN_INTERVAL_NS: i64 = 1_000_000;
const MAX_INTERVAL_NS: i64 = 200_000_000;
const MIN_TARGET_NS: i64 = 4_000_000;
const MAX_TARGET_NS: i64 = 50_000_000;
const TARGET_HYSTERESIS_NS: u64 = 250_000;
const MIN_ACTUAL_NS: i64 = 1_000;
const MAX_ACTUAL_NS: i64 = 500_000_000;
const INTERACTION_HINT_COOLDOWN: Duration = Duration::from_millis(100);

#[cfg(target_os = "android")]
const SESSION_HINT_CPU_LOAD_UP: i32 = 0;
#[cfg(target_os = "android")]
const SESSION_HINT_CPU_LOAD_RESUME: i32 = 3;

#[cfg(target_os = "android")]
mod ffi {
    use std::ffi::{c_char, c_void};
    use std::ptr::NonNull;
    use std::sync::OnceLock;

    const RTLD_NOW: i32 = 2;

    unsafe extern "C" {
        fn dlopen(filename: *const c_char, flags: i32) -> *mut c_void;
        fn dlsym(handle: *mut c_void, symbol: *const c_char) -> *mut c_void;
    }

    pub(super) type GetManager = unsafe extern "C" fn() -> *mut c_void;
    pub(super) type CreateSession =
        unsafe extern "C" fn(*mut c_void, *const i32, usize, i64) -> *mut c_void;
    pub(super) type UpdateTargetWorkDuration = unsafe extern "C" fn(*mut c_void, i64) -> i32;
    pub(super) type ReportActualWorkDuration = unsafe extern "C" fn(*mut c_void, i64) -> i32;
    pub(super) type CloseSession = unsafe extern "C" fn(*mut c_void);
    pub(super) type SetThreads = unsafe extern "C" fn(*mut c_void, *const i32, usize) -> i32;
    pub(super) type SendHint = unsafe extern "C" fn(*mut c_void, i32) -> i32;

    pub(super) struct AdpfApi {
        manager: NonNull<c_void>,
        create_session: CreateSession,
        update_target: UpdateTargetWorkDuration,
        report_actual: ReportActualWorkDuration,
        close_session: CloseSession,
        set_threads: Option<SetThreads>,
        send_hint: Option<SendHint>,
    }

    // SAFETY: `APerformanceHintManager*` is a process-wide singleton safe to share across threads;
    // individual `APerformanceHintSession*` calls are serialized by `AdpfHint`'s mutex.
    unsafe impl Send for AdpfApi {}
    // SAFETY: See `Send` impl above.
    unsafe impl Sync for AdpfApi {}

    pub(super) struct RawSession(NonNull<c_void>);

    // SAFETY: Owned exclusively inside `AdpfHint`'s `Mutex<SessionState>`.
    unsafe impl Send for RawSession {}

    impl AdpfApi {
        pub(super) fn get() -> Option<&'static Self> {
            static API: OnceLock<Option<AdpfApi>> = OnceLock::new();
            API.get_or_init(Self::load).as_ref()
        }

        fn load() -> Option<Self> {
            // SAFETY: `libandroid.so` is a public NDK system library. Missing symbols on API < 31
            // degrade cleanly to `None`.
            unsafe {
                let lib = dlopen(c"libandroid.so".as_ptr(), RTLD_NOW);
                if lib.is_null() {
                    return None;
                }
                let sym = |name: &std::ffi::CStr| dlsym(lib, name.as_ptr());
                let get_manager = sym(c"APerformanceHint_getManager");
                let create_session = sym(c"APerformanceHint_createSession");
                let update_target = sym(c"APerformanceHint_updateTargetWorkDuration");
                let report_actual = sym(c"APerformanceHint_reportActualWorkDuration");
                let close_session = sym(c"APerformanceHint_closeSession");
                if get_manager.is_null()
                    || create_session.is_null()
                    || update_target.is_null()
                    || report_actual.is_null()
                    || close_session.is_null()
                {
                    return None;
                }
                let get_manager = std::mem::transmute::<*mut c_void, GetManager>(get_manager);
                let manager = NonNull::new(get_manager())?;
                let set_threads = sym(c"APerformanceHint_setThreads");
                let send_hint = sym(c"APerformanceHint_sendHint");
                Some(Self {
                    manager,
                    create_session: std::mem::transmute::<*mut c_void, CreateSession>(
                        create_session,
                    ),
                    update_target: std::mem::transmute::<*mut c_void, UpdateTargetWorkDuration>(
                        update_target,
                    ),
                    report_actual: std::mem::transmute::<*mut c_void, ReportActualWorkDuration>(
                        report_actual,
                    ),
                    close_session: std::mem::transmute::<*mut c_void, CloseSession>(close_session),
                    set_threads: if set_threads.is_null() {
                        None
                    } else {
                        Some(std::mem::transmute::<*mut c_void, SetThreads>(set_threads))
                    },
                    send_hint: if send_hint.is_null() {
                        None
                    } else {
                        Some(std::mem::transmute::<*mut c_void, SendHint>(send_hint))
                    },
                })
            }
        }

        pub(super) fn create_session(&self, tids: &[i32], target_ns: i64) -> Option<RawSession> {
            if tids.is_empty() || target_ns <= 0 {
                return None;
            }
            // SAFETY: `self.manager` is live for the process; `tids` is a valid non-empty slice.
            let raw = unsafe {
                (self.create_session)(self.manager.as_ptr(), tids.as_ptr(), tids.len(), target_ns)
            };
            NonNull::new(raw).map(RawSession)
        }

        pub(super) fn update_target(&self, session: &RawSession, target_ns: i64) -> bool {
            // SAFETY: `session` is live and serialized by the caller's mutex.
            unsafe { (self.update_target)(session.0.as_ptr(), target_ns) == 0 }
        }

        pub(super) fn report_actual(&self, session: &RawSession, actual_ns: i64) -> bool {
            // SAFETY: `session` is live and serialized by the caller's mutex.
            unsafe { (self.report_actual)(session.0.as_ptr(), actual_ns) == 0 }
        }

        pub(super) fn set_threads(&self, session: &RawSession, tids: &[i32]) -> bool {
            let Some(set_threads) = self.set_threads else {
                return false;
            };
            if tids.is_empty() {
                return false;
            }
            // SAFETY: `session` is live and `tids` is a valid non-empty slice.
            unsafe { set_threads(session.0.as_ptr(), tids.as_ptr(), tids.len()) == 0 }
        }

        pub(super) fn send_hint(&self, session: &RawSession, hint: i32) -> bool {
            let Some(send_hint) = self.send_hint else {
                return false;
            };
            // SAFETY: `session` is live and serialized by the caller's mutex.
            unsafe { send_hint(session.0.as_ptr(), hint) == 0 }
        }

        pub(super) fn close_session(&self, session: RawSession) {
            // SAFETY: Consumes `RawSession` so it cannot be used after close.
            unsafe { (self.close_session)(session.0.as_ptr()) };
        }
    }
}

/// Converts a display vsync interval into an ADPF target duration with 10% compositor headroom.
pub(crate) fn target_duration_ns(interval: Duration) -> Option<i64> {
    let raw = i64::try_from(interval.as_nanos()).ok()?;
    if !(MIN_INTERVAL_NS..=MAX_INTERVAL_NS).contains(&raw) {
        return None;
    }
    Some(((raw / 10) * 9).clamp(MIN_TARGET_NS, MAX_TARGET_NS))
}

/// Filters sub-quarter-millisecond rounding jitter when updating ADPF target work duration.
pub(crate) fn should_update_target(previous: i64, next: i64) -> bool {
    previous.abs_diff(next) >= TARGET_HYSTERESIS_NS
}

/// Clamps reported CPU work duration to ADPF's valid positive range.
pub(crate) fn clamp_actual_duration_ns(actual: Duration) -> i64 {
    i64::try_from(actual.as_nanos())
        .unwrap_or(MAX_ACTUAL_NS)
        .clamp(MIN_ACTUAL_NS, MAX_ACTUAL_NS)
}

/// Collects positive, deduplicated Linux TIDs for the session.
pub(crate) fn collect_thread_ids(main_tid: i32, raster_tid: Option<i32>) -> ([i32; 2], usize) {
    let mut tids = [0i32; 2];
    let mut len = 0usize;
    if main_tid > 0 {
        tids[len] = main_tid;
        len += 1;
    }
    if let Some(raster) = raster_tid
        && raster > 0
        && (len == 0 || tids[0] != raster)
    {
        tids[len] = raster;
        len += 1;
    }
    (tids, len)
}

struct SessionState {
    #[cfg_attr(
        not(target_os = "android"),
        allow(
            dead_code,
            reason = "passed to APerformanceHint_createSession on Android"
        )
    )]
    main_tid: i32,
    raster_tid: Option<i32>,
    active: bool,
    target_ns: i64,
    last_interaction_hint: Option<Instant>,
    #[cfg(target_os = "android")]
    session: Option<ffi::RawSession>,
}

impl SessionState {
    fn new(main_tid: i32) -> Self {
        Self {
            main_tid,
            raster_tid: None,
            active: true,
            target_ns: 0,
            last_interaction_hint: None,
            #[cfg(target_os = "android")]
            session: None,
        }
    }

    fn allow_interaction_hint(&mut self, now: Instant) -> bool {
        if let Some(last) = self.last_interaction_hint
            && now.saturating_duration_since(last) < INTERACTION_HINT_COOLDOWN
        {
            return false;
        }
        self.last_interaction_hint = Some(now);
        true
    }
}

/// Manages one Android ADPF `APerformanceHintSession` per host window.
pub(crate) struct AdpfHint {
    state: Mutex<SessionState>,
}

impl AdpfHint {
    pub(crate) fn new(main_tid: i32) -> Arc<Self> {
        Arc::new(Self {
            state: Mutex::new(SessionState::new(main_tid)),
        })
    }

    /// Registers the dedicated raster thread's Linux TID once it starts.
    pub(crate) fn register_raster_thread(&self, raster_tid: i32) {
        if raster_tid <= 0 {
            return;
        }
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if state.raster_tid == Some(raster_tid) {
            return;
        }
        state.raster_tid = Some(raster_tid);
        #[cfg(target_os = "android")]
        if let (Some(api), Some(session)) = (ffi::AdpfApi::get(), state.session.as_ref()) {
            let (tids, len) = collect_thread_ids(state.main_tid, state.raster_tid);
            if !api.set_threads(session, &tids[..len]) {
                // On API 31-33 (`setThreads` unavailable), close so the next frame reopens with both TIDs.
                if let Some(old) = state.session.take() {
                    api.close_session(old);
                }
                state.target_ns = 0;
            }
        }
    }
}

impl FramePerformanceHint for AdpfHint {
    fn report_frame(&self, target: Duration, actual_cpu: Duration) {
        let Some(target_ns) = target_duration_ns(target) else {
            return;
        };
        let actual_ns = clamp_actual_duration_ns(actual_cpu);
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if !state.active {
            return;
        }
        #[cfg(target_os = "android")]
        {
            let Some(api) = ffi::AdpfApi::get() else {
                return;
            };
            if state.session.is_none() {
                let (tids, len) = collect_thread_ids(state.main_tid, state.raster_tid);
                if len == 0 {
                    return;
                }
                let Some(session) = api.create_session(&tids[..len], target_ns) else {
                    return;
                };
                tracing::debug!(
                    target: "impasto::adpf",
                    tids = ?&tids[..len],
                    target_ns,
                    "opened Android ADPF performance hint session"
                );
                state.session = Some(session);
                state.target_ns = target_ns;
            } else if should_update_target(state.target_ns, target_ns)
                && let Some(session) = state.session.as_ref()
                && api.update_target(session, target_ns)
            {
                state.target_ns = target_ns;
            }
            if let Some(session) = state.session.as_ref() {
                let _ = api.report_actual(session, actual_ns);
            }
        }
        #[cfg(not(target_os = "android"))]
        {
            let _ = actual_ns;
            if state.target_ns == 0 || should_update_target(state.target_ns, target_ns) {
                state.target_ns = target_ns;
            }
        }
    }

    fn notify_interaction(&self) {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if state.active && state.allow_interaction_hint(Instant::now()) {
            #[cfg(target_os = "android")]
            if let (Some(api), Some(session)) = (ffi::AdpfApi::get(), state.session.as_ref()) {
                let _ = api.send_hint(session, SESSION_HINT_CPU_LOAD_UP);
            }
        }
    }

    fn set_active(&self, active: bool) {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if state.active == active {
            return;
        }
        state.active = active;
        #[cfg(target_os = "android")]
        if let Some(api) = ffi::AdpfApi::get() {
            if !active {
                if let Some(session) = state.session.take() {
                    api.close_session(session);
                }
                state.target_ns = 0;
            } else if let Some(session) = state.session.as_ref() {
                let _ = api.send_hint(session, SESSION_HINT_CPU_LOAD_RESUME);
            }
        }
    }
}

impl Drop for AdpfHint {
    fn drop(&mut self) {
        #[cfg(target_os = "android")]
        {
            let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
            if let (Some(api), Some(session)) = (ffi::AdpfApi::get(), state.session.take()) {
                api.close_session(session);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn computes_target_duration_with_headroom_and_bounds() {
        // 60 Hz (~16.666 ms) -> ~15.0 ms target
        let target_60 = target_duration_ns(Duration::from_nanos(16_666_667)).expect("60 Hz");
        assert_eq!(target_60, 14_999_994);

        // 120 Hz (~8.333 ms) -> ~7.5 ms target
        let target_120 = target_duration_ns(Duration::from_nanos(8_333_333)).expect("120 Hz");
        assert_eq!(target_120, 7_499_997);

        // Zero or out-of-range intervals are rejected.
        assert_eq!(target_duration_ns(Duration::ZERO), None);
        assert_eq!(target_duration_ns(Duration::from_secs(1)), None);
    }

    #[test]
    fn filters_target_jitter_and_clamps_actual_work() {
        assert!(!should_update_target(15_000_000, 15_100_000));
        assert!(should_update_target(15_000_000, 7_500_000));
        assert_eq!(clamp_actual_duration_ns(Duration::ZERO), MIN_ACTUAL_NS);
        assert_eq!(
            clamp_actual_duration_ns(Duration::from_secs(5)),
            MAX_ACTUAL_NS
        );
    }

    #[test]
    fn deduplicates_and_filters_thread_ids() {
        assert_eq!(collect_thread_ids(100, Some(200)), ([100, 200], 2));
        assert_eq!(collect_thread_ids(100, Some(100)), ([100, 0], 1));
        assert_eq!(collect_thread_ids(100, None), ([100, 0], 1));
        assert_eq!(collect_thread_ids(0, Some(200)), ([200, 0], 1));
        assert_eq!(collect_thread_ids(0, Some(-1)), ([0, 0], 0));
    }

    #[test]
    fn tracks_lifecycle_and_interaction_cooldown() {
        let hint = AdpfHint::new(100);
        hint.register_raster_thread(200);
        hint.report_frame(Duration::from_millis(16), Duration::from_millis(5));
        {
            let state = hint.state.lock().expect("state");
            assert_eq!(state.raster_tid, Some(200));
            assert!(state.target_ns > 0);
        }

        let t0 = Instant::now();
        {
            let mut state = hint.state.lock().expect("state");
            assert!(state.allow_interaction_hint(t0));
            assert!(!state.allow_interaction_hint(t0 + Duration::from_millis(20)));
            assert!(state.allow_interaction_hint(t0 + INTERACTION_HINT_COOLDOWN));
        }

        hint.set_active(false);
        assert!(!hint.state.lock().expect("state").active);
        hint.set_active(true);
        assert!(hint.state.lock().expect("state").active);
    }
}
