//! Shared Core Animation overlay compositor state machine for Apple hosts (iOS & macOS).

use std::ptr::with_exposed_provenance_mut;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use crate::types::raster::{PixelSize, Status};

use crate::NativePtr;

/// Maximum number of interleaved overlay `CAMetalLayer` slices per window.
pub const MAX_OVERLAYS: usize = 12;

/// Retained Core Animation layer handle released via its platform main-thread callback.
pub struct RetainedLayer {
    address: usize,
    release: fn(usize),
}

impl RetainedLayer {
    /// Wraps a retained raw layer pointer address with its platform main-thread releaser.
    ///
    /// # Safety
    /// `address` must come from a retained `CAMetalLayer` pointer (`expose_provenance`) that
    /// `release` balances by releasing exactly one retain on the platform main thread.
    #[expect(
        unsafe_code,
        reason = "stores an ObjC retained pointer address paired with its main-thread release callback"
    )]
    pub unsafe fn from_raw(address: usize, release: fn(usize)) -> Self {
        Self { address, release }
    }

    pub fn ptr(&self) -> NativePtr {
        NativePtr(with_exposed_provenance_mut(self.address))
    }

    pub fn raw_ptr<T>(&self) -> *mut T {
        with_exposed_provenance_mut(self.address)
    }
}

impl Drop for RetainedLayer {
    fn drop(&mut self) {
        (self.release)(self.address);
    }
}

/// Overlay layers acquired for a composed frame, plus whether the frame resets back to uncomposed.
pub struct Targets {
    pub layers: Vec<Arc<RetainedLayer>>,
    pub resets: bool,
}

/// Result of finishing a pending composed frame transaction.
#[derive(Clone, Copy, Debug)]
pub struct FrameAck {
    pub first_submitted: bool,
    pub submitted: bool,
    pub elapsed: Duration,
}

/// Validates a newly acquired `CAMetalDrawable` against the expected pixel dimensions.
pub fn acquire_drawable<D>(
    pixels: PixelSize,
    acquire_next: impl FnOnce() -> Option<(D, usize, usize)>,
) -> Result<D, Status> {
    let (drawable, width, height) = acquire_next().ok_or(Status::AcquireMiss)?;
    if width != pixels.width as usize || height != pixels.height as usize {
        return Err(Status::AcquireMiss);
    }
    Ok(drawable)
}

struct Frame {
    serial: u64,
    resets: bool,
    drawables: Vec<usize>,
    published_at: Instant,
    release: fn(Vec<usize>),
}

impl Drop for Frame {
    fn drop(&mut self) {
        let drawables = std::mem::take(&mut self.drawables);
        if !drawables.is_empty() {
            (self.release)(drawables);
        }
    }
}

#[derive(Default)]
struct State {
    surface: u64,
    configured: bool,
    requested: Option<usize>,
    layers: Vec<Arc<RetainedLayer>>,
    frame: Option<Frame>,
    serial: u64,
    submitted: bool,
    closed: bool,
}

/// Shared Core Animation overlay compositor state machine used by iOS and macOS hosts.
pub struct AppleCompositor {
    state: Mutex<State>,
    release_drawables: fn(Vec<usize>),
}

