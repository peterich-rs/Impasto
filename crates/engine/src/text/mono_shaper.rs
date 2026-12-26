use std::sync::Arc;

use super::shaper::*;

/// Test shaper. Each Unicode scalar advances `font_size * 0.5`. A line is one
/// font size tall, or `font_size * style.height` when the multiplier is set.
///
/// Hard breaks are `\n`, `\r`, and `\r\n`. Soft wrap keeps at least one cluster
/// on a line and prefers to break after whitespace. This is not a font metric.
/// The host measures with Skia SkParagraph.
#[derive(Debug, Default)]
pub struct MonoShaper {
    /// True between [`Shaper::begin_frame`] and [`Shaper::end_frame`].
    #[allow(
        dead_code,
        reason = "the bracket is observable only through layout timing"
    )]
    open: bool,
}

impl MonoShaper {
    pub fn new() -> Self {
        Self { open: false }
    }

    /// Source text of a paragraph the [`MonoShaper`] froze. Each glyph ID is
    /// one UTF-16 unit of the original text. `None` for any other shaper.
    #[doc(hidden)]
    pub fn text_of(shaped: &crate::scene::ShapedParagraph) -> Option<String> {
        let units: Vec<u16> = shaped
            .runs
            .iter()
            .flat_map(|run| run.glyphs.iter().map(|glyph| glyph.id))
            .collect();
        if shaped.runs.iter().any(|run| run.face.0 != 0) {
            return None;
        }
        String::from_utf16(&units).ok()
    }
}

impl Shaper for MonoShaper {
    fn begin_frame(&mut self) {
        self.open = true;
    }

    fn end_frame(&mut self) {
        self.open = false;
    }

    fn metrics(&mut self, key: &MetricsKey) -> Arc<ParagraphMetrics> {
        let laid = layout_key(key);
        let baseline = laid.lines.first().map_or(0.0, |line| line.baseline);
        let shaped = (!key.text.is_empty()).then(|| {
            let glyphs: Vec<_> = key
                .text
                .encode_utf16()
                .map(|id| crate::scene::PositionedGlyph {
                    id,
                    x: 0.0,
                    y: baseline,
                })
                .collect();
            Arc::new(crate::scene::ShapedParagraph {
                id: crate::scene::ShapedParagraph::next_id(),
                size: [laid.size.width, laid.size.height],
                ink_bounds: crate::scene::PaintBounds::from_rect([
                    0.0,
                    0.0,
                    laid.size.width,
                    laid.size.height,
                ]),
                runs: Box::new([crate::scene::ShapedRun {
                    face: Arc::new(crate::scene::FontFaceId(0)),
                    font_size: f32::from_bits(key.font_size),
                    normalized_coords: Box::new([]),
                    embolden: false,
                    skew_degrees: None,
                    span_index: None,
                    span_bounds: [0.0, 0.0, laid.size.width, laid.size.height],
                    glyphs: glyphs.into(),
                }]),
                decorations: Box::new([]),
            })
        });
        let single_unwrapped = mono_single_unwrapped(key, &laid.lines);
        let mut metrics = match shaped {
            Some(shaped) => {
                ParagraphMetrics::shaped(laid.size, Arc::from(laid.lines), baseline, shaped)
            }
            None => ParagraphMetrics::with_baseline(laid.size, Arc::from(laid.lines), baseline),
        };
        metrics.inline_placements = laid.inline_placements.into();
        metrics.single_unwrapped = single_unwrapped;
        Arc::new(metrics)
    }

    fn measure_size(&mut self, key: &MetricsKey) -> (TextSize, f32) {
        let (size, baseline, _) = self.measure_size_probe(key);
        (size, baseline)
    }

    fn measure_size_probe(&mut self, key: &MetricsKey) -> (TextSize, f32, bool) {
        let font_size = f32::from_bits(key.font_size);
        let max_width = f32::from_bits(key.max_width);
        if key.inline_boxes.is_empty()
            && !key.text.is_empty()
            && font_size.is_finite()
            && font_size > 0.0
            && max_width > 0.0
            && let Some(width) = mono_single_line_width(&key.text, font_size)
            && width <= max_width
        {
            return (
                TextSize {
                    width,
                    height: line_height(font_size, &key.style),
                },
                font_size * 0.8,
                true,
            );
        }
        let laid = layout_key(key);
        let single_unwrapped = mono_single_unwrapped(key, &laid.lines);
        (
            laid.size,
            laid.lines.first().map_or(0.0, |line| line.baseline),
            single_unwrapped,
        )
    }

