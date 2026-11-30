use std::sync::Arc;

use engine::scene::{
    CanvasBrush, CanvasComposite, CanvasIsolation, CanvasOp, CanvasPaint, ColorStop, Command,
    ContentMode, Gradient, LayerId, LayerKind,
};

use super::super::{
    harness::{
        FrameAction,
        assets::{ImageLibrary, map_path, vector_asset},
        scene_builder::{IDENTITY, SceneBuilder, canvas, group, image, patch},
        workloads::{canvas_label, stroke, vectors},
    },
    p0::bench_text,
    rect,
};
use super::{Run, delta, full, shift};

pub(super) fn cad(run: Run) {
    let config = run.config("mega_vector_map_cad", 60, [2560, 1600], 2.0, false);
    run.execute(&config, |shaper| {
        let [w, h] = if run.smoke {
            [640.0, 480.0]
        } else {
            [1280.0, 800.0]
        };
        let mut builder = SceneBuilder::new(1);
        let camera = builder.layer(
            Some(LayerId(0)),
            LayerKind::Transform {
                translate_x: 0.0,
                translate_y: 0.0,
                rotate_rad: 0.0,
                scale_x: 1.0,
                scale_y: 1.0,
            },
        );
        let stops: Arc<_> = [
            ColorStop::srgb(0.0, [37, 103, 128, 245]),
            ColorStop::srgb(1.0, [67, 166, 107, 232]),
        ]
        .into();
        let polygons = (0..run.count(800, 48))
            .map(|i| {
                let x = f32::from(i % 37) * w / 38.0;
                let y = f32::from((i / 37) % 29) * h / 30.0;
                let brush = match i % 3 {
                    0 => CanvasBrush::Linear {
                        start: [x, y],
                        end: [x + 38.0, y + 23.0],
                        stops: Arc::clone(&stops),
                    },
                    1 => CanvasBrush::Radial {
                        start: [x + 10.0, y + 5.0],
                        start_radius: 0.0,
                        end: [x + 18.0, y + 11.0],
                        end_radius: 25.0,
                        stops: Arc::clone(&stops),
                    },
                    _ => CanvasBrush::Conic {
                        center: [x + 15.0, y + 10.0],
                        angle: 0.18,
                        stops: Arc::clone(&stops),
                    },
                };
                CanvasOp::Fill {
                    path: map_path(&vector_asset(i % 16), [1.8, 0.0, 0.0, 1.4, x, y]),
                    paint: CanvasPaint {
                        brush,
                        alpha: 230,
                        composite: CanvasComposite::SourceOver,
                    },
                }
            })
            .collect();
        builder.picture(
            camera,
            [canvas([0.0, 0.0, w, h], polygons, CanvasIsolation::Shared)],
        );
        let road = (0..run.count(3_000, 75))
            .filter_map(|i| {
                let CanvasOp::StrokeSegments {
                    mut points,
                    polyline,
                    closed,
                    width,
                    cap,
                    join,
                    miter_limit,
                    dash,
                    paint,
                } = stroke(7, [w / 6.0, h / 17.0], i, i % 3 == 0)
                else {
                    return None;
                };
                for point in Arc::make_mut(&mut points) {
                    point[0] += f32::from(i % 37) * w / 44.0;
                    point[1] += f32::from((i / 37) % 27) * h / 29.0;
                }
                Some(CanvasOp::StrokeSegments {
                    points,
                    polyline,
                    closed,
                    width,
                    cap,
                    join,
                    miter_limit,
                    dash,
                    paint,
                })
            })
            .collect();
        builder.picture(
            camera,
            [canvas([0.0, 0.0, w, h], road, CanvasIsolation::Shared)],
        );
        let mut marks = vec![CanvasOp::Save];
        for scale in [46.0, 45.0, 44.0] {
            marks.push(CanvasOp::Clip {
                path: map_path(
                    &vector_asset(3),
                    [w / scale, 0.0, 0.0, h / scale, w * 0.22, h * 0.19],
                ),
            });
        }
        marks.extend(vectors(run.count(400, 50), [w, h]));
        marks.push(CanvasOp::Restore);
        marks.extend((0..run.count(150, 18)).map(|i| {
            canvas_label(
                shaper,
                format!("Road {i:03}").into(),
                [
                    f32::from(i.wrapping_mul(37) % 400) / 400.0 * w,
                    f32::from(i.wrapping_mul(13) % 430) / 430.0 * h,
                ],
                f32::from(i % 9) * 0.22,
            )
        }));
        builder.picture(
            camera,
            [canvas([0.0, 0.0, w, h], marks, CanvasIsolation::Shared)],
        );
        builder.picture(
            camera,
            [canvas(
                [w * 0.3, h * 0.26, w * 0.33, h * 0.35],
                vec![
                    CanvasOp::SolidRect {
                        bounds: [8.0, 8.0, 150.0, 90.0],
                        radius: 12.0,
                        color: [148, 80, 151, 220],
                        alpha: 240,
                    },
                    CanvasOp::Clear {
                        x: 38.0,
                        y: 32.0,
                        w: 70.0,
                        h: 33.0,
                        ctm: IDENTITY,
                    },
                ],
                CanvasIsolation::Isolated,
            )],
        );
        let highlight_index = builder.tree.pictures.len();
        let highlight = builder.picture(
            camera,
            [rect([20.0, 30.0, 40.0, 40.0], [222, 117, 72, 110])],
        );
        let mut scene = Arc::new(builder.tree);
        (ImageLibrary::default(), move |frame| {
            if frame < run.dynamic_start() {
                return full(&scene);
            }
            let tree = Arc::make_mut(&mut scene);
            let phase = f32::from(u16::try_from(frame).unwrap()) / 60.0;
            tree.layers[camera.0 as usize].kind = LayerKind::Transform {
                translate_x: phase * 21.0,
                translate_y: phase * -53.0,
                rotate_rad: 0.0,
                scale_x: 1.0 + phase * 0.35,
                scale_y: 1.0 + phase * 0.35,
            };
            let changed = if frame == 4 || frame % 10 == 0 {
                vec![(
                    highlight_index,
                    Arc::from([rect(
                        [20.0 + phase * 61.0, 30.0, 40.0, 40.0],
                        [222, 117, 72, 110],
                    )]),
                )]
            } else {
                Vec::new()
            };
            // Scale changes revalidate the prepared picture scale for the scene.
            let damage = patch(tree, vec![camera, highlight], changed);
            FrameAction::SubmitFull {
                tree: Arc::clone(&scene),
                delta: Some(damage),
            }
            .into()
        })
    });
}

