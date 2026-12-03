//! Animated GIF and Animated WebP streaming decoders.

use std::io::Cursor;
use std::sync::Arc;
use std::time::Duration;

use engine::session::ImageErrorCode;
use gif::{ColorOutput, DecodeOptions, DisposalMethod, Repeat};
use image_webp::{LoopCount as WebpLoopCount, WebPDecoder};

use super::{DecodeTarget, ImageError, pixel_count_ok};

pub(crate) const MIN_FRAME_DELAY_MS: u32 = 20;
const DEFAULT_ZERO_DELAY_MS: u32 = 100;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum LoopCount {
    Infinite,
    Finite(u32),
}

pub(crate) struct DecodedFrame {
    pub original_size: [u32; 2],
    pub size: [u32; 2],
    pub pixels: Arc<[u8]>,
    pub delay: Duration,
}

pub(crate) trait AnimatedStream: Send {
    fn next_frame(&mut self) -> Result<Option<DecodedFrame>, ImageError>;
    #[cfg(test)]
    fn loop_count(&self) -> LoopCount;
}

pub(crate) struct AnimatedDecoder;

impl AnimatedDecoder {
    pub(crate) fn is_animated(bytes: &[u8]) -> bool {
        if is_gif_bytes(bytes) {
            let mut options = DecodeOptions::new();
            options.set_color_output(ColorOutput::Indexed);
            let Ok(mut decoder) = options.read_info(Cursor::new(bytes)) else {
                return false;
            };
            let mut frames = 0usize;
            while let Ok(Some(_)) = decoder.next_frame_info() {
                frames += 1;
                if frames > 1 {
                    return true;
                }
            }
            return false;
        }
        if is_webp_bytes(bytes) {
            return WebPDecoder::new(Cursor::new(bytes)).is_ok_and(|decoder| decoder.is_animated());
        }
        false
    }

    pub(crate) fn open(
        bytes: Arc<[u8]>,
        target: Option<DecodeTarget>,
    ) -> Result<Box<dyn AnimatedStream + Send>, ImageError> {
        if is_gif_bytes(&bytes) {
            Ok(Box::new(GifStream::open(bytes, target)?))
        } else if is_webp_bytes(&bytes) {
            Ok(Box::new(WebpStream::open(bytes, target)?))
        } else {
            Err(ImageError::coded(
                ImageErrorCode::Unsupported,
                "unsupported animated image format",
            ))
        }
    }
}

fn is_gif_bytes(bytes: &[u8]) -> bool {
    bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a")
}

fn is_webp_bytes(bytes: &[u8]) -> bool {
    bytes.starts_with(b"RIFF") && bytes.get(8..12) == Some(b"WEBP")
}

fn clamp_delay(raw_ms: u32) -> Duration {
    let ms = if raw_ms == 0 {
        DEFAULT_ZERO_DELAY_MS
    } else {
        raw_ms.max(MIN_FRAME_DELAY_MS)
    };
    Duration::from_millis(u64::from(ms))
}

#[derive(Clone)]
enum GifDispose {
    Keep,
    Background {
        left: u32,
        top: u32,
        width: u32,
        height: u32,
    },
    Previous(Vec<u8>),
}

struct GifStream {
    bytes: Arc<[u8]>,
    decoder: gif::Decoder<Cursor<Arc<[u8]>>>,
    width: u32,
    height: u32,
    canvas: Vec<u8>,
    pending_dispose: Option<GifDispose>,
    loop_count: LoopCount,
    frame_index: usize,
    loops_done: u32,
    target: Option<DecodeTarget>,
}

impl GifStream {
    fn open_decoder(bytes: &Arc<[u8]>) -> Result<gif::Decoder<Cursor<Arc<[u8]>>>, ImageError> {
        let mut options = DecodeOptions::new();
        options.set_color_output(ColorOutput::RGBA);
        options
            .read_info(Cursor::new(Arc::clone(bytes)))
            .map_err(|err| ImageError::coded(ImageErrorCode::Decode, err.to_string()))
    }

