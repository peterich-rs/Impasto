//! OpenHarmony `rawfile` reading, script loading, and native `ImageKit` RGBA decoding.

use std::collections::HashMap;
use std::ffi::{CStr, CString, c_void};
use std::ptr::NonNull;
use std::sync::{Arc, Mutex, OnceLock};

use crate::SessionError;

use super::purgeable::OhosPurgeableBlob;
use super::script_asset_path;
use super::sys;

const MAX_PURGEABLE_CACHE_ENTRIES: usize = 48;
const MAX_PURGEABLE_CACHE_BYTES: usize = 16 * 1024 * 1024;

/// Owned `NativeResourceManager*` initialized from an ArkTS `resourceManager.ResourceManager`,
/// paired with an OS-reclaimable `OH_PurgeableMemory` encoded-asset cache.
pub(crate) struct OhosAssets {
    manager: NonNull<sys::NativeResourceManager>,
    purgeable_cache: Mutex<HashMap<String, OhosPurgeableBlob>>,
}

// SAFETY: `NativeResourceManager` is thread-safe for concurrent `OpenRawFile` calls.
unsafe impl Send for OhosAssets {}
// SAFETY: See `Send` impl above.
unsafe impl Sync for OhosAssets {}

impl OhosAssets {
    /// Initialize from an ArkTS `ResourceManager` N-API handle.
    pub(crate) fn from_napi(
        env: sys::napi_env,
        js_res_mgr: sys::napi_value,
    ) -> Result<Arc<Self>, String> {
        if js_res_mgr.is_null() {
            return Err("resourceManager was null".to_owned());
        }
        // SAFETY: `env` and `js_res_mgr` are live on the ArkTS main thread.
        let raw = unsafe { sys::OH_ResourceManager_InitNativeResourceManager(env, js_res_mgr) };
        let Some(manager) = NonNull::new(raw) else {
            return Err("OH_ResourceManager_InitNativeResourceManager returned null".to_owned());
        };
        Ok(Arc::new(Self {
            manager,
            purgeable_cache: Mutex::new(HashMap::new()),
        }))
    }

    pub(crate) fn read_bytes(&self, path: &CStr) -> Option<Vec<u8>> {
        // SAFETY: `self.manager` is live until `Drop`, and `path` is NUL-terminated.
        let raw_file =
            unsafe { sys::OH_ResourceManager_OpenRawFile(self.manager.as_ptr(), path.as_ptr()) };
        if raw_file.is_null() {
            return None;
        }
        let guard = RawFileGuard(raw_file);
        // SAFETY: `guard.0` is an open `RawFile*`.
        let size = unsafe { sys::OH_ResourceManager_GetRawFileSize(guard.0) };
        let Ok(len) = usize::try_from(size) else {
            return None;
        };
        if len == 0 {
            return Some(Vec::new());
        }
        let mut bytes = vec![0u8; len];
        let mut offset = 0usize;
        while offset < len {
            // SAFETY: `bytes[offset..]` has `len - offset` writable bytes and `guard.0` is open.
            let read = unsafe {
                sys::OH_ResourceManager_ReadRawFile(
                    guard.0,
                    bytes[offset..].as_mut_ptr().cast::<c_void>(),
                    len - offset,
                )
            };
            if read <= 0 {
                break;
            }
            offset += read as usize;
        }
        bytes.truncate(offset);
        Some(bytes)
    }

    pub(crate) fn read_bytes_limited(&self, path: &CStr, limit: usize) -> Result<Vec<u8>, String> {
        let key = path.to_str().ok();
        if let Some(k) = key {
            let cached = self
                .purgeable_cache
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .get(k)
                .and_then(OhosPurgeableBlob::read_bytes);
            if let Some(bytes) = cached {
                if bytes.len() <= limit {
                    return Ok(bytes);
                }
            }
        }
        // SAFETY: `self.manager` is live until `Drop`, and `path` is NUL-terminated.
        let raw_file =
            unsafe { sys::OH_ResourceManager_OpenRawFile(self.manager.as_ptr(), path.as_ptr()) };
        if raw_file.is_null() {
            return Err("missing packaged asset".to_owned());
        }
        let guard = RawFileGuard(raw_file);
        // SAFETY: `guard.0` is an open `RawFile*`.
        let size = unsafe { sys::OH_ResourceManager_GetRawFileSize(guard.0) };
        let len = usize::try_from(size).map_err(|_| "negative rawfile size".to_owned())?;
        if len > limit {
            return Err(format!("asset exceeds {limit} byte limit ({len} bytes)"));
        }
        let mut bytes = vec![0u8; len];
        let mut offset = 0usize;
        while offset < len {
            // SAFETY: `bytes[offset..]` has `len - offset` writable bytes.
            let read = unsafe {
                sys::OH_ResourceManager_ReadRawFile(
                    guard.0,
                    bytes[offset..].as_mut_ptr().cast::<c_void>(),
                    len - offset,
                )
            };
            if read <= 0 {
                break;
            }
            offset += read as usize;
        }
        bytes.truncate(offset);
        if let Some(k) = key
            && !bytes.is_empty()
            && bytes.len() <= 2 * 1024 * 1024
        {
            let mut cache = self
                .purgeable_cache
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let total_bytes: usize = cache.values().map(OhosPurgeableBlob::len).sum();
            if cache.len() >= MAX_PURGEABLE_CACHE_ENTRIES
                || total_bytes + bytes.len() > MAX_PURGEABLE_CACHE_BYTES
            {
                cache.clear();
            }
            cache.insert(k.to_owned(), OhosPurgeableBlob::from_slice(&bytes));
        }
        Ok(bytes)
    }

    /// Probes the exact byte length of a packaged rawfile via `OpenRawFile64` (`@since 11`)
    /// without reading its contents into memory.
    pub(crate) fn rawfile_size(&self, path: &CStr) -> Option<u64> {
        // SAFETY: `self.manager` is live until `Drop`, and `path` is NUL-terminated.
        let raw64 =
            unsafe { sys::OH_ResourceManager_OpenRawFile64(self.manager.as_ptr(), path.as_ptr()) };
        if raw64.is_null() {
            return None;
        }
        let guard = RawFile64Guard(raw64);
        // SAFETY: `guard.0` is an open `RawFile64*`.
        let size = unsafe { sys::OH_ResourceManager_GetRawFileSize64(guard.0) };
        u64::try_from(size).ok()
    }

