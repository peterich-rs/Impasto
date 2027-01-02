//! OS window host (`ImpastoWindow`) owning 1..N [`SurfaceCore`] children and
//! running window-level display clock multiplexing, inset projection, focus/IME
//! exclusivity, locked predictive-back arbitration, and `WindowScope` plugin anchoring.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, Weak};

use embedder::plugin::WindowPluginAnchor;
use embedder::types::{BackGesture, PlatformSettings, WindowDisplay, WindowDragRegion};
use embedder::{
    BackArbiter, BootError, FocusArbiter, FocusTransition, InsetProjector, PlatformCommand,
    PowerSource, RuntimeHandle, RuntimeId, ScriptContextId, SurfaceHandle, SurfaceId, SurfaceSpec,
    TaskRunner, WindowCallbacks, WindowDisplayClock, WindowHandle, WindowId, WindowLifecycle,
    WindowSpaceInsets, WindowSpec,
};

use super::runtime_core::RuntimeCore;
use super::shared_images::SharedImageService;
use super::shared_raster::SharedRasterEngine;
use super::surface_core::SurfaceCore;

struct WindowStateInner {
    lifecycle: WindowLifecycle,
    display: WindowDisplay,
    settings: PlatformSettings,
    power_source: PowerSource,
    insets: WindowSpaceInsets,
    focus_arbiter: FocusArbiter,
    back_arbiter: BackArbiter,
    last_back_enabled: bool,
    surfaces: HashMap<SurfaceId, Arc<SurfaceCore>>,
    surface_drag_regions: HashMap<SurfaceId, Vec<WindowDragRegion>>,
    closed: bool,
}

/// Rust backend for one `ImpastoWindow`.
pub struct WindowCore {
    id: WindowId,
    runtime_id: RuntimeId,
    self_weak: Weak<Self>,
    runtime: Weak<RuntimeCore>,
    raster: Arc<SharedRasterEngine>,
    images: Arc<SharedImageService>,
    display_clock: WindowDisplayClock,
    platform_runner: Option<Arc<dyn TaskRunner>>,
    plugin_anchor: Arc<WindowPluginAnchor>,
    callbacks: Arc<dyn WindowCallbacks>,
    inner: Mutex<WindowStateInner>,
}

impl WindowCore {
    pub(super) fn new(
        runtime: &Arc<RuntimeCore>,
        raster: Arc<SharedRasterEngine>,
        images: Arc<SharedImageService>,
        spec: WindowSpec,
    ) -> Arc<Self> {
        let id = WindowId::fresh();
        let mut focus_arbiter = FocusArbiter::new();
        let _ = focus_arbiter.set_window_focus(spec.initial_focus);
        let plugin_anchor = Arc::new(WindowPluginAnchor::new(
            id,
            spec.native_channel,
            spec.native_events,
            #[cfg(target_os = "android")]
            spec.android,
        ));
        Arc::new_cyclic(|self_weak| Self {
            id,
            runtime_id: runtime.id(),
            self_weak: Weak::clone(self_weak),
            runtime: Arc::downgrade(runtime),
            raster,
            images,
            display_clock: WindowDisplayClock::new(spec.vsync),
            platform_runner: spec.platform_runner,
            plugin_anchor,
            callbacks: spec.callbacks,
            inner: Mutex::new(WindowStateInner {
                lifecycle: spec.initial_lifecycle,
                display: WindowDisplay::default(),
                settings: spec.initial_settings,
                power_source: PowerSource::default(),
                insets: spec.initial_insets,
                focus_arbiter,
                back_arbiter: BackArbiter::new(),
                last_back_enabled: false,
                surfaces: HashMap::new(),
                surface_drag_regions: HashMap::new(),
                closed: false,
            }),
        })
    }

    pub(super) fn id(&self) -> WindowId {
        self.id
    }

    pub(super) fn runtime_id(&self) -> RuntimeId {
        self.runtime_id
    }

