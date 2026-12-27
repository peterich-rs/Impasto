use super::*;

use crate::style::geometry::{percentage, px, size};

#[test]
fn a_clip_inset_resolves_as_css_does() {
    let at = |x: f32, y: f32, w: f32, h: f32| Bounds::new(point(px(x), px(y)), size(px(w), px(h)));
    let box_ = size(px(200.0), px(100.0));
    // Percentages of the width (left, right) and the height (top, bottom).
    let clip = ClipInset::new()
        .top(percentage(0.1))
        .right(px(20.0))
        .bottom(px(30.0))
        .left(percentage(0.25));
    assert_eq!(clip.resolve(box_).0, at(50.0, 10.0, 130.0, 60.0));
    // Opposite edges that would pass each other meet, in proportion.
    let past = ClipInset::new()
        .left(percentage(0.75))
        .right(percentage(0.75));
    assert_eq!(past.resolve(box_).0, at(100.0, 0.0, 0.0, 100.0));
    // Negative edges reach out of the box.
    assert_eq!(
        ClipInset::new().inset(px(-8.0)).resolve(box_).0,
        at(-8.0, -8.0, 216.0, 116.0)
    );
    // Radii that do not fit are scaled down together, as a border's.
    let pill = ClipInset::new().top(px(40.0)).rounded(px(100.0));
    let (rect, radii) = pill.resolve(box_);
    assert_eq!(rect, at(0.0, 40.0, 200.0, 60.0));
    assert!(
        radii.to_array().iter().all(|r| (r.0 - 30.0).abs() < 1e-4),
        "{radii:?}"
    );
}

#[test]
fn a_clip_inset_contains_what_its_rounded_corners_leave() {
    let box_ = size(px(100.0), px(100.0));
    let clip = ClipInset::new().inset(px(10.0)).rounded(px(20.0));
    assert!(clip.contains(box_, point(px(50.0), px(50.0))));
    // The inset edges.
    assert!(!clip.contains(box_, point(px(5.0), px(50.0))));
    assert!(!clip.contains(box_, point(px(50.0), px(95.0))));
    // Each corner's square, outside its circle and inside it.
    for (out, inside) in [
        ((12.0, 12.0), (18.0, 18.0)),
        ((88.0, 12.0), (82.0, 18.0)),
        ((88.0, 88.0), (82.0, 82.0)),
        ((12.0, 88.0), (18.0, 82.0)),
    ] {
        assert!(!clip.contains(box_, point(px(out.0), px(out.1))), "{out:?}");
        assert!(
            clip.contains(box_, point(px(inside.0), px(inside.1))),
            "{inside:?}"
        );
    }
    // Shut to nothing, nothing is inside.
    let shut = ClipInset::new()
        .bottom(percentage(1.0))
        .left(percentage(1.0));
    assert!(!shut.contains(box_, point(px(99.0), px(0.0))));
}

#[test]
fn a_clip_inset_outline_keeps_its_segments() {
    use crate::style::shape::Segment;
    let kinds = |clip: ClipInset| {
        let mut out = Vec::new();
        clip.outline(size(px(100.0), px(50.0)), &mut |s| {
            out.push(std::mem::discriminant(&s));
        });
        out
    };
    // Shut to nothing with square corners, or open and rounded: the
    // same segments, so a path animates from one to the other.
    let shut = ClipInset::new()
        .bottom(percentage(1.0))
        .left(percentage(1.0));
    let open = ClipInset::new().rounded(px(12.0));
    assert_eq!(kinds(shut), kinds(open));
    assert_eq!(kinds(open).len(), 10);
    let mut last = None;
    open.outline(size(px(100.0), px(50.0)), &mut |s| {
        if let Segment::Cubic([_, _, to]) = s {
            last = Some(to);
        }
    });
    // It ends where it started, past the top left corner's arc.
    assert_eq!(last, Some(point(px(12.0), px(0.0))));
}

