//! Native plugin callbacks scoped to the AppKit host invocation.

use std::cell::Cell;
use std::ffi::{CStr, CString, c_char, c_void};
use std::rc::Rc;
use std::sync::{Arc, Mutex, Weak};

use impasto::os::{NativeChannel, NativeEventChannel};

static ACTIVE: Mutex<Weak<NativeChannel>> = Mutex::new(Weak::new());
static ACTIVE_EVENTS: Mutex<Option<NativeEventChannel>> = Mutex::new(None);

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

thread_local! { static APPKIT_CALLBACKS: Cell<Option<Callbacks>> = const { Cell::new(None) }; }

pub(crate) fn accessibility_view(
    id: u64,
) -> Option<objc2::rc::Retained<objc2::runtime::AnyObject>> {
    let callbacks = APPKIT_CALLBACKS.get()?;
    let view = callbacks.accessibility_view?(callbacks.context, id);
    // SAFETY: the host lends a live NSView on the AppKit thread.
    unsafe { objc2::rc::Retained::retain(view.cast()) }
}

pub(crate) struct Host {
    legacy_open: Option<crate::OpenUrl>,
    closed: Rc<Cell<bool>>,
    callbacks: Option<Callbacks>,
    channel: Option<Arc<NativeChannel>>,
    events: Option<NativeEventChannel>,
}

impl Host {
    pub(crate) fn new(legacy_open: Option<crate::OpenUrl>, callbacks: Option<Callbacks>) -> Self {
        APPKIT_CALLBACKS.set(callbacks);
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
            *ACTIVE.lock().unwrap_or_else(|error| error.into_inner()) = Arc::downgrade(&channel);
            Some(channel)
        });
        let events = channel
            .as_deref()
            .map(|native| NativeEventChannel::new(native.clone()));
        *ACTIVE_EVENTS
            .lock()
            .unwrap_or_else(|error| error.into_inner()) = events.clone();
        Self {
            legacy_open,
            closed: Rc::default(),
            callbacks,
            channel,
            events,
        }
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
        if let Some(channel) = self.channel.take() {
            channel.close();
            *ACTIVE.lock().unwrap_or_else(|error| error.into_inner()) = Weak::new();
        }
        if let Some(events) = self.events.take() {
            events.close();
            *ACTIVE_EVENTS
                .lock()
                .unwrap_or_else(|error| error.into_inner()) = None;
        }
        APPKIT_CALLBACKS.set(None);
        ACTIVE_WINDOW
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take();
    }
}

#[unsafe(no_mangle)]
unsafe extern "C" fn impasto_macos_service_event(
    topic: *const c_char,
    payload: *const c_char,
) -> bool {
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
    let events = ACTIVE_EVENTS
        .lock()
        .unwrap_or_else(|error| error.into_inner())
        .clone();
    events.is_some_and(|events| events.emit(topic, payload))
}

impl Drop for Host {
    fn drop(&mut self) {
        self.close_channels();
        if let Some(callbacks) = self.callbacks.take()
            && let Some(closed) = callbacks.closed
        {
            closed(callbacks.context);
        }
    }
}

fn active() -> Option<Arc<NativeChannel>> {
    ACTIVE
        .lock()
        .unwrap_or_else(|error| error.into_inner())
        .upgrade()
}

#[unsafe(no_mangle)]
extern "C" fn impasto_macos_service_pending(id: u64) -> bool {
    active().is_some_and(|channel| channel.contains(id))
}

#[unsafe(no_mangle)]
unsafe extern "C" fn impasto_macos_service_result(
    id: u64,
    status: u32,
    payload: *const c_char,
) -> bool {
    let Some(channel) = active() else {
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
}

static ACTIVE_WINDOW: Mutex<Option<embedder::Poster>> = Mutex::new(None);

pub(crate) fn attach_window(poster: embedder::Poster) {
    *ACTIVE_WINDOW.lock().unwrap_or_else(|e| e.into_inner()) = Some(poster);
}

#[unsafe(no_mangle)]
extern "C" fn impasto_macos_invalidate() {
    post_window(embedder::Command::Invalidate);
}

fn post_window(command: embedder::Command) -> bool {
    let poster = ACTIVE_WINDOW
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone();
    poster.is_some_and(|poster| {
        poster.post(command);
        true
    })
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
}

#[unsafe(no_mangle)]
unsafe extern "C" fn impasto_macos_texture_unregister(name: *const c_char) {
    // SAFETY: Swift lends the name for this call.
    if let Some(source) = unsafe { texture_source(name) } {
        post_window(embedder::Command::ExternalGpuTexture {
            source,
            frame: None,
        });
    }
}

#[unsafe(no_mangle)]
unsafe extern "C" fn impasto_macos_texture_geometry(name: *const c_char, bits: u32, aspect: f32) {
    // SAFETY: Swift lends the name for this call.
    let source = unsafe { texture_source(name) };
    if let (Some(source), Some(transform)) = (source, impasto::SurfaceTransform::from_bits(bits)) {
        post_window(embedder::Command::ExternalTextureGeometry {
            source,
            geometry: impasto::FrameGeometry {
                transform,
                pixel_aspect_ratio: aspect,
            },
        });
    }
}

#[unsafe(no_mangle)]
extern "C" fn impasto_macos_texture_rejected() {
    post_window(embedder::Command::ExternalTextureRejected);
}
