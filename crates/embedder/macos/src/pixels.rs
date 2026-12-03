//! ImageIO decoding and straight-alpha sRGB frame dumps.

use std::path::Path;
use std::ptr;

use anyhow::Context;
use objc2_core_foundation::{
    CFBoolean, CFData, CFDictionary, CFNumber, CFString, CFType, CFURL, CFURLPathStyle, CGPoint,
    CGRect, CGSize,
};
use objc2_core_graphics::{
    CGBitmapContextCreate, CGBitmapInfo, CGColorRenderingIntent, CGColorSpace, CGContext,
    CGDataProvider, CGImage, CGImageAlphaInfo, CGImageByteOrderInfo,
};
use objc2_image_io::{
    CGImageDestination, CGImageSource, kCGImagePropertyOrientation, kCGImagePropertyPixelHeight,
    kCGImagePropertyPixelWidth, kCGImageSourceCreateThumbnailFromImageAlways,
    kCGImageSourceCreateThumbnailWithTransform, kCGImageSourceThumbnailMaxPixelSize,
};

pub struct Rgba {
    pub width: u32,
    pub height: u32,
    pub original_width: u32,
    pub original_height: u32,
    pub pixels: Vec<u8>,
}

#[derive(Debug)]
pub enum PixelDecodeError {
    TooLarge { width: u32, height: u32 },
    Failed(String),
}

impl From<anyhow::Error> for PixelDecodeError {
    fn from(error: anyhow::Error) -> Self {
        Self::Failed(error.to_string())
    }
}

impl From<PixelDecodeError> for embedder::ImageError {
    fn from(error: PixelDecodeError) -> Self {
        match error {
            PixelDecodeError::TooLarge { width, height } => Self::coded(
                engine::session::ImageErrorCode::TooLarge,
                format!("image exceeds pixel budget: {width}×{height}"),
            ),
            PixelDecodeError::Failed(message) => Self::Failed(message),
        }
    }
}

pub fn load_rgba_png(
    path: &Path,
    target: Option<embedder::DecodeTarget>,
) -> Result<Rgba, PixelDecodeError> {
    let url = file_url(path)?;
    // SAFETY: `url` is a file URL. A null options dictionary is the documented default.
    let source = unsafe { CGImageSource::with_url(&url, None) }
        .with_context(|| format!("failed to read logo {}", path.display()))?;
    rgba_from_source(&source, &path.display().to_string(), target)
}

/// Decode PNG, JPEG, or WebP bytes to straight-alpha sRGB.
pub fn load_rgba_bytes(
    bytes: &[u8],
    target: Option<embedder::DecodeTarget>,
) -> Result<Rgba, PixelDecodeError> {
    let data = CFData::from_bytes(bytes);
    let source = {
        // SAFETY: `data` retains `bytes`. A null options dictionary is the default.
        unsafe { CGImageSource::with_data(&data, None) }
    }
    .context("image bytes were not decoded")?;
    rgba_from_source(&source, "image bytes", target)
}

fn rgba_from_source(
    source: &CGImageSource,
    label: &str,
    target: Option<embedder::DecodeTarget>,
) -> Result<Rgba, PixelDecodeError> {
    let image = {
        // SAFETY: the first image's metadata uses CFString keys and numeric dimensions.
        let properties =
            unsafe { source.properties_at_index(0, None) }.context("missing image dimensions")?;
        // SAFETY: CGImageSource returns the documented CFString-keyed property dictionary.
        let properties = unsafe { properties.cast_unchecked::<CFString, CFType>() };
        let dimension = |key| {
            properties
                .get(key)
                .and_then(|value| value.downcast_ref::<CFNumber>()?.as_i64())
                .and_then(|value| u32::try_from(value).ok())
                .context("invalid image dimension")
        };
        // SAFETY: all keys below are ImageIO process-lifetime constants.
        let mut original = unsafe {
            [
                dimension(kCGImagePropertyPixelWidth)?,
                dimension(kCGImagePropertyPixelHeight)?,
            ]
        };
        // SAFETY: ImageIO initializes the orientation key for the process lifetime.
        if dimension(unsafe { kCGImagePropertyOrientation })
            .is_ok_and(|orientation| orientation >= 5)
        {
            original.swap(0, 1);
        }
        if original.contains(&0) {
            return Err(PixelDecodeError::Failed(format!(
                "invalid dimensions for {label}"
            )));
        }
        let [width, height] = target.map_or(original, |target| target.fit(original));
        if !embedder::pixel_count_ok([width, height]) {
            return Err(PixelDecodeError::TooLarge { width, height });
        }
        let max_side = CFNumber::new_i64(i64::from(width.max(height)));
        let flag = CFBoolean::new(true);
        // SAFETY: ImageIO initializes both thumbnail option keys for the process lifetime.
        let keys = unsafe {
            [
                kCGImageSourceCreateThumbnailFromImageAlways,
                kCGImageSourceCreateThumbnailWithTransform,
                kCGImageSourceThumbnailMaxPixelSize,
            ]
        };
        let options =
            CFDictionary::<CFString, CFType>::from_slices(&keys, &[flag, flag, &max_side]);
        // SAFETY: the Boolean and Number options have the documented types.
        let image = unsafe { source.thumbnail_at_index(0, Some(options.as_opaque())) }
            .with_context(|| format!("failed to read {label}"))?;
        (image, original)
    };
    let (image, [original_width, original_height]) = image;
    let width = CGImage::width(Some(&image));
    let height = CGImage::height(Some(&image));
    if width == 0 || height == 0 {
        return Err(PixelDecodeError::Failed(format!("failed to read {label}")));
    }
    let decoded_width = u32::try_from(width).context("image width does not fit u32")?;
    let decoded_height = u32::try_from(height).context("image height does not fit u32")?;
    if !embedder::pixel_count_ok([decoded_width, decoded_height]) {
        return Err(PixelDecodeError::TooLarge {
            width: decoded_width,
            height: decoded_height,
        });
    }
    let row = width.checked_mul(4).context("logo is too wide")?;
    let len = row.checked_mul(height).context("logo is too large")?;
    let mut pixels = vec![0u8; len];
    let space = srgb()?;
    let info = CGImageAlphaInfo::PremultipliedLast.0 | CGImageByteOrderInfo::Order32Big.0;
    // SAFETY: `pixels` is `len` bytes and outlives `context`. The bitmap is 8 bits per channel.
    let context = unsafe {
        CGBitmapContextCreate(
            pixels.as_mut_ptr().cast(),
            width,
            height,
            8,
            row,
            Some(&space),
            info,
        )
    }
    .with_context(|| format!("failed to read {label}"))?;
    let rect = CGRect::new(
        CGPoint::new(0.0, 0.0),
        CGSize::new(width as f64, height as f64),
    );
    CGContext::draw_image(Some(&context), rect, Some(&image));
    drop(context);
    embedder::unpremultiply_rgba(&mut pixels);
    Ok(Rgba {
        width: decoded_width,
        height: decoded_height,
        original_width,
        original_height,
        pixels,
    })
}

