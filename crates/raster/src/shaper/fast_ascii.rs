//! Measures and emits simple Latin runs in the bundled Roboto face.

use std::sync::{Arc, OnceLock};

use engine::scene::{
    FontFaceId, PositionedGlyph, ShapedParagraph, ShapedRun, TextAlign, TextOverflow, TextStyle,
};
use engine::text::{MetricsKey, ParagraphMetrics, TextLine, TextSize};
use parley::layout::FontMetrics;
use parley::{FontData, Layout, PositionedLayoutItem};
use smallvec::SmallVec;

use super::freeze::{decoration_line, size_of};
use super::{SpanBrush, width_constraint};

mod roboto;
use roboto::{ASCII_START, ELLIPSIS, FI, GLYPHS, Roboto};

pub(super) const CALIBRATION_TEXT: &str = "Ag fi";

#[derive(Clone, PartialEq, Eq, Hash)]
pub(super) struct FaceKey {
    revision: u64,
    size: u32,
    family: Option<Box<str>>,
    weight: u16,
    slant: engine::scene::FontSlant,
}

impl FaceKey {
    pub(super) fn new(revision: u64, key: &MetricsKey) -> Self {
        Self {
            revision,
            size: key.font_size,
            family: key.style.family.as_deref().map(Box::from),
            weight: key.style.weight,
            slant: key.style.slant,
        }
    }

    pub(super) fn matches(&self, revision: u64, key: &MetricsKey) -> bool {
        self.revision == revision
            && self.size == key.font_size
            && self.weight == key.style.weight
            && self.slant == key.style.slant
            && self.family.as_deref() == key.style.family.as_deref()
    }
}

pub(super) struct AsciiFaceCache {
    roboto: &'static Roboto,
    face: Arc<FontFaceId>,
    scale: f32,
    advances: [f32; GLYPHS],
    font_size: f32,
    font: FontMetrics,
    embolden: bool,
    skew_degrees: Option<f32>,
}

impl AsciiFaceCache {
    pub(super) fn new(
        data: &FontData,
        face: Arc<FontFaceId>,
        synthesis: fontique::Synthesis,
        font_size: f32,
        probe: impl FnOnce(f32) -> Layout<SpanBrush>,
    ) -> Option<Arc<Self>> {
        let roboto = Roboto::for_face(data)?;
        if !synthesis.variation_settings().is_empty() {
            return None;
        }
        // The static face's metrics are linear in the requested size. Share
        // the design-unit calibration without sharing a library's face ID.
        static CALIBRATION: OnceLock<FontMetrics> = OnceLock::new();
        let design = if let Some(design) = CALIBRATION.get() {
            design
        } else {
            let metrics = Self::calibrate(roboto, &probe(roboto.units_per_em))?;
            CALIBRATION.get_or_init(|| metrics)
        };
        let scale = font_size / roboto.units_per_em;
        Some(Arc::new(Self {
            roboto,
            face,
            scale,
            advances: roboto.advances.map(|width| width * scale),
            font_size,
            font: FontMetrics {
                ascent: design.ascent * scale,
                descent: design.descent * scale,
                leading: design.leading * scale,
                underline_offset: design.underline_offset * scale,
                underline_size: design.underline_size * scale,
                strikethrough_offset: design.strikethrough_offset * scale,
                strikethrough_size: design.strikethrough_size * scale,
                cap_height: design.cap_height.map(|height| height * scale),
                x_height: design.x_height.map(|height| height * scale),
            },
            embolden: synthesis.embolden(),
            skew_degrees: synthesis.skew(),
        }))
    }

    fn calibrate(roboto: &Roboto, probe: &Layout<SpanBrush>) -> Option<FontMetrics> {
        let line = probe.get(0)?;
        let mut items = line.items();
        let PositionedLayoutItem::GlyphRun(glyphs) = items.next()? else {
            return None;
        };
        let run = glyphs.run();
        if items.next().is_some()
            || !run.normalized_coords().is_empty()
            || Roboto::for_face(run.font()).is_none()
        {
            return None;
        }
        let mut shaped = glyphs.glyphs();
        let text = AsciiText::new(CALIBRATION_TEXT.as_bytes());
        let mut index = 0;
        while let Some((byte, bytes)) = text.glyph(index) {
            let left = glyph_index(byte);
            index += bytes;
            let kerning = text
                .glyph(index)
                .map_or(0, |(right, _)| roboto.kerning[left][glyph_index(right)]);
            let glyph = shaped.next()?;
            if glyph.id != u32::from(roboto.glyph_ids[left])
                || glyph.advance.to_bits() != (roboto.advances[left] + f32::from(kerning)).to_bits()
                || glyph.x != 0.0
                || glyph.y != 0.0
            {
                return None;
            }
        }
        shaped.next().is_none().then(|| *run.font_metrics())
    }

