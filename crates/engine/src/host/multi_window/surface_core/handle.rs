//! [`SurfaceHandle`] trait implementation for [`super::SurfaceCore`].
//!
//! Pure metadata, restoration, backdrop, texture, focus, and development-command
//! methods live here directly; all vsync- and scheduling-relevant lifecycle,
//! attachment, and command-routing entrypoints delegate immediately to
//! `surface_core.rs`.

use std::sync::Arc;

use embedder::plugin::ExternalTextureRegistry;
use embedder::types::{PixelSize, Rect};
use embedder::{
    AttachScriptOptions, AttachmentGeneration, DropWait, EvictReport, Metrics, PlatformCommand,
    Restoration, ScriptContextId, ScriptHandle, SessionError, SnapshotTierKind, SurfaceHandle,
    SurfaceId, SurfaceTarget, WindowId,
};

use super::SurfaceCore;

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
        self.lock_inner()
            .attached_script
            .as_ref()
            .map(|(_, script)| script.id())
    }

    fn current_metrics(&self) -> Metrics {
        self.lock_inner().metrics
    }

    fn update_bounds_in_window(&self, frame_in_window: Rect, pixels: PixelSize) {
        {
            let mut inner = self.lock_inner();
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
        self.native_surface_ready_inner(target);
    }

    fn native_surface_changed(&self, id: SurfaceId, pixels: PixelSize) {
        self.native_surface_changed_inner(id, pixels);
    }

    fn begin_destroy_native_surface(&self, id: SurfaceId) -> DropWait {
        self.begin_destroy_native_surface_inner(id)
    }

    fn poll_native_surface_dropped(&self, id: SurfaceId) -> bool {
        self.acks.poll(id)
    }

    fn attach_script(
        &self,
        script: Arc<dyn ScriptHandle>,
        options: AttachScriptOptions,
    ) -> Result<AttachmentGeneration, SessionError> {
        self.attach_script_inner(script, options)
    }

    fn detach_script(&self, keep_snapshot: bool) -> Option<Arc<dyn ScriptHandle>> {
        self.detach_script_inner(keep_snapshot)
    }

    fn evict_script(&self, keep_snapshot: bool) -> EvictReport {
        self.evict_script_inner(keep_snapshot)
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
        self.post_command_inner(command);
    }

    fn post_command_batch(&self, commands: &mut dyn Iterator<Item = PlatformCommand>) {
        self.post_command_batch_inner(commands);
    }

    #[cfg(debug_assertions)]
    fn post_development(&self, command: PlatformCommand) -> bool {
        if let Some((generation, script)) = self.attached_target_if_open() {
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