    fn measure_min_content(&mut self, key: &MetricsKey) -> (f32, TextSize, f32) {
        let width = self.intrinsic_width(key);
        let (size, baseline) = self.measure_size(key);
        (width, size, baseline)
    }

    fn measure_min_content_probe(&mut self, key: &MetricsKey) -> (f32, TextSize, f32, bool) {
        let width = self.intrinsic_width(key);
        let (size, baseline, single_unwrapped) = self.measure_size_probe(key);
        (width, size, baseline, single_unwrapped)
    }

    fn intrinsic_width(&mut self, key: &MetricsKey) -> f32 {
        if key.inline_boxes.is_empty() {
            return self.min_content_width(&key.text, f32::from_bits(key.font_size));
        }
        let layout = layout_key(key);
        let mut widest = 0.0_f32;
        let mut word = 0.0_f32;
        for cluster in layout.clusters {
            if cluster.space || cluster.newline {
                widest = widest.max(word);
                word = 0.0;
            } else {
                word += cluster.advance;
            }
        }
        widest.max(word)
    }

    /// Monospace: the widest word is its cluster count times half the font
    /// size, and no metrics lookup is needed.
    fn min_content_width(&mut self, utf8: &str, font_size: f32) -> f32 {
        let widest = utf8
            .split_whitespace()
            .map(|word| crate::text::grapheme_count(word) as f32 * font_size * 0.5)
            .fold(0.0_f32, f32::max);
        widest.max(font_size * 0.5)
    }

    fn caret_at_unit(&mut self, key: &MetricsKey, unit: u32, affinity: Affinity) -> Caret {
        let laid = layout_key(key);
        caret_for_unit(&laid, unit, affinity, f32::from_bits(key.font_size))
    }

    fn caret_at_point(&mut self, key: &MetricsKey, x: f32, y: f32) -> Caret {
        let laid = layout_key(key);
        caret_at_point(&laid, x, y, f32::from_bits(key.font_size))
    }

    fn word_range(&mut self, key: &MetricsKey, unit: u32) -> (u32, u32) {
        whitespace_word(&key.text, unit)
    }

    fn canvas_metrics(
        &mut self,
        text: &str,
        style: &crate::scene::TextStyle,
        font_size: f32,
    ) -> Option<CanvasMetrics> {
        let _ = style.slant;
        let size = if font_size.is_finite() {
            font_size.max(0.0)
        } else {
            0.0
        };
        let width = text.chars().count() as f32 * size * 0.5;
        Some(CanvasMetrics {
            width,
            ascent: size * 0.8,
            descent: size * 0.2,
        })
    }
}

/// A fitting line only needs the same cluster advances that `wrap_lines` sums.
fn mono_single_unwrapped(key: &MetricsKey, lines: &[TextLine]) -> bool {
    if !key.inline_boxes.is_empty() || lines.len() > 1 {
        return false;
    }
    let total_utf16 = crate::text::utf16_len(&key.text);
    let max_width = f32::from_bits(key.max_width);
    lines.first().is_none_or(|line| {
        !line.hard_break
            && line.end_with_break >= total_utf16
            && (key.style.overflow != crate::scene::TextOverflow::Clip || line.w <= max_width)
    })
}

fn mono_single_line_width(text: &str, font_size: f32) -> Option<f32> {
    let step = font_size * 0.5;
    let mut width = 0.0;
    let mut cluster = 0.0;
    for ch in text.chars() {
        if matches!(ch, '\r' | '\n') {
            return None;
        }
        if is_mark(ch) {
            cluster += step;
        } else {
            width += cluster;
            cluster = step;
        }
    }
    Some(width + cluster)
}

fn layout_key(key: &MetricsKey) -> MonoLayout {
    layout_mono(
        &key.text,
        f32::from_bits(key.font_size),
        f32::from_bits(key.max_width),
        &key.style,
        &key.inline_boxes,
    )
}

#[derive(Clone, Copy)]
struct Cluster {
    start: u32,
    end: u32,
    advance: f32,
    newline: bool,
    space: bool,
}

struct MonoLayout {
    lines: Vec<TextLine>,
    inline_placements: Vec<InlinePlacement>,
    clusters: Vec<Cluster>,
    size: TextSize,
}

