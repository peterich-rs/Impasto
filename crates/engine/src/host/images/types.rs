use std::sync::Arc;

pub use embedder::bridge::ImportExternalFrame;
pub use embedder::types::images::{
    DecodeTarget, ExternalFrame, IMAGE_BODY_LIMIT, ImageDecoder, ImageError, ImageHandle,
    ImageReady, ImageRequest, PackagedDecodeAttempt, covers, scale_bucket, source_log,
};

pub(crate) type ImageLoader = Arc<dyn Fn(ImageRequest) -> bool + Send + Sync>;
