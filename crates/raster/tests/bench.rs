#![allow(clippy::expect_used, reason = "benchmark test harness")]

use std::hint::black_box;
use std::sync::Arc;
use std::time::{Duration, Instant};

use engine::scene::{
    Command, Layer, LayerId, LayerKind, LayerTree, Picture, PictureId, TextOverflow, TextStyle,
};
use engine::text::{SINGLE_LINE_MAX, Shaper, metrics_key};
use engine::tree::Tree;
use raster::{FontLibrary, ParleyShaper, PixelSize, RasterOptions, Rasterizer, Status};

const ROBOTO: &[u8] = raster::DEFAULT_SANS_FONT;

fn parley_with_roboto(fonts: FontLibrary) -> ParleyShaper {
    let mut shaper = ParleyShaper::new(fonts);
    assert!(shaper.register("Sans", ROBOTO));
    shaper
}

fn summarize(samples: &mut [Duration]) -> (u128, u128, u128) {
    samples.sort_unstable();
    let min = samples[0].as_nanos();
    let med = samples[samples.len() / 2].as_nanos();
    let max = samples[samples.len() - 1].as_nanos();
    (min, med, max)
}

#[test]
#[ignore]
fn bench_parley_measure() {
    let style_single = Arc::new(TextStyle {
        family: Some("Sans".to_owned()),
        ..TextStyle::default()
    });
    let style_wrap_ellipsis = Arc::new(TextStyle {
        family: Some("Sans".to_owned()),
        max_lines: Some(2),
        overflow: TextOverflow::Ellipsis,
        ..TextStyle::default()
    });

    let rounds = 7_usize;

    let mut ascii_cold_samples = Vec::with_capacity(rounds);
    for round in 0..rounds {
        let mut shaper = parley_with_roboto(FontLibrary::new());
        let keys: Vec<_> = (0..200)
            .map(|i| {
                metrics_key(
                    Arc::from(format!("Action Button #{i}")),
                    Arc::clone(&style_single),
                    &[],
                    14.0,
                    SINGLE_LINE_MAX,
                )
            })
            .collect();
        let started = Instant::now();
        let mut width_sum = 0.0_f32;
        for key in &keys {
            let m = shaper.metrics(key);
            width_sum += m.size.width;
        }
        let elapsed = started.elapsed();
        assert!(width_sum > 2000.0);
        black_box(width_sum);
        if round > 0 {
            ascii_cold_samples.push(elapsed);
        }
    }

    let mut ascii_ticker_samples = Vec::with_capacity(rounds);
    let mut ticker_shaper = parley_with_roboto(FontLibrary::new());
    for round in 0..rounds {
        let base = round * 1000;
        let keys: Vec<_> = (0..1000)
            .map(|i| {
                metrics_key(
                    Arc::from(format!("Price: ${}.{:02}", 1000 + base + i, i % 100)),
                    Arc::clone(&style_single),
                    &[],
                    13.0,
                    SINGLE_LINE_MAX,
                )
            })
            .collect();
        let started = Instant::now();
        let mut width_sum = 0.0_f32;
        for key in &keys {
            let m = ticker_shaper.metrics(key);
            width_sum += m.size.width;
        }
        let elapsed = started.elapsed();
        assert!(width_sum > 10_000.0);
        black_box(width_sum);
        if round > 0 {
            ascii_ticker_samples.push(elapsed);
        }
    }

    let mut wrapped_ellipsis_samples = Vec::with_capacity(rounds);
    for round in 0..rounds {
        let mut shaper = parley_with_roboto(FontLibrary::new());
        let keys: Vec<_> = (0..50)
            .map(|i| {
                metrics_key(
                    Arc::from(format!(
                        "Notification #{i}: deployment finished cleanly across 12 cluster nodes with zero regressions"
                    )),
                    Arc::clone(&style_wrap_ellipsis),
                    &[],
                    14.0,
                    180.0,
                )
            })
            .collect();
        let started = Instant::now();
        let mut height_sum = 0.0_f32;
        for key in &keys {
            let m = shaper.metrics(key);
            height_sum += m.size.height;
        }
        let elapsed = started.elapsed();
        assert!(height_sum > 400.0);
        black_box(height_sum);
        if round > 0 {
            wrapped_ellipsis_samples.push(elapsed);
        }
    }

    let mut complex_cjk_samples = Vec::with_capacity(rounds);
    for round in 0..rounds {
        let mut shaper = parley_with_roboto(FontLibrary::new());
        let keys: Vec<_> = (0..50)
            .map(|i| {
                metrics_key(
                    Arc::from(format!("第{i}条状态更新：性能基线测试 100% 完成")),
                    Arc::clone(&style_single),
                    &[],
                    14.0,
                    220.0,
                )
            })
            .collect();
        let started = Instant::now();
        let mut width_sum = 0.0_f32;
        for key in &keys {
            let m = shaper.metrics(key);
            width_sum += m.size.width;
        }
        let elapsed = started.elapsed();
        assert!(width_sum > 100.0);
        black_box(width_sum);
        if round > 0 {
            complex_cjk_samples.push(elapsed);
        }
    }

    let mut monospace_samples = Vec::with_capacity(rounds);
    #[cfg(target_os = "macos")]
    let mono_bytes = std::fs::read("/System/Library/Fonts/SFNSMono.ttf").ok();
    #[cfg(not(target_os = "macos"))]
    let mono_bytes: Option<Vec<u8>> = None;
    let style_mono = Arc::new(TextStyle {
        family: Some("Monospace".to_owned()),
        ..TextStyle::default()
    });
    for round in 0..rounds {
        let mut shaper = parley_with_roboto(FontLibrary::new());
        let mono_font = mono_bytes.as_deref().unwrap_or(ROBOTO);
        assert!(shaper.register("Monospace", mono_font));
        let keys: Vec<_> = (0..100)
            .map(|i| {
                metrics_key(
                    Arc::from(format!(
                        "0x{i:04x} frame_ms={:.2} status=ok",
                        i as f32 * 0.25
                    )),
                    Arc::clone(&style_mono),
                    &[],
                    12.0,
                    SINGLE_LINE_MAX,
                )
            })
            .collect();
        let started = Instant::now();
        let mut width_sum = 0.0_f32;
        for key in &keys {
            let m = shaper.metrics(key);
            width_sum += m.size.width;
        }
        let elapsed = started.elapsed();
        assert!(width_sum > 1000.0);
        black_box(width_sum);
        if round > 0 {
            monospace_samples.push(elapsed);
        }
    }

    let mut tree_parley_samples = Vec::with_capacity(rounds);
    for round in 0..rounds {
        let shaper = parley_with_roboto(FontLibrary::new());
        let mut tree = Tree::new(shaper);
        tree.set_viewport(0.0, 0.0, 800.0, 600.0).expect("viewport");
        let root = tree.column(4.0).expect("root");
        let mut texts = Vec::with_capacity(200);
        for i in 0..200 {
            let row = tree.row(8.0).expect("row");
            let label = tree
                .text(
                    format!("Card Title #{i} (round {round})"),
                    14.0,
                    [255, 255, 255, 255],
                )
                .expect("text");
            tree.set_grow(label, 1.0).expect("grow");
            let badge = tree.sized(48.0, 20.0).expect("badge");
            tree.add_child(row, label).expect("add label");
            tree.add_child(row, badge).expect("add badge");
            tree.add_child(root, row).expect("add row");
            texts.push(label);
        }
        let started = Instant::now();
        tree.flush_styles().expect("flush");
        tree.layout().expect("layout");
        tree.record_layers().expect("record");
        let elapsed = started.elapsed();
        let r = tree.rect(texts[199]).expect("last text rect");
        assert!(r.w > 0.0 && r.h > 0.0);
        if round > 0 {
            tree_parley_samples.push(elapsed);
        }
    }

    for (label, mut samples) in [
        ("ascii_labels_200_cold", ascii_cold_samples),
        ("ascii_ticker_1000", ascii_ticker_samples),
        ("wrapped_ellipsis_50", wrapped_ellipsis_samples),
        ("complex_cjk_50", complex_cjk_samples),
        ("monospace_labels_100", monospace_samples),
        ("tree_text_layout_200_parley", tree_parley_samples),
    ] {
        let (min_ns, med_ns, max_ns) = summarize(&mut samples);
        println!(
            "IMPASTO_BENCH_JSON {}",
            serde_json::json!({
                "suite": "measure",
                "case": label,
                "rounds": samples.len(),
                "min_ns": min_ns,
                "median_ns": med_ns,
                "max_ns": max_ns,
            })
        );
    }
}

