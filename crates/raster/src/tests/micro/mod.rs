use std::{sync::Arc, time::Duration};

use engine::scene::{
    BACKDROP_TEXTURE, CanvasIsolation, Command, CompositorProp, Extrapolate, LayerId, LayerKind,
    PiecewiseColorMap, ScrollBinding, ScrollCurve, ScrollTargetProp,
};

use super::{
    harness::{
        self, BenchConfig, FrameAction, FrameStep,
        assets::{ImageLibrary, cjk, mixed, sans},
        scene_builder::{
            BACKDROP_SHADER, CLOCK_SHADER, SAMPLE_SHADER, SceneBuilder, canvas, effect, group,
            patch, shader, transform,
        },
        workloads::{bars, stroke, track, vectors},
    },
    p0::bench_text,
    rect, tree,
};
use crate::{FontLibrary, PixelSize};

mod migrated;
mod wave;

fn execute(
    fonts: FontLibrary,
    config: &BenchConfig<'_>,
    script: impl FnMut(u32) -> FrameStep,
    images: &ImageLibrary,
) -> serde_json::Value {
    let report = harness::drive(&mut harness::headless(fonts), config, script, |key| {
        images.get(key)
    });
    harness::emit(&report);
    report
}

fn full(scene: &Arc<engine::scene::LayerTree>) -> FrameStep {
    FrameAction::full(Arc::clone(scene)).into()
}

fn delta(scene: &Arc<engine::scene::LayerTree>, delta: engine::scene::SceneDelta) -> FrameStep {
    FrameAction::SubmitDelta {
        tree: Arc::clone(scene),
        delta,
        require_hit: true,
    }
    .into()
}

#[test]
#[ignore = "GPU microbenchmark"]
fn micro_resident_rect_static_vs_dynamic() {
    let config = BenchConfig::micro(
        "resident_rect_static_vs_dynamic",
        60,
        PixelSize::new(960, 720),
    );
    let mut builder = SceneBuilder::new(1);
    builder.picture(
        LayerId(0),
        (0..20_000u16)
            .map(|i| {
                let mut draw = rect(
                    [f32::from(i % 160) * 6.0, f32::from(i / 160) * 5.0, 5.0, 4.0],
                    [80, 110, 140, 255],
                );
                if let Command::Rect { corner_radius, .. } = &mut draw {
                    *corner_radius = f32::from(i % 2);
                }
                draw
            })
            .collect::<Vec<_>>(),
    );
    let highlights = |frame: u32| -> Arc<[Command]> {
        let phase = f32::from(u16::try_from(frame).unwrap());
        (0..50u16)
            .map(|i| {
                rect(
                    [20.0 + 11.0 * f32::from(i) + phase, 320.0, 7.0, 30.0],
                    [255, 205, 92, 144],
                )
            })
            .collect()
    };
    let layer = builder.picture(LayerId(0), highlights(0));
    let mut scene = Arc::new(builder.tree);
    let report = execute(
        FontLibrary::new(),
        &config,
        |frame| {
            if frame < 3 {
                return full(&scene);
            }
            let update = patch(
                Arc::make_mut(&mut scene),
                vec![layer],
                [(1, highlights(frame))],
            );
            delta(&scene, update)
        },
        &ImageLibrary::default(),
    );
    for sample in &report["samples"].as_array().unwrap()[3..] {
        let r = &sample["counters"];
        assert!(r["resident_draws"].as_u64().unwrap() > 0, "{r}");
        assert!(r["vertex_bytes"].as_u64().unwrap() < 8192, "{r}");
    }
}

