use std::sync::Arc;

use engine::scene::{
    CanvasBrush, CanvasComposite, CanvasImageOp, CanvasIsolation, CanvasOp, CanvasPaint,
    CanvasPath, CanvasTextOp, Command, DashPattern, FillRule, LineCap, LineJoin, PathVerb,
};

use super::{
    super::{
        harness::{
            assets::{map_path, vector_asset},
            scene_builder::{IDENTITY, canvas, group, paint},
        },
        p0::bench_text,
    },
    CORAL, GOLD, Sheet, TEAL, render_sheet, stops,
};
use crate::ParleyShaper;

#[test]
fn matrix_canvas_2d() {
    render_sheet(
        &Sheet {
            name: "sheet_canvas_2d",
            columns: 5,
            dpr: 1.0,
            tiles: &[
                "convex_fringe",
                "fill_rules",
                "self_intersecting",
                "bezier_hole",
                "acute_fill",
                "line_caps",
                "line_joins",
                "dash_phase",
                "translucent_join",
                "analytic_stroke_clip",
                "gradient_brushes",
                "rect_batch",
                "vector_assets",
                "compressed_canvas_text",
                "source_rect_and_ctm",
                "clip_intersection",
                "isolated_clear",
                "destination_blends",
                "separable_blends",
                "nested_canvas_isolation",
            ],
        },
        |index, shaper| commands(index, shaper).into(),
    );
}

fn path(points: &[[f32; 2]]) -> CanvasPath {
    CanvasPath {
        fill: FillRule::NonZero,
        verbs: points
            .iter()
            .enumerate()
            .map(|(i, &[x, y])| {
                if i == 0 {
                    PathVerb::Move(x, y)
                } else {
                    PathVerb::Line(x, y)
                }
            })
            .chain([PathVerb::Close])
            .collect(),
    }
}

pub(super) fn sampled_images() -> Command {
    // Keep nearest samples away from exact texel boundaries at pixel centers.
    canvas(
        [0.0, 0.0, 160.0, 120.0],
        [false, true]
            .into_iter()
            .enumerate()
            .map(|(i, smoothing)| {
                CanvasOp::Image(CanvasImageOp {
                    source: "frame".into(),
                    src: None,
                    x: 8.125 + i as f32 * 74.0,
                    y: 27.125,
                    w: Some(66.0),
                    h: Some(66.0),
                    smoothing,
                    alpha: 255,
                    composite: CanvasComposite::SourceOver,
                    ctm: IDENTITY,
                })
            })
            .collect(),
        CanvasIsolation::Shared,
    )
}

fn fill(path: CanvasPath, color: [u8; 4]) -> CanvasOp {
    CanvasOp::Fill {
        path,
        paint: paint(color, CanvasComposite::SourceOver),
    }
}

fn stroke(
    points: &[[f32; 2]],
    cap: LineCap,
    join: LineJoin,
    dash: Option<DashPattern>,
    color: [u8; 4],
) -> CanvasOp {
    CanvasOp::StrokeSegments {
        points: Arc::from(points),
        polyline: true,
        closed: false,
        width: 9.0,
        cap,
        join,
        miter_limit: 2.0,
        dash,
        paint: paint(color, CanvasComposite::SourceOver),
    }
}