    /// Opens a packaged rawfile and acquires its 32-bit `RawFileDescriptor` (`@since 12`)
    /// for direct `OH_ImageSourceNative_CreateFromRawFile` decoding.
    pub(crate) fn open_descriptor(&self, path: &CStr) -> Option<RawFileDescriptorGuard> {
        // SAFETY: `self.manager` is live until `Drop`, and `path` is NUL-terminated.
        let raw_file =
            unsafe { sys::OH_ResourceManager_OpenRawFile(self.manager.as_ptr(), path.as_ptr()) };
        if raw_file.is_null() {
            return None;
        }
        let file_guard = RawFileGuard(raw_file);
        let mut desc = sys::RawFileDescriptor::default();
        // SAFETY: `file_guard.0` is open and `desc` is writable.
        let ok =
            unsafe { sys::OH_ResourceManager_GetRawFileDescriptorData(file_guard.0, &mut desc) };
        if !ok || desc.fd < 0 || desc.length <= 0 {
            return None;
        }
        Some(RawFileDescriptorGuard {
            _file: file_guard,
            desc,
        })
    }
}

impl Drop for OhosAssets {
    fn drop(&mut self) {
        // SAFETY: `self.manager` was returned by `InitNativeResourceManager` and is uniquely owned.
        unsafe { sys::OH_ResourceManager_ReleaseNativeResourceManager(self.manager.as_ptr()) };
    }
}

struct RawFileGuard(*mut sys::RawFile);

impl Drop for RawFileGuard {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: `self.0` was opened by `OH_ResourceManager_OpenRawFile`.
            unsafe { sys::OH_ResourceManager_CloseRawFile(self.0) };
        }
    }
}

struct RawFile64Guard(*mut sys::RawFile64);

impl Drop for RawFile64Guard {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: `self.0` was opened by `OH_ResourceManager_OpenRawFile64`.
            unsafe { sys::OH_ResourceManager_CloseRawFile64(self.0) };
        }
    }
}

pub(crate) struct RawFileDescriptorGuard {
    _file: RawFileGuard,
    pub(crate) desc: sys::RawFileDescriptor,
}

impl Drop for RawFileDescriptorGuard {
    fn drop(&mut self) {
        // SAFETY: `self.desc` was acquired via `OH_ResourceManager_GetRawFileDescriptorData`.
        unsafe {
            let _ = sys::OH_ResourceManager_ReleaseRawFileDescriptorData(&self.desc);
        }
    }
}

pub(crate) fn load_script(
    assets: &OhosAssets,
    requested: Option<&str>,
) -> Result<(String, Vec<u8>), SessionError> {
    let mut names = Vec::new();
    if let Some(path) = requested.and_then(script_asset_path) {
        names.push(path);
    }
    names.push("app.bin".to_owned());
    names.push("app.js".to_owned());
    names.push("main.js".to_owned());
    for name in names {
        let Ok(path) = CString::new(name.clone()) else {
            continue;
        };
        if let Some(bytes) = assets.read_bytes(&path) {
            return Ok((name, bytes));
        }
    }
    Err(SessionError::Runtime)
}

pub(crate) struct OhosAssetDecoder {
    pub(crate) assets: Arc<OhosAssets>,
    pub(crate) dma_enabled: bool,
}

impl crate::ImageDecoder for OhosAssetDecoder {
    fn read_packaged_asset(&self, relative: &str, limit: usize) -> Result<Arc<[u8]>, String> {
        #[cfg(debug_assertions)]
        match crate::dev_channel::asset_override(relative) {
            crate::dev_channel::AssetOverride::File(path) => {
                let file = std::fs::File::open(path).map_err(|error| error.to_string())?;
                let len =
                    usize::try_from(file.metadata().map_err(|error| error.to_string())?.len())
                        .map_err(|error| error.to_string())?;
                return crate::types::read_asset_bytes(file, len, limit);
            }
            crate::dev_channel::AssetOverride::Removed => {
                return Err("asset was removed during development".to_owned());
            }
            crate::dev_channel::AssetOverride::Packaged => {}
        }
        let path = CString::new(format!("images/{relative}")).map_err(|error| error.to_string())?;
        self.assets.read_bytes_limited(&path, limit).map(Arc::from)
    }

    fn decode(&self, source: &str) -> Result<crate::ImageHandle, crate::ImageError> {
        self.decode_at(source, 1)
    }

    fn decode_at(
        &self,
        source: &str,
        scale_bucket: u8,
    ) -> Result<crate::ImageHandle, crate::ImageError> {
        self.decode_sized(source, scale_bucket, None)
    }

    fn decode_sized(
        &self,
        source: &str,
        scale_bucket: u8,
        target: Option<crate::DecodeTarget>,
    ) -> Result<crate::ImageHandle, crate::ImageError> {
        match self.load_asset_bytes(source, scale_bucket) {
            Some(Ok(bytes)) => self.decode_bytes_sized(source, &bytes, target),
            Some(Err(err)) => Err(err),
            None => Err(crate::ImageError::Missing),
        }
    }

