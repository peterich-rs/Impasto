//! CPU glyph bitmap generation shared by synchronous replay and preparation workers.

use rustc_hash::FxHashMap;

use engine::scene::FontFaceId;
use swash::scale::{
    Render, ScaleContext, Source,
    image::{Content, Image},
};
use swash::zeno::{Angle, Fill, Format, Style, Transform, Vector};
use swash::{CacheKey, FontRef, GlyphId};

use super::{GlyphKey, SUBPIXEL_BUCKETS};
use crate::fonts::FontLibrary;

#[derive(Default)]
pub(super) struct GlyphRasterizer {
    context: ScaleContext,
    faces: FxHashMap<FontFaceId, (CacheKey, bool)>,
    scratch: Image,
}

impl GlyphRasterizer {
    pub(super) fn glyph(&mut self, library: &FontLibrary, key: &GlyphKey) -> Option<Bitmap<'_>> {
        library.with_face(&key.face, |bytes, index| self.rasterize(bytes, index, key))?
    }

    pub(super) fn rasterize(
        &mut self,
        bytes: &[u8],
        index: u32,
        key: &GlyphKey,
    ) -> Option<Bitmap<'_>> {
        let mut font = FontRef::from_index(bytes, index as usize)?;
        if self.faces.len() >= 1024 {
            self.faces.clear();
        }
        let (cache_key, color) = *self.faces.entry(*key.face).or_insert_with(|| {
            let color = font.table(swash::tag_from_bytes(b"COLR")).is_some()
                || font.color_strikes().next().is_some();
            (font.key, color)
        });
        font.key = cache_key;
        let ppem = key.variant.size as f32 / 64.0;
        let mut scaler = self
            .context
            .builder(font)
            .size(ppem)
            .hint(key.variant.hint)
            .normalized_coords(key.coords.as_deref().unwrap_or_default().iter().copied())
            .build();
        let offset = Vector::new(key.variant.subpixel as f32 / SUBPIXEL_BUCKETS as f32, 0.0);
        let id = GlyphId::from(key.glyph);
        self.scratch.clear();
        if color {
            let mut render = Render::new(&[
                Source::ColorOutline(0),
                Source::ColorBitmap(swash::scale::StrikeWith::BestFit),
            ]);
            render.format(Format::Alpha).offset(offset);
            if render.render_into(&mut scaler, id, &mut self.scratch)
                && self.scratch.content == Content::Color
            {
                return Some(Bitmap::image(&self.scratch, true));
            }
            self.scratch.clear();
        }
        let mut render = Render::new(&[
            Source::Outline,
            Source::Bitmap(swash::scale::StrikeWith::ExactSize),
        ]);
        render
            .format(Format::Alpha)
            .style(Style::Fill(Fill::NonZero))
            .offset(offset);
        if key.embolden {
            render.embolden(ppem / 24.0);
        } else if key.variant.darken_stem {
            render.embolden(0.12);
        }
        if let Some(skew) = key.skew.map(f32::from_bits) {
            render.transform(Some(Transform::skew(
                Angle::from_degrees(-skew),
                Angle::ZERO,
            )));
        }
        if render.render_into(&mut scaler, id, &mut self.scratch) {
            return Some(Bitmap::image(&self.scratch, false));
        }
        // No outline: whitespace or a missing glyph. Cache an empty entry.
        Some(Bitmap::default())
    }
}

#[derive(Default)]
pub(super) struct Bitmap<'a> {
    pub placement: swash::zeno::Placement,
    pub color: bool,
    pub pixels: &'a [u8],
}

impl<'a> Bitmap<'a> {
    fn image(image: &'a Image, color: bool) -> Self {
        Self {
            placement: image.placement,
            color,
            pixels: &image.data,
        }
    }
}
