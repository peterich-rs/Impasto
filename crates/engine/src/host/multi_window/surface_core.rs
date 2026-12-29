//! Embeddable visual surface (`ImpastoSurface`) strongly owned by one [`WindowCore`].

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, Weak};

use embedder::plugin::{
    ExternalTextureOp, ExternalTextureRegistry, SurfacePluginEndpoint, TextureFrame,
};
use embedder::types::semantics_project::Projection;
use embedder::types::{ImeUpdate, PixelSize, PlatformSettings, Rect, WindowDisplay};
use embedder::{
    AttachScriptOptions, AttachmentGeneration, DropWait, EvictReport, FrameRateHint, FrameToken,
    Lifecycle, Metrics, PlatformCommand, PlatformCommandSink, Poster, Restoration, ScriptContextId,
    ScriptHandle, Services, SessionError, SharedStateGroup, SnapshotTierKind, StateEndpointId,
    SurfaceHandle, SurfaceId, SurfaceSpec, SurfaceTarget, SurfaceVsync, Vsync, WindowId,
};

use super::script_core::{ScriptCore, SurfaceSnapshot};
use super::shared_raster::{SharedRasterEngine, SurfaceDropAcks};
use super::window_core::WindowCore;
use crate::host::scheduler::FrameScheduler;
use crate::scene::LayerTree;
use crate::session::{FrameOutput, ImageCacheScope, ImageErrorCode};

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

struct SurfaceStateInner {
    bounds_in_window: Rect,
    pixels: PixelSize,
    metrics: Metrics,
    lifecycle: Lifecycle,
    focused: bool,
    settings: PlatformSettings,
    display: WindowDisplay,
    attached_script: Option<(AttachmentGeneration, Arc<ScriptCore>)>,
    latest_tree: Option<Arc<LayerTree>>,
    semantics: Option<Projection>,
    last_platform_views: Option<Arc<[crate::scene::PlatformViewPlacement]>>,
    snapshot_retained: bool,
    in_flight_present: bool,
    scheduler: FrameScheduler,
    active_native_surface: Option<SurfaceId>,
    closed: bool,
}

/// Rust backend for one `ImpastoSurface`.
pub struct SurfaceCore {
    id: SurfaceId,
    self_weak: Weak<Self>,
    window_id: WindowId,
    window: Weak<WindowCore>,
    raster: Arc<SharedRasterEngine>,
    vsync: Arc<SurfaceVsync>,
    generation: AtomicU64,
    retired_surface_gate: Arc<AtomicU64>,
    acks: Arc<SurfaceDropAcks>,
    restoration: Arc<Mutex<Restoration>>,
    shared_state: Option<SharedStateGroup>,
    state_endpoint_id: Mutex<Option<StateEndpointId>>,
    _state_poster: Mutex<Option<Arc<Poster>>>,
    textures: ExternalTextureRegistry,
    plugin_endpoint: Mutex<Option<Arc<SurfacePluginEndpoint>>>,
    services: Mutex<Box<dyn Services>>,
    inner: Mutex<SurfaceStateInner>,
}

