use std::collections::BTreeMap;

use impasto::{Bytes, ImpastoType};
use serde_json::{Value, json};

use crate::analyzer::{
    flamegraph, gantt,
    treemap::{self, Rect},
};
use crate::store::{Recording, frames, network};
use crate::types::{DetailField, fields, matches, number};

#[derive(ImpastoType)]
pub struct RectBucket {
    pub color: u16,
    pub style: u16,
    pub rects: Bytes,
}

#[derive(ImpastoType)]
pub struct LineBucket {
    pub color: u16,
    pub width: f64,
    pub dashed: bool,
    pub fill_area: bool,
    pub points: Bytes,
}

#[derive(ImpastoType)]
pub struct CanvasLabel {
    pub x: f64,
    pub y: f64,
    pub max_width: f64,
    pub color: u16,
    pub align: u16,
    pub kind: u16,
    pub text: String,
}

#[derive(Clone, Copy, ImpastoType)]
pub struct HitRect {
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
}

#[derive(Default, ImpastoType)]
pub struct ProjectedCanvas {
    pub rect_buckets: Vec<RectBucket>,
    pub polylines: Vec<LineBucket>,
    pub segments: Vec<LineBucket>,
    pub labels: Vec<CanvasLabel>,
    pub min_x: f64,
    pub max_x: f64,
    pub max_y: f64,
}

#[derive(ImpastoType)]
pub struct Hit {
    pub id: String,
    pub name: String,
    pub detail: String,
    pub path: Vec<String>,
    pub fields: Vec<DetailField>,
    pub highlight: Option<HitRect>,
}

/// Covers all indexed canvas palette bands (`0..=85`) defined in `src/theme/tokens.ts`.
const FAST_COLOR_BUCKETS: usize = 96;

struct Plot {
    width: f64,
    height: f64,
    rects: [Vec<u8>; FAST_COLOR_BUCKETS],
    styled_rects: BTreeMap<(u16, u16), Vec<u8>>,
    canvas: ProjectedCanvas,
}

impl Plot {
    fn new(width: f64, height: f64) -> Self {
        Self {
            width: dimension(width),
            height: dimension(height),
            rects: [const { Vec::new() }; FAST_COLOR_BUCKETS],
            styled_rects: BTreeMap::new(),
            canvas: ProjectedCanvas::default(),
        }
    }

    fn rect(&mut self, color: u16, rect: Rect) {
        self.rect_styled(color, 0, rect);
    }

    fn rect_styled(&mut self, color: u16, style: u16, rect: Rect) {
        let x = rect.x.clamp(0., self.width);
        let y = rect.y.clamp(0., self.height);
        let w = (rect.x + rect.w).clamp(0., self.width) - x;
        let h = (rect.y + rect.h).clamp(0., self.height) - y;
        if w > 0. && h > 0. {
            let bucket = if style == 0 && usize::from(color) < FAST_COLOR_BUCKETS {
                &mut self.rects[usize::from(color)]
            } else {
                self.styled_rects.entry((style, color)).or_default()
            };
            bucket.extend_from_slice(&x.to_le_bytes());
            bucket.extend_from_slice(&y.to_le_bytes());
            bucket.extend_from_slice(&w.to_le_bytes());
            bucket.extend_from_slice(&h.to_le_bytes());
        }
    }

    fn line(
        &mut self,
        color: u16,
        points: impl IntoIterator<Item = (f64, f64)>,
        dashed: bool,
        segments: bool,
    ) {
        self.line_ex(color, points, dashed, segments, false);
    }

    fn line_ex(
        &mut self,
        color: u16,
        points: impl IntoIterator<Item = (f64, f64)>,
        dashed: bool,
        segments: bool,
        fill_area: bool,
    ) {
        let points = points
            .into_iter()
            .flat_map(|(x, y)| {
                [x.clamp(0., self.width), y.clamp(0., self.height)]
                    .into_iter()
                    .flat_map(f64::to_le_bytes)
            })
            .collect();
        let bucket = LineBucket {
            color,
            width: 1.,
            dashed,
            fill_area,
            points: Bytes(points),
        };
        if segments {
            self.canvas.segments.push(bucket);
        } else {
            self.canvas.polylines.push(bucket);
        }
    }

    fn label(&mut self, text: impl Into<String>, x: f64, y: f64, max_width: f64) {
        self.label_ex(text, x, y, max_width, 85, 0, 0);
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "label placement bundles coordinates, alignment, color, and contrast kind"
    )]
    fn label_ex(
        &mut self,
        text: impl Into<String>,
        x: f64,
        y: f64,
        max_width: f64,
        color: u16,
        align: u16,
        kind: u16,
    ) {
        if self.canvas.labels.len() < 320
            && max_width >= 10.
            && y >= 0.
            && y <= self.height
            && x >= 0.
            && x <= self.width
        {
            let clamped = if align == 2 {
                max_width.min(x)
            } else {
                max_width.min(self.width - x)
            };
            self.canvas.labels.push(CanvasLabel {
                x,
                y,
                max_width: clamped,
                color,
                align,
                kind,
                text: text.into(),
            });
        }
    }

    fn finish(mut self) -> ProjectedCanvas {
        self.canvas.rect_buckets = self
            .rects
            .into_iter()
            .enumerate()
            .filter(|(_, rects)| !rects.is_empty())
            .map(|(color, rects)| RectBucket {
                color: color as u16,
                style: 0,
                rects: Bytes(rects),
            })
            .chain(
                self.styled_rects
                    .into_iter()
                    .map(|((style, color), rects)| RectBucket {
                        color,
                        style,
                        rects: Bytes(rects),
                    }),
            )
            .collect();
        self.canvas
    }
}

pub(crate) fn dimension(value: f64) -> f64 {
    if value.is_finite() {
        value.clamp(0., 16_384.)
    } else {
        0.
    }
}