/// Word around `unit`. Whitespace is its own empty range at that offset.
fn layout_mono(
    text: &str,
    font_size: f32,
    max_width: f32,
    style: &crate::scene::TextStyle,
    inline_boxes: &[InlineBoxKey],
) -> MonoLayout {
    let line_height = line_height(font_size, style);
    if font_size <= 0.0 || max_width <= 0.0 || text.is_empty() {
        return MonoLayout {
            lines: Vec::new(),
            inline_placements: Vec::new(),
            clusters: Vec::new(),
            size: TextSize {
                width: 0.0,
                height: 0.0,
            },
        };
    }
    let mut clusters = clusters_of(text, font_size);
    let inline: Vec<_> = inline_boxes
        .iter()
        .filter_map(|item| {
            let prefix = text.get(..item.byte_index)?;
            let unit = crate::text::utf16_len(prefix);
            let index = clusters
                .binary_search_by_key(&unit, |cluster| cluster.start)
                .ok()?;
            clusters[index].advance = f32::from_bits(item.width_bits);
            Some((unit, item))
        })
        .collect();
    let mut lines = wrap_lines(&clusters, max_width, line_height, style);
    apply_ellipsis(&mut lines, &clusters, font_size, max_width, style);
    align_lines(&mut lines, max_width, style);
    let mut height = 0.0;
    let mut inline_placements = Vec::with_capacity(inline.len());
    for line in &mut lines {
        let mut ascent = font_size * 0.8;
        let mut descent = (line_height - ascent).max(0.0);
        let on_line = || {
            inline
                .iter()
                .filter(|(unit, _)| (line.start..line.end).contains(unit))
        };
        for (_, item) in on_line() {
            let h = f32::from_bits(item.height_bits);
            let baseline = item.baseline_bits.map_or(h, f32::from_bits);
            ascent = ascent.max(baseline);
            descent = descent.max(h - baseline);
        }
        for &(unit, item) in on_line() {
            let w = f32::from_bits(item.width_bits);
            let h = f32::from_bits(item.height_bits);
            let advance: f32 = line_clusters(&clusters, line)
                .take_while(|cluster| cluster.start < unit)
                .map(|cluster| cluster.advance)
                .sum();
            let y = match item.align {
                InlineAlign::Top => 0.0,
                InlineAlign::Bottom => ascent + descent - h,
                InlineAlign::Middle => (ascent + descent - h) * 0.5,
                InlineAlign::TextTop => ascent - font_size * 0.8,
                InlineAlign::TextBottom => ascent + font_size * 0.2 - h,
                InlineAlign::Baseline => ascent - item.baseline_bits.map_or(h, f32::from_bits),
            };
            inline_placements.push(InlinePlacement {
                id: item.id,
                x: line.x + advance,
                y: height + y,
                w,
                h,
                hidden: false,
            });
        }
        line.y = height;
        line.h = if inline_boxes.is_empty() {
            line_height
        } else {
            ascent + descent
        };
        line.baseline = ascent;
        height += line.h;
    }
    let widest = lines.iter().map(|line| line.w).fold(0.0, f32::max);
    let width = match style.overflow {
        crate::scene::TextOverflow::Visible => widest,
        _ if clusters.len() == 1 && widest > max_width => widest,
        _ => widest.min(max_width),
    };
    MonoLayout {
        lines,
        inline_placements,
        clusters,
        size: TextSize { width, height },
    }
}

fn line_height(font_size: f32, style: &crate::scene::TextStyle) -> f32 {
    // The mono font's own line box is one em. SkParagraph applies the line height
    // itself, so this multiplier is only for the test shaper.
    resolved_line_height(style, font_size, font_size)
}

fn clusters_of(text: &str, font_size: f32) -> Vec<Cluster> {
    let step = font_size * 0.5;
    let mut clusters = Vec::new();
    let mut chars = text.chars().peekable();
    let mut unit = 0u32;
    while let Some(ch) = chars.next() {
        if ch == '\r' || ch == '\n' {
            let mut end = unit + crate::cast::u32_from_usize(ch.len_utf16());
            if ch == '\r' && chars.peek() == Some(&'\n') {
                let next = chars.next().unwrap_or('\n');
                end += crate::cast::u32_from_usize(next.len_utf16());
            }
            clusters.push(Cluster {
                start: unit,
                end,
                advance: 0.0,
                newline: true,
                space: false,
            });
            unit = end;
            continue;
        }
        let mut end = unit + crate::cast::u32_from_usize(ch.len_utf16());
        let mut advance = step;
        let space = ch.is_whitespace();
        while let Some(next) = chars.peek().copied() {
            if next == '\n' || next == '\r' || !is_mark(next) {
                break;
            }
            chars.next();
            end += crate::cast::u32_from_usize(next.len_utf16());
            advance += step;
        }
        clusters.push(Cluster {
            start: unit,
            end,
            advance,
            newline: false,
            space,
        });
        unit = end;
    }
    clusters
}

