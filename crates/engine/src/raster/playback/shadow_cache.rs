//! Device-scoped O(1) LRU cache for pre-blurred Gaussian shadow images.

use skia_safe::Image;

use crate::raster::lru::IndexedLru;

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

/// Device-scoped O(1) LRU cache of pre-blurred Gaussian shadow images.
///
/// Reuses identical `(size, corner shape, color, sigma, scale)` blurred shadow
/// textures across frames so static UI box shadows avoid per-frame `save_layer`
/// allocations and repeated Gaussian blur passes.
pub(crate) struct ShadowCache {
    entries: IndexedLru<ShadowKey, Image>,
}

impl Default for ShadowCache {
    fn default() -> Self {
        Self {
            entries: IndexedLru::new(MAX_SHADOW_CACHE_ENTRIES, MAX_SHADOW_CACHE_BYTES),
        }
    }
}

impl ShadowCache {
    pub(crate) fn bytes(&self) -> usize {
        self.entries.bytes()
    }

    pub(crate) fn clear(&mut self) {
        self.entries.clear();
    }

    pub(super) fn get(&mut self, key: &ShadowKey) -> Option<Image> {
        self.entries.get(key).cloned()
    }

    pub(super) fn insert(&mut self, key: ShadowKey, image: Image, bytes: usize) {
        let _ = self.entries.insert(key, image, bytes, |_, _| {});
    }
}
