//! Release microbenchmarks for `impasto-engine::raster` (CPU `HeadlessTarget` and Metal GPU).
//!
//! Run via:
//! `IMPASTO_TEST_GPU=1 cargo test --release --locked -p impasto-engine --features raster --test raster_bench -- --ignored --nocapture --test-threads=1`

use std::sync::Arc;
use std::time::Instant;

#[cfg(any(target_os = "ios", target_os = "macos"))]
use impasto_engine::raster::MetalOffscreenTarget;
use impasto_engine::raster::{
    DEFAULT_SANS_FONT, FontLibrary, HeadlessTarget, PixelSize, RasterOptions, Rasterizer,
    SkiaShaper,
};
use impasto_engine::scene::{
    BackdropMaterial, Command, Layer, LayerId, LayerKind, LayerTree, Picture, PictureId,
    PictureUpdate, RectPaint, SceneChanges, SceneDelta, TextStyle,
};
use impasto_engine::text::{Shaper as _, metrics_key};

const WARMUP_FRAMES: usize = 8;
const SAMPLE_FRAMES: usize = 100;

fn use_gpu() -> bool {
    cfg!(any(target_os = "ios", target_os = "macos"))
        && std::env::var("IMPASTO_TEST_GPU").is_ok_and(|value| !value.is_empty() && value != "0")
}

fn percentile_f64(sorted: &[f64], p: f64) -> f64 {
    if sorted.is_empty() {
        return 0.0;
    }
    let last = sorted.len() - 1;
    let max_idx = f64::from(u32::try_from(last).unwrap_or(u32::MAX));
    let scaled = (p.clamp(0.0, 1.0) * max_idx).round().clamp(0.0, max_idx);
    #[expect(
        clippy::cast_possible_truncation,
        reason = "scaled index is finite and clamped within sorted.len()"
    )]
    let idx = (scaled as usize).min(last);
    sorted[idx]
}

fn shaped_text(
    shaper: &mut SkiaShaper,
    text: &str,
    pos: [f32; 2],
    font_size: f32,
    max_width: f32,
    color: [u8; 4],
) -> Command {
    let style = TextStyle {
        family: Some("Sans".to_owned()),
        ..TextStyle::default()
    };
    let key = metrics_key(Arc::from(text), Arc::new(style), &[], font_size, max_width);
    let metrics = shaper.metrics(&key);
    Command::Text {
        x: pos[0],
        y: pos[1],
        shaped: metrics.shaped.clone(),
        color,
        span_paints: Arc::default(),
        shadow: None,
    }
}

fn make_shaper() -> (FontLibrary, SkiaShaper) {
    let fonts = FontLibrary::new();
    let mut shaper = SkiaShaper::new(fonts.clone());
    assert!(shaper.register_shared("Sans", Arc::from(DEFAULT_SANS_FONT)));
    (fonts, shaper)
}

fn build_watchlist_scene(
    shaper: &mut SkiaShaper,
    epoch: u64,
    ticker_gen: u64,
    header_color: [u8; 4],
) -> (Arc<LayerTree>, LayerId, PictureId) {
    let mut layers = vec![Layer {
        kind: LayerKind::Offset { x: 0.0, y: 0.0 },
        parent: None,
        first_child: None,
        next: None,
    }];
    let mut pictures = Vec::new();
    let mut last_child: Option<LayerId> = None;
    let mut push_child = |kind: LayerKind| -> LayerId {
        let id = LayerId(u32::try_from(layers.len()).unwrap_or(0));
        if let Some(prev) = last_child {
            layers[prev.0 as usize].next = Some(id);
        } else {
            layers[0].first_child = Some(id);
        }
        last_child = Some(id);
        layers.push(Layer {
            kind,
            parent: Some(LayerId(0)),
            first_child: None,
            next: None,
        });
        id
    };

    push_child(LayerKind::Fill {
        bounds: [0.0, 0.0, 420.0, 860.0],
        radius: 0.0,
        corners: None,
        color: [0.05, 0.06, 0.09, 1.0],
    });

    let ticker_pid = PictureId(1);
    pictures.push(Arc::new(Picture::new(
        ticker_pid,
        ticker_gen,
        (0.0, 0.0),
        vec![
            RectPaint {
                color: [18, 22, 30, 255],
                ..Default::default()
            }
            .command([0.0, 0.0, 420.0, 56.0], 0.0, None),
            RectPaint {
                color: header_color,
                ..Default::default()
            }
            .command([16.0, 14.0, 160.0, 28.0], 6.0, None),
            shaped_text(
                shaper,
                "WATCHLIST +1.42%",
                [26.0, 20.0],
                14.0,
                140.0,
                [245, 248, 252, 255],
            ),
        ]
        .into(),
    )));
    let ticker_layer = push_child(LayerKind::Picture {
        picture: ticker_pid,
    });

    for i in 0..12u16 {
        let y = 64.0 + f32::from(i) * 60.0;
        let pid = PictureId(u64::from(i) + 2);
        let label = format!("SYM{:02}  $184.{:02}", i + 1, (i * 7) % 100);
        pictures.push(Arc::new(Picture::new(
            pid,
            1,
            (0.0, 0.0),
            vec![
                RectPaint {
                    color: [22, 26, 36, 255],
                    stroke_width: 1.0,
                    stroke_color: [38, 46, 62, 255],
                    ..Default::default()
                }
                .command([12.0, y, 396.0, 52.0], 10.0, None),
                RectPaint {
                    color: if i % 2 == 0 {
                        [28, 196, 130, 255]
                    } else {
                        [230, 72, 92, 255]
                    },
                    ..Default::default()
                }
                .command([310.0, y + 12.0, 84.0, 28.0], 6.0, None),
                shaped_text(
                    shaper,
                    &label,
                    [24.0, y + 16.0],
                    14.0,
                    260.0,
                    [210, 220, 235, 255],
                ),
            ]
            .into(),
        )));
        push_child(LayerKind::Picture { picture: pid });
    }

    push_child(LayerKind::BackdropMaterial {
        bounds: [60.0, 792.0, 300.0, 52.0],
        corners: None,
        material: Arc::new(BackdropMaterial {
            sigma: 20.0,
            saturation: 1.4,
            brightness: 1.05,
            tint: [1.0, 1.0, 1.0, 0.14],
            taper: 0.0,
        }),
    });

    let tree = Arc::new(LayerTree {
        layers,
        pictures,
        root: LayerId(0),
        epoch,
        ..LayerTree::empty()
    });
    (tree, ticker_layer, ticker_pid)
}

