//! GPU/CPU offscreen `skia_safe::Image` cache for static [`Picture`] layers.
//!
//! Uses a strict Phase-1 whitelist (`PictureCacheMeta::is_phase1_cacheable`),
//! exact scale matching (`scale.to_bits()`), consecutive-frame admission with
//! per-frame promotion budgets, and byte-bounded LRU eviction.

use engine::scene::{PaintBounds, Picture, PictureId};
use rustc_hash::FxHashMap;
use skia_safe::Image;

const STALE_ACCESS_FRAMES: u64 = 60;

/// Memory and per-frame promotion limits for [`PictureCache`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct PictureCacheBudget {
    pub(crate) max_entries: usize,
    pub(crate) max_bytes: usize,
    pub(crate) max_dim_px: i32,
    pub(crate) max_pixels: i64,
    pub(crate) admission_hits: u8,
    pub(crate) min_cost: u32,
    pub(crate) max_promotions_per_frame: usize,
    pub(crate) max_promotion_bytes_per_frame: usize,
}

impl Default for PictureCacheBudget {
    fn default() -> Self {
        #[cfg(any(target_os = "ios", target_os = "android"))]
        let max_bytes = 24 * 1024 * 1024;
        #[cfg(not(any(target_os = "ios", target_os = "android")))]
        let max_bytes = 48 * 1024 * 1024;

        Self {
            max_entries: 128,
            max_bytes,
            max_dim_px: 2048,
            max_pixels: 1024 * 1024,
            admission_hits: 2,
            min_cost: 4,
            max_promotions_per_frame: 4,
            max_promotion_bytes_per_frame: 4 * 1024 * 1024,
        }
    }
}

/// Exact cache lookup key: no fuzzy scale quantization.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) struct PictureCacheKey {
    pub(crate) id: PictureId,
    pub(crate) generation: u64,
    pub(crate) scale_bits: u32,
}

impl PictureCacheKey {
    pub(crate) fn new(id: PictureId, generation: u64, scale: f32) -> Option<Self> {
        if !scale.is_finite() || scale <= 0.0 {
            return None;
        }
        let normalized = if scale == 0.0 { 0.0 } else { scale };
        Some(Self {
            id,
            generation,
            scale_bits: normalized.to_bits(),
        })
    }
}

pub(crate) struct CachedPicture {
    pub(crate) image: Image,
    /// Top-left of the cached texture in physical pixels relative to the Picture's origin.
    pub(crate) origin_px: [i32; 2],
    pub(crate) bytes: usize,
    pub(crate) last_used_frame: u64,
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct PromotionSpec {
    pub(crate) key: PictureCacheKey,
    pub(crate) origin_px: [i32; 2],
    pub(crate) size_px: [i32; 2],
    pub(crate) scale: f32,
    pub(crate) bytes: usize,
}

#[derive(Clone, Copy, Debug)]
struct AccessStreak {
    consecutive_hits: u8,
    last_frame: u64,
}

/// LRU raster cache of static [`Picture`] snapshots.
pub(crate) struct PictureCache {
    budget: PictureCacheBudget,
    entries: FxHashMap<PictureCacheKey, CachedPicture>,
    by_picture: FxHashMap<PictureId, Vec<PictureCacheKey>>,
    access: FxHashMap<PictureCacheKey, AccessStreak>,
    bytes: usize,
    peak_bytes: usize,
    frame_clock: u64,
    promotions_this_frame: usize,
    promotion_bytes_this_frame: usize,
    evictions_this_frame: u32,
}

impl Default for PictureCache {
    fn default() -> Self {
        Self::with_budget(PictureCacheBudget::default())
    }
}

impl PictureCache {
    pub(crate) fn with_budget(budget: PictureCacheBudget) -> Self {
        Self {
            budget,
            entries: FxHashMap::default(),
            by_picture: FxHashMap::default(),
            access: FxHashMap::default(),
            bytes: 0,
            peak_bytes: 0,
            frame_clock: 0,
            promotions_this_frame: 0,
            promotion_bytes_this_frame: 0,
            evictions_this_frame: 0,
        }
    }

