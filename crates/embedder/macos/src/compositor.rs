//! Owns drawable leases between Raster submission and the AppKit transaction.
use std::cell::RefCell;
use std::ffi::{CString, c_char, c_void};
use std::ptr::with_exposed_provenance_mut;
use std::sync::{Arc, Mutex, MutexGuard, Weak};

use embedder::{Command, Poster};
use objc2::rc::Retained;
use objc2::runtime::ProtocolObject;
use objc2_metal::MTLTexture;
use objc2_quartz_core::{CAMetalDrawable, CAMetalLayer};
use raster::{PixelSize, Status};

type LayersCallback = extern "C" fn(*mut c_void, usize) -> bool;
type FrameCallback = extern "C" fn(*mut c_void, *const c_char) -> bool;
type Drawable = ProtocolObject<dyn CAMetalDrawable>;

/// Owns one ObjC retain, released on the AppKit queue.
pub(super) struct Layer(usize);
impl Drop for Layer {
    fn drop(&mut self) {
        let address = self.0;
        crate::app::dispatch_main(Box::new(move || {
            // SAFETY: this balances the retain obtained while the host lent the layer.
            drop(unsafe {
                Retained::<CAMetalLayer>::from_raw(with_exposed_provenance_mut(address))
            });
        }));
    }
}
impl Layer {
    /// # Safety
    /// The caller must keep the layer live until the retain completes.
    pub(super) unsafe fn retain(layer: *mut CAMetalLayer) -> Option<Self> {
        // SAFETY: the caller guarantees a live CAMetalLayer.
        unsafe { Retained::retain(layer) }
            .map(|layer| Self(Retained::into_raw(layer).expose_provenance()))
    }

    pub(super) fn ptr(&self) -> *mut CAMetalLayer {
        with_exposed_provenance_mut(self.0)
    }
}

thread_local! {
    static ACTIVE: RefCell<Weak<Compositor>> = const { RefCell::new(Weak::new()) };
}

struct Frame {
    serial: u64,
    resets: bool,
    addresses: Vec<usize>,
}

impl Drop for Frame {
    fn drop(&mut self) {
        let addresses = std::mem::take(&mut self.addresses);
        crate::app::on_main(Box::new(move || {
            for address in addresses {
                // SAFETY: publication transferred one retain of each CAMetalDrawable.
                drop(unsafe {
                    Retained::<Drawable>::from_raw(with_exposed_provenance_mut(address))
                });
            }
        }));
    }
}

#[derive(Default)]
struct State {
    layers: Vec<Arc<Layer>>,
    requested: Option<usize>,
    configured: bool,
    serial: u64,
    pending: Option<Arc<Frame>>,
    poster: Option<Poster>,
    closed: bool,
}
pub(super) struct Compositor {
    context: usize,
    layers: LayersCallback,
    commit: FrameCallback,
    state: Mutex<State>,
}

impl Compositor {
    pub(super) fn new(context: usize, layers: LayersCallback, commit: FrameCallback) -> Arc<Self> {
        Arc::new(Self {
            context,
            layers,
            commit,
            state: Mutex::default(),
        })
    }
    fn state(&self) -> MutexGuard<'_, State> {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
    pub(super) fn attach(self: &Arc<Self>, poster: Poster) {
        ACTIVE.with_borrow_mut(|active| *active = Arc::downgrade(self));
        let previous = self.state().poster.replace(poster);
        drop(previous);
    }
    pub(super) fn close(&self) {
        let (pending, poster, layers) = {
            let mut state = self.state();
            state.closed = true;
            let pending = state.pending.take();
            let poster = state.poster.take();
            let layers = std::mem::take(&mut state.layers);
            (pending, poster, layers)
        };
        ACTIVE.with_borrow_mut(|active| *active = Weak::new());
        drop(pending);
        drop(poster);
        drop(layers);
    }
    pub(super) fn recover(&self) {
        let (layers, pending) = {
            let mut state = self.state();
            state.requested = None;
            (std::mem::take(&mut state.layers), state.pending.take())
        };
        drop(layers);
        drop(pending);
    }
    pub(super) fn targets(
        self: &Arc<Self>,
        count: usize,
    ) -> Result<Option<Vec<Arc<Layer>>>, Status> {
        let mut state = self.state();
        if state.closed || state.pending.is_some() {
            return Err(Status::AcquireMiss);
        }
        if count == 0 {
            return Ok(state.configured.then(Vec::new));
        }
        if count > 12 {
            return Err(Status::BadScene);
        }
        if state.layers.len() >= count {
            return Ok(Some(state.layers[..count].to_vec()));
        }
        if state.requested != Some(count) {
            state.requested = Some(count);
            drop(state);
            let this = Arc::clone(self);
            crate::app::dispatch_main(Box::new(move || {
                {
                    let state = this.state();
                    if state.closed || state.requested != Some(count) {
                        return;
                    }
                }
                if !(this.layers)(with_exposed_provenance_mut(this.context), count) {
                    let poster = {
                        let mut state = this.state();
                        if state.requested == Some(count) {
                            state.requested = None;
                            state.poster.clone()
                        } else {
                            None
                        }
                    };
                    if let Some(poster) = poster {
                        poster.post(Command::Invalidate);
                    }
                }
            }));
        }
        Err(Status::AcquireMiss)
    }