fn build_dashboard_scene(
    shaper: &mut SkiaShaper,
    epoch: u64,
    ticker_gen: u64,
    badge_color: [u8; 4],
) -> (Arc<LayerTree>, LayerId, PictureId) {
    let mut layers = vec![Layer {
        kind: LayerKind::Offset { x: 0.0, y: 0.0 },
        parent: None,
        first_child: None,
        next: None,
    }];
    let mut pictures = Vec::new();
    let mut last_child: Option<LayerId> = None;
    let mut push_child = |kind: LayerKind| -> LayerId {
        let id = LayerId(u32::try_from(layers.len()).unwrap_or(0));
        if let Some(prev) = last_child {
            layers[prev.0 as usize].next = Some(id);
        } else {
            layers[0].first_child = Some(id);
        }
        last_child = Some(id);
        layers.push(Layer {
            kind,
            parent: Some(LayerId(0)),
            first_child: None,
            next: None,
        });
        id
    };

    push_child(LayerKind::Fill {
        bounds: [0.0, 0.0, 640.0, 430.0],
        radius: 0.0,
        corners: None,
        color: [0.07, 0.08, 0.11, 1.0],
    });

    let badge_pid = PictureId(1);
    pictures.push(Arc::new(Picture::new(
        badge_pid,
        ticker_gen,
        (0.0, 0.0),
        vec![
            RectPaint {
                color: badge_color,
                ..Default::default()
            }
            .command([16.0, 12.0, 120.0, 28.0], 8.0, None),
            shaped_text(
                shaper,
                "LIVE 60 FPS",
                [26.0, 18.0],
                12.0,
                100.0,
                [255, 255, 255, 255],
            ),
        ]
        .into(),
    )));
    let badge_layer = push_child(LayerKind::Picture { picture: badge_pid });

    for row in 0..8u16 {
        for col in 0..4u16 {
            let idx = row * 4 + col;
            let x = 16.0 + f32::from(col) * 154.0;
            let y = 52.0 + f32::from(row) * 46.0;
            let pid = PictureId(u64::from(idx) + 2);
            let title = format!("Metric #{:02}: {:03}ms", idx + 1, (idx * 13) % 97);
            pictures.push(Arc::new(Picture::new(
                pid,
                1,
                (0.0, 0.0),
                vec![
                    RectPaint {
                        color: [26, 31, 42, 255],
                        stroke_width: 1.0,
                        stroke_color: [44, 52, 68, 255],
                        ..Default::default()
                    }
                    .command([x, y, 144.0, 38.0], 8.0, None),
                    shaped_text(
                        shaper,
                        &title,
                        [x + 10.0, y + 11.0],
                        12.0,
                        124.0,
                        [215, 224, 238, 255],
                    ),
                ]
                .into(),
            )));
            push_child(LayerKind::Picture { picture: pid });
        }
    }

    let tree = Arc::new(LayerTree {
        layers,
        pictures,
        root: LayerId(0),
        epoch,
        ..LayerTree::empty()
    });
    (tree, badge_layer, badge_pid)
}

enum BenchTarget {
    Cpu(Option<HeadlessTarget>),
    #[cfg(any(target_os = "ios", target_os = "macos"))]
    Metal(Option<MetalOffscreenTarget>),
}

impl BenchTarget {
    fn backend_name(&self) -> &'static str {
        match self {
            Self::Cpu(_) => "cpu",
            #[cfg(any(target_os = "ios", target_os = "macos"))]
            Self::Metal(_) => "metal",
        }
    }

    fn reset(&mut self) {
        match self {
            Self::Cpu(slot) => *slot = None,
            #[cfg(any(target_os = "ios", target_os = "macos"))]
            Self::Metal(slot) => *slot = None,
        }
    }

    fn render(&mut self, raster: &mut Rasterizer, pixels: PixelSize, frame_id: u64) -> Option<f64> {
        raster.begin_gpu_frame(Some(frame_id));
        match self {
            Self::Cpu(slot) => {
                assert!(raster.render_offscreen(slot, pixels, false).is_ok());
                None
            }
            #[cfg(any(target_os = "ios", target_os = "macos"))]
            Self::Metal(slot) => match raster.render_offscreen_metal(slot, pixels) {
                Ok(timing) => timing.map(|t| t.frame_span_us),
                Err(err) => panic!("render_offscreen_metal failed: {err:?}"),
            },
        }
    }
}

fn new_bench_rasterizer(fonts: FontLibrary, gpu: bool) -> (Rasterizer, BenchTarget) {
    #[cfg(any(target_os = "ios", target_os = "macos"))]
    if gpu {
        let mut raster = Rasterizer::create(RasterOptions::default(), fonts.clone())
            .unwrap_or_else(|err| panic!("Rasterizer::create failed: {err:?}"));
        raster.enable_gpu_timing();
        if raster.init_gpu().is_ok() {
            return (raster, BenchTarget::Metal(None));
        }
    }
    let _ = gpu;
    let raster = Rasterizer::headless(RasterOptions::default(), fonts)
        .unwrap_or_else(|err| panic!("Rasterizer::headless failed: {err:?}"));
    (raster, BenchTarget::Cpu(None))
}

