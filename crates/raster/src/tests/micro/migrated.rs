use super::super::harness::{
    BenchConfig,
    assets::{cjk, sans},
    scene_builder::{SceneBuilder, patch},
};
use super::super::{
    harness as benchmark,
    p0::{bench_text, canvas, fill_path, gradient, path, rounded, shadowed},
    *,
};
use super::{delta, full};

#[test]
#[ignore = "GPU microbenchmark"]
fn micro_scroll_1000_cards() {
    micro_card_scroll(1_000, 10.0);
}

#[test]
#[ignore = "GPU microbenchmark"]
fn micro_scroll_10000_cards() {
    micro_card_scroll(10_000, 100.0);
}

fn micro_card_scroll(count: u16, scroll_per_frame: f32) {
    let fonts = FontLibrary::new();
    let mut shaper = ParleyShaper::new(fonts.clone());
    assert!(shaper.register("Sans", ROBOTO));
    let text = bench_text(&mut shaper, Arc::from("Card"), 14.0, 140.0, false);
    let mut commands = Vec::new();
    for index in 0..count {
        commands.push(Command::PushTransform {
            translate_x: f32::from(index % 4) * 160.0,
            translate_y: f32::from(index / 4) * 60.0,
            rotate_rad: 0.0,
            scale_x: 1.0,
            scale_y: 1.0,
        });
        let mut card = shadowed([0.0, 0.0, 140.0, 54.0]);
        if let Command::Rect {
            gradient: brush,
            corner_radius,
            stroke_width,
            stroke_color,
            ..
        } = &mut card
        {
            *brush = Some(gradient());
            *corner_radius = 7.0;
            *stroke_width = 1.0;
            *stroke_color = [190, 200, 220, 255];
        }
        commands.extend([
            card,
            rounded([0.0, 0.0, 140.0, 54.0], 7.0),
            Command::Image {
                x: 100.0,
                y: 8.0,
                w: 28.0,
                h: 28.0,
                source: Arc::from("avatar"),
                mode: ContentMode::Fill,
                required: true,
            },
            text.clone(),
            Command::Pop,
            Command::Pop,
        ]);
    }
    let commands: Arc<[Command]> = commands.into();
    let mut raster = benchmark::headless(fonts.clone());
    benchmark::run(
        &mut raster,
        &format!("scroll_{count}_cards"),
        120,
        PixelSize::new(640, 720),
        |frame| {
            let mut scene = tree(1, Arc::clone(&commands));
            scene.root = LayerId(1);
            scene.layers[0].parent = Some(scene.root);
            scene.layers.push(Layer {
                kind: LayerKind::Offset {
                    x: 0.0,
                    y: -(frame as f32) * scroll_per_frame,
                },
                parent: None,
                first_child: Some(LayerId(0)),
                next: None,
            });
            scene
        },
    );
    let delta_name = format!("scroll_{count}_cards_delta");
    let config = BenchConfig::micro(&delta_name, 120, PixelSize::new(640, 720));
    let mut builder = SceneBuilder::new(1);
    builder.picture(LayerId(0), commands);
    let mut scene = Arc::new(builder.tree);
    let report = benchmark::drive(
        &mut benchmark::headless(fonts),
        &config,
        |frame| {
            if frame == 0 {
                return full(&scene);
            }
            let tree = Arc::make_mut(&mut scene);
            tree.layers[0].kind = LayerKind::Offset {
                x: 0.0,
                y: -(frame as f32) * scroll_per_frame,
            };
            let update = patch(tree, vec![LayerId(0)], []);
            delta(&scene, update)
        },
        |_| Some(benchmark::default_image()),
    );
    benchmark::emit(&report);
    assert!(
        report["samples"]
            .as_array()
            .unwrap()
            .iter()
            .all(|frame| { frame["counters"]["draws"].as_u64().unwrap() <= 240 })
    );
}

#[test]
#[ignore = "GPU microbenchmark"]
fn micro_dense_text_wall() {
    let fonts = FontLibrary::new();
    let mut shaper = ParleyShaper::new(fonts.clone());
    assert!(shaper.register("Sans", ROBOTO));
    let mut text: String = (0x4e00..0x4e00 + 500).filter_map(char::from_u32).collect();
    text.push_str(" abcdefghijklmnopqrstuvwxyz 🌈🧑🏽‍💻❤️🎨");
    let text: Arc<str> = text.into();
    let mut raster = benchmark::headless(fonts);
    benchmark::run(
        &mut raster,
        "dense_text_wall",
        30,
        PixelSize::new(800, 680),
        |frame| {
            let command = bench_text(
                &mut shaper,
                Arc::clone(&text),
                20.0 + (frame % 8) as f32,
                784.0,
                true,
            );
            tree(u64::from(frame), [command])
        },
    );
}