#[test]
fn a_clip_inset_interpolates_lengths_and_percentages_together() {
    let from = ClipInset::new()
        .bottom(percentage(1.0))
        .left(px(40.0))
        .rounded(px(0.0));
    let to = ClipInset::new().bottom(px(10.0)).rounded(px(16.0));
    let half = from.lerp(&to, 0.5);
    // CSS's calc(): half of each, the length and the percentage apart.
    assert_eq!(
        (half.offsets.bottom, half.fractions.bottom),
        (px(5.0), percentage(0.5))
    );
    assert_eq!(
        (half.offsets.left, half.fractions.left),
        (px(20.0), percentage(0.0))
    );
    assert_eq!(half.radii, Corners::all(px(8.0)));
    assert_eq!(
        half.resolve(size(px(100.0), px(100.0))).0.size.height,
        px(45.0)
    );
    // An overshooting curve never makes a radius negative.
    assert_eq!(from.lerp(&to, -0.5).radii, Corners::all(px(0.0)));
    assert_eq!(from.lerp(&to, 1.0), to);
}

#[test]
fn stops_spread_evenly() {
    let c = Color::BLACK;
    let g = Gradient {
        kind: GradientKind::Linear { angle: deg(90.0) },
        stops: vec![
            ColorStop {
                color: c,
                position: None,
            },
            ColorStop {
                color: c,
                position: None,
            },
            ColorStop {
                color: c,
                position: Some(DefiniteLength::from(percentage(0.8))),
            },
            ColorStop {
                color: c,
                position: Some(DefiniteLength::from(percentage(0.5))),
            },
        ],
        repeating: false,
    };
    let p: Vec<f32> = g
        .resolved_stops(size(px(100.0), px(100.0)))
        .into_iter()
        .map(|(_, p)| p.0)
        .collect();
    assert_eq!(p, [0.0, 0.4, 0.8, 0.8]);
}

#[test]
fn negative_stops_resolve_to_zero() {
    let stop = |p: f32| ColorStop {
        color: Color::BLACK,
        position: Some(DefiniteLength::from(percentage(p))),
    };
    let mut g = Gradient {
        kind: GradientKind::Linear { angle: deg(180.0) },
        stops: vec![stop(-0.5), stop(1.0)],
        repeating: false,
    };
    let positions = |g: &Gradient| -> Vec<f32> {
        g.resolved_stops(size(px(100.0), px(40.0)))
            .into_iter()
            .map(|(_, p)| p.0)
            .collect()
    };
    assert_eq!(positions(&g), [0.0, 1.0]);
    g.stops = vec![
        stop(-0.5),
        ColorStop {
            color: Color::BLACK,
            position: Some(DefiniteLength::from(px(-20.0))),
        },
        stop(1.0),
    ];
    assert_eq!(positions(&g), [0.0, 0.0, 1.0]);
}

#[test]
fn lengths_resolve_against_the_line() {
    let c = Color::BLACK;
    let stop = |p: Option<DefiniteLength>| ColorStop {
        color: c,
        position: p,
    };
    let mut g = Gradient {
        kind: GradientKind::Linear { angle: deg(90.0) },
        stops: vec![
            stop(Some(DefiniteLength::from(px(0.0)))),
            stop(Some(DefiniteLength::from(px(10.0)))),
            stop(None),
            stop(Some(DefiniteLength::from(percentage(0.5)))),
        ],
        repeating: true,
    };
    assert!(g.has_lengths());
    // Across a 200 × 50 box: the line is the width.
    let p: Vec<f32> = g
        .resolved_stops(size(px(200.0), px(50.0)))
        .into_iter()
        .map(|(_, p)| p.0)
        .collect();
    assert_eq!(p, [0.0, 0.05, 0.275, 0.5]);
    // Down: the height.
    g.kind = GradientKind::Linear { angle: deg(180.0) };
    assert!((g.resolved_stops(size(px(200.0), px(50.0)))[1].1.0 - 0.2).abs() < 1e-6);
    // Diagonal over a square: the diagonal.
    g.kind = GradientKind::Linear { angle: deg(45.0) };
    let line = g.line_length(size(px(100.0), px(100.0)));
    assert!((line.0 - 100.0 * std::f32::consts::SQRT_2).abs() < 1e-3);
    // Radial: the ray to the ending shape (a circle to the farthest
    // side of a 200 × 100 box from its center is 100 points).
    g.kind = GradientKind::Radial {
        circle: true,
        size: GradientSize::FarthestSide,
        x: percentage(0.5),
        y: percentage(0.5),
    };
    assert!((g.line_length(size(px(200.0), px(100.0))).0 - 100.0).abs() < 1e-4);
    assert!((g.resolved_stops(size(px(200.0), px(100.0)))[1].1.0 - 0.1).abs() < 1e-6);
    // An empty box puts lengths at the start or past the end, still
    // in order.
    g.kind = GradientKind::Linear { angle: deg(90.0) };
    let p: Vec<f32> = g
        .resolved_stops(size(px(0.0), px(0.0)))
        .into_iter()
        .map(|(_, p)| p.0)
        .collect();
    assert_eq!(p[0], 0.0);
    assert!(p.windows(2).all(|w| w[0] <= w[1]));
}