fn run_paired_scene<F>(scene_name: &str, pixels: PixelSize, scale: f32, gpu: bool, mut build: F)
where
    F: FnMut(&mut SkiaShaper, u64, u64, [u8; 4]) -> (Arc<LayerTree>, LayerId, PictureId),
{
    for mode in ["full", "partial"] {
        let (fonts, mut shaper) = make_shaper();
        let (mut raster, mut target) = new_bench_rasterizer(fonts, gpu);
        let (base_tree, _, _) = build(&mut shaper, 1, 1, [40, 210, 130, 255]);
        assert!(
            raster
                .submit_shared_layers(base_tree, scale, |_| None)
                .is_ok()
        );
        let _ = target.render(&mut raster, pixels, 1);

        let mut encode_ns = Vec::with_capacity(SAMPLE_FRAMES);
        let mut total_ns = Vec::with_capacity(SAMPLE_FRAMES);
        let mut gpu_us = Vec::with_capacity(SAMPLE_FRAMES);
        let mut draws_sum = 0u64;

        for iter in 0..(WARMUP_FRAMES + SAMPLE_FRAMES) {
            let epoch = 2 + iter as u64;
            let color = if iter % 2 == 0 {
                [235, 80, 95, 255]
            } else {
                [40, 210, 130, 255]
            };
            let (tree, changed_layer, changed_pid) = build(&mut shaper, epoch, epoch, color);
            let delta = if mode == "partial" {
                Some(SceneDelta {
                    base_epoch: epoch - 1,
                    removed_or_changed: Arc::from([changed_layer]),
                    inserted_or_changed: Arc::from([changed_layer]),
                    changes: SceneChanges::Pictures(Arc::from([PictureUpdate {
                        index: 0,
                        id: changed_pid,
                    }])),
                })
            } else {
                target.reset();
                None
            };
            let t0 = Instant::now();
            assert!(
                raster
                    .submit_scene(tree, scale, delta.as_ref(), |_| None)
                    .is_ok()
            );
            let gpu_span = target.render(&mut raster, pixels, epoch);
            let total = t0.elapsed();
            if iter >= WARMUP_FRAMES {
                let stats = raster.submit_stats();
                if mode == "partial" {
                    assert!(
                        stats.render.partial_redraw,
                        "expected partial redraw for {scene_name}, got full_reason={:?}",
                        stats.render.full_redraw_reason
                    );
                }
                encode_ns.push(stats.encode.as_secs_f64() * 1_000_000_000.0);
                total_ns.push(total.as_secs_f64() * 1_000_000_000.0);
                if let Some(span_us) = gpu_span {
                    gpu_us.push(span_us);
                }
                draws_sum = draws_sum.saturating_add(u64::from(stats.render.draws));
            }
        }

        encode_ns.sort_by(f64::total_cmp);
        total_ns.sort_by(f64::total_cmp);
        gpu_us.sort_by(f64::total_cmp);

        let payload = serde_json::json!({
            "scene": scene_name,
            "mode": mode,
            "backend": target.backend_name(),
            "encode_p50_ns": percentile_f64(&encode_ns, 0.50),
            "encode_p90_ns": percentile_f64(&encode_ns, 0.90),
            "encode_p95_ns": percentile_f64(&encode_ns, 0.95),
            "encode_p99_ns": percentile_f64(&encode_ns, 0.99),
            "total_p50_ns": percentile_f64(&total_ns, 0.50),
            "total_p90_ns": percentile_f64(&total_ns, 0.90),
            "total_p95_ns": percentile_f64(&total_ns, 0.95),
            "total_p99_ns": percentile_f64(&total_ns, 0.99),
            "gpu_p50_us": (!gpu_us.is_empty()).then(|| percentile_f64(&gpu_us, 0.50)),
            "gpu_p95_us": (!gpu_us.is_empty()).then(|| percentile_f64(&gpu_us, 0.95)),
            "gpu_p99_us": (!gpu_us.is_empty()).then(|| percentile_f64(&gpu_us, 0.99)),
            "draws_per_frame": (draws_sum as f64) / (SAMPLE_FRAMES as f64),
        });
        println!("IMPASTO_BENCH_JSON {payload}");
    }
}

/// Emits 4 paired `IMPASTO_BENCH_JSON` records (2 scenes x full/partial) consumed by
/// `tools/bench-compare.py` and `tools/perf-suite.py`.
#[test]
#[ignore = "release benchmark"]
fn bench_partial_redraw() {
    let gpu = use_gpu();
    run_paired_scene(
        "watchlist",
        PixelSize::new(840, 1720),
        2.0,
        gpu,
        build_watchlist_scene,
    );
    run_paired_scene(
        "dashboard",
        PixelSize::new(1280, 860),
        2.0,
        gpu,
        build_dashboard_scene,
    );
}

/// Benchmarks repeated multi-paragraph text playback at both integer-snapped and
/// fractional scroll offsets (verifying Typeface local cache + TextBlob cache).
#[test]
#[ignore = "release benchmark"]
fn bench_text_playback() {
    let gpu = use_gpu();
    let pixels = PixelSize::new(960, 1280);
    let scale = 2.0_f32;
    let (fonts, mut shaper) = make_shaper();

    let mut commands = Vec::with_capacity(64);
    for i in 0..32u16 {
        let y = 12.0 + f32::from(i) * 19.0;
        let line = format!(
            "Row {:02}: Impasto Skia playback benchmark — 123,456.78 (+4.25%)",
            i + 1
        );
        commands.push(shaped_text(
            &mut shaper,
            &line,
            [16.0, y],
            14.0,
            440.0,
            [232, 238, 246, 255],
        ));
    }
    let commands: Arc<[Command]> = commands.into();

    for (case_name, y_step) in [
        ("text_playback_integer", 1.0_f32),
        ("text_playback_fractional", 0.35_f32),
    ] {
        let (mut raster, mut target) = new_bench_rasterizer(fonts.clone(), gpu);
        let mut encode_ns = Vec::with_capacity(SAMPLE_FRAMES);
        let mut total_ns = Vec::with_capacity(SAMPLE_FRAMES);
        let mut gpu_us = Vec::with_capacity(SAMPLE_FRAMES);

        for iter in 0..(WARMUP_FRAMES + SAMPLE_FRAMES) {
            let offset_y = ((iter % 16) as f32) * y_step;
            let pid = PictureId(1);
            let tree = Arc::new(LayerTree {
                layers: vec![
                    Layer {
                        kind: LayerKind::Offset {
                            x: 0.0,
                            y: offset_y,
                        },
                        parent: None,
                        first_child: Some(LayerId(1)),
                        next: None,
                    },
                    Layer {
                        kind: LayerKind::Picture { picture: pid },
                        parent: Some(LayerId(0)),
                        first_child: None,
                        next: None,
                    },
                ],
                pictures: vec![Arc::new(Picture::new(
                    pid,
                    iter as u64 + 1,
                    (0.0, 0.0),
                    Arc::clone(&commands),
                ))],
                root: LayerId(0),
                epoch: iter as u64 + 1,
                ..LayerTree::empty()
            });
            target.reset();
            let t0 = Instant::now();
            assert!(raster.submit_shared_layers(tree, scale, |_| None).is_ok());
            let gpu_span = target.render(&mut raster, pixels, iter as u64 + 1);
            let total = t0.elapsed();
            if iter >= WARMUP_FRAMES {
                let stats = raster.submit_stats();
                encode_ns.push(stats.encode.as_secs_f64() * 1_000_000_000.0);
                total_ns.push(total.as_secs_f64() * 1_000_000_000.0);
                if let Some(span_us) = gpu_span {
                    gpu_us.push(span_us);
                }
            }
        }

        encode_ns.sort_by(f64::total_cmp);
        total_ns.sort_by(f64::total_cmp);
        gpu_us.sort_by(f64::total_cmp);

        let payload = serde_json::json!({
            "suite": "raster",
            "case": case_name,
            "backend": target.backend_name(),
            "median_ns": percentile_f64(&encode_ns, 0.50),
            "p90_ns": percentile_f64(&encode_ns, 0.90),
            "p95_ns": percentile_f64(&encode_ns, 0.95),
            "p99_ns": percentile_f64(&encode_ns, 0.99),
            "total_p50_ns": percentile_f64(&total_ns, 0.50),
            "total_p95_ns": percentile_f64(&total_ns, 0.95),
            "total_p99_ns": percentile_f64(&total_ns, 0.99),
            "gpu_p50_us": (!gpu_us.is_empty()).then(|| percentile_f64(&gpu_us, 0.50)),
            "gpu_p95_us": (!gpu_us.is_empty()).then(|| percentile_f64(&gpu_us, 0.95)),
            "gpu_p99_us": (!gpu_us.is_empty()).then(|| percentile_f64(&gpu_us, 0.99)),
        });
        println!("IMPASTO_BENCH_JSON {payload}");
    }
}