    fn open(bytes: Arc<[u8]>, target: Option<DecodeTarget>) -> Result<Self, ImageError> {
        let decoder = Self::open_decoder(&bytes)?;
        let width = u32::from(decoder.width());
        let height = u32::from(decoder.height());
        if width == 0 || height == 0 {
            return Err(ImageError::coded(
                ImageErrorCode::Decode,
                "invalid GIF dimensions",
            ));
        }
        if !pixel_count_ok([width, height]) {
            return Err(ImageError::coded(
                ImageErrorCode::TooLarge,
                "GIF dimensions exceed pixel limit",
            ));
        }
        let loop_count = match decoder.repeat() {
            Repeat::Infinite => LoopCount::Infinite,
            Repeat::Finite(repeats) => LoopCount::Finite(u32::from(repeats).saturating_add(1)),
        };
        let canvas_len = (width as usize)
            .checked_mul(height as usize)
            .and_then(|pixels| pixels.checked_mul(4))
            .ok_or_else(|| ImageError::coded(ImageErrorCode::TooLarge, "GIF buffer overflow"))?;
        Ok(Self {
            bytes,
            decoder,
            width,
            height,
            canvas: vec![0; canvas_len],
            pending_dispose: None,
            loop_count,
            frame_index: 0,
            loops_done: 0,
            target,
        })
    }

    fn apply_dispose(&mut self) {
        let Some(dispose) = self.pending_dispose.take() else {
            return;
        };
        match dispose {
            GifDispose::Keep => {}
            GifDispose::Background {
                left,
                top,
                width,
                height,
            } => {
                let right = left.saturating_add(width).min(self.width);
                let bottom = top.saturating_add(height).min(self.height);
                for y in top..bottom {
                    let row_start = (y * self.width + left) as usize * 4;
                    let row_end = (y * self.width + right) as usize * 4;
                    if row_start < row_end && row_end <= self.canvas.len() {
                        self.canvas[row_start..row_end].fill(0);
                    }
                }
            }
            GifDispose::Previous(previous) => {
                if previous.len() == self.canvas.len() {
                    self.canvas.copy_from_slice(&previous);
                }
            }
        }
    }
}

impl AnimatedStream for GifStream {
    #[cfg(test)]
    fn loop_count(&self) -> LoopCount {
        self.loop_count
    }

    fn next_frame(&mut self) -> Result<Option<DecodedFrame>, ImageError> {
        loop {
            self.apply_dispose();
            match self.decoder.read_next_frame() {
                Ok(Some(frame)) => {
                    let next_dispose = match frame.dispose {
                        DisposalMethod::Any | DisposalMethod::Keep => GifDispose::Keep,
                        DisposalMethod::Background => GifDispose::Background {
                            left: u32::from(frame.left),
                            top: u32::from(frame.top),
                            width: u32::from(frame.width),
                            height: u32::from(frame.height),
                        },
                        DisposalMethod::Previous => GifDispose::Previous(self.canvas.clone()),
                    };
                    let fw = u32::from(frame.width);
                    let fh = u32::from(frame.height);
                    let fl = u32::from(frame.left);
                    let ft = u32::from(frame.top);
                    let src = &frame.buffer;
                    let max_y = fh.min(self.height.saturating_sub(ft));
                    let max_x = fw.min(self.width.saturating_sub(fl));
                    for y in 0..max_y {
                        let dst_y = ft + y;
                        for x in 0..max_x {
                            let si = ((y * fw + x) as usize) * 4;
                            let di = ((dst_y * self.width + fl + x) as usize) * 4;
                            if si + 4 > src.len() || di + 4 > self.canvas.len() {
                                continue;
                            }
                            let sa = src[si + 3];
                            if sa == 255 {
                                self.canvas[di..di + 4].copy_from_slice(&src[si..si + 4]);
                            } else if sa > 0 {
                                composite_over(&mut self.canvas[di..di + 4], &src[si..si + 4]);
                            }
                        }
                    }
                    self.pending_dispose = Some(next_dispose);
                    let delay = clamp_delay(u32::from(frame.delay).saturating_mul(10));
                    self.frame_index += 1;
                    let original_size = [self.width, self.height];
                    let (size, pixels) =
                        orient_and_scale_rgba(original_size, &self.canvas, self.target, 1);
                    return Ok(Some(DecodedFrame {
                        original_size,
                        size,
                        pixels,
                        delay,
                    }));
                }
                Ok(None) => {
                    if self.frame_index == 0 {
                        return Err(ImageError::coded(
                            ImageErrorCode::Decode,
                            "GIF stream contains no frames",
                        ));
                    }
                    self.loops_done += 1;
                    if let LoopCount::Finite(limit) = self.loop_count
                        && self.loops_done >= limit
                    {
                        return Ok(None);
                    }
                    self.decoder = Self::open_decoder(&self.bytes)?;
                    self.canvas.fill(0);
                    self.pending_dispose = None;
                    self.frame_index = 0;
                }
                Err(err) => {
                    if self.frame_index == 0 && self.loops_done == 0 {
                        return Err(ImageError::coded(ImageErrorCode::Decode, err.to_string()));
                    }
                    tracing::warn!(
                        target: "impasto::render::image",
                        frame = self.frame_index,
                        %err,
                        "stopping animated GIF on corrupt mid-frame"
                    );
                    return Ok(None);
                }
            }
        }
    }
}

