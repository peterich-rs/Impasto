//! One font library per window, shared by the UI shaper and the raster queue.
//!
//! The UI queue owns Fontique and publishes immutable font bytes here. Raster
//! resolves each face ID under a short lock and scales the retained blob locally.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, Weak};

use fontique::{Blob, FamilyId, FontInfoOverride, GenericFamily};
use parley::FontContext;
use rustc_hash::{FxHashMap, FxHashSet};

use crate::status::Status;
use engine::scene::{FontFaceId, PositionedGlyph};

/// Conservative per-em glyph ink bounds in y-down scene space relative to the baseline origin.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct FaceInkExtent {
    pub left: f32,
    pub top: f32,
    pub right: f32,
    pub bottom: f32,
}

impl FaceInkExtent {
    pub(crate) const ZERO: Self = Self {
        left: 0.0,
        top: 0.0,
        right: 0.0,
        bottom: 0.0,
    };

    #[cfg(test)]
    pub(crate) fn from_font(bytes: &[u8], index: u32) -> Option<Self> {
        let index = usize::try_from(index).ok()?;
        let font = swash::FontRef::from_index(bytes, index)?;
        if font.table(swash::tag_from_bytes(b"COLR")).is_some()
            || font.color_strikes().next().is_some()
            || font.alpha_strikes().next().is_some()
        {
            return None;
        }
        let upem = read_upem(font)?;
        Self::from_glyf(font, upem)
    }

    fn from_glyf(font: swash::FontRef<'_>, upem: u16) -> Option<Self> {
        let head = font.table(swash::tag_from_bytes(b"head"))?;
        if head.len() < 54 {
            return None;
        }
        let mut x_min = i16::from_be_bytes([head[36], head[37]]);
        let mut y_min = i16::from_be_bytes([head[38], head[39]]);
        let mut x_max = i16::from_be_bytes([head[40], head[41]]);
        let mut y_max = i16::from_be_bytes([head[42], head[43]]);
        let loca_fmt = i16::from_be_bytes([head[50], head[51]]);

        let glyf = font.table(swash::tag_from_bytes(b"glyf"))?;
        let loca = font.table(swash::tag_from_bytes(b"loca"))?;
        let mut union_glyph = |start: usize, end: usize| -> Option<()> {
            if end < start || end > glyf.len() {
                return None;
            }
            if end == start {
                return Some(());
            }
            if end - start < 10 {
                return None;
            }
            let record = &glyf[start..end];
            x_min = x_min.min(i16::from_be_bytes([record[2], record[3]]));
            y_min = y_min.min(i16::from_be_bytes([record[4], record[5]]));
            x_max = x_max.max(i16::from_be_bytes([record[6], record[7]]));
            y_max = y_max.max(i16::from_be_bytes([record[8], record[9]]));
            Some(())
        };
        match loca_fmt {
            0 => {
                if loca.len() < 4 || !loca.len().is_multiple_of(2) {
                    return None;
                }
                for pair in loca.windows(4).step_by(2) {
                    let start = usize::from(u16::from_be_bytes([pair[0], pair[1]])) * 2;
                    let end = usize::from(u16::from_be_bytes([pair[2], pair[3]])) * 2;
                    union_glyph(start, end)?;
                }
            }
            1 => {
                if loca.len() < 8 || !loca.len().is_multiple_of(4) {
                    return None;
                }
                for pair in loca.windows(8).step_by(4) {
                    let start =
                        usize::try_from(u32::from_be_bytes([pair[0], pair[1], pair[2], pair[3]]))
                            .ok()?;
                    let end =
                        usize::try_from(u32::from_be_bytes([pair[4], pair[5], pair[6], pair[7]]))
                            .ok()?;
                    union_glyph(start, end)?;
                }
            }
            _ => return None,
        }
        let inv = 1.0 / f32::from(upem);
        Some(Self {
            left: (f32::from(x_min) * inv).min(0.0),
            top: (-f32::from(y_max) * inv).min(0.0),
            right: (f32::from(x_max) * inv).max(0.0),
            bottom: (-f32::from(y_min) * inv).max(0.0),
        })
    }