    pub(super) fn plugin_anchor(&self) -> Arc<WindowPluginAnchor> {
        Arc::clone(&self.plugin_anchor)
    }

    pub(super) fn platform_runner(&self) -> Option<Arc<dyn TaskRunner>> {
        self.platform_runner.as_ref().map(Arc::clone)
    }

    pub(super) fn surface(&self, id: SurfaceId) -> Option<Arc<SurfaceCore>> {
        self.inner
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .surfaces
            .get(&id)
            .cloned()
    }

    pub(super) fn focused_surface_core(&self) -> Option<Arc<SurfaceCore>> {
        let inner = self.inner.lock().unwrap_or_else(|error| error.into_inner());
        inner
            .focus_arbiter
            .effective_focused_surface()
            .and_then(|id| inner.surfaces.get(&id).cloned())
    }

    pub(super) fn is_window_focused(&self) -> bool {
        let inner = self.inner.lock().unwrap_or_else(|error| error.into_inner());
        !inner.closed && inner.focus_arbiter.window_focused()
    }

    pub(super) fn any_attached_script(&self) -> Option<Arc<super::script_core::ScriptCore>> {
        let surfaces: Vec<Arc<SurfaceCore>> = {
            let inner = self.inner.lock().unwrap_or_else(|error| error.into_inner());
            inner.surfaces.values().cloned().collect()
        };
        surfaces
            .into_iter()
            .find_map(|surface| surface.attached_script())
    }

    pub(super) fn note_script_attached(&self, script_id: ScriptContextId) {
        if let Some(runtime) = self.runtime.upgrade() {
            let hidden = self.lifecycle() == WindowLifecycle::Hidden;
            if hidden {
                runtime.mark_script_background(script_id);
            } else {
                runtime.mark_script_foreground(script_id);
            }
        }
    }

    pub(super) fn note_script_detached(&self, script_id: ScriptContextId) {
        if let Some(runtime) = self.runtime.upgrade() {
            runtime.mark_script_background(script_id);
        }
    }

    pub(super) fn note_script_evicted(&self, script_id: ScriptContextId) {
        if let Some(runtime) = self.runtime.upgrade() {
            runtime.unregister_script(script_id);
        }
    }

    pub(super) fn evict_script_if_attached(&self, script_id: ScriptContextId) -> bool {
        let target_surface = {
            let inner = self.inner.lock().unwrap_or_else(|error| error.into_inner());
            inner
                .surfaces
                .values()
                .find(|surface| surface.attached_script_id() == Some(script_id))
                .cloned()
        };
        if let Some(surface) = target_surface {
            let _ = surface.evict_script(true);
            true
        } else {
            false
        }
    }

    fn apply_focus_transition(&self, transition: FocusTransition) {
        let (blurred, focused) = {
            let inner = self.inner.lock().unwrap_or_else(|error| error.into_inner());
            (
                transition
                    .blurred
                    .and_then(|id| inner.surfaces.get(&id).cloned()),
                transition
                    .focused
                    .and_then(|id| inner.surfaces.get(&id).cloned()),
            )
        };
        if let Some(surface) = blurred {
            surface.apply_surface_focus(false);
        }
        if let Some(surface) = focused {
            surface.apply_surface_focus(true);
        }
    }

    fn publish_back_if_changed(&self, new_enabled: bool) {
        let should_notify = {
            let mut inner = self.inner.lock().unwrap_or_else(|error| error.into_inner());
            if inner.last_back_enabled == new_enabled {
                false
            } else {
                inner.last_back_enabled = new_enabled;
                true
            }
        };
        if should_notify {
            self.callbacks.back_enabled_changed(new_enabled);
        }
    }