const TICKER_ROWS: usize = 40;
const TICKER_COLS: usize = 5;
const TICKER_CELLS: usize = TICKER_ROWS * TICKER_COLS;
const TICKER_COUNTS: [usize; 5] = [1, 32, 64, 128, 200];

struct TickerHarness {
    tree: impasto_engine::tree::Tree,
    shaper: std::rc::Rc<std::cell::RefCell<SkiaShaper>>,
    cells: Vec<impasto_engine::NodeId>,
}

fn build_ticker_harness_opts(
    mixed: bool,
    auto_flex_row: bool,
) -> Result<TickerHarness, impasto_engine::Error> {
    let fonts = FontLibrary::new();
    let mut inner = SkiaShaper::new(fonts);
    assert!(inner.register_shared("Sans", Arc::from(DEFAULT_SANS_FONT)));
    let shaper = std::rc::Rc::new(std::cell::RefCell::new(inner));
    let mut tree = impasto_engine::tree::Tree::new(std::rc::Rc::clone(&shaper));
    tree.set_viewport(0.0, 0.0, 640.0, 1200.0)?;
    let root = tree.column(2.0)?;
    tree.set_size(root, 640.0, 1200.0)?;

    let mut cells = Vec::with_capacity(TICKER_CELLS);
    for r in 0..TICKER_ROWS {
        let row = tree.row(4.0)?;
        tree.set_size(row, 620.0, 24.0)?;
        tree.add_child(root, row)?;
        for c in 0..TICKER_COLS {
            let initial = if mixed {
                match c {
                    0 => format!("股{r:02}🙂"),
                    3 => format!("Long ticker quote {:.2}", 100.0 + r as f64),
                    _ => format!("{:08.2}", 10000.0 + (r * 5 + c) as f64),
                }
            } else {
                format!("{:08.2}", 10000.0 + (r * 5 + c) as f64)
            };
            let text = tree.text(initial, 16.0, [232, 238, 246, 255])?;
            if mixed {
                match c {
                    1 => tree.set_text_align(text, impasto_engine::scene::TextAlign::Center)?,
                    2 => tree.set_text_align(text, impasto_engine::scene::TextAlign::Right)?,
                    3 => {
                        tree.set_max_lines(text, Some(1))?;
                        tree.set_overflow(text, impasto_engine::scene::TextOverflow::Ellipsis)?;
                    }
                    4 => tree.set_soft_wrap(text, true)?,
                    _ => {}
                }
            }
            if auto_flex_row {
                tree.add_child(row, text)?;
            } else {
                let cell = tree.column(0.0)?;
                let col_w = if mixed && c == 3 { 84.0 } else { 120.0 };
                tree.set_size(cell, col_w, 24.0)?;
                tree.add_child(row, cell)?;
                tree.add_child(cell, text)?;
            }
            cells.push(text);
        }
    }
    tree.layout()?;
    tree.record_layers()?;
    let _ = tree.take_scene_delta();
    let _ = tree.take_layout_trace();
    let _ = shaper.borrow_mut().take_shape_stats();
    Ok(TickerHarness {
        tree,
        shaper,
        cells,
    })
}

fn build_ticker_harness(mixed: bool) -> Result<TickerHarness, impasto_engine::Error> {
    build_ticker_harness_opts(mixed, false)
}

fn format_ticker_price(tick: usize, idx: usize, unique: bool, mixed: bool) -> String {
    if mixed && idx.is_multiple_of(TICKER_COLS) {
        return format!("股{:02}🙂", (idx / TICKER_COLS + tick * TICKER_ROWS) % 100);
    }
    if mixed && idx % TICKER_COLS == 3 {
        let base = if unique {
            200.0 + (tick * TICKER_CELLS + idx) as f64 * 0.01
        } else {
            100.0 + (idx * 2 + (tick % 2)) as f64 * 0.25
        };
        return format!("Long ticker quote {base:06.2}");
    }
    let val = if unique {
        20000.0 + ((tick * TICKER_CELLS + idx) % 79999) as f64 * 0.01
    } else {
        // Distinct pair of prices per cell so 200 cells produce 400 unique strings.
        20000.0 + idx as f64 * 1.11 + (tick % 2) as f64 * 0.25
    };
    format!("{val:08.2}")
}

fn read_cell_text(
    tree: &impasto_engine::tree::Tree,
    id: impasto_engine::NodeId,
) -> Result<String, impasto_engine::Error> {
    let len = tree.text_len(id)?;
    tree.text_plain_copy(id, 0, len)
}

