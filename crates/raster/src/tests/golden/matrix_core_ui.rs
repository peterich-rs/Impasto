use engine::scene::{BoxShadow, Command, ContentMode, CornerShape, Gradient, RectPaint, Shadow};

use super::{
    super::{
        harness::{
            assets::{BLURHASH, THUMBHASH},
            scene_builder::{group, image, transform},
        },
        p0::bench_text,
        rect,
    },
    CORAL, GOLD, Sheet, TEAL, render_sheet, stops,
};
use crate::ParleyShaper;

#[test]
fn matrix_core_ui() {
    render_sheet(
        &Sheet {
            name: "sheet_core_ui",
            columns: 5,
            dpr: 1.0,
            tiles: &[
                "rect_strokes",
                "asymmetric_superellipse",
                "degenerate_rects",
                "subpixel_geometry",
                "translucent_overlap",
                "linear_gradient",
                "radial_gradient",
                "sweep_gradient",
                "box_shadows",
                "material_shadow",
                "analytic_clip_stack",
                "clip_mask_overflow",
                "rotated_clip",
                "continuous_clip",
                "empty_clip",
                "font_sizes",
                "subpixel_text",
                "decorated_text",
                "transformed_text",
                "clipped_text",
                "image_modes",
                "nine_slice",
                "checker_mips",
                "nearest_and_linear",
                "inline_hashes",
            ],
        },
        |index, shaper| commands(index, shaper).into(),
    );
}

