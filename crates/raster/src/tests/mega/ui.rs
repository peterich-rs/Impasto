use std::sync::Arc;

use engine::scene::{
    BlendMode, BoxShadow, CanvasBrush, CanvasComposite, CanvasIsolation, CanvasOp, CanvasPaint,
    CanvasPath, ColorStop, Command, CompositorProp, CompositorTransform, ContentMode, CornerShape,
    FillRule, LayerId, LayerKind, PathVerb, RectPaint, ScrollBinding, ScrollCurve,
    ScrollTargetProp, ShaderProgram,
};

use super::super::{
    harness::{
        FrameAction,
        assets::{BLURHASH, ImageLibrary, THUMBHASH, mixed},
        scene_builder::{
            SWAP_RED_BLUE, SceneBuilder, canvas, group, image, material, patch, transform,
        },
        workloads::{bars, canvas_label, stroke, track},
    },
    p0::{bench_text, gradient},
    rect,
};
use super::{Run, delta, full};
use crate::ParleyShaper;

pub(super) fn ide(run: Run) {
    let config = run.config("mega_ide_devtools_frame", 120, [3200, 2000], 2.0, true);
    run.execute(&config, |shaper| {
        let mut builder = SceneBuilder::new(1);
        let [w, h] = if run.smoke {
            [640.0, 480.0]
        } else {
            [1600.0, 1000.0]
        };
        for panel in 0..4u16 {
            let x = f32::from(panel % 2) * w / 2.0;
            let y = f32::from(panel / 2) * h / 2.0;
            builder.picture(
                LayerId(0),
                group(
                    Command::clip([x, y, w / 2.0 - 3.0, h / 2.0 - 3.0], 10.0, None),
                    (0..run.count(30, 10)).map(|i| {
                        let mut card = rect(
                            [
                                x + f32::from(i % 6) * w / 12.0,
                                y + f32::from(i / 6) * 25.0,
                                w / 12.0 - 5.0,
                                22.0,
                            ],
                            [56, 92, 130, 255],
                        );
                        if let Command::Rect {
                            gradient: fill,
                            corner_radius,
                            ..
                        } = &mut card
                        {
                            *corner_radius = 4.0;
                            if i % 3 == 0 {
                                *fill = Some(gradient());
                            }
                        }
                        card
                    }),
                ),
            );
        }
        let code = (0..run.count(300, 24))
            .flat_map(|i| {
                group(
                    transform(
                        10.0 + f32::from(i % 4) * w / 4.0,
                        10.0 + f32::from((i / 4) % 60) * h / 61.0,
                        0.0,
                        1.0,
                        1.0,
                    ),
                    [bench_text(
                        shaper,
                        mixed(i),
                        8.0,
                        w / 4.0 - 18.0,
                        i % 3 == 0,
                    )],
                )
            })
            .collect::<Vec<_>>();
        builder.picture(LayerId(0), code);
        let mut flame = vec![bars(
            run.count(6000, 400),
            [0.0, 0.0, w * 0.53, h * 0.34],
            2.0,
        )];
        flame.extend((0..run.count(80, 12)).map(|i| {
            canvas_label(
                shaper,
                format!("{i} ms").into(),
                [
                    f32::from(i % 20) * w / 40.0,
                    h * 0.31 - f32::from(i / 20) * 10.0,
                ],
                0.0,
            )
        }));
        builder.picture(
            LayerId(0),
            group(
                Command::clip([w * 0.045, h * 0.20, w * 0.54, h * 0.36], 10.0, None),
                [canvas(
                    [w * 0.05, h * 0.21, w * 0.53, h * 0.35],
                    flame,
                    CanvasIsolation::Shared,
                )],
            ),
        );
        for graph in 0..3u16 {
            let bounds = [
                w * 0.61,
                h * (0.15 + 0.23 * f32::from(graph)),
                w * 0.37,
                h * 0.20,
            ]
            .map(f32::round);
            let layers = (0..4).map(|i| {
                stroke(
                    if i == 0 { 12 } else { run.count(600, 100) },
                    [w * 0.36, h * 0.18],
                    i,
                    i == 0,
                )
            });
            let area = CanvasOp::Fill {
                path: CanvasPath {
                    verbs: [
                        PathVerb::Move(8.0, h * 0.175),
                        PathVerb::Line(8.0, h * 0.14),
                        PathVerb::Line(w * 0.12, h * 0.082),
                        PathVerb::Line(w * 0.34, h * 0.063),
                        PathVerb::Line(w * 0.34, h * 0.175),
                        PathVerb::Close,
                    ]
                    .into(),
                    fill: FillRule::NonZero,
                },
                paint: CanvasPaint {
                    brush: CanvasBrush::Linear {
                        start: [0.0, h * 0.06],
                        end: [0.0, h * 0.18],
                        stops: [
                            ColorStop::srgb(0.0, [37, 142, 171, 185]),
                            ColorStop::srgb(1.0, [45, 158, 196, 24]),
                        ]
                        .into(),
                    },
                    alpha: 255,
                    composite: CanvasComposite::SourceOver,
                },
            };
            let ticks = (0..run.count(40, 10))
                .map(|i| {
                    canvas_label(
                        shaper,
                        format!("{i}").into(),
                        [
                            f32::from(i % 20) * w / 57.0,
                            h * 0.15 - f32::from(i / 20) * 10.0,
                        ],
                        0.0,
                    )
                })
                .collect::<Vec<_>>();
            builder.picture(
                LayerId(0),
                [canvas(bounds, vec![area], CanvasIsolation::Shared)]
                    .into_iter()
                    .chain(group(
                        Command::clip(bounds, 10.0, None),
                        [canvas(
                            bounds,
                            layers.chain(ticks).collect(),
                            CanvasIsolation::Shared,
                        )],
                    ))
                    .collect::<Vec<_>>(),
            );
        }
        let metrics = (0..12u16)
            .map(|i| bench_text(shaper, format!("metric {i:02}").into(), 9.0, 67.0, false))
            .collect::<Vec<_>>();
        let tooltip = move |frame: u16| -> Arc<[Command]> {
            let x = w * 0.56 + f32::from(frame % 20);
            let y = h * 0.13;
            let mut badge = rect([x, y, 107.0, 84.0], [44, 57, 68, 238]);
            if let Command::Rect {
                box_shadows,
                corner_radius,
                ..
            } = &mut badge
            {
                *corner_radius = 7.0;
                *box_shadows = [BoxShadow {
                    offset: [2.0, 3.0],
                    blur_sigma: 3.5,
                    spread: 1.0,
                    color: [0, 0, 0, 130],
                }]
                .into();
            }
            let mut commands = vec![
                material([w * 0.68, h * 0.16, w * 0.24, h * 0.36], 12.0, 0.25),
                Command::Pop,
                badge,
            ];
            commands.extend(metrics.iter().cloned().enumerate().flat_map(|(i, text)| {
                let i = u16::try_from(i).unwrap();
                group(
                    transform(
                        x + f32::from(i % 2) * 48.0,
                        y + f32::from(i / 2) * 12.0,
                        0.0,
                        1.0,
                        1.0,
                    ),
                    [text],
                )
            }));
            commands.into()
        };
        let crosshair = move |frame: u16| -> Arc<[Command]> {
            let [x, y] = [w * 0.63 + f32::from(frame % 31) * w * 0.01, h * 0.17];
            [
                rect([x, y, 1.0, h * 0.16], [202, 228, 230, 166]),
                rect([x - 11.0, y + h * 0.07, 23.0, 1.0], [202, 228, 230, 166]),
            ]
            .into()
        };
        let cursor_index = builder.tree.pictures.len();
        let cursor = builder.picture(LayerId(0), crosshair(0));
        let overlay_index = builder.tree.pictures.len();
        let overlay = builder.picture(LayerId(0), tooltip(0));
        let mut scene = Arc::new(builder.tree);
        (ImageLibrary::default(), move |frame| {
            if frame < run.dynamic_start() {
                return full(&scene);
            }
            let frame = u16::try_from(frame).unwrap();
            let update = patch(
                Arc::make_mut(&mut scene),
                vec![cursor, overlay],
                [
                    (cursor_index, crosshair(frame)),
                    (overlay_index, tooltip(frame)),
                ],
            );
            delta(&scene, update)
        })
    });
}