    fn try_decode_packaged_sized(
        &self,
        source: &str,
        scale_bucket: u8,
        target: Option<crate::DecodeTarget>,
        max_encoded_bytes: usize,
    ) -> Option<Result<crate::PackagedDecodeAttempt, crate::ImageError>> {
        let api = image_kit()?;
        for relative in crate::asset_image_candidates(source, scale_bucket) {
            #[cfg(debug_assertions)]
            match crate::dev_channel::asset_override(&relative) {
                crate::dev_channel::AssetOverride::File(_) => {
                    return Some(Ok(crate::PackagedDecodeAttempt::FallbackToBytes));
                }
                crate::dev_channel::AssetOverride::Removed => continue,
                crate::dev_channel::AssetOverride::Packaged => {}
            }
            let Ok(path) = CString::new(format!("images/{relative}")) else {
                continue;
            };
            let Some(size) = self.assets.rawfile_size(&path) else {
                continue;
            };
            if size == 0 {
                continue;
            }
            if size > max_encoded_bytes as u64 {
                return Some(Err(crate::ImageError::coded(
                    crate::types::ImageErrorCode::TooLarge,
                    format!("image body exceeds limit ({size} bytes)"),
                )));
            }
            let Some(mut desc_guard) = self.assets.open_descriptor(&path) else {
                // Asset exists in HAP (likely compressed so fd descriptor isn't direct):
                // fall back cleanly to `load_asset_bytes` + memory DMA decode.
                return Some(Ok(crate::PackagedDecodeAttempt::FallbackToBytes));
            };
            let mut img_source: *mut c_void = std::ptr::null_mut();
            // SAFETY: `desc_guard.desc` stays live until after `source_guard` drops.
            let status =
                unsafe { (api.create_from_raw_file)(&mut desc_guard.desc, &mut img_source) };
            if status != IMAGE_SUCCESS || img_source.is_null() {
                return Some(Ok(crate::PackagedDecodeAttempt::FallbackToBytes));
            }
            let source_guard = ReleaseGuard {
                ptr: img_source,
                release: api.source_release,
            };

            // Route multi-frame animated assets (GIF/WebP) to the engine's `AnimatedDecoder`.
            let mut frame_count: u32 = 1;
            // SAFETY: `source_guard.ptr` is live and `frame_count` is writable.
            if unsafe { (api.get_frame_count)(source_guard.ptr, &mut frame_count) } == IMAGE_SUCCESS
                && frame_count > 1
            {
                drop(source_guard);
                drop(desc_guard);
                return Some(Ok(crate::PackagedDecodeAttempt::FallbackToBytes));
            }

            let decoded =
                decode_image_source(api, source_guard.ptr, source, target, self.dma_enabled);
            drop(source_guard);
            drop(desc_guard);
            return Some(decoded.map(crate::PackagedDecodeAttempt::Decoded));
        }
        None
    }

    fn load_asset_bytes(
        &self,
        source: &str,
        scale_bucket: u8,
    ) -> Option<Result<Arc<[u8]>, crate::ImageError>> {
        for relative in crate::asset_image_candidates(source, scale_bucket) {
            #[cfg(debug_assertions)]
            match crate::dev_channel::asset_override(&relative) {
                crate::dev_channel::AssetOverride::File(path) => {
                    return Some(
                        std::fs::read(path)
                            .map(Arc::from)
                            .map_err(|error| crate::ImageError::Failed(error.to_string())),
                    );
                }
                crate::dev_channel::AssetOverride::Removed => continue,
                crate::dev_channel::AssetOverride::Packaged => {}
            }
            let Ok(path) = CString::new(format!("images/{relative}")) else {
                continue;
            };
            if let Some(bytes) = self.assets.read_bytes(&path)
                && !bytes.is_empty()
            {
                return Some(Ok(Arc::from(bytes)));
            }
        }
        None
    }

    fn decode_bytes(
        &self,
        source: &str,
        bytes: &[u8],
    ) -> Result<crate::ImageHandle, crate::ImageError> {
        self.decode_bytes_sized(source, bytes, None)
    }

    fn decode_bytes_sized(
        &self,
        source: &str,
        bytes: &[u8],
        target: Option<crate::DecodeTarget>,
    ) -> Result<crate::ImageHandle, crate::ImageError> {
        decode_bytes_native(source, bytes, target, self.dma_enabled)
    }
}

// ---- Dynamic ImageKit (`libimage_source.so`, `libpixelmap.so`, `libnative_buffer.so`) ----

const IMAGE_SUCCESS: i32 = 0;
const PIXEL_FORMAT_RGBA_8888: i32 = 3;
const PIXELMAP_ALPHA_TYPE_OPAQUE: i32 = 1;
const PIXELMAP_ALPHA_TYPE_PREMULTIPLIED: i32 = 2;
const PIXELMAP_ALPHA_TYPE_UNPREMULTIPLIED: i32 = 3;
const IMAGE_ALLOCATOR_TYPE_DMA: i32 = 1;