#[test]
#[ignore = "GPU microbenchmark"]
fn micro_view_uniform_thrash_64_transforms() {
    let (fonts, mut shaper) = sans();
    let config = BenchConfig::micro(
        "view_uniform_thrash_64_transforms",
        60,
        PixelSize::new(768, 512),
    );
    let label = bench_text(&mut shaper, "Slot".into(), 11.0, 64.0, false);
    let scene = Arc::new(tree(
        1,
        (0..64u16)
            .flat_map(|i| {
                group(
                    transform(
                        f32::from(i % 8) * 96.0,
                        f32::from(i / 8) * 64.0,
                        f32::from(i) * 0.002,
                        1.0,
                        1.0,
                    ),
                    group(
                        Command::clip([0.0, 0.0, 92.0, 60.0], 7.0, None),
                        [
                            rect([2.0, 2.0, 88.0, 56.0], [43, 72, 99, 255]),
                            canvas(
                                [0.0, 15.0, 80.0, 40.0],
                                vec![stroke(24, [80.0, 40.0], i, i % 2 == 0)],
                                CanvasIsolation::Shared,
                            ),
                            label.clone(),
                        ],
                    ),
                )
            })
            .collect::<Vec<_>>(),
    ));
    execute(fonts, &config, |_| full(&scene), &ImageLibrary::default());
}

#[test]
#[ignore = "GPU microbenchmark"]
fn micro_glyph_budget_backpressure_burst() {
    let (fonts, mut shaper) = sans();
    let mut config = BenchConfig::micro(
        "glyph_budget_backpressure_burst",
        6,
        PixelSize::new(2048, 2048),
    );
    config.dpr = 2.0;
    config.prepare_budget = Some(Duration::from_millis(2));
    config.golden_frames = &[0, 1];
    let baseline = Arc::new(tree(
        1,
        [rect([0.0, 0.0, 1024.0, 1024.0], [30, 62, 120, 255])],
    ));
    let corpus: Arc<str> = format!("{} 👩‍💻", cjk(4000)).into();
    let commands = (0..12u16)
        .flat_map(|index| {
            group(
                transform(
                    f32::from(index % 3) * 340.0,
                    f32::from(index / 3) * 245.0,
                    0.0,
                    1.0,
                    1.0,
                ),
                [bench_text(
                    &mut shaper,
                    Arc::clone(&corpus),
                    9.0 + f32::from(index),
                    335.0,
                    false,
                )],
            )
        })
        .collect::<Vec<_>>();
    let scene = Arc::new(tree(2, commands));
    let report = execute(
        fonts,
        &config,
        |frame| {
            if frame == 0 {
                full(&baseline)
            } else {
                full(&scene)
            }
        },
        &ImageLibrary::default(),
    );
    assert_ne!(
        report["samples"][0]["pixel_sha256"],
        report["samples"][1]["pixel_sha256"]
    );
    assert_eq!(report["samples"][1]["resources_pending"], true);
}

#[test]
#[ignore = "GPU microbenchmark"]
fn micro_canvas_stroke_segments_20k() {
    let config = BenchConfig::micro("canvas_stroke_segments_20k", 60, PixelSize::new(960, 640));
    let ops = (0..20)
        .map(|i| stroke(1_000, [900.0, 530.0], i, i % 2 == 0))
        .collect();
    let picture = group(
        Command::clip([12.0, 12.0, 936.0, 610.0], 16.0, None),
        [canvas(
            [14.0, 17.0, 930.0, 600.0],
            ops,
            CanvasIsolation::Shared,
        )],
    );
    let report = moving_canvas(&config, picture, false);
    for sample in report["samples"].as_array().unwrap() {
        assert_eq!(sample["counters"]["canvas_msaa_passes"], 0, "{sample}");
        assert_eq!(sample["counters"]["main_passes"], 1, "{sample}");
    }
}

#[test]
#[ignore = "GPU microbenchmark"]
fn micro_canvas_vector_asset_instancing_1000() {
    let config = BenchConfig::micro(
        "canvas_vector_asset_instancing_1000",
        60,
        PixelSize::new(960, 640),
    );
    let mut scene = Arc::new(tree(
        1,
        [canvas(
            [0.0, 0.0, 960.0, 640.0],
            vectors(1000, [940.0, 620.0]).collect(),
            CanvasIsolation::Shared,
        )],
    ));
    let report = execute(
        FontLibrary::new(),
        &config,
        |frame| {
            if frame != 0 && frame % 5 == 0 {
                let count = if frame % 10 == 0 { 1000 } else { 1020 };
                let commands = [canvas(
                    [0.0, 0.0, 960.0, 640.0],
                    vectors(count, [940.0, 620.0]).collect(),
                    CanvasIsolation::Shared,
                )];
                let update = patch(
                    Arc::make_mut(&mut scene),
                    vec![LayerId(0)],
                    [(0, commands.into())],
                );
                delta(&scene, update)
            } else {
                full(&scene)
            }
        },
        &ImageLibrary::default(),
    );
    assert!(
        report["samples"][1]["counters"]["resident_draws"]
            .as_u64()
            .unwrap()
            > 0
    );
}

