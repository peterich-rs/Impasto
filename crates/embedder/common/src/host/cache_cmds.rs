use super::{UiHost, arm, flush_gpu};
use crate::command::Command;
use crate::error::BootError;
use crate::images::ImageReady;
use std::sync::Arc;

pub(super) fn handle(runtime: &mut UiHost, command: Command) -> Result<bool, BootError> {
    match command {
        Command::Invalidate => invalidate(runtime),
        Command::MemoryWarning => memory_warning(runtime),
        Command::ImageReady(ready) => image_ready(runtime, ready),
        Command::ExternalTexture { source, frame } => external_texture(runtime, source, frame),
        Command::ExternalTextureRejected => {
            runtime
                .graphics
                .post(|g| g.raster.borrow_mut().note_external_rejection());
        }
        Command::ExternalTextureGeometry { source, geometry } => {
            external_geometry(runtime, source, geometry)
        }
        Command::ExternalGpuTexture { source, frame } => {
            external_gpu_texture(runtime, source, frame)
        }
        Command::ReloadImage(source) => reload(runtime, source),
        Command::ImageSchemeChanged(scheme) => {
            runtime.raster_dirty = true;
            runtime.graphics.post(move |graphics| {
                let sources = graphics.images.reload_scheme(&scheme);
                for source in sources {
                    graphics.raster.borrow_mut().forget_texture(&source);
                }
                graphics.alias_guards.retain(|uri, _| {
                    if !uri
                        .split_once(':')
                        .is_some_and(|(s, _)| s.eq_ignore_ascii_case(&scheme))
                    {
                        return true;
                    }
                    super::lock(&graphics.aliases).remove(uri);
                    graphics.raster.borrow_mut().forget_texture(uri);
                    false
                });
                graphics.installed = None;
            });
            arm(runtime);
        }
        _ => {}
    }
    Ok(false)
}

fn invalidate(runtime: &mut UiHost) {
    tracing::debug!(target: "impasto::render::gpu", "invalidate");
    runtime.raster_dirty = true;
    runtime.graphics.post(|graphics| {
        graphics.needs_present = true;
        graphics.frame_retry_at = None;
    });
    runtime.present_retry_at = None;
    arm(runtime);
}

fn memory_warning(runtime: &mut UiHost) {
    runtime.shaper.borrow_mut().trim();
    if let Some(session) = runtime.session.as_mut() {
        super::session_call(|| session.memory_pressure());
    }
    flush_gpu(runtime, "memory");
    runtime.raster_dirty = true;
    runtime.graphics.post(|graphics| {
        graphics.images.trim();
        *super::lock(&graphics.aliases) = Default::default();
        graphics.alias_guards.clear();
    });
    if !runtime.input.is_paused() {
        arm(runtime);
    }
}

fn image_ready(runtime: &mut UiHost, ready: ImageReady) {
    if let ImageReady::Aliased {
        source,
        target,
        generation,
        keep_alive,
    } = ready
    {
        runtime.update_raster(
            move |graphics| {
                if !graphics.images.retire(&source, generation) {
                    return false;
                }
                graphics.images.reload(&source);
                graphics.raster.borrow_mut().forget_texture(&source);
                super::lock(&graphics.aliases).bind(Arc::clone(&source), target);
                graphics.alias_guards.insert(source, keep_alive);
                graphics.installed = None;
                true
            },
            |runtime, accepted| {
                if accepted {
                    runtime.raster_dirty = true;
                    arm(runtime);
                }
            },
        );
        return;
    }
    let decoded = !super::compositor_animation::prefetch_image(runtime, ready.source())
        && matches!(&ready, ImageReady::Decoded(handle) if uses_texture(runtime, &handle.source));
    if decoded {
        runtime.raster_dirty = true;
    }
    runtime.graphics.post(move |graphics| {
        let request_id = match &ready {
            ImageReady::Decoded(handle) => handle.generation,
            ImageReady::Aliased { generation, .. }
            | ImageReady::Missing { generation, .. }
            | ImageReady::Failed { generation, .. } => *generation,
        };
        tracing::event!(name: "image_cache_apply", target: "impasto::io", tracing::Level::DEBUG,
            trace_event = true, queue = "raster", request_id);
        if decoded
            && let ImageReady::Decoded(handle) = &ready
            && graphics.images.accepts(&handle.source, handle.generation)
        {
            if handle.gpu.is_none() {
                graphics.raster.borrow_mut().forget_texture(&handle.source);
            }
            graphics.installed = None;
        }
        if let Some(message) = graphics.images.apply(ready) {
            tracing::error!(target: "impasto::render::image", "{message}");
        }
    });
    arm(runtime);
}

fn reload(runtime: &mut UiHost, source: String) {
    tracing::debug!(target: "impasto::render::image", source, "image reload");
    runtime.raster_dirty = true;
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
    runtime.raster_dirty |= used;
    runtime.graphics.post(move |graphics| {
        if let Some(frame) = graphics.external_gpu.get_mut(&source) {
            frame.geometry_override = Some(geometry);
            if let Some(image) = &mut frame.image {
                image.set_geometry(geometry);
            }
            if used {
                graphics.installed = None;
            }
        }
    });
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
        runtime.raster_dirty = true;
    }
    runtime.graphics.post(move |graphics| {
        if let Some(import) = frame {
            let mut frame = crate::images::ExternalGpuFrame {
                import,
                image: None,
                geometry_override: None,
            };
            frame.import(&mut graphics.raster.borrow_mut());
            if frame.image.is_none() && graphics.raster.borrow().texture_factory().is_some() {
                return;
            }
            graphics.external_gpu.insert(source, frame);
        } else {
            graphics.external_gpu.remove(&source);
            graphics.raster.borrow_mut().forget_texture(&source);
            for alias in super::lock(&graphics.aliases).sources(&source) {
                graphics.raster.borrow_mut().forget_texture(alias);
            }
        }
        if used {
            graphics.installed = None;
        }
    });
    if used && !runtime.input.is_paused() {
        arm(runtime);
    }
}

fn uses_texture(runtime: &UiHost, source: &str) -> bool {
    let aliases = super::lock(&runtime.aliases);
    runtime
        .image_requirements
        .iter()
        .any(|(key, _)| key.as_ref() == source || aliases.target(key) == Some(source))
}
