//! Host OS metadata and process-wide panic hook forwarding for diagnostics stores.

use std::sync::{Arc, LazyLock, Once, OnceLock, RwLock, Weak};

use crate::host::diagnostics::DiagnosticsStore;

static PANIC_HOOK_INSTALLED: Once = Once::new();
static PANIC_HUBS: LazyLock<RwLock<Vec<Weak<DiagnosticsStore>>>> =
    LazyLock::new(|| RwLock::new(Vec::new()));

fn dispatch_panic_to_hubs(payload: &str, backtrace: &str) {
    let hubs: Vec<Arc<DiagnosticsStore>> = {
        let guard = PANIC_HUBS
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        guard.iter().filter_map(Weak::upgrade).collect()
    };
    for hub in hubs {
        hub.error(
            "host",
            &format!("panic: {payload}"),
            Some(backtrace.trim()),
            None,
        );
    }
}

/// Panics reach every active diagnostics hub before the default hook so
/// platform logs and DevTools keep the payload without leaking dropped hubs.
pub(crate) fn install_panic_hook(hub: Arc<DiagnosticsStore>) {
    {
        let mut hubs = PANIC_HUBS
            .write()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        hubs.retain(|entry| entry.strong_count() > 0);
        let weak = Arc::downgrade(&hub);
        if !hubs.iter().any(|entry| entry.ptr_eq(&weak)) {
            hubs.push(weak);
        }
    }
    PANIC_HOOK_INSTALLED.call_once(|| {
        let default = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |info| {
            let payload = format!("{info}");
            let backtrace = std::backtrace::Backtrace::force_capture().to_string();
            dispatch_panic_to_hubs(&payload, &backtrace);
            default(info);
        }));
    });
}

pub(crate) fn host_os_version() -> String {
    static VERSION: OnceLock<String> = OnceLock::new();
    VERSION
        .get_or_init(|| {
            #[cfg(target_os = "macos")]
            {
                let mut len = 0usize;
                let name = c"kern.osproductversion";
                #[expect(
                    unsafe_code,
                    reason = "reading static macOS kern.osproductversion string via libc::sysctlbyname"
                )]
                // SAFETY: querying required buffer size first, then filling a zero-initialized buffer of that size.
                unsafe {
                    if libc::sysctlbyname(
                        name.as_ptr(),
                        std::ptr::null_mut(),
                        &mut len,
                        std::ptr::null_mut(),
                        0,
                    ) == 0
                        && len > 0
                        && len <= 128
                    {
                        let mut buf = vec![0u8; len];
                        if libc::sysctlbyname(
                            name.as_ptr(),
                            buf.as_mut_ptr().cast(),
                            &mut len,
                            std::ptr::null_mut(),
                            0,
                        ) == 0
                        {
                            let end = buf
                                .iter()
                                .position(|&b| b == 0)
                                .unwrap_or(len.min(buf.len()));
                            if let Ok(text) = std::str::from_utf8(&buf[..end]) {
                                let trimmed = text.trim();
                                if !trimmed.is_empty() {
                                    return trimmed.to_owned();
                                }
                            }
                        }
                    }
                }
                String::new()
            }
            #[cfg(not(target_os = "macos"))]
            String::new()
        })
        .clone()
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::{dispatch_panic_to_hubs, install_panic_hook};
    use crate::host::diagnostics::DiagnosticsStore;

    #[test]
    fn panic_hook_dispatches_to_multiple_hubs_without_leaking_dropped_ones() {
        let first = Arc::new(DiagnosticsStore::new());
        let second = Arc::new(DiagnosticsStore::new());
        let first_weak = Arc::downgrade(&first);

        install_panic_hook(Arc::clone(&first));
        install_panic_hook(Arc::clone(&second));
        dispatch_panic_to_hubs("boom-both", "bt-1");

        assert!(
            first
                .errors_since(0)
                .1
                .iter()
                .any(|entry| entry.message.contains("boom-both"))
        );
        assert!(
            second
                .errors_since(0)
                .1
                .iter()
                .any(|entry| entry.message.contains("boom-both"))
        );

        drop(first);
        assert!(
            first_weak.upgrade().is_none(),
            "panic hook registry must not leak the first DiagnosticsStore"
        );

        let third = Arc::new(DiagnosticsStore::new());
        install_panic_hook(Arc::clone(&third));
        dispatch_panic_to_hubs("boom-remaining", "bt-2");
        assert!(
            second
                .errors_since(0)
                .1
                .iter()
                .any(|entry| entry.message.contains("boom-remaining"))
        );
        assert!(
            third
                .errors_since(0)
                .1
                .iter()
                .any(|entry| entry.message.contains("boom-remaining"))
        );
    }
}