pub(super) fn interleave(run: Run) {
    let config = run.config("mega_state_interleave_breaker", 60, [1440, 900], 1.0, false);
    run.execute(&config, |shaper| {
        let [w, h] = if run.smoke {
            [640.0, 480.0]
        } else {
            [1440.0, 900.0]
        };
        let mut builder = SceneBuilder::new(1);
        let offset = builder.layer(Some(LayerId(0)), LayerKind::Offset { x: 0.0, y: 0.0 });
        let label = bench_text(shaper, "slot".into(), 11.0, 60.0, false);
        let gradient = Gradient::Linear {
            start: [0.0, 0.0],
            end: [0.9, 1.0],
            stops: (0..32u8)
                .map(|i| {
                    ColorStop::srgb(
                        f32::from(i) / 31.0,
                        [40 + 5 * i, 190 - 4 * i, 70 + 3 * i, 255],
                    )
                })
                .collect(),
        };
        let commands = (0..run.count(250, 35))
            .flat_map(|i| {
                let x = f32::from(i % 18) * w / 18.0;
                let y = f32::from((i / 18) % 16) * h / 16.0;
                let shape = |dx, color| {
                    let mut command = rect([x + dx, y + 8.0, 19.0, 19.0], color);
                    if let Command::Rect { corner_radius, .. } = &mut command {
                        *corner_radius = 6.0;
                    }
                    command
                };
                let mut ramp = shape(11.0, [201, 155, 69, 213]);
                if let Command::Rect { gradient: fill, .. } = &mut ramp {
                    *fill = Some(gradient.clone());
                }
                let mut shadow = shape(20.0, [55, 99, 110, 172]);
                if let Command::Rect { box_shadows, .. } = &mut shadow {
                    *box_shadows = [engine::scene::BoxShadow {
                        offset: [0.0, 3.0],
                        blur_sigma: 2.0,
                        spread: 1.0,
                        color: [25, 30, 67, 130],
                    }]
                    .into();
                }
                let mut text = label.clone();
                if let Command::Text { x: tx, y: ty, .. } = &mut text {
                    *tx = x + 29.0;
                    *ty = y + 7.0;
                }
                [
                    shape(0.0, [50, 161, 196, 255]),
                    ramp,
                    shadow,
                    text,
                    image(
                        format!("avatar-{}", i % 16),
                        [x + 36.0, y + 21.0, 22.0, 22.0],
                        ContentMode::Fill,
                    ),
                    canvas(
                        [x + 11.0, y + 18.0, 30.0, 27.0],
                        vec![stroke(1, [22.0, 19.0], i, false)],
                        CanvasIsolation::Shared,
                    ),
                    super::super::harness::scene_builder::transform(0.25, 0.5, 0.0, 1.0, 1.0),
                    shape(42.0, [230, 99, 65, 175]),
                    Command::Pop,
                ]
            })
            .collect::<Vec<_>>();
        builder.picture(offset, commands);
        let mut scene = Arc::new(builder.tree);
        (ImageLibrary::standard(), move |frame| {
            if frame < run.dynamic_start() {
                full(&scene)
            } else {
                shift(
                    &mut scene,
                    offset,
                    0.5 + f32::from(u16::try_from(frame % 4).unwrap()) * 0.125,
                    0.0,
                )
            }
        })
    });
}