    /// Advances the frame clock once per frame (shared across multi-slice batches).
    pub(crate) fn begin_frame(&mut self) {
        self.frame_clock = self.frame_clock.saturating_add(1);
        self.promotions_this_frame = 0;
        self.promotion_bytes_this_frame = 0;
        self.evictions_this_frame = 0;
        if self.frame_clock.is_multiple_of(64) {
            let cutoff = self.frame_clock.saturating_sub(STALE_ACCESS_FRAMES);
            self.access.retain(|_, streak| streak.last_frame >= cutoff);
        }
    }

    pub(crate) fn get(&mut self, key: PictureCacheKey) -> Option<&CachedPicture> {
        let entry = self.entries.get_mut(&key)?;
        entry.last_used_frame = self.frame_clock;
        Some(entry)
    }

    /// Evaluates whitelist, pixel bounds, consecutive-frame streak, and per-frame budget.
    pub(crate) fn try_admit(&mut self, pic: &Picture, scale: f32) -> Option<PromotionSpec> {
        let meta = pic.cache_meta();
        if !meta.is_phase1_cacheable() || meta.cost < self.budget.min_cost {
            return None;
        }
        let PaintBounds::Finite([bx, by, bw, bh]) = meta.bounds else {
            return None;
        };
        let key = PictureCacheKey::new(pic.id, pic.generation, scale)?;
        if self.entries.contains_key(&key) {
            return None;
        }

        let x0_f = (f64::from(bx) * f64::from(scale)).floor() - 1.0;
        let y0_f = (f64::from(by) * f64::from(scale)).floor() - 1.0;
        let x1_f = (f64::from(bx + bw) * f64::from(scale)).ceil() + 1.0;
        let y1_f = (f64::from(by + bh) * f64::from(scale)).ceil() + 1.0;
        if !x0_f.is_finite()
            || !y0_f.is_finite()
            || !x1_f.is_finite()
            || !y1_f.is_finite()
            || x0_f < f64::from(i32::MIN / 2)
            || y0_f < f64::from(i32::MIN / 2)
            || x1_f > f64::from(i32::MAX / 2)
            || y1_f > f64::from(i32::MAX / 2)
        {
            return None;
        }
        #[expect(
            clippy::cast_possible_truncation,
            reason = "bounds checked against i32::MIN/2..i32::MAX/2 above"
        )]
        let (x0, y0, x1, y1) = (x0_f as i32, y0_f as i32, x1_f as i32, y1_f as i32);
        let w = x1.saturating_sub(x0);
        let h = y1.saturating_sub(y0);
        if w <= 0 || h <= 0 || w > self.budget.max_dim_px || h > self.budget.max_dim_px {
            return None;
        }
        let pixels = i64::from(w) * i64::from(h);
        if pixels <= 0 || pixels > self.budget.max_pixels {
            return None;
        }
        let bytes = usize::try_from(pixels.saturating_mul(4)).ok()?;
        if bytes > self.budget.max_bytes {
            return None;
        }

        // Consecutive-frame streak tracking, deduplicated within the same frame.
        let now = self.frame_clock;
        let streak = self.access.entry(key).or_insert(AccessStreak {
            consecutive_hits: 0,
            last_frame: 0,
        });
        if streak.last_frame != now {
            if streak.last_frame.saturating_add(1) == now {
                streak.consecutive_hits = streak.consecutive_hits.saturating_add(1);
            } else {
                streak.consecutive_hits = 1;
            }
            streak.last_frame = now;
        }

        if streak.consecutive_hits < self.budget.admission_hits {
            return None;
        }
        if self.promotions_this_frame >= self.budget.max_promotions_per_frame {
            return None;
        }
        if self.promotion_bytes_this_frame.saturating_add(bytes)
            > self.budget.max_promotion_bytes_per_frame
        {
            return None;
        }

