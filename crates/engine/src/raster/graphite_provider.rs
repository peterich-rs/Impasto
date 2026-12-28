//! Bounded LRU `graphite::ImageProvider` shared by Metal and Vulkan Graphite backends.

use std::cell::RefCell;
use std::rc::Rc;

use skia_safe::Image;
use skia_safe::gpu::graphite;
use skia_safe::image::RequiredProperties;

use crate::raster::lru::IndexedLru;

const GRAPHITE_IMAGE_CACHE_MAX_ENTRIES: usize = 256;
#[cfg(any(target_os = "ios", target_os = "android", target_env = "ohos"))]
const GRAPHITE_IMAGE_CACHE_MAX_BYTES: usize = 32 * 1024 * 1024;
#[cfg(not(any(target_os = "ios", target_os = "android", target_env = "ohos")))]
const GRAPHITE_IMAGE_CACHE_MAX_BYTES: usize = 64 * 1024 * 1024;

pub(crate) type GraphiteImageLru = IndexedLru<(u32, bool), Image>;

pub(crate) fn new_graphite_image_cache() -> Rc<RefCell<GraphiteImageLru>> {
    Rc::new(RefCell::new(IndexedLru::new(
        GRAPHITE_IMAGE_CACHE_MAX_ENTRIES,
        GRAPHITE_IMAGE_CACHE_MAX_BYTES,
    )))
}

/// Bounded LRU `graphite::ImageProvider` that uploads raster-backed `SkImage`s
/// (decoded assets, RGBA textures, inline images) into Graphite GPU textures.
///
/// Graphite drops raster image draws when no `ImageProvider` is installed on the
/// `Recorder`. The cache borrow is released before calling `texture_from_image`
/// because uploading a picture-backed image can re-enter `find_or_create`.
pub(crate) struct CachingGraphiteImageProvider {
    cache: Rc<RefCell<GraphiteImageLru>>,
}

impl CachingGraphiteImageProvider {
    pub(crate) fn new(cache: Rc<RefCell<GraphiteImageLru>>) -> Self {
        Self { cache }
    }
}

impl graphite::ImageProvider for CachingGraphiteImageProvider {
    fn find_or_create(
        &self,
        recorder: &graphite::BorrowedRecorder<'_>,
        image: &Image,
        required: RequiredProperties,
    ) -> Option<Image> {
        let mipmapped = required.mipmapped;
        let key = (image.unique_id(), mipmapped);
        if let Some(cached) = self.cache.borrow_mut().get(&key).cloned() {
            return Some(cached);
        }
        let uploaded = recorder.texture_from_image(image, required)?;
        let w = usize::try_from(uploaded.width().max(1)).unwrap_or(1);
        let h = usize::try_from(uploaded.height().max(1)).unwrap_or(1);
        let base_bytes = w.saturating_mul(h).saturating_mul(4);
        let cost = if mipmapped {
            base_bytes.saturating_add(base_bytes / 3)
        } else {
            base_bytes
        }
        .max(1);
        let _ = self
            .cache
            .borrow_mut()
            .insert(key, uploaded.clone(), cost, |_, _| {});
        Some(uploaded)
    }
}
