//! Native plugin callbacks scoped to the AppKit host invocation.

use std::cell::{Cell, RefCell};
use std::ffi::{CStr, CString, c_char, c_void};
use std::rc::Rc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, Weak};

use impasto::os::{NativeChannel, NativeEventChannel};

static NEXT_CONNECTION_ID: AtomicU64 = AtomicU64::new(1);
static CHANNELS: Mutex<Vec<(u64, Weak<NativeChannel>)>> = Mutex::new(Vec::new());
static EVENTS: Mutex<Vec<(u64, NativeEventChannel)>> = Mutex::new(Vec::new());
static WINDOWS: Mutex<Vec<(u64, embedder::Poster)>> = Mutex::new(Vec::new());

#[derive(Clone, Copy)]
#[repr(C)]
pub struct Callbacks {
    context: *mut c_void,
    open_url: Option<extern "C" fn(*mut c_void, *const c_char) -> bool>,
    service_request: Option<extern "C" fn(*mut c_void, u64, *const c_char, *const c_char)>,
    closed: Option<extern "C" fn(*mut c_void)>,
    window_ready: Option<extern "C" fn(*mut c_void, *mut c_void)>,
    compositor_layers: Option<extern "C" fn(*mut c_void, usize) -> bool>,
    composed_frame: Option<extern "C" fn(*mut c_void, *const c_char) -> bool>,
    drawable_resized: Option<extern "C" fn(*mut c_void)>,
    accessibility_view: Option<extern "C" fn(*mut c_void, u64) -> *mut c_void>,
}

thread_local! { static APPKIT_CALLBACKS: RefCell<Vec<(u64, Callbacks)>> = const { RefCell::new(Vec::new()) }; }

pub(crate) fn accessibility_view(
    id: u64,
) -> Option<objc2::rc::Retained<objc2::runtime::AnyObject>> {
    let callbacks = APPKIT_CALLBACKS.with(|entries| entries.borrow().clone());
    for (_, entry) in callbacks.into_iter().rev() {
        if let Some(lookup) = entry.accessibility_view {
            let view = lookup(entry.context, id);
            if !view.is_null() {
                // SAFETY: the host lends a live NSView on the AppKit thread.
                return unsafe { objc2::rc::Retained::retain(view.cast()) };
            }
        }
    }
    None
}

pub(crate) struct NativeConnection {
    id: u64,
    legacy_open: Option<crate::OpenUrl>,
    closed: Rc<Cell<bool>>,
    callbacks: Option<Callbacks>,
    channel: Option<Arc<NativeChannel>>,
    events: Option<NativeEventChannel>,
}

impl NativeConnection {
    pub(crate) fn new(legacy_open: Option<crate::OpenUrl>, callbacks: Option<Callbacks>) -> Self {
        let connection_id = NEXT_CONNECTION_ID.fetch_add(1, Ordering::Relaxed);
        if let Some(callbacks) = callbacks {
            APPKIT_CALLBACKS.with(|entries| entries.borrow_mut().push((connection_id, callbacks)));
        }
        let channel = callbacks.and_then(|callbacks| {
            let request = callbacks.service_request?;
            let context = callbacks.context.expose_provenance();
            let channel = Arc::new_cyclic(|channel: &Weak<NativeChannel>| {
                let channel = Weak::clone(channel);
                NativeChannel::new(move |id, operation, payload| {
                    let (Ok(operation), Ok(payload)) =
                        (CString::new(operation), CString::new(payload))
                    else {
                        return false;
                    };
                    let Some(channel) = channel.upgrade() else {
                        return false;
                    };
                    crate::app::dispatch_main(Box::new(move || {
                        if channel.contains(id) {
                            request(
                                std::ptr::with_exposed_provenance_mut(context),
                                id,
                                operation.as_ptr(),
                                payload.as_ptr(),
                            );
                        }
                    }));
                    true
                })
            });
            let mut channels = CHANNELS.lock().unwrap_or_else(|error| error.into_inner());
            channels.retain(|(_, weak)| weak.strong_count() > 0);
            channels.push((connection_id, Arc::downgrade(&channel)));
            Some(channel)
        });
        let events = channel
            .as_deref()
            .map(|native| NativeEventChannel::new(native.clone()));
        if let Some(events) = events.clone() {
            EVENTS
                .lock()
                .unwrap_or_else(|error| error.into_inner())
                .push((connection_id, events));
        }
        Self {
            id: connection_id,
            legacy_open,
            closed: Rc::default(),
            callbacks,
            channel,
            events,
        }
    }

    pub(crate) fn attach_window(&self, poster: embedder::Poster) {
        let mut windows = WINDOWS.lock().unwrap_or_else(|error| error.into_inner());
        windows.retain(|(id, _)| *id != self.id);
        windows.push((self.id, poster));
    }

    pub(crate) fn window_ready(&self, view: *mut c_void) {
        if let Some(callbacks) = self.callbacks
            && let Some(ready) = callbacks.window_ready
        {
            ready(callbacks.context, view);
        }
    }

