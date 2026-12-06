//! Asset bytes and one-shot RGBA decode. `AImageDecoder` is resolved when the device has it.

use std::ffi::{c_char, c_void};
use std::sync::OnceLock;

use ndk::asset::{Asset, AssetManager};

const RTLD_NOW: i32 = 2;
const RGBA_8888: i32 = 1;

unsafe extern "C" {
    fn dlopen(filename: *const c_char, flags: i32) -> *mut c_void;
    fn dlclose(handle: *mut c_void) -> i32;
    fn dlsym(handle: *mut c_void, symbol: *const c_char) -> *mut c_void;
}

type CreateFromBuffer = unsafe extern "C" fn(
    buffer: *const c_void,
    length: usize,
    out_decoder: *mut *mut c_void,
) -> i32;
type HeaderInfo = unsafe extern "C" fn(decoder: *mut c_void) -> *const c_void;
type HeaderI32 = unsafe extern "C" fn(header: *const c_void) -> i32;
type SetFormat = unsafe extern "C" fn(decoder: *mut c_void, format: i32) -> i32;
type SetTargetSize = unsafe extern "C" fn(decoder: *mut c_void, width: i32, height: i32) -> i32;
type MinStride = unsafe extern "C" fn(decoder: *mut c_void) -> usize;
type DecodeImage = unsafe extern "C" fn(
    decoder: *mut c_void,
    pixels: *mut c_void,
    stride: usize,
    size: usize,
) -> i32;
type DeleteDecoder = unsafe extern "C" fn(decoder: *mut c_void);
type SetUnpremultiplied = unsafe extern "C" fn(decoder: *mut c_void, required: u8) -> i32;

struct ImageFns {
    create: CreateFromBuffer,
    header: HeaderInfo,
    width: HeaderI32,
    height: HeaderI32,
    set_format: SetFormat,
    unpremultiply: Option<SetUnpremultiplied>,
    target_size: Option<SetTargetSize>,
    stride: MinStride,
    decode: DecodeImage,
    delete: DeleteDecoder,
}

fn image_fns() -> Option<&'static ImageFns> {
    static FNS: OnceLock<Option<ImageFns>> = OnceLock::new();
    FNS.get_or_init(|| {
        // SAFETY: these two libraries are public NDK images. `AImageDecoder` is
        // exported by `libjnigraphics.so` on current devices; older images also
        // re-export it from `libandroid.so`. A missing symbol means this device
        // has no decoder, and decode then fails closed.
        unsafe {
            let (library, create) = decoder_library()?;
            let symbol = |name: &std::ffi::CStr| dlsym(library, name.as_ptr());
            let header = symbol(c"AImageDecoder_getHeaderInfo");
            let width = symbol(c"AImageDecoderHeaderInfo_getWidth");
            let height = symbol(c"AImageDecoderHeaderInfo_getHeight");
            let set_format = symbol(c"AImageDecoder_setAndroidBitmapFormat");
            let unpremultiply = symbol(c"AImageDecoder_setUnpremultipliedRequired");
            let target_size = symbol(c"AImageDecoder_setTargetSize");
            let stride = symbol(c"AImageDecoder_getMinimumStride");
            let decode = symbol(c"AImageDecoder_decodeImage");
            let delete = symbol(c"AImageDecoder_delete");
            if header.is_null()
                || width.is_null()
                || height.is_null()
                || set_format.is_null()
                || stride.is_null()
                || decode.is_null()
                || delete.is_null()
            {
                dlclose(library);
                return None;
            }
            Some(ImageFns {
                create: std::mem::transmute(create),
                header: std::mem::transmute(header),
                width: std::mem::transmute(width),
                height: std::mem::transmute(height),
                set_format: std::mem::transmute(set_format),
                unpremultiply: if unpremultiply.is_null() {
                    None
                } else {
                    Some(std::mem::transmute(unpremultiply))
                },
                target_size: if target_size.is_null() {
                    None
                } else {
                    Some(std::mem::transmute(target_size))
                },
                stride: std::mem::transmute(stride),
                decode: std::mem::transmute(decode),
                delete: std::mem::transmute(delete),
            })
        }
    })
    .as_ref()
}

fn decoder_library() -> Option<(*mut c_void, *mut c_void)> {
    for name in [c"libjnigraphics.so", c"libandroid.so"] {
        // SAFETY: `name` is a static C string. A null handle means that library
        // is not in this process namespace; the next name is tried.
        let library = unsafe { dlopen(name.as_ptr(), RTLD_NOW) };
        if library.is_null() {
            continue;
        }
        // SAFETY: `library` was checked non-null from `dlopen`, and the symbol name is a static NUL-terminated C string.
        let create = unsafe { dlsym(library, c"AImageDecoder_createFromBuffer".as_ptr()) };
        if !create.is_null() {
            return Some((library, create));
        }
        // SAFETY: this handle was opened above and no symbols escape.
        unsafe { dlclose(library) };
    }
    None
}