fn commands(index: usize, shaper: &mut ParleyShaper) -> Vec<Command> {
    use CanvasComposite::{
        DestinationOut, DestinationOver, Lighter, Multiply, Screen, SourceOver, Xor,
    };
    let area = [0.0, 0.0, 160.0, 120.0];
    let motif = vector_asset(3);
    let icon = |index: u16, x, y, sx, sy| map_path(&vector_asset(index), [sx, 0.0, 0.0, sy, x, y]);
    let ribbon = [[22.0, 81.0], [67.0, 33.0], [82.0, 77.0], [135.0, 49.0]];
    let mut isolation = CanvasIsolation::Shared;
    let ops = match index {
        0 => vec![fill(
            path(&[[23.25, 25.5], [131.75, 36.25], [111.0, 94.5], [39.0, 101.0]]),
            TEAL,
        )],
        1 => [FillRule::NonZero, FillRule::EvenOdd]
            .into_iter()
            .enumerate()
            .map(|(i, rule)| {
                let mut star = path(&[
                    [36.0, 10.0],
                    [54.0, 76.0],
                    [4.0, 35.0],
                    [68.0, 35.0],
                    [17.0, 76.0],
                ]);
                star.fill = rule;
                fill(
                    map_path(&star, [1.0, 0.0, 0.0, 1.0, 5.0 + 79.0 * i as f32, 13.0]),
                    GOLD,
                )
            })
            .collect(),
        2 => vec![
            fill(
                path(&[[20.0, 22.0], [141.0, 97.0], [24.0, 99.0], [127.0, 24.0]]),
                CORAL,
            ),
            fill(
                path(&[[42.0, 31.0], [126.0, 53.0], [56.0, 88.0], [101.0, 21.0]]),
                TEAL,
            ),
        ],
        3 => vec![fill(icon(2, 13.0, 8.0, 6.0, 4.2), TEAL)],
        4 => vec![fill(
            path(&[[14.0, 84.0], [143.0, 23.25], [29.0, 87.5]]),
            GOLD,
        )],
        5 => [LineCap::Butt, LineCap::Round, LineCap::Square]
            .into_iter()
            .zip([32.0, 60.0, 88.0])
            .map(|(cap, y)| stroke(&[[29.0, y], [131.0, y]], cap, LineJoin::Miter, None, TEAL))
            .collect(),
        6 => [LineJoin::Miter, LineJoin::Round, LineJoin::Bevel]
            .into_iter()
            .zip([10.0, 59.0, 108.0])
            .map(|(join, x)| {
                stroke(
                    &[[x, 85.0], [x + 20.0, 34.0], [x + 38.0, 80.0]],
                    LineCap::Butt,
                    join,
                    None,
                    CORAL,
                )
            })
            .collect(),
        7 => vec![stroke(
            &ribbon,
            LineCap::Round,
            LineJoin::Round,
            Some(DashPattern {
                on: 12.0,
                off: 7.0,
                offset: 5.0,
            }),
            TEAL,
        )],
        8 => vec![stroke(
            &ribbon,
            LineCap::Butt,
            LineJoin::Miter,
            None,
            [245, 199, 80, 128],
        )],
        9 => {
            return group(
                Command::clip([43.0, 29.0, 74.0, 62.0], 23.0, None),
                [canvas(
                    area,
                    vec![stroke(
                        &ribbon,
                        LineCap::Round,
                        LineJoin::Round,
                        None,
                        CORAL,
                    )],
                    isolation,
                )],
            );
        }
        10 => {
            let stops: Arc<_> = stops().into();
            [
                CanvasBrush::Linear {
                    start: [6.0, 30.0],
                    end: [53.0, 79.0],
                    stops: Arc::clone(&stops),
                },
                CanvasBrush::Radial {
                    start: [78.0, 50.0],
                    start_radius: 0.0,
                    end: [82.0, 65.0],
                    end_radius: 25.0,
                    stops: Arc::clone(&stops),
                },
                CanvasBrush::Conic {
                    center: [127.0, 62.0],
                    angle: 0.0,
                    stops,
                },
            ]
            .into_iter()
            .enumerate()
            .map(|(i, brush)| CanvasOp::Fill {
                path: icon(4, 5.0 + i as f32 * 50.0, 20.0, 2.0, 3.5),
                paint: CanvasPaint {
                    brush,
                    alpha: 255,
                    composite: SourceOver,
                },
            })
            .collect()
        }
        11 => [0.0, 3.0]
            .into_iter()
            .enumerate()
            .map(|(i, radius)| CanvasOp::RectBatch {
                bounds: (0..13u16)
                    .map(|bar| {
                        [
                            12.0 + f32::from(bar) * 11.0,
                            21.0 + i as f32 * 40.0,
                            8.0,
                            12.0 + f32::from((bar * 7) % 23),
                        ]
                    })
                    .collect(),
                radius,
                color: if i == 0 { TEAL } else { CORAL },
                alpha: 255,
            })
            .collect(),
        12 => (0..6u16)
            .map(|i| {
                let angle = f32::from(i) * 0.22;
                let (s, c) = angle.sin_cos();
                let transform = [
                    c * 1.45,
                    s * 1.45,
                    -s * 1.2,
                    c * 1.2,
                    18.0 + f32::from(i % 3) * 47.0,
                    17.0 + f32::from(i / 3) * 48.0,
                ];
                CanvasOp::Vector {
                    path: map_path(&motif, transform),
                    asset: motif.clone(),
                    transform,
                    paint: paint(GOLD, SourceOver),
                }
            })
            .collect(),
        13 => {
            let utf8: Arc<str> = "Canvas text".into();
            let Command::Text { shaped, .. } =
                bench_text(shaper, Arc::clone(&utf8), 25.0, 140.0, false)
            else {
                unreachable!()
            };
            vec![CanvasOp::Text(CanvasTextOp {
                x: 20.0,
                y: 42.0,
                anchor_x: 20.0,
                utf8,
                compress: 0.75,
                ctm: [1.0, 0.11, 0.0, 1.0, 12.25, -4.0],
                shaped,
                paint: paint(TEAL, SourceOver),
            })]
        }
        14 => vec![CanvasOp::Image(CanvasImageOp {
            source: "wheel".into(),
            src: Some([11.0, 8.0, 28.0, 23.0]),
            x: 0.0,
            y: 0.0,
            w: Some(87.0),
            h: Some(69.0),
            smoothing: true,
            alpha: 255,
            composite: SourceOver,
            ctm: [0.88, 0.34, -0.34, 0.88, 56.0, 15.0],
        })],
        15 => vec![
            CanvasOp::Save,
            CanvasOp::Clip {
                path: icon(2, 12.0, 10.0, 5.5, 4.4),
            },
            CanvasOp::Clip {
                path: path(&[[19.0, 28.0], [141.0, 61.0], [47.0, 108.0]]),
            },
            fill(
                path(&[[0.0, 0.0], [160.0, 0.0], [160.0, 120.0], [0.0, 120.0]]),
                TEAL,
            ),
            CanvasOp::Restore,
        ],
        16 => {
            isolation = CanvasIsolation::Isolated;
            vec![
                CanvasOp::SolidRect {
                    bounds: [16.0, 16.0, 128.0, 88.0],
                    radius: 19.0,
                    color: TEAL,
                    alpha: 255,
                },
                CanvasOp::Clear {
                    x: 45.0,
                    y: 35.0,
                    w: 64.0,
                    h: 42.0,
                    ctm: [1.0, 0.15, -0.16, 1.0, 4.0, -4.0],
                },
            ]
        }
        17 | 18 => {
            isolation = CanvasIsolation::Isolated;
            let blends: &[_] = if index == 17 {
                &[DestinationOver, DestinationOut]
            } else {
                &[Multiply, Screen, Lighter, Xor]
            };
            blends
                .iter()
                .enumerate()
                .flat_map(|(i, &mode)| {
                    let x = 11.0 + i as f32 % 2.0 * 78.0;
                    let y = 14.0 + (i / 2) as f32 * 52.0;
                    [
                        CanvasOp::SolidRect {
                            bounds: [x, y, 46.0, 34.0],
                            radius: 6.0,
                            color: TEAL,
                            alpha: 255,
                        },
                        CanvasOp::Fill {
                            path: icon(1, x + 16.0, y + 7.0, 2.0, 1.55),
                            paint: paint(CORAL, mode),
                        },
                    ]
                })
                .collect()
        }
        19 => {
            let op = |x| CanvasOp::SolidRect {
                bounds: [x, 19.0, 76.0, 79.0],
                radius: 12.0,
                color: CORAL,
                alpha: 190,
            };
            return group(
                Command::PushOpacity {
                    x: 0.0,
                    y: 0.0,
                    w: 160.0,
                    h: 120.0,
                    alpha: 164,
                },
                [
                    canvas(area, vec![op(14.0), op(32.0)], CanvasIsolation::Shared),
                    canvas(area, vec![op(59.0), op(72.0)], CanvasIsolation::Isolated),
                ],
            );
        }
        _ => unreachable!(),
    };
    vec![canvas(area, ops, isolation)]
}