struct WebpStream {
    bytes: Arc<[u8]>,
    decoder: WebPDecoder<Cursor<Arc<[u8]>>>,
    size: [u32; 2],
    orientation: u16,
    has_alpha: bool,
    num_frames: u32,
    loop_count: LoopCount,
    frame_index: u32,
    loops_done: u32,
    scratch: Vec<u8>,
    target: Option<DecodeTarget>,
}

impl WebpStream {
    fn open_decoder(bytes: &Arc<[u8]>) -> Result<WebPDecoder<Cursor<Arc<[u8]>>>, ImageError> {
        WebPDecoder::new(Cursor::new(Arc::clone(bytes)))
            .map_err(|err| ImageError::coded(ImageErrorCode::Decode, err.to_string()))
    }

    fn open(bytes: Arc<[u8]>, target: Option<DecodeTarget>) -> Result<Self, ImageError> {
        let mut decoder = Self::open_decoder(&bytes)?;
        let (width, height) = decoder.dimensions();
        let size = [width, height];
        if width == 0 || height == 0 {
            return Err(ImageError::coded(
                ImageErrorCode::Decode,
                "invalid WebP dimensions",
            ));
        }
        if !pixel_count_ok(size) {
            return Err(ImageError::coded(
                ImageErrorCode::TooLarge,
                "WebP dimensions exceed pixel limit",
            ));
        }
        let buf_size = decoder.output_buffer_size().ok_or_else(|| {
            ImageError::coded(ImageErrorCode::TooLarge, "WebP buffer size overflow")
        })?;
        let loop_count = match decoder.loop_count() {
            WebpLoopCount::Forever => LoopCount::Infinite,
            WebpLoopCount::Times(count) => LoopCount::Finite(u32::from(count.get())),
        };
        let has_alpha = decoder.has_alpha();
        let num_frames = decoder.num_frames().max(1);
        let orientation = decoder
            .exif_metadata()
            .ok()
            .flatten()
            .as_deref()
            .and_then(exif_orientation)
            .unwrap_or(1);
        Ok(Self {
            bytes,
            decoder,
            size,
            orientation,
            has_alpha,
            num_frames,
            loop_count,
            frame_index: 0,
            loops_done: 0,
            scratch: vec![0; buf_size],
            target,
        })
    }
}

impl AnimatedStream for WebpStream {
    #[cfg(test)]
    fn loop_count(&self) -> LoopCount {
        self.loop_count
    }

