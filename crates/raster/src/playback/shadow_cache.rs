//! Device-scoped LRU cache for pre-blurred Gaussian shadow images.

use rustc_hash::FxHashMap;
use skia_safe::Image;

const MAX_SHADOW_CACHE_ENTRIES: usize = 128;
const MAX_SHADOW_CACHE_BYTES: usize = 16 * 1024 * 1024;
pub(super) const MAX_CACHED_SHADOW_DIM: i32 = 2048;
pub(super) const MAX_CACHED_SHADOW_PIXELS: usize = 1024 * 1024;

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub(super) struct ShadowKey {
    pub(super) w_bits: u32,
    pub(super) h_bits: u32,
    pub(super) radius_bits: u32,
    pub(super) corners_bits: Option<([u32; 4], u32)>,
    pub(super) color: [u8; 4],
    pub(super) sigma_bits: u32,
    pub(super) scale_x_bits: u32,
    pub(super) scale_y_bits: u32,
}

struct CachedShadow {
    image: Image,
    bytes: usize,
    last_used: u64,
}

/// Device-scoped LRU cache of pre-blurred Gaussian shadow images.
///
/// Reuses identical `(size, corner shape, color, sigma, scale)` blurred shadow
/// textures across frames so static UI box shadows avoid per-frame `save_layer`
/// allocations and repeated Gaussian blur passes.
#[derive(Default)]
pub(crate) struct ShadowCache {
    entries: FxHashMap<ShadowKey, CachedShadow>,
    bytes: usize,
    clock: u64,
}

impl ShadowCache {
    pub(crate) fn bytes(&self) -> usize {
        self.bytes
    }

    pub(crate) fn clear(&mut self) {
        self.entries.clear();
        self.bytes = 0;
        self.clock = 0;
    }

    pub(super) fn get(&mut self, key: &ShadowKey) -> Option<Image> {
        let entry = self.entries.get_mut(key)?;
        self.clock = self.clock.wrapping_add(1);
        entry.last_used = self.clock;
        Some(entry.image.clone())
    }

    pub(super) fn insert(&mut self, key: ShadowKey, image: Image, bytes: usize) {
        if bytes > MAX_SHADOW_CACHE_BYTES {
            return;
        }
        if let Some(old) = self.entries.remove(&key) {
            self.bytes = self.bytes.saturating_sub(old.bytes);
        }
        while !self.entries.is_empty()
            && (self.entries.len() >= MAX_SHADOW_CACHE_ENTRIES
                || self.bytes.saturating_add(bytes) > MAX_SHADOW_CACHE_BYTES)
        {
            let Some(&evict_key) = self
                .entries
                .iter()
                .min_by_key(|(_, entry)| entry.last_used)
                .map(|(k, _)| k)
            else {
                break;
            };
            if let Some(removed) = self.entries.remove(&evict_key) {
                self.bytes = self.bytes.saturating_sub(removed.bytes);
            }
        }
        self.clock = self.clock.wrapping_add(1);
        self.bytes = self.bytes.saturating_add(bytes);
        self.entries.insert(
            key,
            CachedShadow {
                image,
                bytes,
                last_used: self.clock,
            },
        );
    }
}