/// A linear gradient of the stops `stops` (colors at fractions of the
/// line).
fn bands(stops: &[(Color, f32)], repeating: bool) -> Gradient {
    Gradient {
        kind: GradientKind::Linear { angle: deg(90.0) },
        stops: stops
            .iter()
            .map(|&(color, p)| ColorStop {
                color,
                position: Some(DefiniteLength::from(percentage(p))),
            })
            .collect(),
        repeating,
    }
}

/// A repeating gradient's stops over the whole line, within `0..=1`:
/// a band of 0..0.1 again every tenth, the ends cut at the colors
/// there; over more than the line (a radial gradient's rings past its
/// ending shape) as fractions of that.
#[test]
fn repeating_stops_unroll_over_the_line() {
    let (red, blue) = (Color(0xff00_00ff), Color(0x0000_ffff));
    let box_size = size(px(100.0), px(100.0));
    let g = bands(&[(red, 0.0), (blue, 0.1)], true);
    let stops = g.unrolled_stops(box_size, percentage(1.0));
    assert!(stops.iter().all(|s| (0.0..=1.0).contains(&s.1.0)));
    assert!(stops.windows(2).all(|w| w[0].1 <= w[1].1));
    assert_eq!(stops[0], (red, percentage(0.0)));
    assert_eq!(stops[stops.len() - 1], (blue, percentage(1.0)));
    // Half-period repeat ending right at reach=1 preserves the incoming stop color.
    let half_band = bands(&[(red, 0.0), (blue, 0.5)], true);
    let half_stops = half_band.unrolled_stops(box_size, percentage(1.0));
    assert_eq!(
        half_stops,
        vec![
            (red, percentage(0.0)),
            (blue, percentage(0.5)),
            (red, percentage(0.5)),
            (blue, percentage(1.0)),
        ]
    );
    for k in 1..10 {
        let at = |c: Color| {
            stops
                .iter()
                .any(|s| s.0 == c && (s.1.0 - k as f32 * 0.1).abs() < 1e-4)
        };
        assert!(at(red) && at(blue), "{k}: {stops:?}");
    }
    // Half a band later, both ways: the ends cut halfway through a
    // band, at the color between.
    let g = bands(&[(red, 0.125), (blue, 0.375)], true);
    let stops = g.unrolled_stops(box_size, percentage(1.0));
    let purple = Color(0x8000_80ff);
    assert_eq!(stops[0], (purple, percentage(0.0)));
    assert_eq!(stops[stops.len() - 1], (purple, percentage(1.0)));
    assert!(stops.windows(2).all(|w| w[0].1 <= w[1].1));
    // A fade to transparent keeps its hue where it is cut.
    let g = bands(&[(red, 0.0), (Color::TRANSPARENT, 0.3)], true);
    let stops = g.unrolled_stops(box_size, percentage(1.0));
    assert_eq!(stops[stops.len() - 1].0.0 & 0xffff_ff00, 0xff00_0000);
    // Over twice the line.
    let g = bands(&[(red, 0.0), (blue, 0.1)], true);
    let stops = g.unrolled_stops(box_size, percentage(2.0));
    assert_eq!(stops[stops.len() - 1].1, percentage(1.0));
    let blue_at = |p: f32| {
        stops
            .iter()
            .any(|s| s.0 == blue && (s.1.0 - p).abs() < 1e-4)
    };
    assert!(blue_at(0.05) && blue_at(0.95), "{stops:?}");
}

