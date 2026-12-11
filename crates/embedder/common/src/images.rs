//! Image bytes decoded on `io` and installed on the render thread.

mod aliases;
pub mod animated;
pub(crate) mod disk_cache;
pub(crate) mod remote;
pub(crate) use aliases::AliasIndex;

use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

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

fn covers(existing: Option<DecodeTarget>, target: Option<DecodeTarget>) -> bool {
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

/// Candidate paths for a packaged image, in order of the requested pixel density.
pub fn asset_image_candidates(source: &str, scale_bucket: u8) -> Vec<String> {
    const EXTENSIONS: &[&str] = &["png", "jpg", "jpeg", "webp", "gif"];
    let Some(name) = source.strip_prefix("asset:") else {
        return Vec::new();
    };
    let Ok(name) = engine::session::document_relative(name) else {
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
pub fn read_packaged_file(
    root: &std::path::Path,
    relative: &str,
    limit: usize,
) -> Result<Arc<[u8]>, String> {
    use std::fs::File;

    #[cfg(debug_assertions)]
    {
        use crate::dev_channel::AssetOverride;
        match crate::dev_channel::asset_override(relative) {
            AssetOverride::File(path) => {
                let file = File::open(path).map_err(|error| error.to_string())?;
                let len =
                    usize::try_from(file.metadata().map_err(|error| error.to_string())?.len())
                        .map_err(|error| error.to_string())?;
                return engine::session::read_asset_bytes(file, len, limit);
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
    engine::session::read_asset_bytes(file, length, limit)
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

#[derive(Clone, Debug, Hash, PartialEq, Eq)]
struct CacheKey {
    source: Arc<str>,
    bucket: u8,
}

#[derive(Debug)]
enum Entry {
    Ready {
        handle: ImageHandle,
        bytes: usize,
        used_frame: u64,
        target: Option<DecodeTarget>,
    },
    Missing {
        at: Instant,
    },
    Failed {
        at: Instant,
        code: engine::session::ImageErrorCode,
        message: String,
    },
}

const MISSING_TTL: Duration = Duration::from_secs(30);
const FAILED_TTL: Duration = Duration::from_secs(5);
const READY_LIMIT: usize = 64;
const BYTE_BUDGET: usize = 32 * 1024 * 1024;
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

struct PendingImage {
    generation: u64,
    target: Option<DecodeTarget>,
    cancel: impasto::CancelToken,
}

impl Drop for PendingImage {
    fn drop(&mut self) {
        self.cancel.cancel();
    }
}

type ImageSnapshot = (
    String,
    u32,
    u32,
    Arc<[u8]>,
    impasto::FrameGeometry,
    [u32; 2],
);

/// Render-thread cache. Pending sources are not inserted until [`ImageReady`].
pub struct ImageCache {
    entries: HashMap<CacheKey, Entry>,
    pending: HashMap<CacheKey, PendingImage>,
    targets: HashMap<Arc<str>, DecodeTarget>,
    failed_upgrades: HashMap<CacheKey, Instant>,
    frame: u64,
    logged_missing: HashSet<CacheKey>,
    logged_over_budget: bool,
    counts: HashMap<Arc<str>, u32>,
    pinned: HashSet<CacheKey>,
}

impl ImageCache {
    pub(crate) fn status(
        &self,
        source: &Arc<str>,
        bucket: u8,
    ) -> Option<engine::session::ImageLoadStatus> {
        use engine::session::ImageLoadStatus;
        let key = CacheKey {
            source: Arc::clone(source),
            bucket,
        };
        let entry = self.entries.get(&key)?;
        if !self.fresh(entry) {
            return None;
        }
        Some(match entry {
            Entry::Ready { handle, .. } => {
                let [width, height] = handle.natural_size();
                ImageLoadStatus::Loaded { width, height }
            }
            Entry::Missing { .. } => ImageLoadStatus::Missing,
            Entry::Failed { code, message, .. } => ImageLoadStatus::Failed {
                code: *code,
                message: message.clone(),
            },
        })
    }
    pub fn new() -> Self {
        Self {
            entries: HashMap::new(),
            pending: HashMap::new(),
            targets: HashMap::new(),
            failed_upgrades: HashMap::new(),
            frame: 0,
            logged_missing: HashSet::new(),
            logged_over_budget: false,
            counts: HashMap::new(),
            pinned: HashSet::new(),
        }
    }

    pub fn begin_frame(&mut self) {
        self.frame = self.frame.wrapping_add(1);
        self.failed_upgrades
            .retain(|key, at| at.elapsed() < FAILED_TTL && self.entries.contains_key(key));
    }

    pub(crate) fn set_layout_targets(&mut self, extents: HashMap<Arc<str>, [f32; 2]>, scale: f32) {
        self.targets = extents
            .into_iter()
            .filter_map(|(source, extent)| {
                DecodeTarget::from_layout(extent, scale).map(|target| (source, target))
            })
            .collect();
    }

    pub(crate) fn retire(&mut self, source: &str, generation: u64) -> bool {
        let key = self
            .pending
            .iter()
            .find(|(key, p)| key.source.as_ref() == source && p.generation == generation)
            .map(|(key, _)| key.clone());
        key.is_some_and(|key| self.pending.remove(&key).is_some())
    }

    pub(crate) fn accepts(&self, source: &str, generation: u64) -> bool {
        self.pending
            .iter()
            .any(|(key, pending)| key.source.as_ref() == source && pending.generation == generation)
    }

    pub fn pin_sources<'a>(&mut self, sources: impl IntoIterator<Item = &'a str>, bucket: u8) {
        self.pinned.clear();
        for source in sources {
            let key = CacheKey {
                source: Arc::from(source),
                bucket,
            };
            if matches!(self.entries.get(&key), Some(Entry::Ready { .. })) {
                self.pinned.insert(key);
            }
        }
    }

    pub fn snapshot_requirements(
        &mut self,
        requirements: &[(Arc<str>, bool)],
        bucket: u8,
    ) -> Vec<ImageSnapshot> {
        self.pin_sources(
            requirements.iter().map(|(source, _)| source.as_ref()),
            bucket,
        );
        self.snapshot_pinned(
            requirements.iter().map(|(source, _)| source.as_ref()),
            bucket,
        )
    }

    fn snapshot_pinned<'a>(
        &mut self,
        sources: impl IntoIterator<Item = &'a str>,
        bucket: u8,
    ) -> Vec<ImageSnapshot> {
        let mut out = Vec::new();
        for source in sources {
            let key = CacheKey {
                source: Arc::from(source),
                bucket,
            };
            if let Some(Entry::Ready {
                handle, used_frame, ..
            }) = self.entries.get_mut(&key)
            {
                *used_frame = self.frame;
                out.push((
                    source.to_owned(),
                    handle.size[0],
                    handle.size[1],
                    Arc::clone(&handle.pixels),
                    handle.geometry,
                    handle.original_size,
                ));
            }
        }
        out
    }

    pub(crate) fn is_ready(&self, source: &str, bucket: u8) -> bool {
        let key = CacheKey {
            source: Arc::from(source),
            bucket,
        };
        matches!(self.entries.get(&key), Some(Entry::Ready { .. }))
    }

    #[allow(dead_code, reason = "hosts ask whether a decode is already cached")]
    pub fn contains(&self, source: &str, bucket: u8) -> bool {
        let key = CacheKey {
            source: Arc::from(source),
            bucket,
        };
        self.entries
            .get(&key)
            .is_some_and(|entry| self.fresh(entry))
    }

    pub fn is_pending(&self, source: &str, bucket: u8) -> bool {
        let key = CacheKey {
            source: Arc::from(source),
            bucket,
        };
        self.pending.contains_key(&key)
    }

    pub fn is_negative(&self, source: &str, bucket: u8) -> bool {
        let key = CacheKey {
            source: Arc::from(source),
            bucket,
        };
        match self.entries.get(&key) {
            Some(entry @ (Entry::Missing { .. } | Entry::Failed { .. })) => self.fresh(entry),
            _ => false,
        }
    }

    /// One log line for a required image that is missing or failed.
    pub fn take_required_log(&mut self, source: &str, bucket: u8) -> Option<String> {
        let key = CacheKey {
            source: Arc::from(source),
            bucket,
        };
        let kind = match self.entries.get(&key) {
            Some(Entry::Missing { .. }) => "missing",
            Some(Entry::Failed { .. }) => "failed",
            _ => return None,
        };
        self.logged_missing
            .insert(key)
            .then(|| format!("image {kind}: {}", source_log(source)))
    }

    fn fresh(&self, entry: &Entry) -> bool {
        match entry {
            Entry::Ready { .. } => true,
            Entry::Missing { at } => at.elapsed() < MISSING_TTL,
            Entry::Failed { at, .. } => at.elapsed() < FAILED_TTL,
        }
    }

    /// Marks `source` pending and returns the request to send to the IO thread.
    /// A second call while the first is in flight returns `None`.
    #[cfg(test)]
    pub fn request(&mut self, source: &str, bucket: u8) -> Option<ImageRequest> {
        self.request_at_scale(source, bucket, f32::from(bucket))
    }

    pub(crate) fn request_at_scale(
        &mut self,
        source: &str,
        bucket: u8,
        dpr: f32,
    ) -> Option<ImageRequest> {
        let key = CacheKey {
            source: Arc::from(source),
            bucket,
        };
        let target = self.targets.get(source).copied();
        let upgrading = matches!(self.entries.get(&key), Some(Entry::Ready { .. }));
        if self.pending.contains_key(&key)
            || self
                .failed_upgrades
                .get(&key)
                .is_some_and(|at| at.elapsed() < FAILED_TTL)
        {
            return None;
        }
        match self.entries.get(&key) {
            Some(Entry::Ready {
                target: existing, ..
            }) if covers(*existing, target) => return None,
            Some(entry) if !upgrading && self.fresh(entry) => return None,
            _ => {}
        }
        if !upgrading {
            self.entries.remove(&key);
            self.logged_missing.remove(&key);
        }
        static NEXT_REQUEST: AtomicU64 = AtomicU64::new(1);
        let generation = NEXT_REQUEST.fetch_add(1, Ordering::Relaxed);
        let cancel = impasto::CancelToken::new();
        self.pending.insert(
            key.clone(),
            PendingImage {
                generation,
                target,
                cancel: cancel.clone(),
            },
        );
        Some(ImageRequest {
            dpr,
            cancel,
            source: key.source,
            generation,
            scale_bucket: bucket,
            target,
        })
    }

    /// Installs a decode result. A stale generation is ignored.
    /// Returns a log line the first time a missing or failed image is recorded.
    pub fn apply(&mut self, ready: ImageReady) -> Option<String> {
        let (source, generation) = match &ready {
            ImageReady::Decoded(handle) => (Arc::clone(&handle.source), handle.generation),
            ImageReady::Aliased {
                source, generation, ..
            }
            | ImageReady::Missing { source, generation }
            | ImageReady::Failed {
                source, generation, ..
            } => (Arc::clone(source), *generation),
        };
        let (key, target) = self.pending.iter().find_map(|(key, pending)| {
            (key.source == source && pending.generation == generation)
                .then(|| (key.clone(), pending.target))
        })?;
        self.pending.remove(&key);
        let upgrading = matches!(self.entries.get(&key), Some(Entry::Ready { .. }));
        if upgrading
            && !matches!(&ready, ImageReady::Decoded(handle) if pixel_count_ok(handle.size))
        {
            self.failed_upgrades.insert(key, Instant::now());
            return None;
        }
        match ready {
            ImageReady::Aliased { .. } => None,
            ImageReady::Decoded(handle) => {
                if !pixel_count_ok(handle.size) {
                    self.entries.insert(
                        key,
                        Entry::Failed {
                            at: Instant::now(),
                            code: engine::session::ImageErrorCode::TooLarge,
                            message: "image pixel count exceeds limit".to_owned(),
                        },
                    );
                    return Some(format!(
                        "image failed: {} (pixel limit)",
                        source_log(&source)
                    ));
                }
                let bytes = if handle.gpu.is_some() {
                    handle.size[0]
                        .saturating_mul(handle.size[1])
                        .saturating_mul(4) as usize
                } else {
                    handle.pixels.len()
                };
                let previous = upgrading.then(|| self.entries.remove(&key)).flatten();
                if !self.admit_ready(bytes) {
                    if let Some(previous) = previous {
                        self.failed_upgrades.insert(key.clone(), Instant::now());
                        self.entries.insert(key, previous);
                        return None;
                    }
                    self.entries.insert(
                        key,
                        Entry::Failed {
                            at: Instant::now(),
                            code: engine::session::ImageErrorCode::TooLarge,
                            message: "image cache over budget".to_owned(),
                        },
                    );
                    if !self.logged_over_budget {
                        self.logged_over_budget = true;
                        return Some("image cache over budget".to_owned());
                    }
                    return None;
                }
                self.failed_upgrades.remove(&key);
                self.entries.insert(
                    key,
                    Entry::Ready {
                        handle,
                        bytes,
                        used_frame: 0,
                        target,
                    },
                );
                None
            }
            ImageReady::Missing { source, .. } => {
                self.entries
                    .insert(key.clone(), Entry::Missing { at: Instant::now() });
                self.logged_missing
                    .insert(key)
                    .then(|| format!("image missing: {}", source_log(&source)))
            }
            ImageReady::Failed {
                source,
                code,
                message,
                ..
            } => {
                self.entries.insert(
                    key.clone(),
                    Entry::Failed {
                        at: Instant::now(),
                        code,
                        message: message.clone(),
                    },
                );
                self.logged_missing
                    .insert(key)
                    .then(|| format!("image failed: {} ({message})", source_log(&source)))
            }
        }
    }

    fn admit_ready(&mut self, bytes: usize) -> bool {
        self.admit_ready_delta(1, bytes, None)
    }

    fn admit_ready_delta(
        &mut self,
        extra_count: usize,
        extra_bytes: usize,
        protected: Option<&CacheKey>,
    ) -> bool {
        if extra_count == 0 && extra_bytes == 0 {
            return true;
        }
        let (count, bytes) = self.ready_usage();
        let mut count = count.saturating_add(extra_count);
        let mut bytes = bytes.saturating_add(extra_bytes);
        if count <= READY_LIMIT && bytes <= BYTE_BUDGET {
            return true;
        }
        let mut victims: Vec<_> = self
            .entries
            .iter()
            .filter_map(|(key, entry)| match entry {
                Entry::Ready {
                    bytes, used_frame, ..
                } if !self.pinned.contains(key) && Some(key) != protected => {
                    Some((key.clone(), *used_frame, *bytes))
                }
                _ => None,
            })
            .collect();
        victims.sort_unstable_by_key(|(_, used, _)| *used);
        for (index, (_, _, size)) in victims.iter().enumerate() {
            count -= 1;
            bytes -= size;
            if count <= READY_LIMIT && bytes <= BYTE_BUDGET {
                for (key, _, _) in &victims[..=index] {
                    self.entries.remove(key);
                }
                return true;
            }
        }
        false
    }

    fn ready_usage(&self) -> (usize, usize) {
        let mut count = 0;
        let mut bytes = 0;
        for entry in self.entries.values() {
            if let Entry::Ready { bytes: size, .. } = entry {
                count += 1;
                bytes += *size;
            }
        }
        (count, bytes)
    }

    /// Drops decoded pixels and in-flight keys. A late decode for the old generation is ignored.
    /// Retains uploaded textures into the raster cache for this scale bucket.
    /// Submit then blits them and does not create textures on the render thread.
    pub fn install_uploaded(&self, raster: &mut raster::Rasterizer, bucket: u8) {
        for (key, entry) in &self.entries {
            if key.bucket != bucket {
                continue;
            }
            if let Entry::Ready { handle, .. } = entry
                && let Some(gpu) = &handle.gpu
            {
                raster.install_uploaded(key.source.as_ref(), gpu);
            }
        }
    }

    pub(crate) fn reload_scheme(&mut self, scheme: &str) -> HashSet<Arc<str>> {
        let keys: HashSet<_> = self
            .entries
            .keys()
            .chain(self.pending.keys())
            .filter(|key| {
                key.source
                    .split_once(':')
                    .is_some_and(|(s, _)| s.eq_ignore_ascii_case(scheme))
            })
            .map(|key| Arc::clone(&key.source))
            .collect();
        for key in &keys {
            self.reload(key);
        }
        keys
    }

    pub fn trim(&mut self) {
        self.entries.clear();
        self.pending.clear();
        self.targets.clear();
        self.failed_upgrades.clear();
        self.logged_missing.clear();
        self.pinned.clear();
    }

    pub(crate) fn clear_inactive_memory_sources(&mut self) -> Vec<Arc<str>> {
        let active = |key: &CacheKey| {
            self.counts.get(&key.source).copied().unwrap_or(0) > 0 || self.pinned.contains(key)
        };
        let mut sources = HashSet::new();
        self.entries.retain(|key, _| {
            if active(key) {
                return true;
            }
            sources.insert(Arc::clone(&key.source));
            false
        });
        self.pending.retain(|key, _| active(key));
        self.failed_upgrades
            .retain(|key, _| active(key) && self.entries.contains_key(key));
        self.logged_missing
            .retain(|key| active(key) && self.entries.contains_key(key));
        for key in &self.pinned {
            sources.remove(&key.source);
        }
        sources.into_iter().collect()
    }

    /// Stores a completed background prefetch into the render-thread cache without
    /// evicting already-active items if over budget.
    pub(crate) fn apply_prefetched(&mut self, bucket: u8, handle: ImageHandle) {
        if !pixel_count_ok(handle.size) {
            return;
        }
        let key = CacheKey {
            source: Arc::clone(&handle.source),
            bucket,
        };
        if matches!(self.entries.get(&key), Some(Entry::Ready { .. })) {
            return;
        }
        let bytes = if handle.gpu.is_some() {
            handle.size[0]
                .saturating_mul(handle.size[1])
                .saturating_mul(4) as usize
        } else {
            handle.pixels.len()
        };
        if !self.admit_ready(bytes) {
            return;
        }
        self.entries.insert(
            key,
            Entry::Ready {
                handle,
                bytes,
                used_frame: self.frame,
                target: None,
            },
        );
    }

    /// Replaces the current displayed frame of an active animated image without triggering a reload.
    pub(crate) fn replace_animated_frame(&mut self, bucket: u8, handle: ImageHandle) -> bool {
        if !pixel_count_ok(handle.size)
            || self.counts.get(&handle.source).copied().unwrap_or(0) == 0
        {
            return false;
        }
        let key = CacheKey {
            source: Arc::clone(&handle.source),
            bucket,
        };
        let bytes = if handle.gpu.is_some() {
            handle.size[0]
                .saturating_mul(handle.size[1])
                .saturating_mul(4) as usize
        } else {
            handle.pixels.len()
        };
        let (existing_count, existing_bytes, target) = match self.entries.get(&key) {
            Some(Entry::Ready { bytes, target, .. }) => (1, *bytes, *target),
            _ => (0, 0, None),
        };
        if !self.admit_ready_delta(
            1 - existing_count,
            bytes.saturating_sub(existing_bytes),
            Some(&key),
        ) {
            return false;
        }
        self.entries.insert(
            key,
            Entry::Ready {
                handle,
                bytes,
                used_frame: self.frame,
                target,
            },
        );
        true
    }

    /// CPU-only entries can still be uploaded. GPU-only entries are requested
    /// from their source again. Completions for retired work lose their ticket.
    pub fn invalidate_gpu(&mut self) {
        self.entries.retain(|_, entry| match entry {
            Entry::Ready { handle, .. } => handle.gpu.is_none(),
            _ => true,
        });
        self.pending.clear();
    }

    /// Drop cache entries and retire in-flight tickets for `source`.
    ///
    /// The shell posts [`crate::Command::ReloadImage`], which also arms one frame.
    pub fn reload(&mut self, source: &str) {
        self.entries.retain(|key, _| key.source.as_ref() != source);
        self.pending.retain(|key, _| key.source.as_ref() != source);
        self.failed_upgrades
            .retain(|key, _| key.source.as_ref() != source);
        self.logged_missing
            .retain(|key| key.source.as_ref() != source);
    }

    /// Cancel in-flight decodes for sources whose live count became 0.
    pub fn sync_counts(&mut self, counts: &HashMap<Arc<str>, u32>) {
        let previous = std::mem::take(&mut self.counts);
        for (source, count) in counts {
            self.counts.insert(Arc::clone(source), *count);
            let was = previous.get(source).copied().unwrap_or(0);
            if was != 0 && *count == 0 {
                self.cancel_source(source);
            }
        }
        for (source, was) in previous {
            if was != 0 && !counts.contains_key(&source) {
                self.cancel_source(&source);
            }
        }
    }

    fn cancel_source(&mut self, source: &str) {
        self.pending.retain(|key, _| key.source.as_ref() != source);
    }
}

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

#[cfg(test)]
mod tests {
    use super::*;

    fn handle(source: &str, generation: u64, bytes: usize) -> ImageHandle {
        ImageHandle {
            geometry: Default::default(),
            source: Arc::from(source),
            generation,
            size: [1, 1],
            original_size: [1, 1],
            animated: false,
            pixels: Arc::from(vec![0u8; bytes.max(4)]),
            gpu: None,
        }
    }

    #[test]
    fn request_is_idempotent_while_pending() {
        let mut cache = ImageCache::new();
        assert!(cache.request("asset:logo", 2).is_some());
        assert!(cache.request("asset:logo", 2).is_none());
        assert!(cache.is_pending("asset:logo", 2));
    }

    #[test]
    fn stale_generation_is_ignored() {
        let mut cache = ImageCache::new();
        let request = cache.request("asset:logo", 1).unwrap();
        cache.pending.clear();
        cache.pending.insert(
            CacheKey {
                source: Arc::from("asset:logo"),
                bucket: 1,
            },
            PendingImage {
                generation: request.generation.wrapping_add(1),
                target: request.target,
                cancel: Default::default(),
            },
        );
        assert!(
            cache
                .apply(ImageReady::Decoded(handle(
                    "asset:logo",
                    request.generation,
                    4
                )))
                .is_none()
        );
        assert!(!cache.contains("asset:logo", 1));
    }

    #[test]
    fn missing_expires_and_can_be_requested_again() {
        let mut cache = ImageCache::new();
        let request = cache.request("asset:gone", 1).unwrap();
        assert!(
            cache
                .apply(ImageReady::Missing {
                    source: Arc::from("asset:gone"),
                    generation: request.generation,
                })
                .is_some()
        );
        assert!(cache.contains("asset:gone", 1));
        if let Some(Entry::Missing { at }) = cache.entries.values_mut().next() {
            *at = Instant::now() - MISSING_TTL - Duration::from_secs(1);
        }
        assert!(!cache.contains("asset:gone", 1));
        assert!(cache.request("asset:gone", 1).is_some());
    }

    #[test]
    fn reload_drops_the_key() {
        let mut cache = ImageCache::new();
        let request = cache.request("asset:logo", 2).unwrap();
        cache.apply(ImageReady::Decoded(handle(
            "asset:logo",
            request.generation,
            4,
        )));
        assert!(cache.contains("asset:logo", 2));
        cache.reload("asset:logo");
        assert!(!cache.contains("asset:logo", 2));
        assert!(cache.request("asset:logo", 2).is_some());
    }

    #[test]
    fn trim_drops_pixels_and_ignores_an_in_flight_decode() {
        let mut cache = ImageCache::new();
        let request = cache.request("asset:logo", 1).unwrap();
        cache.apply(ImageReady::Decoded(handle(
            "asset:logo",
            request.generation,
            8,
        )));
        let in_flight = cache.request("asset:other", 1).unwrap();
        cache.trim();
        assert!(!cache.contains("asset:logo", 1));
        assert!(
            cache
                .apply(ImageReady::Decoded(handle(
                    "asset:other",
                    in_flight.generation,
                    4,
                )))
                .is_none()
        );
        assert!(!cache.contains("asset:other", 1));
        assert!(cache.request("asset:logo", 1).is_some());
    }

    #[test]
    fn count_zero_cancels_pending() {
        let mut cache = ImageCache::new();
        cache.request("asset:logo", 1);
        assert!(cache.is_pending("asset:logo", 1));
        let mut counts = HashMap::new();
        counts.insert(Arc::from("asset:logo"), 1);
        cache.sync_counts(&counts);
        counts.insert(Arc::from("asset:logo"), 0);
        cache.sync_counts(&counts);
        assert!(!cache.is_pending("asset:logo", 1));
    }

    #[test]
    fn snapshot_marks_used_frame() {
        let mut cache = ImageCache::new();
        cache.begin_frame();
        let request = cache.request("asset:logo", 1).unwrap();
        cache.apply(ImageReady::Decoded(handle(
            "asset:logo",
            request.generation,
            4,
        )));
        let pixels = cache.snapshot_requirements(&[(Arc::from("asset:logo"), true)], 1);
        assert_eq!(pixels.len(), 1);
        match cache.entries.values().next() {
            Some(Entry::Ready { used_frame, .. }) => assert_eq!(*used_frame, cache.frame),
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn source_log_drops_the_query() {
        assert_eq!(
            source_log("https://cdn.example/img.png?token=secret"),
            "https://cdn.example"
        );
        assert_eq!(source_log("asset:logo"), "asset:logo");
    }

    #[test]
    fn attach_upload_batch_retains_cpu_pixels_when_no_factory_or_failed() {
        let mut h1 = handle("asset:a", 1, 4);
        let mut h2 = handle("asset:b", 2, 4);
        attach_upload_batch(&mut [&mut h1, &mut h2], None).expect("no factory is no-op");
        assert_eq!(h1.pixels.len(), 4);
        assert_eq!(h2.pixels.len(), 4);
        assert!(h1.gpu.is_none());
        assert!(h2.gpu.is_none());
    }
}

#[cfg(test)]
mod development_asset_tests {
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