    fn next_frame(&mut self) -> Result<Option<DecodedFrame>, ImageError> {
        if self.frame_index >= self.num_frames {
            self.loops_done += 1;
            if let LoopCount::Finite(limit) = self.loop_count
                && self.loops_done >= limit
            {
                return Ok(None);
            }
            self.decoder = Self::open_decoder(&self.bytes)?;
            self.frame_index = 0;
        }
        match self.decoder.read_frame(&mut self.scratch) {
            Ok(raw_ms) => {
                self.frame_index += 1;
                let delay = clamp_delay(raw_ms);
                let rgba: Vec<u8>;
                let raw_slice: &[u8] = if self.has_alpha {
                    &self.scratch
                } else {
                    rgba = rgb_to_rgba(&self.scratch);
                    &rgba
                };
                let (size, pixels) =
                    orient_and_scale_rgba(self.size, raw_slice, self.target, self.orientation);
                Ok(Some(DecodedFrame {
                    original_size: oriented_size(self.size, self.orientation),
                    size,
                    pixels,
                    delay,
                }))
            }
            Err(err) => {
                if self.frame_index == 0 && self.loops_done == 0 {
                    return Err(ImageError::coded(ImageErrorCode::Decode, err.to_string()));
                }
                tracing::warn!(
                    target: "impasto::render::image",
                    frame = self.frame_index,
                    %err,
                    "stopping animated WebP on corrupt mid-frame"
                );
                Ok(None)
            }
        }
    }
}

fn composite_over(dst: &mut [u8], src: &[u8]) {
    let sa = u16::from(src[3]);
    let inv = 255 - sa;
    let out_a = sa + (u16::from(dst[3]) * inv + 127) / 255;
    if out_a == 0 {
        dst.copy_from_slice(&[0, 0, 0, 0]);
        return;
    }
    for ch in 0..3 {
        let sc = u16::from(src[ch]) * sa;
        let dc = u16::from(dst[ch]) * u16::from(dst[3]);
        let premul = sc + (dc * inv + 127) / 255;
        dst[ch] = ((premul + out_a / 2) / out_a).min(255) as u8;
    }
    dst[3] = out_a.min(255) as u8;
}

fn rgb_to_rgba(rgb: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity((rgb.len() / 3) * 4);
    for px in rgb.as_chunks::<3>().0 {
        out.extend_from_slice(&[px[0], px[1], px[2], 255]);
    }
    out
}

fn exif_orientation(chunk: &[u8]) -> Option<u16> {
    let tiff = chunk.strip_prefix(b"Exif\0\0").unwrap_or(chunk);
    let little_endian = match tiff.get(..4)? {
        b"II*\0" => true,
        b"MM\0*" => false,
        _ => return None,
    };
    let read_u16 = if little_endian {
        u16::from_le_bytes
    } else {
        u16::from_be_bytes
    };
    let read_u32 = if little_endian {
        u32::from_le_bytes
    } else {
        u32::from_be_bytes
    };
    let offset = read_u32(tiff.get(4..8)?.try_into().ok()?) as usize;
    let (count, entries) = tiff.get(offset..)?.split_first_chunk::<2>()?;
    for entry in entries
        .as_chunks::<12>()
        .0
        .iter()
        .take(usize::from(read_u16(*count)))
    {
        let tag = read_u16([entry[0], entry[1]]);
        let kind = read_u16([entry[2], entry[3]]);
        let count = read_u32([entry[4], entry[5], entry[6], entry[7]]);
        if tag == 0x0112 && kind == 3 && count == 1 {
            let orientation = read_u16([entry[8], entry[9]]);
            return (1..=8).contains(&orientation).then_some(orientation);
        }
    }
    None
}

fn oriented_size([width, height]: [u32; 2], orientation: u16) -> [u32; 2] {
    if orientation >= 5 {
        [height, width]
    } else {
        [width, height]
    }
}