fn commands(index: usize, shaper: &mut ParleyShaper) -> Vec<Command> {
    let box_area = [18.0, 18.0, 124.0, 84.0];
    let curves = CornerShape {
        radii: [30.0, 7.0, 26.0, 13.0],
        curve: 4.0,
    };
    let paint = |color| RectPaint {
        color,
        stroke_width: 0.0,
        stroke_color: GOLD,
        gradient: None,
        shadow: None,
        box_shadows: [].into(),
    };
    let (x, y, w, h) = (18.0, 18.0, 124.0, 84.0);
    match index {
        0 => [0.0, 13.0, 21.0]
            .into_iter()
            .zip([1.0, 4.0, 2.0])
            .enumerate()
            .map(|(i, (radius, stroke_width))| {
                RectPaint {
                    stroke_width,
                    ..paint(TEAL)
                }
                .command([12.0 + i as f32 * 48.0, 32.0, 40.0, 56.0], radius, None)
            })
            .collect(),
        1 => [1.0, 2.0, 4.0]
            .into_iter()
            .enumerate()
            .map(|(i, curve)| {
                paint(CORAL).command(
                    [9.0 + i as f32 * 49.0, 26.0, 44.0, 68.0],
                    0.0,
                    Some(CornerShape { curve, ..curves }),
                )
            })
            .collect(),
        2 => vec![
            paint(TEAL).command([22.0, 24.0, 110.0, 40.0], 85.0, None),
            rect([19.25, 79.25, 115.0, 0.5], GOLD),
            rect([66.25, 86.25, 0.5, 16.0], CORAL),
        ],
        3 => [0.25, 0.5, 0.75]
            .into_iter()
            .enumerate()
            .map(|(i, offset)| {
                paint(TEAL).command(
                    [18.0 + i as f32 * 44.0 + offset, 35.0 + offset, 31.0, 46.0],
                    3.0,
                    None,
                )
            })
            .collect(),
        4 => (0..24u16)
            .map(|i| {
                paint([95, 169, 232, 94]).command(
                    [
                        20.0 + f32::from(i % 8) * 13.0,
                        21.0 + f32::from(i / 8) * 22.0,
                        34.0,
                        32.0,
                    ],
                    13.0,
                    None,
                )
            })
            .collect(),
        5..=7 => {
            let gradient = match index {
                5 => Gradient::Linear {
                    start: [0.12, 0.06],
                    end: [0.86, 0.92],
                    stops: (0..8u8)
                        .map(|i| {
                            engine::scene::ColorStop::srgb(
                                f32::from(i) / 7.0,
                                [36 + 28 * i, 145, 236 - 21 * i, 255],
                            )
                        })
                        .collect(),
                },
                6 => Gradient::Radial {
                    center: [0.30, 0.60],
                    radii: [0.7 * 84.0 / 124.0, 0.7],
                    repeat: None,
                    stops: stops(),
                },
                _ => Gradient::Sweep {
                    center: [0.5, 0.5],
                    start_angle_rad: 0.4,
                    end_angle_rad: 5.8,
                    stops: stops(),
                },
            };
            vec![
                RectPaint {
                    gradient: Some(gradient),
                    ..paint(TEAL)
                }
                .command(box_area, 17.0, None),
            ]
        }
        8 => vec![
            RectPaint {
                box_shadows: [
                    BoxShadow {
                        offset: [5.0, 6.0],
                        blur_sigma: 5.0,
                        spread: 3.0,
                        color: CORAL,
                    },
                    BoxShadow {
                        offset: [-9.0, -8.0],
                        blur_sigma: 2.0,
                        spread: -2.0,
                        color: TEAL,
                    },
                ]
                .into(),
                ..paint(PAPER_LIGHT)
            }
            .command([31.0, 29.0, 98.0, 62.0], 16.0, None),
        ],
        9 => vec![
            RectPaint {
                shadow: Some(Shadow {
                    color: [1, 4, 8, 210],
                    elevation: 15.0,
                }),
                ..paint(GOLD)
            }
            .command(box_area, 15.0, None),
            rect([38.0, 40.0, 105.0, 47.0], [105, 45, 189, 144]),
        ],
        10 | 11 => {
            let depth = if index == 10 { 4 } else { 5 };
            (0..depth)
                .map(|i| {
                    Command::clip(
                        [
                            x + i as f32 * 3.0,
                            y,
                            w - i as f32 * 3.0,
                            h - i as f32 * 3.0,
                        ],
                        18.0,
                        None,
                    )
                })
                .chain([rect([0.0, 0.0, 160.0, 120.0], TEAL)])
                .chain(std::iter::repeat_n(Command::Pop, depth))
                .collect()
        }
        12 => group(
            transform(80.0, 18.0, std::f32::consts::FRAC_PI_4, 1.0, 1.0),
            group(
                Command::clip([0.0, 0.0, 68.0, 62.0], 18.0, None),
                [
                    rect([-10.0, 0.0, 49.0, 72.0], CORAL),
                    rect([39.0, 0.0, 45.0, 72.0], TEAL),
                ],
            ),
        ),
        13 => group(
            Command::clip(box_area, 0.0, Some(curves)),
            group(
                Command::clip([22.0, 14.0, 109.0, 91.0], 0.0, None),
                [rect(box_area, GOLD)],
            ),
        ),
        14 => {
            let mut commands = group(
                Command::clip([20.0, 20.0, 0.0, 0.0], 0.0, None),
                [rect(box_area, CORAL)],
            );
            commands.push(paint(TEAL).command(box_area, 18.0, None));
            commands
        }
        15 => [10.0, 14.0, 24.0, 42.0]
            .into_iter()
            .zip([6.0, 23.0, 43.0, 70.0])
            .map(|(size, y)| positioned_text(shaper, "Raster", size, 140.0, 14.0, y, false))
            .collect(),
        16 => [0.0, 0.25, 0.5, 0.75]
            .into_iter()
            .enumerate()
            .map(|(i, offset)| {
                positioned_text(
                    shaper,
                    "Subpixel",
                    19.0,
                    140.0,
                    18.0 + offset,
                    8.0 + i as f32 * 25.0 + offset,
                    false,
                )
            })
            .collect(),
        17 => vec![positioned_text(
            shaper, "Gradient", 23.0, 144.0, 14.0, 35.0, true,
        )],
        18 => group(
            transform(22.0, 36.0, -0.23, 1.14, 1.8),
            [bench_text(shaper, "Oblique".into(), 24.0, 123.0, false)],
        ),
        19 => group(
            Command::clip(box_area, 12.0, None),
            group(
                Command::clip([22.0, 25.0, 92.0, 66.0], 7.0, None),
                [positioned_text(
                    shaper,
                    "Clipped text wraps across several lines.",
                    18.0,
                    100.0,
                    18.0,
                    19.0,
                    false,
                )],
            ),
        ),
        20 => [ContentMode::Fill, ContentMode::Fit, ContentMode::Crop]
            .into_iter()
            .enumerate()
            .map(|(i, mode)| image("wheel", [7.0 + i as f32 * 51.0, 25.0, 44.0, 70.0], mode))
            .collect(),
        21 => vec![image(
            "frame",
            box_area,
            ContentMode::NineSlice {
                left: 8.0,
                top: 8.0,
                right: 8.0,
                bottom: 8.0,
            },
        )],
        22 => [64.0, 32.0, 16.0, 8.0]
            .into_iter()
            .enumerate()
            .map(|(i, w)| {
                image(
                    "checker",
                    [8.0 + i as f32 * 38.0, 17.0 + i as f32 * 22.0, w, w * 0.7],
                    ContentMode::Fill,
                )
            })
            .collect(),
        23 => vec![super::matrix_canvas_2d::sampled_images()],
        24 => vec![
            image(BLURHASH, [9.0, 19.0, 70.0, 82.0], ContentMode::Fill),
            image(THUMBHASH, [82.0, 19.0, 69.0, 82.0], ContentMode::Fit),
        ],
        _ => unreachable!(),
    }
}

