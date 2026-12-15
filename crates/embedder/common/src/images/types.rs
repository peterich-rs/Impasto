use std::sync::Arc;

/// Producer frame in straight-alpha sRGB RGBA8. The render thread owns the latest frame.
pub struct ExternalFrame {
    pub cpu_readback: bool,
    pub geometry: impasto::FrameGeometry,
    pub size: [u32; 2],
    pub pixels: Vec<u8>,
}

/// Imports a producer-owned frame on the render thread.
pub type ImportExternalFrame = Box<dyn Fn(&raster::Rasterizer) -> Option<raster::GpuImage> + Send>;

pub(crate) struct ExternalGpuFrame {
    pub geometry_override: Option<impasto::FrameGeometry>,
    pub import: ImportExternalFrame,
    pub image: Option<raster::GpuImage>,
}

impl ExternalGpuFrame {
    pub fn import(&mut self, raster: &mut raster::Rasterizer) {
        self.image = (self.import)(raster);
        if let Some(image) = &mut self.image {
            if let Some(geometry) = self.geometry_override {
                image.geometry = geometry;
            }
            raster.note_external_upload(std::mem::take(&mut image.upload));
        } else if raster.texture_factory().is_some() {
            raster.note_external_rejection();
        }
    }
}

/// Decoded image. `gpu` is set when `io` already uploaded the texture.
#[derive(Debug)]
pub struct ImageHandle {
    pub geometry: impasto::FrameGeometry,
    pub source: Arc<str>,
    pub generation: u64,
    pub size: [u32; 2],
    pub original_size: [u32; 2],
    pub animated: bool,
    pub pixels: Arc<[u8]>,
    /// Present blits this. Empty pixels are fine once it is set.
    pub gpu: Option<Box<raster::GpuImage>>,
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
pub(crate) fn display_pixel_size(
    geometry: impasto::FrameGeometry,
    [width, height]: [u32; 2],
) -> [u32; 2] {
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
        code: engine::session::ImageErrorCode,
        message: String,
    },
}

impl ImageReady {
    pub(crate) fn source(&self) -> &str {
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
        code: engine::session::ImageErrorCode,
        message: String,
    },
    Failed(String),
}

impl ImageError {
    pub fn coded(code: engine::session::ImageErrorCode, message: impl Into<String>) -> Self {
        Self::Coded {
            code,
            message: message.into(),
        }
    }

    #[cfg(test)]
    pub(crate) fn code(&self) -> engine::session::ImageErrorCode {
        match self {
            Self::Missing => engine::session::ImageErrorCode::Missing,
            Self::Coded { code, .. } => *code,
            Self::Failed(_) => engine::session::ImageErrorCode::Decode,
        }
    }

    pub(crate) fn into_parts(self) -> (engine::session::ImageErrorCode, String) {
        match self {
            Self::Missing => (
                engine::session::ImageErrorCode::Missing,
                "Image was not found".to_owned(),
            ),
            Self::Coded { code, message } => (code, message),
            Self::Failed(message) => (engine::session::ImageErrorCode::Decode, message),
        }
    }
}

/// A physical display size rounded up to stable 64-pixel decode buckets.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DecodeTarget([u32; 2]);

impl DecodeTarget {
    pub(crate) fn pixels(self) -> [u32; 2] {
        self.0
    }

    #[expect(
        clippy::cast_possible_truncation,
        reason = "positive bounds are checked and limited before rounding"
    )]
    pub(crate) fn from_layout(extent: [f32; 2], dpr: f32) -> Option<Self> {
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

    fn covers(self, other: Self) -> bool {
        self.0[0] >= other.0[0] && self.0[1] >= other.0[1]
    }
}

pub(super) fn covers(existing: Option<DecodeTarget>, target: Option<DecodeTarget>) -> bool {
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
}

#[derive(Clone, Debug)]
pub struct ImageRequest {
    pub dpr: f32,
    pub cancel: impasto::CancelToken,
    pub source: Arc<str>,
    pub generation: u64,
    pub scale_bucket: u8,
    pub target: Option<DecodeTarget>,
}

pub(crate) type ImageLoader = Arc<dyn Fn(ImageRequest) -> bool + Send + Sync>;

pub const IMAGE_BODY_LIMIT: usize = 4 * 1024 * 1024;
pub const IMAGE_PIXEL_LIMIT: u64 = 8_000_000;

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
