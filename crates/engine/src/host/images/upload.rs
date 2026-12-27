use std::sync::Arc;

pub use embedder::types::images::{pixel_count_ok, unpremultiply_rgba};

use super::ImageHandle;

/// Uploads a batch of decoded handles using one coalesced GPU submission.
///
/// CPU pixels are retained unchanged if `batch.submit()` fails.
pub fn attach_upload_batch(
    handles: &mut [&mut ImageHandle],
    factory: Option<&crate::raster::TextureFactory>,
) -> Result<(), crate::raster::Status> {
    let Some(factory) = factory else {
        return Ok(());
    };
    let mut batch = factory.begin_batch::<usize>();
    for (index, handle) in handles.iter().enumerate() {
        if !handle.pixels.is_empty() {
            let _ = batch.stage_rgba(index, handle.size[0], handle.size[1], &handle.pixels);
        }
    }
    let uploaded = batch.submit()?;
    for item in uploaded {
        let handle = &mut handles[item.key];
        let mut gpu = item.image;
        gpu.geometry = handle.geometry;
        gpu.set_original_size(handle.original_size);
        handle.gpu = Some(embedder::GpuImageBox::new(gpu));
        handle.pixels = Arc::from([]);
    }
    Ok(())
}

/// Uploads `handle` when a factory is available, then drops the CPU copy.
pub fn attach_upload(handle: &mut ImageHandle, factory: Option<&crate::raster::TextureFactory>) {
    let _ = attach_upload_batch(&mut [handle], factory);
}
