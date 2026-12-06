//! Measures and emits one-glyph-per-byte runs in the bundled Roboto face.

use std::hash::{Hash, Hasher};
use std::sync::Arc;

use engine::scene::{
    FontFaceId, PositionedGlyph, ShapedParagraph, ShapedRun, TextAlign, TextOverflow, TextStyle,
};
use engine::text::{MetricsKey, ParagraphMetrics, TextLine, TextSize};
use parley::{Layout, PositionedLayoutItem};

use super::freeze::{decoration_line, size_of};
use super::{SpanBrush, width_constraint};
use crate::fonts::FontLibrary;

mod roboto;
use roboto::{ASCII_START, ELLIPSIS, GLYPHS, Roboto};

pub(super) struct FaceKey {
    revision: u64,
    size: u32,
    style: Arc<TextStyle>,
}

impl FaceKey {
    pub(super) fn new(revision: u64, key: &MetricsKey) -> Self {
        Self {
            revision,
            size: key.font_size,
            style: Arc::clone(&key.style),
        }
    }
}

impl PartialEq for FaceKey {
    fn eq(&self, other: &Self) -> bool {
        self.revision == other.revision
            && self.size == other.size
            && self.style.family == other.style.family
            && self.style.weight == other.style.weight
            && self.style.slant == other.style.slant
    }
}

impl Eq for FaceKey {}

impl Hash for FaceKey {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.revision.hash(state);
        self.size.hash(state);
        self.style.family.hash(state);
        self.style.weight.hash(state);
        self.style.slant.hash(state);
    }
}

pub(super) struct AsciiFaceCache {
    roboto: &'static Roboto,
    face: Arc<FontFaceId>,
    scale: f32,
    advances: [f32; GLYPHS],
    font_size: f32,
    font: parley::layout::FontMetrics,
    line_height: f32,
    baseline: f32,
    embolden: bool,
    skew_degrees: Option<f32>,
}

impl AsciiFaceCache {
    pub(super) fn calibrate(
        probe: &Layout<SpanBrush>,
        library: &FontLibrary,
        family: &str,
    ) -> Option<Arc<Self>> {
        let line = probe.get(0)?;
        let mut items = line.items();
        let PositionedLayoutItem::GlyphRun(glyphs) = items.next()? else {
            return None;
        };
        let run = glyphs.run();
        let data = run.font();
        let roboto = Roboto::for_face(data)?;
        if items.next().is_some()
            || !run.normalized_coords().is_empty()
            || !library.is_registered_face(data, family)
        {
            return None;
        }
        let font_size = run.font_size();
        let scale = font_size / roboto.units_per_em;
        let synthesis = run.synthesis();
        let cache = Self {
            roboto,
            face: library.resolve(data),
            scale,
            advances: roboto.advances.map(|width| width * scale),
            font_size,
            font: *run.font_metrics(),
            line_height: line.metrics().line_height,
            baseline: line.metrics().baseline,
            embolden: synthesis.embolden(),
            skew_degrees: synthesis.skew(),
        };
        let text = AsciiText::new(b"Ag ");
        let mut shaped = glyphs.glyphs();
        for index in 0..text.len() {
            let glyph = shaped.next()?;
            if glyph.id != u32::from(cache.glyph_id(text.byte(index)?))
                || glyph.advance.to_bits() != cache.advance(text, index).to_bits()
                || glyph.x != 0.0
                || glyph.y != 0.0
            {
                return None;
            }
        }
        shaped.next().is_none().then(|| Arc::new(cache))
    }

    fn glyph_id(&self, byte: u8) -> u16 {
        self.roboto.glyph_ids[glyph_index(byte)]
    }

    fn advance(&self, text: AsciiText<'_>, index: usize) -> f32 {
        let left = glyph_index(text.byte(index).unwrap_or(b' '));
        if let Some(right) = text.byte(index + 1) {
            let kerning = self.roboto.kerning[left][glyph_index(right)];
            if kerning != 0 {
                return (self.roboto.advances[left] + f32::from(kerning)) * self.scale;
            }
        }
        self.advances[left]
    }

