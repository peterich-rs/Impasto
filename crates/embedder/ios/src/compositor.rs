use std::ptr::with_exposed_provenance_mut;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Instant;

use dispatch2::DispatchQueue;
use embedder::{Command, Link};
use objc2::rc::Retained;
use objc2::runtime::ProtocolObject;
use objc2_quartz_core::CAMetalDrawable;
use raster::Status;

use crate::events::{Event, Events};
use crate::surface::RetainedLayer;

pub(crate) const MAX_OVERLAYS: usize = 12;

type Drawable = ProtocolObject<dyn CAMetalDrawable>;

#[derive(Default)]
pub(crate) struct Compositor {
    state: Mutex<State>,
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
}

struct Frame {
    serial: u64,
    resets: bool,
    drawables: Vec<usize>,
    published_at: Instant,
}

impl Drop for Frame {
    fn drop(&mut self) {
        let drawables = std::mem::take(&mut self.drawables);
        DispatchQueue::main().exec_async(move || {
            for address in drawables {
                // SAFETY: Frame owns one retain of each drawable. UIKit borrows them until ack.
                drop(unsafe {
                    Retained::<Drawable>::from_raw(with_exposed_provenance_mut(address))
                });
            }
        });
    }
}

pub(crate) struct Targets {
    pub(crate) layers: Vec<Arc<RetainedLayer>>,
    pub(crate) resets: bool,
}

impl Compositor {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    pub(crate) fn reset(&self, surface: u64) {
        let mut state = self.lock();
        *state = State {
            surface,
            serial: state.serial,
            ..State::default()
        };
    }

    pub(crate) fn refresh_layers(&self, surface: u64) {
        let mut state = self.lock();
        if state.surface == surface {
            state.layers.clear();
            state.frame = None;
            state.requested = None;
        }
    }

    pub(crate) fn configured(&self, surface: u64) -> bool {
        let state = self.lock();
        state.surface == surface && state.configured
    }

    pub(crate) fn targets(
        &self,
        surface: u64,
        count: usize,
        events: &Events,
    ) -> Result<Option<Targets>, Status> {
        let mut state = self.lock();
        if state.surface != surface || state.frame.is_some() {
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
            events.send(
                Event::CompositorLayers,
                surface,
                Some(&serde_json::json!({"count": count}).to_string()),
            );
        }
        Err(Status::AcquireMiss)
    }

    pub(crate) fn publish(
        &self,
        surface: u64,
        drawables: Vec<Retained<Drawable>>,
        resets: bool,
        views: &[engine::scene::PlatformViewPlacement],
        events: &Events,
    ) -> Result<(), Status> {
        let mut state = self.lock();
        if state.surface != surface || state.frame.is_some() {
            return Err(Status::AcquireMiss);
        }
        state.serial = state.serial.wrapping_add(1);
        let frame = Frame {
            serial: state.serial,
            resets,
            published_at: Instant::now(),
            drawables: drawables
                .into_iter()
                .map(|drawable| Retained::into_raw(drawable).expose_provenance())
                .collect(),
        };
        let message = serde_json::json!({
            "serial": frame.serial, "resets": resets, "drawables": frame.drawables,
            "views": embedder::platform_views_value(views),
        })
        .to_string();
        let serial = frame.serial;
        state.frame = Some(frame);
        tracing::event!(name: "uikit_publish", target: "impasto::render", tracing::Level::DEBUG,
            trace_event = true, surface, serial);
        events.send(Event::ComposedFrame, surface, Some(&message));
        drop(state);
        Ok(())
    }

    pub(crate) fn install_layers(
        &self,
        surface: u64,
        count: usize,
        retain: impl FnOnce() -> Option<Vec<Arc<RetainedLayer>>>,
    ) -> bool {
        let mut state = self.lock();
        if state.surface != surface || state.requested != Some(count) {
            return false;
        }
        let Some(retained) = retain() else {
            return false;
        };
        state.layers = retained;
        state.configured = true;
        state.requested = None;
        true
    }

    pub(crate) fn finish_frame(
        &self,
        surface: u64,
        serial: u64,
        submitted: bool,
        events: &Events,
        link: &Link,
    ) {
        let mut state = self.lock();
        if state.surface != surface
            || state
                .frame
                .as_ref()
                .is_none_or(|frame| frame.serial != serial)
        {
            return;
        }
        let Some(frame) = state.frame.take() else {
            return;
        };
        if frame.resets && submitted {
            state.configured = false;
            state.layers.clear();
        }
        let first = submitted && !state.submitted;
        state.submitted |= submitted;
        drop(state);
        let ack_us = u64::try_from(frame.published_at.elapsed().as_micros()).unwrap_or(u64::MAX);
        tracing::event!(name: "uikit_ack", target: "impasto::platform", tracing::Level::DEBUG,
        trace_event = true, surface, serial, ack_us, submitted);
        drop(frame);
        if first {
            events.send(Event::FrameSubmitted, surface, None);
        }
        if !submitted {
            link.post(Command::Invalidate);
        }
    }
}
