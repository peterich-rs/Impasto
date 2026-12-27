//! Release complexity-scenario timing benchmarks for `impasto-engine`.
//!
//! Deliberately has NO `#[global_allocator]` so timing numbers are unskewed (AGENTS.md Rule 5).
//! Run via:
//! `cargo test --release --locked -p impasto-engine --test bench -- --ignored --nocapture --test-threads=1`

#![allow(
    clippy::expect_used,
    clippy::unwrap_used,
    reason = "release timing benchmark harness"
)]

use std::hint::black_box;
use std::time::Instant;

use impasto_engine::input::{Phase, PointerEvent};
use impasto_engine::motion::{AnimProp, Easing, ScrollAxis, Tween};
use impasto_engine::scene::{ScrollCurve, ScrollSource, ScrollTargetProp};
use impasto_engine::text::MonoShaper;
use impasto_engine::tree::{BoundsLink, BoundsLinkMode, Constraint, Tree};

fn percentile_us(sorted: &[f64], p: f64) -> f64 {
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

fn report_bench(case: &str, samples_us: &mut [f64]) {
    samples_us.sort_by(f64::total_cmp);
    let p50 = percentile_us(samples_us, 0.50);
    let p95 = percentile_us(samples_us, 0.95);
    let p99 = percentile_us(samples_us, 0.99);
    println!(
        "IMPASTO_BENCH_JSON {{\"suite\":\"engine\",\"case\":\"{case}\",\"samples\":{},\"p50_us\":{p50:.3},\"p95_us\":{p95:.3},\"p99_us\":{p99:.3}}}",
        samples_us.len()
    );
}

#[test]
#[ignore]
fn bench_10k_nodes_2_platform_views_5_motions() {
    let mut tree = Tree::new(MonoShaper::new());
    tree.set_viewport(0.0, 0.0, 1280.0, 800.0)
        .expect("viewport");
    let root = tree.column(0.0).expect("root");
    let mut motion_targets = Vec::with_capacity(5);
    let mut pv_targets = Vec::with_capacity(2);

    // 100 columns x 100 leaves = 10,000 leaf nodes (+ 101 containers).
    for group in 0..100usize {
        let col = tree.column(0.0).expect("col");
        tree.add_child(root, col).expect("add col");
        for item in 0..100usize {
            let leaf = tree.sized(24.0, 12.0).expect("leaf");
            tree.add_child(col, leaf).expect("add leaf");
            if (group == 20 || group == 75) && item == 50 {
                pv_targets.push(leaf);
            }
            if group < 5 && item == 10 {
                motion_targets.push(leaf);
            }
        }
    }
    for &pv in &pv_targets {
        tree.set_platform_view(pv, "webview")
            .expect("platform view");
    }
    for (idx, &node) in motion_targets.iter().enumerate() {
        tree.animate_timing(
            node,
            AnimProp::TranslateX,
            Tween {
                from: 0.0,
                to: 120.0 + (idx as f32) * 10.0,
                duration_ms: 10_000.0,
                easing: Easing::Linear,
            },
            0.0,
        )
        .expect("animate motion");
    }
    tree.layout().expect("layout");
    tree.record_layers().expect("initial record");

    const WARMUP: usize = 3;
    const SAMPLES: usize = 15;
    let mut samples_us = Vec::with_capacity(SAMPLES);
    for round in 0..(WARMUP + SAMPLES) {
        let t = 16.0 * (round as f64 + 1.0);
        let _ = tree.tick_motions(t);
        let start = Instant::now();
        tree.record_layers().expect("record layers");
        let layers = tree.layer_tree();
        let elig = tree.compositor_eligibility(&layers.tracks, |_| false);
        let elapsed_us = start.elapsed().as_secs_f64() * 1e6;
        let _ = black_box(elig);
        if round >= WARMUP {
            samples_us.push(elapsed_us);
        }
    }
    report_bench(
        "bench_10k_nodes_2_platform_views_5_motions",
        &mut samples_us,
    );
}

#[test]
#[ignore]
fn bench_1000_run_owners_full_record() {
    let mut tree = Tree::new(MonoShaper::new());
    tree.set_viewport(0.0, 0.0, 1280.0, 2000.0)
        .expect("viewport");
    let root = tree.column(0.0).expect("root");
    let mut owners = Vec::with_capacity(1000);
    for i in 0..1000usize {
        let owner = tree.opacity(220).expect("opacity owner");
        let card = tree.sized(200.0, 16.0).expect("card");
        tree.set_class_str(
            card,
            if i % 2 == 0 {
                "bg-red-500"
            } else {
                "bg-blue-500"
            },
        )
        .expect("card style");
        tree.add_child(owner, card).expect("add card");
        tree.add_child(root, owner).expect("add owner");
        owners.push(owner);
    }
    tree.layout().expect("layout");
    tree.record_layers().expect("initial record");

    const WARMUP: usize = 3;
    const SAMPLES: usize = 15;
    let mut samples_us = Vec::with_capacity(SAMPLES);
    for round in 0..(WARMUP + SAMPLES) {
        // Flip viewport slightly and re-layout so `record_layers()` executes a full record across all 1,000 run owners.
        let vy = (round % 2) as f32;
        tree.set_viewport(0.0, vy, 1280.0, 2000.0)
            .expect("viewport");
        tree.layout().expect("layout");
        let start = Instant::now();
        tree.record_layers().expect("full record");
        let elapsed_us = start.elapsed().as_secs_f64() * 1e6;
        black_box(tree.layer_tree().layers.len());
        if round >= WARMUP {
            samples_us.push(elapsed_us);
        }
    }
    report_bench("bench_1000_run_owners_full_record", &mut samples_us);
}

#[test]
#[ignore]
fn bench_retire_2000_subtree_50_motions_20_rules_20_constraints() {
    const WARMUP: usize = 2;
    const SAMPLES: usize = 10;
    let mut samples_us = Vec::with_capacity(SAMPLES);

    for round in 0..(WARMUP + SAMPLES) {
        let mut tree = Tree::new(MonoShaper::new());
        tree.set_viewport(0.0, 0.0, 1280.0, 800.0)
            .expect("viewport");
        let root = tree.column(0.0).expect("root");
        let scroller = tree.scroll_with(ScrollAxis::Vertical).expect("scroll");
        tree.set_size(scroller, 400.0, 400.0).expect("scroll size");
        tree.add_child(root, scroller).expect("add scroller");

        let subtree = tree.column(0.0).expect("subtree");
        tree.add_child(scroller, subtree).expect("add subtree");

        let mut nodes = Vec::with_capacity(2000);
        for _ in 0..2000 {
            let n = tree.sized(100.0, 20.0).expect("node");
            tree.add_child(subtree, n).expect("add node");
            nodes.push(n);
        }
        // 50 active motions
        for (idx, &node) in nodes.iter().take(50).enumerate() {
            tree.animate_timing(
                node,
                AnimProp::TranslateY,
                Tween {
                    from: 0.0,
                    to: 50.0 + (idx as f32),
                    duration_ms: 5_000.0,
                    easing: Easing::Linear,
                },
                0.0,
            )
            .expect("animate");
        }
        // 20 scroll binding rules
        for &node in nodes.iter().skip(50).take(20) {
            tree.add_scroll_binding(
                scroller,
                ScrollSource::Y,
                node,
                ScrollTargetProp::TranslateY,
                ScrollCurve::Linear {
                    factor: 0.25,
                    offset: 0.0,
                    maximum: None,
                },
            )
            .expect("scroll binding");
        }
        // 20 bounds constraints
        for pair in 0..20usize {
            let target = nodes[100 + pair * 2];
            let follower = nodes[100 + pair * 2 + 1];
            tree.set_constraint(
                follower,
                Some(Constraint::Bounds(BoundsLink {
                    target,
                    space: subtree,
                    mode: BoundsLinkMode::MatchRect,
                    animate: None,
                })),
            )
            .expect("constraint");
        }
        tree.layout().expect("layout");

        let start = Instant::now();
        tree.remove(scroller, subtree).expect("remove subtree");
        let discarded = tree.discard(subtree).expect("discard subtree");
        let elapsed_us = start.elapsed().as_secs_f64() * 1e6;
        black_box(discarded);
        if round >= WARMUP {
            samples_us.push(elapsed_us);
        }
    }
    report_bench(
        "bench_retire_2000_subtree_50_motions_20_rules_20_constraints",
        &mut samples_us,
    );
}

#[test]
#[ignore]
fn bench_hit_test_80_svg_clip_paths_20_polygons() {
    let mut tree = Tree::new(MonoShaper::new());
    tree.set_viewport(0.0, 0.0, 400.0, 400.0).expect("viewport");
    let root = tree.view().expect("root");
    tree.set_size(root, 400.0, 400.0).expect("root size");

    // 80 SVG path() clip-path nodes stacked over the probe point (every distinct path stresses TLS cache).
    for i in 0..80usize {
        let node = tree.sized(200.0, 200.0).expect("svg clip node");
        let dx = (i % 10) as f32;
        let dy = (i / 10) as f32;
        let path_str = format!(
            "path('M {dx} {dy} L {} {dy} L {} {} L {dx} {} Z')",
            120.0 + dx,
            120.0 + dx,
            120.0 + dy,
            120.0 + dy
        );
        let patch = impasto_engine::style::StylePatch::parse([
            (
                "position",
                impasto_engine::style::StyleValue::Str("absolute"),
            ),
            ("left", impasto_engine::style::StyleValue::Number(0.0)),
            ("top", impasto_engine::style::StyleValue::Number(0.0)),
            (
                "clipPath",
                impasto_engine::style::StyleValue::Str(&path_str),
            ),
        ])
        .expect("svg clip patch");
        tree.set_inline_style(node, Some(patch))
            .expect("set svg clip style");
        tree.add_child(root, node).expect("add svg clip node");
    }

    // 20 CSS polygon() clip-path nodes stacked over the probe point.
    for i in 0..20usize {
        let node = tree.sized(200.0, 200.0).expect("poly clip node");
        let off = i % 5;
        let poly_str = format!(
            "polygon({}% 0%, 100% {}%, {}% 100%, 0% {}%)",
            5 + off,
            10 + off,
            95 - off,
            90 - off
        );
        let patch = impasto_engine::style::StylePatch::parse([
            (
                "position",
                impasto_engine::style::StyleValue::Str("absolute"),
            ),
            ("left", impasto_engine::style::StyleValue::Number(0.0)),
            ("top", impasto_engine::style::StyleValue::Number(0.0)),
            (
                "clipPath",
                impasto_engine::style::StyleValue::Str(&poly_str),
            ),
        ])
        .expect("poly clip patch");
        tree.set_inline_style(node, Some(patch))
            .expect("set poly clip style");
        tree.add_child(root, node).expect("add poly clip node");
    }
    tree.layout().expect("layout");

    const WARMUP: usize = 5;
    const SAMPLES: usize = 40;
    let mut samples_us = Vec::with_capacity(SAMPLES);
    for round in 0..(WARMUP + SAMPLES) {
        // Probe point outside all 100 clips so hit-testing walks through all 80 SVG paths + 20 polygons.
        let x = 180.0 + ((round % 5) as f32);
        let y = 180.0 + (((round / 5) % 5) as f32);
        let start = Instant::now();
        let gestures = tree.pointer(PointerEvent::new(Phase::Move, x, y, (round as f64) * 8.0));
        let elapsed_us = start.elapsed().as_secs_f64() * 1e6;
        black_box(gestures);
        if round >= WARMUP {
            samples_us.push(elapsed_us);
        }
    }
    report_bench(
        "bench_hit_test_80_svg_clip_paths_20_polygons",
        &mut samples_us,
    );
}
