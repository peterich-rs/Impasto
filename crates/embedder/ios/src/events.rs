//! Host event callback channel for forwarding updates to UIKit.

use std::ffi::c_void;
use std::ptr;

use embedder::BootError;

#[repr(u32)]
pub(crate) enum Event {
    Ready = 1,
    Failed = 2,
    FrameRequested = 3,
    FrameCancelled = 4,
    FrameSubmitted = 5,
    FramePresented = 6,
    Closed = 7,
    Ime = 8,
    Semantics = 9,
    BackEnabled = 10,
    PlatformViews = 11,
    CompositorLayers = 12,
    ComposedFrame = 13,
    ServiceRequest = 20,
    RestorationChanged = 21,
    BackUnhandled = 22,
}

pub(crate) type EventFn = extern "C" fn(*mut c_void, u32, u64, *const u8, usize);
pub(crate) type ReleaseFn = extern "C" fn(*mut c_void);

/// The foreign caller retains its context once per host. Its callbacks accept
/// concurrent calls and marshal the borrowed event payload to UIKit themselves.
pub(crate) struct Events {
    context: usize,
    send: Option<EventFn>,
    release: Option<ReleaseFn>,
}

impl Events {
    pub(crate) fn new(
        context: *mut c_void,
        send: Option<EventFn>,
        release: Option<ReleaseFn>,
    ) -> Self {
        Self {
            context: context.expose_provenance(),
            send,
            release,
        }
    }

    pub(crate) fn send(&self, event: Event, value: u64, message: Option<&str>) {
        if let Some(send) = self.send {
            let (bytes, length) =
                message.map_or((ptr::null(), 0), |text| (text.as_ptr(), text.len()));
            send(
                ptr::with_exposed_provenance_mut(self.context),
                event as u32,
                value,
                bytes,
                length,
            );
        }
    }

    pub(crate) fn failed(&self, error: &BootError) {
        if !matches!(error, BootError::Cancelled) {
            self.send(
                Event::Failed,
                u64::from(error.code()),
                Some(&error.to_string()),
            );
        }
    }
}

impl Drop for Events {
    fn drop(&mut self) {
        if let Some(release) = self.release {
            release(ptr::with_exposed_provenance_mut(self.context));
        }
    }
}