    pub(crate) fn drawable_resized(&self) {
        if let Some(callbacks) = self.callbacks
            && let Some(resized) = callbacks.drawable_resized
        {
            resized(callbacks.context);
        }
    }

    pub(crate) fn compositor(&self) -> Option<Arc<crate::compositor::Compositor>> {
        let callbacks = self.callbacks?;
        Some(crate::compositor::Compositor::new(
            callbacks.context.expose_provenance(),
            callbacks.compositor_layers?,
            callbacks.composed_frame?,
        ))
    }

    pub(crate) fn channel(&self) -> Option<NativeChannel> {
        self.channel.as_deref().cloned()
    }

    pub(crate) fn events(&self) -> Option<NativeEventChannel> {
        self.events.clone()
    }

    pub(crate) fn url_handler(&self) -> impl FnOnce(&str) -> bool + use<> {
        let callbacks = self.callbacks;
        let legacy = self.legacy_open;
        let closed = Rc::clone(&self.closed);
        move |url| {
            if closed.get() {
                return false;
            }
            let Ok(url) = CString::new(url) else {
                return false;
            };
            if let Some(callbacks) = callbacks
                && let Some(open) = callbacks.open_url
            {
                return open(callbacks.context, url.as_ptr());
            }
            legacy.is_some_and(|open| open(url.as_ptr()))
        }
    }

    pub(crate) fn close_channels(&mut self) {
        if self.closed.replace(true) {
            return;
        }
        let connection_id = self.id;
        if let Some(channel) = self.channel.take() {
            channel.close();
            CHANNELS
                .lock()
                .unwrap_or_else(|error| error.into_inner())
                .retain(|(id, weak)| *id != connection_id && weak.strong_count() > 0);
        }
        if let Some(events) = self.events.take() {
            events.close();
            EVENTS
                .lock()
                .unwrap_or_else(|error| error.into_inner())
                .retain(|(id, _)| *id != connection_id);
        }
        APPKIT_CALLBACKS
            .with(|entries| entries.borrow_mut().retain(|(id, _)| *id != connection_id));
        WINDOWS
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .retain(|(id, _)| *id != connection_id);
    }
}

fn ffi_guard<T: Default>(work: impl FnOnce() -> T) -> T {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(work)).unwrap_or_default()
}

#[unsafe(no_mangle)]
unsafe extern "C" fn impasto_macos_service_event(
    topic: *const c_char,
    payload: *const c_char,
) -> bool {
    ffi_guard(|| {
        if topic.is_null() || payload.is_null() {
            return false;
        }
        // SAFETY: the host lends both NUL-terminated strings for this call only.
        let (Ok(topic), Ok(payload)) = (unsafe {
            (
                CStr::from_ptr(topic).to_str(),
                CStr::from_ptr(payload).to_str(),
            )
        }) else {
            return false;
        };
        let events: Vec<NativeEventChannel> = EVENTS
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .iter()
            .map(|(_, events)| events.clone())
            .collect();
        let mut delivered = false;
        for channel in events {
            delivered |= channel.emit(topic, payload);
        }
        delivered
    })
}

impl Drop for NativeConnection {
    fn drop(&mut self) {
        self.close_channels();
        if let Some(callbacks) = self.callbacks.take()
            && let Some(closed) = callbacks.closed
        {
            closed(callbacks.context);
        }
    }
}

fn live_channels() -> Vec<Arc<NativeChannel>> {
    let mut channels = CHANNELS.lock().unwrap_or_else(|error| error.into_inner());
    let mut live = Vec::with_capacity(channels.len());
    channels.retain(|(_, weak)| {
        if let Some(channel) = weak.upgrade() {
            live.push(channel);
            true
        } else {
            false
        }
    });
    live
}

fn channel_for_request(id: u64) -> Option<Arc<NativeChannel>> {
    live_channels()
        .into_iter()
        .find(|channel| channel.contains(id))
}

#[unsafe(no_mangle)]
extern "C" fn impasto_macos_service_pending(id: u64) -> bool {
    ffi_guard(|| channel_for_request(id).is_some())
}

#[unsafe(no_mangle)]
unsafe extern "C" fn impasto_macos_service_result(
    id: u64,
    status: u32,
    payload: *const c_char,
) -> bool {
    ffi_guard(|| {
        let Some(channel) = channel_for_request(id) else {
            return false;
        };
        let payload = if payload.is_null() {
            None
        } else {
            // SAFETY: the host guarantees a valid NUL-terminated string for the duration of this call.
            let Ok(text) = (unsafe { CStr::from_ptr(payload) }).to_str() else {
                return false;
            };
            Some(text.to_owned())
        };
        let result = if status == 0 {
            Ok(payload)
        } else {
            Err(impasto::os::ChannelError::Platform(
                payload.unwrap_or_else(|| "the platform request failed".into()),
            ))
        };
        channel.complete(id, result)
    })
}

#[unsafe(no_mangle)]
extern "C" fn impasto_macos_invalidate() {
    ffi_guard(|| {
        fan_out_windows(|| embedder::Command::Invalidate);
    });
}