#[repr(C)]
#[derive(Clone, Copy)]
struct ImageSize {
    width: u32,
    height: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct OhNativeBufferConfig {
    width: i32,
    height: i32,
    format: i32,
    usage: i32,
    stride: i32,
}

type CreateFromDataFn = unsafe extern "C" fn(*mut u8, usize, *mut *mut c_void) -> i32;
type CreateFromRawFileFn =
    unsafe extern "C" fn(*mut sys::RawFileDescriptor, *mut *mut c_void) -> i32;
type SourceGetFrameCountFn = unsafe extern "C" fn(*mut c_void, *mut u32) -> i32;
type SourceInfoCreateFn = unsafe extern "C" fn(*mut *mut c_void) -> i32;
type SourceInfoGetU32Fn = unsafe extern "C" fn(*mut c_void, *mut u32) -> i32;
type SourceInfoReleaseFn = unsafe extern "C" fn(*mut c_void) -> i32;
type SourceGetImageInfoFn = unsafe extern "C" fn(*mut c_void, i32, *mut c_void) -> i32;
type SourceCreatePixelmapFn =
    unsafe extern "C" fn(*mut c_void, *mut c_void, *mut *mut c_void) -> i32;
type SourceCreatePixelmapAllocatorFn =
    unsafe extern "C" fn(*mut c_void, *mut c_void, i32, *mut *mut c_void) -> i32;
type SourceReleaseFn = unsafe extern "C" fn(*mut c_void) -> i32;
type OptionsCreateFn = unsafe extern "C" fn(*mut *mut c_void) -> i32;
type OptionsSetPixelFormatFn = unsafe extern "C" fn(*mut c_void, i32) -> i32;
type OptionsSetDesiredSizeFn = unsafe extern "C" fn(*mut c_void, *mut ImageSize) -> i32;
type OptionsReleaseFn = unsafe extern "C" fn(*mut c_void) -> i32;

type PixelmapInfoCreateFn = unsafe extern "C" fn(*mut *mut c_void) -> i32;
type PixelmapInfoGetU32Fn = unsafe extern "C" fn(*mut c_void, *mut u32) -> i32;
type PixelmapInfoGetI32Fn = unsafe extern "C" fn(*mut c_void, *mut i32) -> i32;
type PixelmapInfoReleaseFn = unsafe extern "C" fn(*mut c_void) -> i32;
type PixelmapGetInfoFn = unsafe extern "C" fn(*mut c_void, *mut c_void) -> i32;
type PixelmapReadPixelsFn = unsafe extern "C" fn(*mut c_void, *mut u8, *mut usize) -> i32;
type PixelmapAccessPixelsFn = unsafe extern "C" fn(*mut c_void, *mut *mut c_void) -> i32;
type PixelmapUnaccessPixelsFn = unsafe extern "C" fn(*mut c_void) -> i32;
type PixelmapGetNativeBufferFn = unsafe extern "C" fn(*mut c_void, *mut *mut c_void) -> i32;
type PixelmapReleaseFn = unsafe extern "C" fn(*mut c_void) -> i32;

type NativeBufferGetConfigFn = unsafe extern "C" fn(*mut c_void, *mut OhNativeBufferConfig);
type NativeBufferMapFn = unsafe extern "C" fn(*mut c_void, *mut *mut c_void) -> i32;
type NativeBufferUnmapFn = unsafe extern "C" fn(*mut c_void) -> i32;
type NativeBufferUnrefFn = unsafe extern "C" fn(*mut c_void) -> i32;

struct NativeBufferOps {
    _lib: libloading::Library,
    get_config: NativeBufferGetConfigFn,
    map: NativeBufferMapFn,
    unmap: NativeBufferUnmapFn,
    unreference: NativeBufferUnrefFn,
}

fn native_buffer_ops() -> Option<&'static NativeBufferOps> {
    static OPS: OnceLock<Option<NativeBufferOps>> = OnceLock::new();
    OPS.get_or_init(|| {
        // SAFETY: `libnative_buffer.so` is an API 9+ system library.
        unsafe {
            let lib = libloading::Library::new("libnative_buffer.so").ok()?;
            let get_config = *lib
                .get::<NativeBufferGetConfigFn>(b"OH_NativeBuffer_GetConfig\0")
                .ok()?;
            let map = *lib
                .get::<NativeBufferMapFn>(b"OH_NativeBuffer_Map\0")
                .ok()?;
            let unmap = *lib
                .get::<NativeBufferUnmapFn>(b"OH_NativeBuffer_Unmap\0")
                .ok()?;
            let unreference = *lib
                .get::<NativeBufferUnrefFn>(b"OH_NativeBuffer_Unreference\0")
                .ok()?;
            Some(NativeBufferOps {
                _lib: lib,
                get_config,
                map,
                unmap,
                unreference,
            })
        }
    })
    .as_ref()
}

struct ImageKitApi {
    _source_lib: libloading::Library,
    _pixelmap_lib: libloading::Library,
    create_from_data: CreateFromDataFn,
    create_from_data_user_buffer: Option<CreateFromDataFn>,
    create_from_raw_file: CreateFromRawFileFn,
    get_frame_count: SourceGetFrameCountFn,
    source_info_create: SourceInfoCreateFn,
    source_info_width: SourceInfoGetU32Fn,
    source_info_height: SourceInfoGetU32Fn,
    source_info_release: SourceInfoReleaseFn,
    source_get_info: SourceGetImageInfoFn,
    source_create_pixelmap: SourceCreatePixelmapFn,
    source_create_pixelmap_allocator: Option<SourceCreatePixelmapAllocatorFn>,
    source_release: SourceReleaseFn,
    options_create: OptionsCreateFn,
    options_set_format: OptionsSetPixelFormatFn,
    options_set_size: OptionsSetDesiredSizeFn,
    options_release: OptionsReleaseFn,
    pm_info_create: PixelmapInfoCreateFn,
    pm_info_width: PixelmapInfoGetU32Fn,
    pm_info_height: PixelmapInfoGetU32Fn,
    pm_info_stride: PixelmapInfoGetU32Fn,
    pm_info_alpha: PixelmapInfoGetI32Fn,
    pm_info_release: PixelmapInfoReleaseFn,
    pm_get_info: PixelmapGetInfoFn,
    pm_read_pixels: PixelmapReadPixelsFn,
    pm_access_pixels: Option<PixelmapAccessPixelsFn>,
    pm_unaccess_pixels: Option<PixelmapUnaccessPixelsFn>,
    pm_get_native_buffer: Option<PixelmapGetNativeBufferFn>,
    pm_release: PixelmapReleaseFn,
}

