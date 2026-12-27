//! Native plugin callbacks scoped to explicit per-host IDs (`HOSTS` registry).

use std::cell::Cell;
use std::collections::BTreeMap;
use std::ffi::{CString, c_char, c_void};
use std::rc::Rc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, Weak};

use crate::plugin::os::{NativeChannel, NativeEventChannel};
use crate::{c_str_to_string, external_texture_source, ffi_guard};

type AccessibilityLookup = extern "C" fn(*mut c_void, u64) -> *mut c_void;

struct HostEntry {
    channel: Option<Weak<NativeChannel>>,
    events: Option<NativeEventChannel>,
    poster: Option<crate::Poster>,
    compositor: Option<Weak<crate::macos::compositor::Compositor>>,
    accessibility: Option<(usize, AccessibilityLookup)>,
}

static NEXT_HOST_ID: AtomicU64 = AtomicU64::new(1);
static HOSTS: Mutex<BTreeMap<u64, HostEntry>> = Mutex::new(BTreeMap::new());

#[derive(Clone, Copy)]
#[repr(C)]
pub struct Callbacks {
    context: *mut c_void,
    open_url: Option<extern "C" fn(*mut c_void, *const c_char) -> bool>,
    service_request: Option<extern "C" fn(*mut c_void, u64, *const c_char, *const c_char)>,
    closed: Option<extern "C" fn(*mut c_void)>,
    window_ready: Option<extern "C" fn(*mut c_void, u64, *mut c_void)>,
    compositor_layers: Option<extern "C" fn(*mut c_void, usize) -> bool>,
    composed_frame: Option<extern "C" fn(*mut c_void, *const c_char) -> bool>,
    drawable_resized: Option<extern "C" fn(*mut c_void)>,
    accessibility_view: Option<AccessibilityLookup>,
}

pub(crate) fn accessibility_view(
    id: u64,
) -> Option<objc2::rc::Retained<objc2::runtime::AnyObject>> {
    let lookups: Vec<(usize, AccessibilityLookup)> = HOSTS
        .lock()
        .unwrap_or_else(|error| error.into_inner())
        .values()
        .filter_map(|entry| entry.accessibility)
        .collect();
    for (context, lookup) in lookups.into_iter().rev() {
        let view = lookup(std::ptr::with_exposed_provenance_mut(context), id);
        if !view.is_null() {
            // SAFETY: the host lends a live NSView on the AppKit thread.
            return unsafe { objc2::rc::Retained::retain(view.cast()) };
        }
    }
    None
}

pub(crate) fn compositor_for_host(
    host_id: u64,
) -> Option<Arc<crate::macos::compositor::Compositor>> {
    HOSTS
        .lock()
        .unwrap_or_else(|error| error.into_inner())
        .get(&host_id)
        .and_then(|entry| entry.compositor.as_ref())
        .and_then(Weak::upgrade)
}

fn poster_for_host(host_id: u64) -> Option<crate::Poster> {
    HOSTS
        .lock()
        .unwrap_or_else(|error| error.into_inner())
        .get(&host_id)
        .and_then(|entry| entry.poster.clone())
}

fn events_for_host(host_id: u64) -> Option<NativeEventChannel> {
    HOSTS
        .lock()
        .unwrap_or_else(|error| error.into_inner())
        .get(&host_id)
        .and_then(|entry| entry.events.clone())
}

pub(crate) struct NativeConnection {
    id: u64,
    legacy_open: Option<crate::macos::OpenUrl>,
    closed: Rc<Cell<bool>>,
    callbacks: Option<Callbacks>,
    channel: Option<Arc<NativeChannel>>,
    events: Option<NativeEventChannel>,
}