fn orient_and_scale_rgba(
    size: [u32; 2],
    rgba: &[u8],
    target: Option<DecodeTarget>,
    orientation: u16,
) -> ([u32; 2], Arc<[u8]>) {
    let [raw_w, raw_h] = size;
    let [src_w, src_h] = oriented_size(size, orientation);
    let [dst_w, dst_h] = target.map_or([src_w, src_h], |target| target.fit([src_w, src_h]));
    if orientation == 1 && [dst_w, dst_h] == size {
        return (size, Arc::from(rgba));
    }
    let mut out = vec![0u8; (dst_w * dst_h * 4) as usize];
    for dy in 0..dst_h {
        let sy = u32::try_from((u64::from(dy) * u64::from(src_h)) / u64::from(dst_h))
            .unwrap_or(src_h.saturating_sub(1));
        for dx in 0..dst_w {
            let sx = u32::try_from((u64::from(dx) * u64::from(src_w)) / u64::from(dst_w))
                .unwrap_or(src_w.saturating_sub(1));
            let (x, y) = match orientation {
                2 => (raw_w - 1 - sx, sy),
                3 => (raw_w - 1 - sx, raw_h - 1 - sy),
                4 => (sx, raw_h - 1 - sy),
                5 => (sy, sx),
                6 => (sy, raw_h - 1 - sx),
                7 => (raw_w - 1 - sy, raw_h - 1 - sx),
                8 => (raw_w - 1 - sy, sx),
                _ => (sx, sy),
            };
            let si = ((y * raw_w + x) as usize) * 4;
            let di = ((dy * dst_w + dx) as usize) * 4;
            if si + 4 <= rgba.len() {
                out[di..di + 4].copy_from_slice(&rgba[si..si + 4]);
            }
        }
    }
    ([dst_w, dst_h], Arc::from(out))
}

#[cfg(test)]
mod tests {
    use super::*;
    use gif::{Encoder, Frame, Repeat};

    fn sample_animated_gif(
        width: u16,
        height: u16,
        repeat: Repeat,
        dispose: DisposalMethod,
        partial_second: bool,
    ) -> Vec<u8> {
        let mut out = Vec::new();
        // Palette entries: 0=red, 1=green, 2=blue, 3=black
        let palette = [255, 0, 0, 0, 255, 0, 0, 0, 255, 0, 0, 0];
        let mut encoder = Encoder::new(&mut out, width, height, &palette).unwrap();
        encoder.set_repeat(repeat).unwrap();

        let total = usize::from(width) * usize::from(height);
        let mut f1 = Frame::from_palette_pixels(width, height, vec![0; total], Vec::new(), None);
        f1.palette = None;
        f1.delay = 0; // should clamp to default 100ms (>= MIN_FRAME_DELAY_MS)
        f1.dispose = dispose;
        encoder.write_frame(&f1).unwrap();

        let (fw, fh, left, top, pixels) = if partial_second {
            // 2x2 rect at (1, 1) with index 1 (green) and transparent index 3
            (2u16, 2u16, 1u16, 1u16, vec![1, 3, 3, 1])
        } else {
            (width, height, 0u16, 0u16, vec![2; total])
        };
        let mut f2 = Frame::from_palette_pixels(fw, fh, pixels, Vec::new(), Some(3));
        f2.palette = None;
        f2.left = left;
        f2.top = top;
        f2.delay = 1; // 10ms -> clamped to MIN_FRAME_DELAY_MS (20ms)
        f2.dispose = DisposalMethod::Keep;
        encoder.write_frame(&f2).unwrap();

        drop(encoder);
        out
    }