impl SurfaceCore {
    #[expect(
        clippy::too_many_arguments,
        reason = "internal constructor passing window snapshot and shared engine handles"
    )]
    pub(super) fn new(
        window: &Arc<WindowCore>,
        raster: Arc<SharedRasterEngine>,
        vsync: Arc<SurfaceVsync>,
        spec: SurfaceSpec,
        initial_metrics: Metrics,
        initial_lifecycle: Lifecycle,
        initial_focus: bool,
        initial_settings: PlatformSettings,
        initial_display: WindowDisplay,
    ) -> Arc<Self> {
        let id = SurfaceId::fresh();
        let retired_surface_gate = Arc::new(AtomicU64::new(0));
        raster.register_surface(
            id,
            spec.open_surface,
            Arc::clone(&retired_surface_gate),
            spec.initial_backdrop_argb,
            spec.initial_pixels,
        );

        let raster_for_tex = Arc::downgrade(&raster);
        let textures = ExternalTextureRegistry::new(move |name, op| {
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
        });

        let restoration = Arc::new(Mutex::new(
            spec.services
                .restoration()
                .unwrap_or_else(|| Restoration::new(spec.restored_state)),
        ));
        let shared_state = spec.shared_state_group;

        let surface = Arc::new_cyclic(|self_weak| Self {
            id,
            self_weak: Weak::clone(self_weak),
            window_id: window.id(),
            window: Arc::downgrade(window),
            raster,
            vsync: Arc::clone(&vsync),
            generation: AtomicU64::new(0),
            retired_surface_gate,
            acks: Arc::new(SurfaceDropAcks::new()),
            restoration,
            shared_state,
            state_endpoint_id: Mutex::new(None),
            _state_poster: Mutex::new(None),
            textures,
            plugin_endpoint: Mutex::new(None),
            services: Mutex::new(spec.services),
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
                in_flight_present: false,
                scheduler: FrameScheduler::new(),
                active_native_surface: None,
                closed: false,
            }),
        });

        // Connect echo-free SharedStateGroup endpoint if provided.
        let endpoint_id = if let Some(group) = surface.shared_state.as_ref() {
            let poster = Arc::new(Poster::new(Arc::new(SurfacePosterSink {
                surface: Arc::downgrade(&surface),
            })));
            let ep_id = group.connect_endpoint(&poster);
            *surface
                ._state_poster
                .lock()
                .unwrap_or_else(|error| error.into_inner()) = Some(poster);
            *surface
                .state_endpoint_id
                .lock()
                .unwrap_or_else(|error| error.into_inner()) = Some(ep_id);
            Some(ep_id)
        } else {
            None
        };
        let plugin_ep = Arc::new(SurfacePluginEndpoint::new(
            surface.textures.clone(),
            Arc::clone(&surface.restoration),
            surface.shared_state.clone(),
            endpoint_id,
        ));
        *surface
            .plugin_endpoint
            .lock()
            .unwrap_or_else(|error| error.into_inner()) = Some(plugin_ep);

        let weak = Arc::downgrade(&surface);
        vsync.bind(Arc::new(move |token, time| {
            if let Some(surface) = weak.upgrade() {
                surface.on_vsync_tick(token, time);
            }
        }));
        surface
    }

    pub(super) fn id(&self) -> SurfaceId {
        self.id
    }

    pub(super) fn bounds_in_window(&self) -> Rect {
        self.inner
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .bounds_in_window
    }

    pub(super) fn current_generation(&self) -> AttachmentGeneration {
        AttachmentGeneration(self.generation.load(Ordering::Acquire))
    }

    fn bump_generation(&self) -> AttachmentGeneration {
        let next = self.generation.fetch_add(1, Ordering::AcqRel) + 1;
        AttachmentGeneration(next)
    }

    fn cancel_armed_vsync(&self) {
        let token = self
            .inner
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .scheduler
            .cancel();
        if let Some(token) = token {
            self.vsync.cancel_if_token(token);
        }
    }

    fn arm_vsync(&self, hint: FrameRateHint) {
        let token = {
            let mut inner = self.inner.lock().unwrap_or_else(|error| error.into_inner());
            if inner.closed || inner.attached_script.is_none() {
                return;
            }
            inner.scheduler.request()
        };
        if let Some(token) = token {
            self.vsync.request_frame_with_rate(token, hint);
        }
    }

    fn on_vsync_tick(&self, token: FrameToken, time: embedder::FrameTime) {
        let target = {
            let mut inner = self.inner.lock().unwrap_or_else(|error| error.into_inner());
            if inner.closed || !inner.scheduler.accept(token) {
                return;
            }
            if inner.in_flight_present {
                // Backpressure: wait for the current raster present to complete before ticking next frame.
                let next = inner.scheduler.finish(true);
                drop(inner);
                if let Some(next_token) = next {
                    self.vsync
                        .request_frame_with_rate(next_token, FrameRateHint::Display);
                }
                return;
            }
            inner
                .attached_script
                .as_ref()
                .map(|(generation, script)| (*generation, Arc::clone(script)))
        };
        match target {
            Some((generation, script)) => {
                script.tick_frame(self.id, generation, time);
            }
            None => {
                let mut inner = self.inner.lock().unwrap_or_else(|error| error.into_inner());
                let _ = inner.scheduler.finish(false);
            }
        }
    }

    pub(super) fn notify_image_updated(&self) {
        self.arm_vsync(FrameRateHint::Display);
    }

    pub(super) fn notify_prefetch_done(
        &self,
        source: Arc<str>,
        status: Result<(), (ImageErrorCode, String)>,
    ) {
        let script = self
            .inner
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .attached_script
            .as_ref()
            .map(|(_, s)| Arc::clone(s));
        if let Some(script) = script {
            script.notify_prefetch_done(source, status);
        }
    }

    pub(super) fn notify_image_cache_cleared(&self, scope: ImageCacheScope) {
        let script = self
            .inner
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .attached_script
            .as_ref()
            .map(|(_, s)| Arc::clone(s));
        if let Some(script) = script {
            script.notify_image_cache_cleared(scope);
        }
    }

    pub(super) fn request_frame_from_script(&self, generation: AttachmentGeneration) {
        if self.current_generation() != generation {
            return;
        }
        self.arm_vsync(FrameRateHint::Display);
    }

    pub(super) fn note_script_back_enabled(&self, generation: AttachmentGeneration, enabled: bool) {
        if self.current_generation() != generation {
            return;
        }
        if let Some(window) = self.window.upgrade() {
            window.set_surface_back_enabled(self.id, enabled);
        }
    }

    pub(super) fn note_script_cursor(
        &self,
        generation: AttachmentGeneration,
        cursor: crate::style::Cursor,
    ) {
        if self.current_generation() != generation {
            return;
        }
        self.services
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .set_cursor(cursor);
    }

    pub(super) fn note_script_ime(&self, generation: AttachmentGeneration, ime: ImeUpdate) {
        if self.current_generation() != generation {
            return;
        }
        let active = !matches!(ime, ImeUpdate::Hide);
        self.services
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .apply_ime(&ime);
        if let Some(window) = self.window.upgrade() {
            window.set_surface_ime_active(self.id, active);
        }
    }

    pub(super) fn note_unhandled_back(&self, generation: AttachmentGeneration) {
        if self.current_generation() != generation {
            return;
        }
        if let Some(window) = self.window.upgrade() {
            window.notify_unhandled_back();
        }
    }

    pub(super) fn on_script_frame(
        &self,
        generation: AttachmentGeneration,
        output: FrameOutput,
        back_enabled: Option<bool>,
        cursor: Option<crate::style::Cursor>,
    ) {
        if self.current_generation() != generation {
            return;
        }
        if let Some(enabled) = back_enabled
            && let Some(window) = self.window.upgrade()
        {
            window.set_surface_back_enabled(self.id, enabled);
        }

        let include_pv_semantics = self
            .services
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .semantics_include_platform_views();

        let (
            tree_to_present,
            scale,
            next_token,
            drag_regions,
            ime,
            clipboard,
            exit,
            semantics_nodes,
            platform_views_update,
            views_for_raster,
        ) = {
            let mut inner = self.inner.lock().unwrap_or_else(|error| error.into_inner());
            if inner.closed || self.current_generation() != generation {
                let _ = inner.scheduler.finish(false);
                return;
            }
            if let Some(layers) = output.layers {
                let non_empty = !layers.layers.is_empty();
                inner.latest_tree = Some(Arc::clone(&layers));
                if non_empty {
                    inner.snapshot_retained = false;
                }
            }
            let semantics_nodes = output.semantics.and_then(|patch| {
                let projection = inner
                    .semantics
                    .get_or_insert_with(|| Projection::new(patch.root));
                projection
                    .apply(&patch, include_pv_semantics)
                    .map(|nodes| nodes.to_vec())
            });
            let views_for_raster = output
                .platform_views
                .clone()
                .or_else(|| inner.last_platform_views.clone())
                .unwrap_or_default();
            let platform_views_update = match output.platform_views {
                Some(views) => {
                    let changed = inner
                        .last_platform_views
                        .as_ref()
                        .is_none_or(|prev| !Arc::ptr_eq(prev, &views));
                    if changed {
                        inner.last_platform_views = Some(Arc::clone(&views));
                        Some(views)
                    } else {
                        None
                    }
                }
                None => None,
            };

            let tree = inner.latest_tree.clone();
            let scale = inner.metrics.device_pixel_ratio;
            let next_token = inner.scheduler.finish(output.again);
            if tree.is_some() {
                inner.in_flight_present = true;
            }
            (
                tree,
                scale,
                next_token,
                output.window_drag_regions,
                output.ime,
                output.clipboard,
                output.exit,
                semantics_nodes,
                platform_views_update,
                views_for_raster,
            )
        };

        if let Some(regions) = drag_regions.as_deref()
            && let Some(window) = self.window.upgrade()
        {
            window.update_surface_drag_regions(self.id, regions);
        }
        if ime.is_some()
            || clipboard.is_some()
            || exit
            || cursor.is_some()
            || semantics_nodes.is_some()
            || platform_views_update.is_some()
        {
            let ime_active_update = ime.as_ref().map(|u| !matches!(u, ImeUpdate::Hide));
            {
                let services = self
                    .services
                    .lock()
                    .unwrap_or_else(|error| error.into_inner());
                if let Some(ime_update) = ime.as_ref() {
                    services.apply_ime(ime_update);
                }
                if let Some(c) = cursor {
                    services.set_cursor(c);
                }
                if let Some(nodes) = semantics_nodes.as_deref() {
                    services.semantics(nodes);
                }
                if let Some(views) = platform_views_update.as_deref() {
                    services.platform_views(self.id, views);
                }
                if let Some(text) = clipboard.as_deref() {
                    let _ = services.set_clipboard(text);
                }
                if exit {
                    services.request_exit();
                }
            }
            if let Some(active) = ime_active_update
                && let Some(window) = self.window.upgrade()
            {
                window.set_surface_ime_active(self.id, active);
            }
        }
        if let Some(tree) = tree_to_present {
            let weak_self = Weak::clone(&self.self_weak);
            self.raster
                .submit_and_present(self.id, tree, scale, views_for_raster, move |_| {
                    if let Some(surface) = weak_self.upgrade() {
                        surface
                            .inner
                            .lock()
                            .unwrap_or_else(|error| error.into_inner())
                            .in_flight_present = false;
                    }
                });
        }
        if let Some(token) = next_token {
            self.vsync
                .request_frame_with_rate(token, FrameRateHint::Display);
        }
    }

    pub(super) fn apply_projected_metrics(&self, metrics: Metrics) {
        let target = {
            let mut inner = self.inner.lock().unwrap_or_else(|error| error.into_inner());
            if inner.closed || inner.metrics == metrics {
                return;
            }
            inner.metrics = metrics;
            inner
                .attached_script
                .as_ref()
                .map(|(generation, script)| (*generation, Arc::clone(script)))
        };
        if let Some((generation, script)) = target {
            script.deliver_command(self.id, generation, PlatformCommand::Metrics(metrics));
        }
    }

    pub(super) fn apply_window_lifecycle(&self, lifecycle: Lifecycle) {
        let target = {
            let mut inner = self.inner.lock().unwrap_or_else(|error| error.into_inner());
            if inner.closed || inner.lifecycle == lifecycle {
                return;
            }
            inner.lifecycle = lifecycle;
            inner
                .attached_script
                .as_ref()
                .map(|(generation, script)| (*generation, Arc::clone(script)))
        };
        if let Some((generation, script)) = target {
            script.deliver_command(self.id, generation, PlatformCommand::Lifecycle(lifecycle));
        }
    }

    pub(super) fn apply_surface_focus(&self, focused: bool) {
        let target = {
            let mut inner = self.inner.lock().unwrap_or_else(|error| error.into_inner());
            if inner.closed || inner.focused == focused {
                return;
            }
            inner.focused = focused;
            inner
                .attached_script
                .as_ref()
                .map(|(generation, script)| (*generation, Arc::clone(script)))
        };
        if let Some((generation, script)) = target {
            script.deliver_command(self.id, generation, PlatformCommand::WindowFocus(focused));
            if !focused {
                script.deliver_command(self.id, generation, PlatformCommand::ImeDismissed);
            }
        }
    }

    pub(super) fn apply_window_settings(&self, settings: PlatformSettings) {
        let target = {
            let mut inner = self.inner.lock().unwrap_or_else(|error| error.into_inner());
            if inner.closed || inner.settings == settings {
                return;
            }
            inner.settings = settings.clone();
            inner
                .attached_script
                .as_ref()
                .map(|(generation, script)| (*generation, Arc::clone(script)))
        };
        if let Some((generation, script)) = target {
            script.deliver_command(self.id, generation, PlatformCommand::Settings(settings));
        }
    }

    pub(super) fn apply_window_display(&self, display: WindowDisplay) {
        let target = {
            let mut inner = self.inner.lock().unwrap_or_else(|error| error.into_inner());
            if inner.closed || inner.display == display {
                return;
            }
            inner.display = display.clone();
            inner
                .attached_script
                .as_ref()
                .map(|(generation, script)| (*generation, Arc::clone(script)))
        };
        if let Some((generation, script)) = target {
            script.deliver_command(self.id, generation, PlatformCommand::WindowDisplay(display));
        }
    }

    fn clear_surface_ui_overlays(&self) {
        let services = self
            .services
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        services.platform_views(self.id, &[]);
        services.apply_ime(&ImeUpdate::Hide);
        services.semantics(&[]);
    }

    pub fn has_retained_snapshot(&self) -> bool {
        self.inner
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .snapshot_retained
    }

    pub(super) fn close_inner(&self, notify_window: bool) {
        let detached_script = {
            let mut inner = self.inner.lock().unwrap_or_else(|error| error.into_inner());
            if inner.closed {
                return;
            }
            inner.closed = true;
            inner.snapshot_retained = false;
            inner.latest_tree = None;
            inner.semantics = None;
            inner.last_platform_views = None;
            inner.attached_script.take()
        };
        let _ = self.bump_generation();
        self.cancel_armed_vsync();
        self.clear_surface_ui_overlays();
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
        if let Some((generation, script)) = detached_script {
            script.detach_from_surface(self.id, generation);
        }
        self.raster.unregister_surface_sync(self.id);
        self.acks.close();
        if notify_window && let Some(window) = self.window.upgrade() {
            window.unregister_surface(self.id);
        }
    }
}

