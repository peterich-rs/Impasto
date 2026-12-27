use std::cell::RefCell;
use std::ffi::c_void;
use std::ptr::{self, NonNull};

use crate::PowerSource;
use objc2::rc::Retained;
use objc2::{AnyThread, available, define_class, msg_send, sel};
use objc2_core_foundation::{
    CFRetained, CFRunLoop, CFRunLoopSource, CFString, CFType, kCFRunLoopCommonModes,
};
use objc2_foundation::{
    NSNotification, NSNotificationCenter, NSObject, NSObjectProtocol, NSProcessInfo,
    NSProcessInfoPowerStateDidChangeNotification, NSProcessInfoThermalStateDidChangeNotification,
};

type PowerSourceCallback = extern "C" fn(*mut c_void);

#[link(name = "IOKit", kind = "framework")]
unsafe extern "C" {
    fn IOPSCopyPowerSourcesInfo() -> *const CFType;
    fn IOPSGetProvidingPowerSourceType(snapshot: *const CFType) -> *const CFString;
    fn IOPSNotificationCreateRunLoopSource(
        callback: PowerSourceCallback,
        context: *mut c_void,
    ) -> *mut CFRunLoopSource;
}

thread_local! {
    static POWER_CALLBACK: RefCell<Option<Box<dyn Fn()>>> = RefCell::default();
}

fn invoke_power_callback() {
    POWER_CALLBACK.with_borrow(|callback| {
        if let Some(callback) = callback.as_ref() {
            callback();
        }
    });
}

pub(super) fn is_low_power_mode() -> bool {
    if available!(macos = 12.0) {
        NSProcessInfo::processInfo().isLowPowerModeEnabled()
    } else {
        false
    }
}

pub(super) fn current_power_source() -> PowerSource {
    // SAFETY: `IOPSCopyPowerSourcesInfo` returns a +1 CFType or null on failure.
    let Some(snapshot_ptr) = NonNull::new(unsafe { IOPSCopyPowerSourcesInfo() }.cast_mut()) else {
        return PowerSource::External;
    };
    // SAFETY: `snapshot_ptr` is a valid +1 CoreFoundation object owned here.
    let snapshot = unsafe { CFRetained::from_raw(snapshot_ptr) };
    // SAFETY: `snapshot` is alive for the duration of this borrow; IOKit returns a borrowed CFString.
    let kind_ptr =
        unsafe { IOPSGetProvidingPowerSourceType(CFRetained::as_ptr(&snapshot).as_ptr()) };
    let Some(kind) = NonNull::new(kind_ptr.cast_mut()) else {
        return PowerSource::External;
    };
    // SAFETY: `kind` is a valid CFString valid while `snapshot` is retained.
    let kind = unsafe { kind.as_ref() }.to_string();
    power_source_from_iops_type(&kind)
}

fn power_source_from_iops_type(kind: &str) -> PowerSource {
    if kind == "Battery Power" {
        PowerSource::Battery
    } else {
        PowerSource::External
    }
}

define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = AnyThread]
    struct PowerNotificationTarget;

    // SAFETY: NSObjectProtocol methods are inherited; this object has no ivars.
    unsafe impl NSObjectProtocol for PowerNotificationTarget {}

    impl PowerNotificationTarget {
        #[unsafe(method(processPowerOrThermalChanged:))]
        fn process_power_or_thermal_changed(&self, _notification: &NSNotification) {
            // NSProcessInfo notifications can be posted on arbitrary threads.
            crate::macos::app::on_main(Box::new(invoke_power_callback));
        }
    }
);

/// Watches IOKit AC/battery transitions and NSProcessInfo low-power/thermal changes,
/// always forwarding notifications onto the AppKit main thread.
pub(super) struct PowerObserver {
    notification_target: Retained<PowerNotificationTarget>,
    iops_source: Option<CFRetained<CFRunLoopSource>>,
}

impl PowerObserver {
    pub(super) fn watch(on_change: impl Fn() + 'static) -> Self {
        POWER_CALLBACK.with_borrow_mut(|slot| *slot = Some(Box::new(on_change)));

        // SAFETY: `init` is NSObject's designated initializer.
        let notification_target: Retained<PowerNotificationTarget> =
            unsafe { msg_send![PowerNotificationTarget::alloc(), init] };
        let center = NSNotificationCenter::defaultCenter();
        // SAFETY: `notification_target` is an AnyThread NSObject that marshals to `on_main`
        // and is removed from `defaultCenter` in `Drop`.
        unsafe {
            center.addObserver_selector_name_object(
                &notification_target,
                sel!(processPowerOrThermalChanged:),
                Some(NSProcessInfoPowerStateDidChangeNotification),
                None,
            );
            center.addObserver_selector_name_object(
                &notification_target,
                sel!(processPowerOrThermalChanged:),
                Some(NSProcessInfoThermalStateDidChangeNotification),
                None,
            );
        }

        let iops_source = CFRunLoop::main().and_then(|main| {
            // SAFETY: null context is valid; callback reads the main-thread callback slot.
            let raw_source = unsafe {
                IOPSNotificationCreateRunLoopSource(on_power_source_change, ptr::null_mut())
            };
            let source_ptr = NonNull::new(raw_source)?;
            // SAFETY: `IOPSNotificationCreateRunLoopSource` returned a +1 retained CFRunLoopSource.
            let source = unsafe { CFRetained::from_raw(source_ptr) };
            // SAFETY: `kCFRunLoopCommonModes` is a valid constant mode on the main run loop.
            main.add_source(Some(&source), unsafe { kCFRunLoopCommonModes });
            Some(source)
        });

        Self {
            notification_target,
            iops_source,
        }
    }
}

impl Drop for PowerObserver {
    fn drop(&mut self) {
        // SAFETY: `notification_target` was registered on `defaultCenter` in `watch`.
        unsafe {
            NSNotificationCenter::defaultCenter().removeObserver(&self.notification_target);
        }
        if let Some(source) = self.iops_source.take() {
            if let Some(main) = CFRunLoop::main() {
                // SAFETY: `kCFRunLoopCommonModes` matches the mode used in `watch`.
                main.remove_source(Some(&source), unsafe { kCFRunLoopCommonModes });
            }
            source.invalidate();
        }
        POWER_CALLBACK.with_borrow_mut(|slot| *slot = None);
    }
}

extern "C" fn on_power_source_change(_context: *mut c_void) {
    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(invoke_power_callback));
}

#[cfg(test)]
mod tests {
    use crate::PowerSource;

    use super::{current_power_source, power_source_from_iops_type};

    #[test]
    fn iops_power_source_mapping_treats_battery_only_as_battery() {
        assert_eq!(
            power_source_from_iops_type("Battery Power"),
            PowerSource::Battery
        );
        assert_eq!(
            power_source_from_iops_type("AC Power"),
            PowerSource::External
        );
        assert_eq!(
            power_source_from_iops_type("UPS Power"),
            PowerSource::External
        );
        assert_eq!(power_source_from_iops_type(""), PowerSource::External);
        let _ = current_power_source();
    }
}