fn image_kit() -> Option<&'static ImageKitApi> {
    static API: OnceLock<Option<ImageKitApi>> = OnceLock::new();
    API.get_or_init(|| {
        // SAFETY: `libimage_source.so` and `libpixelmap.so` are public HarmonyOS NDK API 12+
        // libraries whose C function signatures match `image_source_native.h` and `pixelmap_native.h`.
        unsafe {
            let source_lib = libloading::Library::new("libimage_source.so").ok()?;
            let pixelmap_lib = libloading::Library::new("libpixelmap.so").ok()?;
            let create_from_data = *source_lib
                .get::<CreateFromDataFn>(b"OH_ImageSourceNative_CreateFromData\0")
                .ok()?;
            let create_from_data_user_buffer = source_lib
                .get::<CreateFromDataFn>(b"OH_ImageSourceNative_CreateFromDataWithUserBuffer\0")
                .ok()
                .map(|s| *s);
            let create_from_raw_file = *source_lib
                .get::<CreateFromRawFileFn>(b"OH_ImageSourceNative_CreateFromRawFile\0")
                .ok()?;
            let get_frame_count = *source_lib
                .get::<SourceGetFrameCountFn>(b"OH_ImageSourceNative_GetFrameCount\0")
                .ok()?;
            let source_info_create = *source_lib
                .get::<SourceInfoCreateFn>(b"OH_ImageSourceInfo_Create\0")
                .ok()?;
            let source_info_width = *source_lib
                .get::<SourceInfoGetU32Fn>(b"OH_ImageSourceInfo_GetWidth\0")
                .ok()?;
            let source_info_height = *source_lib
                .get::<SourceInfoGetU32Fn>(b"OH_ImageSourceInfo_GetHeight\0")
                .ok()?;
            let source_info_release = *source_lib
                .get::<SourceInfoReleaseFn>(b"OH_ImageSourceInfo_Release\0")
                .ok()?;
            let source_get_info = *source_lib
                .get::<SourceGetImageInfoFn>(b"OH_ImageSourceNative_GetImageInfo\0")
                .ok()?;
            let source_create_pixelmap = *source_lib
                .get::<SourceCreatePixelmapFn>(b"OH_ImageSourceNative_CreatePixelmap\0")
                .ok()?;
            let source_create_pixelmap_allocator = source_lib
                .get::<SourceCreatePixelmapAllocatorFn>(
                    b"OH_ImageSourceNative_CreatePixelmapUsingAllocator\0",
                )
                .ok()
                .map(|s| *s);
            let source_release = *source_lib
                .get::<SourceReleaseFn>(b"OH_ImageSourceNative_Release\0")
                .ok()?;
            let options_create = *source_lib
                .get::<OptionsCreateFn>(b"OH_DecodingOptions_Create\0")
                .ok()?;
            let options_set_format = *source_lib
                .get::<OptionsSetPixelFormatFn>(b"OH_DecodingOptions_SetPixelFormat\0")
                .ok()?;
            let options_set_size = *source_lib
                .get::<OptionsSetDesiredSizeFn>(b"OH_DecodingOptions_SetDesiredSize\0")
                .ok()?;
            let options_release = *source_lib
                .get::<OptionsReleaseFn>(b"OH_DecodingOptions_Release\0")
                .ok()?;

            let pm_info_create = *pixelmap_lib
                .get::<PixelmapInfoCreateFn>(b"OH_PixelmapImageInfo_Create\0")
                .ok()?;
            let pm_info_width = *pixelmap_lib
                .get::<PixelmapInfoGetU32Fn>(b"OH_PixelmapImageInfo_GetWidth\0")
                .ok()?;
            let pm_info_height = *pixelmap_lib
                .get::<PixelmapInfoGetU32Fn>(b"OH_PixelmapImageInfo_GetHeight\0")
                .ok()?;
            let pm_info_stride = *pixelmap_lib
                .get::<PixelmapInfoGetU32Fn>(b"OH_PixelmapImageInfo_GetRowStride\0")
                .ok()?;
            let pm_info_alpha = *pixelmap_lib
                .get::<PixelmapInfoGetI32Fn>(b"OH_PixelmapImageInfo_GetAlphaType\0")
                .ok()?;
            let pm_info_release = *pixelmap_lib
                .get::<PixelmapInfoReleaseFn>(b"OH_PixelmapImageInfo_Release\0")
                .ok()?;
            let pm_get_info = *pixelmap_lib
                .get::<PixelmapGetInfoFn>(b"OH_PixelmapNative_GetImageInfo\0")
                .ok()?;
            let pm_read_pixels = *pixelmap_lib
                .get::<PixelmapReadPixelsFn>(b"OH_PixelmapNative_ReadPixels\0")
                .ok()?;
            let pm_access_pixels = pixelmap_lib
                .get::<PixelmapAccessPixelsFn>(b"OH_PixelmapNative_AccessPixels\0")
                .ok()
                .map(|s| *s);
            let pm_unaccess_pixels = pixelmap_lib
                .get::<PixelmapUnaccessPixelsFn>(b"OH_PixelmapNative_UnaccessPixels\0")
                .ok()
                .map(|s| *s);
            let pm_get_native_buffer = pixelmap_lib
                .get::<PixelmapGetNativeBufferFn>(b"OH_PixelmapNative_GetNativeBuffer\0")
                .ok()
                .map(|s| *s);
            let pm_release = *pixelmap_lib
                .get::<PixelmapReleaseFn>(b"OH_PixelmapNative_Release\0")
                .ok()?;

            Some(ImageKitApi {
                _source_lib: source_lib,
                _pixelmap_lib: pixelmap_lib,
                create_from_data,
                create_from_data_user_buffer,
                create_from_raw_file,
                get_frame_count,
                source_info_create,
                source_info_width,
                source_info_height,
                source_info_release,
                source_get_info,
                source_create_pixelmap,
                source_create_pixelmap_allocator,
                source_release,
                options_create,
                options_set_format,
                options_set_size,
                options_release,
                pm_info_create,
                pm_info_width,
                pm_info_height,
                pm_info_stride,
                pm_info_alpha,
                pm_info_release,
                pm_get_info,
                pm_read_pixels,
                pm_access_pixels,
                pm_unaccess_pixels,
                pm_get_native_buffer,
                pm_release,
            })
        }
    })
    .as_ref()
}

/// Owned DMA `OH_NativeBuffer*` obtained from `OH_PixelmapNative_GetNativeBuffer`.
///
/// Transferred from the `io` thread to the `raster` thread inside [`crate::ImageHandle::hardware`]
/// for direct `VK_OHOS_external_memory` import with zero application-side CPU pixel copy.
struct OhosDmaBuffer {
    buffer: NonNull<c_void>,
    size: crate::types::PixelSize,
    row_stride: usize,
    alpha_type: crate::HardwareAlphaType,
}

// SAFETY: `OH_NativeBuffer*` is refcounted by `OH_NativeBuffer_Unreference` and immutable
// after `ImageKit` finishes decoding; only read/imported on the raster thread.
unsafe impl Send for OhosDmaBuffer {}
// SAFETY: See `Send` impl above.
unsafe impl Sync for OhosDmaBuffer {}

impl std::fmt::Debug for OhosDmaBuffer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("OhosDmaBuffer")
            .field("size", &self.size)
            .field("row_stride", &self.row_stride)
            .field("alpha_type", &self.alpha_type)
            .finish_non_exhaustive()
    }
}