struct CardsScene {
    tree: Tree,
    scroll: engine::NodeId,
    cards: Vec<engine::NodeId>,
    titles: Vec<engine::NodeId>,
}

fn build_200_cards_scene_with_fonts(fonts: FontLibrary) -> CardsScene {
    let shaper = parley_with_roboto(fonts);
    let mut tree = Tree::new(shaper);
    tree.set_viewport(0.0, 0.0, 800.0, 500.0).expect("viewport");
    let scroll = tree.scroll().expect("scroll");
    let root = tree.column(6.0).expect("root");
    tree.add_child(scroll, root).expect("scroll root");

    let mut cards = Vec::with_capacity(200);
    let mut titles = Vec::with_capacity(200);
    for i in 0..200 {
        let card = tree.decorated([30, 41, 59, 255], 8.0).expect("card");
        tree.set_padding(card, 8.0).expect("padding");
        let row = tree.row(8.0).expect("row");
        let title = tree
            .text(format!("Service Node #{i}"), 14.0, [248, 250, 252, 255])
            .expect("title");
        let sub = tree
            .text(
                format!("Latency {:.1} ms", 0.5 + (i % 9) as f32 * 0.1),
                12.0,
                [148, 163, 184, 255],
            )
            .expect("sub");
        let pill = tree.decorated([34, 197, 94, 255], 4.0).expect("pill");
        tree.set_size(pill, 40.0, 18.0).expect("pill size");
        tree.add_child(row, title).expect("add title");
        tree.add_child(row, sub).expect("add sub");
        tree.add_child(row, pill).expect("add pill");
        tree.add_child(card, row).expect("add row");
        tree.add_child(root, card).expect("add card");
        cards.push(card);
        titles.push(title);
    }
    tree.flush_styles().expect("flush");
    tree.layout().expect("layout");
    CardsScene {
        tree,
        scroll,
        cards,
        titles,
    }
}