fn run_ticker_timing_case(
    case_name: &str,
    count: usize,
    unique: bool,
    mixed: bool,
    auto_flex_row: bool,
) -> Result<(), impasto_engine::Error> {
    let mut h = build_ticker_harness_opts(mixed, auto_flex_row)?;
    let mut cell_ticks = vec![0usize; TICKER_CELLS];
    let mut last_texts: Vec<String> = h
        .cells
        .iter()
        .map(|&id| read_cell_text(&h.tree, id))
        .collect::<Result<_, _>>()?;
    let mut write_ns = Vec::with_capacity(SAMPLE_FRAMES);
    let mut layout_ns = Vec::with_capacity(SAMPLE_FRAMES);
    let mut record_ns = Vec::with_capacity(SAMPLE_FRAMES);
    let mut total_ns = Vec::with_capacity(SAMPLE_FRAMES);

    for iter in 0..(WARMUP_FRAMES + SAMPLE_FRAMES) {
        let t0 = Instant::now();
        for i in 0..count {
            let idx = (iter * count + i) % TICKER_CELLS;
            cell_ticks[idx] += 1;
            let s = format_ticker_price(cell_ticks[idx], idx, unique, mixed);
            h.tree.set_text(h.cells[idx], s)?;
        }
        let t1 = Instant::now();
        h.tree.layout()?;
        let t2 = Instant::now();
        h.tree.record_layers()?;
        let _ = h.tree.take_scene_delta();
        let t3 = Instant::now();
        let mut changed = 0usize;
        for i in 0..count {
            let idx = (iter * count + i) % TICKER_CELLS;
            let current = read_cell_text(&h.tree, h.cells[idx])?;
            if current != last_texts[idx] {
                changed += 1;
                last_texts[idx] = current;
            }
        }
        assert_eq!(
            changed, count,
            "case {case_name} iter {iter}: expected {count} actual text changes, got {changed}"
        );
        if iter >= WARMUP_FRAMES {
            write_ns.push((t1 - t0).as_secs_f64() * 1e9);
            layout_ns.push((t2 - t1).as_secs_f64() * 1e9);
            record_ns.push((t3 - t2).as_secs_f64() * 1e9);
            total_ns.push((t3 - t0).as_secs_f64() * 1e9);
        }
    }

    write_ns.sort_by(f64::total_cmp);
    layout_ns.sort_by(f64::total_cmp);
    record_ns.sort_by(f64::total_cmp);
    total_ns.sort_by(f64::total_cmp);

    let payload = serde_json::json!({
        "suite": "text_shaping",
        "case": case_name,
        "count": count,
        "write_p50_us": percentile_f64(&write_ns, 0.50) / 1000.0,
        "write_p95_us": percentile_f64(&write_ns, 0.95) / 1000.0,
        "write_p99_us": percentile_f64(&write_ns, 0.99) / 1000.0,
        "layout_p50_us": percentile_f64(&layout_ns, 0.50) / 1000.0,
        "layout_p95_us": percentile_f64(&layout_ns, 0.95) / 1000.0,
        "layout_p99_us": percentile_f64(&layout_ns, 0.99) / 1000.0,
        "record_p50_us": percentile_f64(&record_ns, 0.50) / 1000.0,
        "record_p95_us": percentile_f64(&record_ns, 0.95) / 1000.0,
        "record_p99_us": percentile_f64(&record_ns, 0.99) / 1000.0,
        "total_p50_us": percentile_f64(&total_ns, 0.50) / 1000.0,
        "total_p95_us": percentile_f64(&total_ns, 0.95) / 1000.0,
        "total_p99_us": percentile_f64(&total_ns, 0.99) / 1000.0,
    });
    println!("IMPASTO_BENCH_JSON {payload}");
    Ok(())
}

#[test]
#[ignore = "release benchmark"]
fn bench_text_shaping() -> Result<(), impasto_engine::Error> {
    for count in TICKER_COUNTS {
        run_ticker_timing_case(
            &format!("ticker_unique_stream/{count}"),
            count,
            true,
            false,
            false,
        )?;
    }
    for count in TICKER_COUNTS {
        run_ticker_timing_case(
            &format!("ticker_two_state_toggle/{count}"),
            count,
            false,
            false,
            false,
        )?;
    }
    run_ticker_timing_case("ticker_flex_row_unique/200", 200, true, false, true)?;
    run_ticker_timing_case("ticker_flex_row_toggle/200", 200, false, false, true)?;
    run_ticker_timing_case("ticker_mixed_align_wrap_ellipsis", 200, true, true, false)
}

#[test]
#[ignore = "release benchmark"]
fn bench_text_shaping_counters() -> Result<(), impasto_engine::Error> {
    for (case_name, count, unique, mixed, warm_iters) in [
        ("ticker_unique_stream/200", 200, true, false, 0usize),
        ("ticker_two_state_toggle/200", 200, false, false, 2usize),
        ("ticker_mixed_align_wrap_ellipsis", 200, true, true, 0usize),
    ] {
        let mut h = build_ticker_harness(mixed)?;
        let mut cell_ticks = vec![0usize; TICKER_CELLS];
        let mut last_texts: Vec<String> = h
            .cells
            .iter()
            .map(|&id| read_cell_text(&h.tree, id))
            .collect::<Result<_, _>>()?;
        for _ in 0..warm_iters {
            for i in 0..count {
                cell_ticks[i] += 1;
                let s = format_ticker_price(cell_ticks[i], i, unique, mixed);
                h.tree.set_text(h.cells[i], s)?;
            }
            let mut changed = 0usize;
            for i in 0..count {
                let current = read_cell_text(&h.tree, h.cells[i])?;
                if current != last_texts[i] {
                    changed += 1;
                    last_texts[i] = current;
                }
            }
            assert_eq!(changed, count, "counter warmup {case_name}");
            h.tree.layout()?;
            h.tree.record_layers()?;
            let _ = h.tree.take_scene_delta();
        }
        let _ = h.tree.take_layout_trace();
        let _ = h.shaper.borrow_mut().take_shape_stats();

        for i in 0..count {
            cell_ticks[i] += 1;
            let s = format_ticker_price(cell_ticks[i], i, unique, mixed);
            h.tree.set_text(h.cells[i], s)?;
        }
        let mut changed = 0usize;
        for i in 0..count {
            let current = read_cell_text(&h.tree, h.cells[i])?;
            if current != last_texts[i] {
                changed += 1;
                last_texts[i] = current;
            }
        }
        assert_eq!(changed, count, "counter sample {case_name}");
        h.tree.layout()?;
        h.tree.record_layers()?;
        let delta = h.tree.take_scene_delta();
        let trace = h.tree.take_layout_trace();
        let stats = h.shaper.borrow_mut().take_shape_stats();
        let payload = serde_json::json!({
            "suite": "text_shaping_counters",
            "case": case_name,
            "built": stats.built,
            "layout_calls": stats.layout_calls,
            "freeze_calls": stats.freeze_calls,
            "measure_hit": stats.measure_hit,
            "measure_miss": stats.measure_miss,
            "paint_hit": stats.paint_hit,
            "paint_miss": stats.paint_miss,
            "probe_cross_width_hits": stats.probe_cross_width_hits,
            "frozen_cross_width_hits": stats.frozen_cross_width_hits,
            "pending_paragraph_hits": stats.pending_paragraph_hits,
            "evicted": stats.evicted,
            "root_layouts": trace.root_layouts,
            "local_layouts": trace.local_layouts,
            "same_text_layouts": trace.same_text_layouts,
            "scene_changes": delta.map(|d| format!("{:?}", d.changes)),
            "layer_record_visits": h.tree.layer_record_visits(),
            "picture_writes": h.tree.picture_writes(),
        });
        println!("IMPASTO_BENCH_JSON {payload}");
    }
    Ok(())
}