    pub(super) fn request_surface_focus(&self, id: SurfaceId) {
        let (transition, back_enabled) = {
            let mut inner = self.inner.lock().unwrap_or_else(|error| error.into_inner());
            if inner.closed {
                return;
            }
            let transition = inner.focus_arbiter.request_surface_focus(id);
            let back_enabled = inner.back_arbiter.note_surface_focused(id);
            (transition, back_enabled)
        };
        self.apply_focus_transition(transition);
        self.publish_back_if_changed(back_enabled);
    }

    pub(super) fn set_surface_back_enabled(&self, id: SurfaceId, enabled: bool) {
        let new_enabled = {
            let mut inner = self.inner.lock().unwrap_or_else(|error| error.into_inner());
            if inner.closed {
                return;
            }
            inner.back_arbiter.set_surface_back_enabled(id, enabled)
        };
        self.publish_back_if_changed(new_enabled);
    }

    pub(super) fn set_surface_ime_active(&self, id: SurfaceId, active: bool) {
        let new_enabled = {
            let mut inner = self.inner.lock().unwrap_or_else(|error| error.into_inner());
            if inner.closed {
                return;
            }
            inner.back_arbiter.set_surface_ime_active(id, active)
        };
        self.publish_back_if_changed(new_enabled);
    }

    pub(super) fn notify_unhandled_back(&self) {
        self.callbacks.unhandled_back();
    }

    pub(super) fn reproject_surface(&self, id: SurfaceId) {
        let (surface, projected) = {
            let inner = self.inner.lock().unwrap_or_else(|error| error.into_inner());
            let Some(surface) = inner.surfaces.get(&id).cloned() else {
                return;
            };
            let bounds = surface.bounds_in_window();
            let projected = InsetProjector::project_surface_metrics(&inner.insets, bounds);
            (surface, projected)
        };
        surface.apply_projected_metrics(projected);
    }

    pub(super) fn update_surface_drag_regions(
        &self,
        id: SurfaceId,
        local_regions: &[WindowDragRegion],
    ) {
        let combined = {
            let mut inner = self.inner.lock().unwrap_or_else(|error| error.into_inner());
            let Some(surface) = inner.surfaces.get(&id) else {
                return;
            };
            let frame = surface.bounds_in_window();
            let projected = InsetProjector::project_drag_regions_to_window(frame, local_regions);
            inner.surface_drag_regions.insert(id, projected);
            let mut all = Vec::new();
            for regions in inner.surface_drag_regions.values() {
                all.extend_from_slice(regions);
            }
            all
        };
        self.callbacks.window_drag_regions(&combined);
    }

    pub(super) fn unregister_surface(&self, id: SurfaceId) {
        let (transition, back_enabled) = {
            let mut inner = self.inner.lock().unwrap_or_else(|error| error.into_inner());
            inner.surfaces.remove(&id);
            inner.surface_drag_regions.remove(&id);
            let transition = inner.focus_arbiter.unregister_surface(id);
            let back_enabled = inner.back_arbiter.unregister_surface(id);
            (transition, back_enabled)
        };
        self.apply_focus_transition(transition);
        self.publish_back_if_changed(back_enabled);
    }

    pub(super) fn close_inner(&self, notify_runtime: bool) {
        let surfaces: Vec<Arc<SurfaceCore>> = {
            let mut inner = self.inner.lock().unwrap_or_else(|error| error.into_inner());
            if inner.closed {
                return;
            }
            inner.closed = true;
            inner.surface_drag_regions.clear();
            inner.surfaces.drain().map(|(_, surface)| surface).collect()
        };
        for surface in surfaces {
            surface.close_inner(false);
        }
        self.plugin_anchor.close();
        self.publish_back_if_changed(false);
        if notify_runtime && let Some(runtime) = self.runtime.upgrade() {
            runtime.unregister_window(self.id);
        }
    }
}

impl WindowHandle for WindowCore {
    fn id(&self) -> WindowId {
        self.id
    }

    fn lifecycle(&self) -> WindowLifecycle {
        self.inner
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .lifecycle
    }

