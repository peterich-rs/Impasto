use super::*;

#[test]
fn current_color_in_values() {
    assert!(mentions_current_color(
        "color-mix(in srgb, CurrentColor 50%, red)"
    ));
    // Part of a longer name: not the keyword.
    assert!(!mentions_current_color("var(--currentcolor) currentcolors"));
    assert_eq!(
        with_current_color("0 1px currentColor, 0 2px currentcolor", Color(0x1234_56ff)),
        "0 1px #123456ff, 0 2px #123456ff"
    );
}

#[test]
fn object_positions() {
    use crate::style::style::PositionAxis as A;
    let p = |s: &str| object_position(s).unwrap_or_else(|| panic!("{s}"));
    let l = |v: f32| DefiniteLength::from(px(v));
    let f = |v: f32| DefiniteLength::from(percentage(v));
    let at = ObjectPosition::new;
    assert_eq!(p("center"), ObjectPosition::CENTER);
    assert_eq!(p("top"), at(A::CENTER, A::START));
    assert_eq!(p("bottom"), at(A::CENTER, A::END));
    assert_eq!(p("left"), at(A::START, A::CENTER));
    assert_eq!(p("25%"), at(A::start(f(0.25)), A::CENTER));
    assert_eq!(p("left top"), at(A::START, A::START));
    assert_eq!(p("top left"), at(A::START, A::START));
    assert_eq!(p("bottom right"), at(A::END, A::END));
    assert_eq!(p("center top"), at(A::CENTER, A::START));
    assert_eq!(p("top center"), at(A::CENTER, A::START));
    assert_eq!(p("25% 75%"), at(A::start(f(0.25)), A::start(f(0.75))));
    assert_eq!(p("10px 1rem"), at(A::start(l(10.0)), A::start(l(16.0))));
    assert_eq!(p("right 30%"), at(A::END, A::start(f(0.3))));
    assert_eq!(
        p("right 10px bottom 20%"),
        at(A::end(l(10.0)), A::end(f(0.2)))
    );
    assert_eq!(
        p("bottom 20% right 10px"),
        at(A::end(l(10.0)), A::end(f(0.2)))
    );
    // Not `<position>`s, as in browsers.
    for bad in [
        "",
        "middle",
        "left right",
        "top bottom",
        "10px left",
        "top 10px",
        "left 10px top",
        "center 10px top 5px",
        "left 10px left 5px",
        "1 2 3 4 5",
    ] {
        assert!(object_position(bad).is_none(), "{bad}");
    }
    // Written back as CSS, it reads the same.
    for s in ["top left", "25% 75%", "right 10px bottom 20%", "center"] {
        let v = p(s);
        assert_eq!(p(&v.to_string()), v, "{s}");
    }
}

#[test]
fn object_positions_place_content() {
    use crate::style::geometry::{point, size};
    let at = |s: &str| {
        // A 100x300 image covering a 100x100 box.
        object_position(s)
            .unwrap()
            .place(size(px(100.0), px(100.0)), size(px(100.0), px(300.0)))
    };
    assert_eq!(at("center"), point(px(0.0), px(-100.0)));
    assert_eq!(at("top"), point(px(0.0), px(0.0)));
    assert_eq!(at("bottom"), point(px(0.0), px(-200.0)));
    assert_eq!(at("left 10px top 25%"), point(px(10.0), px(-50.0)));
    assert_eq!(at("right 10px bottom 10px"), point(px(-10.0), px(-210.0)));
}