    pub(super) fn publish(
        self: &Arc<Self>,
        drawables: Vec<Retained<Drawable>>,
        views: &[engine::scene::PlatformViewPlacement],
    ) -> Result<(), Status> {
        let resets = views.is_empty();
        let mut state = self.state();
        if state.closed || state.pending.is_some() {
            return Err(Status::AcquireMiss);
        }
        state.serial = state.serial.checked_add(1).ok_or(Status::BadScene)?;
        let serial = state.serial;
        let frame = Arc::new(Frame {
            serial,
            resets,
            addresses: drawables
                .into_iter()
                .map(|drawable| Retained::into_raw(drawable).expose_provenance())
                .collect(),
        });
        let json = CString::new(serde_json::json!({
            "serial":serial, "drawables":frame.addresses, "views": embedder::platform_views_value(views), "resets":resets,
        }).to_string()).map_err(|_| Status::BadScene)?;
        state.pending = Some(Arc::clone(&frame));
        drop(state);
        let this = Arc::clone(self);
        crate::app::dispatch_main(Box::new(move || {
            {
                let state = this.state();
                if state.closed
                    || state
                        .pending
                        .as_ref()
                        .is_none_or(|pending| !Arc::ptr_eq(pending, &frame))
                {
                    return;
                }
            }
            if !(this.commit)(with_exposed_provenance_mut(this.context), json.as_ptr()) {
                this.ack(serial, false);
            }
        }));
        Ok(())
    }
    fn ack(&self, serial: u64, ok: bool) {
        let (frame, layers, poster) = {
            let mut state = self.state();
            if state
                .pending
                .as_ref()
                .is_none_or(|frame| frame.serial != serial)
            {
                return;
            }
            let frame = state.pending.take();
            let layers = if frame.as_ref().is_some_and(|frame| frame.resets) && ok {
                state.configured = false;
                std::mem::take(&mut state.layers)
            } else {
                Vec::new()
            };
            let poster = (!ok).then(|| state.poster.clone()).flatten();
            (frame, layers, poster)
        };
        drop(frame);
        drop(layers);
        if let Some(poster) = poster {
            poster.post(Command::Invalidate);
        }
    }
}

fn ffi_guard<T: Default>(work: impl FnOnce() -> T) -> T {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(work)).unwrap_or_default()
}

#[unsafe(no_mangle)]
unsafe extern "C" fn impasto_macos_compositor_layers(
    layers: *const *mut c_void,
    count: usize,
) -> bool {
    ffi_guard(|| {
        let Some(host) = ACTIVE.with_borrow(Weak::upgrade) else {
            return false;
        };
        let (old_layers, poster) = {
            let mut state = host.state();
            if state.closed
                || state.requested != Some(count)
                || !(1..=12).contains(&count)
                || layers.is_null()
            {
                return false;
            }
            // SAFETY: the Swift host lends the layer array for this main-thread call.
            let pointers = unsafe { std::slice::from_raw_parts(layers, count) };
            let retained = pointers
                .iter()
                .map(|p| {
                    // SAFETY: each pointer names a live CAMetalLayer retained by the Swift registry.
                    unsafe { Layer::retain(p.cast::<CAMetalLayer>()) }.map(Arc::new)
                })
                .collect::<Option<Vec<_>>>();
            let Some(new_layers) = retained else {
                return false;
            };
            let old_layers = std::mem::replace(&mut state.layers, new_layers);
            state.configured = true;
            state.requested = None;
            (old_layers, state.poster.clone())
        };
        drop(old_layers);
        if let Some(poster) = poster {
            poster.post(Command::Invalidate);
        }
        true
    })
}

#[unsafe(no_mangle)]
extern "C" fn impasto_macos_compositor_ack(serial: u64, ok: bool) {
    ffi_guard(|| {
        if let Some(host) = ACTIVE.with_borrow(Weak::upgrade) {
            host.ack(serial, ok);
        }
    });
}

/// Caller retains the layer until this function returns.
pub(super) unsafe fn acquire(
    layer: *mut CAMetalLayer,
    pixels: PixelSize,
) -> Result<Retained<Drawable>, Status> {
    // SAFETY: the caller holds either the surface lease or the overlay layer Arc.
    let layer = unsafe { &*layer };
    layer.setAllowsNextDrawableTimeout(true);
    let drawable = layer.nextDrawable().ok_or(Status::AcquireMiss)?;
    let texture = drawable.texture();
    if texture.width() != pixels.width as usize || texture.height() != pixels.height as usize {
        return Err(Status::AcquireMiss);
    }
    Ok(drawable)
}

#[cfg(test)]
mod tests {
    use super::*;

    extern "C" fn no_layers(_: *mut c_void, _: usize) -> bool {
        false
    }
    extern "C" fn no_commit(_: *mut c_void, _: *const c_char) -> bool {
        false
    }

    #[test]
    fn only_a_matching_successful_reset_ack_retires_layers() {
        let host = Compositor::new(0, no_layers, no_commit);
        let reset = |serial| {
            Arc::new(Frame {
                serial,
                resets: true,
                addresses: vec![],
            })
        };
        {
            let mut state = host.state();
            state.configured = true;
            state.pending = Some(reset(8));
        }
        host.ack(7, true);
        assert_eq!(
            host.state().pending.as_ref().map(|frame| frame.serial),
            Some(8)
        );
        host.ack(8, false);
        assert!(host.state().configured);
        host.state().pending = Some(reset(9));
        host.ack(9, true);
        assert!(host.state().pending.is_none());
        assert!(!host.state().configured);
    }

    #[test]
    fn close_and_recover_release_lock_before_dropping_state() {
        let host = Compositor::new(0, no_layers, no_commit);
        host.state().pending = Some(Arc::new(Frame {
            serial: 1,
            resets: false,
            addresses: vec![],
        }));
        host.recover();
        assert!(host.state().pending.is_none());
        host.close();
        assert!(host.state().closed);
    }
}