fn span(start: f64, end: f64, available: f64) -> (f64, f64) {
    let start = if start.is_finite() { start.max(0.) } else { 0. };
    let end = if end.is_finite() && end > start {
        end
    } else {
        available.max(start + 0.01)
    };
    (start, end)
}

fn frame_window_bounds(data: &Recording, start: u32, visible: u32) -> (usize, usize) {
    let entries = data.frames.entries();
    let start = (start as usize).min(entries.len());
    let end = start
        .saturating_add(visible.clamp(1, 2400) as usize)
        .min(entries.len());
    (start, end)
}

pub(crate) fn frame_strip(
    data: &Recording,
    width: f64,
    height: f64,
    start: u32,
    visible: u32,
    problem: Option<&str>,
) -> ProjectedCanvas {
    let mut plot = Plot::new(width, height);
    let pitch = plot.width / f64::from(visible.clamp(1, 2400));
    let fallback_budget = data.frame_budget();
    let entries = data.frames.entries();
    let (win_start, win_end) = frame_window_bounds(data, start, visible);
    let maximum = (win_start..win_end)
        .filter_map(|idx| entries.get(idx))
        .map(|frame| {
            frames::stage_duration(frame).max(frames::effective_budget(frame, fallback_budget))
        })
        .fold(1_f64, f64::max)
        * 1.12;
    let height = (plot.height - 14.).max(0.);
    let scale = height / maximum;
    let label_step = ((80. / pitch).ceil() as u64).max(1);
    for (column, idx) in (win_start..win_end).enumerate() {
        let Some(frame) = entries.get(idx) else {
            continue;
        };
        let x = column as f64 * pitch;
        let w = (pitch - 1.).max(pitch * 0.6);
        let bottom = height;
        let flags = frames::stage_flags(frame, fallback_budget);
        let mut bar = |x, w, parts: &[(u16, f64)], over| {
            let mut y = bottom;
            for &(color, duration) in parts {
                let h = (duration * scale).max(0.);
                y -= h;
                plot.rect(color, Rect { x, y, w, h });
            }
            if over {
                plot.rect(
                    7,
                    Rect {
                        x,
                        y: y - 3.,
                        w,
                        h: 3.,
                    },
                );
            }
        };
        if frame.timing.compositor_only {
            bar(x, w, &[(6, frames::stage_duration(frame))], flags.any());
        } else {
            let split = frames::is_split(frame);
            let gpu = frames::gpu_duration(frame);
            let (sub_w, gap) = strip_halves(w);
            let [script, layout, record, other_ui] = gantt::ui_totals(frame);
            let ui = frames::ui_duration(frame);
            if split {
                bar(
                    x,
                    sub_w,
                    &[(0, script), (1, layout), (2, record), (3, other_ui)],
                    flags.ui,
                );
                let raster_x = x + sub_w + gap;
                if gpu > 0. {
                    let gpu_w = sub_w * 0.4;
                    let raster_w = sub_w - gpu_w;
                    bar(
                        raster_x,
                        raster_w,
                        &[(4, frame.timing.raster_ms)],
                        flags.raster,
                    );
                    bar(raster_x + raster_w, gpu_w, &[(5, gpu)], flags.gpu);
                } else {
                    bar(
                        raster_x,
                        sub_w,
                        &[(4, frame.timing.raster_ms)],
                        flags.raster || flags.gpu,
                    );
                }
            } else {
                let cpu_w = if gpu > 0. { sub_w } else { w };
                let other_cpu =
                    other_ui + (frames::cpu_duration(frame) - ui - frame.timing.raster_ms).max(0.);
                bar(
                    x,
                    cpu_w,
                    &[
                        (0, script),
                        (1, layout),
                        (2, record),
                        (3, other_cpu),
                        (4, frame.timing.raster_ms),
                    ],
                    flags.ui || flags.raster,
                );
                if gpu > 0. {
                    bar(x + sub_w + gap, sub_w, &[(5, gpu)], flags.gpu);
                }
            }
        }
        if frames::failed_or_skipped(frame) {
            let h = bottom.min(4.);
            plot.rect(
                7,
                Rect {
                    x,
                    y: bottom - h,
                    w,
                    h,
                },
            );
        }
        if problem.is_some_and(|kind| gantt::matches_problem(frame, fallback_budget, kind)) {
            plot.rect(
                84,
                Rect {
                    x,
                    y: bottom + 1.,
                    w,
                    h: 2.,
                },
            );
        }
        if pitch >= 5. && frame.id % label_step == 0 {
            plot.label(format!("#{}", frame.id), x + 2., bottom + 7., 72.);
        }
    }
    if let Some(budget) = win_end
        .checked_sub(1)
        .and_then(|idx| entries.get(idx))
        .map(|frame| frames::effective_budget(frame, fallback_budget))
        .filter(|budget| *budget > 0.)
    {
        let y = height - budget * scale;
        plot.line(81, [(0., y), (plot.width, y)], true, true);
        plot.label_ex(
            format!("{budget:.1} ms"),
            plot.width - 4.,
            (y - 7.).max(8.),
            64.,
            81,
            2,
            2,
        );
    }
    plot.canvas.max_y = maximum;
    plot.finish()
}

fn strip_halves(width: f64) -> (f64, f64) {
    let gap = 1_f64.min(width * 0.55);
    ((width - gap) * 0.5, gap)
}