fn live_windows() -> Vec<embedder::Poster> {
    WINDOWS
        .lock()
        .unwrap_or_else(|error| error.into_inner())
        .iter()
        .map(|(_, poster)| poster.clone())
        .collect()
}

fn post_window(command: embedder::Command) -> bool {
    let poster = WINDOWS
        .lock()
        .unwrap_or_else(|error| error.into_inner())
        .last()
        .map(|(_, poster)| poster.clone());
    poster.is_some_and(|poster| {
        poster.post(command);
        true
    })
}

fn fan_out_windows(mut make: impl FnMut() -> embedder::Command) -> bool {
    let posters = live_windows();
    let any = !posters.is_empty();
    for poster in posters {
        poster.post(make());
    }
    any
}

unsafe fn texture_source(name: *const c_char) -> Option<String> {
    if name.is_null() {
        return None;
    }
    // SAFETY: the caller supplies a NUL-terminated name for this call.
    let name = unsafe { CStr::from_ptr(name) }.to_str().ok()?;
    (!name.is_empty() && name.len() <= 128 && !name.chars().any(char::is_control))
        .then(|| format!("external:{name}"))
}

#[unsafe(no_mangle)]
unsafe extern "C" fn impasto_macos_texture_publish(
    name: *const c_char,
    frame: embedder::NativeMetalFrame,
) -> bool {
    ffi_guard(|| {
        // SAFETY: Swift transfers one retain covering all Core Video resources.
        let Some(import) = (unsafe { frame.into_import() }) else {
            impasto_macos_texture_rejected();
            return false;
        };
        // SAFETY: Swift lends the name for this call.
        let Some(source) = (unsafe { texture_source(name) }) else {
            return false;
        };
        post_window(embedder::Command::ExternalGpuTexture {
            source,
            frame: Some(import),
        })
    })
}

#[unsafe(no_mangle)]
unsafe extern "C" fn impasto_macos_texture_unregister(name: *const c_char) {
    ffi_guard(|| {
        // SAFETY: Swift lends the name for this call.
        if let Some(source) = unsafe { texture_source(name) } {
            fan_out_windows(|| embedder::Command::ExternalGpuTexture {
                source: source.clone(),
                frame: None,
            });
        }
    });
}

#[unsafe(no_mangle)]
unsafe extern "C" fn impasto_macos_texture_geometry(name: *const c_char, bits: u32, aspect: f32) {
    ffi_guard(|| {
        // SAFETY: Swift lends the name for this call.
        let source = unsafe { texture_source(name) };
        if let (Some(source), Some(transform)) =
            (source, impasto::SurfaceTransform::from_bits(bits))
        {
            fan_out_windows(|| embedder::Command::ExternalTextureGeometry {
                source: source.clone(),
                geometry: impasto::FrameGeometry {
                    transform,
                    pixel_aspect_ratio: aspect,
                },
            });
        }
    });
}

#[unsafe(no_mangle)]
extern "C" fn impasto_macos_texture_rejected() {
    ffi_guard(|| {
        fan_out_windows(|| embedder::Command::ExternalTextureRejected);
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    extern "C" fn noop_service_request(
        _context: *mut c_void,
        _id: u64,
        _operation: *const c_char,
        _payload: *const c_char,
    ) {
    }

    fn test_callbacks() -> Callbacks {
        Callbacks {
            context: std::ptr::null_mut(),
            open_url: None,
            service_request: Some(noop_service_request),
            closed: None,
            window_ready: None,
            compositor_layers: None,
            composed_frame: None,
            drawable_resized: None,
            accessibility_view: None,
        }
    }

    #[test]
    fn closing_first_window_does_not_clear_second_window_registry_entries() {
        use std::future::Future as _;
        use std::task::{Context, Poll, Waker};

        let mut host_a = NativeConnection::new(None, Some(test_callbacks()));
        let mut host_b = NativeConnection::new(None, Some(test_callbacks()));
        let channel_a = host_a.channel().expect("host_a channel");
        let channel_b = host_b.channel().expect("host_b channel");

        let mut cx = Context::from_waker(Waker::noop());
        let mut req_b = std::pin::pin!(channel_b.request("ping", "{}"));
        assert!(req_b.as_mut().poll(&mut cx).is_pending());

        let id_b = (1..1000)
            .find(|id| channel_b.contains(*id) && !channel_a.contains(*id))
            .expect("host_b pending request id");

        host_a.close_channels();

        assert!(impasto_macos_service_pending(id_b));
        let payload = CString::new("pong").expect("cstring");
        // SAFETY: payload is a valid NUL-terminated string for this call.
        assert!(unsafe { impasto_macos_service_result(id_b, 0, payload.as_ptr()) });
        assert_eq!(
            req_b.as_mut().poll(&mut cx),
            Poll::Ready(Ok(Some("pong".to_owned())))
        );

        host_b.close_channels();
        assert!(!impasto_macos_service_pending(id_b));
    }
}
