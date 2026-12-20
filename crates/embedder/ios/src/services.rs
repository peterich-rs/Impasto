//! UIKit `embedder::Services` implementation.

use std::cell::{Cell, RefCell};
use std::sync::Arc;

use embedder::{Restoration, Services, SurfaceId, WindowSession};

use crate::compositor::Compositor;
use crate::events::{Event, Events};
use crate::input::{ime_message, semantics_message};

pub(crate) struct HostServices {
    font_family: String,
    font: Arc<[u8]>,
    events: Arc<Events>,
    surface: Cell<u64>,
    ime: RefCell<Option<String>>,
    semantics: RefCell<Option<String>>,
    back_enabled: Cell<bool>,
    restoration: Restoration,
    window_group: WindowSession,
    compositor: Arc<Compositor>,
}

impl HostServices {
    pub(crate) fn new(
        font_family: String,
        font: Arc<[u8]>,
        events: Arc<Events>,
        restoration: Restoration,
        window_group: WindowSession,
        compositor: Arc<Compositor>,
    ) -> Self {
        Self {
            font_family,
            font,
            events,
            surface: Cell::new(0),
            ime: RefCell::new(None),
            semantics: RefCell::new(None),
            back_enabled: Cell::new(false),
            restoration,
            window_group,
            compositor,
        }
    }
}

impl Services for HostServices {
    fn font(&self, family: &str) -> Option<&[u8]> {
        (family == self.font_family).then_some(&self.font)
    }

    fn shared_font(&self, family: &str) -> Option<Arc<[u8]>> {
        (family == self.font_family).then(|| Arc::clone(&self.font))
    }

    fn restoration(&self) -> Option<Restoration> {
        Some(self.restoration.clone())
    }

    fn window_session(&self) -> WindowSession {
        self.window_group.clone()
    }

    fn surface_attached(&self, surface: SurfaceId) {
        self.surface.set(surface.0);
        if let Some(ime) = self.ime.borrow().as_deref() {
            self.events.send(Event::Ime, surface.0, Some(ime));
        }
        if let Some(semantics) = self.semantics.borrow().as_deref() {
            self.events
                .send(Event::Semantics, surface.0, Some(semantics));
        }
        self.back_enabled(self.back_enabled.get());
    }

    fn apply_ime(&self, update: &engine::session::ImeUpdate) {
        let message = ime_message(update);
        self.events
            .send(Event::Ime, self.surface.get(), Some(&message));
        self.ime.replace(Some(message));
    }

    fn semantics(&self, nodes: &[embedder::ProjectedNode]) {
        let message = semantics_message(nodes);
        self.events
            .send(Event::Semantics, self.surface.get(), Some(&message));
        self.semantics.replace(Some(message));
    }

    fn semantics_include_platform_views(&self) -> bool {
        true
    }

    fn back_enabled(&self, enabled: bool) {
        self.back_enabled.set(enabled);
        self.events
            .send(Event::BackEnabled, u64::from(enabled), None);
    }

    fn unhandled_back(&self) {
        self.events
            .send(Event::BackUnhandled, self.surface.get(), None);
    }

    fn request_exit(&self) {
        self.unhandled_back();
    }

    fn platform_views(&self, surface: SurfaceId, views: &[engine::scene::PlatformViewPlacement]) {
        if self.compositor.configured(surface.0) {
            return;
        }
        let message = embedder::platform_views_value(views).to_string();
        self.events
            .send(Event::PlatformViews, surface.0, Some(&message));
    }
}
