//! Platform service callbacks, semantics/platform-view projection, window state
//! forwarding, diagnostics recording, and non-vsync raster command helpers for
//! [`super::SurfaceCore`].

use std::sync::{Arc, MutexGuard};

use embedder::types::semantics_project::{ProjectedNode, Projection};
use embedder::types::{ImeUpdate, PlatformSettings, Rect, WindowDisplay};
use embedder::{AttachmentGeneration, PlatformCommand, Services, SnapshotTierKind};

use super::super::script_core::ScriptCore;
use super::{SurfaceCore, SurfaceStateInner};
use crate::scene::{LayerTree, PlatformViewPlacement, WindowDragRegion};
use crate::semantics::SemanticsPatch;
use crate::session::{ImageCacheScope, ImageErrorCode};

pub(super) struct FrameSideEffects {
    pub(super) drag_regions: Option<Arc<[WindowDragRegion]>>,
    pub(super) ime: Option<ImeUpdate>,
    pub(super) clipboard: Option<String>,
    pub(super) exit: bool,
    pub(super) cursor: Option<crate::style::Cursor>,
    pub(super) semantics_nodes: Option<Vec<ProjectedNode>>,
    pub(super) platform_views: Option<Arc<[PlatformViewPlacement]>>,
}

pub(super) struct ProjectedFrameOverlays {
    pub(super) semantics_nodes: Option<Vec<ProjectedNode>>,
    pub(super) platform_views: Option<Arc<[PlatformViewPlacement]>>,
    pub(super) views_for_raster: Arc<[PlatformViewPlacement]>,
}

impl SurfaceStateInner {
    pub(super) fn project_frame_semantics_and_views(
        &mut self,
        semantics: Option<SemanticsPatch>,
        platform_views: Option<Arc<[PlatformViewPlacement]>>,
        include_pv_semantics: bool,
    ) -> ProjectedFrameOverlays {
        let semantics_nodes = semantics.and_then(|patch| {
            let projection = self
                .semantics
                .get_or_insert_with(|| Projection::new(patch.root));
            projection
                .apply(&patch, include_pv_semantics)
                .map(|nodes| nodes.to_vec())
        });
        let views_for_raster = platform_views
            .clone()
            .or_else(|| self.last_platform_views.clone())
            .unwrap_or_default();
        let platform_views = match platform_views {
            Some(views) => {
                let changed = self
                    .last_platform_views
                    .as_ref()
                    .is_none_or(|prev| !Arc::ptr_eq(prev, &views));
                if changed {
                    self.last_platform_views = Some(Arc::clone(&views));
                    Some(views)
                } else {
                    None
                }
            }
            None => None,
        };
        ProjectedFrameOverlays {
            semantics_nodes,
            platform_views,
            views_for_raster,
        }
    }
}