#[test]
#[ignore = "GPU microbenchmark"]
fn micro_canvas_rect_batch_30k() {
    let config = BenchConfig::micro("canvas_rect_batch_30k", 60, PixelSize::new(1280, 800));
    moving_canvas(
        &config,
        vec![canvas(
            [0.0, 0.0, 1280.0, 800.0],
            (0..3u16)
                .map(|i| {
                    bars(
                        10_000,
                        [0.0, f32::from(i) * 200.0, 1260.0, 185.0],
                        f32::from(i % 2) * 2.0,
                    )
                })
                .collect(),
            CanvasIsolation::Shared,
        )],
        true,
    );
}

fn moving_canvas(config: &BenchConfig<'_>, picture: Vec<Command>, zoom: bool) -> serde_json::Value {
    let mut builder = SceneBuilder::new(1);
    let parent = builder.layer(Some(LayerId(0)), LayerKind::Offset { x: 0.0, y: 0.0 });
    builder.picture(parent, picture);
    let mut scene = Arc::new(builder.tree);
    execute(
        FontLibrary::new(),
        config,
        |frame| {
            if frame < 3 {
                return full(&scene);
            }
            let shift = f32::from(u16::try_from(frame).unwrap()) * 0.125;
            let tree = Arc::make_mut(&mut scene);
            if zoom {
                tree.layers[1].kind = LayerKind::Transform {
                    translate_x: shift,
                    translate_y: shift,
                    rotate_rad: 0.0,
                    scale_x: 1.0 + shift * 0.02,
                    scale_y: 1.0,
                };
                tree.epoch += 1;
                full(&scene)
            } else {
                tree.layers[1].kind = LayerKind::Offset { x: shift, y: shift };
                let update = patch(tree, vec![parent], []);
                delta(&scene, update)
            }
        },
        &ImageLibrary::default(),
    )
}

#[test]
#[ignore = "GPU microbenchmark"]
fn micro_shader_effect_chain_and_backdrop() {
    let config = BenchConfig::micro(
        "shader_effect_chain_and_backdrop",
        60,
        PixelSize::new(640, 480),
    );
    let commands = (0..16u16).map(|i| {
        let bounds = [
            20.0 + f32::from(i % 4) * 151.0,
            16.0 + f32::from(i / 4) * 110.0,
            135.0,
            90.0,
        ];
        match i {
            0..=7 => effect(
                1,
                bounds,
                &[0.65],
                &["wheel", "frame", "avatar-1", "avatar-10"],
            ),
            8..=11 => effect(2, bounds, &[], &[]),
            _ => effect(3, bounds, &[], &[BACKDROP_TEXTURE]),
        }
    });
    let mut scene = tree(
        1,
        std::iter::once(rect([0.0, 0.0, 640.0, 480.0], [21, 71, 122, 255]))
            .chain(commands)
            .collect::<Vec<_>>(),
    );
    scene.shader_programs = [
        shader(1, SAMPLE_SHADER, false),
        shader(2, CLOCK_SHADER, true),
        shader(3, BACKDROP_SHADER, false),
    ]
    .into();
    let scene = Arc::new(scene);
    let report = execute(
        FontLibrary::new(),
        &config,
        |frame| {
            if frame < 2 {
                full(&scene)
            } else {
                FrameAction::TickRenderClock(f64::from(frame) * 8.33).into()
            }
        },
        &ImageLibrary::standard(),
    );
    assert!(
        report["samples"]
            .as_array()
            .unwrap()
            .iter()
            .all(|sample| sample["counters"]["shader_effect_passes"] == 16)
    );
}