pub(crate) fn hit_frame_strip(
    data: &Recording,
    x: f64,
    width: f64,
    start: u32,
    visible: u32,
) -> Option<Hit> {
    let width = dimension(width);
    if !(0.0..width).contains(&x) {
        return None;
    }
    let column = (x / width * f64::from(visible.clamp(1, 2400))) as usize;
    let (win_start, win_end) = frame_window_bounds(data, start, visible);
    let idx = win_start.checked_add(column)?;
    let frame = (idx < win_end)
        .then(|| data.frames.entries().get(idx))
        .flatten()?;
    let fallback_budget = data.frame_budget();
    let mut detail = format!(
        "UI {:.1} · Raster {:.1} · GPU {:.1} · E2E {:.1} / {:.1} ms · {}",
        frames::ui_duration(frame),
        frame.timing.raster_ms,
        frames::gpu_duration(frame),
        frame.timing.e2e_ms,
        frames::effective_budget(frame, fallback_budget),
        frame.timing.trigger,
    );
    let dropped = frames::dropped_vsyncs(frame, fallback_budget);
    if dropped > 0 {
        detail.push_str(&format!(" · +{dropped} dropped"));
    }
    let pitch = width / f64::from(visible.clamp(1, 2400));
    let bar_x = column as f64 * pitch;
    let bar_w = (pitch - 1.).max(pitch * 0.6);
    Some(Hit {
        id: frame.id.to_string(),
        name: format!("Frame #{}", frame.id),
        detail,
        path: Vec::new(),
        fields: Vec::new(),
        highlight: Some(HitRect {
            x: bar_x,
            y: 0.,
            w: bar_w,
            h: 96.,
        }),
    })
}

#[derive(Clone, Copy)]
pub(crate) struct Viewport {
    pub width: f64,
    pub height: f64,
    pub start: f64,
    pub end: f64,
}

const GANTT_HEAD: f64 = 92.;

fn gantt_rect(
    bar: &gantt::Bar,
    lane_height: f64,
    levels: usize,
    viewport: Viewport,
) -> Option<Rect> {
    let x_scale = (viewport.width - GANTT_HEAD - 4.).max(0.) / (viewport.end - viewport.start);
    let right = viewport.width - 4.;
    let mut x = (GANTT_HEAD + (bar.start - viewport.start) * x_scale).max(GANTT_HEAD);
    let mut end = (GANTT_HEAD + (bar.start + bar.duration - viewport.start) * x_scale).min(right);
    if bar.duration == 0. && (viewport.start..=viewport.end).contains(&bar.start) {
        x = x.min(right - 2.).max(GANTT_HEAD);
        end = (x + 2.).min(right);
    }
    let depth = bar.depth as f64;
    let row = ((lane_height - 8.) / levels as f64).max(1.);
    let y = 20. + bar.lane as f64 * lane_height + depth * row;
    (end > x).then_some(Rect {
        x,
        y,
        w: (end - x).max(1.).min(viewport.width - x),
        h: (row - 2.).clamp(1., 18.),
    })
}

pub(crate) fn gantt(
    data: &Recording,
    id: u64,
    mut viewport: Viewport,
    hit: Option<(f64, f64)>,
) -> (ProjectedCanvas, Option<Hit>) {
    let mut plot = Plot::new(viewport.width, viewport.height);
    let Some(frame) = data.frame(id) else {
        return (plot.finish(), None);
    };
    let bars = gantt::bars_with_options(&frame, data.spans.get(&id), hit.is_some());
    viewport.width = plot.width;
    viewport.height = plot.height;
    (viewport.start, viewport.end) = span(
        viewport.start,
        viewport.end,
        bars.iter()
            .map(|bar| bar.start + bar.duration)
            .fold(frame.timing.budget_ms, f64::max),
    );
    let lane_height = ((viewport.height - 16.) / 5.).max(1.);
    let mut picked = None;
    let mut picked_depth = 0;
    let mut minor = BTreeMap::<(usize, i64), Rect>::new();
    for (index, label) in gantt::LANES.into_iter().enumerate() {
        let y = 16. + lane_height * index as f64;
        plot.line(80, [(0., y), (plot.width, y)], false, true);
        plot.label(label, 6., y + 12., GANTT_HEAD - 12.);
    }
    for tick in 0..=5 {
        let ratio = f64::from(tick) / 5.;
        let x = GANTT_HEAD + ratio * (plot.width - GANTT_HEAD - 4.).max(0.);
        plot.line(80, [(x, 16.), (x, plot.height)], false, true);
        plot.label(
            format!(
                "{:.2} ms",
                viewport.start + ratio * (viewport.end - viewport.start)
            ),
            x + 3.,
            8.,
            68.,
        );
    }
    let mut levels = [1; 5];
    for bar in &bars {
        levels[bar.lane] = levels[bar.lane].max(bar.depth + 1);
    }
    for bar in bars {
        let Some(rect) = gantt_rect(&bar, lane_height, levels[bar.lane], viewport) else {
            continue;
        };
        if hit.is_some_and(|(x, y)| rect.contains(x, y))
            && (picked.is_none() || bar.depth >= picked_depth)
        {
            picked_depth = bar.depth;
            picked = Some(Hit {
                id: bar.id,
                name: bar.label.clone(),
                detail: format!(
                    "{:.3} ms · {:.3}–{:.3} ms · {:.1}%",
                    bar.duration,
                    bar.start,
                    bar.start + bar.duration,
                    bar.duration * 100. / frame.timing.e2e_ms.max(frame.timing.ui_ms).max(0.001)
                ),
                fields: fields(&bar.fields),
                path: Vec::new(),
                highlight: Some(HitRect {
                    x: rect.x,
                    y: rect.y,
                    w: rect.w,
                    h: rect.h,
                }),
            });
        }
        if rect.w < 1.5 {
            minor.entry((bar.lane, rect.x as i64)).or_insert(rect);
        } else {
            plot.rect_styled(bar.color, 2, rect);
        }
        if rect.w >= 36. && rect.h >= 10. {
            plot.label_ex(
                bar.label,
                rect.x + 5.,
                rect.y + rect.h / 2.,
                rect.w - 10.,
                85,
                0,
                1,
            );
        }
    }
    for rect in minor.into_values() {
        plot.rect_styled(85, 3, rect);
    }
    plot.canvas.min_x = viewport.start;
    plot.canvas.max_x = viewport.end;
    (plot.finish(), picked)
}

