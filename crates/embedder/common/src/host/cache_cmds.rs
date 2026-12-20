use super::{Inbox, UiHost, arm, flush_gpu};
use crate::command::Command;
use crate::error::BootError;
use crate::images::{ImageHandle, ImageReady, ImageSink};
use std::sync::{Arc, Weak};

pub(super) struct HostImageSink(Weak<Inbox>);

impl HostImageSink {
    pub(super) fn new(inbox: Weak<Inbox>) -> Self {
        Self(inbox)
    }
}

impl ImageSink for HostImageSink {
    fn on_image_ready(&self, ready: ImageReady) {
        if let Some(inbox) = self.0.upgrade() {
            inbox.post(Command::ImageReady(ready));
        }
    }

    fn on_prefetch_ready(&self, source: Arc<str>, bucket: u8, ready: ImageReady) {
        if let Some(inbox) = self.0.upgrade() {
            inbox.post(Command::PrefetchReady {
                source,
                bucket,
                ready,
            });
        }
    }

    fn on_disk_cache_cleared(&self, id: u64, scope: engine::session::ImageCacheScope) {
        if let Some(inbox) = self.0.upgrade() {
            inbox.post(Command::DiskCacheCleared(id, scope));
        }
    }

    fn on_animation_frame(
        &self,
        bucket: u8,
        handle: ImageHandle,
        playback: Arc<impasto::CancelToken>,
    ) -> bool {
        let Some(inbox) = self.0.upgrade() else {
            return false;
        };
        inbox.post(Command::AnimationFrame {
            bucket,
            handle,
            playback,
        });
        true
    }
}

pub(super) fn handle(runtime: &mut UiHost, command: Command) -> Result<bool, BootError> {
    match command {
        Command::Invalidate => invalidate(runtime),
        Command::MemoryWarning => memory_warning(runtime),
        Command::ImageReady(ready) => image_ready(runtime, ready),
        Command::AnimationFrame {
            bucket,
            handle,
            playback,
        } => animation_frame(runtime, bucket, handle, playback),
        Command::PrefetchReady {
            source,
            bucket,
            ready,
        } => prefetch_ready(runtime, source, bucket, ready),
        Command::DiskCacheCleared(id, scope) => {
            if runtime
                .images
                .pending_cache_clears
                .get(&id)
                .is_some_and(|pending| pending.scope == scope)
            {
                super::ui_frame::complete_cache_clear(runtime, id, false, true);
            }
        }
        Command::ExternalTexture { source, frame } => external_texture(runtime, source, frame),
        Command::ExternalTextureRejected => {
            runtime
                .graphics
                .post(super::RasterHost::note_external_rejection);
        }
        Command::ExternalTextureGeometry { source, geometry } => {
            external_geometry(runtime, source, geometry)
        }
        Command::ExternalGpuTexture { source, frame } => {
            external_gpu_texture(runtime, source, frame)
        }
        Command::PollRetiredTextures => {
            runtime
                .graphics
                .post(super::RasterHost::poll_retired_leases);
        }
        Command::ReloadImage(source) => {
            if let Some(service) = runtime.images.service.as_ref() {
                service.forget_animation(&source);
            }
            reload(runtime, source);
        }
        Command::ImageSchemeChanged(scheme) => {
            if let Some(service) = runtime.images.service.as_ref() {
                service.stop_animation_scheme(&scheme);
            }
            runtime.surface.raster_dirty = true;
            runtime
                .graphics
                .post(move |graphics| graphics.reload_image_scheme(&scheme));
            arm(runtime);
        }
        _ => {}
    }
    Ok(false)
}

fn invalidate(runtime: &mut UiHost) {
    tracing::debug!(target: "impasto::render::gpu", "invalidate");
    runtime.surface.raster_dirty = true;
    runtime.graphics.post(super::RasterHost::invalidate_present);
    runtime.surface.present_retry_at = None;
    arm(runtime);
}

fn memory_warning(runtime: &mut UiHost) {
    if let Some(service) = runtime.images.service.as_ref() {
        service.stop_all_animations();
    }
    runtime.shaper.borrow_mut().trim();
    if let Some(session) = runtime.session.as_mut() {
        super::session_call(|| session.memory_pressure());
        runtime.idle_gc.note_gc_ran(std::time::Instant::now());
    }
    flush_gpu(runtime, "memory");
    runtime.surface.raster_dirty = true;
    runtime
        .graphics
        .post(super::RasterHost::trim_images_and_aliases);
    if !runtime.input.is_paused() {
        arm(runtime);
    }
}