pub fn write_rgba_png(path: &Path, width: usize, height: usize, rgba: &[u8]) -> anyhow::Result<()> {
    let row = width.checked_mul(4).context("frame is too wide")?;
    let len = row.checked_mul(height).context("frame is too large")?;
    if rgba.len() != len || width == 0 || height == 0 {
        anyhow::bail!("failed to write {}", path.display());
    }
    let data = CFData::from_bytes(rgba);
    let provider = CGDataProvider::with_cf_data(Some(&data))
        .with_context(|| format!("failed to write {}", path.display()))?;
    let space = srgb()?;
    let info = CGBitmapInfo(CGImageAlphaInfo::Last.0 | CGImageByteOrderInfo::Order32Big.0);
    // SAFETY: `provider` retains `data` for the image. `decode` is null, so every channel is used.
    let image = unsafe {
        CGImage::new(
            width,
            height,
            8,
            32,
            row,
            Some(&space),
            info,
            Some(&provider),
            ptr::null(),
            false,
            CGColorRenderingIntent::RenderingIntentDefault,
        )
    }
    .with_context(|| format!("failed to write {}", path.display()))?;
    let url = file_url(path)?;
    let uti = CFString::from_str("public.png");
    // SAFETY: the UTI is `public.png` and the count is one image. Options are null.
    let destination = unsafe { CGImageDestination::with_url(&url, &uti, 1, None) }
        .with_context(|| format!("failed to write {}", path.display()))?;
    // SAFETY: `image` is a PNG-compatible bitmap and the destination is still open.
    unsafe { destination.add_image(&image, None) };
    // SAFETY: this is the single finalize call for `destination`.
    let wrote = unsafe { destination.finalize() };
    if wrote {
        Ok(())
    } else {
        anyhow::bail!("failed to write {}", path.display())
    }
}

fn srgb() -> anyhow::Result<objc2_core_foundation::CFRetained<CGColorSpace>> {
    // SAFETY: the framework provides this static color space name.
    let name = unsafe { objc2_core_graphics::kCGColorSpaceSRGB };
    CGColorSpace::with_name(Some(name)).context("sRGB is unavailable")
}

fn file_url(path: &Path) -> anyhow::Result<objc2_core_foundation::CFRetained<CFURL>> {
    let text = path
        .to_str()
        .with_context(|| format!("path is not utf-8: {}", path.display()))?;
    let string = CFString::from_str(text);
    CFURL::with_file_system_path(
        None,
        Some(&string),
        CFURLPathStyle::CFURLPOSIXPathStyle,
        false,
    )
    .with_context(|| format!("failed to open {}", path.display()))
}

#[cfg(test)]
mod tests {
    use super::load_rgba_png;
    use std::path::Path;

    #[test]
    fn logo_png_is_tightly_packed_rgba() {
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("assets/logo.png");
        let image = match load_rgba_png(&path, None) {
            Ok(image) => image,
            Err(error) => panic!("{error:?}"),
        };
        assert_eq!(image.width, 56);
        assert_eq!(image.height, 56);
        assert_eq!(image.pixels.len(), 56 * 56 * 4);
        assert!(image.pixels.iter().any(|byte| *byte != 0));
    }
}