    fn glyph_id(&self, byte: u8) -> u16 {
        self.roboto.glyph_ids[glyph_index(byte)]
    }

    fn advance(&self, byte: u8, next: Option<(u8, usize)>) -> f32 {
        let left = glyph_index(byte);
        if let Some((right, _)) = next {
            let kerning = self.roboto.kerning[left][glyph_index(right)];
            if kerning != 0 {
                return (self.roboto.advances[left] + f32::from(kerning)) * self.scale;
            }
        }
        self.advances[left]
    }

    fn cluster_advance(&self, text: AsciiText<'_>, index: usize) -> f32 {
        // Parley's truncation subtracts the source clusters, including each
        // half of the advance in a two-character ligature.
        let start =
            if text.bytes.get(index) == Some(&b'i') && index > 0 && text.bytes[index - 1] == b'f' {
                index - 1
            } else {
                index
            };
        let Some((glyph, bytes)) = text.glyph(start) else {
            return 0.0;
        };
        let advance = self.advance(glyph, text.glyph(start + bytes));
        if bytes == 2 { advance * 0.5 } else { advance }
    }

    fn vertical_metrics(&self, style: &TextStyle) -> (f32, f32) {
        let font_height = self.font.ascent + self.font.descent;
        let requested = if style.height.is_finite() && style.height > 0.0 {
            self.font_size * style.height
        } else {
            font_height + self.font.leading
        };
        let baseline = self.font.ascent + (requested - font_height) * 0.5;
        (baseline + (requested - baseline), baseline)
    }
}

fn glyph_index(byte: u8) -> usize {
    usize::from(byte - ASCII_START)
}

pub(super) fn eligible(key: &MetricsKey) -> bool {
    let size = f32::from_bits(key.font_size);
    let height = key.style.height;
    let valid_line_height = !height.is_finite() || height <= 0.0 || (height * size).is_finite();
    let text = key.text.as_bytes();
    !text.is_empty()
        && text.len() <= super::MAX_CACHEABLE_TEXT
        && (0.01..=512.0).contains(&size)
        && valid_line_height
        && !key.style.direction_rtl
        && key.spans.is_empty()
        && key.inline_boxes.is_empty()
        && text.iter().all(|byte| (ASCII_START..ELLIPSIS).contains(byte))
        // These pairs can start substitutions beyond the supported fi ligature.
        && !text.windows(2).any(|pair| matches!(pair, b"ff" | b"fl"))
}

#[derive(Clone, Copy)]
struct AsciiText<'a> {
    bytes: &'a [u8],
    ellipsis: bool,
}

impl<'a> AsciiText<'a> {
    fn new(bytes: &'a [u8]) -> Self {
        Self {
            bytes,
            ellipsis: false,
        }
    }

    fn byte(self, index: usize) -> Option<u8> {
        self.bytes
            .get(index)
            .copied()
            .or_else(|| (self.ellipsis && index == self.bytes.len()).then_some(ELLIPSIS))
    }

    fn glyph(self, index: usize) -> Option<(u8, usize)> {
        let byte = self.byte(index)?;
        if byte == b'f' && self.bytes.get(index + 1) == Some(&b'i') {
            Some((FI, 2))
        } else {
            Some((byte, 1))
        }
    }

    fn len(self) -> usize {
        self.bytes.len() + usize::from(self.ellipsis)
    }

    /// A subset of UAX #14 where the opportunities depend only on the two
    /// bytes at a boundary. Other ASCII can still use the unwrapped path.
    fn simple_wrap(self) -> bool {
        let before = std::iter::once(b' ').chain(self.bytes.iter().copied());
        let after = self
            .bytes
            .iter()
            .copied()
            .skip(1)
            .chain(std::iter::once(b' '));
        before
            .zip(self.bytes)
            .zip(after)
            .all(|((left, &byte), right)| match byte {
                b'#' | b'$' => left == b' ' && right.is_ascii_digit(),
                b'(' | b'[' => left == b' ' && right.is_ascii_alphanumeric(),
                b')' | b']' => {
                    left.is_ascii_alphanumeric()
                        && matches!(right, b' ' | b':' | b',' | b'.' | b';' | b'!' | b'?')
                }
                b':' | b',' | b'.' | b';' | b'!' | b'?' => {
                    ((left.is_ascii_alphanumeric() || matches!(left, b')' | b']' | b'%'))
                        && right == b' ')
                        || (matches!(byte, b',' | b'.')
                            && left.is_ascii_digit()
                            && right.is_ascii_digit())
                }
                b'%' => {
                    left.is_ascii_digit()
                        && matches!(right, b' ' | b':' | b',' | b'.' | b';' | b'!' | b'?')
                }
                b'-' | b'/' => left.is_ascii_alphabetic() && right.is_ascii_alphabetic(),
                _ => byte.is_ascii_alphanumeric() || byte == b' ',
            })
    }

