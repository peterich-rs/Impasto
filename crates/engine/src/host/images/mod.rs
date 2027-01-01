//! Image bytes decoded on `io` and installed on the render thread.

pub mod animated;
mod assets;
mod cache;
pub(crate) mod disk_cache;
pub(crate) mod remote;
pub(crate) mod service;
mod types;
mod upload;

pub(crate) use assets::decode_data_image;
pub use assets::{asset_image_candidates, read_packaged_file};
pub use cache::ImageCache;
pub(crate) use types::ImageLoader;
pub use types::{
    DecodeTarget, ExternalFrame, IMAGE_BODY_LIMIT, ImageDecoder, ImageError, ImageHandle,
    ImageReady, ImageRequest, ImportExternalFrame, PackagedDecodeAttempt, scale_bucket, source_log,
};
#[cfg(test)]
pub(crate) use upload::attach_upload_batch;
pub use upload::{attach_upload, pixel_count_ok, unpremultiply_rgba};
