//! Cross-platform image decoding traits, asset path helpers, and CPU pixel utilities.

use std::fs::{self, File};
use std::io::ErrorKind;
use std::path::Path;
use std::sync::Arc;

use base64::Engine as _;

use crate::bridge::GpuImageBox;
use crate::plugin::{CancelToken, FrameGeometry};
use crate::types::io::{document_relative, read_asset_bytes};
use crate::types::session_extra::ImageErrorCode;

pub const IMAGE_BODY_LIMIT: usize = 4 * 1024 * 1024;
pub const IMAGE_PIXEL_LIMIT: u64 = 8_000_000;

/// Producer frame in straight-alpha sRGB RGBA8. The render thread owns the latest frame.
pub struct ExternalFrame {
    pub cpu_readback: bool,
    pub geometry: FrameGeometry,
    pub size: [u32; 2],
    pub pixels: Vec<u8>,
}

/// Premultiplication state of a pending native hardware image buffer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HardwareAlphaType {
    Opaque,
    Premultiplied,
    Unpremultiplied,
}

/// Platform-owned native hardware buffer produced on the `io` thread and materialized
/// into a GPU texture on the `raster` thread without CPU pixel staging.
pub trait HardwareImageBuffer: Send + Sync + std::fmt::Debug {
    #[cfg(any(target_os = "android", target_env = "ohos"))]
    fn handle(&self) -> crate::types::HardwareBufferHandle;
    fn size(&self) -> crate::types::PixelSize;
    fn alpha_type(&self) -> HardwareAlphaType;
    /// Straight-alpha sRGB RGBA8 CPU readback fallback when GPU external import
    /// is unavailable or returns `Ok(None)`.
    fn read_rgba_fallback(&self) -> Option<Vec<u8>>;
}

/// Outcome of trying to decode a packaged static image directly from a native asset descriptor.
#[derive(Debug)]
pub enum PackagedDecodeAttempt {
    /// Decoded static image directly without reading the encoded file into a `Vec<u8>`.
    Decoded(ImageHandle),
    /// Multi-frame animated asset, active dev hot-reload override, or compressed/unsupported
    /// descriptor: instructs `pipeline.rs` to fall back to `load_asset_bytes`.
    FallbackToBytes,
}

/// Decoded image. `gpu` is set when `io` already uploaded the texture, and `hardware`
/// holds an unmaterialized native DMA buffer awaiting Raster-thread GPU import.
#[derive(Debug)]
pub struct ImageHandle {
    pub geometry: FrameGeometry,
    pub source: Arc<str>,
    pub generation: u64,
    pub size: [u32; 2],
    pub original_size: [u32; 2],
    pub animated: bool,
    pub pixels: Arc<[u8]>,
    /// Present blits this. Empty pixels are fine once it is set.
    pub gpu: Option<GpuImageBox>,
    /// Pending platform hardware buffer (e.g. OHOS DMA `OH_NativeBuffer`) to be imported
    /// directly into the GPU on the raster thread, avoiding application-side CPU pixel copies.
    pub hardware: Option<Arc<dyn HardwareImageBuffer>>,
}

impl ImageHandle {
    /// Oriented dimensions of the source before decode-time downsampling.
    pub fn natural_size(&self) -> [u32; 2] {
        display_pixel_size(self.geometry, self.original_size)
    }
}

#[expect(
    clippy::cast_possible_truncation,
    reason = "reported display dimensions are rounded to whole pixels"
)]
pub fn display_pixel_size(geometry: FrameGeometry, [width, height]: [u32; 2]) -> [u32; 2] {
    let (width, height) = geometry.display_size(width, height);
    [width.round() as u32, height.round() as u32]
}

#[derive(Debug)]
pub enum ImageReady {
    Decoded(ImageHandle),
    Aliased {
        source: Arc<str>,
        generation: u64,
        target: Arc<str>,
        keep_alive: Option<Arc<dyn std::any::Any + Send + Sync>>,
    },
    Missing {
        source: Arc<str>,
        generation: u64,
    },
    Failed {
        source: Arc<str>,
        generation: u64,
        code: ImageErrorCode,
        message: String,
    },
}