impl SurfaceHandle for SurfaceCore {
    fn id(&self) -> SurfaceId {
        self.id
    }

    fn window_id(&self) -> WindowId {
        self.window_id
    }

    fn attachment_generation(&self) -> AttachmentGeneration {
        self.current_generation()
    }

    fn attached_script_id(&self) -> Option<ScriptContextId> {
        self.inner
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .attached_script
            .as_ref()
            .map(|(_, script)| script.id())
    }

    fn current_metrics(&self) -> Metrics {
        self.inner
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .metrics
    }

    fn update_bounds_in_window(&self, frame_in_window: Rect, pixels: PixelSize) {
        {
            let mut inner = self.inner.lock().unwrap_or_else(|error| error.into_inner());
            if inner.closed {
                return;
            }
            inner.bounds_in_window = frame_in_window;
            inner.pixels = pixels;
        }
        if let Some(window) = self.window.upgrade() {
            window.reproject_surface(self.id);
        }
    }

    fn native_surface_ready(&self, target: SurfaceTarget) {
        let native_id = target.id;
        {
            let mut inner = self.inner.lock().unwrap_or_else(|error| error.into_inner());
            if inner.closed {
                return;
            }
            inner.active_native_surface = Some(native_id);
        }
        self.services
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .surface_attached(native_id);
        self.raster
            .open_native_surface(self.id, target, Arc::clone(&self.acks));
        self.arm_vsync(FrameRateHint::Display);
    }