fn is_mark(ch: char) -> bool {
    matches!(
        ch,
        '\u{0300}'..='\u{036F}'
            | '\u{1AB0}'..='\u{1AFF}'
            | '\u{1DC0}'..='\u{1DFF}'
            | '\u{20D0}'..='\u{20FF}'
            | '\u{FE20}'..='\u{FE2F}'
    )
}

fn wrap_lines(
    clusters: &[Cluster],
    max_width: f32,
    line_height: f32,
    style: &crate::scene::TextStyle,
) -> Vec<TextLine> {
    let mut lines = Vec::new();
    let mut index = 0usize;
    while index < clusters.len() {
        let mut width = 0.0f32;
        let mut last_space: Option<usize> = None;
        let mut cursor = index;
        let mut hard = false;
        while cursor < clusters.len() {
            let cluster = &clusters[cursor];
            if cluster.newline {
                hard = true;
                break;
            }
            let overflow = width + cluster.advance > max_width + f32::EPSILON;
            if style.soft_wrap && overflow && cursor > index {
                break;
            }
            width += cluster.advance;
            if cluster.space {
                last_space = Some(cursor);
            }
            cursor += 1;
        }
        if hard {
            push_line(&mut lines, clusters, index, cursor, line_height, true);
            index = cursor + 1;
            if index == clusters.len() {
                push_line(&mut lines, clusters, index, index, line_height, false);
            }
            continue;
        }
        if style.soft_wrap && cursor < clusters.len() && cursor > index {
            if let Some(space) = last_space.filter(|slot| slot + 1 < cursor) {
                push_line(&mut lines, clusters, index, space + 1, line_height, false);
                index = space + 1;
            } else {
                push_line(&mut lines, clusters, index, cursor, line_height, false);
                index = cursor;
            }
            continue;
        }
        push_line(&mut lines, clusters, index, cursor, line_height, false);
        index = cursor.max(index + 1);
    }
    lines
}

fn push_line(
    lines: &mut Vec<TextLine>,
    clusters: &[Cluster],
    from: usize,
    to: usize,
    line_height: f32,
    hard_break: bool,
) {
    let start = if from < clusters.len() {
        clusters[from].start
    } else {
        clusters.last().map(|cluster| cluster.end).unwrap_or(0)
    };
    let (end, end_with_break, width) = if hard_break {
        let newline = &clusters[to];
        let width = clusters
            .get(from..to)
            .unwrap_or(&[])
            .iter()
            .map(|cluster| cluster.advance)
            .sum();
        (newline.start, newline.end, width)
    } else {
        let content = clusters.get(from..to).unwrap_or(&[]);
        let end = content.last().map(|cluster| cluster.end).unwrap_or(start);
        let width = content.iter().map(|cluster| cluster.advance).sum();
        (end, end, width)
    };
    lines.push(TextLine {
        start,
        end,
        end_with_break,
        x: 0.0,
        y: lines.len() as f32 * line_height,
        w: width,
        h: line_height,
        hard_break,
        baseline: 0.0,
    });
}

fn apply_ellipsis(
    lines: &mut Vec<TextLine>,
    clusters: &[Cluster],
    font_size: f32,
    max_width: f32,
    style: &crate::scene::TextStyle,
) {
    if lines.is_empty() || style.overflow == crate::scene::TextOverflow::Visible {
        return;
    }
    let limit = style
        .max_lines
        .filter(|max| *max > 0)
        .map(|max| max as usize)
        .unwrap_or(lines.len());
    let mut hidden = false;
    if lines.len() > limit {
        lines.truncate(limit);
        hidden = true;
    }
    if style.overflow != crate::scene::TextOverflow::Ellipsis {
        return;
    }
    let Some(mark) = style.ellipsis_str() else {
        return;
    };
    let Some(last) = lines.last_mut() else {
        return;
    };
    if !hidden && last.w <= max_width + f32::EPSILON {
        return;
    }
    let tail = mark.chars().count() as f32 * font_size * 0.5;
    let budget = (max_width - tail).max(0.0);
    let owned: Vec<Cluster> = clusters
        .iter()
        .copied()
        .filter(|cluster| {
            cluster.start >= last.start && cluster.start < last.end && !cluster.newline
        })
        .collect();
    let mut kept = last.w;
    let mut end = last.end;
    for cluster in owned.iter().rev() {
        if kept <= budget + f32::EPSILON {
            break;
        }
        kept -= cluster.advance;
        end = cluster.start;
    }
    last.end = end;
    last.end_with_break = end;
    last.hard_break = false;
    last.w = kept.max(0.0) + tail;
}