    pub(crate) fn expand_glyph(
        self,
        x: f32,
        y: f32,
        size: f32,
        embolden: bool,
        skew: Option<f32>,
    ) -> crate::compiler::PictureBounds {
        if !size.is_finite() {
            return crate::compiler::PictureBounds::Unbounded;
        }
        if size <= 0.0 {
            return crate::compiler::PictureBounds::Empty;
        }
        let bold = if embolden { size * 0.35 + 1.0 } else { 0.5 };
        let height = (self.bottom - self.top).max(0.0) * size + 2.0 * bold;
        let skew_pad = skew.map_or(0.0, |deg| {
            let tan = deg.to_radians().tan();
            if tan.is_finite() {
                tan.abs() * height
            } else {
                f32::INFINITY
            }
        });
        let pad_x = bold + skew_pad + 1.5;
        let pad_y = bold + 1.5;
        crate::compiler::PictureBounds::rect([
            x + self.left * size - pad_x,
            y + self.top * size - pad_y,
            (self.right - self.left) * size + 2.0 * pad_x,
            (self.bottom - self.top) * size + 2.0 * pad_y,
        ])
    }
}

#[derive(Clone, Copy)]
enum FaceInkKind {
    WholeFace { extent: FaceInkExtent, upem: u16 },
    PerGlyph { upem: u16 },
    Unbounded,
}

impl FaceInkKind {
    fn from_font(bytes: &[u8], index: u32) -> Self {
        let Some(idx) = usize::try_from(index).ok() else {
            return Self::Unbounded;
        };
        let Some(font) = swash::FontRef::from_index(bytes, idx) else {
            return Self::Unbounded;
        };
        if font.table(swash::tag_from_bytes(b"COLR")).is_some()
            || font.color_strikes().next().is_some()
            || font.alpha_strikes().next().is_some()
        {
            return Self::Unbounded;
        }
        let Some(upem) = read_upem(font) else {
            return Self::Unbounded;
        };
        if let Some(extent) = FaceInkExtent::from_glyf(font, upem) {
            return Self::WholeFace { extent, upem };
        }
        let mut context = swash::scale::ScaleContext::new();
        if context.builder(font).size(0.0).build().has_outlines() {
            return Self::PerGlyph { upem };
        }
        Self::Unbounded
    }