    #[test]
    fn gif_partial_rect_transparent_overlay_disposal_and_min_delay() {
        let bytes = Arc::<[u8]>::from(sample_animated_gif(
            4,
            4,
            Repeat::Finite(0),
            DisposalMethod::Keep,
            true,
        ));
        assert!(AnimatedDecoder::is_animated(&bytes));
        let mut stream = AnimatedDecoder::open(bytes, None).unwrap();
        assert_eq!(stream.loop_count(), LoopCount::Finite(1));

        let frame1 = stream.next_frame().unwrap().unwrap();
        assert_eq!(frame1.size, [4, 4]);
        assert_eq!(
            frame1.delay,
            Duration::from_millis(DEFAULT_ZERO_DELAY_MS as u64)
        );
        // (0,0) and (1,1) are red
        assert_eq!(&frame1.pixels[0..4], &[255, 0, 0, 255]);

        let frame2 = stream.next_frame().unwrap().unwrap();
        assert_eq!(
            frame2.delay,
            Duration::from_millis(MIN_FRAME_DELAY_MS as u64)
        );
        // (0,0) kept red
        assert_eq!(&frame2.pixels[0..4], &[255, 0, 0, 255]);
        // (1,1) updated to green
        let idx_1_1 = (4 + 1) * 4;
        assert_eq!(&frame2.pixels[idx_1_1..idx_1_1 + 4], &[0, 255, 0, 255]);
        // (2,1) transparent in partial rect kept underlying red!
        let idx_2_1 = (4 + 2) * 4;
        assert_eq!(&frame2.pixels[idx_2_1..idx_2_1 + 4], &[255, 0, 0, 255]);

        // Finite(0) == 1 total play -> EOF returns None cleanly
        assert!(stream.next_frame().unwrap().is_none());
    }

    #[test]
    fn gif_infinite_loop_and_background_disposal_and_downsample() {
        let bytes = Arc::<[u8]>::from(sample_animated_gif(
            128,
            128,
            Repeat::Infinite,
            DisposalMethod::Background,
            true,
        ));
        let target = DecodeTarget::from_layout([10.0, 10.0], 1.0);
        let mut stream = AnimatedDecoder::open(bytes, target).unwrap();
        assert_eq!(stream.loop_count(), LoopCount::Infinite);

        let f1 = stream.next_frame().unwrap().unwrap();
        assert_eq!(f1.size, [64, 64]);
        let f2 = stream.next_frame().unwrap().unwrap();
        // Background disposal cleared frame 1's canvas to transparent before drawing f2
        assert_eq!(&f2.pixels[0..4], &[0, 0, 0, 0]);
        // Infinite loop wraps cleanly back to frame 1
        let f3 = stream.next_frame().unwrap().unwrap();
        assert_eq!(f3.size, [64, 64]);
        assert_eq!(&f3.pixels[0..4], &[255, 0, 0, 255]);
    }

    #[test]
    fn gif_corrupt_mid_frame_freezes_without_error() {
        let mut bytes = sample_animated_gif(4, 4, Repeat::Infinite, DisposalMethod::Keep, false);
        // Truncate inside second frame payload
        let cut = bytes.len().saturating_sub(6);
        bytes.truncate(cut);
        let mut stream = AnimatedDecoder::open(Arc::from(bytes), None).unwrap();
        assert!(stream.next_frame().unwrap().is_some());
        assert!(stream.next_frame().unwrap().is_none());
    }

    fn push_chunk(out: &mut Vec<u8>, tag: &[u8; 4], payload: &[u8]) {
        out.extend_from_slice(tag);
        out.extend_from_slice(&u32::try_from(payload.len()).unwrap().to_le_bytes());
        out.extend_from_slice(payload);
        if payload.len() % 2 == 1 {
            out.push(0);
        }
    }