    fn create_surface(&self, spec: SurfaceSpec) -> Result<Arc<dyn SurfaceHandle>, BootError> {
        let (initial_metrics, initial_lifecycle, initial_settings, initial_display) = {
            let inner = self.inner.lock().unwrap_or_else(|error| error.into_inner());
            if inner.closed {
                return Err(BootError::Cancelled);
            }
            let metrics = InsetProjector::project_surface_metrics(
                &inner.insets,
                spec.initial_bounds_in_window,
            );
            let focused = inner.focus_arbiter.window_focused();
            let lifecycle = inner.lifecycle.to_session_lifecycle(focused);
            (
                metrics,
                lifecycle,
                inner.settings.clone(),
                inner.display.clone(),
            )
        };

        let Some(self_arc) = self.self_weak.upgrade() else {
            return Err(BootError::Cancelled);
        };
        let (compositor_enabled, diagnostics) = self
            .runtime
            .upgrade()
            .map(|rt| (rt.config().compositor_enabled, rt.diagnostics().cloned()))
            .unwrap_or((true, None));
        let surface_vsync = self.display_clock.create_surface_vsync();
        let surface = SurfaceCore::new(
            &self_arc,
            Arc::clone(&self.raster),
            surface_vsync,
            spec,
            initial_metrics,
            initial_lifecycle,
            false,
            initial_settings,
            initial_display,
            compositor_enabled,
            diagnostics,
        );
        self.images.subscribe_surface(&surface);
        let surface_id = surface.id();
        let (transition, back_enabled) = {
            let mut inner = self.inner.lock().unwrap_or_else(|error| error.into_inner());
            if inner.closed {
                drop(inner);
                surface.close_inner(false);
                return Err(BootError::Cancelled);
            }
            inner.surfaces.insert(surface_id, Arc::clone(&surface));
            let transition = inner.focus_arbiter.register_surface(surface_id);
            let back_enabled = inner.back_arbiter.register_surface(surface_id);
            (transition, back_enabled)
        };
        self.apply_focus_transition(transition);
        self.publish_back_if_changed(back_enabled);
        Ok(surface as Arc<dyn SurfaceHandle>)
    }

    fn surface_count(&self) -> usize {
        self.inner
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .surfaces
            .len()
    }

    fn set_lifecycle(&self, state: WindowLifecycle) {
        let (surfaces, session_lifecycle) = {
            let mut inner = self.inner.lock().unwrap_or_else(|error| error.into_inner());
            if inner.closed || inner.lifecycle == state {
                return;
            }
            inner.lifecycle = state;
            let session_lifecycle =
                state.to_session_lifecycle(inner.focus_arbiter.window_focused());
            (
                inner.surfaces.values().cloned().collect::<Vec<_>>(),
                session_lifecycle,
            )
        };
        let runtime = self.runtime.upgrade();
        for surface in surfaces {
            surface.apply_window_lifecycle(session_lifecycle);
            if let (Some(runtime), Some(script_id)) =
                (runtime.as_ref(), surface.attached_script_id())
            {
                if state == WindowLifecycle::Hidden {
                    runtime.mark_script_background(script_id);
                } else {
                    runtime.mark_script_foreground(script_id);
                }
            }
        }
    }

    fn set_focus(&self, focused: bool) {
        let (transition, surfaces, session_lifecycle) = {
            let mut inner = self.inner.lock().unwrap_or_else(|error| error.into_inner());
            if inner.closed {
                return;
            }
            let transition = inner.focus_arbiter.set_window_focus(focused);
            let session_lifecycle = inner.lifecycle.to_session_lifecycle(focused);
            (
                transition,
                inner.surfaces.values().cloned().collect::<Vec<_>>(),
                session_lifecycle,
            )
        };
        for surface in surfaces {
            surface.apply_window_lifecycle(session_lifecycle);
        }
        self.apply_focus_transition(transition);
    }