    fn upem(self) -> Option<u16> {
        match self {
            Self::WholeFace { upem, .. } | Self::PerGlyph { upem } => Some(upem),
            Self::Unbounded => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum RunInkExtent {
    Uniform(Option<FaceInkExtent>),
    PerGlyph,
}

fn read_upem(font: swash::FontRef<'_>) -> Option<u16> {
    let head = font.table(swash::tag_from_bytes(b"head"))?;
    if head.len() < 54 {
        return None;
    }
    let upem = u16::from_be_bytes([head[18], head[19]]);
    (upem > 0).then_some(upem)
}

fn scale_glyph_extent(
    scaler: &mut swash::scale::Scaler<'_>,
    outline: &mut swash::scale::outline::Outline,
    upem: u16,
    glyph_id: u16,
) -> Option<FaceInkExtent> {
    if !scaler.scale_outline_into(glyph_id, outline) {
        return None;
    }
    if outline.points().is_empty() {
        return Some(FaceInkExtent::ZERO);
    }
    let bounds = outline.bounds();
    if bounds.is_empty() {
        return Some(FaceInkExtent::ZERO);
    }
    let inv = 1.0 / f32::from(upem);
    let left = bounds.min.x * inv;
    let top = -bounds.max.y * inv;
    let right = bounds.max.x * inv;
    let bottom = -bounds.min.y * inv;
    if ![left, top, right, bottom].into_iter().all(f32::is_finite) {
        return None;
    }
    Some(FaceInkExtent {
        left: left.min(0.0),
        top: top.min(0.0),
        right: right.max(0.0),
        bottom: bottom.max(0.0),
    })
}

const MAX_GLYPH_EXTENT_VARIANTS: usize = 32;
const MAX_GLYPH_EXTENTS_PER_VARIANT: usize = 8192;

/// One face file the library keeps readable.
struct Face {
    /// Holds the mapped or copied file. Fontique hands out `Blob` handles
    /// for the same data; keeping one alive keeps the address stable.
    bytes: Blob<u8>,
    index: u32,
    ink: Option<FaceInkKind>,
    glyph_extents: FxHashMap<Box<[i16]>, FxHashMap<u16, Option<FaceInkExtent>>>,
    /// Set while a scene, a compiled picture, or a pending frame still
    /// names this face.
    live: Weak<FontFaceId>,
    /// A registered face is kept alive by its family mapping, so it can be
    /// resolved even when the caller dropped the IDs registration returned.
    /// `None` for a system fallback face, or a replaced registration, both
    /// of which are swept once no run names them.
    retained: Option<Arc<FontFaceId>>,
    /// Fontique family this face is mapped to, for registered faces.
    family: Option<String>,
}

#[derive(Default)]
struct Library {
    faces: HashMap<FontFaceId, Face>,
    /// Borrowed identity; each entry is backed by the corresponding live Face.
    by_blob: HashMap<(BlobAddress, u32), FontFaceId>,
    /// Registered family names, most recent first.
    families: Vec<(String, Blob<u8>)>,
    next_id: u64,
}

/// Shared, clonable font library.
#[derive(Clone)]
pub struct FontLibrary {
    inner: Arc<SharedLibrary>,
}

#[derive(Default)]
struct SharedLibrary {
    data: Mutex<Library>,
    registration: Mutex<()>,
    revision: AtomicU64,
}

impl std::fmt::Debug for FontLibrary {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let library = self.lock();
        formatter
            .debug_struct("FontLibrary")
            .field("revision", &self.revision())
            .field("faces", &library.faces.len())
            .finish_non_exhaustive()
    }
}

impl FontLibrary {
    /// An empty library. System fallbacks still resolve through Fontique.
    pub fn new() -> Self {
        Self {
            inner: Arc::new(SharedLibrary::default()),
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Library> {
        self.inner
            .data
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Changes whenever a registration altered the family mapping. Shapers
    /// compare this to decide whether cached layouts are still valid.
    pub fn revision(&self) -> u64 {
        self.inner.revision.load(Ordering::Acquire)
    }

    /// Bytes and collection index of one face, read under the library lock.
    /// `None` after the bytes were freed because nothing named the face
    /// anymore. The raster copies what it needs and releases the lock before
    /// scaling.
    pub fn with_face<R>(&self, id: &FontFaceId, read: impl FnOnce(&[u8], u32) -> R) -> Option<R> {
        let (bytes, index) = self.snapshot(id)?;
        Some(read(bytes.data(), index))
    }

    pub(crate) fn snapshot(&self, id: &FontFaceId) -> Option<(Blob<u8>, u32)> {
        let library = self.lock();
        let face = library.faces.get(id)?;
        Some((face.bytes.clone(), face.index))
    }

    fn face_ink_kind(&self, id: &FontFaceId) -> Option<(FaceInkKind, Blob<u8>, u32)> {
        let (cached, bytes, index) = {
            let library = self.lock();
            let face = library.faces.get(id)?;
            (face.ink, face.bytes.clone(), face.index)
        };
        if let Some(kind) = cached {
            return Some((kind, bytes, index));
        }
        let kind = FaceInkKind::from_font(bytes.data(), index);
        if let Some(face) = self.lock().faces.get_mut(id) {
            face.ink = Some(kind);
        }
        Some((kind, bytes, index))
    }

    #[cfg(test)]
    pub(crate) fn face_ink_extent(&self, id: &FontFaceId) -> Option<FaceInkExtent> {
        let (kind, _, _) = self.face_ink_kind(id)?;
        match kind {
            FaceInkKind::WholeFace { extent, .. } => Some(extent),
            FaceInkKind::PerGlyph { .. } | FaceInkKind::Unbounded => None,
        }
    }

    pub(crate) fn run_glyph_extents(
        &self,
        id: &FontFaceId,
        coords: &[i16],
        glyphs: &[PositionedGlyph],
        per_glyph: &mut Vec<Option<FaceInkExtent>>,
    ) -> RunInkExtent {
        let Some((kind, bytes, index)) = self.face_ink_kind(id) else {
            return RunInkExtent::Uniform(None);
        };
        let coords_key: &[i16] = if coords.iter().any(|&c| c != 0) {
            coords
        } else {
            &[]
        };
        match kind {
            FaceInkKind::Unbounded => return RunInkExtent::Uniform(None),
            FaceInkKind::WholeFace { extent, .. } if coords_key.is_empty() => {
                return RunInkExtent::Uniform(Some(extent));
            }
            FaceInkKind::WholeFace { .. } | FaceInkKind::PerGlyph { .. } => {}
        }
        let Some(upem) = kind.upem() else {
            return RunInkExtent::Uniform(None);
        };
        per_glyph.clear();
        per_glyph.reserve(glyphs.len());
        let mut missing_indices = Vec::new();
        {
            let library = self.lock();
            let cache = library
                .faces
                .get(id)
                .and_then(|face| face.glyph_extents.get(coords_key));
            for (slot_idx, glyph) in glyphs.iter().enumerate() {
                if let Some(&cached) = cache.and_then(|map| map.get(&glyph.id)) {
                    per_glyph.push(cached);
                } else {
                    per_glyph.push(None);
                    missing_indices.push(slot_idx);
                }
            }
        }
        if missing_indices.is_empty() {
            return RunInkExtent::PerGlyph;
        }
        let Some(face_idx) = usize::try_from(index).ok() else {
            return RunInkExtent::PerGlyph;
        };
        let Some(font) = swash::FontRef::from_index(bytes.data(), face_idx) else {
            return RunInkExtent::PerGlyph;
        };
        let mut seen = FxHashSet::default();
        let mut computed: FxHashMap<u16, Option<FaceInkExtent>> = FxHashMap::default();
        let mut context = swash::scale::ScaleContext::new();
        let mut scaler = context
            .builder(font)
            .size(0.0)
            .hint(false)
            .normalized_coords(coords_key.iter().copied())
            .build();
        let mut outline = swash::scale::outline::Outline::new();
        for &slot_idx in &missing_indices {
            let gid = glyphs[slot_idx].id;
            if seen.insert(gid) {
                let extent = scale_glyph_extent(&mut scaler, &mut outline, upem, gid);
                computed.insert(gid, extent);
            }
        }
        for slot_idx in missing_indices {
            let gid = glyphs[slot_idx].id;
            per_glyph[slot_idx] = computed.get(&gid).copied().flatten();
        }
        let mut library = self.lock();
        if let Some(face) = library.faces.get_mut(id) {
            if !face.glyph_extents.contains_key(coords_key)
                && face.glyph_extents.len() >= MAX_GLYPH_EXTENT_VARIANTS
            {
                face.glyph_extents.clear();
            }
            let entry = face.glyph_extents.entry(Box::from(coords_key)).or_default();
            if entry.len().saturating_add(computed.len()) > MAX_GLYPH_EXTENTS_PER_VARIANT {
                entry.clear();
            }
            entry.extend(computed);
        }
        RunInkExtent::PerGlyph
    }

    /// True while the library still holds bytes for `id`.
    pub fn has_face(&self, id: &FontFaceId) -> bool {
        self.lock().faces.contains_key(id)
    }

    /// Whether the selected face belongs to the paragraph's requested family.
    pub(crate) fn is_registered_face(&self, data: &parley::FontData, family: &str) -> bool {
        let address = BlobAddress::new(&data.data);
        self.lock()
            .families
            .iter()
            .any(|(name, blob)| name == family && BlobAddress::new(blob) == address)
    }

    /// Identity of a face Fontique selected, adopting it when it is not a
    /// registered face. Returns a strong ID the caller keeps in a shaped run.
    pub fn resolve(&self, data: &parley::FontData) -> Arc<FontFaceId> {
        let key = (BlobAddress::new(&data.data), data.index);
        let mut library = self.lock();
        if let Some(id) = library.by_blob.get(&key).copied()
            && let Some(face) = library.faces.get_mut(&id)
        {
            // Preserve the identity of a face with the same living blob.
            if let Some(live) = face.live.upgrade() {
                return live;
            }
            let live = Arc::new(id);
            face.live = Arc::downgrade(&live);
            return live;
        }
        library.insert(data.data.clone(), data.index, None)
    }

    /// Registers every face in `bytes` under `family`.
    ///
    /// Returns one ID per face the file contains, in file order. Invalid
    /// bytes return [`Status::BadScene`] and leave the library unchanged.
    /// A same-family registration replaces the mapping; the previous faces
    /// stay readable until nothing names them.
    pub fn register(
        &self,
        context: &mut FontContext,
        bytes: Arc<[u8]>,
        family: &str,
    ) -> Result<Vec<Arc<FontFaceId>>, Status> {
        if bytes.is_empty() || family.is_empty() {
            return Err(Status::BadScene);
        }
        let blob = Blob::new(Arc::new(Bytes(bytes)));
        let mut next = FontContext::new();
        let registered = register_family(&mut next, &blob, family);
        if registered.is_empty() {
            return Err(Status::BadScene);
        }
        // Fontique merges faces when they share a family. Rebuild the small
        // set of app registrations to replace the entire old family.
        let _registration = self
            .inner
            .registration
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut families = self.lock().families.clone();
        families.retain(|(name, _)| name != family);
        for (name, bytes) in &families {
            register_family(&mut next, bytes, name);
        }
        families.push((family.to_owned(), blob.clone()));
        *context = next;

        let mut library = self.lock();
        for face in library.faces.values_mut() {
            if face.family.as_deref() == Some(family) {
                face.retained = None;
                face.family = None;
            }
        }
        let ids = registered
            .into_iter()
            .flat_map(|(_, infos)| infos)
            .map(|info| library.insert(blob.clone(), info.index(), Some(family)))
            .collect();
        library.families = families;
        self.inner.revision.fetch_add(1, Ordering::Release);
        Ok(ids)
    }

    #[cfg(debug_assertions)]
    pub(crate) fn unregister(&self, context: &mut FontContext, family: &str) {
        let _registration = self
            .inner
            .registration
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut library = self.lock();
        library.families.retain(|(name, _)| name != family);
        let mut next = FontContext::new();
        for (name, blob) in &library.families {
            register_family(&mut next, blob, name);
        }
        for face in library
            .faces
            .values_mut()
            .filter(|face| face.family.as_deref() == Some(family))
        {
            face.retained = None;
            face.family = None;
        }
        *context = next;
        self.inner.revision.fetch_add(1, Ordering::Release);
    }

    /// Drops the bytes of faces nothing names anymore. Called by the raster
    /// between frames; the UI never needs this.
    pub fn sweep(&self) -> usize {
        let mut library = self.lock();
        let before = library.faces.len();
        let Library { faces, by_blob, .. } = &mut *library;
        faces.retain(|_, face| face.retained.is_some() || face.live.strong_count() != 0);
        by_blob.retain(|_, id| faces.contains_key(id));
        before - faces.len()
    }

    /// Live faces, for diagnostics.
    pub fn len(&self) -> usize {
        self.lock().faces.len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Family names, most recent registration first.
    pub fn families(&self) -> Vec<String> {
        self.lock()
            .families
            .iter()
            .rev()
            .map(|(name, _)| name.clone())
            .collect()
    }
}

impl Library {
    fn insert(&mut self, bytes: Blob<u8>, index: u32, family: Option<&str>) -> Arc<FontFaceId> {
        let id = Arc::new(FontFaceId(self.next_id));
        self.next_id = self.next_id.wrapping_add(1);
        self.by_blob.insert((BlobAddress::new(&bytes), index), *id);
        self.faces.insert(
            *id,
            Face {
                bytes,
                index,
                ink: None,
                glyph_extents: FxHashMap::default(),
                live: Arc::downgrade(&id),
                retained: family.map(|_| Arc::clone(&id)),
                family: family.map(str::to_owned),
            },
        );
        id
    }
}

fn register_family(
    context: &mut FontContext,
    blob: &Blob<u8>,
    family: &str,
) -> Vec<(FamilyId, Vec<fontique::FontInfo>)> {
    let registered = context.collection.register_fonts(
        blob.clone(),
        Some(FontInfoOverride {
            family_name: Some(family),
            width: None,
            style: None,
            weight: None,
            axes: None,
        }),
    );
    let generic = match family {
        "Sans" => Some(GenericFamily::SansSerif),
        "Serif" => Some(GenericFamily::Serif),
        "Monospace" => Some(GenericFamily::Monospace),
        _ => None,
    };
    if let Some(generic) = generic
        && !registered.is_empty()
    {
        context
            .collection
            .set_generic_families(generic, registered.iter().map(|(id, _)| *id));
    }
    registered
}

impl Default for FontLibrary {
    fn default() -> Self {
        Self::new()
    }
}

/// Owned font bytes behind Fontique's `AsRef<[u8]>` blob interface.
struct Bytes(Arc<[u8]>);

impl AsRef<[u8]> for Bytes {
    fn as_ref(&self) -> &[u8] {
        &self.0
    }
}

// Fontique can issue new handles for the same allocation. The library only
// compares addresses while holding the map lock and while both blobs are alive.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
struct BlobAddress {
    start: usize,
    len: usize,
}

impl BlobAddress {
    fn new(blob: &Blob<u8>) -> Self {
        Self {
            start: blob.data().as_ptr() as usize,
            len: blob.data().len(),
        }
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
    /// Lookups satisfied by the ASCII fast path instead of Parley.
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
}

#[cfg(test)]
mod tests {
    use super::FontLibrary;
    use parley::FontContext;
    use std::sync::Arc;

    fn invalid() -> Arc<[u8]> {
        Arc::from(b"SECRET-FONT-BYTES-DO-NOT-LOG".as_slice())
    }

    #[test]
    fn rejected_bytes_do_not_bump_the_revision() {
        let library = FontLibrary::new();
        let mut context = FontContext::new();
        let error = library
            .register(&mut context, invalid(), "Custom")
            .unwrap_err();
        assert_eq!(error, crate::Status::BadScene);
        assert_eq!(library.revision(), 0);
        assert!(library.is_empty());
        assert!(library.families().is_empty());
    }

    #[test]
    fn same_family_replaces_the_mapping_and_keeps_old_faces_readable() {
        let bytes: Arc<[u8]> = Arc::from(crate::tests::ROBOTO);
        let library = FontLibrary::new();
        let mut context = FontContext::new();
        let first = library
            .register(&mut context, Arc::clone(&bytes), "Sans")
            .expect("Roboto registers");
        assert_eq!(library.revision(), 1);
        let second = library
            .register(&mut context, Arc::clone(&bytes), "Sans")
            .expect("Roboto registers again");
        assert_eq!(library.revision(), 2);
        assert_ne!(first[0], second[0]);
        let first_id = *first[0];
        let second_id = *second[0];
        assert!(library.with_face(&first_id, |bytes, _| !bytes.is_empty()) == Some(true));
        drop(first);
        drop(second);
        // A replaced registration is swept once nothing names it. The
        // current mapping keeps its bytes even when the caller dropped the
        // IDs, so a later frame can still resolve the family.
        assert_eq!(library.sweep(), 1);
        assert!(!library.has_face(&first_id));
        assert!(library.has_face(&second_id));
        assert_eq!(library.families(), ["Sans"]);
    }

    #[test]
    #[cfg(target_os = "macos")]
    fn a_ttc_registers_one_face_per_index() {
        let Ok(bytes) = std::fs::read("/System/Library/Fonts/Hiragino Sans GB.ttc") else {
            return;
        };
        let library = FontLibrary::new();
        let mut context = FontContext::new();
        let ids = library
            .register(&mut context, bytes.into(), "SansCJK")
            .expect("CJK registers");
        assert!(ids.len() >= 2, "TTC faces: {}", ids.len());
        let indexes: Vec<u32> = ids
            .iter()
            .map(|id| library.with_face(id, |_, index| index).expect("face"))
            .collect();
        assert!(indexes.windows(2).any(|pair| pair[0] != pair[1]));
    }

    #[test]
    fn face_ink_extent_reads_bundled_roboto_bounds() {
        let library = FontLibrary::new();
        let mut context = FontContext::new();
        let ids = library
            .register(&mut context, Arc::from(crate::tests::ROBOTO), "Sans")
            .expect("Roboto registers");
        let extent = library
            .face_ink_extent(&ids[0])
            .expect("bundled Roboto is static TrueType");
        assert!(
            extent.right > 2.0,
            "expected Roboto right > 2.0, got {extent:?}"
        );
        assert!(extent.left < 0.0 && extent.top < 0.0 && extent.bottom > 0.0);
        assert_eq!(library.face_ink_extent(&ids[0]), Some(extent));
    }

    #[test]
    fn swash_outline_extent_matches_glyf_orientation() {
        let font = swash::FontRef::from_index(crate::DEFAULT_SANS_FONT, 0).expect("font");
        let upem = super::read_upem(font).expect("upem");
        let face_extent = super::FaceInkExtent::from_font(crate::DEFAULT_SANS_FONT, 0)
            .expect("Roboto whole-face extent");
        let charmap = font.charmap();
        let mut ctx = swash::scale::ScaleContext::new();
        let mut scaler = ctx.builder(font).size(0.0).hint(false).build();
        let mut outline = swash::scale::outline::Outline::new();

        let space_id = charmap.map(' ');
        assert_eq!(
            super::scale_glyph_extent(&mut scaler, &mut outline, upem, space_id),
            Some(super::FaceInkExtent::ZERO)
        );

        let h_ext = super::scale_glyph_extent(&mut scaler, &mut outline, upem, charmap.map('H'))
            .expect("H outline");
        assert!(
            h_ext.top < -0.5,
            "ascender should be negative y-down: {h_ext:?}"
        );
        assert!(h_ext.right > 0.4, "H should advance positively: {h_ext:?}");
        assert!(h_ext.left >= face_extent.left - 0.01);
        assert!(h_ext.right <= face_extent.right + 0.01);
        assert!(h_ext.top >= face_extent.top - 0.01);
        assert!(h_ext.bottom <= face_extent.bottom + 0.01);

        let g_ext = super::scale_glyph_extent(&mut scaler, &mut outline, upem, charmap.map('g'))
            .expect("g outline");
        assert!(
            g_ext.bottom > 0.1,
            "descender should be positive y-down: {g_ext:?}"
        );
    }

    #[test]
    #[cfg(target_os = "macos")]
    fn sfns_mono_and_hiragino_produce_finite_run_bounds() {
        use engine::scene::{Command, Picture, PictureId, TextStyle};
        use engine::text::{Shaper, metrics_key};

        if let Ok(bytes) = std::fs::read("/System/Library/Fonts/SFNSMono.ttf") {
            let library = FontLibrary::new();
            let mut shaper = crate::ParleyShaper::new(library.clone());
            assert!(shaper.register("Monospace", &bytes));
            for weight in [400u16, 700u16] {
                let style = TextStyle {
                    family: Some("Monospace".to_owned()),
                    weight,
                    ..TextStyle::default()
                };
                let key = metrics_key(Arc::from("Hello 01"), Arc::new(style), &[], 14.0, 200.0);
                let shaped = shaper.metrics(&key).shaped.clone();
                let face_id = Arc::clone(&shaped.as_ref().expect("shaped paragraph").runs[0].face);
                assert!(
                    library.face_ink_extent(&face_id).is_some(),
                    "SFNSMono should expose whole-face glyf bounds at default axis"
                );
                let pic = Picture::new(
                    PictureId(1),
                    1,
                    (0.0, 0.0),
                    Arc::from([Command::Text {
                        x: 0.0,
                        y: 0.0,
                        shaped,
                        color: [0, 0, 0, 255],
                        span_paints: Arc::from([]),
                    }]),
                );
                let prepared = crate::compiler::prepare(&pic, &library, 2.0, None, &mut |_| {
                    crate::textures::Load::Missing
                })
                .expect("prepare SFNSMono");
                assert!(
                    matches!(prepared.bounds(), crate::compiler::PictureBounds::Rect(_)),
                    "SFNSMono weight {weight} bounds should be finite, got {:?}",
                    prepared.bounds()
                );
            }
        }

        if let Ok(bytes) = std::fs::read("/System/Library/Fonts/Hiragino Sans GB.ttc") {
            let library = FontLibrary::new();
            let mut shaper = crate::ParleyShaper::new(library.clone());
            assert!(shaper.register("SansCJK", &bytes));
            let style = TextStyle {
                family: Some("SansCJK".to_owned()),
                ..TextStyle::default()
            };
            let key = metrics_key(
                Arc::from("你好 hello 世界"),
                Arc::new(style),
                &[],
                14.0,
                200.0,
            );
            let shaped = shaper.metrics(&key).shaped.clone();
            let pic = Picture::new(
                PictureId(2),
                1,
                (0.0, 0.0),
                Arc::from([Command::Text {
                    x: 0.0,
                    y: 0.0,
                    shaped,
                    color: [0, 0, 0, 255],
                    span_paints: Arc::from([]),
                }]),
            );
            let prepared = crate::compiler::prepare(&pic, &library, 2.0, None, &mut |_| {
                crate::textures::Load::Missing
            })
            .expect("prepare Hiragino");
            assert!(
                matches!(prepared.bounds(), crate::compiler::PictureBounds::Rect(_)),
                "Hiragino CFF bounds should be finite via per-glyph outlines, got {:?}",
                prepared.bounds()
            );
        }
    }
}