    fn boundary_before(self, index: usize, byte: u8) -> bool {
        index > 0
            && ((self.bytes[index - 1] == b' ' && byte != b' ' && byte != ELLIPSIS)
                || (matches!(self.bytes[index - 1], b'-' | b'/')
                    && (byte.is_ascii_alphabetic() || byte == FI)))
    }

    fn prefix(self, end: usize, ellipsis: bool) -> Self {
        let mut bytes = &self.bytes[..end.min(self.bytes.len())];
        while let [head @ .., b' '] = bytes {
            bytes = head;
        }
        Self { bytes, ellipsis }
    }
}

#[derive(Clone, Copy)]
struct Line {
    start: usize,
    end: usize,
    advance: f32,
    hanging: f32,
}

impl Line {
    fn width(self) -> f32 {
        self.advance - self.hanging
    }
}

struct Lines<'a> {
    text: AsciiText<'a>,
    face: &'a AsciiFaceCache,
    constraint: f32,
    wrap: bool,
    hang_spaces: bool,
    next: usize,
}

impl Lines<'_> {
    fn line(&self, start: usize, end: usize, advance: f32, wrapped: bool) -> Line {
        let mut hanging = 0.0;
        if self.hang_spaces && (wrapped || advance > self.constraint) {
            for index in (start..end).rev() {
                if self.text.byte(index) != Some(b' ') {
                    break;
                }
                hanging += self.face.advance(b' ', self.text.glyph(index + 1));
            }
            if !wrapped {
                hanging = hanging.min((advance - self.constraint).max(0.0));
            }
        }
        Line {
            start,
            end,
            advance,
            hanging,
        }
    }
}

impl Iterator for Lines<'_> {
    type Item = Line;

    fn next(&mut self) -> Option<Line> {
        let start = self.next;
        let end = self.text.len();
        if start == end {
            return None;
        }
        let mut advance = 0.0;
        let mut opportunity = None;
        let mut index = start;
        let mut glyph = self.text.glyph(start);
        while let Some((byte, bytes)) = glyph {
            if self.wrap && advance != 0.0 && self.text.boundary_before(index, byte) {
                opportunity = Some((index, advance));
            }
            glyph = self.text.glyph(index + bytes);
            let next = advance + self.face.advance(byte, glyph);
            if byte != b' '
                && next > self.constraint
                && let Some((end, advance)) = opportunity
            {
                self.next = end;
                return Some(self.line(start, end, advance, true));
            }
            advance = next;
            index += bytes;
        }
        self.next = end;
        Some(self.line(start, end, advance, false))
    }
}

pub(super) struct AsciiParagraph<'a> {
    text: AsciiText<'a>,
    face: &'a AsciiFaceCache,
    style: &'a TextStyle,
    max_width: f32,
    constraint: f32,
    wrap: bool,
}

impl<'a> AsciiParagraph<'a> {
    pub(super) fn new(key: &'a MetricsKey, face: &'a AsciiFaceCache) -> Option<Self> {
        let text = AsciiText::new(key.text.as_bytes());
        let max_width = f32::from_bits(key.max_width);
        let constraint = width_constraint(max_width).unwrap_or(f32::MAX);
        let mut paragraph = Self {
            text,
            face,
            style: &key.style,
            max_width,
            constraint,
            wrap: key.style.soft_wrap && constraint < f32::MAX,
        };
        if paragraph.wrap && !text.simple_wrap() {
            paragraph.wrap = false;
            // Spaces can hang at a wrap boundary even when the full line fits
            // after its trailing whitespace is excluded.
            if paragraph.lines().next()?.advance > constraint {
                return None;
            }
        }
        paragraph.truncate()?;
        Some(paragraph)
    }