impl SurfaceCore {
    pub(super) fn lock_services(&self) -> MutexGuard<'_, Box<dyn Services>> {
        self.services
            .lock()
            .unwrap_or_else(|error| error.into_inner())
    }

    pub(super) fn attached_target_if_open(
        &self,
    ) -> Option<(AttachmentGeneration, Arc<ScriptCore>)> {
        let inner = self.lock_inner();
        if inner.closed {
            return None;
        }
        inner
            .attached_script
            .as_ref()
            .map(|(generation, script)| (*generation, Arc::clone(script)))
    }

    pub(in super::super) fn attached_script(&self) -> Option<Arc<ScriptCore>> {
        self.lock_inner()
            .attached_script
            .as_ref()
            .map(|(_, script)| Arc::clone(script))
    }

    pub(in super::super) fn bounds_in_window(&self) -> Rect {
        self.lock_inner().bounds_in_window
    }

    pub(super) fn latch_snapshot_and_clear_tree(&self, keep_snapshot: bool) -> bool {
        let tier = self.raster.latch_snapshot_sync(self.id, keep_snapshot);
        let retained = keep_snapshot && tier != SnapshotTierKind::None;
        let mut inner = self.lock_inner();
        inner.snapshot_retained = retained;
        inner.latest_tree = None;
        retained
    }

    pub(in super::super) fn notify_prefetch_done(
        &self,
        source: Arc<str>,
        status: Result<(), (ImageErrorCode, String)>,
    ) {
        if let Some(script) = self.attached_script() {
            script.notify_prefetch_done(source, status);
        }
    }

    pub(in super::super) fn notify_image_cache_cleared(&self, scope: ImageCacheScope) {
        if let Some(script) = self.attached_script() {
            script.notify_image_cache_cleared(scope);
        }
    }

    pub(in super::super) fn note_script_back_enabled(
        &self,
        generation: AttachmentGeneration,
        enabled: bool,
    ) {
        if self.current_generation() != generation {
            return;
        }
        if let Some(window) = self.window.upgrade() {
            window.set_surface_back_enabled(self.id, enabled);
        }
    }

    pub(in super::super) fn note_script_cursor(
        &self,
        generation: AttachmentGeneration,
        cursor: crate::style::Cursor,
    ) {
        if self.current_generation() != generation {
            return;
        }
        self.lock_services().set_cursor(cursor);
    }

    pub(in super::super) fn note_script_ime(
        &self,
        generation: AttachmentGeneration,
        ime: ImeUpdate,
    ) {
        if self.current_generation() != generation {
            return;
        }
        let active = !matches!(ime, ImeUpdate::Hide);
        self.lock_services().apply_ime(&ime);
        if let Some(window) = self.window.upgrade() {
            window.set_surface_ime_active(self.id, active);
        }
    }

    pub(in super::super) fn note_unhandled_back(&self, generation: AttachmentGeneration) {
        if self.current_generation() != generation {
            return;
        }
        if let Some(window) = self.window.upgrade() {
            window.notify_unhandled_back();
        }
    }

    pub(super) fn apply_frame_side_effects(&self, effects: FrameSideEffects) {
        if let Some(regions) = effects.drag_regions.as_deref()
            && let Some(window) = self.window.upgrade()
        {
            window.update_surface_drag_regions(self.id, regions);
        }
        if effects.ime.is_none()
            && effects.clipboard.is_none()
            && !effects.exit
            && effects.cursor.is_none()
            && effects.semantics_nodes.is_none()
            && effects.platform_views.is_none()
        {
            return;
        }
        let ime_active_update = effects.ime.as_ref().map(|u| !matches!(u, ImeUpdate::Hide));
        {
            let services = self.lock_services();
            if let Some(ime_update) = effects.ime.as_ref() {
                services.apply_ime(ime_update);
            }
            if let Some(cursor) = effects.cursor {
                services.set_cursor(cursor);
            }
            if let Some(nodes) = effects.semantics_nodes.as_deref() {
                services.semantics(nodes);
            }
            if let Some(views) = effects.platform_views.as_deref() {
                services.platform_views(self.id, views);
            }
            if let Some(text) = effects.clipboard.as_deref() {
                let _ = services.set_clipboard(text);
            }
            if effects.exit {
                services.request_exit();
            }
        }
        if let Some(active) = ime_active_update
            && let Some(window) = self.window.upgrade()
        {
            window.set_surface_ime_active(self.id, active);
        }
    }

    pub(super) fn record_frame_diagnostics(&self, present_seq: u64, tree: &Arc<LayerTree>) {
        let Some(hub) = self.diagnostics.as_ref() else {
            return;
        };
        #[cfg(any(debug_assertions, feature = "devtools-server"))]
        hub.note_layers(present_seq, tree);
        if hub.collects_frames() {
            hub.push_frame(crate::host::diagnostics::FrameSample {
                number: present_seq,
                at_ms: crate::host::timing::mono_ms(),
                layers: crate::cast::u32_from_usize(tree.layers.len()),
                presented: true,
                ..Default::default()
            });
        }
    }

    pub(in super::super) fn apply_surface_focus(&self, focused: bool) {
        let target = {
            let mut inner = self.lock_inner();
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

    pub(in super::super) fn apply_window_settings(&self, settings: PlatformSettings) {
        let target = {
            let mut inner = self.lock_inner();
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

    pub(in super::super) fn apply_window_display(&self, display: WindowDisplay) {
        #[cfg(any(debug_assertions, feature = "devtools-server"))]
        if let Some(hub) = self.diagnostics.as_ref() {
            hub.note_refresh_rate(display.refresh_rate);
        }
        let target = {
            let mut inner = self.lock_inner();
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

    pub(super) fn clear_surface_ui_overlays(&self) {
        let services = self.lock_services();
        services.platform_views(self.id, &[]);
        services.apply_ime(&ImeUpdate::Hide);
        services.semantics(&[]);
    }

    /// Applies direct raster external-texture / image-reload commands and returns
    /// `None` when handled, or `Some(command)` if the caller should route it further.
    pub(super) fn try_apply_raster_command(
        &self,
        command: PlatformCommand,
    ) -> Option<PlatformCommand> {
        match command {
            PlatformCommand::ExternalTexture { source, frame } => {
                self.raster.apply_external_rgba(self.id, source, frame);
                None
            }
            PlatformCommand::ExternalGpuTexture { source, frame } => {
                self.raster.apply_external_gpu(self.id, source, frame);
                None
            }
            PlatformCommand::ExternalTextureGeometry { source, geometry } => {
                self.raster
                    .update_external_geometry(self.id, source, geometry);
                None
            }
            PlatformCommand::ReloadImage(source) => {
                self.raster.reload_image(source);
                None
            }
            PlatformCommand::ImageSchemeChanged(scheme) => {
                self.raster.reload_image_scheme(scheme);
                None
            }
            other => Some(other),
        }
    }
}
