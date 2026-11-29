use std::sync::Arc;

use engine::scene::{
    BACKDROP_TEXTURE, BlendMode, CanvasIsolation, Command, ContentMode, CornerShape, LayerId,
    LayerKind,
};

use super::super::{
    harness::{
        FrameAction, FrameStep,
        assets::{BLURHASH, ImageLibrary, SeededRng, THUMBHASH, cjk},
        scene_builder::{
            SWAP_RED_BLUE, SceneBuilder, canvas, effect, group, image, material, transform,
        },
        workloads::{bars, stroke, vectors},
    },
    p0::{bench_text, gradient},
    rect, tree,
};
use super::{Run, full, ui::shader_programs};
use crate::PixelSize;

pub(super) fn stack(run: Run) {
    let mut config = run.config("mega_effect_stack_torture", 60, [2048, 1536], 2.0, true);
    for color_space in [
        wgpu::SurfaceColorSpace::Srgb,
        wgpu::SurfaceColorSpace::DisplayP3,
    ] {
        if color_space == wgpu::SurfaceColorSpace::DisplayP3 {
            if run.smoke {
                break;
            }
            config.name = "mega_effect_stack_torture_p3";
        }
        config.color_space = color_space;
        run.execute(&config, |_| {
            let size = if run.smoke {
                [640.0, 480.0]
            } else {
                [1024.0, 768.0]
            };
            let scene = Arc::new(stack_tree(run, size));
            (ImageLibrary::standard(), move |frame| {
                if frame < run.dynamic_start() {
                    full(&scene)
                } else {
                    FrameAction::TickRenderClock(f64::from(frame) * 8.33).into()
                }
            })
        });
    }
}

fn stack_tree(run: Run, [w, h]: [f32; 2]) -> engine::scene::LayerTree {
    let mut commands = vec![
        rect([0.0, 0.0, w * 0.58, h], [163, 55, 92, 255]),
        rect([w * 0.58, 0.0, w * 0.42, h], [36, 97, 190, 255]),
    ];
    let shell = [w * 0.09, h * 0.09, w * 0.32, h * 0.35];
    let [x, y, bw, bh] = shell;
    let nested = [
        Command::PushOpacity {
            x,
            y,
            w: bw,
            h: bh,
            alpha: 157,
        },
        Command::PushColorFilter {
            matrix: Arc::new(SWAP_RED_BLUE),
        },
        Command::PushBlend {
            x,
            y,
            w: bw,
            h: bh,
            mode: BlendMode::Multiply,
        },
        Command::PushOpacity {
            x,
            y,
            w: bw,
            h: bh,
            alpha: 228,
        },
        Command::PushBlend {
            x,
            y,
            w: bw,
            h: bh,
            mode: BlendMode::Screen,
        },
    ];
    let depth = 6usize;
    commands.extend((0..depth).map(|i| {
        Command::clip(
            [x + i as f32, y + i as f32, bw - i as f32, bh - i as f32],
            18.0,
            None,
        )
    }));
    commands.extend(nested.iter().cloned());
    commands.extend([
        rect(shell, [48, 202, 156, 255]),
        rect([x + 12.0, y + 7.0, bw / 2.0, bh / 2.0], [214, 120, 74, 207]),
    ]);
    commands.extend(std::iter::repeat_n(Command::Pop, depth + nested.len()));
    for i in 0..2u16 {
        commands.extend(group(
            transform(w * 0.5 + f32::from(i) * 91.0, h * 0.13, 0.785, 1.0, 1.0),
            group(
                Command::clip(
                    [0.0, 0.0, 82.0, 59.0],
                    0.0,
                    Some(CornerShape {
                        radii: [24.0, 7.0, 26.0, 13.0],
                        curve: 4.0,
                    }),
                ),
                [rect([0.0, 0.0, 120.0, 84.0], [48, 204, 198, 177])],
            ),
        ));
    }
    for i in 0..run.count(8, 4) {
        let x = 21.0 + f32::from(i % 4) * w * 0.23;
        let y = h * 0.34 + f32::from((i / 4) % 4) * h * 0.14;
        let (bw, bh, sigma) = [
            (48.0, 48.0, 2.0),
            (190.0, 105.0, 6.0),
            (300.0, 220.0, 16.0),
            (420.0, 320.0, 28.0),
        ][usize::from(i % 4)];
        commands.extend(group(
            Command::PushBlur {
                x,
                y,
                w: bw,
                h: bh,
                sigma,
            },
            [
                rect([x, y, bw, bh], [40, 174, 191, 122]),
                rect([x + 8.0, y + 8.0, bw * 0.55, bh * 0.5], [230, 184, 82, 173]),
            ],
        ));
        commands.extend([
            material([x + 8.0, y + 3.0, bw * 0.6, bh * 0.45], sigma, 0.3),
            Command::Pop,
        ]);
    }
    commands.extend((0..run.count(4, 4)).map(|i| {
        let bounds = [
            w * 0.12 + f32::from(i % 6) * w * 0.12,
            if i < 2 {
                h * 0.24
            } else {
                h * 0.78 - f32::from(i / 6) * 34.0
            },
            w * 0.13,
            h * 0.13,
        ];
        if i % 2 == 0 {
            effect(2, bounds, &[], &[])
        } else {
            effect(3, bounds, &[], &[BACKDROP_TEXTURE])
        }
    }));
    let mut scene = tree(1, commands);
    scene.shader_programs = shader_programs();
    scene
}