    fn lines(&self) -> Lines<'_> {
        Lines {
            text: self.text,
            face: self.face,
            constraint: self.constraint,
            wrap: self.wrap,
            hang_spaces: self.style.soft_wrap,
            next: 0,
        }
    }

    fn truncate(&mut self) -> Option<()> {
        if self.style.overflow == TextOverflow::Visible {
            return Some(());
        }
        let limit = self.style.max_lines.filter(|&limit| limit > 0);
        let mark = self.style.ellipsis_str();
        if limit.is_none() && mark.is_none() {
            return Some(());
        }
        let mut lines = self.lines();
        let mut last = lines.next()?;
        let mut extra = false;
        for (index, line) in lines.enumerate() {
            if limit.is_some_and(|limit| index + 1 >= limit as usize) {
                extra = true;
                break;
            }
            last = line;
        }
        if !extra && (mark.is_none() || last.advance <= self.max_width) {
            return Some(());
        }
        let mut end = last.end;
        if let Some(mark) = mark {
            if mark != "…" {
                return None;
            }
            let available = self.max_width - self.face.advances[glyph_index(ELLIPSIS)];
            let mut advance = last.advance;
            while end > last.start && advance > available {
                end -= 1;
                advance -= self.face.cluster_advance(self.text, end);
            }
        }
        self.text = self.text.prefix(end, mark.is_some());
        (!self.text.bytes.is_empty() || self.text.ellipsis).then_some(())
    }

    pub(super) fn min_width(key: &MetricsKey, face: &AsciiFaceCache) -> Option<f32> {
        let text = AsciiText::new(key.text.as_bytes());
        if key.style.soft_wrap && !text.simple_wrap() {
            return None;
        }
        let mut widest = 0.0_f32;
        let mut advance = 0.0;
        let mut spaces = 0.0;
        let mut index = 0;
        let mut glyph = text.glyph(0);
        while let Some((byte, bytes)) = glyph {
            if key.style.soft_wrap && text.boundary_before(index, byte) {
                widest = widest.max(advance - spaces);
                advance = 0.0;
            }
            glyph = text.glyph(index + bytes);
            let width = face.advance(byte, glyph);
            advance += width;
            spaces = if key.style.soft_wrap && byte == b' ' {
                spaces + width
            } else {
                0.0
            };
            index += bytes;
        }
        Some(widest.max(advance - spaces))
    }

    pub(super) fn measure(&self) -> (TextSize, f32) {
        let (line_height, baseline) = self.face.vertical_metrics(self.style);
        let (widest, lines) = self.lines().fold((0.0_f32, 0), |(width, count), line| {
            (width.max(line.width()), count + 1)
        });
        let height = line_top(lines, line_height);
        (
            size_of(widest, height, lines, self.max_width, self.style),
            baseline,
        )
    }

    fn position_glyphs(
        &self,
        start: usize,
        end: usize,
        x: f32,
        baseline: f32,
    ) -> (Box<[PositionedGlyph]>, f32) {
        let mut glyphs = Vec::with_capacity(end - start);
        let mut pen = x;
        let mut offset = start;
        let mut glyph = self.text.glyph(offset);
        while offset < end
            && let Some((byte, bytes)) = glyph
        {
            glyphs.push(PositionedGlyph {
                id: self.face.glyph_id(byte),
                x: pen,
                y: baseline,
            });
            offset += bytes;
            glyph = self.text.glyph(offset);
            pen += self.face.advance(byte, glyph);
        }
        (glyphs.into_boxed_slice(), pen)
    }

    pub(super) fn metrics(&self) -> Arc<ParagraphMetrics> {
        let (line_height, first_baseline) = self.face.vertical_metrics(self.style);
        let mut widest = 0.0_f32;
        let mut lines = SmallVec::<[TextLine; 1]>::new();
        let mut runs = Vec::with_capacity(1);
        let mut decorations = Vec::new();
        let mut breaks = self.lines();
        let single_pass = !self.wrap && self.style.align == TextAlign::Left;
        loop {
            let index = lines.len();
            let (line, glyphs) = if single_pass {
                if index != 0 {
                    break;
                }
                let end = self.text.len();
                let (glyphs, advance) = self.position_glyphs(0, end, 0.0, first_baseline);
                (breaks.line(0, end, advance, false), Some(glyphs))
            } else {
                let Some(line) = breaks.next() else {
                    break;
                };
                (line, None)
            };
            widest = widest.max(line.width());
            let constraint = if self.constraint == f32::MAX {
                line.width()
            } else {
                self.constraint
            };
            let y = line_top(index, line_height);
            let baseline = y + first_baseline;
            let free = constraint - line.advance + line.hanging;
            let x = match self.style.align {
                TextAlign::Left => 0.0,
                TextAlign::Center => free * 0.5,
                TextAlign::Right => free,
            };
            let start = unit(line.start.min(self.text.bytes.len()));
            let end = unit(line.end.min(self.text.bytes.len()));
            lines.push(TextLine {
                start,
                end,
                end_with_break: end,
                x,
                y,
                w: line.advance,
                h: line_height,
                hard_break: false,
                baseline,
            });
            let glyphs =
                glyphs.unwrap_or_else(|| self.position_glyphs(line.start, line.end, x, baseline).0);
            let font = &self.face.font;
            let span_bounds = [
                x,
                baseline - font.ascent,
                (x + line.advance) - x,
                font.ascent + font.descent,
            ];
            runs.push(ShapedRun {
                face: Arc::clone(&self.face.face),
                font_size: self.face.font_size,
                normalized_coords: Box::default(),
                embolden: self.face.embolden,
                skew_degrees: self.face.skew_degrees,
                span_index: None,
                span_bounds,
                glyphs,
            });
            for (enabled, offset, thickness) in [
                (
                    self.style.underline,
                    font.underline_offset,
                    font.underline_size,
                ),
                (
                    self.style.line_through,
                    font.strikethrough_offset,
                    font.strikethrough_size,
                ),
            ] {
                if enabled {
                    decorations.push(decoration_line(
                        x,
                        line.advance,
                        baseline,
                        -offset,
                        thickness,
                        None,
                        span_bounds,
                    ));
                }
            }
        }
        let height = line_top(lines.len(), line_height);
        let size = size_of(widest, height, lines.len(), self.max_width, self.style);
        Arc::new(ParagraphMetrics::shaped(
            size,
            Arc::from(lines.as_slice()),
            first_baseline,
            Arc::new(ShapedParagraph {
                size: [widest, height],
                runs: runs.into(),
                decorations: decorations.into(),
            }),
        ))
    }
}

