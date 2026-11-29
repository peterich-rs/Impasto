use std::{collections::HashMap, sync::Arc};

use engine::scene::{CanvasPath, FillRule, PathVerb};

use super::super::ROBOTO;
use crate::{FontLibrary, ImagePixels, ParleyShaper};

pub(in crate::tests) const BLURHASH: &str = "blurhash:LEHV6nWB2yk8pyo0adR*.7kCMdnj";
pub(in crate::tests) const THUMBHASH: &str = "thumbhash:XWmGEooooIeSiIigkgjad3B3hoiHeHg=";

pub(in crate::tests) struct SeededRng(pub u64);

impl SeededRng {
    pub fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }
}

#[derive(Default)]
pub(in crate::tests) struct ImageLibrary(HashMap<String, (u32, u32, Vec<u8>)>);

impl ImageLibrary {
    pub fn generate(
        &mut self,
        name: impl Into<String>,
        width: u32,
        height: u32,
        pixel: impl Fn(u32, u32) -> [u8; 4],
    ) {
        let mut rgba = Vec::with_capacity(width as usize * height as usize * 4);
        for y in 0..height {
            for x in 0..width {
                rgba.extend(pixel(x, y));
            }
        }
        self.0.insert(name.into(), (width, height, rgba));
    }

    pub fn get(&self, source: &str) -> Option<ImagePixels<'_>> {
        let (width, height, rgba) = self.0.get(source)?;
        Some(ImagePixels {
            width: *width,
            height: *height,
            rgba,
        })
    }

    pub fn standard() -> Self {
        let mut images = Self::default();
        images.generate("checker", 192, 128, |x, y| {
            if (x + y) % 2 == 0 {
                [32, 58, 94, 255]
            } else {
                [226, 195, 92, 255]
            }
        });
        images.generate("wheel", 56, 40, |x, y| {
            let dx = x.abs_diff(28);
            let dy = y.abs_diff(20);
            let alpha = 255u32.saturating_sub(7 * dx + 9 * dy);
            [byte(x * 4), byte(y * 6), 195, byte(alpha)]
        });
        images.generate("frame", 24, 24, |x, y| {
            match (x.min(23 - x), y.min(23 - y)) {
                (0 | 7, _) | (_, 0 | 7) => [12, 20, 45, 255],
                (1..=6, 1..=6) => [233, 116, 57, 255],
                (1..=6, _) | (_, 1..=6) => [82, 170, 200, 255],
                _ => [223, 231, 216, 255],
            }
        });
        for index in 0..32u8 {
            let seed = SeededRng(u64::from(index)).next().to_le_bytes();
            images.generate(format!("avatar-{index}"), 64, 64, |x, y| {
                if x.abs_diff(32).pow(2) + y.abs_diff(27).pow(2) < 145
                    || y > 43 && x.abs_diff(32) < 22
                {
                    [seed[0], seed[1], seed[2], 255]
                } else {
                    [byte(150 + x), byte(140 + y), seed[3], 255]
                }
            });
        }
        images
    }
}

fn byte(value: u32) -> u8 {
    u8::try_from(value.min(255)).unwrap()
}

pub(in crate::tests) fn sans() -> (FontLibrary, ParleyShaper) {
    let fonts = FontLibrary::new();
    let mut shaper = ParleyShaper::new(fonts.clone());
    assert!(shaper.register("Sans", ROBOTO));
    (fonts, shaper)
}

pub(in crate::tests) fn cjk(count: usize) -> String {
    (0x4e00..).filter_map(char::from_u32).take(count).collect()
}

pub(in crate::tests) fn mixed(index: u16) -> Arc<str> {
    let han = char::from_u32(0x4e00 + u32::from(index % 4096)).unwrap();
    format!("{index:04}  {han} → واجهة  👩‍💻").into()
}

pub(in crate::tests) fn vector_asset(index: u16) -> CanvasPath {
    let mut rng = SeededRng(u64::from(index));
    let notch = f32::from(u8::try_from(rng.next() % 10).unwrap()) * 0.35;
    CanvasPath {
        fill: FillRule::EvenOdd,
        verbs: Arc::from([
            PathVerb::Move(2.0, 12.0),
            PathVerb::Cubic(3.0, 1.0, 17.0, 1.0, 22.0, 8.0),
            PathVerb::Line(20.0 - notch, 12.0),
            PathVerb::Quad(22.0, 23.0, 10.0, 22.0),
            PathVerb::Line(6.0, 17.0),
            PathVerb::Close,
            PathVerb::Move(9.0, 9.0),
            PathVerb::Line(16.0, 11.0),
            PathVerb::Line(12.0, 17.0),
            PathVerb::Close,
        ]),
    }
}

pub(in crate::tests) fn map_path(asset: &CanvasPath, [a, b, c, d, e, f]: [f32; 6]) -> CanvasPath {
    let point = |x, y| (a * x + c * y + e, b * x + d * y + f);
    CanvasPath {
        fill: asset.fill,
        verbs: asset
            .verbs
            .iter()
            .map(|verb| match *verb {
                PathVerb::Move(x, y) => {
                    let (x, y) = point(x, y);
                    PathVerb::Move(x, y)
                }
                PathVerb::Line(x, y) => {
                    let (x, y) = point(x, y);
                    PathVerb::Line(x, y)
                }
                PathVerb::Quad(x, y, u, v) => {
                    let (x, y) = point(x, y);
                    let (u, v) = point(u, v);
                    PathVerb::Quad(x, y, u, v)
                }
                PathVerb::Cubic(x, y, u, v, s, t) => {
                    let (x, y) = point(x, y);
                    let (u, v) = point(u, v);
                    let (s, t) = point(s, t);
                    PathVerb::Cubic(x, y, u, v, s, t)
                }
                PathVerb::Close => PathVerb::Close,
            })
            .collect(),
    }
}