impl ImageReady {
    pub fn source(&self) -> &str {
        match self {
            Self::Decoded(handle) => &handle.source,
            Self::Aliased { source, .. }
            | Self::Missing { source, .. }
            | Self::Failed { source, .. } => source,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ImageError {
    Missing,
    Coded {
        code: ImageErrorCode,
        message: String,
    },
    Failed(String),
}

impl ImageError {
    pub fn coded(code: ImageErrorCode, message: impl Into<String>) -> Self {
        Self::Coded {
            code,
            message: message.into(),
        }
    }

    pub fn code(&self) -> ImageErrorCode {
        match self {
            Self::Missing => ImageErrorCode::Missing,
            Self::Coded { code, .. } => *code,
            Self::Failed(_) => ImageErrorCode::Decode,
        }
    }

    pub fn into_parts(self) -> (ImageErrorCode, String) {
        match self {
            Self::Missing => (ImageErrorCode::Missing, "Image was not found".to_owned()),
            Self::Coded { code, message } => (code, message),
            Self::Failed(message) => (ImageErrorCode::Decode, message),
        }
    }
}

/// A physical display size rounded up to stable 64-pixel decode buckets.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DecodeTarget([u32; 2]);

impl DecodeTarget {
    pub fn pixels(self) -> [u32; 2] {
        self.0
    }

    #[expect(
        clippy::cast_possible_truncation,
        reason = "positive bounds are checked and limited before rounding"
    )]
    pub fn from_layout(extent: [f32; 2], dpr: f32) -> Option<Self> {
        let extent = extent.map(|value| value * dpr);
        if extent
            .iter()
            .any(|value| !value.is_finite() || *value <= 0.0 || *value > 8192.0)
        {
            return None;
        }
        Some(Self(
            extent.map(|value| (value.ceil() as u32).next_multiple_of(64)),
        ))
    }

    /// Aspect-preserving dimensions sufficient for either fit or crop.
    #[expect(
        clippy::cast_possible_truncation,
        reason = "rounded dimensions never exceed u32 source dimensions"
    )]
    pub fn fit(self, source: [u32; 2]) -> [u32; 2] {
        let factor = self
            .0
            .into_iter()
            .zip(source)
            .map(|(goal, dimension)| f64::from(goal) / f64::from(dimension.max(1)))
            .fold(0.0_f64, f64::max)
            .min(1.0);
        source.map(|value| (f64::from(value) * factor).ceil() as u32)
    }

    pub fn covers(self, other: Self) -> bool {
        self.0[0] >= other.0[0] && self.0[1] >= other.0[1]
    }
}

pub fn covers(existing: Option<DecodeTarget>, target: Option<DecodeTarget>) -> bool {
    match (existing, target) {
        (None, _) => true,
        (Some(existing), Some(target)) => existing.covers(target),
        (Some(_), None) => false,
    }
}

/// Reads one source. Called only on the `io` thread.
pub trait ImageDecoder: Send + Sync {
    fn read_packaged_asset(&self, _relative: &str, _limit: usize) -> Result<Arc<[u8]>, String> {
        Err("the host has no packaged assets".to_owned())
    }

    fn decode(&self, source: &str) -> Result<ImageHandle, ImageError>;

    fn decode_at(&self, source: &str, scale_bucket: u8) -> Result<ImageHandle, ImageError> {
        let _ = scale_bucket;
        self.decode(source)
    }

    fn decode_sized(
        &self,
        source: &str,
        scale_bucket: u8,
        _target: Option<DecodeTarget>,
    ) -> Result<ImageHandle, ImageError> {
        self.decode_at(source, scale_bucket)
    }

    fn decode_bytes_sized(
        &self,
        source: &str,
        bytes: &[u8],
        _target: Option<DecodeTarget>,
    ) -> Result<ImageHandle, ImageError> {
        self.decode_bytes(source, bytes)
    }