fn card(shaper: &mut ParleyShaper, index: u16, phase: u16) -> Vec<Command> {
    let corners = CornerShape {
        radii: [16.0; 4],
        curve: 4.0,
    };
    let body = RectPaint {
        color: [31, 52, 77, 255],
        stroke_width: 1.0,
        stroke_color: [71, 112, 143, 255],
        gradient: None,
        shadow: None,
        box_shadows: [BoxShadow {
            offset: [1.0, 4.0],
            blur_sigma: 3.0,
            spread: 0.0,
            color: [3, 12, 29, 167],
        }]
        .into(),
    }
    .command([4.0, 2.0, 365.0, 119.0], 0.0, Some(corners));
    let badge = RectPaint {
        color: [230, 135, 92, 255],
        stroke_width: 0.0,
        stroke_color: [0; 4],
        gradient: Some(gradient()),
        shadow: None,
        box_shadows: [].into(),
    }
    .command([255.0, 14.0, 93.0, 15.0], 4.0, None);
    let mut commands = vec![
        body,
        badge,
        Command::clip([14.0, 12.0, 54.0, 54.0], 27.0, None),
        image(
            format!("avatar-{}", index % 32),
            [14.0, 12.0, 54.0, 54.0],
            ContentMode::Fit,
        ),
        Command::Pop,
        image(
            if index.is_multiple_of(2) {
                BLURHASH
            } else {
                THUMBHASH
            },
            [14.0, 73.0, 54.0, 35.0],
            ContentMode::Fill,
        ),
    ];
    commands.extend((0..3u16).flat_map(|line| {
        group(
            transform(72.0, 16.0 + f32::from(line) * 28.0, 0.0, 1.0, 1.0),
            [bench_text(
                shaper,
                mixed(index.wrapping_add(line + phase)),
                14.0,
                255.0,
                false,
            )],
        )
    }));
    commands
}