    fn native_surface_changed(&self, id: SurfaceId, pixels: PixelSize) {
        let metrics = self.current_metrics();
        self.raster
            .change_native_surface(self.id, id, metrics, pixels);
    }

    fn begin_destroy_native_surface(&self, id: SurfaceId) -> DropWait {
        self.retired_surface_gate.fetch_max(id.0, Ordering::AcqRel);
        if self.acks.arm(id) {
            {
                let mut inner = self.inner.lock().unwrap_or_else(|error| error.into_inner());
                if inner.active_native_surface == Some(id) {
                    inner.active_native_surface = None;
                }
            }
            self.cancel_armed_vsync();
            self.raster
                .retire_native_surface(self.id, id, Arc::clone(&self.acks));
        }
        self.acks.waiter()
    }

    fn poll_native_surface_dropped(&self, id: SurfaceId) -> bool {
        self.acks.poll(id)
    }

    fn attach_script(
        &self,
        script: Arc<dyn ScriptHandle>,
        options: AttachScriptOptions,
    ) -> Result<AttachmentGeneration, SessionError> {
        let Some(script_core) = script
            .as_any()
            .downcast_ref::<ScriptCore>()
            .and_then(ScriptCore::self_arc)
        else {
            return Err(SessionError::Runtime);
        };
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

        if !options.restore_from_surface_state {
            *self
                .restoration
                .lock()
                .unwrap_or_else(|error| error.into_inner()) = Restoration::new(None);
        }

        let previous = {
            let inner = self.inner.lock().unwrap_or_else(|error| error.into_inner());
            if inner.closed {
                return Err(SessionError::Runtime);
            }
            inner
                .attached_script
                .as_ref()
                .map(|(generation, prev)| (*generation, Arc::clone(prev)))
        };
        if let Some((prev_gen, prev_script)) = previous {
            prev_script.detach_from_surface(self.id, prev_gen);
        }

        let generation = self.bump_generation();
        let supports_window_drag_regions = self
            .services
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .supports_window_drag_regions();
        let snapshot = {
            let inner = self.inner.lock().unwrap_or_else(|error| error.into_inner());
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
        script_core.attach_to_surface(&self_arc, generation, snapshot)?;
        let script_id = script_core.id();
        {
            let mut inner = self.inner.lock().unwrap_or_else(|error| error.into_inner());
            inner.attached_script = Some((generation, script_core));
        }
        window.note_script_attached(script_id);
        self.arm_vsync(FrameRateHint::Display);
        Ok(generation)
    }

    fn detach_script(&self, keep_snapshot: bool) -> Option<Arc<dyn ScriptHandle>> {
        let detached = {
            let mut inner = self.inner.lock().unwrap_or_else(|error| error.into_inner());
            let taken = inner.attached_script.take();
            if taken.is_some() {
                inner.semantics = None;
                inner.last_platform_views = None;
                if !keep_snapshot {
                    inner.latest_tree = None;
                }
            }
            taken
        };
        let (old_gen, script) = detached?;
        let _ = self.bump_generation();
        self.cancel_armed_vsync();
        let tier = self.raster.latch_snapshot_sync(self.id, keep_snapshot);
        {
            let mut inner = self.inner.lock().unwrap_or_else(|error| error.into_inner());
            inner.snapshot_retained = tier != SnapshotTierKind::None;
            inner.latest_tree = None;
        }
        self.clear_surface_ui_overlays();
        script.detach_from_surface(self.id, old_gen);
        if let Some(window) = self.window.upgrade() {
            window.note_script_detached(script.id());
            window.set_surface_back_enabled(self.id, false);
            window.set_surface_ime_active(self.id, false);
        }
        Some(script as Arc<dyn ScriptHandle>)
    }

    fn evict_script(&self, keep_snapshot: bool) -> EvictReport {
        // Section 4.2 exact 6-step eviction sequence:
        // 1. Atomic bump of attachment_generation (revokes all in-flight FrameOutput/IME/callbacks).
        let revoked_generation = self.bump_generation();
        // 2. Stop CompositorMode & cancel armed vsync (preserves VsyncOwnership.tla invariants).
        self.cancel_armed_vsync();
        let detached = {
            let mut inner = self.inner.lock().unwrap_or_else(|error| error.into_inner());
            let taken = inner.attached_script.take();
            inner.semantics = None;
            inner.last_platform_views = None;
            taken
        };
        // 3. Zero-copy latch Tier 1 GPU SkImage snapshot + theme backdrop color on SharedRasterEngine.
        let tier = self.raster.latch_snapshot_sync(self.id, keep_snapshot);
        let kept_snapshot = keep_snapshot && tier != SnapshotTierKind::None;
        {
            let mut inner = self.inner.lock().unwrap_or_else(|error| error.into_inner());
            inner.snapshot_retained = kept_snapshot;
            inner.latest_tree = None;
        }
        // 4. SurfaceStateStore (Restoration) remains intact on SurfaceCore automatically.
        // 5. Destroy PlatformView instances & clear IME/A11y/Back arbiter immediately.
        self.clear_surface_ui_overlays();
        if let Some(window) = self.window.upgrade() {
            window.set_surface_back_enabled(self.id, false);
            window.set_surface_ime_active(self.id, false);
        }
        // 6. Trigger ScriptScope CancelToken and destroy ImpastoScriptContext (JsVm + Tree) on its lane.
        let evicted_script = detached.map(|(old_gen, script)| {
            let id = script.id();
            script.detach_from_surface(self.id, old_gen);
            script.close_inner();
            if let Some(window) = self.window.upgrade() {
                window.note_script_evicted(id);
            }
            id
        });
        EvictReport {
            evicted_script,
            kept_snapshot,
            revoked_generation,
        }
    }

    fn export_state(&self) -> Option<String> {
        self.restoration
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .saved_state()
    }

    fn import_state(&self, snapshot: Option<&str>) {
        *self
            .restoration
            .lock()
            .unwrap_or_else(|error| error.into_inner()) =
            Restoration::new(snapshot.map(str::to_owned));
    }

    fn snapshot_tier(&self) -> SnapshotTierKind {
        self.raster.snapshot_tier_sync(self.id)
    }

    fn set_backdrop_argb(&self, argb: u32) {
        self.raster.set_backdrop_argb(self.id, argb);
    }

    fn external_textures(&self) -> ExternalTextureRegistry {
        self.textures.clone()
    }

    fn request_focus(&self) {
        if let Some(window) = self.window.upgrade() {
            window.request_surface_focus(self.id);
        }
    }

    fn set_back_enabled(&self, enabled: bool) {
        if let Some(window) = self.window.upgrade() {
            window.set_surface_back_enabled(self.id, enabled);
        }
    }

    fn set_ime_active(&self, active: bool) {
        if let Some(window) = self.window.upgrade() {
            window.set_surface_ime_active(self.id, active);
        }
    }

    fn post_command(&self, command: PlatformCommand) {
        match command {
            PlatformCommand::ExternalTexture { source, frame } => {
                self.raster.apply_external_rgba(self.id, source, frame);
                self.arm_vsync(FrameRateHint::Display);
                return;
            }
            PlatformCommand::ExternalGpuTexture { source, frame } => {
                self.raster.apply_external_gpu(self.id, source, frame);
                self.arm_vsync(FrameRateHint::Display);
                return;
            }
            PlatformCommand::ExternalTextureGeometry { source, geometry } => {
                self.raster
                    .update_external_geometry(self.id, source, geometry);
                self.arm_vsync(FrameRateHint::Display);
                return;
            }
            PlatformCommand::ReloadImage(source) => {
                self.raster.reload_image(source);
                self.arm_vsync(FrameRateHint::Display);
                return;
            }
            PlatformCommand::ImageSchemeChanged(scheme) => {
                self.raster.reload_image_scheme(scheme);
                self.arm_vsync(FrameRateHint::Display);
                return;
            }
            _ => {}
        }
        let target = {
            let inner = self.inner.lock().unwrap_or_else(|error| error.into_inner());
            if inner.closed {
                return;
            }
            inner
                .attached_script
                .as_ref()
                .map(|(generation, script)| (*generation, Arc::clone(script)))
        };
        if let Some((generation, script)) = target {
            script.deliver_command(self.id, generation, command);
        }
    }

    fn post_command_batch(&self, commands: &mut dyn Iterator<Item = PlatformCommand>) {
        let mut script_cmds = Vec::new();
        let mut rearm = false;
        for command in commands {
            match command {
                PlatformCommand::ExternalTexture { source, frame } => {
                    self.raster.apply_external_rgba(self.id, source, frame);
                    rearm = true;
                }
                PlatformCommand::ExternalGpuTexture { source, frame } => {
                    self.raster.apply_external_gpu(self.id, source, frame);
                    rearm = true;
                }
                PlatformCommand::ExternalTextureGeometry { source, geometry } => {
                    self.raster
                        .update_external_geometry(self.id, source, geometry);
                    rearm = true;
                }
                PlatformCommand::ReloadImage(source) => {
                    self.raster.reload_image(source);
                    rearm = true;
                }
                PlatformCommand::ImageSchemeChanged(scheme) => {
                    self.raster.reload_image_scheme(scheme);
                    rearm = true;
                }
                other => script_cmds.push(other),
            }
        }
        if rearm {
            self.arm_vsync(FrameRateHint::Display);
        }
        if script_cmds.is_empty() {
            return;
        }
        let target = {
            let inner = self.inner.lock().unwrap_or_else(|error| error.into_inner());
            if inner.closed {
                return;
            }
            inner
                .attached_script
                .as_ref()
                .map(|(generation, script)| (*generation, Arc::clone(script)))
        };
        if let Some((generation, script)) = target {
            script.deliver_command_batch(self.id, generation, script_cmds);
        }
    }

    #[cfg(debug_assertions)]
    fn post_development(&self, command: PlatformCommand) -> bool {
        let target = {
            let inner = self.inner.lock().unwrap_or_else(|error| error.into_inner());
            if inner.closed {
                return false;
            }
            inner
                .attached_script
                .as_ref()
                .map(|(generation, script)| (*generation, Arc::clone(script)))
        };
        if let Some((generation, script)) = target {
            script.deliver_command(self.id, generation, command);
            true
        } else {
            false
        }
    }

    fn close(&self) {
        self.close_inner(true);
    }
}
