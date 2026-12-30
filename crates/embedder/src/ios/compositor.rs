use std::ptr::with_exposed_provenance_mut;
use std::sync::Arc;

use crate::apple_compositor::Targets;
use crate::types::Status;
use crate::{AppleCompositor, PlatformCommand, RetainedLayer, SurfaceHandle};
use dispatch2::DispatchQueue;
use objc2::rc::Retained;
use objc2::runtime::ProtocolObject;
use objc2_quartz_core::CAMetalDrawable;

use crate::ios::events::{Event, Events};

pub(crate) use crate::MAX_OVERLAYS;

type Drawable = ProtocolObject<dyn CAMetalDrawable>;

fn release_drawables_on_main(addresses: Vec<usize>) {
    DispatchQueue::main().exec_async(move || {
        for address in addresses {
            // SAFETY: Frame owns one retain of each drawable. UIKit borrows them until ack.
            drop(unsafe { Retained::<Drawable>::from_raw(with_exposed_provenance_mut(address)) });
        }
    });
}

pub(crate) struct Compositor {
    inner: Arc<AppleCompositor>,
}

impl Default for Compositor {
    fn default() -> Self {
        Self {
            inner: AppleCompositor::new(release_drawables_on_main),
        }
    }
}

impl Compositor {
    pub(crate) fn reset(&self, surface: u64) {
        self.inner.reset(surface);
    }

    pub(crate) fn refresh_layers(&self, surface: u64) {
        self.inner.refresh_layers(surface);
    }

    pub(crate) fn configured(&self, surface: u64) -> bool {
        self.inner.configured(surface)
    }

    pub(crate) fn targets(
        &self,
        surface: u64,
        count: usize,
        events: &Events,
    ) -> Result<Option<Targets>, Status> {
        self.inner.targets(surface, count, |requested_count| {
            events.send(
                Event::CompositorLayers,
                surface,
                Some(&serde_json::json!({"count": requested_count}).to_string()),
            );
        })
    }

    pub(crate) fn publish(
        &self,
        surface: u64,
        drawables: Vec<Retained<Drawable>>,
        resets: bool,
        views: &[crate::types::PlatformViewPlacement],
        events: &Events,
    ) -> Result<(), Status> {
        let addresses = drawables
            .into_iter()
            .map(|drawable| Retained::into_raw(drawable).expose_provenance())
            .collect();
        self.inner
            .publish(surface, addresses, resets, views, |serial, message| {
                tracing::event!(
                    name: "uikit_publish",
                    target: "impasto::render",
                    tracing::Level::DEBUG,
                    trace_event = true,
                    surface,
                    serial
                );
                events.send(Event::ComposedFrame, surface, Some(&message));
                true
            })
    }

    pub(crate) fn install_layers(
        &self,
        surface: u64,
        count: usize,
        retain: impl FnOnce() -> Option<Vec<Arc<RetainedLayer>>>,
    ) -> bool {
        self.inner.install_layers(surface, count, retain)
    }

    pub(crate) fn finish_frame(
        &self,
        surface: u64,
        serial: u64,
        submitted: bool,
        events: &Events,
        handle: &dyn SurfaceHandle,
    ) {
        let Some(ack) = self.inner.finish_frame(surface, serial, submitted) else {
            return;
        };
        let ack_us = u64::try_from(ack.elapsed.as_micros()).unwrap_or(u64::MAX);
        tracing::event!(
            name: "uikit_ack",
            target: "impasto::platform",
            tracing::Level::DEBUG,
            trace_event = true,
            surface,
            serial,
            ack_us,
            submitted
        );
        if ack.first_submitted {
            events.send(Event::FrameSubmitted, surface, None);
        }
        if !ack.submitted {
            handle.post_command(PlatformCommand::Invalidate);
        }
    }
}
