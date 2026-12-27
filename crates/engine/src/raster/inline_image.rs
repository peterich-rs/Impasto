//! CPU-side inline image decoding (`blurhash:`, `thumbhash:`, and fallback `data:image/*;base64,...`)
//! into Skia [`GpuImage`]s.

use std::io::Cursor;

use crate::scene::image::{BLURHASH_PREFIX, THUMBHASH_PREFIX};

use crate::raster::GpuImage;

/// Prefix for base64-encoded raster data URIs decoded as a fallback when no host resolver supplies pixels.
pub(crate) const DATA_IMAGE_PREFIX: &str = "data:image/";
/// Maximum encoded base64 payload accepted for inline `data:image/*;base64,...` sources (16 MiB).
const MAX_DATA_IMAGE_BASE64_BYTES: usize = 16 * 1024 * 1024;
/// Maximum pixel dimension accepted for decoded inline raster images.
const MAX_DATA_IMAGE_DIM: u32 = 4096;

const ALPHABET: &[u8] =
    b"0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz#$%*+,-.:;=?@[]^_{|}~";
const MAX_FACTORS: usize = 9 * 9;
const MAX_SIDE: u32 = 32;

struct ImageFactors {
    size: [u32; 2],
    grid: [usize; 2],
    is_thumbhash: bool,
    channels: [[f32; 4]; MAX_FACTORS],
}

fn base83(digits: &[u8]) -> Option<u32> {
    digits.iter().try_fold(0, |value, digit| {
        let index = ALPHABET.iter().position(|symbol| symbol == digit)?;
        Some(value * 83 + u32::try_from(index).ok()?)
    })
}

fn srgb_to_linear(channel: u8) -> f32 {
    crate::raster::color::srgb_to_linear(channel)
}

fn linear_to_srgb_byte(value: f32) -> u8 {
    let clamped = value.clamp(0.0, 1.0);
    let encoded = if clamped <= 0.003_130_8 {
        clamped * 12.92
    } else {
        1.055 * clamped.powf(1.0 / 2.4) - 0.055
    };
    #[expect(
        clippy::cast_possible_truncation,
        reason = "clamped and scaled linear-to-sRGB channel fits cleanly in u8"
    )]
    {
        (encoded * 255.0 + 0.5).clamp(0.0, 255.0) as u8
    }
}

fn norm_to_byte(value: f32) -> u8 {
    #[expect(
        clippy::cast_possible_truncation,
        reason = "clamped normalized channel fits cleanly in u8"
    )]
    {
        (value.clamp(0.0, 1.0) * 255.0 + 0.5).clamp(0.0, 255.0) as u8
    }
}

fn decode_blurhash(hash: &str) -> Option<ImageFactors> {
    let hash = hash.as_bytes();
    let size = base83(hash.get(..1)?)?;
    let width = usize::try_from(1 + size % 9).ok()?;
    let height = usize::try_from(1 + size / 9).ok()?;
    let count = width * height;
    if count > MAX_FACTORS || hash.len() != 4 + 2 * count {
        return None;
    }
    let peak = (base83(&hash[1..2])? + 1) as f32 / 166.0;
    let dc = base83(&hash[2..6])?;
    if dc > 0x00ff_ffff {
        return None;
    }
    let bytes = dc.to_le_bytes();
    let [r, g, b] = [2, 1, 0].map(|idx| srgb_to_linear(bytes[idx]));
    let mut channels = [[0.0; 4]; MAX_FACTORS];
    channels[0] = [r, g, b, 1.0];
    let (pairs, _) = hash[6..].as_chunks::<2>();
    for (slot, pair) in channels[1..].iter_mut().zip(pairs) {
        let ac = base83(pair)?;
        if ac >= 19 * 19 * 19 {
            return None;
        }
        let [r, g, b] = [ac / (19 * 19), (ac / 19) % 19, ac % 19].map(|channel| {
            let normalized = (channel as f32 - 9.0) / 9.0;
            normalized * normalized.abs() * peak
        });
        *slot = [r, g, b, 0.0];
    }
    Some(ImageFactors {
        size: [MAX_SIDE; 2],
        grid: [width, height],
        is_thumbhash: false,
        channels,
    })
}