    fn update_display(&self, display: WindowDisplay) {
        let surfaces: Vec<Arc<SurfaceCore>> = {
            let mut inner = self.inner.lock().unwrap_or_else(|error| error.into_inner());
            if inner.closed || inner.display == display {
                return;
            }
            inner.display = display.clone();
            inner.surfaces.values().cloned().collect()
        };
        for surface in surfaces {
            surface.apply_window_display(display.clone());
        }
    }

    fn update_window_insets(&self, insets: WindowSpaceInsets) {
        let updates: Vec<(Arc<SurfaceCore>, embedder::Metrics)> = {
            let mut inner = self.inner.lock().unwrap_or_else(|error| error.into_inner());
            if inner.closed || inner.insets == insets {
                return;
            }
            inner.insets = insets;
            inner
                .surfaces
                .values()
                .map(|surface| {
                    let bounds = surface.bounds_in_window();
                    let projected = InsetProjector::project_surface_metrics(&insets, bounds);
                    (Arc::clone(surface), projected)
                })
                .collect()
        };
        for (surface, metrics) in updates {
            surface.apply_projected_metrics(metrics);
        }
    }

    fn update_settings(&self, settings: PlatformSettings) {
        let surfaces: Vec<Arc<SurfaceCore>> = {
            let mut inner = self.inner.lock().unwrap_or_else(|error| error.into_inner());
            if inner.closed || inner.settings == settings {
                return;
            }
            inner.settings = settings.clone();
            inner.surfaces.values().cloned().collect()
        };
        for surface in surfaces {
            surface.apply_window_settings(settings.clone());
        }
    }

    fn update_power_source(&self, source: PowerSource) {
        let surfaces: Vec<Arc<SurfaceCore>> = {
            let mut inner = self.inner.lock().unwrap_or_else(|error| error.into_inner());
            if inner.closed || inner.power_source == source {
                return;
            }
            inner.power_source = source;
            inner.surfaces.values().cloned().collect()
        };
        for surface in surfaces {
            surface.post_command(PlatformCommand::PowerSource(source));
        }
    }

    fn dispatch_back(&self, gesture: BackGesture) -> bool {
        let (target_surface, back_enabled) = {
            let mut inner = self.inner.lock().unwrap_or_else(|error| error.into_inner());
            if inner.closed {
                return false;
            }
            let target_id = inner.back_arbiter.route_gesture(gesture);
            let target_surface = target_id.and_then(|id| inner.surfaces.get(&id).cloned());
            let back_enabled = inner.back_arbiter.window_back_enabled();
            (target_surface, back_enabled)
        };
        self.publish_back_if_changed(back_enabled);
        if let Some(surface) = target_surface {
            surface.post_command(PlatformCommand::BackGesture(gesture));
            true
        } else {
            false
        }
    }

    fn back_enabled(&self) -> bool {
        self.inner
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .back_arbiter
            .window_back_enabled()
    }

    fn focused_surface(&self) -> Option<SurfaceId> {
        self.inner
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .focus_arbiter
            .effective_focused_surface()
    }

    fn open_url(&self, url: &str) {
        let Some(url) = super::validate_inbound_url(url) else {
            return;
        };
        let target = {
            let inner = self.inner.lock().unwrap_or_else(|error| error.into_inner());
            if inner.closed {
                return;
            }
            if let Some(focused) = inner
                .focus_arbiter
                .effective_focused_surface()
                .and_then(|id| inner.surfaces.get(&id).cloned())
            {
                Some(focused)
            } else if inner.surfaces.len() == 1 {
                // Single-surface window: deterministic delivery even while unfocused.
                // Multi-surface unfocused windows avoid silently picking an arbitrary surface.
                inner.surfaces.values().next().cloned()
            } else {
                None
            }
        };
        self.callbacks.open_url(url);
        if let Some(surface) = target {
            surface.post_command(PlatformCommand::LaunchUrl(url.to_owned()));
        }
    }

    fn close(&self) {
        self.close_inner(true);
    }
}