pub(super) fn feed(run: Run) {
    let config = run.config("mega_superapp_feed_scroll", 120, [1179, 2556], 3.0, true);
    run.execute(&config, |shaper| {
        let h = if run.smoke { 480.0 } else { 852.0 };
        let mut builder = SceneBuilder::new(1);
        let scroll = builder.layer(Some(LayerId(0)), LayerKind::Offset { x: 0.0, y: 0.0 });
        let count = run.count(1000, 64);
        let mut picture_layers = Vec::new();
        for i in 0..count {
            let parent = builder.layer(
                Some(scroll),
                LayerKind::Offset {
                    x: 8.0,
                    y: f32::from(i) * 130.0,
                },
            );
            picture_layers.push(builder.picture(parent, card(shaper, i, 0)));
        }
        let mut scroll_track = track(0, scroll, CompositorProp::ScrollY, 0.01, 1740.0);
        let mut bindings = Vec::new();
        for (i, prop) in [
            ScrollTargetProp::Scale,
            ScrollTargetProp::Rotate,
            ScrollTargetProp::Opacity,
            ScrollTargetProp::BackdropBlurSigma,
        ]
        .into_iter()
        .enumerate()
        {
            let i = u16::try_from(i).unwrap();
            let x = 14.0 + 82.0 * f32::from(i);
            let anchor = builder.layer(Some(LayerId(0)), LayerKind::Offset { x, y: 66.0 });
            let (kind, factor, offset) = match prop {
                ScrollTargetProp::Scale => (
                    LayerKind::Transform {
                        translate_x: 0.0,
                        translate_y: 0.0,
                        rotate_rad: 0.0,
                        scale_x: 1.0,
                        scale_y: 1.0,
                    },
                    0.0001,
                    1.0,
                ),
                ScrollTargetProp::Rotate => (
                    LayerKind::Transform {
                        translate_x: 0.0,
                        translate_y: 0.0,
                        rotate_rad: 0.0,
                        scale_x: 1.0,
                        scale_y: 1.0,
                    },
                    0.0002,
                    0.0,
                ),
                ScrollTargetProp::Opacity => (
                    LayerKind::Opacity {
                        x: 0.0,
                        y: 0.0,
                        w: 67.0,
                        h: 38.0,
                        alpha: 255,
                    },
                    -0.0002,
                    1.0,
                ),
                _ => (
                    LayerKind::BackdropBlur {
                        x: 0.0,
                        y: 0.0,
                        w: 67.0,
                        h: 38.0,
                        sigma: 2.0,
                    },
                    0.002,
                    2.0,
                ),
            };
            let layer = builder.layer(Some(anchor), kind);
            builder.picture(
                layer,
                [image(
                    format!("avatar-{i}"),
                    [0.0, 0.0, 65.0, 36.0],
                    ContentMode::Crop,
                )],
            );
            let transform = prop.is_transform().then_some(CompositorTransform {
                translate: [0.0; 2],
                rotate_rad: 0.0,
                scale: [1.0; 2],
                pivot: Some([32.0, 18.0]),
            });
            bindings.push(ScrollBinding {
                layer,
                prop,
                curve: Arc::new(ScrollCurve::Linear {
                    factor,
                    offset,
                    maximum: None,
                }),
                transform,
                scroll: None,
            });
        }
        scroll_track.scroll_bindings = bindings.into();
        builder.tree.tracks = [scroll_track].into();
        builder.picture(
            LayerId(0),
            [
                material([8.0, 6.0, 377.0, 48.0], 4.0, 0.3),
                Command::Pop,
                material([40.0, h - 66.0, 313.0, 47.0], 5.0, 0.3),
                Command::Pop,
            ],
        );
        builder.picture(
            LayerId(0),
            group(
                Command::PushBlend {
                    x: 95.0,
                    y: h * 0.43,
                    w: 200.0,
                    h: 60.0,
                    mode: BlendMode::Multiply,
                },
                group(
                    Command::PushColorFilter {
                        matrix: Arc::new(SWAP_RED_BLUE),
                    },
                    [rect([95.0, h * 0.43, 200.0, 60.0], [185, 144, 86, 161])],
                ),
            ),
        );
        let mut scene = Arc::new(builder.tree);
        // Only the text and paint change. Keep each delta's texture requirements stable.
        let replacements: Vec<_> = (0..28u16)
            .map(|i| {
                [
                    Arc::<[Command]>::from(card(shaper, i, i + 1)),
                    Arc::from(card(shaper, i, i + 2)),
                ]
            })
            .collect();
        (ImageLibrary::standard(), move |frame| {
            if frame < run.dynamic_start() {
                return full(&scene);
            }
            let replace_cards = if run.smoke {
                frame == 4
            } else {
                frame.is_multiple_of(6)
            };
            if replace_cards {
                let first = usize::try_from(frame * 1740 / 180 / 130).unwrap();
                let window = first..first + 12;
                let variant = usize::from(frame.is_multiple_of(12));
                let update = patch(
                    Arc::make_mut(&mut scene),
                    picture_layers[window.clone()].to_vec(),
                    window.map(|i| (i, Arc::clone(&replacements[i][variant]))),
                );
                return delta(&scene, update);
            }
            FrameAction::SampleTracks {
                epoch: scene.epoch,
                target_ms: f64::from(frame) * 8.33,
            }
            .into()
        })
    });
}

pub(super) fn shader_programs() -> Arc<[ShaderProgram]> {
    use super::super::harness::scene_builder::{
        BACKDROP_SHADER, CLOCK_SHADER, SAMPLE_SHADER, shader,
    };
    [
        shader(1, SAMPLE_SHADER, false),
        shader(2, CLOCK_SHADER, true),
        shader(3, BACKDROP_SHADER, false),
    ]
    .into()
}