fn image_ready(runtime: &mut UiHost, ready: ImageReady) {
    runtime.images.status_dirty = true;
    arm(runtime);
    if let ImageReady::Aliased {
        source,
        target,
        generation,
        keep_alive,
    } = ready
    {
        runtime.update_raster(
            move |graphics| graphics.bind_image_alias(source, target, generation, keep_alive),
            |runtime, accepted| {
                if accepted {
                    runtime.surface.raster_dirty = true;
                    runtime.images.status_dirty = true;
                    arm(runtime);
                }
            },
        );
        return;
    }
    let decoded = !super::compositor_animation::prefetch_image(runtime, ready.source())
        && matches!(&ready, ImageReady::Decoded(handle) if uses_texture(runtime, &handle.source));
    if decoded {
        runtime.surface.raster_dirty = true;
    }
    runtime
        .graphics
        .post(move |graphics| graphics.apply_image_ready(ready, decoded));
    arm(runtime);
}

fn prefetch_ready(runtime: &mut UiHost, source: Arc<str>, bucket: u8, ready: ImageReady) {
    runtime.images.status_dirty = true;
    arm(runtime);
    let status = match &ready {
        ImageReady::Decoded(_) | ImageReady::Aliased { .. } => Ok(()),
        ImageReady::Missing { .. } => Err((
            engine::session::ImageErrorCode::Missing,
            "image not found".into(),
        )),
        ImageReady::Failed { code, message, .. } => Err((*code, message.clone())),
    };
    if let ImageReady::Decoded(handle) = ready {
        if handle.animated
            && !runtime.input.is_paused()
            && let Some(service) = runtime.images.service.as_ref()
        {
            service
                .sync_active_animations(&runtime.images.requirements, runtime.surface.point_scale);
        }
        runtime
            .graphics
            .post(move |graphics| graphics.apply_prefetched_image(bucket, handle));
    }
    if let Some(session) = runtime.session.as_mut() {
        super::session_call(|| session.image_prefetch_done(source, status));
        arm(runtime);
    }
}

fn animation_frame(
    runtime: &mut UiHost,
    bucket: u8,
    handle: ImageHandle,
    playback: Arc<impasto::CancelToken>,
) {
    if playback.is_cancelled() {
        return;
    }
    let source = Arc::clone(&handle.source);
    if !uses_texture(runtime, &source) {
        if let Some(service) = runtime.images.service.as_ref() {
            service.stop_animation(&source);
        }
        return;
    }
    runtime.surface.raster_dirty = true;
    runtime.graphics.post(move |graphics| {
        if playback.is_cancelled() {
            return;
        }
        graphics.replace_animated_frame(bucket, handle, &source);
    });
    if !runtime.input.is_paused() {
        arm(runtime);
    }
}

fn reload(runtime: &mut UiHost, source: String) {
    tracing::debug!(target: "impasto::render::image", source, "image reload");
    runtime.surface.raster_dirty = true;
    runtime
        .graphics
        .post(move |graphics| graphics.reload_image(&source));
    arm(runtime);
}

fn external_texture(runtime: &mut UiHost, source: String, frame: Option<crate::ExternalFrame>) {
    let frame = frame.map(|frame| -> crate::ImportExternalFrame {
        Box::new(move |raster| {
            let mut image = raster.texture_factory()?.upload_rgba(
                frame.size[0],
                frame.size[1],
                &frame.pixels,
            )?;
            image.geometry = frame.geometry;
            image.upload.external_cpu_readback = u64::from(frame.cpu_readback);
            Some(image)
        })
    });
    external_gpu_texture(runtime, source, frame);
}

fn external_geometry(runtime: &mut UiHost, source: String, geometry: impasto::FrameGeometry) {
    if !geometry.is_valid() {
        return;
    }
    let used = uses_texture(runtime, &source);
    runtime.surface.raster_dirty |= used;
    runtime
        .graphics
        .post(move |graphics| graphics.update_external_geometry(&source, geometry, used));
    if used && !runtime.input.is_paused() {
        arm(runtime);
    }
}

fn external_gpu_texture(
    runtime: &mut UiHost,
    source: String,
    frame: Option<crate::ImportExternalFrame>,
) {
    let used = uses_texture(runtime, &source);
    if used {
        runtime.surface.raster_dirty = true;
    }
    runtime
        .graphics
        .post(move |graphics| graphics.set_external_gpu_texture(source, frame, used));
    if used && !runtime.input.is_paused() {
        arm(runtime);
    }
}

fn uses_texture(runtime: &UiHost, source: &str) -> bool {
    if let Some(node) = source
        .strip_prefix("external:platform-view-")
        .and_then(|id| id.parse::<u64>().ok())
        && runtime
            .accessibility
            .platform_views
            .iter()
            .any(|view| view.node.to_raw() == node)
    {
        return true;
    }
    let aliases = super::lock(&runtime.images.aliases);
    runtime
        .images
        .requirements
        .iter()
        .any(|(key, _)| key.as_ref() == source || aliases.target(key) == Some(source))
}
