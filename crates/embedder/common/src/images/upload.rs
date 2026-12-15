use std::sync::Arc;

use super::{IMAGE_PIXEL_LIMIT, ImageHandle};

/// Uploads a batch of decoded handles using one coalesced GPU submission.
///
/// CPU pixels are retained unchanged if `batch.submit()` fails.
pub fn attach_upload_batch(
    handles: &mut [&mut ImageHandle],
    factory: Option<&raster::TextureFactory>,
) -> Result<(), raster::Status> {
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
        handle.gpu = Some(Box::new(gpu));
        handle.pixels = Arc::from([]);
    }
    Ok(())
}

/// Uploads `handle` when a factory is available, then drops the CPU copy.
pub fn attach_upload(handle: &mut ImageHandle, factory: Option<&raster::TextureFactory>) {
    let _ = attach_upload_batch(&mut [handle], factory);
}

/// Restores straight-alpha RGBA8 from an OS decoder's premultiplied buffer.
pub fn unpremultiply_rgba(pixels: &mut [u8]) {
    for pixel in pixels.as_chunks_mut::<4>().0 {
        let alpha = u16::from(pixel[3]);
        if alpha != 0 && alpha != 255 {
            for channel in &mut pixel[..3] {
                *channel = u8::try_from((u16::from(*channel) * 255 + alpha / 2) / alpha)
                    .unwrap_or(u8::MAX);
            }
        }
    }
}

pub fn pixel_count_ok(size: [u32; 2]) -> bool {
    u64::from(size[0]).saturating_mul(u64::from(size[1])) <= IMAGE_PIXEL_LIMIT
}