/// The packed values CSS colors had before the Rust API took `Hsla`
/// (`crate::style::color`): TSX apps render as they did.
#[test]
fn css_colors_keep_their_packed_values() {
    for (css, packed) in [
        ("#fff", 0xffffffff),
        ("#0000", 0x00000000),
        ("#1a2b3c", 0x1a2b3cff),
        ("#1a2b3c80", 0x1a2b3c80),
        ("rgb(255, 0, 10)", 0xff000aff),
        ("rgb(0 0 0 / 0.1)", 0x0000001a),
        ("rgba(0,0,0,0.5)", 0x00000080),
        ("rgb(50% 25% 12.5%)", 0x804020ff),
        ("rgb(12.7 200.4 99.5)", 0x0dc864ff),
        ("hsl(0 100% 50%)", 0xff0000ff),
        ("hsl(120, 100%, 25%)", 0x008000ff),
        ("hsl(240 100% 50%)", 0x0000ffff),
        ("hsl(200 50% 50%)", 0x4095bfff),
        ("hsl(30 80% 60% / 0.4)", 0xeb994766),
        ("hsl(-30 80% 60%)", 0xeb4799ff),
        ("hsl(390 80% 60%)", 0xeb9947ff),
        ("hsl(0.5turn 33% 77%)", 0xb1d8d8ff),
        ("hsl(1rad 20% 30%)", 0x5c5a3dff),
        ("hsla(210, 40%, 96%, 0.85)", 0xf1f5f9d9),
        ("hsl(359.9 100% 50%)", 0xff0000ff),
        ("hsl(17 3% 97%)", 0xf8f7f7ff),
        ("hsl(222.2 84% 4.9%)", 0x020817ff),
        ("hsl(217.2 91.2% 59.8%)", 0x3b82f6ff),
        ("hsl(0 0% 50%)", 0x808080ff),
        ("hsl(60 100% 100%)", 0xffffffff),
        ("hsl(300 76% 72%)", 0xee81eeff),
        ("hsl(45deg 93% 47%)", 0xe7b008ff),
        ("hsl(160 84% 39% / 50%)", 0x10b77f80),
        ("oklch(62.3% 0.214 259.815)", 0x2b7fffff),
        ("oklab(1 0 0)", 0xffffffff),
        ("oklch(0.7 0.1 30 / 0.5)", 0xd5867980),
        ("RebeccaPurple", 0x663399ff),
        ("transparent", 0x00000000),
        ("teal", 0x008080ff),
    ] {
        assert_eq!(color(css), Some(Color(packed)), "{css}");
        // And through the Rust API's colors.
        let hsla: crate::style::Hsla = css.parse().unwrap();
        assert_eq!(Color::from(hsla), Color(packed), "{css}");
    }
}

#[test]
fn colors() {
    assert_eq!(color("#fff"), Some(Color(0xffff_ffff)));
    assert_eq!(color("rgb(255, 0, 10)"), Some(Color(0xff00_0aff)));
    assert_eq!(color("rgb(0 0 0 / 0.1)"), Some(Color(0x0000_001a)));
    assert_eq!(color("rgba(0,0,0,0.5)"), Some(Color(0x0000_0080)));
    assert_eq!(color("hsl(0 100% 50%)"), Some(Color(0xff00_00ff)));
    assert_eq!(color("hsl(120, 100%, 25%)"), Some(Color(0x0080_00ff)));
    assert_eq!(color("RebeccaPurple"), Some(Color(0x6633_99ff)));
    assert_eq!(color("transparent"), Some(Color::TRANSPARENT));
    // Tailwind's blue-500.
    assert_eq!(
        color("oklch(62.3% 0.214 259.815)"),
        Some(Color(0x2b7f_ffff))
    );
    assert_eq!(color("oklab(1 0 0)"), Some(Color(0xffff_ffff)));
    assert_eq!(color("nope"), None);
}

/// Whether two packed colors differ by at most one step per channel:
/// mixes of polar colors go through 8-bit inputs and `f32` math.
pub(super) fn near(a: Option<Color>, b: Option<Color>) -> bool {
    let (Some(Color(a)), Some(Color(b))) = (a, b) else {
        return false;
    };
    (0..4).all(|i| ((a >> (i * 8)) & 0xff).abs_diff((b >> (i * 8)) & 0xff) <= 1)
}