pub(crate) fn flamegraph(
    tree: &flamegraph::Tree,
    viewport: Viewport,
    zoom: u32,
    search: &str,
    hit: Option<(f64, f64)>,
) -> (ProjectedCanvas, Option<Hit>) {
    let mut plot = Plot::new(viewport.width, viewport.height);
    let start = viewport.start.clamp(0., 0.999);
    let end = viewport.end.clamp(start + 0.001, 1.);
    let width = plot.width / (end - start);
    plot.canvas.min_x = start;
    plot.canvas.max_x = end;
    let query = search.to_lowercase();
    let mut selected = None;
    for block in tree.blocks(zoom, 0.75 / width.max(1.)) {
        let level = if zoom == 0 {
            block.depth.saturating_sub(1)
        } else {
            block.depth
        };
        let right = ((block.end - start) * width).min(plot.width);
        let left = ((block.start - start) * width).max(0.);
        if right <= left {
            continue;
        }
        let rect = Rect {
            x: left,
            y: f64::from(level) * 23. + 1.,
            w: (right - left - 1.).max(0.),
            h: 21.,
        };
        plot.canvas.max_y = plot.canvas.max_y.max(rect.y + rect.h);
        if rect.y >= plot.height {
            continue;
        }
        if hit.is_some_and(|(x, y)| rect.contains(x, y)) {
            selected = Some(Hit {
                id: block.id.to_string(),
                name: block.symbol.to_owned(),
                detail: format!("{} self · {} total samples", block.own, block.total),
                path: tree.path(block.id),
                fields: fields(
                    &json!({"symbol": block.symbol, "self_samples": block.own, "total_samples": block.total,
                    "self_percent_of_total": f64::from(block.own) / f64::from(block.total) * 100.}),
                ),
                highlight: Some(HitRect {
                    x: rect.x,
                    y: rect.y,
                    w: rect.w,
                    h: rect.h,
                }),
            });
        }
        let hue = block.symbol.bytes().fold(0u16, |hash, byte| {
            hash.wrapping_mul(31).wrapping_add(u16::from(byte))
        });
        plot.rect_styled(
            if matches(block.symbol, &query) {
                48 + hue % 6
            } else {
                80
            },
            2,
            rect,
        );
        if rect.w >= 36. {
            plot.label_ex(
                block.symbol,
                rect.x + 5.,
                rect.y + 10.5,
                rect.w - 10.,
                85,
                0,
                1,
            );
        }
    }
    (plot.finish(), selected)
}

pub(crate) fn bundle(
    bundle: &treemap::Bundle,
    width: f64,
    height: f64,
    path: &[String],
    metric: &str,
    hit: Option<(f64, f64)>,
) -> (ProjectedCanvas, Option<Hit>) {
    let mut plot = Plot::new(width, height);
    let items = bundle.children(path, metric);
    let weights: Vec<_> = items.iter().map(|item| item.bytes).collect();
    let mut selected = None;
    for (index, rect) in treemap::squarify(&weights, plot.width, plot.height) {
        let item = &items[index];
        if hit.is_some_and(|(x, y)| rect.contains(x, y)) {
            let detail = item
                .module
                .as_ref()
                .and_then(|module| serde_json::to_value(module).ok())
                .unwrap_or_else(|| json!({"bytes": item.bytes, "path": item.path.join("/")}));
            selected = Some(Hit {
                id: item.path.join("/"),
                name: item.label.clone(),
                detail: format!("{} bytes", item.bytes),
                fields: fields(&detail),
                path: if item.module.is_none() {
                    item.path.clone()
                } else {
                    Vec::new()
                },
                highlight: Some(HitRect {
                    x: rect.x + 1.,
                    y: rect.y + 1.,
                    w: (rect.w - 2.).max(0.),
                    h: (rect.h - 2.).max(0.),
                }),
            });
        }
        plot.rect_styled(
            item.color,
            2,
            Rect {
                x: rect.x + 1.,
                y: rect.y + 1.,
                w: (rect.w - 2.).max(0.),
                h: (rect.h - 2.).max(0.),
            },
        );
        if rect.w >= 32. && rect.h >= 16. {
            plot.label_ex(
                &item.label,
                rect.x + 6.,
                rect.y + 12.,
                rect.w - 12.,
                85,
                0,
                1,
            );
        }
    }
    (plot.finish(), selected)
}

pub(crate) fn waterfall(value: &Value, width: f64, height: f64) -> ProjectedCanvas {
    waterfall_with_hit(value, width, height, None).0
}

pub(crate) fn waterfall_with_hit(
    value: &Value,
    width: f64,
    height: f64,
    hit: Option<(f64, f64)>,
) -> (ProjectedCanvas, Option<Hit>) {
    let mut plot = Plot::new(width, height);
    let row = plot.height / 9.;
    let bar_width = (plot.width - 163.).max(1.);
    let phases = network::TIMINGS.map(|(key, name)| (name, value[key].as_f64()));
    let sum: f64 = phases.iter().filter_map(|(_, duration)| *duration).sum();
    let total = number(value, "total_ms").max(sum);
    let mut start = 0.;
    let mut picked = None;
    for (index, (name, duration)) in phases
        .into_iter()
        .chain([("Total", Some(total))])
        .enumerate()
    {
        let y = index as f64 * row;
        plot.label(name, 4., y + row / 2., 90.);
        if let Some(duration) = duration.filter(|_| total > 0.) {
            let ratio = duration / total;
            let bar_rect = Rect {
                x: 96. + if index < 8 { start } else { 0. },
                y: y + 3.,
                w: (bar_width * ratio).max(2.),
                h: (row - 6.).max(2.),
            };
            plot.rect_styled(if index < 8 { 16 + index as u16 } else { 84 }, 2, bar_rect);
            if hit.is_some_and(|(_, hy)| hy >= y && hy < y + row) {
                picked = Some(Hit {
                    id: name.to_owned(),
                    name: name.to_owned(),
                    detail: format!("{duration:.2} ms ({:.1}%)", ratio * 100.),
                    path: Vec::new(),
                    fields: Vec::new(),
                    highlight: Some(HitRect {
                        x: bar_rect.x,
                        y: bar_rect.y,
                        w: bar_rect.w,
                        h: bar_rect.h,
                    }),
                });
            }
            start += bar_width * ratio;
            plot.label_ex(
                format!("{duration:.2} ms"),
                plot.width - 4.,
                y + row / 2.,
                60.,
                85,
                2,
                0,
            );
        }
    }
    (plot.finish(), picked)
}