fn unit(index: usize) -> u32 {
    u32::try_from(index).unwrap_or(u32::MAX)
}

#[expect(
    clippy::cast_possible_truncation,
    reason = "Parley accumulates line height in f64"
)]
fn line_top(count: usize, line_height: f32) -> f32 {
    (f64::from(unit(count)) * f64::from(line_height)) as f32
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{FontLibrary, ParleyShaper};
    use engine::text::{Affinity, SINGLE_LINE_MAX, Shaper, metrics_key};

    fn shapers() -> (ParleyShaper, ParleyShaper) {
        let make = || {
            let mut shaper = ParleyShaper::new(FontLibrary::new());
            assert!(shaper.register("Sans", crate::tests::ROBOTO));
            shaper
        };
        let mut slow = make();
        slow.force_parley = true;
        (make(), slow)
    }

    fn close(a: f32, b: f32, text: &str) {
        assert!((a - b).abs() <= 0.001, "{text:?}: {a} != {b}");
    }

    fn close_size(a: TextSize, b: TextSize, text: &str) {
        close(a.width, b.width, text);
        close(a.height, b.height, text);
    }

    fn assert_metrics(a: &ParagraphMetrics, b: &ParagraphMetrics, text: &str) {
        close_size(a.size, b.size, text);
        close(a.first_baseline(), b.first_baseline(), text);
        assert_eq!(a.lines.len(), b.lines.len(), "{text:?}");
        for (a, b) in a.lines.iter().zip(b.lines.iter()) {
            assert_eq!(
                (a.start, a.end, a.end_with_break, a.hard_break),
                (b.start, b.end, b.end_with_break, b.hard_break),
                "{text:?}"
            );
            for (a, b) in [a.x, a.y, a.w, a.h, a.baseline]
                .into_iter()
                .zip([b.x, b.y, b.w, b.h, b.baseline])
            {
                close(a, b, text);
            }
        }
        let (Some(a), Some(b)) = (a.shaped.as_deref(), b.shaped.as_deref()) else {
            assert_eq!(a.shaped, b.shaped, "{text:?}");
            return;
        };
        assert_eq!(a.runs.len(), b.runs.len(), "{text:?}");
        assert_eq!(a.decorations.len(), b.decorations.len(), "{text:?}");
        for (a, b) in a.size.into_iter().zip(b.size) {
            close(a, b, text);
        }
        for (a, b) in a.runs.iter().zip(b.runs.iter()) {
            assert_eq!(a.face, b.face, "{text:?}");
            assert_eq!(a.embolden, b.embolden, "{text:?}");
            assert_eq!(a.skew_degrees, b.skew_degrees, "{text:?}");
            assert_eq!(a.normalized_coords, b.normalized_coords, "{text:?}");
            assert_eq!(a.span_index, b.span_index, "{text:?}");
            assert_eq!(a.glyphs.len(), b.glyphs.len(), "{text:?}");
            for (a, b) in a.span_bounds.into_iter().zip(b.span_bounds) {
                close(a, b, text);
            }
            for (a, b) in a.glyphs.iter().zip(b.glyphs.iter()) {
                assert_eq!(a.id, b.id, "{text:?}");
                close(a.x, b.x, text);
                close(a.y, b.y, text);
            }
        }
        for (a, b) in a.decorations.iter().zip(b.decorations.iter()) {
            for (a, b) in a.rect.into_iter().zip(b.rect) {
                close(a, b, text);
            }
        }
    }

    #[test]
    fn printable_pairs_match_parley_positions_and_advances() {
        let (mut fast, mut slow) = shapers();
        let style = Arc::new(TextStyle::default());
        for left in ASCII_START..ELLIPSIS {
            for right in ASCII_START..ELLIPSIS {
                let text = String::from_iter([char::from(left), char::from(right)]);
                let key = metrics_key(
                    Arc::from(text.as_str()),
                    Arc::clone(&style),
                    &[],
                    17.3,
                    SINGLE_LINE_MAX,
                );
                if matches!(text.as_str(), "ff" | "fl") {
                    assert!(fast.ascii_face(&key).is_none(), "{text:?}");
                } else {
                    assert!(fast.ascii_face(&key).is_some(), "{text:?}");
                }
                assert_metrics(&fast.metrics(&key), &slow.metrics(&key), &text);
            }
        }
    }

    #[test]
    fn wraps_aligns_and_truncates_with_parleys_geometry() {
        let (mut fast, mut slow) = shapers();
        for text in [
            "AVA Toledo Wavy Yoyo",
            "   AV TA    Wavy  Yoyo  ",
            "one-two three-four",
            "superlong W a T ",
            "          ",
            "very-very-long words",
            "Action Button #123",
            "Card Title #123 (round 4)",
            "Price: $1,234.56; tax 12%.",
            "Alert [item]: Ready, set! Go?",
            "first-pass/final report",
            "Notification #1: deployment finished cleanly across 12 cluster nodes with zero regressions",
        ] {
            for align in [TextAlign::Left, TextAlign::Center, TextAlign::Right] {
                for overflow in [
                    TextOverflow::Visible,
                    TextOverflow::Clip,
                    TextOverflow::Ellipsis,
                ] {
                    for width in [1.0, 17.125, 28.0, 60.0, 180.0, SINGLE_LINE_MAX] {
                        for soft_wrap in [true, false] {
                            let style = Arc::new(TextStyle {
                                max_lines: Some(2),
                                align,
                                overflow,
                                soft_wrap,
                                height: 1.37,
                                underline: true,
                                line_through: true,
                                ..TextStyle::default()
                            });
                            let key = metrics_key(Arc::from(text), style, &[], 14.5, width);
                            let face = fast
                                .ascii_face(&key)
                                .unwrap_or_else(|| panic!("ASCII face for {text:?}"));
                            assert!(AsciiParagraph::new(&key, &face).is_some(), "{text:?}");
                            let expected = slow.metrics(&key);
                            let actual = fast.metrics(&key);
                            assert_metrics(
                                &actual,
                                &expected,
                                &format!("{text} {align:?} {overflow:?} {width} {soft_wrap}"),
                            );
                            let (size, baseline) = fast.measure_size(&key);
                            close_size(size, expected.size, text);
                            close(baseline, expected.first_baseline(), text);
                            let (min, size, baseline) = fast.measure_min_content(&key);
                            let (slow_min, slow_size, slow_baseline) =
                                slow.measure_min_content(&key);
                            close(min, slow_min, text);
                            close_size(size, slow_size, text);
                            close(baseline, slow_baseline, text);
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn fallback_preserves_ligatures_control_characters_and_other_scripts() {
        let (mut fast, mut slow) = shapers();
        for text in [
            "fl",
            "ffi",
            "ffl",
            "office",
            "two\twords",
            "line\nbreak",
            "你好",
            "é",
        ] {
            let key = metrics_key(
                Arc::from(text),
                Arc::new(TextStyle::default()),
                &[],
                14.0,
                41.0,
            );
            assert!(fast.ascii_face(&key).is_none(), "{text:?}");
            let (size, baseline) = fast.measure_size(&key);
            let expected = slow.metrics(&key);
            close_size(size, expected.size, text);
            close(baseline, expected.first_baseline(), text);
            assert_metrics(&fast.metrics(&key), &expected, text);
        }
    }

    #[test]
    fn fi_kerning_and_partial_ellipsis_match_parley() {
        let (mut fast, mut slow) = shapers();
        let style = Arc::new(TextStyle {
            max_lines: Some(1),
            overflow: TextOverflow::Ellipsis,
            soft_wrap: false,
            ..TextStyle::default()
        });
        for text in ["fi", "VfiY", "fi fi", "fi, fi.", "A fi-fix", "fixed"] {
            for quarter_points in 1_u16..=320 {
                let width = f32::from(quarter_points) * 0.25;
                let key = metrics_key(Arc::from(text), Arc::clone(&style), &[], 17.3, width);
                let face = fast.ascii_face(&key).expect("bundled face");
                let ascii = AsciiParagraph::new(&key, &face).expect("ASCII paragraph");
                assert_metrics(
                    &ascii.metrics(),
                    &slow.metrics(&key),
                    &format!("{text} at width {width}"),
                );
            }
        }
    }

    #[test]
    fn calibration_scales_and_keeps_library_face_ids_local() {
        let (mut fast, mut slow) = shapers();
        let original = metrics_key(
            Arc::from("Price: $100"),
            Arc::new(TextStyle::default()),
            &[],
            16.0,
            127.0,
        );
        assert_eq!(
            *fast.ascii_face(&original).expect("original face").face,
            FontFaceId(0)
        );
        assert!(fast.register("Sans", crate::tests::ROBOTO));
        assert!(slow.register("Sans", crate::tests::ROBOTO));
        for font_size in [0.01, 13.3, 16.0, 39.7, 512.0] {
            for (weight, slant) in [
                (400, engine::scene::FontSlant::Normal),
                (700, engine::scene::FontSlant::Italic),
            ] {
                let style = Arc::new(TextStyle {
                    weight,
                    slant,
                    underline: true,
                    ..TextStyle::default()
                });
                let key = metrics_key(Arc::from("VfiY: $100"), style, &[], font_size, 127.0);
                let face = fast.ascii_face(&key).expect("bundled face");
                let actual = fast.metrics(&key);
                assert_metrics(&actual, &slow.metrics(&key), "size and synthesis");
                assert_eq!(*face.face, FontFaceId(1));
                assert!(fast.library().has_face(&face.face));
            }
        }
        let mut custom = crate::tests::ROBOTO.to_vec();
        custom.push(0);
        assert!(fast.register("Sans", &custom));
        assert!(slow.register("Sans", &custom));
        let key = metrics_key(
            Arc::from("Price: $100"),
            Arc::new(TextStyle::default()),
            &[],
            16.0,
            127.0,
        );
        assert!(fast.ascii_face(&key).is_none());
        assert_metrics(&fast.metrics(&key), &slow.metrics(&key), "custom font");
    }

    #[test]
    fn wrapped_ascii_matches_parley_pixels() {
        use engine::scene::{Command, Layer, LayerId, LayerKind, LayerTree, Picture, PictureId};

        let (mut fast, mut slow) = shapers();
        let Some(mut raster) = crate::tests::headless(fast.library()) else {
            return;
        };
        let key = metrics_key(
            Arc::from(
                "Notification #19: deployment finished cleanly across 12 cluster nodes with zero regressions",
            ),
            Arc::new(TextStyle {
                max_lines: Some(2),
                overflow: TextOverflow::Ellipsis,
                align: TextAlign::Center,
                underline: true,
                ..TextStyle::default()
            }),
            &[],
            14.0,
            180.0,
        );
        let face = fast.ascii_face(&key).expect("bundled face");
        assert!(AsciiParagraph::new(&key, &face).is_some());
        let actual = fast.metrics(&key);
        let expected = slow.metrics(&key);
        assert_metrics(&actual, &expected, &key.text);

        let picture = PictureId(1);
        let mut scene = LayerTree {
            layers: vec![Layer {
                kind: LayerKind::Picture { picture },
                parent: None,
                first_child: None,
                next: None,
            }],
            root: LayerId(0),
            ..LayerTree::empty()
        };
        let mut render = |metrics: &ParagraphMetrics, generation| {
            scene.pictures = vec![Arc::new(Picture::new(
                picture,
                generation,
                (0.0, 0.0),
                Arc::from([Command::Text {
                    x: 3.25,
                    y: 4.0,
                    shaped: metrics.shaped.clone(),
                    color: [255; 4],
                    span_paints: Arc::from([]),
                }]),
            ))];
            scene.epoch = generation;
            raster.submit_layers(&scene, 1.25, |_| None).expect("scene");
            raster
                .render_rgba(crate::PixelSize::new(240, 60))
                .expect("readback")
        };
        let pixels = render(&actual, 1);
        assert!(pixels.as_chunks::<4>().0.iter().any(|pixel| pixel[3] != 0));
        assert!(pixels == render(&expected, 2), "wrapped text pixels differ");
    }

    #[test]
    fn layout_probes_leave_glyph_freezing_to_the_committed_width() {
        let (mut shaper, _) = shapers();
        for text in ["Toad and Vole", "office note", "交易状态"] {
            shaper.take_shape_stats();
            let style = Arc::new(TextStyle::default());
            let unbounded = metrics_key(
                Arc::from(text),
                Arc::clone(&style),
                &[],
                14.0,
                SINGLE_LINE_MAX,
            );
            let definite = metrics_key(Arc::clone(&unbounded.text), style, &[], 14.0, 32.0);
            let (min, _, _) = shaper.measure_min_content(&unbounded);
            assert!(min > 0.0, "{text:?}");
            let (size, baseline) = shaper.measure_size(&definite);
            let probes = shaper.take_shape_stats();
            assert_eq!((probes.paint_hit, probes.paint_miss), (0, 0), "{text:?}");
            let committed = shaper.metrics(&definite);
            close_size(size, committed.size, text);
            close(baseline, committed.first_baseline(), text);
            assert!(committed.shaped.is_some(), "{text:?}");
            assert_eq!(shaper.take_shape_stats().paint_miss, 1, "{text:?}");
        }
    }

    #[test]
    fn carets_follow_the_same_truncated_source_and_registration_recalibrates() {
        let (mut fast, mut slow) = shapers();
        let style = Arc::new(TextStyle {
            max_lines: Some(1),
            overflow: TextOverflow::Ellipsis,
            align: TextAlign::Right,
            ..TextStyle::default()
        });
        let key = metrics_key(Arc::from("AV Toad Wavy"), style, &[], 16.0, 59.0);
        let metrics = fast.metrics(&key);
        for unit in 0..=12 {
            let a = fast.caret_at_unit(&key, unit, Affinity::Downstream);
            let b = slow.caret_at_unit(&key, unit, Affinity::Downstream);
            assert_eq!(a, b);
        }
        assert!(fast.register("Sans", crate::tests::ROBOTO));
        let replacement = fast.metrics(&key);
        let old = &metrics
            .shaped
            .as_ref()
            .unwrap_or_else(|| panic!("old run"))
            .runs[0]
            .face;
        let new = &replacement
            .shaped
            .as_ref()
            .unwrap_or_else(|| panic!("new run"))
            .runs[0]
            .face;
        assert_ne!(old, new);
        assert!(fast.library().has_face(old));
        assert!(fast.library().has_face(new));
        #[cfg(debug_assertions)]
        {
            fast.unregister_dev_font("Sans");
            assert!(fast.ascii_face(&key).is_none());
        }
    }

    #[test]
    fn frozen_ascii_budget_counts_retained_style_strings() {
        let (mut fast, _) = shapers();
        let mut weak = Vec::new();
        for index in 0..5 {
            let style = Arc::new(TextStyle {
                ellipsis: Some(format!("{index}{}", "x".repeat(1024 * 1024))),
                ..TextStyle::default()
            });
            weak.push(Arc::downgrade(&style));
            let key = metrics_key(Arc::from("A"), style, &[], 16.0, 100.0);
            fast.metrics(&key);
        }
        let retained_bytes: usize = weak
            .iter()
            .filter_map(|entry| entry.upgrade())
            .filter_map(|style| style.ellipsis.as_ref().map(String::capacity))
            .sum();
        assert!(retained_bytes <= super::super::ASCII_FROZEN_BYTES);
        fast.frozen_ascii.clear();
        assert!(weak.iter().all(|entry| entry.upgrade().is_none()));
    }
}
