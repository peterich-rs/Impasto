//! Owns drawable leases between Raster submission and the AppKit transaction.

use std::ffi::{CString, c_char, c_void};
use std::ptr::with_exposed_provenance_mut;
use std::sync::{Arc, Mutex, MutexGuard};

use crate::types::{PixelSize, Status};
use crate::{AppleCompositor, MAX_OVERLAYS, Poster, RetainedLayer, acquire_drawable, ffi_guard};
use objc2::rc::Retained;
use objc2::runtime::ProtocolObject;
use objc2_metal::MTLTexture;
use objc2_quartz_core::{CAMetalDrawable, CAMetalLayer};

type LayersCallback = extern "C" fn(*mut c_void, usize) -> bool;
type FrameCallback = extern "C" fn(*mut c_void, *const c_char) -> bool;
type Drawable = ProtocolObject<dyn CAMetalDrawable>;

const MACOS_SURFACE_ID: u64 = 1;

fn release_layer_on_main(address: usize) {
    crate::macos::app::dispatch_main(Box::new(move || {
        // SAFETY: balances the retain obtained while the host lent the layer.
        drop(unsafe { Retained::<CAMetalLayer>::from_raw(with_exposed_provenance_mut(address)) });
    }));
}

fn release_drawables_on_main(addresses: Vec<usize>) {
    crate::macos::app::on_main(Box::new(move || {
        for address in addresses {
            // SAFETY: publication transferred one retain of each CAMetalDrawable.
            drop(unsafe { Retained::<Drawable>::from_raw(with_exposed_provenance_mut(address)) });
        }
    }));
}

/// Retains one `CAMetalLayer` pointer whose release is dispatched onto the AppKit main queue.
///
/// # Safety
/// The caller must keep `layer` live until this retain completes.
pub(super) unsafe fn retain_layer(layer: *mut CAMetalLayer) -> Option<RetainedLayer> {
    // SAFETY: the caller guarantees a live CAMetalLayer.
    let retained = unsafe { Retained::retain(layer) }?;
    let address = Retained::into_raw(retained).expose_provenance();
    // SAFETY: `release_layer_on_main` balances the single retain stored in `address`.
    Some(unsafe { RetainedLayer::from_raw(address, release_layer_on_main) })
}

pub(super) struct Compositor {
    context: usize,
    layers: LayersCallback,
    commit: FrameCallback,
    inner: Arc<AppleCompositor>,
    poster: Mutex<Option<Poster>>,
}

impl Compositor {
    pub(super) fn new(context: usize, layers: LayersCallback, commit: FrameCallback) -> Arc<Self> {
        let inner = AppleCompositor::new(release_drawables_on_main);
        inner.reset(MACOS_SURFACE_ID);
        Arc::new(Self {
            context,
            layers,
            commit,
            inner,
            poster: Mutex::default(),
        })
    }

    fn poster(&self) -> MutexGuard<'_, Option<Poster>> {
        self.poster
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    pub(super) fn attach(&self, poster: Poster) {
        let previous = self.poster().replace(poster);
        drop(previous);
    }

    pub(super) fn close(&self) {
        self.inner.close();
        let previous = self.poster().take();
        drop(previous);
    }

    pub(super) fn recover(&self) {
        self.inner.refresh_layers(MACOS_SURFACE_ID);
    }

    pub(super) fn targets(
        self: &Arc<Self>,
        count: usize,
    ) -> Result<Option<Vec<Arc<RetainedLayer>>>, Status> {
        let this = Arc::clone(self);
        self.inner
            .targets(MACOS_SURFACE_ID, count, move |requested_count| {
                crate::macos::app::dispatch_main(Box::new(move || {
                    if !this
                        .inner
                        .is_request_current(MACOS_SURFACE_ID, requested_count)
                    {
                        return;
                    }
                    if !(this.layers)(with_exposed_provenance_mut(this.context), requested_count)
                        && this
                            .inner
                            .clear_requested_if(MACOS_SURFACE_ID, requested_count)
                        && let Some(poster) = this.poster().clone()
                    {
                        poster.post(crate::PlatformCommand::Invalidate);
                    }
                }));
            })
            .map(|opt| opt.map(|targets| targets.layers))
    }

    pub(super) fn publish(
        self: &Arc<Self>,
        drawables: Vec<Retained<Drawable>>,
        views: &[crate::types::PlatformViewPlacement],
    ) -> Result<(), Status> {
        let resets = views.is_empty();
        let addresses = drawables
            .into_iter()
            .map(|drawable| Retained::into_raw(drawable).expose_provenance())
            .collect();
        let this = Arc::clone(self);
        self.inner.publish(
            MACOS_SURFACE_ID,
            addresses,
            resets,
            views,
            move |serial, json| {
                let Ok(cstring) = CString::new(json) else {
                    return false;
                };
                crate::macos::app::dispatch_main(Box::new(move || {
                    if !this.inner.is_frame_pending(MACOS_SURFACE_ID, serial) {
                        return;
                    }
                    if !(this.commit)(with_exposed_provenance_mut(this.context), cstring.as_ptr()) {
                        this.ack(serial, false);
                    }
                }));
                true
            },
        )
    }