/// `color-mix()`, against what CSS Color 5 and browsers compute.
#[test]
fn color_mix() {
    for (css, packed) in [
        // Both percentages omitted: 50 / 50.
        ("color-mix(in srgb, red, blue)", 0x800080ff),
        ("COLOR-MIX(IN SRGB, red, blue)", 0x800080ff),
        // One omitted: the rest of 100%, before or after the color.
        ("color-mix(in srgb, red 25%, blue)", 0x4000bfff),
        ("color-mix(in srgb, 25% red, blue)", 0x4000bfff),
        ("color-mix(in srgb, red, blue 75%)", 0x4000bfff),
        ("color-mix(in srgb, red 100%, blue)", 0xff0000ff),
        // A sum below 100%: scaled, and the result's alpha times the sum.
        ("color-mix(in srgb, red 20%, blue 30%)", 0x66009980),
        // A sum above 100%: scaled, alpha kept.
        ("color-mix(in srgb, red 75%, blue 75%)", 0x800080ff),
        // Premultiplied alpha: transparent only lowers the alpha.
        ("color-mix(in srgb, #ff0000 30%, transparent)", 0xff00004d),
        ("color-mix(in oklab, transparent, #3b82f6)", 0x3b82f680),
        ("color-mix(in oklch, transparent, #3b82f6 40%)", 0x3b82f666),
        (
            "color-mix(in srgb, rgb(255 0 0 / 0.5), rgb(0 0 255))",
            0x5500aabf,
        ),
        ("color-mix(in srgb-linear, red, blue)", 0xbc00bcff),
        ("color-mix(in xyz, red, blue)", 0xbc00bcff),
        ("color-mix(in oklab, white, black)", 0x636363ff),
        // HSL hues: shorter and longer ways around.
        (
            "color-mix(in hsl, hsl(350 100% 50%), hsl(30 100% 50%))",
            0xff2b00ff,
        ),
        (
            "color-mix(in hsl longer hue, hsl(350 100% 50%), hsl(30 100% 50%))",
            0x00d5ffff,
        ),
        // Nested.
        (
            "color-mix(in srgb, color-mix(in srgb, red, blue), black)",
            0x400040ff,
        ),
    ] {
        assert!(
            near(color(css), Some(Color(packed))),
            "{css}: {:x?}",
            color(css)
        );
    }
    // OKLCh hue interpolation, against the colors it should land on.
    let a = "oklch(0.7 0.1 350)";
    let b = "oklch(0.7 0.1 30)";
    for (method, expected) in [
        ("", "oklch(0.7 0.1 10)"),
        (" shorter hue", "oklch(0.7 0.1 10)"),
        (" longer hue", "oklch(0.7 0.1 190)"),
        (" increasing hue", "oklch(0.7 0.1 10)"),
        (" decreasing hue", "oklch(0.7 0.1 190)"),
    ] {
        let css = format!("color-mix(in oklch{method}, {a}, {b})");
        assert!(
            near(color(&css), color(expected)),
            "{css}: {:x?}",
            color(&css)
        );
    }
    // A grey's hue is powerless: the mix keeps the other color's.
    assert!(near(
        color("color-mix(in oklch, white, oklch(0.7 0.1 30))"),
        color("oklch(0.85 0.05 30)")
    ));
    assert!(near(
        color("color-mix(in hsl, white, hsl(120 100% 50%))"),
        color("hsl(120 50% 75%)")
    ));
    for css in [
        "color-mix(in srgb, red 0%, blue 0%)",
        "color-mix(in srgb, red -10%, blue)",
        "color-mix(in srgb, red 120%, blue)",
        "color-mix(in srgb, red 10% 20%, blue)",
        "color-mix(in srgb, red 10, blue)",
        "color-mix(srgb, red, blue)",
        "color-mix(in nope, red, blue)",
        "color-mix(in srgb shorter hue, red, blue)",
        "color-mix(in oklch sideways hue, red, blue)",
        "color-mix(in oklch shorter, red, blue)",
        "color-mix(in srgb, red)",
        "color-mix(in srgb, red, blue, green)",
        "color-mix(in srgb, red, nope)",
    ] {
        assert_eq!(color(css), None, "{css}");
    }
}

#[test]
fn shadows() {
    let s = box_shadows("0 1px 3px 0 rgb(0 0 0 / 0.1), inset 0 1px 2px -1px #f00").unwrap();
    assert_eq!(s.len(), 2);
    assert_eq!(
        (s[0].offset_y, s[0].blur, s[0].spread),
        (px(1.0), px(3.0), px(0.0))
    );
    assert_eq!(s[0].color, Color(0x0000_001a));
    assert!(s[1].inset);
    assert_eq!(s[1].spread, px(-1.0));
    assert_eq!(s[1].color, Color(0xff00_00ff));
    assert!(box_shadows("none").unwrap().is_empty());
    assert!(box_shadows("1px").is_none());
}

