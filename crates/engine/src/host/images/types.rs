use std::sync::Arc;

pub use embedder::bridge::ImportExternalFrame;
pub use embedder::types::images::{
    DecodeTarget, ExternalFrame, IMAGE_BODY_LIMIT, ImageDecoder, ImageError, ImageHandle,
    ImageReady, ImageRequest, PackagedDecodeAttempt, covers, display_pixel_size, scale_bucket,
    source_log,
};

pub(crate) struct ExternalGpuFrame {
    pub geometry_override: Option<embedder::plugin::FrameGeometry>,
    pub import: ImportExternalFrame,
    pub image: Option<crate::raster::GpuImage>,
}

impl ExternalGpuFrame {
    pub fn import(&mut self, raster: &mut crate::raster::Rasterizer) {
        let imported = (self.import)(raster);
        let box_geometry = imported.as_ref().and_then(embedder::GpuImageBox::geometry);
        self.image = imported
            .and_then(|boxed| boxed.downcast::<crate::raster::GpuImage>().ok())
            .map(|boxed| *boxed);
        if let Some(image) = &mut self.image {
            if let Some(geometry) = self.geometry_override.or(box_geometry) {
                image.geometry = geometry;
            }
            raster.note_external_upload(std::mem::take(&mut image.upload));
        } else if raster.texture_factory().is_some() {
            raster.note_external_rejection();
        }
    }
}

pub(crate) type ImageLoader = Arc<dyn Fn(ImageRequest) -> bool + Send + Sync>;