struct Series {
    color: u16,
    points: Vec<(f64, f64)>,
}

fn series(color: u16, points: impl IntoIterator<Item = (f64, f64)>) -> Series {
    Series {
        color,
        points: points.into_iter().collect(),
    }
}

fn envelope(points: impl Iterator<Item = (f64, f64)>, columns: usize) -> Vec<(f64, f64)> {
    let mut output = Vec::new();
    let mut bin = None::<(usize, (f64, f64), (f64, f64))>;
    let append = |output: &mut Vec<_>, min: (f64, f64), max: (f64, f64)| {
        if min.0 <= max.0 {
            output.extend([min, max]);
        } else {
            output.extend([max, min]);
        }
    };
    for point in points {
        let key = (point.0 * columns as f64).floor() as usize;
        match bin {
            Some((current, min, max)) if current == key => {
                bin = Some((
                    key,
                    if point.1 < min.1 { point } else { min },
                    if point.1 > max.1 { point } else { max },
                ));
            }
            Some((_, min, max)) => {
                append(&mut output, min, max);
                bin = Some((key, point, point));
            }
            None => bin = Some((key, point, point)),
        }
    }
    if let Some((_, min, max)) = bin {
        append(&mut output, min, max);
    }
    output
}

fn tracks(
    width: f64,
    height: f64,
    start: f64,
    end: f64,
    series: &[Series],
    budget: Option<f64>,
) -> ProjectedCanvas {
    let mut plot = Plot::new(width, height);
    let maximum = series
        .iter()
        .flat_map(|series| &series.points)
        .filter(|(time, _)| (start..=end).contains(time))
        .map(|(_, value)| *value)
        .fold(budget.unwrap_or(1.).max(1.), f64::max)
        * 1.08;
    for i in 1..=3 {
        let y = plot.height * f64::from(i) / 4.;
        plot.line(80, [(0., y), (plot.width, y)], false, true);
    }
    for i in 1..=3 {
        let x = plot.width * f64::from(i) / 4.;
        plot.line(80, [(x, 0.), (x, plot.height)], false, true);
    }
    if let Some(budget) = budget {
        let y = plot.height * (1. - budget / maximum);
        plot.line(81, [(0., y), (plot.width, y)], true, true);
    }
    let fill_area = series.len() == 1;
    for series in series {
        let points = series
            .points
            .iter()
            .copied()
            .filter(|(time, _)| (start..=end).contains(time))
            .map(|(time, value)| ((time - start) / (end - start), value));
        let points = envelope(points, plot.width.ceil().max(1.) as usize)
            .into_iter()
            .map(|(x, y)| (x * plot.width, plot.height * (1. - y / maximum)))
            .collect::<Vec<_>>();
        plot.line_ex(series.color, points, false, false, fill_area);
    }
    if plot.height >= 44. {
        plot.label_ex(format!("{maximum:.1}"), 4., 8., 56., 85, 0, 0);
        plot.label_ex(
            format!("{:.1}", maximum * 0.5),
            4.,
            plot.height * 0.5 - 6.,
            56.,
            85,
            0,
            0,
        );
    }
    plot.canvas.min_x = start;
    plot.canvas.max_x = end;
    plot.canvas.max_y = maximum;
    plot.finish()
}

pub(crate) fn overview_start(data: &Recording, track: u32) -> Option<f64> {
    match track {
        0 | 1 => data.frames.entries().front().map(|frame| frame.at_ms),
        2 => data
            .runtime
            .front()
            .and_then(|entry| entry["at_ms"].as_f64()),
        3 => data
            .network
            .values()
            .map(|record| number(record, "at_ms"))
            .reduce(f64::min),
        _ => None,
    }
}

pub(crate) fn overview_end(data: &Recording, track: u32) -> f64 {
    match track {
        0 | 1 => data.frames.entries().back().map_or(0., |frame| frame.at_ms),
        2 => data
            .runtime
            .back()
            .map_or(0., |entry| number(entry, "at_ms")),
        3 => data
            .network
            .values()
            .map(|record| number(record, "at_ms").max(number(record, "done_ms")))
            .fold(0., f64::max),
        _ => 0.,
    }
}

pub(crate) fn overview_track(
    data: &Recording,
    track: u32,
    width: f64,
    height: f64,
    start: f64,
    end: f64,
) -> Option<ProjectedCanvas> {
    let (series, budget) = overview_series(data, track, start, end)?;
    (budget.is_some() || series.iter().any(|series| !series.points.is_empty()))
        .then(|| tracks(width, height, start, end, &series, budget))
}

