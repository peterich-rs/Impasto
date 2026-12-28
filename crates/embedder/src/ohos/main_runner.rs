//! ArkTS main-thread task runner backed by `napi_threadsafe_function`.
//!
//! Immediate tasks wake the ArkTS main event loop via a non-blocking TSFN call; delayed
//! tasks share one condvar timer thread that forwards expired closures to the same TSFN.
//! Main-thread JS callbacks (`napi_env`) can also be scheduled directly through [`MainDispatcher`].

use std::collections::{BTreeMap, VecDeque};
use std::ffi::c_void;
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::time::{Duration, Instant};

use crate::{CancelHook, PlatformTaskRunner, Task, TaskRunner};

use super::sys;

pub(crate) type EnvTask = Box<dyn FnOnce(sys::napi_env) + Send + 'static>;

enum MainItem {
    Plain(Task),
    WithEnv(EnvTask),
}

struct DispatcherState {
    immediate: VecDeque<MainItem>,
    timers: BTreeMap<(Instant, u64), Task>,
    next_id: u64,
    tsfn: usize,
    scheduled: bool,
}

pub(crate) struct MainDispatcher {
    state: Mutex<DispatcherState>,
    timer_cv: Condvar,
}

static DISPATCHER: OnceLock<Arc<MainDispatcher>> = OnceLock::new();
static RUNNER: OnceLock<Arc<PlatformTaskRunner>> = OnceLock::new();
static MAIN_THREAD: OnceLock<std::thread::ThreadId> = OnceLock::new();

pub(crate) fn init_main_dispatcher(env: sys::napi_env) -> Result<Arc<MainDispatcher>, String> {
    if let Some(dispatcher) = DISPATCHER.get() {
        return Ok(Arc::clone(dispatcher));
    }
    let mut name: sys::napi_value = std::ptr::null_mut();
    let label = b"impasto_main_queue";
    // SAFETY: `env` is the active ArkTS main-thread N-API environment.
    let status =
        unsafe { sys::napi_create_string_utf8(env, label.as_ptr().cast(), label.len(), &mut name) };
    if status != sys::NAPI_OK {
        return Err(format!("napi_create_string_utf8 failed: {status}"));
    }
    let mut tsfn: sys::napi_threadsafe_function = std::ptr::null_mut();
    // SAFETY: `drain_on_main` only touches `env` on the ArkTS main thread; `unref` ensures
    // the TSFN does not block clean process exit.
    let status = unsafe {
        sys::napi_create_threadsafe_function(
            env,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            name,
            0,
            1,
            std::ptr::null_mut(),
            None,
            std::ptr::null_mut(),
            Some(drain_on_main),
            &mut tsfn,
        )
    };
    if status != sys::NAPI_OK || tsfn.is_null() {
        return Err(format!("napi_create_threadsafe_function failed: {status}"));
    }
    // SAFETY: `env` and `tsfn` are valid on the main thread.
    let _ = unsafe { sys::napi_unref_threadsafe_function(env, tsfn) };

    let _ = MAIN_THREAD.set(std::thread::current().id());
    let dispatcher = Arc::new(MainDispatcher {
        state: Mutex::new(DispatcherState {
            immediate: VecDeque::new(),
            timers: BTreeMap::new(),
            next_id: 1,
            tsfn: tsfn as usize,
            scheduled: false,
        }),
        timer_cv: Condvar::new(),
    });
    if DISPATCHER.set(Arc::clone(&dispatcher)).is_ok() {
        let timer_dispatcher = Arc::clone(&dispatcher);
        let _ = std::thread::Builder::new()
            .name("impasto-ohos-timer".to_owned())
            .spawn(move || timer_dispatcher.timer_loop());
    } else {
        // Another caller won the race; release the redundant TSFN.
        // SAFETY: `tsfn` was never stored and is uniquely owned here.
        let _ = unsafe { sys::napi_release_threadsafe_function(tsfn, sys::NAPI_TSFN_ABORT) };
    }
    Ok(Arc::clone(DISPATCHER.get().unwrap_or(&dispatcher)))
}

pub(crate) fn main_runner(env: sys::napi_env) -> Result<Arc<dyn TaskRunner>, String> {
    let dispatcher = init_main_dispatcher(env)?;
    if let Some(runner) = RUNNER.get() {
        return Ok(Arc::clone(runner) as Arc<dyn TaskRunner>);
    }
    let runner = PlatformTaskRunner::new_cancellable(
        Arc::new({
            let dispatcher = Arc::clone(&dispatcher);
            move |task| dispatcher.post(task)
        }),
        {
            let dispatcher = Arc::clone(&dispatcher);
            move |delay, task| dispatcher.delay(delay, task)
        },
        || MAIN_THREAD.get() == Some(&std::thread::current().id()),
    );
    let _ = RUNNER.set(Arc::clone(&runner));
    Ok(Arc::clone(RUNNER.get().unwrap_or(&runner)) as Arc<dyn TaskRunner>)
}