    fn decode_bytes(&self, source: &str, bytes: &[u8]) -> Result<ImageHandle, ImageError> {
        let _ = (source, bytes);
        Err(ImageError::Failed(
            "image bytes decoder is not linked".into(),
        ))
    }

    fn load_asset_bytes(
        &self,
        _source: &str,
        _scale_bucket: u8,
    ) -> Option<Result<Arc<[u8]>, ImageError>> {
        None
    }

    /// Attempts to decode a packaged static image directly from a native asset descriptor
    /// without reading the encoded file into memory. Returns `None` when not supported by
    /// the platform decoder or when the asset is missing.
    fn try_decode_packaged_sized(
        &self,
        _source: &str,
        _scale_bucket: u8,
        _target: Option<DecodeTarget>,
        _max_encoded_bytes: usize,
    ) -> Option<Result<PackagedDecodeAttempt, ImageError>> {
        None
    }
}

#[derive(Clone, Debug)]
pub struct ImageRequest {
    pub dpr: f32,
    pub cancel: CancelToken,
    pub source: Arc<str>,
    pub generation: u64,
    pub scale_bucket: u8,
    pub target: Option<DecodeTarget>,
}

/// Density bucket for `point_scale`. 1, 2, or 3.
pub fn scale_bucket(point_scale: f32) -> u8 {
    if !point_scale.is_finite() || point_scale < 1.5 {
        1
    } else if point_scale < 2.5 {
        2
    } else {
        3
    }
}

/// Scheme and host only. Query strings stay out of logs.
pub fn source_log(source: &str) -> String {
    if let Some(rest) = source.strip_prefix("https://") {
        let host = rest.split(['/', '?', '#']).next().unwrap_or(rest);
        format!("https://{host}")
    } else if let Some(rest) = source.strip_prefix("http://") {
        let host = rest.split(['/', '?', '#']).next().unwrap_or(rest);
        format!("http://{host}")
    } else if let Some(rest) = source.strip_prefix("asset:") {
        let name = rest.split(['?', '#']).next().unwrap_or(rest);
        format!("asset:{name}")
    } else if source.starts_with("data:")
        || source.starts_with("sandbox:")
        || source.starts_with("file:")
    {
        source
            .split_once(':')
            .map_or("image:", |(scheme, _)| scheme)
            .to_owned()
    } else {
        source.split(['?', '#']).next().unwrap_or(source).to_owned()
    }
}

/// Candidate paths for a packaged image, in order of the requested pixel density.
pub fn asset_image_candidates(source: &str, scale_bucket: u8) -> Vec<String> {
    const EXTENSIONS: &[&str] = &["png", "jpg", "jpeg", "webp", "gif"];
    let Some(name) = source.strip_prefix("asset:") else {
        return Vec::new();
    };
    let Ok(name) = document_relative(name) else {
        return Vec::new();
    };
    let explicit;
    let (stem, extensions) = match name.rsplit_once('.') {
        Some((stem, ext)) if EXTENSIONS.contains(&ext) => {
            explicit = [ext];
            (stem, explicit.as_slice())
        }
        _ => (name.as_str(), EXTENSIONS),
    };
    if stem.ends_with("@2x") || stem.ends_with("@3x") {
        return extensions
            .iter()
            .map(|ext| format!("{stem}.{ext}"))
            .collect();
    }
    let densities = match scale_bucket {
        3 => ["@3x", "@2x", ""],
        2 => ["@2x", "@3x", ""],
        _ => ["", "@2x", "@3x"],
    };
    densities
        .into_iter()
        .flat_map(|density| {
            extensions
                .iter()
                .map(move |ext| format!("{stem}{density}.{ext}"))
        })
        .collect()
}