#[test]
#[ignore = "GPU microbenchmark"]
fn micro_backdrop_blur_overlays() {
    let mut raster = benchmark::headless(FontLibrary::new());
    benchmark::run(
        &mut raster,
        "backdrop_blur_overlays",
        60,
        PixelSize::new(800, 600),
        |frame| {
            let mut commands = vec![Command::Fill {
                color: [44, 60, 90, 255],
            }];
            for index in 0..20u16 {
                commands.push(rect(
                    [f32::from(index) * 45.0 - frame as f32, 0.0, 20.0, 600.0],
                    [180, 100, 50, 255],
                ));
            }
            for index in 0..3u16 {
                let [x, y, w, h] = [
                    80.0 + f32::from(index) * 160.0,
                    80.0 + f32::from(index) * 130.0,
                    240.0,
                    120.0,
                ];
                commands.extend([
                    rounded([x, y, w, h], 16.0),
                    Command::PushBackdropBlur {
                        x,
                        y,
                        w,
                        h,
                        sigma: 9.0,
                    },
                    rect([x, y, w, h], [255, 255, 255, 50]),
                    Command::Pop,
                    Command::Pop,
                ]);
            }
            tree(u64::from(frame), commands)
        },
    );
}

#[test]
#[ignore = "GPU microbenchmark"]
fn micro_canvas_500_paths() {
    let mut raster = benchmark::headless(FontLibrary::new());
    benchmark::run(
        &mut raster,
        "canvas_500_paths",
        60,
        PixelSize::new(720, 480),
        |frame| {
            let mut ops = vec![CanvasOp::Clip {
                path: path([20.0, 20.0, 650.0, 400.0]),
            }];
            ops.extend((0..500u16).map(|index| {
                let y = f32::from(index % 125) * 3.0 + 20.0;
                let shift = (frame / 10) as f32;
                let curve = CanvasPath {
                    fill: FillRule::NonZero,
                    verbs: Arc::from([
                        PathVerb::Move(20.0, y),
                        PathVerb::Cubic(160.0, y - shift, 440.0, y + 8.0, 660.0, y),
                        PathVerb::Line(660.0, y + 2.0),
                        PathVerb::Line(20.0, y + 2.0),
                        PathVerb::Close,
                    ]),
                };
                let mode = match index % 101 {
                    99 => CanvasComposite::Screen,
                    100 => CanvasComposite::Lighter,
                    _ => CanvasComposite::SourceOver,
                };
                fill_path(curve, [70, 100, 220, 128], mode)
            }));
            ops.push(CanvasOp::Clear {
                x: 5.0,
                y: 5.0,
                w: 30.0,
                h: 30.0,
                ctm: crate::compiler::IDENTITY,
            });
            tree(u64::from(frame / 10), [canvas(ops, 720.0, 480.0)])
        },
    );
}

#[test]
#[ignore = "3x GPU glyph atlas workload"]
fn micro_cjk_atlas_scroll_3x() {
    let (fonts, mut shaper) = sans();
    let mut config = BenchConfig::micro("cjk_atlas_scroll_3x", 24, PixelSize::new(900, 1800));
    config.dpr = 3.0;
    let label = bench_text(&mut shaper, cjk(2048).into(), 14.0, 300.0, false);
    let mut builder = SceneBuilder::new(1);
    builder.picture(LayerId(0), [label]);
    let mut scene = Arc::new(builder.tree);
    let mut host = benchmark::headless(fonts);
    let report = benchmark::drive(
        &mut host,
        &config,
        |frame| {
            if frame == 0 {
                return full(&scene);
            }
            let tree = Arc::make_mut(&mut scene);
            tree.layers[0].kind = LayerKind::Offset {
                x: 0.0,
                y: -f32::from(u16::try_from(frame).unwrap()) * 24.5,
            };
            let update = patch(tree, vec![LayerId(0)], []);
            delta(&scene, update)
        },
        |_| None,
    );
    benchmark::emit(&report);
    assert!(
        report["samples"]
            .as_array()
            .unwrap()
            .iter()
            .any(|sample| { sample["counters"]["atlas_uploads"].as_u64().unwrap() > 0 })
    );
}