fn overview_series(
    data: &Recording,
    track: u32,
    start: f64,
    end: f64,
) -> Option<(Vec<Series>, Option<f64>)> {
    let frames = data.frames.entries();
    let frame_points = || {
        frames
            .iter()
            .filter(|frame| (start..=end).contains(&frame.at_ms))
    };
    let (series, budget) = match track {
        0 => (
            vec![series(
                84,
                frame_points().map(|frame| (frame.at_ms, frames::stage_duration(frame))),
            )],
            frame_points()
                .max_by(|a, b| a.at_ms.total_cmp(&b.at_ms))
                .map(|frame| frames::effective_budget(frame, data.frame_budget()))
                .filter(|&budget| budget > 0.),
        ),
        1 => (
            vec![
                series(
                    0,
                    frame_points().map(|frame| (frame.at_ms, frame.timing.ui_ms)),
                ),
                series(
                    4,
                    frame_points().map(|frame| (frame.at_ms, frame.timing.raster_ms)),
                ),
                series(
                    5,
                    frame_points()
                        .filter_map(|frame| Some((frame.at_ms, frame.gpu.frame_span_us? / 1000.))),
                ),
            ],
            None,
        ),
        2 => (
            vec![series(
                48,
                data.runtime.iter().filter_map(|entry| {
                    let time = entry["at_ms"].as_f64()?;
                    let heap = entry["value"]["detail"]["memory_used_size"].as_f64()?;
                    (start..=end)
                        .contains(&time)
                        .then_some((time, heap / 1048576.))
                }),
            )],
            None,
        ),
        3 => (overview_network(data, start, end), None),
        _ => return None,
    };
    Some((series, budget))
}

fn overview_network(data: &Recording, start: f64, end: f64) -> Vec<Series> {
    let mut changes = Vec::new();
    let mut durations = Vec::new();
    let mut active = 0_i32;
    for entry in data.network.values() {
        let begin = number(entry, "at_ms");
        let finish = entry["done_ms"].as_f64().map(|time| time.max(begin));
        if begin < start && finish.is_none_or(|time| time >= start) {
            active += 1;
        } else if (start..=end).contains(&begin) {
            changes.push((begin, 1));
        }
        if let Some(finish) = finish.filter(|time| (start..=end).contains(time)) {
            changes.push((finish, -1));
            durations.push((finish, network::elapsed(entry) / 1000.));
        }
    }
    if changes.is_empty() && active == 0 {
        return Vec::new();
    }
    changes.sort_by(|a, b| a.0.total_cmp(&b.0).then_with(|| b.1.cmp(&a.1)));
    durations.sort_by(|a, b| a.0.total_cmp(&b.0));
    let mut points = vec![(start, f64::from(active))];
    for (time, change) in changes {
        points.push((time, f64::from(active)));
        active += change;
        points.push((time, f64::from(active)));
    }
    points.push((end, f64::from(active)));
    vec![series(22, points), series(23, durations)]
}

pub(crate) fn heap(
    data: &Recording,
    width: f64,
    height: f64,
    start: f64,
    end: f64,
) -> ProjectedCanvas {
    let points: Vec<_> = data
        .runtime
        .iter()
        .filter_map(|row| {
            let detail = row["value"].get("detail")?;
            let ts = row["at_ms"].as_f64()?;
            Some((ts, heap_values(detail)))
        })
        .collect();
    let mut plot = Plot::new(width, height);
    let Some(&(first, _)) = points.first() else {
        return plot.finish();
    };
    let (start, end) = if end > start {
        (start, end)
    } else {
        (
            first,
            points.last().map_or(first, |entry| entry.0).max(first + 1.),
        )
    };
    let max = points
        .iter()
        .map(|(_, values)| values.iter().sum::<f64>())
        .fold(1., f64::max)
        * 1.05;
    for (index, (time, amounts)) in points.iter().enumerate() {
        let x = (time - start) / (end - start) * (plot.width - 1.).max(0.);
        let right = points.get(index + 1).map_or(plot.width, |(time, _)| {
            (time - start) / (end - start) * plot.width
        });
        if right <= 0. || x > plot.width {
            continue;
        }
        let mut y = plot.height;
        for (class, amount) in amounts.iter().enumerate() {
            let h = amount / max * plot.height;
            y -= h;
            plot.rect(
                48 + class as u16,
                Rect {
                    x,
                    y,
                    w: (right - x).max(1.),
                    h,
                },
            );
        }
    }
    plot.canvas.min_x = start;
    plot.canvas.max_x = end;
    plot.canvas.max_y = max;
    plot.finish()
}

pub(crate) fn heap_values(value: &Value) -> [f64; 7] {
    let mut amounts = [
        number(value, "obj_size") + number(value, "prop_size"),
        number(value, "str_size"),
        number(value, "atom_size"),
        number(value, "shape_size"),
        number(value, "js_func_size")
            + number(value, "js_func_code_size")
            + number(value, "js_func_pc2line_size"),
        number(value, "binary_object_size"),
        0.,
    ];
    amounts[6] = (number(value, "memory_used_size") - amounts.iter().sum::<f64>()).max(0.);
    amounts
}

fn resource_time_bounds(data: &Recording) -> Option<(f64, f64)> {
    let runtime_times = data.runtime.iter().filter_map(|entry| {
        entry["value"]["detail"]["memory_used_size"].as_f64()?;
        entry["at_ms"].as_f64()
    });
    let mut times = data
        .resource_samples
        .iter()
        .map(|sample| sample.at_ms)
        .chain(runtime_times);
    let first = times.next()?;
    let (min, max) = times.fold((first, first), |(min, max), at| (min.min(at), max.max(at)));
    Some((min, max.max(min + 1.0)))
}

pub(crate) fn resource_track(
    data: &Recording,
    track: u32,
    width: f64,
    height: f64,
    start: f64,
    end: f64,
) -> Option<ProjectedCanvas> {
    let series = resource_series(data, track);
    let mut times = series
        .iter()
        .flat_map(|entry| entry.points.iter().map(|&(at, _)| at));
    let (start, end) = if end > start {
        if !times.any(|at| (start..=end).contains(&at)) {
            return None;
        }
        (start, end)
    } else {
        times.next()?;
        resource_time_bounds(data)?
    };
    Some(tracks(width, height, start, end, &series, None))
}