/// `cargo test --release -p style bench_gradient_oklab -- --ignored
/// --nocapture`: the stops a Tailwind gradient gets, sampled in Oklab,
/// which its node's styling pays each time its classes apply.
#[test]
#[ignore]
fn bench_gradient_oklab() {
    use crate::style::geometry::percentage;
    let stops = |c: [u32; 3]| {
        [0.0, 0.4, 1.0]
            .iter()
            .zip(c)
            .map(|(&p, c)| ColorStop {
                color: Color(c),
                position: Some(percentage(p).into()),
            })
            .collect::<Vec<_>>()
    };
    for c in [
        [0x2b7f_ffff, 0xad46_ffff, 0xf633_9aff],
        [0xff00_00ff, 0x00ff_00ff, 0x0000_ffff],
        [0x1818_1bff, 0x2727_2aff, 0],
    ] {
        let n = interpolate_stops(stops(c), Interpolation::OKLAB).len();
        let t = std::time::Instant::now();
        for _ in 0..1000 {
            std::hint::black_box(interpolate_stops(stops(c), Interpolation::OKLAB));
        }
        println!("{c:08x?}: {n} stops, {:?} per gradient", t.elapsed() / 1000);
    }
}

#[test]
fn gradient_syntax() {
    let g = gradient("linear-gradient(to right, #f00, rgb(0 0 255) 80%)").unwrap();
    assert_eq!(g.kind, GradientKind::Linear { angle: deg(90.0) });
    assert_eq!(g.stops[1].position, Some(percentage(0.8).into()));
    let g = gradient("linear-gradient(45deg in oklab, red, blue)").unwrap();
    assert_eq!(g.kind, GradientKind::Linear { angle: deg(45.0) });
    // `in oklab` mixes in Oklab: stops sampled there are placed between
    // the two, the halfway one CSS's `color-mix(in oklab, red, blue)`.
    assert!(g.stops.len() > 2);
    let half = g
        .stops
        .iter()
        .find(|s| s.position == Some(percentage(0.5).into()))
        .unwrap();
    assert_eq!(half.color, color("color-mix(in oklab, red, blue)").unwrap());
    // In sRGB (or saying nothing, legacy colors), the platforms' own.
    for g in [
        "linear-gradient(in srgb, red, blue)",
        "linear-gradient(red, blue)",
        "linear-gradient(#f00, rgb(0 0 255), hsl(120 100% 50%))",
        "linear-gradient(in srgb, oklch(60% 0.2 30), blue)",
    ] {
        assert!(gradient(g).unwrap().stops.len() <= 3, "{g}");
    }
    // Saying nothing with a modern color, Oklab (CSS Color 4).
    assert!(
        gradient("linear-gradient(oklch(60% 0.2 30), blue)")
            .unwrap()
            .stops
            .len()
            > 2
    );
    let g = gradient("linear-gradient(to right in oklch longer hue, red, blue)").unwrap();
    assert_eq!(g.kind, GradientKind::Linear { angle: deg(90.0) });
    assert!(g.stops.len() >= 5);
    // The method before the direction, and in any case.
    for g in [
        "linear-gradient(in oklch longer hue to right, red, blue)",
        "linear-gradient(IN OKLCH LONGER HUE to right, red, blue)",
    ] {
        let g = gradient(g).unwrap();
        assert_eq!(g.kind, GradientKind::Linear { angle: deg(90.0) }, "{g:?}");
        assert!(g.stops.len() >= 5);
    }
    let g = gradient("radial-gradient(in oklab circle at 25% 75%, red, blue)").unwrap();
    assert!(matches!(g.kind, GradientKind::Radial { circle: true, .. }));
    assert!(g.stops.len() > 2);
    let g = gradient("linear-gradient(in hsl, red 0 10px, blue 30px)").unwrap();
    assert_eq!(g.stops[1].position, Some(px(10.0).into()));
    assert!(g.stops.len() > 3);
    assert_eq!(g.stops.last().unwrap().position, Some(px(30.0).into()));
    // A space Impasto does not mix in is no gradient (a browser's is).
    assert!(gradient("linear-gradient(in display-p3, red, blue)").is_none());
    // A stop holding `in` inside a function is a stop.
    assert!(gradient("linear-gradient(color-mix( in srgb, red, blue), blue)").is_some());
    let g = gradient("radial-gradient(circle at 25% 75%, red, blue)").unwrap();
    assert_eq!(
        g.kind,
        GradientKind::Radial {
            circle: true,
            size: GradientSize::FarthestCorner,
            x: percentage(0.25),
            y: percentage(0.75)
        }
    );
    let g = gradient("conic-gradient(from 90deg, red, blue, red)").unwrap();
    assert_eq!(g.stops.len(), 3);
    assert!(gradient("linear-gradient(red)").unwrap().stops.len() == 2);
}