    pub(super) fn install_layers(&self, layers: *const *mut c_void, count: usize) -> bool {
        if !(1..=MAX_OVERLAYS).contains(&count) || layers.is_null() {
            return false;
        }
        let installed = self.inner.install_layers(MACOS_SURFACE_ID, count, || {
            // SAFETY: the Swift host lends the layer array for this main-thread call.
            let pointers = unsafe { std::slice::from_raw_parts(layers, count) };
            pointers
                .iter()
                .map(|p| {
                    // SAFETY: each pointer names a live CAMetalLayer retained by the Swift registry.
                    unsafe { retain_layer(p.cast::<CAMetalLayer>()) }.map(Arc::new)
                })
                .collect::<Option<Vec<_>>>()
        });
        if installed && let Some(poster) = self.poster().clone() {
            poster.post(crate::PlatformCommand::Invalidate);
        }
        installed
    }

    pub(super) fn ack(&self, serial: u64, ok: bool) {
        if let Some(ack) = self.inner.finish_frame(MACOS_SURFACE_ID, serial, ok)
            && !ack.submitted
            && let Some(poster) = self.poster().clone()
        {
            poster.post(crate::PlatformCommand::Invalidate);
        }
    }

    #[cfg(test)]
    pub(super) fn is_configured(&self) -> bool {
        self.inner.configured(MACOS_SURFACE_ID)
    }

    #[cfg(test)]
    pub(super) fn is_frame_pending(&self, serial: u64) -> bool {
        self.inner.is_frame_pending(MACOS_SURFACE_ID, serial)
    }

    #[cfg(test)]
    pub(super) fn publish_test_frame(&self, resets: bool) -> Result<(), Status> {
        self.inner
            .publish(MACOS_SURFACE_ID, Vec::new(), resets, &[], |_, _| true)
    }
}

#[unsafe(no_mangle)]
unsafe extern "C" fn impasto_macos_compositor_layers(
    host_id: u64,
    layers: *const *mut c_void,
    count: usize,
) -> bool {
    ffi_guard(|| {
        let Some(host) = crate::macos::native::compositor_for_host(host_id) else {
            return false;
        };
        host.install_layers(layers, count)
    })
}

#[unsafe(no_mangle)]
pub(crate) extern "C" fn impasto_macos_compositor_ack(host_id: u64, serial: u64, ok: bool) {
    ffi_guard(|| {
        if let Some(host) = crate::macos::native::compositor_for_host(host_id) {
            host.ack(serial, ok);
        }
    });
}

/// Caller retains the layer until this function returns.
pub(super) unsafe fn acquire(
    layer: *mut CAMetalLayer,
    pixels: PixelSize,
) -> Result<Retained<Drawable>, Status> {
    acquire_drawable(pixels, || {
        // SAFETY: the caller holds either the surface lease or the overlay layer Arc.
        let layer = unsafe { &*layer };
        layer.setAllowsNextDrawableTimeout(true);
        let drawable = layer.nextDrawable()?;
        let texture = drawable.texture();
        let width = texture.width();
        let height = texture.height();
        Some((drawable, width, height))
    })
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
        let _ = host.inner.targets(MACOS_SURFACE_ID, 1, |_| {});
        assert!(host.inner.install_layers(MACOS_SURFACE_ID, 1, || {
            fn noop(_: usize) {}
            // SAFETY: synthetic test handle with noop releaser.
            Some(vec![Arc::new(unsafe { RetainedLayer::from_raw(1, noop) })])
        }));
        assert!(host.is_configured());
        host.publish_test_frame(true).expect("publish reset 1");
        host.ack(99, true);
        assert!(host.is_frame_pending(1));
        host.ack(1, false);
        assert!(host.is_configured());
        host.publish_test_frame(true).expect("publish reset 2");
        host.ack(2, true);
        assert!(!host.is_frame_pending(2));
        assert!(!host.is_configured());
    }

    #[test]
    fn close_and_recover_release_lock_before_dropping_state() {
        let host = Compositor::new(0, no_layers, no_commit);
        host.publish_test_frame(false).expect("publish");
        assert!(host.is_frame_pending(1));
        host.recover();
        assert!(!host.is_frame_pending(1));
        host.close();
        assert!(host.publish_test_frame(false).is_err());
    }
}
