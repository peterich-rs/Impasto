//! HarmonyOS `OH_PurgeableMemory` RAII wrapper (`libpurgeable_memory_ndk.z.so`).
//!
//! Stores reclaimable encoded asset/image bytes in OS-managed purgeable pages so the HarmonyOS
//! kernel can evict cached blobs automatically under memory pressure without killing the app.

#[cfg(target_env = "ohos")]
mod runtime {
    use std::ffi::c_void;
    use std::ptr::NonNull;

    use super::super::ndk::OhosNdkVTable;

    struct CopyInit<'a> {
        src: &'a [u8],
    }

    unsafe extern "C" fn copy_init_cb(data: *mut c_void, size: usize, param: *mut c_void) -> bool {
        if data.is_null() || param.is_null() {
            return false;
        }
        // SAFETY: `param` points to `CopyInit` on the caller's stack for the duration of `Create`.
        let init = unsafe { &*(param as *const CopyInit<'_>) };
        if size < init.src.len() {
            return false;
        }
        // SAFETY: `data` points to `size` writable bytes allocated by `OH_PurgeableMemory_Create`.
        unsafe {
            std::ptr::copy_nonoverlapping(init.src.as_ptr(), data.cast::<u8>(), init.src.len());
        }
        true
    }

    /// Reclaimable byte buffer backed by `OH_PurgeableMemory*` (falls back to `Vec<u8>` if
    /// `libpurgeable_memory_ndk.z.so` is unavailable or allocation fails).
    pub(crate) enum OhosPurgeableBlob {
        Native { raw: NonNull<c_void>, len: usize },
        Heap(Vec<u8>),
    }

    // SAFETY: `OH_PurgeableMemory*` supports thread-safe `BeginRead`/`EndRead` and single-owner `Destroy`.
    unsafe impl Send for OhosPurgeableBlob {}
    // SAFETY: See `Send` impl above.
    unsafe impl Sync for OhosPurgeableBlob {}

    impl OhosPurgeableBlob {
        pub(crate) fn from_slice(bytes: &[u8]) -> Self {
            if bytes.is_empty() {
                return Self::Heap(Vec::new());
            }
            let Some(api) = OhosNdkVTable::get().purgeable_mem.as_ref() else {
                return Self::Heap(bytes.to_vec());
            };
            let mut init = CopyInit { src: bytes };
            // SAFETY: `copy_init_cb` only reads `init.src` synchronously inside `create`.
            let ptr = unsafe {
                (api.create)(bytes.len(), copy_init_cb, (&raw mut init).cast::<c_void>())
            };
            match NonNull::new(ptr) {
                Some(raw) => Self::Native {
                    raw,
                    len: bytes.len(),
                },
                None => Self::Heap(bytes.to_vec()),
            }
        }

        /// Reads the cached bytes into a `Vec<u8>`, returning `None` if the OS purged the pages.
        pub(crate) fn read_bytes(&self) -> Option<Vec<u8>> {
            match self {
                Self::Heap(v) => Some(v.clone()),
                Self::Native { raw, len } => {
                    let api = OhosNdkVTable::get().purgeable_mem.as_ref()?;
                    // SAFETY: `raw` is a live `OH_PurgeableMemory*` owned by `self`.
                    if !unsafe { (api.begin_read)(raw.as_ptr()) } {
                        return None;
                    }
                    let content = unsafe { (api.get_content)(raw.as_ptr()) };
                    let cap = unsafe { (api.content_size)(raw.as_ptr()) };
                    let out = if !content.is_null() && cap >= *len {
                        // SAFETY: pages are pinned between `BeginRead` and `EndRead`.
                        Some(
                            unsafe { std::slice::from_raw_parts(content.cast::<u8>(), *len) }
                                .to_vec(),
                        )
                    } else {
                        None
                    };
                    unsafe { (api.end_read)(raw.as_ptr()) };
                    out
                }
            }
        }

        pub(crate) fn len(&self) -> usize {
            match self {
                Self::Native { len, .. } => *len,
                Self::Heap(v) => v.len(),
            }
        }
    }

    impl Drop for OhosPurgeableBlob {
        fn drop(&mut self) {
            if let Self::Native { raw, .. } = self
                && let Some(api) = OhosNdkVTable::get().purgeable_mem.as_ref()
            {
                // SAFETY: `raw` is exclusively owned by `self` and destroyed once on drop.
                unsafe {
                    let _ = (api.destroy)(raw.as_ptr());
                }
            }
        }
    }
}

#[cfg(target_env = "ohos")]
pub(crate) use runtime::OhosPurgeableBlob;