pub(super) fn atlas(run: Run) {
    let config = run.config("mega_atlas_and_memory_thrash", 60, [3600, 2700], 3.0, false);
    run.execute(&config, |shaper| {
        let [w, h] = if run.smoke {
            [640.0, 480.0]
        } else {
            [1200.0, 900.0]
        };
        let count = run.count(8, 3);
        let mut images = ImageLibrary::standard();
        let [iw, ih] = if run.smoke { [96, 80] } else { [1024, 768] };
        // Three procedural generations share no texture keys. Each frame evicts the outgoing generation.
        for phase in 0..3u16 {
            for i in 0..count {
                let seed = SeededRng(u64::from(phase * count + i)).next().to_le_bytes();
                images.generate(format!("dyn-{phase}-{i}"), iw, ih, |x, y| {
                    [
                        seed[0].wrapping_add(x.to_le_bytes()[0]),
                        seed[1].wrapping_add(y.to_le_bytes()[0]),
                        seed[2],
                        255,
                    ]
                });
            }
        }
        let label: Arc<str> = format!("{} 👩‍💻 🟦 😀", cjk(usize::from(run.count(1500, 200)))).into();
        let texts = (0..4u16)
            .map(|i| {
                bench_text(
                    shaper,
                    Arc::clone(&label),
                    14.0 + f32::from(i) * 4.0,
                    w * 0.50,
                    i == 3,
                )
            })
            .collect::<Vec<_>>();
        let make = move |frame: u16, phase: u16| {
            let mut commands = vec![rect([0.0, 0.0, w, h], [35, 54, 74, 255])];
            let zoom = 0.6 + 2.2 * f32::from(frame % 57) / 56.0;
            for (i, text) in texts.iter().enumerate() {
                commands.extend(group(
                    transform(w * 0.04, h * (0.06 + i as f32 * 0.19), 0.0, zoom, zoom),
                    [text.clone()],
                ));
            }
            commands.extend((0..count).map(|i| {
                image(
                    format!("dyn-{phase}-{i}"),
                    [
                        w * 0.63 + f32::from(i % 4) * w * 0.08,
                        h * 0.08 + f32::from(i / 4) * h * 0.09,
                        w * 0.075,
                        h * 0.085,
                    ],
                    ContentMode::Fill,
                )
            }));
            commands.extend((0..run.count(24, 9)).map(|i| {
                let bounds = [
                    w * 0.68 + f32::from(i % 3) * w * 0.07,
                    h * 0.67 - f32::from(i / 3) * 14.0,
                    w * 0.06,
                    32.0,
                ];
                match i % 3 {
                    0 => image(
                        "frame",
                        bounds,
                        ContentMode::NineSlice {
                            left: 7.0,
                            top: 7.0,
                            right: 7.0,
                            bottom: 7.0,
                        },
                    ),
                    1 => image(BLURHASH, bounds, ContentMode::Fill),
                    _ => image(THUMBHASH, bounds, ContentMode::Fit),
                }
            }));
            Arc::new(tree(u64::from(frame) + 1, commands))
        };
        let cold = make(0, 0);
        let mut previous = 0;
        (images, move |frame| {
            if frame < run.dynamic_start() {
                return full(&cold);
            }
            let frame = u16::try_from(frame).unwrap();
            let phase = frame % 3;
            let mut step = FrameStep::from(FrameAction::full(make(frame, phase)));
            step.forget_textures = (0..count).map(|i| format!("dyn-{previous}-{i}")).collect();
            previous = phase;
            step
        })
    });
}

pub(super) fn resize(run: Run) {
    let config = run.config(
        "mega_cold_frame_and_resize_storm",
        60,
        [800, 600],
        1.0,
        true,
    );
    run.execute(&config, |shaper| {
        let [w, h] = if run.smoke {
            [640.0, 480.0]
        } else {
            [800.0, 600.0]
        };
        let mut builder = SceneBuilder::new(1);
        let scene = stack_tree(run, [w, h]);
        builder.tree.shader_programs = Arc::clone(&scene.shader_programs);
        builder.picture(LayerId(0), Arc::clone(scene.pictures[0].commands()));
        let anchor = builder.layer(
            Some(LayerId(0)),
            LayerKind::Offset {
                x: w * 0.10,
                y: h * 0.50,
            },
        );
        let mut banner = rect([0.0, 0.0, w * 0.6, h * 0.32], [70, 110, 181, 210]);
        if let Command::Rect {
            gradient: fill,
            corner_radius,
            ..
        } = &mut banner
        {
            *corner_radius = 9.0;
            *fill = Some(gradient());
        }
        builder.picture(
            anchor,
            vec![
                banner,
                canvas(
                    [0.0, 0.0, w * 0.6, h * 0.32],
                    [
                        bars(run.count(6000, 350), [0.0, 0.0, w * 0.57, h * 0.28], 3.0),
                        stroke(run.count(600, 54), [w * 0.57, h * 0.28], 3, true),
                    ]
                    .into_iter()
                    .chain(vectors(run.count(400, 42), [w * 0.57, h * 0.28]))
                    .collect(),
                    CanvasIsolation::Shared,
                ),
                bench_text(shaper, "Resize / first frame".into(), 18.0, w * 0.4, true),
                image("wheel", [w * 0.52, 10.0, 42.0, 42.0], ContentMode::Fit),
            ],
        );
        let scene = Arc::new(builder.tree);
        (ImageLibrary::standard(), move |frame| {
            if frame == 0 {
                return full(&scene);
            }
            let (width, height, dpr) = if run.smoke {
                (
                    580 + (frame * 17) % 130,
                    420 + (frame * 13) % 94,
                    if frame % 2 == 0 { 2.0 } else { 1.0 },
                )
            } else {
                (
                    800 + (frame * 73) % 1121,
                    600 + (frame * 43) % 601,
                    if frame / 15 % 2 == 0 { 1.0 } else { 2.0 },
                )
            };
            FrameAction::Resize {
                size: PixelSize::new(width, height),
                dpr,
                tree: Arc::clone(&scene),
            }
            .into()
        })
    });
}