fn align_lines(lines: &mut [TextLine], max_width: f32, style: &crate::scene::TextStyle) {
    for line in lines.iter_mut() {
        let extra = (max_width - line.w).max(0.0);
        let left = match style.align {
            crate::scene::TextAlign::Left => 0.0,
            crate::scene::TextAlign::Right => extra,
            crate::scene::TextAlign::Center => extra * 0.5,
        };
        line.x = if style.direction_rtl && style.align != crate::scene::TextAlign::Center {
            extra - left
        } else {
            left
        };
    }
}

fn caret_at_point(laid: &MonoLayout, x: f32, y: f32, font_size: f32) -> Caret {
    if laid.lines.is_empty() {
        return empty_caret(font_size, Affinity::Downstream);
    }
    let index = laid
        .lines
        .iter()
        .position(|line| y < line.y + line.h)
        .unwrap_or(laid.lines.len() - 1);
    let line = &laid.lines[index];
    let mut cursor = line.x;
    let mut unit = line.start;
    for cluster in line_clusters(&laid.clusters, line) {
        let mid = cursor + cluster.advance * 0.5;
        if x < mid {
            return caret_box(unit, cursor, line, Affinity::Downstream);
        }
        cursor += cluster.advance;
        unit = cluster.end;
    }
    caret_box(line.end, cursor, line, Affinity::Downstream)
}

fn caret_for_unit(laid: &MonoLayout, unit: u32, affinity: Affinity, font_size: f32) -> Caret {
    if laid.lines.is_empty() {
        return empty_caret(font_size, affinity);
    }
    let end = laid
        .lines
        .last()
        .map(|line| line.end_with_break)
        .unwrap_or(0);
    let unit = unit.min(end);
    if affinity == Affinity::Upstream
        && let Some((index, _)) = laid
            .lines
            .iter()
            .enumerate()
            .find(|(_, line)| line.start == unit)
        && index > 0
        && !laid.lines[index - 1].hard_break
    {
        let prev = &laid.lines[index - 1];
        return caret_box(unit, prev.x + prev.w, prev, Affinity::Upstream);
    }
    // `lines` is non-empty: the empty layout returned above.
    let Some(line) = laid
        .lines
        .iter()
        .find(|line| unit < line.end_with_break)
        .or(laid.lines.last())
    else {
        return empty_caret(font_size, affinity);
    };
    let mut cursor = line.x;
    for cluster in line_clusters(&laid.clusters, line) {
        if unit <= cluster.start {
            break;
        }
        cursor += cluster.advance;
        if unit < cluster.end {
            break;
        }
    }
    caret_box(unit, cursor, line, affinity)
}

fn line_clusters<'a>(
    clusters: &'a [Cluster],
    line: &TextLine,
) -> impl Iterator<Item = &'a Cluster> {
    clusters.iter().filter(move |cluster| {
        !cluster.newline && cluster.start >= line.start && cluster.start < line.end
    })
}

fn caret_box(unit: u32, x: f32, line: &TextLine, affinity: Affinity) -> Caret {
    Caret {
        unit,
        x,
        y: line.y,
        w: 1.0,
        h: line.h,
        affinity,
    }
}