pub(super) fn overdraw(run: Run) {
    let config = run.config("mega_overdraw_clip_depth", 60, [2560, 1440], 2.0, false);
    run.execute(&config, |shaper| {
        let [w, h] = if run.smoke {
            [640.0, 480.0]
        } else {
            [1280.0, 720.0]
        };
        let mut builder = SceneBuilder::new(1);
        let root = LayerId(0);
        let expensive = bench_text(
            shaper,
            "Inaccessible / ".repeat(145).into(),
            18.0,
            525.0,
            false,
        );
        for branch in 0..8u16 {
            let mut parent = builder.layer(Some(root), LayerKind::Offset { x: 0.0, y: 0.0 });
            for depth in 0..32u16 {
                let kind = match depth % 3 {
                    0 => LayerKind::Transform {
                        translate_x: 0.0,
                        translate_y: 0.0,
                        rotate_rad: 0.0,
                        scale_x: 1.0,
                        scale_y: 1.0,
                    },
                    1 => LayerKind::Clip {
                        x: 0.0,
                        y: 0.0,
                        w: if depth == 4 && branch < 4 { 0.0 } else { w },
                        h,
                        corner_radius: 0.0,
                    },
                    _ => LayerKind::Offset {
                        x: if depth == 2 && branch % 3 == 0 {
                            5000.0
                        } else {
                            0.0
                        },
                        y: 0.0,
                    },
                };
                parent = builder.layer(Some(parent), kind);
            }
            if branch < 4 || branch % 3 == 0 {
                builder.picture(
                    parent,
                    group(
                        Command::PushBlur {
                            x: 0.0,
                            y: 0.0,
                            w: 550.0,
                            h: 450.0,
                            sigma: 10.0,
                        },
                        [expensive.clone()],
                    ),
                );
            } else {
                builder.picture(
                    parent,
                    [rect(
                        [f32::from(branch) * 29.0, 40.0, 70.0, 40.0],
                        [138, 184, 52, 127],
                    )],
                );
            }
        }
        let offset = builder.layer(Some(root), LayerKind::Offset { x: 0.0, y: 0.0 });
        for i in 0..run.count(8, 8) {
            let alpha = if i % 3 == 1 { 255 } else { 131 };
            builder.picture(
                root,
                [rect(
                    [0.0, 0.0, w, h],
                    [70, u8::try_from(i * 3 + 70).unwrap(), 145, alpha],
                )],
            );
        }
        let top = builder.picture(offset, [rect([8.0, 8.0, 38.0, 23.0], [40, 170, 155, 200])]);
        let mut scene = Arc::new(builder.tree);
        (ImageLibrary::default(), move |frame| {
            if frame < run.dynamic_start() {
                return full(&scene);
            }
            let tree = Arc::make_mut(&mut scene);
            tree.layers[offset.0 as usize].kind = LayerKind::Offset { x: 0.5, y: 0.5 };
            let update = patch(tree, vec![offset, top], []);
            delta(&scene, update)
        })
    });
}