        self.promotions_this_frame += 1;
        self.promotion_bytes_this_frame = self.promotion_bytes_this_frame.saturating_add(bytes);
        Some(PromotionSpec {
            key,
            origin_px: [x0, y0],
            size_px: [w, h],
            scale,
            bytes,
        })
    }

    pub(crate) fn rollback_promotion(&mut self, bytes: usize) {
        self.promotions_this_frame = self.promotions_this_frame.saturating_sub(1);
        self.promotion_bytes_this_frame = self.promotion_bytes_this_frame.saturating_sub(bytes);
    }

    pub(crate) fn insert(&mut self, spec: PromotionSpec, image: Image) {
        self.evict_stale_generations(spec.key.id, spec.key.generation);
        if let Some(old) = self.entries.remove(&spec.key) {
            self.bytes = self.bytes.saturating_sub(old.bytes);
        }
        while !self.entries.is_empty()
            && (self.entries.len() >= self.budget.max_entries
                || self.bytes.saturating_add(spec.bytes) > self.budget.max_bytes)
        {
            let Some(&victim) = self
                .entries
                .iter()
                .min_by_key(|(_, entry)| entry.last_used_frame)
                .map(|(k, _)| k)
            else {
                break;
            };
            self.remove_entry(victim, true);
        }
        if self.bytes.saturating_add(spec.bytes) > self.budget.max_bytes {
            return;
        }

        self.bytes = self.bytes.saturating_add(spec.bytes);
        self.peak_bytes = self.peak_bytes.max(self.bytes);
        self.entries.insert(
            spec.key,
            CachedPicture {
                image,
                origin_px: spec.origin_px,
                bytes: spec.bytes,
                last_used_frame: self.frame_clock,
            },
        );
        let keys = self.by_picture.entry(spec.key.id).or_default();
        if !keys.contains(&spec.key) {
            keys.push(spec.key);
        }
        self.access.remove(&spec.key);
    }

    pub(crate) fn evict_picture(&mut self, id: PictureId) {
        if let Some(keys) = self.by_picture.remove(&id) {
            for key in keys {
                if let Some(removed) = self.entries.remove(&key) {
                    self.bytes = self.bytes.saturating_sub(removed.bytes);
                    self.evictions_this_frame = self.evictions_this_frame.saturating_add(1);
                }
                self.access.remove(&key);
            }
        }
        self.access.retain(|key, _| key.id != id);
    }

    pub(crate) fn trim(&mut self, keep_recent_frames: u64) {
        let cutoff = self.frame_clock.saturating_sub(keep_recent_frames);
        let victims: Vec<PictureCacheKey> = self
            .entries
            .iter()
            .filter(|(_, entry)| entry.last_used_frame < cutoff)
            .map(|(&k, _)| k)
            .collect();
        for key in victims {
            self.remove_entry(key, true);
        }
        self.access.retain(|_, streak| streak.last_frame >= cutoff);
    }

    pub(crate) fn clear(&mut self) {
        self.entries.clear();
        self.by_picture.clear();
        self.access.clear();
        self.bytes = 0;
        self.promotions_this_frame = 0;
        self.promotion_bytes_this_frame = 0;
        self.evictions_this_frame = 0;
    }

    pub(crate) fn bytes(&self) -> usize {
        self.bytes
    }

    pub(crate) fn peak_bytes(&self) -> usize {
        self.peak_bytes
    }

    pub(crate) fn promotion_alloc_bytes(&self) -> usize {
        self.promotion_bytes_this_frame
    }

    pub(crate) fn evictions_this_frame(&self) -> u32 {
        self.evictions_this_frame
    }

    fn evict_stale_generations(&mut self, id: PictureId, keep_generation: u64) {
        let stale: Vec<PictureCacheKey> = self
            .by_picture
            .get(&id)
            .map(|keys| {
                keys.iter()
                    .copied()
                    .filter(|k| k.generation != keep_generation)
                    .collect()
            })
            .unwrap_or_default();
        for key in stale {
            self.remove_entry(key, true);
        }
    }

    fn remove_entry(&mut self, key: PictureCacheKey, count_eviction: bool) {
        if let Some(removed) = self.entries.remove(&key) {
            self.bytes = self.bytes.saturating_sub(removed.bytes);
            if count_eviction {
                self.evictions_this_frame = self.evictions_this_frame.saturating_add(1);
            }
        }
        if let Some(keys) = self.by_picture.get_mut(&key.id) {
            keys.retain(|&k| k != key);
            if keys.is_empty() {
                self.by_picture.remove(&key.id);
            }
        }
    }
}