#[test]
#[ignore = "GPU microbenchmark"]
fn micro_attachment_pool_size_churn() {
    let config = BenchConfig::micro("attachment_pool_size_churn", 60, PixelSize::new(1280, 800));
    execute(
        FontLibrary::new(),
        &config,
        |frame| {
            let frame = u16::try_from(frame).unwrap();
            let commands = (0..32u16)
                .flat_map(|i| {
                    let x = f32::from(i % 8) * 150.0;
                    let y = f32::from(i / 8) * 188.0;
                    let w = 128.0 + f32::from((frame * 17 + i * 7) % 257);
                    let h = 96.0 + f32::from((frame * 13 + i * 5) % 193);
                    let shell = if i % 2 == 0 {
                        Command::PushBlur {
                            x,
                            y,
                            w,
                            h,
                            sigma: 3.0,
                        }
                    } else {
                        Command::PushOpacity {
                            x,
                            y,
                            w,
                            h,
                            alpha: 172,
                        }
                    };
                    group(
                        shell,
                        [
                            rect([x, y, w, h], [80, 150, 199, 211]),
                            rect([x + 10.0, y + 10.0, w / 2.0, h / 2.0], [220, 70, 93, 150]),
                        ],
                    )
                })
                .collect::<Vec<_>>();
            FrameAction::full(Arc::new(tree(u64::from(frame) + 1, commands))).into()
        },
        &ImageLibrary::default(),
    );
}

#[test]
#[ignore = "GPU microbenchmark"]
fn micro_delta_vs_full_5000_layers() {
    for incremental in [true, false] {
        let name = if incremental {
            "delta_vs_full_5000_layers"
        } else {
            "full_5000_layers"
        };
        let config = BenchConfig::micro(name, 60, PixelSize::new(800, 600));
        let mut builder = SceneBuilder::new(1);
        let mut offsets = Vec::new();
        for i in 0..500u16 {
            let parent = builder.layer(
                Some(LayerId(0)),
                LayerKind::Offset {
                    x: f32::from(i % 25) * 32.0,
                    y: f32::from(i / 25) * 30.0,
                },
            );
            offsets.push(parent);
            for j in 0u16..if i == 499 { 8 } else { 9 } {
                builder.picture(
                    parent,
                    [rect(
                        [f32::from(j) * 2.0, f32::from(j) * 2.0, 7.0, 7.0],
                        [160, 191, 94, 189],
                    )],
                );
            }
        }
        assert_eq!(builder.tree.layers.len(), 5000);
        let mut scene = Arc::new(builder.tree);
        let report = execute(
            FontLibrary::new(),
            &config,
            |frame| {
                if frame == 0 {
                    return full(&scene);
                }
                let tree = Arc::make_mut(&mut scene);
                for id in &offsets[..3] {
                    if let LayerKind::Offset { x, .. } = &mut tree.layers[id.0 as usize].kind {
                        *x += 0.25;
                    }
                }
                let leaf = tree.layers[offsets[0].0 as usize].first_child.unwrap();
                let commands: Arc<[_]> = [rect(
                    [
                        1.0,
                        2.0,
                        5.0 + f32::from(u16::try_from(frame % 8).unwrap()),
                        7.0,
                    ],
                    [160, 191, 94, 189],
                )]
                .into();
                let update = patch(
                    tree,
                    vec![offsets[0], offsets[1], offsets[2], leaf],
                    [(0, commands)],
                );
                if incremental {
                    delta(&scene, update)
                } else {
                    full(&scene)
                }
            },
            &ImageLibrary::default(),
        );
        if incremental {
            for sample in &report["samples"].as_array().unwrap()[1..] {
                assert_eq!(sample["counters"]["delta_applied"], true);
                assert_eq!(sample["counters"]["picture_rebuilt"], 1);
            }
        }
    }
}