pub fn read_bytes(assets: &AssetManager, path: &std::ffi::CStr) -> Option<Vec<u8>> {
    let mut asset: Asset = assets.open(path)?;
    let bytes = asset.buffer().ok()?;
    Some(bytes.to_vec())
}

pub struct Rgba {
    pub width: u32,
    pub height: u32,
    pub original_size: [u32; 2],
    pub pixels: Vec<u8>,
}

struct DecoderGuard {
    decoder: *mut c_void,
    delete: DeleteDecoder,
}

impl Drop for DecoderGuard {
    fn drop(&mut self) {
        // SAFETY: `self.decoder` was successfully created by `AImageDecoder_createFromBuffer`
        // and is uniquely owned by this guard until drop.
        unsafe { (self.delete)(self.decoder) };
    }
}

pub fn decode_rgba(
    bytes: &[u8],
    target: Option<embedder::DecodeTarget>,
) -> Result<Rgba, embedder::ImageError> {
    use embedder::ImageError;
    let fns = image_fns().ok_or_else(|| ImageError::Failed("AImageDecoder is missing".into()))?;
    if bytes.is_empty() {
        return Err(ImageError::Failed("empty image".into()));
    }
    let mut decoder = std::ptr::null_mut();
    // SAFETY: `bytes` lives until `DecoderGuard` drops and deletes `decoder`. The function table was checked non-null.
    let created = unsafe { (fns.create)(bytes.as_ptr().cast(), bytes.len(), &mut decoder) };
    if created != 0 || decoder.is_null() {
        return Err(ImageError::Failed(format!("create {created}")));
    }
    let guard = DecoderGuard {
        decoder,
        delete: fns.delete,
    };
    // SAFETY: `guard.decoder` is a live `AImageDecoder` instance; the returned header pointer is borrowed from `decoder`.
    let header = unsafe { (fns.header)(guard.decoder) };
    if header.is_null() {
        return Err(ImageError::Failed("header is null".into()));
    }
    // SAFETY: `header` was checked non-null and stays valid while `guard.decoder` is alive.
    let (mut width, mut height) = unsafe { ((fns.width)(header), (fns.height)(header)) };
    if width <= 0 || height <= 0 {
        return Err(ImageError::Failed(format!("size {width}x{height}")));
    }
    // AImageDecoder applies the encoded orientation and reports the oriented size.
    let original_size = [width as u32, height as u32];
    // SAFETY: `guard.decoder` is a valid `AImageDecoder` before decoding begins.
    let set_format = unsafe { (fns.set_format)(guard.decoder, RGBA_8888) };
    if set_format != 0 {
        return Err(ImageError::Failed(format!(
            "set_format {set_format} {width}x{height}"
        )));
    }
    if let Some((target, set_size)) = target.zip(fns.target_size) {
        let [w, h] = target.fit(original_size);
        // SAFETY: `guard.decoder` is valid and `w`/`h` fit within `original_size`.
        if (w < width as u32 || h < height as u32)
            && unsafe { set_size(guard.decoder, w as i32, h as i32) } == 0
        {
            width = w as i32;
            height = h as i32;
        }
    }
    if !embedder::pixel_count_ok([width as u32, height as u32]) {
        return Err(ImageError::coded(
            engine::session::ImageErrorCode::TooLarge,
            format!("image exceeds pixel budget: {width}×{height}"),
        ));
    }
    // SAFETY: `guard.decoder` is valid; requesting unpremultiplied output before `decode` is optional.
    let straight = fns
        .unpremultiply
        .is_some_and(|unpremultiply| unsafe { unpremultiply(guard.decoder, 1) } == 0);
    // SAFETY: `guard.decoder` has format and target size configured.
    let stride = unsafe { (fns.stride)(guard.decoder) };
    let Some(row) = (width as usize).checked_mul(4) else {
        return Err(ImageError::Failed("row overflow".into()));
    };
    if stride < row {
        return Err(ImageError::Failed(format!(
            "stride {stride} < {row} set_format {set_format} {width}x{height}"
        )));
    }
    let Some(size) = stride.checked_mul(height as usize) else {
        return Err(ImageError::Failed("size overflow".into()));
    };
    let mut packed = vec![0u8; size];
    // SAFETY: `packed` has length `size == stride * height` and `bytes` remains alive until `guard` drops.
    let status = unsafe { (fns.decode)(guard.decoder, packed.as_mut_ptr().cast(), stride, size) };
    drop(guard);
    if status != 0 {
        return Err(ImageError::Failed(format!(
            "decode {status} set_format {set_format}"
        )));
    }
    let mut pixels = if stride == row {
        packed
    } else {
        let mut tight = Vec::with_capacity(row * height as usize);
        for y in 0..height as usize {
            let start = y * stride;
            tight.extend_from_slice(&packed[start..start + row]);
        }
        tight
    };
    if !straight {
        embedder::unpremultiply_rgba(&mut pixels);
    }
    Ok(Rgba {
        width: width as u32,
        height: height as u32,
        original_size,
        pixels,
    })
}