impl Drop for OhosDmaBuffer {
    fn drop(&mut self) {
        if let Some(ops) = native_buffer_ops() {
            // SAFETY: `OH_PixelmapNative_GetNativeBuffer` acquired a strong reference to
            // `self.buffer` which we uniquely release here.
            unsafe {
                let _ = (ops.unreference)(self.buffer.as_ptr());
            }
        }
    }
}

struct NativeBufferMapGuard {
    ops: &'static NativeBufferOps,
    buffer: NonNull<c_void>,
}

impl Drop for NativeBufferMapGuard {
    fn drop(&mut self) {
        // SAFETY: `self.buffer` was successfully mapped by `OH_NativeBuffer_Map`.
        unsafe {
            let _ = (self.ops.unmap)(self.buffer.as_ptr());
        }
    }
}

impl crate::HardwareImageBuffer for OhosDmaBuffer {
    fn handle(&self) -> crate::types::HardwareBufferHandle {
        crate::types::HardwareBufferHandle::OhosNativeBuffer(self.buffer)
    }

    fn size(&self) -> crate::types::PixelSize {
        self.size
    }

    fn alpha_type(&self) -> crate::HardwareAlphaType {
        self.alpha_type
    }

    fn read_rgba_fallback(&self) -> Option<Vec<u8>> {
        let ops = native_buffer_ops()?;
        let row_bytes = usize::try_from(self.size.width).ok()?.checked_mul(4)?;
        let height = usize::try_from(self.size.height).ok()?;
        let stride = self.row_stride.max(row_bytes);
        let tight_len = row_bytes.checked_mul(height)?;

        let mut vir_addr: *mut c_void = std::ptr::null_mut();
        // SAFETY: `self.buffer` is live and retained for `&self`.
        if unsafe { (ops.map)(self.buffer.as_ptr(), &mut vir_addr) } != 0 || vir_addr.is_null() {
            return None;
        }
        let _unmap = NativeBufferMapGuard {
            ops,
            buffer: self.buffer,
        };
        let mut pixels = vec![0u8; tight_len];
        let src_base = vir_addr.cast::<u8>();
        if stride == row_bytes {
            // SAFETY: mapped buffer holds at least `stride * height` readable bytes.
            let src = unsafe { std::slice::from_raw_parts(src_base, tight_len) };
            pixels.copy_from_slice(src);
        } else {
            for y in 0..height {
                // SAFETY: each row `y < height` lies within `stride * height` readable bytes.
                let src_row =
                    unsafe { std::slice::from_raw_parts(src_base.add(y * stride), row_bytes) };
                let dst_start = y * row_bytes;
                pixels[dst_start..dst_start + row_bytes].copy_from_slice(src_row);
            }
        }
        drop(_unmap);
        if self.alpha_type == crate::HardwareAlphaType::Premultiplied {
            crate::unpremultiply_rgba(&mut pixels);
        }
        Some(pixels)
    }
}

struct ReleaseGuard {
    ptr: *mut c_void,
    release: unsafe extern "C" fn(*mut c_void) -> i32,
}

impl Drop for ReleaseGuard {
    fn drop(&mut self) {
        if !self.ptr.is_null() {
            // SAFETY: `self.ptr` was created by the matching ImageKit constructor.
            unsafe {
                let _ = (self.release)(self.ptr);
            }
        }
    }
}

struct AccessPixelsGuard {
    pixelmap: *mut c_void,
    unaccess: PixelmapUnaccessPixelsFn,
}

impl Drop for AccessPixelsGuard {
    fn drop(&mut self) {
        // SAFETY: paired with a successful `OH_PixelmapNative_AccessPixels`.
        unsafe {
            let _ = (self.unaccess)(self.pixelmap);
        }
    }
}

fn map_pixelmap_alpha(alpha_type: i32) -> crate::HardwareAlphaType {
    match alpha_type {
        PIXELMAP_ALPHA_TYPE_OPAQUE => crate::HardwareAlphaType::Opaque,
        PIXELMAP_ALPHA_TYPE_UNPREMULTIPLIED => crate::HardwareAlphaType::Unpremultiplied,
        _ => crate::HardwareAlphaType::Premultiplied,
    }
}

fn decode_bytes_native(
    source_uri: &str,
    bytes: &[u8],
    target: Option<crate::DecodeTarget>,
    dma_enabled: bool,
) -> Result<crate::ImageHandle, crate::ImageError> {
    use crate::ImageError;
    let api = image_kit()
        .ok_or_else(|| ImageError::Failed("OHOS ImageKit libraries unavailable".to_owned()))?;
    if bytes.is_empty() {
        return Err(ImageError::Failed("empty image".to_owned()));
    }

    let mut owned_copy: Option<Vec<u8>> = None;
    let mut source: *mut c_void = std::ptr::null_mut();
    let status = if let Some(create_user_buf) = api.create_from_data_user_buffer {
        // API 20+: zero-copy borrow of `bytes` kept alive until `source_guard` drops below.
        // SAFETY: `bytes` stays immutable and live through `drop(source_guard)`.
        unsafe { create_user_buf(bytes.as_ptr().cast_mut(), bytes.len(), &mut source) }
    } else {
        let mut owned = bytes.to_vec();
        // SAFETY: `owned` is moved into `owned_copy` and kept alive through `drop(source_guard)`.
        let st = unsafe { (api.create_from_data)(owned.as_mut_ptr(), owned.len(), &mut source) };
        owned_copy = Some(owned);
        st
    };
    if status != IMAGE_SUCCESS || source.is_null() {
        return Err(ImageError::Failed(format!(
            "OH_ImageSourceNative create from data failed: {status}"
        )));
    }
    let source_guard = ReleaseGuard {
        ptr: source,
        release: api.source_release,
    };
    let result = decode_image_source(api, source_guard.ptr, source_uri, target, dma_enabled);
    drop(source_guard);
    drop(owned_copy);
    result
}