fn decode_thumbhash(hash: &str) -> Option<ImageFactors> {
    use base64::Engine as _;
    use base64::engine::general_purpose::{STANDARD, STANDARD_NO_PAD, URL_SAFE, URL_SAFE_NO_PAD};

    if hash.len() > 40 {
        return None;
    }
    let bytes = [&STANDARD, &STANDARD_NO_PAD, &URL_SAFE, &URL_SAFE_NO_PAD]
        .into_iter()
        .find_map(|encoding| encoding.decode(hash).ok())?;
    let [low, middle, high, scale_low, scale_high, rest @ ..] = bytes.as_slice() else {
        return None;
    };
    let color = u32::from_le_bytes([*low, *middle, *high, 0]);
    let chroma = u16::from_le_bytes([*scale_low, *scale_high]);
    let has_alpha = color & (1 << 23) != 0;
    let landscape = chroma & (1 << 15) != 0;
    let long = if has_alpha { 5 } else { 7 };
    let short = chroma & 7;
    if short == 0 || short > long {
        return None;
    }
    let (alpha, ac) = if has_alpha {
        let (&alpha, ac) = rest.split_first()?;
        (alpha, ac)
    } else {
        (15, rest)
    };
    let (width, height) = if landscape {
        (long, short)
    } else {
        (short, long)
    };
    let long = u32::from(long);
    let [width_px, height_px] =
        [width, height].map(|side| (MAX_SIDE * u32::from(side) + long / 2) / long);
    let (lx, ly) = (usize::from(width.max(3)), usize::from(height.max(3)));
    let alpha_grid = if has_alpha { 5 } else { 0 };
    let grid = [lx.max(alpha_grid), ly.max(alpha_grid)];
    let mut channels = [[0.0; 4]; MAX_FACTORS];
    channels[0] = [
        (color & 63) as f32 / 63.0,
        ((color >> 6) & 63) as f32 / 31.5 - 1.0,
        ((color >> 12) & 63) as f32 / 31.5 - 1.0,
        f32::from(alpha & 15) / 15.0,
    ];
    let defs = [
        (lx, ly, ((color >> 18) & 31) as f32 / 31.0),
        (3, 3, f32::from((chroma >> 3) & 63) * 1.25 / 63.0),
        (3, 3, f32::from((chroma >> 9) & 63) * 1.25 / 63.0),
        (alpha_grid, alpha_grid, f32::from(alpha >> 4) / 15.0),
    ];
    let mut nibbles = ac.iter().flat_map(|byte| [byte & 15, byte >> 4]);
    let mut read = 0usize;
    for (channel, (nx, ny, scale)) in defs.into_iter().enumerate() {
        for y in 0..ny {
            for x in usize::from(y == 0)..nx {
                if x * ny >= nx * (ny - y) {
                    break;
                }
                let value = (f32::from(nibbles.next()?) / 7.5 - 1.0) * 2.0 * scale;
                channels[y * grid[0] + x][channel] = value;
                read += 1;
            }
        }
    }
    if read.div_ceil(2) != ac.len() {
        return None;
    }
    Some(ImageFactors {
        size: [width_px, height_px],
        grid,
        is_thumbhash: true,
        channels,
    })
}

fn decode_webp_rgba(device: u64, encoded: &[u8]) -> Option<GpuImage> {
    let mut decoder = image_webp::WebPDecoder::new(Cursor::new(encoded)).ok()?;
    let (width, height) = decoder.dimensions();
    if width == 0 || height == 0 || width > MAX_DATA_IMAGE_DIM || height > MAX_DATA_IMAGE_DIM {
        return None;
    }
    let has_alpha = decoder.has_alpha();
    let channels: usize = if has_alpha { 4 } else { 3 };
    let pixel_count = usize::try_from(width)
        .ok()?
        .checked_mul(usize::try_from(height).ok()?)?;
    let mut buf = vec![0u8; pixel_count.checked_mul(channels)?];
    decoder.read_image(&mut buf).ok()?;
    let rgba = if has_alpha {
        buf
    } else {
        let mut out = Vec::with_capacity(pixel_count.checked_mul(4)?);
        for &[r, g, b] in buf.as_chunks::<3>().0 {
            out.extend_from_slice(&[r, g, b, 255]);
        }
        out
    };
    let mut gpu_img = GpuImage::from_rgba(device, width, height, &rgba)?;
    gpu_img.upload.render_passes = 1;
    Some(gpu_img)
}