const PAPER_LIGHT: [u8; 4] = [76, 95, 119, 255];

fn positioned_text(
    shaper: &mut ParleyShaper,
    text: &str,
    size: f32,
    width: f32,
    x: f32,
    y: f32,
    decorated: bool,
) -> Command {
    let mut command = bench_text(shaper, text.into(), size, width, decorated);
    if let Command::Text { x: dx, y: dy, .. } = &mut command {
        *dx = x;
        *dy = y;
    }
    command
}

/// Noto Sans Arabic subset for أسعار. Roboto has no Arabic, and host
/// fallbacks are not stable across the machines that capture this sheet.
const ARABIC_FIXTURE: &[u8] = include_bytes!("../fixtures/arabic-fixture.ttf");

#[test]
fn matrix_inline_objects() {
    use std::sync::Arc;

    use engine::scene::TextStyle;
    use engine::text::{InlineAlign, InlineBoxKey, Shaper, metrics_key};

    render_sheet(
        &Sheet {
            name: "sheet_inline_objects",
            columns: 3,
            dpr: 1.0,
            tiles: &["baseline_and_wrap", "bidi_middle", "ellipsis"],
        },
        |index, shaper| {
            assert!(
                shaper.register("SansCJK", ARABIC_FIXTURE),
                "arabic fixture is not a font"
            );
            let text = if index == 1 {
                "أسعار \u{fffc} Quote \u{fffc} 123.45"
            } else {
                "Quote \u{fffc} updates\nMarket \u{fffc} report"
            };
            let style = TextStyle {
                direction_rtl: index == 1,
                soft_wrap: true,
                max_lines: (index == 2).then_some(1),
                overflow: engine::scene::TextOverflow::Ellipsis,
                ..TextStyle::default()
            };
            let mut key = metrics_key(Arc::from(text), Arc::new(style), &[], 17.0, 141.0);
            key.inline_boxes = text
                .match_indices('\u{fffc}')
                .zip([1, 2])
                .map(|((byte_index, _), id)| InlineBoxKey {
                    id,
                    byte_index,
                    width_bits: 25.0_f32.to_bits(),
                    height_bits: 19.0_f32.to_bits(),
                    baseline_bits: Some(14.0_f32.to_bits()),
                    align: if index == 1 {
                        InlineAlign::Middle
                    } else {
                        InlineAlign::Baseline
                    },
                })
                .collect();
            let metrics = shaper.metrics(&key);
            let library = shaper.library();
            let shaped = metrics.shaped.as_ref().expect("glyphs");
            let bundled = |face: &engine::scene::FontFaceId| {
                library
                    .with_face(face, |bytes, _| {
                        bytes == ARABIC_FIXTURE || bytes == super::super::ROBOTO
                    })
                    .unwrap_or(false)
            };
            assert!(
                shaped.runs.iter().all(|run| bundled(&run.face)),
                "a run used a host fallback font"
            );
            if index == 1 {
                assert!(
                    shaped.runs.iter().any(|run| {
                        library
                            .with_face(&run.face, |bytes, _| bytes == ARABIC_FIXTURE)
                            .unwrap_or(false)
                    }),
                    "arabic text did not use the bundled face"
                );
            }
            let visible: Vec<_> = metrics
                .inline_placements
                .iter()
                .filter(|item| !item.hidden)
                .collect();
            assert_eq!(visible.len(), if index == 2 { 1 } else { 2 });
            let mut commands = vec![Command::Text {
                x: 8.0,
                y: 27.0,
                shaped: metrics.shaped.clone(),
                color: [250, 250, 255, 255],
                span_paints: Arc::default(),
            }];
            commands.extend(visible.into_iter().map(|item| {
                let color = if item.id == 1 { TEAL } else { GOLD };
                rect([8.0 + item.x, 27.0 + item.y, item.w, item.h], color)
            }));
            commands.into()
        },
    );
}
