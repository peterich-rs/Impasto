//! Thread-safe font library shared between the UI shaper and Skia rasterizer.

use std::sync::{Arc, Mutex, OnceLock, PoisonError};

use crate::scene::FontFaceId;
use rustc_hash::FxHashMap;
use skia_safe::{Data, FontMgr, Typeface};

/// Process-wide shared default Skia [`FontMgr`].
///
/// On directory-scanning backends such as OpenHarmony (`SkFontMgr_New_Custom_Directory("/system/fonts")`),
/// calling `FontMgr::new()` repeatedly re-parses every system font file; caching one handle
/// avoids redundant cold-start I/O across `FontLibrary` and `SkiaShaper`.
pub(crate) fn default_font_mgr() -> FontMgr {
    struct SharedFontMgr(FontMgr);
    #[expect(
        unsafe_code,
        reason = "Skia SkFontMgr uses atomic SkRefCnt and immutable/synchronized family lookup after creation"
    )]
    // SAFETY: Skia's system `SkFontMgr` instances (CoreText, Android, OHOS Custom_Directory)
    // use atomic reference counting (`SkNVRefCnt`) and are thread-safe for concurrent lookups.
    unsafe impl Send for SharedFontMgr {}
    #[expect(
        unsafe_code,
        reason = "Skia SkFontMgr uses atomic SkRefCnt and immutable/synchronized family lookup after creation"
    )]
    // SAFETY: Concurrent cloning and read-only font matching on `SkFontMgr` are thread-safe.
    unsafe impl Sync for SharedFontMgr {}

    static DEFAULT: OnceLock<SharedFontMgr> = OnceLock::new();
    DEFAULT
        .get_or_init(|| SharedFontMgr(FontMgr::new()))
        .0
        .clone()
}

/// Registered font family and parsed typeface kept readable across UI and raster queues.
#[derive(Clone)]
pub(crate) struct RegisteredFont {
    pub(crate) family: String,
    pub(crate) typeface: Typeface,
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

impl Inner {
    fn intern_typeface(
        &mut self,
        typeface: &Typeface,
        bytes: Option<Arc<[u8]>>,
        index: u32,
    ) -> Arc<FontFaceId> {
        let unique_id = typeface.unique_id();
        if let Some(&existing_id) = self.by_unique_id.get(&unique_id)
            && let Some(entry) = self.faces.get_mut(&existing_id)
        {
            if entry.bytes.is_none() && bytes.is_some() {
                entry.bytes = bytes;
                entry.index = index;
            }
            return Arc::clone(&entry.id);
        }
        let id = FontFaceId(self.next_face_id);
        self.next_face_id = self.next_face_id.wrapping_add(1).max(1);
        let arc_id = Arc::new(id);
        self.by_unique_id.insert(unique_id, id);
        self.faces.insert(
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
        let data = Data::new_with_owner(Arc::clone(&bytes));
        let Some(typeface) = default_font_mgr().new_from_data(data, None) else {
            return false;
        };
        self.register_typeface(family, bytes, typeface)
    }

    pub(crate) fn register_typeface(
        &self,
        family: &str,
        bytes: Arc<[u8]>,
        typeface: Typeface,
    ) -> bool {
        if family.is_empty() || bytes.is_empty() {
            return false;
        }
        let mut inner = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
        let _ = inner.intern_typeface(&typeface, Some(bytes), 0);
        inner.fonts.push(RegisteredFont {
            family: family.to_owned(),
            typeface,
        });
        inner.revision = inner.revision.wrapping_add(1);
        true
    }

    pub(crate) fn register_system_typeface(&self, family: &str, typeface: Typeface) -> bool {
        if family.is_empty() {
            return false;
        }
        let mut inner = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
        let _ = inner.intern_typeface(&typeface, None, 0);
        inner.fonts.push(RegisteredFont {
            family: family.to_owned(),
            typeface,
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

    pub(crate) fn snapshot_if_changed(
        &self,
        synced_revision: u64,
    ) -> Option<(u64, Vec<RegisteredFont>)> {
        let inner = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
        if inner.revision == synced_revision {
            return None;
        }
        Some((inner.revision, inner.fonts.clone()))
    }

    /// Associates a resolved Skia typeface with a stable cross-thread [`FontFaceId`].
    pub(crate) fn intern_typeface(
        &self,
        typeface: &Typeface,
        bytes: Option<Arc<[u8]>>,
        index: u32,
    ) -> Arc<FontFaceId> {
        let mut inner = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
        inner.intern_typeface(typeface, bytes, index)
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
    /// `build_paragraph` calls (covers metrics, probe, intrinsic_width, caret, selection, word_range).
    pub built: u32,
    /// Total `paragraph.layout(...)` calls (distinguishes rebuild+shape from Paragraph relayout).
    pub layout_calls: u32,
    /// Actual `freeze_paragraph` calls.
    pub freeze_calls: u32,
    /// Hit and miss counts of the probe / measurement cache.
    pub measure_hit: u32,
    pub measure_miss: u32,
    /// Hit and miss counts of the per-width frozen result cache.
    pub paint_hit: u32,
    pub paint_miss: u32,
    /// Single-line unwrapped cross-width reuse hits for probe and frozen caches.
    pub probe_cross_width_hits: u32,
    pub frozen_cross_width_hits: u32,
    /// Reuses of a `PendingParagraph` avoiding a second `build_paragraph`.
    pub pending_paragraph_hits: u32,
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
    pub fn note_built(&mut self) {
        self.built = self.built.saturating_add(1);
        self.layout_calls = self.layout_calls.saturating_add(1);
    }

    pub fn note_layout(&mut self) {
        self.layout_calls = self.layout_calls.saturating_add(1);
    }

    pub fn note_freeze_call(&mut self) {
        self.freeze_calls = self.freeze_calls.saturating_add(1);
    }

    pub fn note_shape(&mut self, hit: bool) {
        if hit {
            self.measure_hit = self.measure_hit.saturating_add(1);
        } else {
            self.measure_miss = self.measure_miss.saturating_add(1);
        }
    }

    pub fn note_probe_cross_width_hit(&mut self) {
        self.probe_cross_width_hits = self.probe_cross_width_hits.saturating_add(1);
    }

    pub fn note_frozen_cross_width_hit(&mut self) {
        self.frozen_cross_width_hits = self.frozen_cross_width_hits.saturating_add(1);
    }

    pub fn note_pending_paragraph_hit(&mut self) {
        self.pending_paragraph_hits = self.pending_paragraph_hits.saturating_add(1);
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