impl AppleCompositor {
    pub fn new(release_drawables: fn(Vec<usize>)) -> Arc<Self> {
        Arc::new(Self {
            state: Mutex::default(),
            release_drawables,
        })
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Resets compositor state for a new surface generation, dropping old resources outside the lock.
    pub fn reset(&self, surface: u64) {
        let (old_layers, old_frame) = {
            let mut state = self.lock();
            let old_layers = std::mem::take(&mut state.layers);
            let old_frame = state.frame.take();
            let serial = state.serial;
            *state = State {
                surface,
                serial,
                ..State::default()
            };
            (old_layers, old_frame)
        };
        drop(old_frame);
        drop(old_layers);
    }

    /// Permanently closes the compositor, dropping pending frame and overlay layers outside the lock.
    pub fn close(&self) {
        let (old_layers, old_frame) = {
            let mut state = self.lock();
            state.closed = true;
            state.requested = None;
            (std::mem::take(&mut state.layers), state.frame.take())
        };
        drop(old_frame);
        drop(old_layers);
    }

    /// Clears overlay layers and pending frame for `surface` (e.g. on device recovery).
    pub fn refresh_layers(&self, surface: u64) {
        let (old_layers, old_frame) = {
            let mut state = self.lock();
            if state.surface != surface {
                return;
            }
            state.requested = None;
            (std::mem::take(&mut state.layers), state.frame.take())
        };
        drop(old_frame);
        drop(old_layers);
    }

    pub fn configured(&self, surface: u64) -> bool {
        let state = self.lock();
        !state.closed && state.surface == surface && state.configured
    }

    pub fn is_request_current(&self, surface: u64, count: usize) -> bool {
        let state = self.lock();
        !state.closed && state.surface == surface && state.requested == Some(count)
    }

    pub fn clear_requested_if(&self, surface: u64, count: usize) -> bool {
        let mut state = self.lock();
        if state.surface == surface && state.requested == Some(count) {
            state.requested = None;
            true
        } else {
            false
        }
    }

    pub fn is_frame_pending(&self, surface: u64, serial: u64) -> bool {
        let state = self.lock();
        !state.closed
            && state.surface == surface
            && state
                .frame
                .as_ref()
                .is_some_and(|frame| frame.serial == serial)
    }

    /// Returns overlay targets ready for encoding, or invokes `request_layers` when more are needed.
    pub fn targets(
        &self,
        surface: u64,
        count: usize,
        request_layers: impl FnOnce(usize),
    ) -> Result<Option<Targets>, Status> {
        let mut state = self.lock();
        if state.closed || state.surface != surface || state.frame.is_some() {
            return Err(Status::AcquireMiss);
        }
        if count == 0 {
            return Ok(state.configured.then(|| Targets {
                layers: Vec::new(),
                resets: true,
            }));
        }
        if count > MAX_OVERLAYS {
            return Err(Status::BadScene);
        }
        if state.layers.len() >= count {
            return Ok(Some(Targets {
                layers: state.layers[..count].to_vec(),
                resets: false,
            }));
        }
        if state.requested != Some(count) {
            state.requested = Some(count);
            drop(state);
            request_layers(count);
        }
        Err(Status::AcquireMiss)
    }

    /// Publishes an encoded multi-slice frame to the platform transaction callback.
    /// Always releases `drawables` via the configured callback if publication fails early.
    pub fn publish(
        &self,
        surface: u64,
        drawables: Vec<usize>,
        resets: bool,
        views: &[crate::types::PlatformViewPlacement],
        commit: impl FnOnce(u64, String) -> bool,
    ) -> Result<(), Status> {
        let mut frame = Frame {
            serial: 0,
            resets,
            drawables,
            published_at: Instant::now(),
            release: self.release_drawables,
        };
        let (serial, message) = {
            let mut state = self.lock();
            if state.closed || state.surface != surface || state.frame.is_some() {
                drop(state);
                drop(frame);
                return Err(Status::AcquireMiss);
            }
            let Some(serial) = state.serial.checked_add(1) else {
                drop(state);
                drop(frame);
                return Err(Status::BadScene);
            };
            state.serial = serial;
            frame.serial = serial;
            let message = serde_json::json!({
                "serial": serial,
                "resets": resets,
                "drawables": frame.drawables,
                "views": crate::platform_views_value(views),
            })
            .to_string();
            state.frame = Some(frame);
            (serial, message)
        };
        if !commit(serial, message) {
            let _ = self.finish_frame(surface, serial, false);
        }
        Ok(())
    }

    /// Installs newly created overlay layers for an active `targets()` request.
    pub fn install_layers(
        &self,
        surface: u64,
        count: usize,
        retain: impl FnOnce() -> Option<Vec<Arc<RetainedLayer>>>,
    ) -> bool {
        let old_layers = {
            let mut state = self.lock();
            if state.closed
                || state.surface != surface
                || state.requested != Some(count)
                || !(1..=MAX_OVERLAYS).contains(&count)
            {
                return false;
            }
            let Some(retained) = retain() else {
                return false;
            };
            let old_layers = std::mem::replace(&mut state.layers, retained);
            state.configured = true;
            state.requested = None;
            old_layers
        };
        drop(old_layers);
        true
    }

    /// Completes a pending frame transaction and releases its drawable leases outside the lock.
    pub fn finish_frame(&self, surface: u64, serial: u64, submitted: bool) -> Option<FrameAck> {
        let (frame, old_layers, first_submitted) = {
            let mut state = self.lock();
            if state.surface != surface
                || state
                    .frame
                    .as_ref()
                    .is_none_or(|frame| frame.serial != serial)
            {
                return None;
            }
            let frame = state.frame.take()?;
            let old_layers = if frame.resets && submitted {
                state.configured = false;
                std::mem::take(&mut state.layers)
            } else {
                Vec::new()
            };
            let first_submitted = submitted && !state.submitted;
            state.submitted |= submitted;
            (frame, old_layers, first_submitted)
        };
        let elapsed = frame.published_at.elapsed();
        drop(frame);
        drop(old_layers);
        Some(FrameAck {
            first_submitted,
            submitted,
            elapsed,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn noop_release_drawables(_: Vec<usize>) {}
    fn noop_release_layer(_: usize) {}

    #[expect(
        unsafe_code,
        reason = "constructs synthetic RetainedLayer handles for unit test"
    )]
    #[test]
    fn only_a_matching_successful_reset_ack_retires_layers() {
        let comp = AppleCompositor::new(noop_release_drawables);
        comp.reset(1);
        let mut requested = 0usize;
        assert!(matches!(
            comp.targets(1, 2, |n| requested = n),
            Err(Status::AcquireMiss)
        ));
        assert_eq!(requested, 2);
        assert!(comp.install_layers(1, 2, || {
            // SAFETY: test addresses paired with noop releaser.
            Some(vec![
                Arc::new(unsafe { RetainedLayer::from_raw(1, noop_release_layer) }),
                Arc::new(unsafe { RetainedLayer::from_raw(2, noop_release_layer) }),
            ])
        }));
        assert!(comp.configured(1));

        // Reset frame serial 1
        let targets = comp
            .targets(1, 0, |_| {})
            .expect("reset targets")
            .expect("configured");
        assert!(targets.resets);
        assert!(targets.layers.is_empty());
        comp.publish(1, vec![], true, &[], |_, _| true)
            .expect("publish reset");

        // Mismatched serial is ignored.
        assert!(comp.finish_frame(1, 999, true).is_none());
        assert!(comp.configured(1));

        // Failed ack keeps configured = true.
        let ack = comp.finish_frame(1, 1, false).expect("ack failed");
        assert!(!ack.submitted);
        assert!(comp.configured(1));

        // Successful ack clears configured and retires layers.
        comp.publish(1, vec![], true, &[], |_, _| true)
            .expect("publish reset 2");
        let ack = comp.finish_frame(1, 2, true).expect("ack succeeded");
        assert!(ack.submitted);
        assert!(ack.first_submitted);
        assert!(!comp.configured(1));
    }

    #[test]
    fn close_and_refresh_release_pending_frame() {
        let comp = AppleCompositor::new(noop_release_drawables);
        comp.reset(1);
        comp.publish(1, vec![], false, &[], |_, _| true)
            .expect("publish");
        assert!(comp.is_frame_pending(1, 1));
        comp.refresh_layers(1);
        assert!(!comp.is_frame_pending(1, 1));
        comp.close();
        assert!(matches!(
            comp.targets(1, 0, |_| {}),
            Err(Status::AcquireMiss)
        ));
    }
}