/// Read a bounded resource from a directory-backed application bundle.
pub fn read_packaged_file(root: &Path, relative: &str, limit: usize) -> Result<Arc<[u8]>, String> {
    #[cfg(debug_assertions)]
    {
        use crate::dev_channel::AssetOverride;
        match crate::dev_channel::asset_override(relative) {
            AssetOverride::File(path) => {
                let file = File::open(path).map_err(|error| error.to_string())?;
                let len =
                    usize::try_from(file.metadata().map_err(|error| error.to_string())?.len())
                        .map_err(|error| error.to_string())?;
                return read_asset_bytes(file, len, limit);
            }
            AssetOverride::Removed => return Err("asset was removed during development".to_owned()),
            AssetOverride::Packaged => {}
        }
    }
    let root = root.canonicalize().map_err(|error| error.to_string())?;
    let path = root
        .join(relative)
        .canonicalize()
        .map_err(|error| error.to_string())?;
    if !path.starts_with(&root) || !path.is_file() {
        return Err("asset is outside the package".to_owned());
    }
    let file = File::open(path).map_err(|error| error.to_string())?;
    let length = file.metadata().map_err(|error| error.to_string())?.len();
    let length = usize::try_from(length).map_err(|error| error.to_string())?;
    read_asset_bytes(file, length, limit)
}

pub fn load_packaged_asset_bytes(
    root: &Path,
    source: &str,
    scale_bucket: u8,
) -> Option<Result<Arc<[u8]>, ImageError>> {
    for relative in asset_image_candidates(source, scale_bucket) {
        #[cfg(debug_assertions)]
        let path = match crate::dev_channel::asset_override(&relative) {
            crate::dev_channel::AssetOverride::File(path) => path,
            crate::dev_channel::AssetOverride::Removed => continue,
            crate::dev_channel::AssetOverride::Packaged => root.join(&relative),
        };
        #[cfg(not(debug_assertions))]
        let path = root.join(relative);
        match fs::read(&path) {
            Ok(bytes) => return Some(Ok(Arc::from(bytes))),
            Err(error) if error.kind() == ErrorKind::NotFound => {}
            Err(error) => {
                return Some(Err(ImageError::Failed(format!(
                    "failed to read {}: {error}",
                    path.display()
                ))));
            }
        }
    }
    None
}

pub fn decode_data_image(source: &str) -> Result<Arc<[u8]>, ImageError> {
    let invalid = || ImageError::coded(ImageErrorCode::Decode, "invalid data image");
    let unsupported = || ImageError::coded(ImageErrorCode::Unsupported, "invalid data image");
    let over_limit = || ImageError::coded(ImageErrorCode::TooLarge, "image body exceeds limit");
    let (media, data) = source.split_once(',').ok_or_else(invalid)?;
    if data.len() > IMAGE_BODY_LIMIT.div_ceil(3) * 4 {
        return Err(over_limit());
    }
    let valid_signature: fn(&[u8]) -> bool = match media {
        "data:image/png;base64" => |bytes| bytes.starts_with(b"\x89PNG\r\n\x1a\n"),
        "data:image/jpeg;base64" => |bytes| bytes.starts_with(b"\xff\xd8\xff"),
        "data:image/webp;base64" => {
            |bytes| bytes.starts_with(b"RIFF") && bytes.get(8..12) == Some(b"WEBP")
        }
        "data:image/gif;base64" => {
            |bytes| bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a")
        }
        _ => return Err(unsupported()),
    };
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(data)
        .map_err(|_| invalid())?;
    if bytes.len() > IMAGE_BODY_LIMIT {
        return Err(over_limit());
    }
    if !valid_signature(&bytes) {
        return Err(invalid());
    }
    Ok(bytes.into())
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

#[cfg(test)]
mod tests {
    use super::asset_image_candidates;

    #[test]
    fn imported_images_keep_their_format_and_select_the_matching_scale() {
        assert_eq!(
            asset_image_candidates("asset:photos/card.webp", 2),
            [
                "photos/card@2x.webp",
                "photos/card@3x.webp",
                "photos/card.webp"
            ]
        );
        assert_eq!(
            asset_image_candidates("asset:card@2x.png", 3),
            ["card@2x.png"]
        );
        assert_eq!(asset_image_candidates("asset:card", 1)[0], "card.png");
        assert!(asset_image_candidates("asset:../card", 1).is_empty());
    }
}
