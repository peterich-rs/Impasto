//! OpenType data for the bundled, static Roboto face.

use std::sync::OnceLock;

use swash::{FontRef, tag_from_bytes};

pub(super) const ASCII_START: u8 = b' ';
pub(super) const ELLIPSIS: u8 = 0x7f;
pub(super) const FI: u8 = ELLIPSIS + 1;
pub(super) const GLYPHS: usize = (FI - ASCII_START + 1) as usize;

const ROBOTO: &[u8] = include_bytes!("../../../../embedder/android/assets/fonts/Sans.ttf");

pub(super) struct Roboto {
    pub(super) glyph_ids: [u16; GLYPHS],
    pub(super) advances: [f32; GLYPHS],
    pub(super) units_per_em: f32,
    pub(super) kerning: Box<[[i16; GLYPHS]]>,
}

impl Roboto {
    pub(super) fn for_face(data: &parley::FontData) -> Option<&'static Self> {
        if data.index != 0 || data.data.data() != ROBOTO {
            return None;
        }
        static FACE: OnceLock<Option<Roboto>> = OnceLock::new();
        FACE.get_or_init(Self::load).as_ref()
    }

    fn load() -> Option<Self> {
        let font = FontRef::from_index(ROBOTO, 0)?;
        let charmap = font.charmap();
        let glyph_ids = std::array::from_fn(|index| {
            let ch = u8::try_from(index)
                .ok()
                .map_or('…', |index| match index + ASCII_START {
                    ELLIPSIS => '…',
                    FI => 'ﬁ',
                    ascii => char::from(ascii),
                });
            charmap.map(ch)
        });
        if glyph_ids.contains(&0) {
            return None;
        }
        let metrics = font.glyph_metrics(&[]);
        let advances = glyph_ids.map(|id| metrics.advance_width(id));
        let units_per_em = f32::from(font.metrics(&[]).units_per_em);
        let kerning = kerning(font.table(tag_from_bytes(b"GPOS"))?, &glyph_ids)?;
        Some(Self {
            glyph_ids,
            advances,
            units_per_em,
            kerning,
        })
    }
}

/// Roboto's kern feature has one PairPos lookup, with explicit pairs before
/// the class pairs. The first matching subtable wins, including zero adjustments.
fn kerning(table: &[u8], glyphs: &[u16; GLYPHS]) -> Option<Box<[[i16; GLYPHS]]>> {
    let features = at_offset(table, 6)?;
    let count = usize::from(word(features, 0)?);
    let feature = (0..count).find_map(|index| {
        let record = 2 + index * 6;
        (features.get(record..record + 4)? == b"kern")
            .then(|| at_offset(features, record + 4))
            .flatten()
    })?;
    if word(feature, 2)? != 1 {
        return None;
    }
    let lookups = at_offset(table, 8)?;
    let lookup = at_offset(lookups, 2 + usize::from(word(feature, 4)?) * 2)?;
    if word(lookup, 0)? != 2 || word(lookup, 4)? != 2 {
        return None;
    }
    let pairs = at_offset(lookup, 6)?;
    let classes = at_offset(lookup, 8)?;
    for (table, format) in [(pairs, 1), (classes, 2)] {
        if word(table, 0)? != format || word(table, 4)? != 4 || word(table, 6)? != 0 {
            return None;
        }
    }
    let explicit_coverage = at_offset(pairs, 2)?;
    let class_coverage = at_offset(classes, 2)?;
    let left_classes = at_offset(classes, 8)?;
    let right_classes = at_offset(classes, 10)?;
    let right_count = usize::from(word(classes, 14)?);
    let mut result = vec![[0; GLYPHS]; GLYPHS].into_boxed_slice();
    for (left, &glyph) in glyphs.iter().enumerate() {
        if coverage(class_coverage, glyph)?.is_some() {
            let class = class_of(left_classes, glyph)?;
            for (right, &glyph) in glyphs.iter().enumerate() {
                let index = class * right_count + class_of(right_classes, glyph)?;
                result[left][right] = signed_word(classes, 16 + index * 2)?;
            }
        }
        if let Some(index) = coverage(explicit_coverage, glyph)? {
            let set = at_offset(pairs, 10 + index * 2)?;
            for pair in 0..usize::from(word(set, 0)?) {
                let offset = 2 + pair * 4;
                let second = word(set, offset)?;
                if let Some(right) = glyphs.iter().position(|&id| id == second) {
                    result[left][right] = signed_word(set, offset + 2)?;
                }
            }
        }
    }
    Some(result)
}

fn word(table: &[u8], offset: usize) -> Option<u16> {
    Some(u16::from_be_bytes(
        table.get(offset..offset + 2)?.try_into().ok()?,
    ))
}

fn signed_word(table: &[u8], offset: usize) -> Option<i16> {
    Some(i16::from_be_bytes(
        table.get(offset..offset + 2)?.try_into().ok()?,
    ))
}

fn at_offset(table: &[u8], offset: usize) -> Option<&[u8]> {
    table.get(usize::from(word(table, offset)?)..)
}

fn coverage(table: &[u8], glyph: u16) -> Option<Option<usize>> {
    let count = usize::from(word(table, 2)?);
    match word(table, 0)? {
        1 => Some((0..count).find(|index| word(table, 4 + index * 2) == Some(glyph))),
        2 => {
            for offset in (4..4 + count * 6).step_by(6) {
                let start = word(table, offset)?;
                let end = word(table, offset + 2)?;
                if (start..=end).contains(&glyph) {
                    return Some(Some(
                        usize::from(word(table, offset + 4)?) + usize::from(glyph - start),
                    ));
                }
            }
            Some(None)
        }
        _ => None,
    }
}

fn class_of(table: &[u8], glyph: u16) -> Option<usize> {
    match word(table, 0)? {
        1 => {
            let relative = glyph.checked_sub(word(table, 2)?);
            let count = word(table, 4)?;
            match relative.filter(|&index| index < count) {
                Some(index) => Some(usize::from(word(table, 6 + usize::from(index) * 2)?)),
                None => Some(0),
            }
        }
        2 => {
            let count = usize::from(word(table, 2)?);
            for offset in (4..4 + count * 6).step_by(6) {
                if (word(table, offset)?..=word(table, offset + 2)?).contains(&glyph) {
                    return Some(usize::from(word(table, offset + 4)?));
                }
            }
            Some(0)
        }
        _ => None,
    }
}