#[test]
fn gradient_stop_positions() {
    let at = |g: &Gradient| g.stops.iter().map(|s| s.position).collect::<Vec<_>>();
    let fraction = |f: f32| DefiniteLength::from(percentage(f));
    let points = |p: f32| DefiniteLength::from(px(p));
    let g = gradient("repeating-linear-gradient(90deg, red 0px, blue 10px)").unwrap();
    assert!(g.repeating);
    assert_eq!(at(&g), [Some(fraction(0.0)), Some(points(10.0))]);
    // Lengths in every unit, mixed with percentages; two positions
    // make a band.
    let g = gradient("linear-gradient(red 0 1rem, blue 50%, green 2pt)").unwrap();
    assert_eq!(
        at(&g),
        [
            Some(fraction(0.0)),
            Some(points(16.0)),
            Some(fraction(0.5)),
            Some(points(8.0 / 3.0))
        ]
    );
    let g = gradient("radial-gradient(circle, red 4px, blue 20px)").unwrap();
    assert_eq!(at(&g), [Some(points(4.0)), Some(points(20.0))]);
    // Conic stops are angles (as fractions of a turn) or percentages.
    let g = gradient("conic-gradient(red 0deg 90deg, blue 0.5turn, green 75%)").unwrap();
    assert_eq!(
        at(&g),
        [
            Some(fraction(0.0)),
            Some(fraction(0.25)),
            Some(fraction(0.5)),
            Some(fraction(0.75))
        ]
    );
    assert!(gradient("conic-gradient(red 10px, blue)").is_none());
    assert!(gradient("linear-gradient(red 90deg, blue)").is_none());
    assert!(gradient("linear-gradient(red 0 10px 20px, blue)").is_none());
}

#[test]
fn filter_lists() {
    let f = filters("blur(4px) brightness(120%) hue-rotate(90deg) drop-shadow(0 1px 2px #000)")
        .unwrap();
    assert_eq!(f[0], Filter::Blur(px(4.0)));
    assert_eq!(f[1], Filter::Brightness(1.2));
    assert_eq!(f[2], Filter::HueRotate(deg(90.0)));
    assert!(matches!(
        f[3],
        Filter::DropShadow {
            blur: crate::style::geometry::Points(2.0),
            ..
        }
    ));
}

#[test]
fn units() {
    assert_eq!(length("0.5rem"), Some(8.0));
    // CSS's absolute units: 1pt is 1/72 of an inch, 4/3 of a pixel.
    assert_eq!(length("12pt"), Some(16.0));
    assert_eq!(angle("0.25turn"), Some(90.0));
    assert_eq!(words("a rgb(0 0 0) b"), ["a", "rgb(0 0 0)", "b"]);
    assert_eq!(split_top("a(1,2), b", ','), ["a(1,2)", "b"]);
}

#[cfg(test)]
mod regression_tests {
    use super::*;