fn decode_image_source(
    api: &'static ImageKitApi,
    source_ptr: *mut c_void,
    source_uri: &str,
    target: Option<crate::DecodeTarget>,
    dma_enabled: bool,
) -> Result<crate::ImageHandle, crate::ImageError> {
    use crate::ImageError;

    let mut info: *mut c_void = std::ptr::null_mut();
    // SAFETY: `info` out-pointer is valid.
    if unsafe { (api.source_info_create)(&mut info) } != IMAGE_SUCCESS || info.is_null() {
        return Err(ImageError::Failed(
            "OH_ImageSourceInfo_Create failed".to_owned(),
        ));
    }
    let info_guard = ReleaseGuard {
        ptr: info,
        release: api.source_info_release,
    };
    // SAFETY: `source_ptr` and `info_guard.ptr` are live.
    if unsafe { (api.source_get_info)(source_ptr, 0, info_guard.ptr) } != IMAGE_SUCCESS {
        return Err(ImageError::Failed(
            "OH_ImageSourceNative_GetImageInfo failed".to_owned(),
        ));
    }
    let (mut orig_w, mut orig_h) = (0u32, 0u32);
    // SAFETY: `info_guard.ptr` is populated.
    unsafe {
        let _ = (api.source_info_width)(info_guard.ptr, &mut orig_w);
        let _ = (api.source_info_height)(info_guard.ptr, &mut orig_h);
    }
    if orig_w == 0 || orig_h == 0 {
        return Err(ImageError::Failed(format!(
            "invalid image size {orig_w}x{orig_h}"
        )));
    }
    let original_size = [orig_w, orig_h];

    let mut options: *mut c_void = std::ptr::null_mut();
    // SAFETY: `options` out-pointer is valid.
    if unsafe { (api.options_create)(&mut options) } != IMAGE_SUCCESS || options.is_null() {
        return Err(ImageError::Failed(
            "OH_DecodingOptions_Create failed".to_owned(),
        ));
    }
    let options_guard = ReleaseGuard {
        ptr: options,
        release: api.options_release,
    };
    // SAFETY: `options_guard.ptr` is live.
    let _ = unsafe { (api.options_set_format)(options_guard.ptr, PIXEL_FORMAT_RGBA_8888) };
    let [mut req_w, mut req_h] = original_size;
    if let Some(target) = target {
        let [w, h] = target.fit(original_size);
        if w > 0 && h > 0 && (w < orig_w || h < orig_h) {
            let mut desired = ImageSize {
                width: w,
                height: h,
            };
            // SAFETY: `options_guard.ptr` and `desired` are live.
            if unsafe { (api.options_set_size)(options_guard.ptr, &mut desired) } == IMAGE_SUCCESS {
                req_w = w;
                req_h = h;
            }
        }
    }
    if !crate::pixel_count_ok([req_w, req_h]) {
        return Err(ImageError::coded(
            crate::types::ImageErrorCode::TooLarge,
            format!("image exceeds pixel budget: {req_w}×{req_h}"),
        ));
    }

    let mut pixelmap: *mut c_void = std::ptr::null_mut();
    let mut created_via_dma = false;
    if dma_enabled && let Some(create_allocator) = api.source_create_pixelmap_allocator {
        // API 15+: request DMA-backed PixelMap so `GetNativeBuffer` yields a GPU-importable
        // `OH_NativeBuffer` with zero application-side CPU pixel copy.
        // SAFETY: `source_ptr` and `options_guard.ptr` are live.
        let status = unsafe {
            create_allocator(
                source_ptr,
                options_guard.ptr,
                IMAGE_ALLOCATOR_TYPE_DMA,
                &mut pixelmap,
            )
        };
        if status == IMAGE_SUCCESS && !pixelmap.is_null() {
            created_via_dma = true;
        } else {
            pixelmap = std::ptr::null_mut();
        }
    }
    if pixelmap.is_null() {
        // SAFETY: `source_ptr` and `options_guard.ptr` are live.
        let status =
            unsafe { (api.source_create_pixelmap)(source_ptr, options_guard.ptr, &mut pixelmap) };
        if status != IMAGE_SUCCESS || pixelmap.is_null() {
            return Err(ImageError::Failed(format!(
                "OH_ImageSourceNative_CreatePixelmap failed: {status}"
            )));
        }
    }
    let pm_guard = ReleaseGuard {
        ptr: pixelmap,
        release: api.pm_release,
    };

    let mut pm_info: *mut c_void = std::ptr::null_mut();
    // SAFETY: `pm_info` out-pointer is valid.
    if unsafe { (api.pm_info_create)(&mut pm_info) } != IMAGE_SUCCESS || pm_info.is_null() {
        return Err(ImageError::Failed(
            "OH_PixelmapImageInfo_Create failed".to_owned(),
        ));
    }
    let pm_info_guard = ReleaseGuard {
        ptr: pm_info,
        release: api.pm_info_release,
    };
    // SAFETY: `pm_guard.ptr` and `pm_info_guard.ptr` are live.
    if unsafe { (api.pm_get_info)(pm_guard.ptr, pm_info_guard.ptr) } != IMAGE_SUCCESS {
        return Err(ImageError::Failed(
            "OH_PixelmapNative_GetImageInfo failed".to_owned(),
        ));
    }
    let (mut width, mut height, mut stride, mut alpha_type) = (0u32, 0u32, 0u32, 0i32);
    // SAFETY: `pm_info_guard.ptr` is populated.
    unsafe {
        let _ = (api.pm_info_width)(pm_info_guard.ptr, &mut width);
        let _ = (api.pm_info_height)(pm_info_guard.ptr, &mut height);
        let _ = (api.pm_info_stride)(pm_info_guard.ptr, &mut stride);
        let _ = (api.pm_info_alpha)(pm_info_guard.ptr, &mut alpha_type);
    }
    if width == 0 || height == 0 || !crate::pixel_count_ok([width, height]) {
        return Err(ImageError::Failed(format!(
            "decoded invalid size {width}x{height}"
        )));
    }

    // Fast path: hand the DMA `OH_NativeBuffer` directly to the raster thread for
    // `VK_OHOS_external_memory` import (zero application-side CPU pixel buffer allocation).
    if dma_enabled
        && let Some(get_native_buf) = api.pm_get_native_buffer
        && let Some(nb_ops) = native_buffer_ops()
    {
        let mut raw_nb: *mut c_void = std::ptr::null_mut();
        // SAFETY: `pm_guard.ptr` is a live `OH_PixelmapNative*`.
        if unsafe { get_native_buf(pm_guard.ptr, &mut raw_nb) } == IMAGE_SUCCESS
            && let Some(buffer) = NonNull::new(raw_nb)
        {
            let mut cfg = OhNativeBufferConfig::default();
            // SAFETY: `buffer` is a retained `OH_NativeBuffer*` owned by us until Unreference.
            unsafe { (nb_ops.get_config)(buffer.as_ptr(), &mut cfg) };
            let dims_match = cfg.width == width as i32 && cfg.height == height as i32;
            if dims_match {
                let row_stride = usize::try_from(cfg.stride)
                    .ok()
                    .filter(|&s| s >= width as usize * 4)
                    .unwrap_or(stride as usize);
                let hw = Arc::new(OhosDmaBuffer {
                    buffer,
                    size: crate::types::PixelSize::new(width, height),
                    row_stride,
                    alpha_type: map_pixelmap_alpha(alpha_type),
                });
                tracing::debug!(
                    target: "impasto::io",
                    source = %crate::source_log(source_uri),
                    width,
                    height,
                    stride = row_stride,
                    allocator_dma = created_via_dma,
                    "decoded OHOS static image via DMA OH_NativeBuffer"
                );
                drop(pm_info_guard);
                drop(pm_guard);
                drop(options_guard);
                drop(info_guard);
                return Ok(crate::ImageHandle {
                    geometry: Default::default(),
                    source: Arc::from(source_uri),
                    generation: 0,
                    size: [width, height],
                    original_size,
                    animated: false,
                    pixels: Arc::from([]),
                    gpu: None,
                    hardware: Some(hw),
                });
            }
            // Dimensions diverged from PixelMap metadata; release our ref and fall through to CPU.
            // SAFETY: `buffer` was acquired from `GetNativeBuffer`.
            unsafe {
                let _ = (nb_ops.unreference)(buffer.as_ptr());
            }
        }
    }

    let row_bytes = (width as usize)
        .checked_mul(4)
        .ok_or_else(|| ImageError::Failed("row overflow".to_owned()))?;
    let stride_bytes = (stride as usize).max(row_bytes);
    let tight_len = row_bytes
        .checked_mul(height as usize)
        .ok_or_else(|| ImageError::Failed("size overflow".to_owned()))?;

    let mut pixels = read_pixelmap_cpu(
        api,
        pm_guard.ptr,
        height as usize,
        row_bytes,
        stride_bytes,
        tight_len,
    )?;
    if alpha_type == PIXELMAP_ALPHA_TYPE_PREMULTIPLIED {
        crate::unpremultiply_rgba(&mut pixels);
    }
    drop(pm_info_guard);
    drop(pm_guard);
    drop(options_guard);
    drop(info_guard);
    Ok(crate::ImageHandle {
        geometry: Default::default(),
        source: Arc::from(source_uri),
        generation: 0,
        size: [width, height],
        original_size,
        animated: false,
        pixels: Arc::from(pixels),
        gpu: None,
        hardware: None,
    })
}