#[test]
#[ignore]
fn bench_render_scene_cpu() {
    let rounds = 7_usize;

    let mut cold_samples = Vec::with_capacity(rounds);
    for round in 0..rounds {
        let mut scene = build_200_cards_scene_with_fonts(FontLibrary::new());
        let started = Instant::now();
        scene.tree.record_layers().expect("record_layers");
        let layers = scene.tree.layer_tree();
        let elapsed = started.elapsed();
        assert!(!layers.pictures.is_empty());
        black_box(&layers);
        if round > 0 {
            cold_samples.push(elapsed);
        }
    }

    let mut scene = build_200_cards_scene_with_fonts(FontLibrary::new());
    scene.tree.record_layers().expect("initial record");
    let _ = scene.tree.take_scene_delta();

    let mut incr_1_color_samples = Vec::with_capacity(rounds);
    for round in 0..rounds {
        let c = if round % 2 == 0 {
            [59, 130, 246, 255]
        } else {
            [30, 41, 59, 255]
        };
        scene.tree.set_color(scene.cards[10], c).expect("set_color");
        let started = Instant::now();
        scene.tree.record_layers().expect("record");
        let delta = scene.tree.take_scene_delta();
        let elapsed = started.elapsed();
        black_box(delta);
        if round > 0 {
            incr_1_color_samples.push(elapsed);
        }
    }

    let mut incr_1_text_samples = Vec::with_capacity(rounds);
    for round in 0..rounds {
        scene
            .tree
            .set_text(scene.titles[10], format!("Service Node #10 ({round})"))
            .expect("set_text");
        let started = Instant::now();
        scene.tree.layout().expect("layout");
        scene.tree.record_layers().expect("record");
        let delta = scene.tree.take_scene_delta();
        let elapsed = started.elapsed();
        black_box(delta);
        if round > 0 {
            incr_1_text_samples.push(elapsed);
        }
    }

    let mut incr_20_color_samples = Vec::with_capacity(rounds);
    for round in 0..rounds {
        let c = if round % 2 == 0 {
            [99, 102, 241, 255]
        } else {
            [30, 41, 59, 255]
        };
        let started = Instant::now();
        for &card in scene.cards.iter().take(20) {
            scene.tree.set_color(card, c).expect("set_color");
        }
        scene.tree.record_layers().expect("record");
        let delta = scene.tree.take_scene_delta();
        let elapsed = started.elapsed();
        black_box(delta);
        if round > 0 {
            incr_20_color_samples.push(elapsed);
        }
    }

    for (label, mut samples) in [
        ("record_cold_200cards", cold_samples),
        ("record_incr_1card_color", incr_1_color_samples),
        ("record_incr_1card_text", incr_1_text_samples),
        ("record_incr_20cards_color", incr_20_color_samples),
    ] {
        let (min_ns, med_ns, max_ns) = summarize(&mut samples);
        println!(
            "IMPASTO_BENCH_JSON {}",
            serde_json::json!({
                "suite": "render_cpu",
                "case": label,
                "rounds": samples.len(),
                "min_ns": min_ns,
                "median_ns": med_ns,
                "max_ns": max_ns,
            })
        );
    }
}