#[test]
#[ignore = "GPU microbenchmark"]
fn micro_compositor_tracks_64_concurrent() {
    let (fonts, mut shaper) = sans();
    let config = BenchConfig::micro(
        "compositor_tracks_64_concurrent",
        120,
        PixelSize::new(900, 640),
    );
    let mut builder = SceneBuilder::new(1);
    let mut tracks = Vec::new();
    for i in 0..64u16 {
        let [x, y] = [f32::from(i % 8) * 112.0, f32::from(i / 8) * 80.0];
        let anchor = builder.layer(Some(LayerId(0)), LayerKind::Offset { x, y });
        let (kind, prop, from, to) = match i % 4 {
            0 => (
                LayerKind::Offset { x: 0.0, y: 0.0 },
                CompositorProp::ScrollY,
                0.0,
                20.0,
            ),
            1 => (
                LayerKind::Transform {
                    translate_x: 0.0,
                    translate_y: 0.0,
                    rotate_rad: 0.0,
                    scale_x: 1.0,
                    scale_y: 1.0,
                },
                CompositorProp::Rotate,
                0.0,
                0.3,
            ),
            2 => (
                LayerKind::Transform {
                    translate_x: 0.0,
                    translate_y: 0.0,
                    rotate_rad: 0.0,
                    scale_x: 1.0,
                    scale_y: 1.0,
                },
                CompositorProp::Scale,
                1.0,
                1.13,
            ),
            _ => (
                LayerKind::Opacity {
                    x: 0.0,
                    y: 0.0,
                    w: 100.0,
                    h: 74.0,
                    alpha: 255,
                },
                CompositorProp::Opacity,
                1.0,
                0.65,
            ),
        };
        let layer = builder.layer(Some(anchor), kind);
        let mut current = track(i, layer, prop, from, to);
        if prop == CompositorProp::ScrollY {
            let blur = builder.layer(
                Some(layer),
                LayerKind::Blur {
                    x: 4.0,
                    y: 8.0,
                    w: 44.0,
                    h: 15.0,
                    sigma: 1.0,
                },
            );
            let fill = builder.layer(
                Some(blur),
                LayerKind::Fill {
                    bounds: [4.0, 8.0, 44.0, 15.0],
                    radius: 2.0,
                    corners: None,
                    color: [0.3, 0.05, 0.1, 0.65],
                },
            );
            current.scroll_bindings = [
                ScrollBinding {
                    layer: blur,
                    prop: ScrollTargetProp::BlurSigma,
                    curve: Arc::new(ScrollCurve::Linear {
                        factor: 0.08,
                        offset: 1.0,
                        maximum: Some(3.0),
                    }),
                    transform: None,
                    scroll: None,
                },
                ScrollBinding {
                    layer: fill,
                    prop: ScrollTargetProp::BackgroundColor,
                    curve: Arc::new(ScrollCurve::Color(
                        PiecewiseColorMap::new(
                            Box::new([0.0, 20.0]),
                            Box::new([[0.3, 0.05, 0.1, 0.65], [0.11, 0.38, 0.2, 0.8]]),
                            Extrapolate::Clamp,
                        )
                        .unwrap(),
                    )),
                    transform: None,
                    scroll: None,
                },
            ]
            .into();
        }
        tracks.push(current);
        builder.picture(
            layer,
            [bench_text(&mut shaper, mixed(i), 10.0, 100.0, false)],
        );
        for j in 0u16..if i < 39 { 75 } else { 74 } {
            builder.picture(
                layer,
                [rect(
                    [
                        f32::from(j % 12) * 8.0,
                        22.0 + f32::from(j / 12) * 6.0,
                        7.0,
                        5.0,
                    ],
                    [40, 120, 166, 230],
                )],
            );
        }
    }
    assert_eq!(builder.tree.layers.len(), 5000);
    builder.tree.tracks = tracks.into();
    let scene = Arc::new(builder.tree);
    execute(
        fonts,
        &config,
        |frame| {
            if frame == 0 {
                full(&scene)
            } else {
                FrameAction::SampleTracks {
                    epoch: scene.epoch,
                    target_ms: f64::from(frame) * 8.33,
                }
                .into()
            }
        },
        &ImageLibrary::default(),
    );
}
