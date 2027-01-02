//! Constructor wiring, external texture bridge, attach validation/snapshot,
//! and non-vsync endpoint teardown helpers for [`super::SurfaceCore`].

use std::sync::atomic::AtomicU64;
use std::sync::{Arc, Mutex, Weak};

use embedder::plugin::{
    ExternalTextureOp, ExternalTextureRegistry, SurfacePluginEndpoint, TextureFrame,
};
use embedder::types::{PlatformSettings, WindowDisplay};
use embedder::{
    Lifecycle, Metrics, PlatformCommand, PlatformCommandSink, Poster, Restoration, ScriptHandle,
    SessionError, SurfaceHandle, SurfaceId, SurfaceSpec, SurfaceVsync,
};

use super::super::compositor::SurfaceCompositorState;
use super::super::script_core::{ScriptCore, SurfaceSnapshot};
use super::super::shared_raster::{SharedRasterEngine, SurfaceDropAcks};
use super::super::window_core::WindowCore;
use super::{SurfaceCore, SurfaceStateInner};
use crate::host::diagnostics::DiagnosticsStore;
use crate::host::scheduler::FrameScheduler;
use crate::session::FrameRatePolicy;

struct SurfacePosterSink {
    surface: Weak<SurfaceCore>,
}

impl PlatformCommandSink for SurfacePosterSink {
    fn post(&self, command: PlatformCommand) {
        if let Some(surface) = self.surface.upgrade() {
            surface.post_command(command);
        }
    }

    fn post_batch(&self, commands: &mut dyn Iterator<Item = PlatformCommand>) {
        if let Some(surface) = self.surface.upgrade() {
            surface.post_command_batch(commands);
        }
    }

    #[cfg(debug_assertions)]
    fn post_development(&self, command: PlatformCommand) -> bool {
        self.surface
            .upgrade()
            .is_some_and(|surface| surface.post_development(command))
    }
}

pub(super) fn build_external_texture_registry(
    id: SurfaceId,
    raster: &Arc<SharedRasterEngine>,
) -> ExternalTextureRegistry {
    let raster_for_tex = Arc::downgrade(raster);
    ExternalTextureRegistry::new(move |name, op| {
        let Some(raster) = raster_for_tex.upgrade() else {
            return false;
        };
        let source = format!("external:{name}");
        match op {
            ExternalTextureOp::Publish(TextureFrame::Rgba(frame)) => {
                raster.apply_external_rgba(
                    id,
                    source,
                    Some(embedder::ExternalFrame {
                        cpu_readback: false,
                        size: [frame.width, frame.height],
                        pixels: frame.pixels,
                        geometry: frame.geometry,
                    }),
                );
            }
            #[cfg(any(target_os = "ios", target_os = "macos"))]
            ExternalTextureOp::Publish(TextureFrame::Metal {
                texture,
                chroma,
                size,
                geometry,
            }) => {
                raster.apply_external_gpu(
                    id,
                    source,
                    Some(embedder::bridge::metal_frame(
                        texture, chroma, size, geometry, false,
                    )),
                );
            }
            #[cfg(any(target_os = "android", target_env = "ohos"))]
            ExternalTextureOp::Publish(TextureFrame::HardwareBuffer { .. }) => {
                // Hardware buffer import is routed via PlatformCommand::ExternalGpuTexture on Android/OHOS.
            }
            ExternalTextureOp::UpdateGeometry(geometry) => {
                raster.update_external_geometry(id, source, geometry);
            }
            ExternalTextureOp::Clear => {
                raster.apply_external_rgba(id, source, None);
            }
        }
        true
    })
}

pub(super) struct AttachCandidate {
    pub(super) script_core: Arc<ScriptCore>,
    pub(super) self_arc: Arc<SurfaceCore>,
    pub(super) window: Arc<WindowCore>,
    pub(super) snapshot: SurfaceSnapshot,
}

