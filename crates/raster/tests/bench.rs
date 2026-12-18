//! Release microbenchmarks for `impasto-raster` (CPU `HeadlessTarget` and Metal GPU).
//!
//! Run via:
//! `IMPASTO_TEST_GPU=1 cargo test --release --locked -p impasto-raster --test bench -- --ignored --nocapture --test-threads=1`

use std::sync::Arc;
use std::time::Instant;

use engine::scene::{
    BackdropMaterial, Command, Layer, LayerId, LayerKind, LayerTree, Picture, PictureId,
    PictureUpdate, RectPaint, SceneChanges, SceneDelta, TextStyle,
};
use engine::text::{Shaper as _, metrics_key};
#[cfg(any(target_os = "ios", target_os = "macos"))]
use impasto_raster::MetalOffscreenTarget;
use impasto_raster::{
    DEFAULT_SANS_FONT, FontLibrary, HeadlessTarget, PixelSize, RasterOptions, Rasterizer,
    SkiaShaper,
};

const WARMUP_FRAMES: usize = 8;
const SAMPLE_FRAMES: usize = 40;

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
            "total_p50_ns": percentile_f64(&total_ns, 0.50),
            "total_p90_ns": percentile_f64(&total_ns, 0.90),
            "total_p95_ns": percentile_f64(&total_ns, 0.95),
            "gpu_p50_us": (!gpu_us.is_empty()).then(|| percentile_f64(&gpu_us, 0.50)),
            "gpu_p95_us": (!gpu_us.is_empty()).then(|| percentile_f64(&gpu_us, 0.95)),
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
            "total_p50_ns": percentile_f64(&total_ns, 0.50),
            "total_p95_ns": percentile_f64(&total_ns, 0.95),
            "gpu_p50_us": (!gpu_us.is_empty()).then(|| percentile_f64(&gpu_us, 0.50)),
            "gpu_p95_us": (!gpu_us.is_empty()).then(|| percentile_f64(&gpu_us, 0.95)),
        });
        println!("IMPASTO_BENCH_JSON {payload}");
    }
}
