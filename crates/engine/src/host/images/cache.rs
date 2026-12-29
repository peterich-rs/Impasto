use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use super::types::covers;
use super::{DecodeTarget, ImageHandle, ImageReady, ImageRequest, pixel_count_ok, source_log};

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
        code: crate::session::ImageErrorCode,
        message: String,
    },
}

const MISSING_TTL: Duration = Duration::from_secs(30);
const FAILED_TTL: Duration = Duration::from_secs(5);
const READY_LIMIT: usize = 64;
const BYTE_BUDGET: usize = 32 * 1024 * 1024;

struct PendingImage {
    generation: u64,
    target: Option<DecodeTarget>,
    cancel: embedder::plugin::CancelToken,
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
    embedder::plugin::FrameGeometry,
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
    ) -> Option<crate::session::ImageLoadStatus> {
        use crate::session::ImageLoadStatus;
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

    pub(crate) fn snapshot_for_source(
        &mut self,
        source: &str,
        bucket: u8,
    ) -> Option<ImageSnapshot> {
        let key = CacheKey {
            source: Arc::from(source),
            bucket,
        };
        if let Some(Entry::Ready {
            handle, used_frame, ..
        }) = self.entries.get_mut(&key)
        {
            *used_frame = self.frame;
            return Some((
                source.to_owned(),
                handle.size[0],
                handle.size[1],
                Arc::clone(&handle.pixels),
                handle.geometry,
                handle.original_size,
            ));
        }
        None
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
        let cancel = embedder::plugin::CancelToken::new();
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
                            code: crate::session::ImageErrorCode::TooLarge,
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
                            code: crate::session::ImageErrorCode::TooLarge,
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
    pub fn install_uploaded(&self, raster: &mut crate::raster::Rasterizer, bucket: u8) {
        for (key, entry) in &self.entries {
            if key.bucket != bucket {
                continue;
            }
            if let Entry::Ready { handle, .. } = entry
                && let Some(gpu) = handle
                    .gpu
                    .as_ref()
                    .and_then(|gpu| gpu.downcast_ref::<crate::raster::GpuImage>())
            {
                raster.install_uploaded(key.source.as_ref(), gpu);
            }
        }
    }

    /// Installs an already-uploaded GPU texture cached under `cache_source` into
    /// `raster` under `raster_source`. Returns `true` when installed.
    pub(crate) fn install_uploaded_as(
        &self,
        cache_source: &str,
        raster_source: &str,
        bucket: u8,
        raster: &mut crate::raster::Rasterizer,
    ) -> bool {
        let key = CacheKey {
            source: Arc::from(cache_source),
            bucket,
        };
        if let Some(Entry::Ready { handle, .. }) = self.entries.get(&key)
            && let Some(gpu) = handle
                .gpu
                .as_ref()
                .and_then(|gpu| gpu.downcast_ref::<crate::raster::GpuImage>())
        {
            raster.install_uploaded(raster_source, gpu);
            return true;
        }
        false
    }

    pub(crate) fn reload_matching(&mut self, predicate: impl Fn(&str) -> bool) {
        let keys: HashSet<_> = self
            .entries
            .keys()
            .chain(self.pending.keys())
            .filter(|key| predicate(key.source.as_ref()))
            .map(|key| Arc::clone(&key.source))
            .collect();
        for key in &keys {
            self.reload(key);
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
    /// The shell posts [`crate::host::Command::ReloadImage`], which also arms one frame.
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

#[cfg(test)]
mod tests {
    use super::super::attach_upload_batch;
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
            hardware: None,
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