    #[test]
    fn gradients_reject_invalid_geometry_without_slicing_utf8() {
        for input in [
            "linear-gradient(1°, red, blue)",
            "linear-gradient(90deg junk, red, blue)",
            "radial-gradient(circle junk, red, blue)",
            "radial-gradient(circle at left top center, red, blue)",
            "conic-gradient(from 90deg junk, red, blue)",
        ] {
            assert!(gradient(input).is_none(), "{input}");
        }
        assert!(gradient("linear-gradient(90deg in\u{2003}srgb, red, blue)").is_some());
        assert!(gradient("radial-gradient(circle at top left, red, blue)").is_some());
        let expected_pos = gradient("radial-gradient(circle at 25% 0%, red, blue)").unwrap();
        assert_eq!(
            gradient("radial-gradient(circle at left 25% top 0%, red, blue)")
                .as_ref()
                .map(|g| &g.kind),
            Some(&expected_pos.kind),
        );
        let right_bottom = gradient("radial-gradient(circle at 75% 90%, red, blue)").unwrap();
        assert_eq!(
            gradient("radial-gradient(circle at right 25% bottom 10%, red, blue)")
                .as_ref()
                .map(|g| &g.kind),
            Some(&right_bottom.kind),
        );
        assert!(gradient("radial-gradient(circle at left 10% right 20%, red, blue)").is_none());
        let left_top = gradient("radial-gradient(circle at left 25% top, red, blue)").unwrap();
        assert_eq!(left_top.kind, expected_pos.kind);
        let center_bottom = gradient("radial-gradient(circle at 50% 90%, red, blue)").unwrap();
        assert_eq!(
            gradient("radial-gradient(circle at center bottom 10%, red, blue)")
                .as_ref()
                .map(|g| &g.kind),
            Some(&center_bottom.kind),
        );
        let top_right = gradient("radial-gradient(circle at 80% 0%, red, blue)").unwrap();
        assert_eq!(
            gradient("radial-gradient(circle at top right 20%, red, blue)")
                .as_ref()
                .map(|g| &g.kind),
            Some(&top_right.kind),
        );
        for invalid in [
            "radial-gradient(circle at left 25% right, red, blue)",
            "radial-gradient(circle at center 25% top, red, blue)",
            "radial-gradient(circle at left 10 top 0, red, blue)",
            "radial-gradient(circle at left 10px top 0, red, blue)",
        ] {
            assert!(gradient(invalid).is_none(), "{invalid}");
        }
        let left_pct_top_zero =
            gradient("radial-gradient(circle at left 25% top 0, red, blue)").unwrap();
        assert_eq!(left_pct_top_zero.kind, expected_pos.kind);
        assert!(gradient("conic-gradient(from 90deg at 20% 40%, red, blue)").is_some());
    }

    #[test]
    fn nested_color_mix_is_bounded() {
        let nested = |depth| {
            (0..depth).fold("blue".to_owned(), |color, _| {
                format!("color-mix(in srgb, {color}, red)")
            })
        };
        assert!(color(&nested(32)).is_some());
        assert!(color(&nested(33)).is_none());
    }

    #[test]
    fn oklch_and_drop_shadow_reject_unsupported_tokens() {
        assert!(color("oklch(50% 0.2 invalid)").is_none());
        assert!(color("oklch(50% 0.2 25deg)").is_some());
        assert_eq!(color("oklch(50% 0 none)"), color("oklch(50% 0 0)"));
        assert_eq!(
            color("oklch(50% 0.2 120 / none)"),
            color("oklch(50% 0.2 120 / 0)")
        );
        assert!(color("rgb(255, 0, 0 / none)").is_none());
        assert!(near(
            color("color-mix(in oklch, oklch(0.7 0.1 none), oklch(0.7 0.1 120))"),
            color("oklch(0.7 0.1 120)"),
        ));
        assert_ne!(
            color("color-mix(in oklch, oklch(0.7 0.1 none), oklch(0.7 0.1 120))"),
            color("color-mix(in oklch, oklch(0.7 0.1 0), oklch(0.7 0.1 120))"),
        );
        assert!(filters("drop-shadow(inset 1px 2px)").is_none());
        assert!(filters("drop-shadow(1px 2px 3px 0px blue)").is_none());
        assert!(filters("drop-shadow(1px 2px 3px blue)").is_some());
        assert!(box_shadows("inset 1px 2px 3px 4px blue").is_some());
    }
}