impl NativeConnection {
    pub(crate) fn new(
        legacy_open: Option<crate::macos::OpenUrl>,
        callbacks: Option<Callbacks>,
    ) -> Self {
        let host_id = NEXT_HOST_ID.fetch_add(1, Ordering::Relaxed);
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
                    crate::macos::app::dispatch_main(Box::new(move || {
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
            Some(channel)
        });
        let events = channel
            .as_deref()
            .map(|native| NativeEventChannel::new(native.clone()));
        let accessibility = callbacks.and_then(|cb| {
            cb.accessibility_view
                .map(|lookup| (cb.context.expose_provenance(), lookup))
        });
        HOSTS
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .insert(
                host_id,
                HostEntry {
                    channel: channel.as_ref().map(Arc::downgrade),
                    events: events.clone(),
                    poster: None,
                    compositor: None,
                    accessibility,
                },
            );
        Self {
            id: host_id,
            legacy_open,
            closed: Rc::default(),
            callbacks,
            channel,
            events,
        }
    }

    #[cfg(test)]
    pub(crate) fn id(&self) -> u64 {
        self.id
    }

    pub(crate) fn attach_window(&self, poster: crate::Poster) {
        if let Some(entry) = HOSTS
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .get_mut(&self.id)
        {
            entry.poster = Some(poster);
        }
    }

    pub(crate) fn window_ready(&self, view: *mut c_void) {
        if let Some(callbacks) = self.callbacks
            && let Some(ready) = callbacks.window_ready
        {
            ready(callbacks.context, self.id, view);
        }
    }

    pub(crate) fn drawable_resized(&self) {
        if let Some(callbacks) = self.callbacks
            && let Some(resized) = callbacks.drawable_resized
        {
            resized(callbacks.context);
        }
    }

    pub(crate) fn compositor(&self) -> Option<Arc<crate::macos::compositor::Compositor>> {
        let callbacks = self.callbacks?;
        let compositor = crate::macos::compositor::Compositor::new(
            callbacks.context.expose_provenance(),
            callbacks.compositor_layers?,
            callbacks.composed_frame?,
        );
        if let Some(entry) = HOSTS
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .get_mut(&self.id)
        {
            entry.compositor = Some(Arc::downgrade(&compositor));
        }
        Some(compositor)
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
        if let Some(channel) = self.channel.take() {
            channel.close();
        }
        if let Some(events) = self.events.take() {
            events.close();
        }
        let removed = HOSTS
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .remove(&self.id);
        drop(removed);
    }
}

#[unsafe(no_mangle)]
unsafe extern "C" fn impasto_macos_service_event(
    host_id: u64,
    topic: *const c_char,
    payload: *const c_char,
) -> bool {
    ffi_guard(|| {
        // SAFETY: the host lends both NUL-terminated strings for this call only.
        let (Some(topic), Some(payload)) =
            (unsafe { (c_str_to_string(topic), c_str_to_string(payload)) })
        else {
            return false;
        };
        let Some(channel) = events_for_host(host_id) else {
            return false;
        };
        channel.emit(&topic, &payload)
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

fn channel_for_request(id: u64) -> Option<Arc<NativeChannel>> {
    let channels: Vec<Arc<NativeChannel>> = HOSTS
        .lock()
        .unwrap_or_else(|error| error.into_inner())
        .values()
        .filter_map(|entry| entry.channel.as_ref().and_then(Weak::upgrade))
        .collect();
    channels.into_iter().find(|channel| channel.contains(id))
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
            // SAFETY: the host guarantees a valid NUL-terminated string for this call.
            let Some(text) = (unsafe { c_str_to_string(payload) }) else {
                return false;
            };
            Some(text)
        };
        let result = if status == 0 {
            Ok(payload)
        } else {
            Err(crate::plugin::os::ChannelError::Platform(
                payload.unwrap_or_else(|| "the platform request failed".into()),
            ))
        };
        channel.complete(id, result)
    })
}

#[unsafe(no_mangle)]
extern "C" fn impasto_macos_invalidate(host_id: u64) {
    ffi_guard(|| {
        if let Some(poster) = poster_for_host(host_id) {
            poster.post(crate::PlatformCommand::Invalidate);
        }
    });
}

unsafe fn texture_source(name: *const c_char) -> Option<String> {
    // SAFETY: the caller supplies a NUL-terminated name for this call.
    let name = unsafe { c_str_to_string(name) }?;
    external_texture_source(&name)
}

#[unsafe(no_mangle)]
unsafe extern "C" fn impasto_macos_texture_publish(
    host_id: u64,
    name: *const c_char,
    frame: crate::NativeMetalFrame,
) -> bool {
    ffi_guard(|| {
        // SAFETY: Swift transfers one retain covering all Core Video resources.
        let Some(import) = (unsafe { frame.into_import() }) else {
            impasto_macos_texture_rejected(host_id);
            return false;
        };
        // SAFETY: Swift lends the name for this call.
        let Some(source) = (unsafe { texture_source(name) }) else {
            return false;
        };
        let Some(poster) = poster_for_host(host_id) else {
            return false;
        };
        poster.post(crate::PlatformCommand::ExternalGpuTexture {
            source,
            frame: Some(import),
        });
        true
    })
}

#[unsafe(no_mangle)]
unsafe extern "C" fn impasto_macos_texture_unregister(host_id: u64, name: *const c_char) {
    ffi_guard(|| {
        // SAFETY: Swift lends the name for this call.
        let source = unsafe { texture_source(name) };
        if let (Some(source), Some(poster)) = (source, poster_for_host(host_id)) {
            poster.post(crate::PlatformCommand::ExternalGpuTexture {
                source,
                frame: None,
            });
        }
    });
}

#[unsafe(no_mangle)]
unsafe extern "C" fn impasto_macos_texture_geometry(
    host_id: u64,
    name: *const c_char,
    bits: u32,
    aspect: f32,
) {
    ffi_guard(|| {
        // SAFETY: Swift lends the name for this call.
        let source = unsafe { texture_source(name) };
        if let (Some(source), Some(transform), Some(poster)) = (
            source,
            crate::plugin::SurfaceTransform::from_bits(bits),
            poster_for_host(host_id),
        ) {
            poster.post(crate::PlatformCommand::ExternalTextureGeometry {
                source,
                geometry: crate::plugin::FrameGeometry {
                    transform,
                    pixel_aspect_ratio: aspect,
                },
            });
        }
    });
}

#[unsafe(no_mangle)]
extern "C" fn impasto_macos_texture_rejected(host_id: u64) {
    ffi_guard(|| {
        if let Some(poster) = poster_for_host(host_id) {
            poster.post(crate::PlatformCommand::ExternalTextureRejected);
        }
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

    extern "C" fn noop_layers(_context: *mut c_void, _count: usize) -> bool {
        true
    }

    extern "C" fn noop_frame(_context: *mut c_void, _frame: *const c_char) -> bool {
        true
    }

    fn test_callbacks() -> Callbacks {
        Callbacks {
            context: std::ptr::null_mut(),
            open_url: None,
            service_request: Some(noop_service_request),
            closed: None,
            window_ready: None,
            compositor_layers: Some(noop_layers),
            composed_frame: Some(noop_frame),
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

    #[test]
    fn two_simultaneous_hosts_route_compositor_and_service_events_independently() {
        let mut host_a = NativeConnection::new(None, Some(test_callbacks()));
        let mut host_b = NativeConnection::new(None, Some(test_callbacks()));
        let comp_a = host_a.compositor().expect("comp_a");
        let comp_b = host_b.compositor().expect("comp_b");

        comp_a.publish_test_frame(false).expect("publish a");
        comp_b.publish_test_frame(false).expect("publish b");
        assert!(comp_a.is_frame_pending(1));
        assert!(comp_b.is_frame_pending(1));

        // Acking host_a serial 1 must NOT touch host_b serial 1.
        crate::macos::compositor::impasto_macos_compositor_ack(host_a.id(), 1, true);
        assert!(!comp_a.is_frame_pending(1));
        assert!(comp_b.is_frame_pending(1));

        // Acking an unknown host_id must be a no-op.
        crate::macos::compositor::impasto_macos_compositor_ack(u64::MAX, 1, true);
        assert!(comp_b.is_frame_pending(1));

        // Acking host_b serial 1 finishes host_b cleanly.
        crate::macos::compositor::impasto_macos_compositor_ack(host_b.id(), 1, true);
        assert!(!comp_b.is_frame_pending(1));

        // Unknown host_id for invalidate / texture / service events must not panic or cross-route.
        let topic = CString::new("demo/topic").expect("topic");
        let payload = CString::new("{}").expect("payload");
        // SAFETY: valid CStrings for this call.
        assert!(!unsafe {
            impasto_macos_service_event(u64::MAX, topic.as_ptr(), payload.as_ptr())
        });
        impasto_macos_invalidate(host_a.id());
        impasto_macos_texture_rejected(host_b.id());
        let tex = CString::new("cam0").expect("tex");
        // SAFETY: valid CString for this call.
        unsafe {
            impasto_macos_texture_geometry(host_b.id(), tex.as_ptr(), 0, 1.0);
            impasto_macos_texture_unregister(host_a.id(), tex.as_ptr());
        }

        host_a.close_channels();
        assert!(compositor_for_host(host_a.id()).is_none());
        assert!(compositor_for_host(host_b.id()).is_some());
        host_b.close_channels();
        assert!(compositor_for_host(host_b.id()).is_none());
    }
}