/// Decodes a `data:image/<mime>;base64,<payload>` source into a [`GpuImage`].
/// Used as a synchronous fallback when a host image resolver (e.g. headless GPU tests)
/// does not supply pre-decoded pixels.
pub(crate) fn decode_data_uri(device: u64, source: &str) -> Option<GpuImage> {
    use base64::Engine as _;
    use base64::engine::general_purpose::{STANDARD, STANDARD_NO_PAD};

    let rest = source.strip_prefix(DATA_IMAGE_PREFIX)?;
    let (mime, payload) = rest.split_once(";base64,")?;
    if mime.is_empty() || payload.is_empty() || payload.len() > MAX_DATA_IMAGE_BASE64_BYTES {
        return None;
    }
    let clean: std::borrow::Cow<'_, str> = if payload.bytes().any(|b| b.is_ascii_whitespace()) {
        std::borrow::Cow::Owned(
            payload
                .bytes()
                .filter(|b| !b.is_ascii_whitespace())
                .map(char::from)
                .collect(),
        )
    } else {
        std::borrow::Cow::Borrowed(payload)
    };
    let encoded = STANDARD
        .decode(clean.as_bytes())
        .or_else(|_| STANDARD_NO_PAD.decode(clean.as_bytes()))
        .ok()?;
    if mime.eq_ignore_ascii_case("webp") {
        return decode_webp_rgba(device, &encoded);
    }
    let data = skia_safe::Data::new_copy(&encoded);
    let image = skia_safe::Image::from_encoded(data)?;
    let width = u32::try_from(image.width()).ok()?;
    let height = u32::try_from(image.height()).ok()?;
    if width == 0 || height == 0 || width > MAX_DATA_IMAGE_DIM || height > MAX_DATA_IMAGE_DIM {
        return None;
    }
    let bytes = u64::from(width)
        .checked_mul(u64::from(height))?
        .checked_mul(4)?;
    let mut gpu_img = GpuImage::from_skia_image(device, image, bytes);
    gpu_img.upload.render_passes = 1;
    Some(gpu_img)
}

/// Decodes a `blurhash:` or `thumbhash:` source string into a CPU-synthesized [`GpuImage`].
pub(crate) fn decode(device: u64, source: &str) -> Option<GpuImage> {
    let factors = if let Some(hash) = source.strip_prefix(BLURHASH_PREFIX) {
        decode_blurhash(hash)?
    } else {
        decode_thumbhash(source.strip_prefix(THUMBHASH_PREFIX)?)?
    };

    let [width, height] = factors.size;
    let [gx, gy] = factors.grid;
    let mut rgba = vec![
        0u8;
        usize::try_from(width)
            .ok()?
            .checked_mul(usize::try_from(height).ok()?)?
            * 4
    ];

    for py in 0..height {
        let v = (py as f32 + 0.5) / height as f32;
        let mut row_cos = [0.0_f32; 9];
        for (y_idx, slot) in row_cos[..gy].iter_mut().enumerate() {
            *slot = (std::f32::consts::PI * v * y_idx as f32).cos();
        }
        for px in 0..width {
            let u = (px as f32 + 0.5) / width as f32;
            let mut col_cos = [0.0_f32; 9];
            for (x_idx, slot) in col_cos[..gx].iter_mut().enumerate() {
                *slot = (std::f32::consts::PI * u * x_idx as f32).cos();
            }
            let mut accum = [0.0_f32; 4];
            for (y_idx, &wy) in row_cos[..gy].iter().enumerate() {
                for (x_idx, &wx) in col_cos[..gx].iter().enumerate() {
                    let w = wx * wy;
                    let c = factors.channels[y_idx * gx + x_idx];
                    accum[0] += c[0] * w;
                    accum[1] += c[1] * w;
                    accum[2] += c[2] * w;
                    accum[3] += c[3] * w;
                }
            }
            let pixel = if !factors.is_thumbhash {
                [
                    linear_to_srgb_byte(accum[0]),
                    linear_to_srgb_byte(accum[1]),
                    linear_to_srgb_byte(accum[2]),
                    255,
                ]
            } else {
                let l = accum[0];
                let p = accum[1] / 3.0;
                let q = accum[2] * 0.5;
                [
                    norm_to_byte(l + p + q),
                    norm_to_byte(l + p - q),
                    norm_to_byte(l - 2.0 * p),
                    norm_to_byte(accum[3]),
                ]
            };
            let idx = (py as usize * width as usize + px as usize) * 4;
            rgba[idx..idx + 4].copy_from_slice(&pixel);
        }
    }

    let mut image = GpuImage::from_rgba(device, width, height, &rgba)?;
    image.upload.render_passes = 1;
    Some(image)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_inline_png_and_webp_data_uris() {
        // 1x1 red PNG
        let png_uri = "data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8z8BQDwAEhQGAhKmMIQAAAABJRU5ErkJggg==";
        let png = decode_data_uri(1, png_uri).expect("decode inline png");
        assert_eq!(png.width(), 1.0);
        assert_eq!(png.height(), 1.0);

        // 1x1 lossless WebP (VP8L)
        let webp_uri =
            "data:image/webp;base64,UklGRh4AAABXRUJQVlA4TBEAAAAvAAAAAAfQ//73v/+BiOh/AAA=";
        let webp = decode_data_uri(1, webp_uri).expect("decode inline webp");
        assert_eq!(webp.width(), 1.0);
        assert_eq!(webp.height(), 1.0);

        assert!(decode_data_uri(1, "data:image/png;base64,!!!invalid!!!").is_none());
        assert!(decode_data_uri(1, "data:image/;base64,AAAA").is_none());
    }
}