    fn lossy_webp_vp8_payload(width: u16, height: u16, rgb: [u8; 3]) -> Vec<u8> {
        let mut buf = Vec::new();
        let pixels = [rgb[0], rgb[1], rgb[2], 255].repeat((width * height) as usize);
        let mut encoded = Vec::new();
        let enc = image_webp::WebPEncoder::new(&mut encoded);
        enc.encode(
            &pixels,
            u32::from(width),
            u32::from(height),
            image_webp::ColorType::Rgba8,
        )
        .unwrap();
        // Extract VP8 / VP8L chunk inside RIFF....WEBP
        let mut i = 12;
        while i + 8 <= encoded.len() {
            let tag = &encoded[i..i + 4];
            let len = u32::from_le_bytes(encoded[i + 4..i + 8].try_into().unwrap()) as usize;
            let end = (i + 8 + len).min(encoded.len());
            if tag == b"VP8 " || tag == b"VP8L" {
                buf.extend_from_slice(tag);
                buf.extend_from_slice(&u32::try_from(len).unwrap().to_le_bytes());
                buf.extend_from_slice(&encoded[i + 8..end]);
                if len % 2 == 1 {
                    buf.push(0);
                }
                break;
            }
            i += 8 + len + (len % 2);
        }
        buf
    }

    #[test]
    fn animated_webp_multi_frame_and_loop_wrap() {
        // Construct a minimal valid Animated WebP container with 2 VP8L frames
        let frame_chunk_a = lossy_webp_vp8_payload(2, 3, [200, 10, 10]);
        let frame_chunk_b = lossy_webp_vp8_payload(2, 3, [10, 200, 10]);

        let mut body = Vec::new();
        body.extend_from_slice(b"WEBP");
        // VP8X: animation, EXIF and alpha flags.
        let mut vp8x = [0u8; 10];
        vp8x[0] = 0x1a;
        let w_m1 = 1u32.to_le_bytes(); // 2 - 1
        let h_m1 = 2u32.to_le_bytes(); // 3 - 1
        vp8x[4..7].copy_from_slice(&w_m1[0..3]);
        vp8x[7..10].copy_from_slice(&h_m1[0..3]);
        push_chunk(&mut body, b"VP8X", &vp8x);

        // ANIM: bgra[4], loop_count[2] (0 = infinite)
        let anim = [0u8, 0, 0, 0, 0, 0];
        push_chunk(&mut body, b"ANIM", &anim);

        for (delay_ms, bitstream) in [(5u32, &frame_chunk_a), (45u32, &frame_chunk_b)] {
            let mut anmf = Vec::new();
            anmf.extend_from_slice(&[0, 0, 0]); // x = 0
            anmf.extend_from_slice(&[0, 0, 0]); // y = 0
            anmf.extend_from_slice(&w_m1[0..3]);
            anmf.extend_from_slice(&h_m1[0..3]);
            anmf.extend_from_slice(&delay_ms.to_le_bytes()[0..3]);
            anmf.push(0); // flags: blend+dispose none
            anmf.extend_from_slice(bitstream);
            push_chunk(&mut body, b"ANMF", &anmf);
        }
        push_chunk(
            &mut body,
            b"EXIF",
            b"II*\x00\x08\x00\x00\x00\x01\x00\x12\x01\x03\x00\x01\x00\x00\x00\x06\x00\x00\x00\x00\x00\x00\x00",
        );

        let mut riff = Vec::with_capacity(body.len() + 8);
        riff.extend_from_slice(b"RIFF");
        riff.extend_from_slice(&u32::try_from(body.len()).unwrap().to_le_bytes());
        riff.extend_from_slice(&body);

        let bytes: Arc<[u8]> = Arc::from(riff);
        assert!(AnimatedDecoder::is_animated(&bytes));
        let mut stream = AnimatedDecoder::open(bytes, None).unwrap();
        assert_eq!(stream.loop_count(), LoopCount::Infinite);

        let f1 = stream.next_frame().unwrap().unwrap();
        assert_eq!(f1.size, [3, 2]);
        assert_eq!(f1.original_size, [3, 2]);
        assert_eq!(f1.delay, Duration::from_millis(MIN_FRAME_DELAY_MS as u64));

        let f2 = stream.next_frame().unwrap().unwrap();
        assert_eq!(f2.size, [3, 2]);
        assert_eq!(f2.delay, Duration::from_millis(45));

        let f3 = stream.next_frame().unwrap().unwrap();
        assert_eq!(f3.size, [3, 2]);
    }
}
