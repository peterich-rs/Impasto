use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use dispatch2::{DispatchQueue, DispatchTime};
use embedder::BootError;
use objc2::MainThreadMarker;
use objc2_app_kit::{NSApplication, NSEvent, NSEventModifierFlags, NSEventType};
use objc2_foundation::NSPoint;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum LoopState {
    BeforeRun,
    Running,
    Finished,
}

pub(super) struct AppExit {
    pub(super) requested: AtomicBool,
    pub(super) host_exited: AtomicBool,
    pub(super) loop_state: AtomicU8,
    pub(super) error: Mutex<Option<BootError>>,
}

impl AppExit {
    pub(super) fn new() -> Self {
        Self {
            requested: AtomicBool::new(false),
            host_exited: AtomicBool::new(false),
            loop_state: AtomicU8::new(LoopState::BeforeRun as u8),
            error: Mutex::new(None),
        }
    }

    pub(super) fn record_error(&self, error: BootError) {
        if !matches!(error, BootError::Cancelled) {
            self.error
                .lock()
                .unwrap_or_else(|error| error.into_inner())
                .get_or_insert(error);
        }
    }
}

pub(super) fn stop_main(mtm: MainThreadMarker) {
    let app = NSApplication::sharedApplication(mtm);
    app.stop(None);
    if let Some(event) =
        NSEvent::otherEventWithType_location_modifierFlags_timestamp_windowNumber_context_subtype_data1_data2(
            NSEventType::ApplicationDefined,
            NSPoint::ZERO,
            NSEventModifierFlags::empty(),
            0.0,
            0,
            None,
            0,
            0,
            0,
        )
    {
        app.postEvent_atStart(&event, true);
    }
}

pub(super) fn wake_main(exit: &Arc<AppExit>) {
    if exit.requested.swap(true, Ordering::AcqRel) {
        return;
    }
    let exit = Arc::clone(exit);
    dispatch_main(Box::new(move || {
        if exit.loop_state.load(Ordering::Acquire) == LoopState::Running as u8
            && let Some(mtm) = MainThreadMarker::new()
        {
            stop_main(mtm);
        }
    }));
}

pub(crate) fn dispatch_main(work: embedder::Task) {
    DispatchQueue::main().exec_async(work);
}

pub(super) fn dispatch_main_after(delay: Duration, work: embedder::Task) {
    let when = DispatchTime::try_from(delay).unwrap_or(DispatchTime::FOREVER);
    let _ = DispatchQueue::main().after(when, work);
}

pub(crate) fn on_main(work: embedder::Task) {
    if MainThreadMarker::new().is_some() {
        work();
    } else {
        dispatch_main(work);
    }
}