fn empty_caret(font_size: f32, affinity: Affinity) -> Caret {
    Caret {
        unit: 0,
        x: 0.0,
        y: 0.0,
        w: 1.0,
        h: font_size.max(0.0),
        affinity,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(
        text: &str,
        font_size: f32,
        max_width: f32,
        style: crate::scene::TextStyle,
    ) -> MetricsKey {
        metrics_key(Arc::from(text), Arc::new(style), &[], font_size, max_width)
    }

    fn style_ellipsis(max_lines: u32) -> crate::scene::TextStyle {
        crate::scene::TextStyle {
            max_lines: Some(max_lines),
            overflow: crate::scene::TextOverflow::Ellipsis,
            ..crate::scene::TextStyle::default()
        }
    }

    #[test]
    fn mono_measurement_matches_the_painted_geometry() {
        let mut shaper = MonoShaper::new();
        for text in ["action label · 4", "a\u{301}\u{302} b🙂", "abc\r\ndef", ""] {
            for width in [0.0, 20.0, SINGLE_LINE_MAX] {
                let key = key(text, 13.37, width, style_ellipsis(2));
                let (size, baseline) = shaper.measure_size(&key);
                let painted = shaper.metrics(&key);
                assert_eq!(size, painted.size, "{text:?} at {width}");
                assert_eq!(baseline, painted.first_baseline(), "{text:?} at {width}");
            }
        }
    }

    #[test]
    fn hard_break_puts_the_caret_on_the_next_line() {
        let mut shaper = MonoShaper::new();
        let shaped = key("a\nb", 16.0, 100.0, crate::scene::TextStyle::default());
        let metrics = shaper.metrics(&shaped);
        let lines = &metrics.lines;
        assert_eq!(lines.len(), 2);
        assert!(lines[0].hard_break);
        assert_eq!(lines[1].start, 2);
        let caret = shaper.caret_at_unit(&shaped, 2, Affinity::Downstream);
        assert!((caret.y - 16.0).abs() < 0.1, "y {}", caret.y);
        assert!((caret.x - 0.0).abs() < 0.1);
    }

    #[test]
    fn soft_wrap_affinity_distinguishes_the_line_edges() {
        let mut shaper = MonoShaper::new();
        // Advance is 8. Width 20 keeps two scalars on the first line.
        let shaped = key("abcd", 16.0, 20.0, crate::scene::TextStyle::default());
        let metrics = shaper.metrics(&shaped);
        let lines = &metrics.lines;
        assert_eq!(lines.len(), 2);
        assert!(!lines[0].hard_break);
        assert_eq!(lines[1].start, 2);
        let down = shaper.caret_at_unit(&shaped, 2, Affinity::Downstream);
        let up = shaper.caret_at_unit(&shaped, 2, Affinity::Upstream);
        assert!((down.y - 16.0).abs() < 0.1, "down {}", down.y);
        assert!((up.y - 0.0).abs() < 0.1, "up {}", up.y);
        assert!(up.x > down.x);
    }

    #[test]
    fn ellipsis_drops_the_second_line_and_reserves_the_mark() {
        let mut shaper = MonoShaper::new();
        let shaped = key("abcdef", 16.0, 40.0, style_ellipsis(1));
        let size = shaper.metrics(&shaped).size;
        assert!((size.height - 16.0).abs() < 0.1, "h {}", size.height);
        assert!(size.width <= 40.0 + 0.1, "w {}", size.width);
        let metrics = shaper.metrics(&shaped);
        let lines = &metrics.lines;
        assert_eq!(lines.len(), 1);
        assert!(lines[0].end < 6);
    }

    #[test]
    fn a_disabled_soft_wrap_keeps_one_wide_line() {
        let mut shaper = MonoShaper::new();
        let style = crate::scene::TextStyle {
            soft_wrap: false,
            overflow: crate::scene::TextOverflow::Visible,
            ..crate::scene::TextStyle::default()
        };
        let size = shaper.metrics(&key("abcdef", 16.0, 20.0, style)).size;
        assert!((size.width - 48.0).abs() < 0.1, "w {}", size.width);
        assert!((size.height - 16.0).abs() < 0.1, "h {}", size.height);
    }

    #[test]
    fn a_color_free_key_keeps_metrics_and_freezes_glyphs() {
        let mut shaper = MonoShaper::new();
        let metrics = key("Hi", 16.0, 100.0, crate::scene::TextStyle::default());
        let before = shaper.metrics(&metrics);
        let shaped = before
            .shaped
            .as_ref()
            .expect("non-empty text freezes glyphs");
        assert!(!shaped.runs.is_empty());
        assert_eq!(shaped.size[0], before.size.width);
        assert_eq!(before.size, shaper.metrics(&metrics).size);
        let empty = shaper.metrics(&key("", 16.0, 100.0, crate::scene::TextStyle::default()));
        assert!(empty.shaped.is_none());
    }

    #[test]
    fn mono_shaper_reports_no_canvas_glyphs() {
        let mut shaper = MonoShaper::new();
        let style = crate::scene::TextStyle::default();
        let layout = shaper
            .shape_canvas("Hi", &style, 16.0)
            .expect("mono measures canvas text");
        assert_eq!(layout.metrics.width, 16.0);
        assert!(layout.shaped.is_none());
    }
}
