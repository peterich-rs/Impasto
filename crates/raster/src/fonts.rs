//! Thread-safe font library shared between the UI shaper and Skia rasterizer.

use std::sync::{Arc, Mutex, PoisonError};

use engine::scene::FontFaceId;
use rustc_hash::FxHashMap;
use skia_safe::Typeface;

/// Registered font bytes kept readable for thread-local Skia font managers.
#[derive(Clone, Debug)]
pub(crate) struct RegisteredFont {
    pub(crate) family: String,
    pub(crate) bytes: Arc<[u8]>,
}

#[derive(Clone)]
struct StoredFace {
    id: Arc<FontFaceId>,
    typeface: Typeface,
    bytes: Option<Arc<[u8]>>,
    index: u32,
}

struct Inner {
    revision: u64,
    next_face_id: u64,
    fonts: Vec<RegisteredFont>,
    by_unique_id: FxHashMap<u32, FontFaceId>,
    faces: FxHashMap<FontFaceId, StoredFace>,
}

impl Default for Inner {
    fn default() -> Self {
        Self {
            revision: 0,
            next_face_id: 1,
            fonts: Vec::new(),
            by_unique_id: FxHashMap::default(),
            faces: FxHashMap::default(),
        }
    }
}

/// Shared font registry owned by a window and cloned across UI and raster queues.
#[derive(Clone, Default)]
pub struct FontLibrary {
    inner: Arc<Mutex<Inner>>,
}

impl FontLibrary {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn revision(&self) -> u64 {
        self.inner
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .revision
    }

    pub fn register(&self, family: &str, bytes: Arc<[u8]>) -> bool {
        if family.is_empty() || bytes.is_empty() {
            return false;
        }
        let mut inner = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
        inner.fonts.push(RegisteredFont {
            family: family.to_owned(),
            bytes,
        });
        inner.revision = inner.revision.wrapping_add(1);
        true
    }

    #[cfg(debug_assertions)]
    pub(crate) fn unregister(&self, family: &str) {
        let mut inner = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
        let before = inner.fonts.len();
        inner.fonts.retain(|entry| entry.family != family);
        if inner.fonts.len() != before {
            inner.revision = inner.revision.wrapping_add(1);
        }
    }

    pub fn len(&self) -> usize {
        self.inner
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .fonts
            .len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    pub fn families(&self) -> Vec<String> {
        let inner = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
        let mut names = Vec::with_capacity(inner.fonts.len());
        for entry in &inner.fonts {
            if !names.contains(&entry.family) {
                names.push(entry.family.clone());
            }
        }
        names
    }

    pub fn sweep(&self) -> usize {
        0
    }

    pub(crate) fn snapshot(&self) -> (u64, Vec<RegisteredFont>) {
        let inner = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
        (inner.revision, inner.fonts.clone())
    }

    /// Associates a resolved Skia typeface with a stable cross-thread [`FontFaceId`].
    pub(crate) fn intern_typeface(
        &self,
        typeface: &Typeface,
        bytes: Option<Arc<[u8]>>,
        index: u32,
    ) -> Arc<FontFaceId> {
        let unique_id = typeface.unique_id();
        let mut inner = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(&existing_id) = inner.by_unique_id.get(&unique_id)
            && let Some(entry) = inner.faces.get_mut(&existing_id)
        {
            if entry.bytes.is_none() && bytes.is_some() {
                entry.bytes = bytes;
                entry.index = index;
            }
            return Arc::clone(&entry.id);
        }
        let id = FontFaceId(inner.next_face_id);
        inner.next_face_id = inner.next_face_id.wrapping_add(1).max(1);
        let arc_id = Arc::new(id);
        inner.by_unique_id.insert(unique_id, id);
        inner.faces.insert(
            id,
            StoredFace {
                id: Arc::clone(&arc_id),
                typeface: typeface.clone(),
                bytes,
                index,
            },
        );
        arc_id
    }

    /// Resolves a Skia [`Typeface`] by its [`FontFaceId`] on the raster thread.
    pub(crate) fn typeface(&self, id: &FontFaceId) -> Option<Typeface> {
        let inner = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
        inner.faces.get(id).map(|entry| entry.typeface.clone())
    }

    /// Invokes `f` with the registered font bytes and face index for `id`, if available.
    pub fn with_face<R>(&self, id: &FontFaceId, f: impl FnOnce(&[u8], u32) -> R) -> Option<R> {
        let (bytes, index) = {
            let inner = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
            let entry = inner.faces.get(id)?;
            (Arc::clone(entry.bytes.as_ref()?), entry.index)
        };
        Some(f(&bytes, index))
    }
}

/// Cache and counters the UI shaper reports to the host.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ShapeStats {
    /// Shaping passes built in the current interval.
    pub built: u32,
    /// Hit and miss counts of the width-independent shaping cache.
    pub measure_hit: u32,
    pub measure_miss: u32,
    /// Hit and miss counts of the per-width frozen result.
    pub paint_hit: u32,
    pub paint_miss: u32,
    /// Individual entries evicted to enforce the cache budgets.
    pub evicted: u32,
    /// Entries discarded after changing the font mapping.
    pub registration_invalidated: u32,
    /// Lookups satisfied by the fast path.
    pub ascii_fast_hits: u32,
    /// Shape misses grouped by UTF-8 length: up to 64, 256, 4096, and larger.
    pub size_buckets: [u32; 4],
}

impl ShapeStats {
    pub fn note_shape(&mut self, hit: bool) {
        if hit {
            self.measure_hit = self.measure_hit.saturating_add(1);
        } else {
            self.measure_miss = self.measure_miss.saturating_add(1);
            self.built = self.built.saturating_add(1);
        }
    }

    pub fn note_ascii_fast(&mut self) {
        self.ascii_fast_hits = self.ascii_fast_hits.saturating_add(1);
    }

    pub fn note_freeze(&mut self, hit: bool) {
        if hit {
            self.paint_hit = self.paint_hit.saturating_add(1);
        } else {
            self.paint_miss = self.paint_miss.saturating_add(1);
        }
    }

    pub fn note_size(&mut self, len: usize) {
        let bucket = match len {
            0..=64 => 0,
            65..=256 => 1,
            257..=4096 => 2,
            _ => 3,
        };
        self.size_buckets[bucket] = self.size_buckets[bucket].saturating_add(1);
    }
}