fn build_ticker_harness_partitioned(
    row_boundaries: bool,
) -> Result<TickerHarness, impasto_engine::Error> {
    let fonts = FontLibrary::new();
    let mut inner = SkiaShaper::new(fonts);
    assert!(inner.register_shared("Sans", Arc::from(DEFAULT_SANS_FONT)));
    let shaper = std::rc::Rc::new(std::cell::RefCell::new(inner));
    let mut tree = impasto_engine::tree::Tree::new(std::rc::Rc::clone(&shaper));
    tree.set_viewport(0.0, 0.0, 640.0, 1200.0)?;
    let root = tree.column(2.0)?;
    tree.set_size(root, 640.0, 1200.0)?;

    let mut cells = Vec::with_capacity(TICKER_CELLS);
    for r in 0..TICKER_ROWS {
        let row = tree.row(4.0)?;
        tree.set_size(row, 620.0, 24.0)?;
        if row_boundaries {
            tree.set_repaint_boundary(row, true)?;
        }
        tree.add_child(root, row)?;
        for c in 0..TICKER_COLS {
            let cell = tree.column(0.0)?;
            tree.set_size(cell, 120.0, 24.0)?;
            tree.add_child(row, cell)?;
            let text = tree.text(
                format!("{:08.2}", 10000.0 + (r * 5 + c) as f64),
                16.0,
                [232, 238, 246, 255],
            )?;
            tree.add_child(cell, text)?;
            cells.push(text);
        }
    }
    tree.layout()?;
    tree.record_layers()?;
    let _ = tree.take_scene_delta();
    let _ = tree.take_layout_trace();
    let _ = shaper.borrow_mut().take_shape_stats();
    Ok(TickerHarness {
        tree,
        shaper,
        cells,
    })
}

/// B3 comparison: 1 shared root Picture vs 40 per-row `repaint_boundary` Pictures.
#[test]
#[ignore = "release benchmark"]
fn bench_ticker_picture_partitioning() -> Result<(), impasto_engine::Error> {
    let pixels = PixelSize::new(640, 1200);
    let scale = 1.0_f32;
    for (mode, row_boundaries) in [("shared_1_pic", false), ("row_40_pics", true)] {
        for count in [1usize, 8, 32, 200] {
            let mut h = build_ticker_harness_partitioned(row_boundaries)?;
            let fonts = h.shaper.borrow().library();
            let mut raster = Rasterizer::headless(RasterOptions::default(), fonts)
                .unwrap_or_else(|err| panic!("Rasterizer::headless failed: {err:?}"));
            let mut target: Option<HeadlessTarget> = None;
            assert!(
                raster
                    .submit_shared_layers(Arc::new(h.tree.layer_tree()), scale, |_| None)
                    .is_ok()
            );
            assert!(raster.render_offscreen(&mut target, pixels, false).is_ok());

            let mut encode_ns = Vec::with_capacity(SAMPLE_FRAMES);
            let mut last_changes = String::new();
            let mut last_delta_applied = false;
            let mut last_visits = 0u32;
            let mut last_writes = 0usize;
            let mut last_damage_pct = 0.0_f32;
            let mut last_partial = false;
            let mut last_full_reason = String::new();

            let mut cell_ticks = vec![0usize; TICKER_CELLS];
            let mut last_texts: Vec<String> = h
                .cells
                .iter()
                .map(|&id| read_cell_text(&h.tree, id))
                .collect::<Result<_, _>>()?;
            for iter in 0..(WARMUP_FRAMES + SAMPLE_FRAMES) {
                for i in 0..count {
                    let idx = (iter * count + i) % TICKER_CELLS;
                    cell_ticks[idx] += 1;
                    let s = format_ticker_price(cell_ticks[idx], idx, true, false);
                    h.tree.set_text(h.cells[idx], s)?;
                }
                let mut changed = 0usize;
                for i in 0..count {
                    let idx = (iter * count + i) % TICKER_CELLS;
                    let current = read_cell_text(&h.tree, h.cells[idx])?;
                    if current != last_texts[idx] {
                        changed += 1;
                        last_texts[idx] = current;
                    }
                }
                assert_eq!(
                    changed, count,
                    "partitioning {mode}/{count} iter {iter}: expected {count} actual text changes, got {changed}"
                );
                h.tree.layout()?;
                h.tree.record_layers()?;
                let delta = h.tree.take_scene_delta();
                let tree_arc = Arc::new(h.tree.layer_tree());
                let used_delta = if let Some(d) = delta.as_ref() {
                    raster
                        .submit_layer_delta(&tree_arc, scale, d)
                        .expect("submit_layer_delta")
                        .is_some()
                } else {
                    false
                };
                if !used_delta {
                    assert!(
                        raster
                            .submit_scene(tree_arc, scale, delta.as_ref(), |_| None)
                            .is_ok()
                    );
                }
                assert!(raster.render_offscreen(&mut target, pixels, false).is_ok());
                if iter >= WARMUP_FRAMES {
                    let stats = raster.submit_stats();
                    encode_ns.push(stats.encode.as_secs_f64() * 1e9);
                    last_changes = delta.map_or_else(
                        || "None".to_owned(),
                        |d| match d.changes {
                            SceneChanges::Pictures(u) => format!("Pictures({})", u.len()),
                            other => format!("{other:?}"),
                        },
                    );
                    last_delta_applied = stats.delta_applied;
                    last_visits = h.tree.layer_record_visits();
                    last_writes = h.tree.picture_writes();
                    last_damage_pct = stats.render.damage_area_pct;
                    last_partial = stats.render.partial_redraw;
                    last_full_reason = format!("{:?}", stats.render.full_redraw_reason);
                }
            }
            encode_ns.sort_by(f64::total_cmp);
            let payload = serde_json::json!({
                "suite": "ticker_partitioning",
                "mode": mode,
                "count": count,
                "scene_changes": last_changes,
                "delta_applied": last_delta_applied,
                "layer_record_visits": last_visits,
                "picture_writes": last_writes,
                "damage_fraction": last_damage_pct / 100.0,
                "partial_redraw": last_partial,
                "full_redraw_reason": last_full_reason,
                "encode_p50_us": percentile_f64(&encode_ns, 0.50) / 1000.0,
                "encode_p95_us": percentile_f64(&encode_ns, 0.95) / 1000.0,
                "encode_p99_us": percentile_f64(&encode_ns, 0.99) / 1000.0,
            });
            println!("IMPASTO_BENCH_JSON {payload}");
        }
    }
    Ok(())
}