impl SurfaceCore {
    #[expect(
        clippy::too_many_arguments,
        reason = "internal constructor passing window snapshot and shared engine handles"
    )]
    pub(super) fn new_unbound(
        window: &Arc<WindowCore>,
        raster: Arc<SharedRasterEngine>,
        vsync: Arc<SurfaceVsync>,
        spec: SurfaceSpec,
        initial_metrics: Metrics,
        initial_lifecycle: Lifecycle,
        initial_focus: bool,
        initial_settings: PlatformSettings,
        initial_display: WindowDisplay,
        compositor_enabled: bool,
        diagnostics: Option<Arc<DiagnosticsStore>>,
        scheduler: FrameScheduler,
    ) -> Arc<Self> {
        let id = SurfaceId::fresh();
        let retired_surface_gate = Arc::new(AtomicU64::new(0));
        let compositor = Arc::new(SurfaceCompositorState::default());
        raster.register_surface(
            id,
            spec.open_surface,
            Arc::clone(&retired_surface_gate),
            spec.initial_backdrop_argb,
            spec.initial_pixels,
            Arc::clone(&compositor),
        );
        let textures = build_external_texture_registry(id, &raster);
        let restoration = Arc::new(Mutex::new(
            spec.services
                .restoration()
                .unwrap_or_else(|| Restoration::new(spec.restored_state)),
        ));
        if let Some(hub) = diagnostics.as_ref() {
            hub.note_metrics(initial_metrics);
            #[cfg(any(debug_assertions, feature = "devtools-server"))]
            hub.note_refresh_rate(initial_display.refresh_rate);
        }
        let surface = Arc::new_cyclic(|self_weak| Self {
            id,
            runtime_id: window.runtime_id(),
            self_weak: Weak::clone(self_weak),
            window_id: window.id(),
            window: Arc::downgrade(window),
            raster,
            vsync,
            compositor_enabled,
            compositor,
            diagnostics,
            generation: AtomicU64::new(0),
            retired_surface_gate,
            acks: Arc::new(SurfaceDropAcks::new()),
            restoration,
            shared_state: spec.shared_state_group,
            state_endpoint_id: Mutex::new(None),
            _state_poster: Mutex::new(None),
            textures,
            plugin_endpoint: Mutex::new(None),
            services: Mutex::new(spec.services),
            attach_op: Mutex::new(()),
            inner: Mutex::new(SurfaceStateInner {
                bounds_in_window: spec.initial_bounds_in_window,
                pixels: spec.initial_pixels,
                metrics: initial_metrics,
                lifecycle: initial_lifecycle,
                focused: initial_focus,
                settings: initial_settings,
                display: initial_display,
                attached_script: None,
                latest_tree: None,
                semantics: None,
                last_platform_views: None,
                snapshot_retained: false,
                in_flight_present: None,
                next_present_seq: 0,
                present_failures: 0,
                present_retry_timer: None,
                open_retry_timer: None,
                pending_open_retry: false,
                last_open_error: None,
                gpu_dead: false,
                scheduler,
                in_flight_frame: None,
                next_frame_seq: 0,
                compositor_generation: None,
                last_vsync_ms: 0.0,
                frame_rate_policy: FrameRatePolicy::High,
                active_native_surface: None,
                surface_open: false,
                closed: false,
            }),
        });
        surface.connect_plugin_endpoint();
        surface
    }

    fn connect_plugin_endpoint(self: &Arc<Self>) {
        // Connect echo-free SharedStateGroup endpoint if provided.
        let endpoint_id = if let Some(group) = self.shared_state.as_ref() {
            let poster = Arc::new(Poster::new(Arc::new(SurfacePosterSink {
                surface: Arc::downgrade(self),
            })));
            let ep_id = group.connect_endpoint(&poster);
            *self
                ._state_poster
                .lock()
                .unwrap_or_else(|error| error.into_inner()) = Some(poster);
            *self
                .state_endpoint_id
                .lock()
                .unwrap_or_else(|error| error.into_inner()) = Some(ep_id);
            Some(ep_id)
        } else {
            None
        };
        let plugin_ep = Arc::new(SurfacePluginEndpoint::new(
            self.textures.clone(),
            Arc::clone(&self.restoration),
            self.shared_state.clone(),
            endpoint_id,
        ));
        *self
            .plugin_endpoint
            .lock()
            .unwrap_or_else(|error| error.into_inner()) = Some(plugin_ep);
    }

    pub(super) fn validate_attach_candidate(
        &self,
        script: Arc<dyn ScriptHandle>,
    ) -> Result<AttachCandidate, SessionError> {
        let Some(script_core) = script
            .as_any()
            .downcast_ref::<ScriptCore>()
            .and_then(ScriptCore::self_arc)
        else {
            return Err(SessionError::Runtime);
        };
        if script_core.runtime_id() != self.runtime_id {
            return Err(SessionError::Runtime);
        }
        let Some(self_arc) = self.self_weak.upgrade() else {
            return Err(SessionError::Runtime);
        };
        let Some(window) = self.window.upgrade() else {
            return Err(SessionError::Runtime);
        };
        let Some(surface_endpoint) = self
            .plugin_endpoint
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .clone()
        else {
            return Err(SessionError::Runtime);
        };
        let supports_window_drag_regions = self.lock_services().supports_window_drag_regions();
        let snapshot = {
            let inner = self.lock_inner();
            if inner.closed {
                return Err(SessionError::Runtime);
            }
            SurfaceSnapshot {
                metrics: inner.metrics,
                settings: inner.settings.clone(),
                display: inner.display.clone(),
                lifecycle: inner.lifecycle,
                focused: inner.focused,
                window_anchor: window.plugin_anchor(),
                surface_endpoint,
                platform_runner: window.platform_runner(),
                supports_window_drag_regions,
            }
        };
        Ok(AttachCandidate {
            script_core,
            self_arc,
            window,
            snapshot,
        })
    }

    pub(super) fn teardown_surface_endpoints(&self, notify_window: bool) {
        if let Some(ep) = self
            .plugin_endpoint
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .take()
        {
            ep.close();
        }
        *self
            ._state_poster
            .lock()
            .unwrap_or_else(|error| error.into_inner()) = None;
        self.raster.unregister_surface_sync(self.id);
        self.acks.close();
        if notify_window && let Some(window) = self.window.upgrade() {
            window.unregister_surface(self.id);
        }
    }

    pub(super) fn clear_window_surface_controls(&self) {
        if let Some(window) = self.window.upgrade() {
            window.set_surface_back_enabled(self.id, false);
            window.set_surface_ime_active(self.id, false);
        }
    }

    pub(super) fn note_window_script_detached(&self, script_id: embedder::ScriptContextId) {
        if let Some(window) = self.window.upgrade() {
            window.note_script_detached(script_id);
            window.set_surface_back_enabled(self.id, false);
            window.set_surface_ime_active(self.id, false);
        }
    }

    pub(super) fn clear_restoration_state(&self) {
        *self
            .restoration
            .lock()
            .unwrap_or_else(|error| error.into_inner()) = Restoration::new(None);
    }
}
