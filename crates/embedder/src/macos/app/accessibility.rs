use std::ffi::c_void;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crate::Poster;
use objc2::rc::Retained;
use objc2::runtime::{AnyObject, NSObject, NSObjectProtocol};
use objc2::{AnyThread, DefinedClass, define_class, msg_send};
use objc2_app_kit::NSWorkspace;
use objc2_foundation::{
    NSDictionary, NSKeyValueObservingOptions, NSObjectNSKeyValueObserverRegistration, NSString,
};

use super::main_thread::{dispatch_main_after, on_main};

const AX_QUERY_LEASE: Duration = Duration::from_secs(10);

#[derive(Default)]
struct AccessibilityDemand {
    subscribed: bool,
    expires: Option<Instant>,
}

#[derive(Clone)]
pub(crate) struct AccessibilitySubscription {
    poster: Poster,
    demand: Arc<Mutex<AccessibilityDemand>>,
}

impl AccessibilitySubscription {
    pub(crate) fn new(poster: Poster) -> Self {
        Self {
            poster,
            demand: Arc::default(),
        }
    }

    pub(crate) fn refresh(&self) {
        let workspace = NSWorkspace::sharedWorkspace();
        let system = workspace.isVoiceOverEnabled() || workspace.isSwitchControlEnabled();
        let mut demand = self
            .demand
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        let enabled = system || demand.expires.is_some();
        if std::mem::replace(&mut demand.subscribed, enabled) != enabled {
            self.poster
                .post(crate::PlatformCommand::SemanticsEnabled(enabled));
        }
    }

    pub(crate) fn queried(&self) {
        let start_timer = self
            .demand
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .expires
            .replace(Instant::now() + AX_QUERY_LEASE)
            .is_none();
        self.refresh();
        if start_timer {
            self.schedule_expiry(AX_QUERY_LEASE);
        }
    }

    fn schedule_expiry(&self, delay: Duration) {
        let subscription = self.clone();
        dispatch_main_after(
            delay,
            Box::new(move || {
                let remaining = {
                    let mut demand = subscription
                        .demand
                        .lock()
                        .unwrap_or_else(|error| error.into_inner());
                    demand.expires.and_then(|expires| {
                        let remaining = expires.saturating_duration_since(Instant::now());
                        if remaining.is_zero() {
                            demand.expires = None;
                            None
                        } else {
                            Some(remaining)
                        }
                    })
                };
                if let Some(remaining) = remaining {
                    subscription.schedule_expiry(remaining);
                } else {
                    subscription.refresh();
                }
            }),
        );
    }
}

const AX_WORKSPACE_KEYS: [&str; 2] = ["voiceOverEnabled", "switchControlEnabled"];

define_class!(
    #[unsafe(super(NSObject))]
    #[ivars = AccessibilitySubscription]
    pub(crate) struct AccessibilityObserver;

    // SAFETY: NSObject provides the required protocol methods.
    unsafe impl NSObjectProtocol for AccessibilityObserver {}

    impl AccessibilityObserver {
        #[unsafe(method(observeValueForKeyPath:ofObject:change:context:))]
        fn observed(
            &self,
            _key: Option<&NSString>,
            _object: Option<&AnyObject>,
            _change: Option<&NSDictionary<NSString, AnyObject>>,
            _context: *mut c_void,
        ) {
            let subscription = self.ivars().clone();
            on_main(Box::new(move || subscription.refresh()));
        }
    }
);

impl AccessibilityObserver {
    pub(crate) fn watch(subscription: AccessibilitySubscription) -> Retained<Self> {
        let observer = Self::alloc().set_ivars(subscription);
        // SAFETY: The observer inherits NSObject's designated initializer.
        let observer: Retained<Self> = unsafe { msg_send![super(observer), init] };
        let workspace = NSWorkspace::sharedWorkspace();
        for key in AX_WORKSPACE_KEYS {
            // SAFETY: Both keys are documented as KVO-observable on NSWorkspace.
            // The observer stays retained until both registrations are removed.
            unsafe {
                workspace.addObserver_forKeyPath_options_context(
                    &observer,
                    &NSString::from_str(key),
                    NSKeyValueObservingOptions::empty(),
                    std::ptr::null_mut(),
                );
            }
        }
        observer
    }

    pub(crate) fn unwatch(&self) {
        let workspace = NSWorkspace::sharedWorkspace();
        for key in AX_WORKSPACE_KEYS {
            // SAFETY: These are exactly the two registrations installed by watch.
            unsafe { workspace.removeObserver_forKeyPath(self, &NSString::from_str(key)) };
        }
    }
}