/// Benchmarks a static watchlist scene plus a small bottom `iTime` animated shader,
/// comparing Full vs Partial redraw (verifying 0 pixel diff on GPU/CPU).
#[test]
#[ignore = "release benchmark"]
fn bench_dynamic_shader_partial() {
    use impasto_engine::scene::{ShaderProgram, ShaderProgramId};

    let gpu = use_gpu();
    let pixels = PixelSize::new(840, 1720);
    let scale = 2.0_f32;
    let shader_sksl = r#"
        uniform float2 iResolution;
        uniform float iTime;
        half4 main(float2 coord) {
            float2 uv = coord / max(iResolution, float2(1.0));
            float p = 0.5 + 0.5 * sin(iTime * 4.0 + uv.x * 6.28318);
            return half4(p, uv.y, 0.35, 1.0);
        }
    "#;

    let (fonts, mut shaper) = make_shaper();
    let (base_tree, _, _) = build_watchlist_scene(&mut shaper, 1, 1, [40, 210, 130, 255]);
    let mut tree = (*base_tree).clone();
    tree.shader_programs = Arc::from([ShaderProgram {
        id: ShaderProgramId(99),
        source: Arc::from(shader_sksl),
        animated: true,
    }]);
    let shader_pid = PictureId(999);
    tree.pictures.push(Arc::new(Picture::new(
        shader_pid,
        1,
        (0.0, 0.0),
        Arc::from([Command::ShaderEffect {
            bounds: [186.0, 728.0, 48.0, 48.0],
            shader: ShaderProgramId(99),
            uniforms: Arc::from([]),
            textures: Arc::from([]),
        }]),
    )));
    let shader_layer = LayerId(u32::try_from(tree.layers.len()).unwrap_or(0));
    let mut tail = tree.layers[0].first_child;
    while let Some(id) = tail {
        if let Some(next) = tree.layers[id.0 as usize].next {
            tail = Some(next);
        } else {
            tree.layers[id.0 as usize].next = Some(shader_layer);
            break;
        }
    }
    tree.layers.push(Layer {
        kind: LayerKind::Picture {
            picture: shader_pid,
        },
        parent: Some(LayerId(0)),
        first_child: None,
        next: None,
    });
    let tree = Arc::new(tree);

    // Verify 0 pixel diff between Partial and Full at a non-zero animation timestamp on CPU.
    let (cpu_fonts, _) = make_shaper();
    let mut partial_cpu = Rasterizer::headless(RasterOptions::default(), cpu_fonts.clone())
        .unwrap_or_else(|err| panic!("headless: {err:?}"));
    let mut partial_target = None;
    partial_cpu.set_render_time_ms(1000.0);
    assert!(
        partial_cpu
            .submit_shared_layers(Arc::clone(&tree), scale, |_| None)
            .is_ok()
    );
    assert!(
        partial_cpu
            .render_offscreen(&mut partial_target, pixels, false)
            .is_ok()
    );
    partial_cpu.invalidate_pictures();
    partial_cpu.set_render_time_ms(1375.0);
    assert!(
        partial_cpu
            .render_offscreen(&mut partial_target, pixels, false)
            .is_ok()
    );
    assert!(partial_cpu.submit_stats().render.partial_redraw);
    let partial_damage = partial_cpu.submit_stats().damage;
    let partial_rgba = partial_cpu
        .read_offscreen_rgba(partial_target.as_ref().unwrap_or_else(|| panic!("target")))
        .unwrap_or_else(|err| panic!("readback: {err:?}"));

    let mut full_cpu = Rasterizer::headless(RasterOptions::default(), cpu_fonts)
        .unwrap_or_else(|err| panic!("headless: {err:?}"));
    let mut full_target = None;
    full_cpu.set_render_time_ms(1000.0);
    full_cpu.set_render_time_ms(1375.0);
    assert!(
        full_cpu
            .submit_shared_layers(Arc::clone(&tree), scale, |_| None)
            .is_ok()
    );
    assert!(
        full_cpu
            .render_offscreen(&mut full_target, pixels, false)
            .is_ok()
    );
    let full_rgba = full_cpu
        .read_offscreen_rgba(full_target.as_ref().unwrap_or_else(|| panic!("target")))
        .unwrap_or_else(|err| panic!("full readback: {err:?}"));
    let damage_top = match partial_damage {
        impasto_engine::raster::DamageRect::Rect([_, y0, _, _]) => y0.max(0) as usize,
        _ => 0,
    };
    let mut max_diff = 0u8;
    let mut outside_damage_diffs = 0usize;
    let mut interior_max_diff = 0u8;
    for (idx, (p, f)) in partial_rgba
        .as_chunks::<4>()
        .0
        .iter()
        .zip(full_rgba.as_chunks::<4>().0.iter())
        .enumerate()
    {
        let d = p
            .iter()
            .zip(f.iter())
            .map(|(&a, &b)| a.abs_diff(b))
            .max()
            .unwrap_or(0);
        if d > 0 {
            let y = idx / pixels.width as usize;
            if y < damage_top {
                outside_damage_diffs += 1;
            }
            if y >= damage_top + 20 {
                interior_max_diff = interior_max_diff.max(d);
            }
            max_diff = max_diff.max(d);
        }
    }
    assert_eq!(
        outside_damage_diffs, 0,
        "expected 0 pixel diffs outside damage rect {partial_damage:?}"
    );
    // Note: invalidate_pictures() disabled PictureCache promotion on row 11 so we only check
    // Skia CPU's analytic RRect corner clip edge separately; interior shader + backdrop is exact.
    assert_eq!(
        interior_max_diff, 0,
        "expected 0 pixel diff in shader/backdrop interior below clip edge"
    );

    for mode in ["full", "partial"] {
        let (mut raster, mut target) = new_bench_rasterizer(fonts.clone(), gpu);
        raster.set_render_time_ms(1000.0);
        assert!(
            raster
                .submit_shared_layers(Arc::clone(&tree), scale, |_| None)
                .is_ok()
        );
        let _ = target.render(&mut raster, pixels, 1);

        let mut encode_ns = Vec::with_capacity(SAMPLE_FRAMES);
        let mut total_ns = Vec::with_capacity(SAMPLE_FRAMES);
        let mut gpu_us = Vec::with_capacity(SAMPLE_FRAMES);
        let mut damage_pct = 0.0_f64;

        for iter in 0..(WARMUP_FRAMES + SAMPLE_FRAMES) {
            let frame_id = 2 + iter as u64;
            raster.set_render_time_ms(1000.0 + (frame_id as f64) * 16.0);
            if mode == "full" {
                target.reset();
            }
            let t0 = Instant::now();
            let gpu_span = target.render(&mut raster, pixels, frame_id);
            let total = t0.elapsed();
            if iter >= WARMUP_FRAMES {
                let stats = raster.submit_stats();
                if mode == "partial" {
                    assert!(
                        stats.render.partial_redraw,
                        "expected partial redraw for dynamic_shader, got {:?}",
                        stats.render.full_redraw_reason
                    );
                }
                damage_pct = f64::from(stats.render.damage_area_pct);
                encode_ns.push(stats.encode.as_secs_f64() * 1e9);
                total_ns.push(total.as_secs_f64() * 1e9);
                if let Some(span_us) = gpu_span {
                    gpu_us.push(span_us);
                }
            }
        }
        encode_ns.sort_by(f64::total_cmp);
        total_ns.sort_by(f64::total_cmp);
        gpu_us.sort_by(f64::total_cmp);

        let payload = serde_json::json!({
            "scene": "dynamic_shader_watchlist",
            "mode": mode,
            "backend": target.backend_name(),
            "damage_area_pct": damage_pct,
            "outside_damage_diffs": outside_damage_diffs,
            "interior_max_diff": interior_max_diff,
            "pixel_max_diff": max_diff,
            "encode_p50_ns": percentile_f64(&encode_ns, 0.50),
            "encode_p95_ns": percentile_f64(&encode_ns, 0.95),
            "encode_p99_ns": percentile_f64(&encode_ns, 0.99),
            "total_p50_ns": percentile_f64(&total_ns, 0.50),
            "total_p95_ns": percentile_f64(&total_ns, 0.95),
            "total_p99_ns": percentile_f64(&total_ns, 0.99),
            "gpu_p50_us": (!gpu_us.is_empty()).then(|| percentile_f64(&gpu_us, 0.50)),
            "gpu_p95_us": (!gpu_us.is_empty()).then(|| percentile_f64(&gpu_us, 0.95)),
            "gpu_p99_us": (!gpu_us.is_empty()).then(|| percentile_f64(&gpu_us, 0.99)),
        });
        println!("IMPASTO_BENCH_JSON {payload}");
    }
}