fn read_pixelmap_cpu(
    api: &'static ImageKitApi,
    pixelmap: *mut c_void,
    height: usize,
    row_bytes: usize,
    stride_bytes: usize,
    tight_len: usize,
) -> Result<Vec<u8>, crate::ImageError> {
    use crate::ImageError;

    // Prefer `AccessPixels` to copy directly from the PixelMap buffer without an intermediate
    // stride-padded ReadPixels bounce buffer.
    if let (Some(access), Some(unaccess)) = (api.pm_access_pixels, api.pm_unaccess_pixels) {
        let mut addr: *mut c_void = std::ptr::null_mut();
        // SAFETY: `pixelmap` is live and `addr` is writable.
        if unsafe { access(pixelmap, &mut addr) } == IMAGE_SUCCESS && !addr.is_null() {
            let _guard = AccessPixelsGuard { pixelmap, unaccess };
            let mut pixels = vec![0u8; tight_len];
            let src_base = addr.cast::<u8>();
            if stride_bytes == row_bytes {
                // SAFETY: PixelMap backing spans at least `tight_len` readable bytes.
                let src = unsafe { std::slice::from_raw_parts(src_base, tight_len) };
                pixels.copy_from_slice(src);
            } else {
                for y in 0..height {
                    // SAFETY: each row `y < height` lies within `stride_bytes * height` bytes.
                    let src_row = unsafe {
                        std::slice::from_raw_parts(src_base.add(y * stride_bytes), row_bytes)
                    };
                    let dst_start = y * row_bytes;
                    pixels[dst_start..dst_start + row_bytes].copy_from_slice(src_row);
                }
            }
            return Ok(pixels);
        }
    }

    let mut read_len = tight_len;
    let mut pixels = vec![0u8; tight_len];
    // SAFETY: `pixels` holds `read_len` writable bytes and `pixelmap` is live.
    let status = unsafe { (api.pm_read_pixels)(pixelmap, pixels.as_mut_ptr(), &mut read_len) };
    if status != IMAGE_SUCCESS {
        let padded_len = stride_bytes
            .checked_mul(height)
            .ok_or_else(|| ImageError::Failed("padded size overflow".to_owned()))?;
        let mut padded = vec![0u8; padded_len];
        let mut padded_read = padded_len;
        // SAFETY: `padded` holds `padded_read` writable bytes.
        let retry =
            unsafe { (api.pm_read_pixels)(pixelmap, padded.as_mut_ptr(), &mut padded_read) };
        if retry != IMAGE_SUCCESS {
            return Err(ImageError::Failed(format!(
                "OH_PixelmapNative_ReadPixels failed: {retry}"
            )));
        }
        pixels.clear();
        for y in 0..height {
            let start = y * stride_bytes;
            pixels.extend_from_slice(&padded[start..start + row_bytes]);
        }
    }
    Ok(pixels)
}