fn resource_series(data: &Recording, track: u32) -> Vec<Series> {
    let samples = &data.resource_samples;
    match track {
        0 => vec![
            series(
                48,
                samples
                    .iter()
                    .map(|sample| (sample.at_ms, sample.atlas_bytes as f64 / 1048576.)),
            ),
            series(
                51,
                samples
                    .iter()
                    .map(|sample| (sample.at_ms, sample.offscreen_peak_bytes as f64 / 1048576.)),
            ),
            series(
                49,
                samples
                    .iter()
                    .map(|sample| (sample.at_ms, sample.image_resident_bytes as f64 / 1048576.)),
            ),
            series(
                52,
                data.runtime.iter().filter_map(|entry| {
                    Some((
                        entry["at_ms"].as_f64()?,
                        entry["value"]["detail"]["memory_used_size"].as_f64()? / 1048576.,
                    ))
                }),
            ),
        ],
        1 => vec![
            series(
                48,
                samples
                    .iter()
                    .map(|sample| (sample.at_ms, f64::from(sample.atlas_entries))),
            ),
            series(
                51,
                samples
                    .iter()
                    .map(|sample| (sample.at_ms, f64::from(sample.textures))),
            ),
            series(
                49,
                samples
                    .iter()
                    .map(|sample| (sample.at_ms, f64::from(sample.pictures))),
            ),
            series(
                52,
                samples
                    .iter()
                    .map(|sample| (sample.at_ms, f64::from(sample.layers))),
            ),
        ],
        2 => vec![
            series(
                49,
                samples.iter().map(|sample| {
                    let hits = f64::from(sample.atlas_hits);
                    let rate = hits / (hits + f64::from(sample.atlas_misses)).max(1.) * 100.;
                    (sample.at_ms, rate)
                }),
            ),
            series(
                52,
                samples
                    .iter()
                    .map(|sample| (sample.at_ms, f64::from(sample.atlas_evictions))),
            ),
        ],
        _ => Vec::new(),
    }
}

#[derive(ImpastoType)]
pub struct TrackReading {
    pub color: u16,
    pub value: f64,
    pub at_ms: f64,
}