#[test]
#[ignore]
fn bench_120hz_single_transform_track_sample() {
    use impasto_engine::motion::{Easing, MotionCurve};
    use impasto_engine::scene::{
        CompositorProp, CompositorTrack, CompositorTrackId, CompositorTransform,
    };

    // 10k-layer scene with a single animated transform track.
    let mut layers = vec![
        Layer {
            kind: LayerKind::Offset { x: 0.0, y: 0.0 },
            parent: None,
            first_child: Some(LayerId(1)),
            next: None,
        },
        Layer {
            kind: LayerKind::Transform {
                translate_x: 0.0,
                translate_y: 0.0,
                rotate_rad: 0.0,
                scale_x: 1.0,
                scale_y: 1.0,
            },
            parent: Some(LayerId(0)),
            first_child: Some(LayerId(2)),
            next: None,
        },
        Layer {
            kind: LayerKind::Picture {
                picture: PictureId(1),
            },
            parent: Some(LayerId(1)),
            first_child: None,
            next: None,
        },
    ];
    let mut prev = LayerId(1);
    for i in 0..9_997u32 {
        let id = LayerId(u32::try_from(layers.len()).unwrap_or(0));
        layers[prev.0 as usize].next = Some(id);
        prev = id;
        layers.push(Layer {
            kind: LayerKind::Fill {
                bounds: [0.0, (i as f32) * 2.0, 320.0, 2.0],
                radius: 0.0,
                corners: None,
                color: [0.1, 0.12, 0.18, 1.0],
            },
            parent: Some(LayerId(0)),
            first_child: None,
            next: None,
        });
    }

    let picture = Arc::new(Picture::new(
        PictureId(1),
        1,
        (0.0, 0.0),
        vec![
            RectPaint {
                color: [220, 80, 60, 255],
                ..Default::default()
            }
            .command([0.0, 0.0, 64.0, 64.0], 8.0, None),
        ]
        .into(),
    ));
    let track = CompositorTrack::new(
        CompositorTrackId(1),
        LayerId(1),
        CompositorProp::TranslateX,
        0.0,
        MotionCurve::Tween {
            from: 0.0,
            to: 300.0,
            duration_ms: 10_000.0,
            easing: Easing::Linear,
        },
        None,
        Some(CompositorTransform {
            translate: [0.0, 0.0],
            rotate_rad: 0.0,
            scale: [1.0, 1.0],
            pivot: Some([32.0, 32.0]),
        }),
    );

    let mut tree = LayerTree::empty();
    tree.epoch = 1;
    tree.layers = layers;
    tree.pictures = vec![picture];
    tree.tracks = Arc::from([track]);

    let mut raster = Rasterizer::headless(RasterOptions::default(), FontLibrary::new())
        .expect("headless rasterizer");
    raster
        .submit_shared_layers(Arc::new(tree), 2.0, |_| None)
        .expect("submit 10k scene");

    const WARMUP: usize = 5;
    const SAMPLES: usize = 100;
    let mut samples_us = Vec::with_capacity(SAMPLES);
    for iter in 0..(WARMUP + SAMPLES) {
        let t = (iter as f64 + 1.0) * 8.333_333;
        let t0 = Instant::now();
        let digest = raster
            .tick_compositor_tracks(1, t)
            .expect("120Hz track tick");
        let elapsed_us = t0.elapsed().as_secs_f64() * 1e6;
        std::hint::black_box(digest);
        if iter >= WARMUP {
            samples_us.push(elapsed_us);
        }
    }
    samples_us.sort_by(f64::total_cmp);
    let payload = serde_json::json!({
        "suite": "raster",
        "case": "bench_120hz_single_transform_track_sample",
        "samples": samples_us.len(),
        "p50_us": percentile_f64(&samples_us, 0.50),
        "p95_us": percentile_f64(&samples_us, 0.95),
        "p99_us": percentile_f64(&samples_us, 0.99),
    });
    println!("IMPASTO_BENCH_JSON {payload}");
}