/// A hatch's copies stay in order over any box: a copy's first stop,
/// shifted by whole periods, rounds a hair before the one ending the
/// copy before it on most line lengths, and CoreGraphics draws stops
/// out of order as a smeared band.
#[test]
fn repeating_stops_stay_in_order() {
    let (red, clear) = (Color(0xff00_004d), Color::TRANSPARENT);
    let stop = |color, at: f32| ColorStop {
        color,
        position: Some(DefiniteLength::from(px(at))),
    };
    let hatch = Gradient {
        kind: GradientKind::Linear { angle: deg(-45.0) },
        stops: vec![
            stop(red, 0.0),
            stop(red, 1.0),
            stop(clear, 1.0),
            stop(clear, 6.0),
        ],
        repeating: true,
    };
    for width in 100..400 {
        let box_size = size(px(width as f32 * 0.75), px(140.0));
        let stops = hatch.unrolled_stops(box_size, percentage(1.0));
        assert!(
            stops.windows(2).all(|w| w[0].1 <= w[1].1),
            "{width}: {stops:?}"
        );
    }
}

/// Stops that do not repeat come out as resolved: a gradient that is
/// not repeating (stops past the end too), and one whose period
/// vanishes; a period of 1pt along a long line still repeats.
#[test]
fn other_stops_unroll_as_resolved() {
    let (red, blue) = (Color(0xff00_00ff), Color(0x0000_ffff));
    let box_size = size(px(100.0), px(100.0));
    for g in [
        bands(&[(red, 0.0), (blue, 0.1)], false),
        bands(&[(red, 0.0), (blue, 1.5)], false),
        bands(&[(red, 0.5), (blue, 0.5)], true),
    ] {
        assert_eq!(
            g.unrolled_stops(box_size, percentage(1.0)),
            g.resolved_stops(box_size)
        );
    }
    let hatch = Gradient {
        stops: vec![
            ColorStop {
                color: red,
                position: Some(DefiniteLength::from(px(0.0))),
            },
            ColorStop {
                color: blue,
                position: Some(DefiniteLength::from(px(1.0))),
            },
        ],
        ..bands(&[], true)
    };
    let stops = hatch.unrolled_stops(size(px(4000.0), px(10.0)), percentage(1.0));
    assert!(stops.len() > 4000, "{}", stops.len());
}

#[test]
fn matrices_compose_in_order() {
    let m = compose_color_matrices(&[Filter::Invert(1.0), Filter::Brightness(0.5)]).unwrap();
    // White inverted is black; halved stays black. Black: 1 * 0.5.
    let apply = |c: f32| m[0] * c + m[4];
    assert!((apply(1.0) - 0.0).abs() < 1e-6);
    assert!((apply(0.0) - 0.5).abs() < 1e-6);
    assert!(compose_color_matrices(&[Filter::Blur(px(2.0))]).is_none());
}

#[test]
fn corner_angles() {
    let k = GradientKind::LinearCorner {
        right: true,
        bottom: false,
    };
    assert!(
        (k.linear_angle(size(px(100.0), px(100.0)))
            .unwrap()
            .to_degrees()
            - 45.0)
            .abs()
            < 1e-4
    );
    let k = GradientKind::LinearCorner {
        right: true,
        bottom: true,
    };
    assert!(
        (k.linear_angle(size(px(100.0), px(100.0)))
            .unwrap()
            .to_degrees()
            - 135.0)
            .abs()
            < 1e-4
    );
}

#[cfg(test)]
mod repeat_regressions {
    use super::*;

    #[test]
    fn repeated_stop_indices_and_stop_count_stay_bounded() {
        let stops = [
            (Color::BLACK, Percentage(0.0)),
            (Color(0xffff_ffff), Percentage(1.0)),
        ];
        for reach in [f32::NAN, f32::INFINITY, 3e9, 100_000.0] {
            assert!(repeat_stops(&stops, reach).is_none());
        }
        let shifted = [
            (Color::BLACK, Percentage(3e9)),
            (Color(0xffff_ffff), Percentage(3e9 + 512.0)),
        ];
        assert!(repeat_stops(&shifted, 3e9).is_none());
        assert!(repeat_stops(&stops, 2.0).is_some());
    }
}