pub(crate) fn read_tracks(
    data: &Recording,
    overview: bool,
    track: u32,
    time: f64,
    start: f64,
    end: f64,
) -> Vec<TrackReading> {
    let series = if overview {
        overview_series(data, track, start, end).map_or_else(Vec::new, |(series, _)| series)
    } else {
        resource_series(data, track)
    };
    series
        .into_iter()
        .filter_map(|series| {
            let mut points = series
                .points
                .into_iter()
                .filter(|(at, _)| (start..=end).contains(at));
            let (at_ms, value) = if overview && series.color == 22 {
                points.rfind(|(at, _)| *at <= time)?
            } else {
                points.min_by(|a, b| (a.0 - time).abs().total_cmp(&(b.0 - time).abs()))?
            };
            Some(TrackReading {
                color: series.color,
                value,
                at_ms,
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use impasto::diagnostics::devtools_protocol::FrameRecord;

    use super::*;

    #[test]
    fn split_bars_compare_ui_raster_and_gpu_independently_against_budget() {
        let mut data = Recording::default();
        data.frames.update(
            false,
            vec![FrameRecord {
                id: 1,
                timing: impasto::diagnostics::devtools_protocol::FrameTimingRecord {
                    presented: true,
                    trigger: "vsync".to_owned(),
                    ui_ms: 10.,
                    script_ms: 6.,
                    layout_ms: 4.,
                    raster_ms: 10.,
                    e2e_ms: 24.,
                    missed_vsync: true,
                    budget_ms: 16.,
                    topology: Some("platform-ui".to_owned()),
                    ..Default::default()
                },
                gpu: impasto::diagnostics::devtools_protocol::GpuTiming {
                    frame_span_us: Some(8_000.),
                    ..Default::default()
                },
                ..FrameRecord::default()
            }],
        );
        let chart = frame_strip(&data, 100., 100., 0, 1, None);
        let y_budget = 86. - 16. * 86. / chart.max_y;
        let rect = |color| {
            let bytes = &chart
                .rect_buckets
                .iter()
                .find(|bucket| bucket.color == color)
                .unwrap()
                .rects
                .0;
            bytes
                .as_chunks::<8>()
                .0
                .iter()
                .copied()
                .map(f64::from_le_bytes)
                .collect::<Vec<_>>()
        };
        let ui = rect(1);
        let raster = rect(4);
        let gpu = rect(5);
        assert!(ui[0] + ui[2] < raster[0]);
        assert!(raster[0] < gpu[0]);
        assert!(ui[1] > y_budget && raster[1] > y_budget && gpu[1] > y_budget);
        assert!(!chart.rect_buckets.iter().any(|bucket| bucket.color == 7));
        let tip = hit_frame_strip(&data, 25., 100., 0, 1).unwrap().detail;
        assert_eq!(
            tip,
            "UI 10.0 · Raster 10.0 · GPU 8.0 · E2E 24.0 / 16.0 ms · vsync"
        );
    }

    #[test]
    fn projection_clips_rects_and_agrees_with_frame_hit() {
        let mut data = Recording::default();
        data.frames.update(
            false,
            vec![
                FrameRecord {
                    id: 7,
                    at_ms: 1.,
                    timing: impasto::diagnostics::devtools_protocol::FrameTimingRecord {
                        budget_ms: 16.,
                        script_ms: 12.,
                        raster_ms: 42.,
                        ..Default::default()
                    },
                    ..FrameRecord::default()
                },
                FrameRecord {
                    id: 9,
                    at_ms: 4.,
                    timing: impasto::diagnostics::devtools_protocol::FrameTimingRecord {
                        budget_ms: 16.,
                        script_ms: 24.,
                        ..Default::default()
                    },
                    ..FrameRecord::default()
                },
            ],
        );
        let plot = frame_strip(&data, 100., 100., 0, 2, None);
        for bucket in &plot.rect_buckets {
            assert_eq!(bucket.rects.0.len() % 32, 0);
            for rect in bucket.rects.0.as_chunks::<32>().0 {
                let coords: Vec<_> = rect
                    .as_chunks::<8>()
                    .0
                    .iter()
                    .copied()
                    .map(f64::from_le_bytes)
                    .collect();
                assert!(coords[0] >= 0. && coords[1] >= 0.);
                assert!(coords[0] + coords[2] <= 100. && coords[1] + coords[3] <= 100.);
            }
        }
        assert_eq!(
            hit_frame_strip(&data, 50., 100., 0, 2).map(|hit| hit.id),
            Some("9".to_owned())
        );
        assert!(hit_frame_strip(&data, 100., 100., 0, 2).is_none());
    }

    #[test]
    fn strip_labels_stay_anchored_to_frame_ids_across_scroll() {
        let mut data = Recording::default();
        data.frames.update(
            false,
            (1_u64..=60)
                .map(|id| FrameRecord {
                    id,
                    at_ms: id as f64 * 16.6,
                    timing: impasto::diagnostics::devtools_protocol::FrameTimingRecord {
                        budget_ms: 16.6,
                        ui_ms: 1.5,
                        ..Default::default()
                    },
                    ..FrameRecord::default()
                })
                .collect(),
        );
        let plot0 = frame_strip(&data, 180., 100., 13, 30, None);
        let plot1 = frame_strip(&data, 180., 100., 14, 30, None);
        let texts0: Vec<_> = plot0
            .labels
            .iter()
            .filter(|l| l.kind == 0)
            .map(|l| l.text.as_str())
            .collect();
        let texts1: Vec<_> = plot1
            .labels
            .iter()
            .filter(|l| l.kind == 0)
            .map(|l| l.text.as_str())
            .collect();
        assert_eq!(texts0, ["#14", "#28", "#42"]);
        assert_eq!(texts1, ["#28", "#42"]);
        assert!(
            plot0
                .labels
                .iter()
                .any(|l| l.kind == 2 && l.text == "16.6 ms")
        );
    }
}

#[cfg(test)]
mod resource_tests {
    use impasto::diagnostics::devtools_protocol::FrameRecord;

    use super::*;
    use crate::store::resources;

    #[test]
    fn empty_and_runtime_only_resources() {
        let mut data = Recording::default();
        for track in 0..3 {
            assert!(resource_track(&data, track, 160., 60., 0., 0.).is_none());
        }
        for at_ms in [40., 90.] {
            data.runtime.push_back(json!({
                "at_ms": at_ms,
                "value": { "detail": { "memory_used_size": 4_194_304 } }
            }));
        }
        let plot = resource_track(&data, 0, 160., 60., 0., 0.).expect("heap plot");
        assert!((plot.min_x - 40.).abs() < f64::EPSILON);
        assert!((plot.max_x - 90.).abs() < f64::EPSILON);
        assert!(plot.max_y > 4.);
        for track in [1, 2] {
            assert!(resource_track(&data, track, 160., 60., 0., 0.).is_none());
        }
        assert!(resource_track(&data, 0, 160., 60., 100., 200.).is_none());
    }

    #[test]
    fn resource_only_tracks_include_single_sample() {
        let mut data = Recording::default();
        resources::note(
            &mut data.resource_samples,
            &[FrameRecord {
                at_ms: 52.,
                timing: impasto::diagnostics::devtools_protocol::FrameTimingRecord {
                    presented: true,
                    ..Default::default()
                },
                scene: impasto::diagnostics::devtools_protocol::SceneStatsRecord {
                    atlas_hits: 10,
                    textures: 3,
                    ..Default::default()
                },
                raster: impasto::diagnostics::devtools_protocol::RasterBreakdownRecord {
                    atlas_bytes: 2_097_152,
                    ..Default::default()
                },
                ..FrameRecord::default()
            }],
        );
        for track in 0..3 {
            let plot = resource_track(&data, track, 160., 60., 0., 0.).expect("resource plot");
            assert!((plot.min_x - 52.).abs() < f64::EPSILON);
            assert!((plot.max_x - 53.).abs() < f64::EPSILON);
            assert!(resource_track(&data, track, 160., 60., 51., 53.).is_some());
            assert!(resource_track(&data, track, 160., 60., 53., 54.).is_none());
        }
    }

    #[test]
    fn resource_tracks_share_time_bounds_across_series() {
        let mut data = Recording::default();
        resources::note(
            &mut data.resource_samples,
            &[
                FrameRecord {
                    at_ms: 100.,
                    timing: impasto::diagnostics::devtools_protocol::FrameTimingRecord {
                        presented: true,
                        ..Default::default()
                    },
                    scene: impasto::diagnostics::devtools_protocol::SceneStatsRecord {
                        textures: 2,
                        atlas_hits: 5,
                        ..Default::default()
                    },
                    raster: impasto::diagnostics::devtools_protocol::RasterBreakdownRecord {
                        atlas_bytes: 1_048_576,
                        ..Default::default()
                    },
                    ..FrameRecord::default()
                },
                FrameRecord {
                    at_ms: 200.,
                    timing: impasto::diagnostics::devtools_protocol::FrameTimingRecord {
                        presented: true,
                        ..Default::default()
                    },
                    scene: impasto::diagnostics::devtools_protocol::SceneStatsRecord {
                        textures: 4,
                        atlas_hits: 10,
                        ..Default::default()
                    },
                    raster: impasto::diagnostics::devtools_protocol::RasterBreakdownRecord {
                        atlas_bytes: 2_097_152,
                        ..Default::default()
                    },
                    ..FrameRecord::default()
                },
            ],
        );
        for at_ms in [0., 300.] {
            data.runtime.push_back(json!({
                "at_ms": at_ms,
                "value": { "detail": { "memory_used_size": 2_097_152 } }
            }));
        }
        for track in 0..3 {
            let plot = resource_track(&data, track, 160., 60., 0., 0.).expect("shared bounds");
            assert!((plot.min_x - 0.).abs() < f64::EPSILON);
            assert!((plot.max_x - 300.).abs() < f64::EPSILON);
        }
        assert!(resource_track(&data, 3, 160., 60., 0., 0.).is_none());
    }
}