    fn vertical_metrics(&self, style: &TextStyle) -> (f32, f32) {
        if style.height.is_finite() && style.height > 0.0 {
            let requested = self.font_size * style.height;
            let half_leading = (requested - (self.font.ascent + self.font.descent)) * 0.5;
            let baseline = self.font.ascent + half_leading;
            (baseline + (requested - baseline), baseline)
        } else {
            (self.line_height, self.baseline)
        }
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
        // The bundled face's default ASCII GSUB substitutions start with one of these pairs.
        && !text.windows(2).any(|pair| matches!(pair, b"ff" | b"fi" | b"fl"))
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

    fn len(self) -> usize {
        self.bytes.len() + usize::from(self.ellipsis)
    }

    /// A subset of UAX #14 where the opportunities depend only on the two
    /// bytes at a boundary. Other ASCII can still use the unwrapped path.
    fn simple_wrap(self) -> bool {
        self.bytes.iter().enumerate().all(|(index, &byte)| {
            byte.is_ascii_alphanumeric()
                || byte == b' '
                || (byte == b'#'
                    && (index == 0 || self.bytes[index - 1] == b' ')
                    && self.bytes.get(index + 1).is_some_and(u8::is_ascii_digit))
                || (byte == b'('
                    && (index == 0 || self.bytes[index - 1] == b' ')
                    && self
                        .bytes
                        .get(index + 1)
                        .is_some_and(u8::is_ascii_alphanumeric))
                || (byte == b')'
                    && index > 0
                    && self.bytes[index - 1].is_ascii_alphanumeric()
                    && self.bytes.get(index + 1).is_none_or(|&next| next == b' '))
                || (byte == b'-'
                    && index > 0
                    && self.bytes[index - 1].is_ascii_alphabetic()
                    && self
                        .bytes
                        .get(index + 1)
                        .is_some_and(u8::is_ascii_alphabetic))
        })
    }

    fn boundary_before(self, index: usize, byte: u8) -> bool {
        index > 0
            && ((self.bytes[index - 1] == b' ' && byte != b' ' && byte != ELLIPSIS)
                || (self.bytes[index - 1] == b'-' && byte.is_ascii_alphabetic()))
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
                hanging += self.face.advance(self.text, index);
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
        for index in start..end {
            let byte = self.text.byte(index)?;
            if self.wrap && advance != 0.0 && self.text.boundary_before(index, byte) {
                opportunity = Some((index, advance));
            }
            let next = advance + self.face.advance(self.text, index);
            if byte != b' '
                && next > self.constraint
                && let Some((end, advance)) = opportunity
            {
                self.next = end;
                return Some(self.line(start, end, advance, true));
            }
            advance = next;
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
                advance -= self.face.advance(self.text, end);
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
        for (index, &byte) in text.bytes.iter().enumerate() {
            if key.style.soft_wrap && text.boundary_before(index, byte) {
                widest = widest.max(advance - spaces);
                advance = 0.0;
            }
            let width = face.advance(text, index);
            advance += width;
            spaces = if key.style.soft_wrap && byte == b' ' {
                spaces + width
            } else {
                0.0
            };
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

    pub(super) fn metrics(&self) -> Arc<ParagraphMetrics> {
        let (line_height, first_baseline) = self.face.vertical_metrics(self.style);
        let mut widest = 0.0_f32;
        let mut lines = Vec::with_capacity(1);
        let mut runs = Vec::with_capacity(1);
        let mut decorations = Vec::new();
        for (index, line) in self.lines().enumerate() {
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
            let mut pen = x;
            let glyphs = (line.start..line.end)
                .map(|index| {
                    let byte = self.text.bytes.get(index).copied().unwrap_or(ELLIPSIS);
                    let glyph = PositionedGlyph {
                        id: self.face.glyph_id(byte),
                        x: pen,
                        y: baseline,
                    };
                    pen += self.face.advance(self.text, index);
                    glyph
                })
                .collect();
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
            lines.into(),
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
    use crate::ParleyShaper;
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
                if matches!(text.as_str(), "ff" | "fi" | "fl") {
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
        ] {
            for align in [TextAlign::Left, TextAlign::Center, TextAlign::Right] {
                for overflow in [
                    TextOverflow::Visible,
                    TextOverflow::Clip,
                    TextOverflow::Ellipsis,
                ] {
                    for width in [1.0, 17.125, 28.0, 60.0, SINGLE_LINE_MAX] {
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
            "fi",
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
}