#[test]
#[ignore = "explicit GPU benchmark"]
fn bench_render_scene_gpu() {
    let fonts = FontLibrary::new();
    let mut raster = match Rasterizer::headless(RasterOptions::default(), fonts.clone()) {
        Ok(raster) => raster,
        Err(Status::NoDevice(backend)) if std::env::var_os("IMPASTO_TEST_GPU").is_none() => {
            eprintln!("headless {backend:?} unavailable");
            return;
        }
        Err(error) => panic!("headless renderer: {error}"),
    };

    let size = PixelSize::new(1600, 1000);
    let scale = 2.0_f32;
    let mut scene = build_200_cards_scene_with_fonts(fonts);
    scene.tree.record_layers().expect("record");
    let _ = scene.tree.take_scene_delta();
    let base_tree = Arc::new(scene.tree.layer_tree());

    let rounds = 7_usize;
    let mut target = None;
    let mut cold_gpu_samples = Vec::with_capacity(rounds);
    for round in 0..rounds {
        raster.invalidate_pictures();
        target = None;
        let started = Instant::now();
        raster
            .submit_shared_layers(Arc::clone(&base_tree), scale, |_| None)
            .expect("submit cold");
        raster
            .render_offscreen(&mut target, size, false)
            .expect("render cold");
        let elapsed = started.elapsed();
        if round == 0 {
            assert!(
                raster.submit_stats().atlas.uploads > 0,
                "cold GPU render uploaded zero glyphs"
            );
        }
        if round > 0 {
            cold_gpu_samples.push(elapsed);
        }
    }
    let rgba = raster
        .read_offscreen_rgba(target.as_ref().expect("offscreen target"))
        .expect("readback");
    assert!(
        rgba.as_chunks::<4>().0.iter().any(|px| px[3] > 0),
        "cold render produced empty image"
    );

    let mut incr_color_samples = Vec::with_capacity(rounds);
    for round in 0..rounds {
        let c = if round % 2 == 0 {
            [59, 130, 246, 255]
        } else {
            [30, 41, 59, 255]
        };
        scene.tree.set_color(scene.cards[0], c).expect("set_color");
        scene.tree.record_layers().expect("record");
        let delta = scene.tree.take_scene_delta();
        let next_tree = Arc::new(scene.tree.layer_tree());

        let started = Instant::now();
        let applied = delta.as_ref().and_then(|d| {
            raster
                .submit_layer_delta(&next_tree, scale, d)
                .ok()
                .flatten()
        });
        if applied.is_none() {
            raster
                .submit_scene(next_tree, scale, delta.as_ref(), |_| None)
                .expect("submit delta");
        }
        raster
            .render_offscreen(&mut target, size, false)
            .expect("render delta");
        let elapsed = started.elapsed();
        if round > 0 {
            incr_color_samples.push(elapsed);
        }
    }

    let mut scroll_samples = Vec::with_capacity(rounds);
    for round in 0..rounds {
        scene
            .tree
            .set_scroll_offset(scene.scroll, 0.0, (round as f32 + 1.0) * 8.0)
            .expect("scroll");
        scene.tree.record_layers().expect("record");
        let delta = scene.tree.take_scene_delta();
        let next_tree = Arc::new(scene.tree.layer_tree());

        let started = Instant::now();
        let applied = delta.as_ref().and_then(|d| {
            raster
                .submit_layer_delta(&next_tree, scale, d)
                .ok()
                .flatten()
        });
        if applied.is_none() {
            raster
                .submit_scene(next_tree, scale, delta.as_ref(), |_| None)
                .expect("submit scroll");
        }
        raster
            .render_offscreen(&mut target, size, false)
            .expect("render scroll");
        let elapsed = started.elapsed();
        if round > 0 {
            scroll_samples.push(elapsed);
        }
    }

    let min_size = PixelSize::new(128, 64);
    let mut min_target = None;
    let mut minimal_samples = Vec::with_capacity(120);
    for round in 0..132_u64 {
        let minimal_scene = LayerTree {
            hidden_image_demands: Vec::new(),
            layers: vec![Layer {
                kind: LayerKind::Picture {
                    picture: PictureId(1),
                },
                parent: None,
                first_child: None,
                next: None,
            }],
            pictures: vec![Arc::new(Picture::new(
                PictureId(1),
                round + 1,
                (0.0, 0.0),
                Arc::from([Command::Rect {
                    x: 4.0 + (round % 3) as f32,
                    y: 4.0,
                    w: 8.0,
                    h: 8.0,
                    color: [255, 80, 10, 255],
                    corner_radius: 0.0,
                    stroke_width: 0.0,
                    stroke_color: [0; 4],
                    gradient: None,
                    shadow: None,
                    box_shadows: Arc::from([]),
                }]),
            ))],
            root: LayerId(0),
            epoch: round + 1,
            ..LayerTree::empty()
        };
        let started = Instant::now();
        raster
            .submit_layers(&minimal_scene, 2.0, |_| None)
            .expect("submit minimal");
        raster
            .render_offscreen(&mut min_target, min_size, false)
            .expect("render minimal");
        let elapsed = started.elapsed();
        if round >= 12 {
            minimal_samples.push(elapsed);
        }
    }

    for (label, mut samples) in [
        ("gpu_cold_200cards", cold_gpu_samples),
        ("gpu_incr_1card_color", incr_color_samples),
        ("gpu_incr_scroll", scroll_samples),
        ("gpu_minimal_draw", minimal_samples),
    ] {
        let (min_ns, med_ns, max_ns) = summarize(&mut samples);
        println!(
            "IMPASTO_BENCH_JSON {}",
            serde_json::json!({
                "suite": "render_gpu",
                "case": label,
                "rounds": samples.len(),
                "min_ns": min_ns,
                "median_ns": med_ns,
                "max_ns": max_ns,
            })
        );
    }
}