impl MainDispatcher {
    pub(crate) fn post(&self, task: Task) {
        self.push_item(MainItem::Plain(task));
    }

    pub(crate) fn post_env(&self, task: EnvTask) {
        self.push_item(MainItem::WithEnv(task));
    }

    fn push_item(&self, item: MainItem) {
        let tsfn = {
            let mut state = self.state.lock().unwrap_or_else(|error| error.into_inner());
            state.immediate.push_back(item);
            if state.scheduled {
                0
            } else {
                state.scheduled = true;
                state.tsfn
            }
        };
        if tsfn != 0 {
            wake_tsfn(tsfn as sys::napi_threadsafe_function);
        }
    }

    fn delay(self: &Arc<Self>, delay: Duration, task: Task) -> Option<CancelHook> {
        let deadline = Instant::now().checked_add(delay)?;
        let key = {
            let mut state = self.state.lock().unwrap_or_else(|error| error.into_inner());
            let id = state.next_id;
            state.next_id = id.wrapping_add(1);
            let key = (deadline, id);
            state.timers.insert(key, task);
            self.timer_cv.notify_one();
            key
        };
        let weak = Arc::downgrade(self);
        Some(Box::new(move || {
            if let Some(dispatcher) = weak.upgrade() {
                let removed = {
                    let mut state = dispatcher
                        .state
                        .lock()
                        .unwrap_or_else(|error| error.into_inner());
                    state.timers.remove(&key)
                };
                drop(removed);
            }
        }))
    }

    fn timer_loop(&self) {
        let mut state = self.state.lock().unwrap_or_else(|error| error.into_inner());
        loop {
            let now = Instant::now();
            let mut woke_any = false;
            while state
                .timers
                .first_key_value()
                .is_some_and(|((when, _), _)| *when <= now)
            {
                if let Some((_, task)) = state.timers.pop_first() {
                    state.immediate.push_back(MainItem::Plain(task));
                    woke_any = true;
                }
            }
            if woke_any && !state.scheduled && state.tsfn != 0 {
                state.scheduled = true;
                let tsfn = state.tsfn as sys::napi_threadsafe_function;
                drop(state);
                wake_tsfn(tsfn);
                state = self.state.lock().unwrap_or_else(|error| error.into_inner());
                continue;
            }
            let wait = state
                .timers
                .first_key_value()
                .map(|((when, _), _)| when.saturating_duration_since(Instant::now()));
            state = match wait {
                Some(duration) if !duration.is_zero() => {
                    self.timer_cv
                        .wait_timeout(state, duration)
                        .unwrap_or_else(|error| error.into_inner())
                        .0
                }
                Some(_) => state,
                None => self
                    .timer_cv
                    .wait(state)
                    .unwrap_or_else(|error| error.into_inner()),
            };
        }
    }

    fn drain(&self, env: sys::napi_env) {
        for _ in 0..32 {
            let item = {
                let mut state = self.state.lock().unwrap_or_else(|error| error.into_inner());
                state.immediate.pop_front()
            };
            let Some(item) = item else { break };
            let mut scope: sys::napi_handle_scope = std::ptr::null_mut();
            // SAFETY: `env` is the active main-thread N-API environment.
            let scoped = unsafe { sys::napi_open_handle_scope(env, &mut scope) } == sys::NAPI_OK;
            let result =
                std::panic::catch_unwind(std::panic::AssertUnwindSafe(move || match item {
                    MainItem::Plain(task) => task(),
                    MainItem::WithEnv(task) => task(env),
                }));
            if scoped {
                // SAFETY: `scope` was opened above on `env`.
                let _ = unsafe { sys::napi_close_handle_scope(env, scope) };
            }
            if result.is_err() {
                tracing::error!(target: "impasto::shell", "OHOS main queue task panicked");
            }
        }
        let reschedule = {
            let mut state = self.state.lock().unwrap_or_else(|error| error.into_inner());
            if state.immediate.is_empty() {
                state.scheduled = false;
                0
            } else {
                state.tsfn
            }
        };
        if reschedule != 0 {
            wake_tsfn(reschedule as sys::napi_threadsafe_function);
        }
    }
}

fn wake_tsfn(tsfn: sys::napi_threadsafe_function) {
    // SAFETY: `tsfn` lives for the process lifetime in `DISPATCHER`.
    let status = unsafe {
        sys::napi_call_threadsafe_function(tsfn, std::ptr::null_mut(), sys::NAPI_TSFN_NONBLOCKING)
    };
    if status != sys::NAPI_OK {
        tracing::error!(target: "impasto::shell", status, "napi_call_threadsafe_function failed");
    }
}

unsafe extern "C" fn drain_on_main(
    env: sys::napi_env,
    _js_callback: sys::napi_value,
    _context: *mut c_void,
    _data: *mut c_void,
) {
    if env.is_null() {
        return;
    }
    if let Some(dispatcher) = DISPATCHER.get() {
        dispatcher.drain(env);
    }
}
