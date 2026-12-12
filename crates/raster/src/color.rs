//! Color space conversions and Skia gradient shader builders.

use engine::scene::{ColorSpace as SceneColorSpace, ColorStop, Gradient};
use skia_safe::gradient::{Colors, Gradient as SkGradient, Interpolation, interpolation, shaders};
use skia_safe::{
    Color, Color4f, ColorSpace, Matrix, Point, Rect, Shader, TileMode, named_gamut,
    named_transfer_fn,
};

/// Converts an sRGB `[r, g, b, a]` byte array to a Skia `Color`.
pub(crate) fn srgb_u8_to_color([r, g, b, a]: [u8; 4]) -> Color {
    Color::from_argb(a, r, g, b)
}

/// Converts an sRGB byte array with an external byte opacity multiplier to a Skia `Color`.
pub(crate) fn srgb_u8_with_alpha([r, g, b, a]: [u8; 4], alpha: u8) -> Color {
    let combined = u8::try_from((u16::from(a) * u16::from(alpha) + 127) / 255).unwrap_or(255);
    Color::from_argb(combined, r, g, b)
}

/// Converts a single sRGB channel byte to linear light in `0.0..=1.0`.
pub(crate) fn srgb_to_linear(channel: u8) -> f32 {
    let x = f32::from(channel) / 255.0;
    if x <= 0.04045 {
        x / 12.92
    } else {
        ((x + 0.055) / 1.055).powf(2.4)
    }
}

/// Converts a premultiplied linear-sRGB `[f32; 4]` value into an unpremultiplied
/// `Color4f` in `ColorSpace::new_srgb_linear()`.
pub(crate) fn premul_linear_to_color4f(color: [f32; 4]) -> (Color4f, ColorSpace) {
    let a = color[3].clamp(0.0, 1.0);
    let [r, g, b] = if a > 1e-6 {
        [
            (color[0] / a).max(0.0),
            (color[1] / a).max(0.0),
            (color[2] / a).max(0.0),
        ]
    } else {
        [0.0, 0.0, 0.0]
    };
    (Color4f::new(r, g, b, a), ColorSpace::new_srgb_linear())
}

fn display_p3_srgb_transfer() -> ColorSpace {
    ColorSpace::new_rgb(&named_transfer_fn::SRGB, &named_gamut::DISPLAY_P3)
        .unwrap_or_else(ColorSpace::new_srgb)
}

fn stop_color_in_srgb_linear(stop: &ColorStop, alpha: u8) -> Color4f {
    let alpha_scale = f32::from(alpha) / 255.0;
    let a = (f32::from(stop.color[3]) / 255.0) * alpha_scale;
    match stop.space {
        SceneColorSpace::Srgb => Color4f::new(
            srgb_to_linear(stop.color[0]),
            srgb_to_linear(stop.color[1]),
            srgb_to_linear(stop.color[2]),
            a,
        ),
        SceneColorSpace::ExtendedLinear => Color4f::new(
            f32::from(stop.color[0]) / 255.0,
            f32::from(stop.color[1]) / 255.0,
            f32::from(stop.color[2]) / 255.0,
            a,
        ),
        SceneColorSpace::DisplayP3 => {
            // Convert Display P3 sRGB-encoded primaries into linear P3, then 3x3 matrix to linear sRGB.
            let r_p3 = srgb_to_linear(stop.color[0]);
            let g_p3 = srgb_to_linear(stop.color[1]);
            let b_p3 = srgb_to_linear(stop.color[2]);
            // Standard Display P3 -> Linear sRGB matrix (Bradford / D65).
            let r = 1.2249401 * r_p3 - 0.2249402 * g_p3;
            let g = -0.0420570 * r_p3 + 1.0420571 * g_p3;
            let b = -0.0196376 * r_p3 - 0.0786361 * g_p3 + 1.0982736 * b_p3;
            Color4f::new(r, g, b, a)
        }
    }
}

pub(crate) fn build_gradient_stops(
    stops: &[ColorStop],
    alpha: u8,
) -> Option<(Vec<Color4f>, Vec<f32>, ColorSpace)> {
    if stops.is_empty() {
        return None;
    }
    let all_p3 = stops.iter().all(|s| s.space == SceneColorSpace::DisplayP3);
    let alpha_scale = f32::from(alpha) / 255.0;
    let mut colors = Vec::with_capacity(stops.len().max(2));
    let mut positions = Vec::with_capacity(stops.len().max(2));
    let mut sorted: Vec<ColorStop> = stops.to_vec();
    sorted.sort_by(|a, b| a.offset.total_cmp(&b.offset));

    let color_space = if all_p3 {
        for stop in &sorted {
            colors.push(Color4f::new(
                f32::from(stop.color[0]) / 255.0,
                f32::from(stop.color[1]) / 255.0,
                f32::from(stop.color[2]) / 255.0,
                (f32::from(stop.color[3]) / 255.0) * alpha_scale,
            ));
            positions.push(stop.offset.clamp(0.0, 1.0));
        }
        display_p3_srgb_transfer()
    } else {
        for stop in &sorted {
            colors.push(stop_color_in_srgb_linear(stop, alpha));
            positions.push(stop.offset.clamp(0.0, 1.0));
        }
        ColorSpace::new_srgb_linear()
    };

    if colors.len() == 1 {
        colors.push(colors[0]);
        positions[0] = 0.0;
        positions.push(1.0);
    }
    Some((colors, positions, color_space))
}

/// Builds a Skia [`Shader`] for an Impasto scene [`Gradient`] within `bounds`.
pub(crate) fn build_gradient_shader(
    gradient: &Gradient,
    bounds: Rect,
    alpha: u8,
) -> Option<Shader> {
    let w = bounds.width();
    let h = bounds.height();
    if !(w.is_finite() && h.is_finite() && w > 0.0 && h > 0.0) {
        return None;
    }
    match gradient {
        Gradient::Linear { start, end, stops } => {
            let (colors, positions, cs) = build_gradient_stops(stops, alpha)?;
            let grad_colors = Colors::new(&colors, Some(&positions), TileMode::Clamp, Some(cs));
            let sk_grad = SkGradient::new(
                grad_colors,
                Interpolation {
                    in_premul: interpolation::InPremul::Yes,
                    ..Interpolation::default()
                },
            );
            let p0 = Point::new(bounds.left + start[0] * w, bounds.top + start[1] * h);
            let p1 = Point::new(bounds.left + end[0] * w, bounds.top + end[1] * h);
            shaders::linear_gradient((p0, p1), &sk_grad, None)
        }
        Gradient::Radial {
            center,
            radii,
            repeat,
            stops,
        } => {
            let rx = (radii[0] * w).abs();
            let ry = (radii[1] * h).abs();
            if !(rx.is_finite() && ry.is_finite() && rx > 1e-5 && ry > 1e-5) {
                return None;
            }
            let (tile_mode, colors, mut positions, cs) = if let Some([first, period]) = repeat {
                let (cols, mut pos, cs) = build_gradient_stops(stops, alpha)?;
                if period.is_finite() && *period > 1e-5 {
                    let scale = *period;
                    let base = *first;
                    for p in &mut pos {
                        *p = (*p * scale + base).clamp(0.0, 1.0);
                    }
                    (TileMode::Repeat, cols, pos, cs)
                } else {
                    (TileMode::Clamp, cols, pos, cs)
                }
            } else {
                let (cols, pos, cs) = build_gradient_stops(stops, alpha)?;
                (TileMode::Clamp, cols, pos, cs)
            };
            // Ensure positions are monotonic if adjusted.
            for idx in 1..positions.len() {
                if positions[idx] < positions[idx - 1] {
                    positions[idx] = positions[idx - 1];
                }
            }
            let grad_colors = Colors::new(&colors, Some(&positions), tile_mode, Some(cs));
            let sk_grad = SkGradient::new(
                grad_colors,
                Interpolation {
                    in_premul: interpolation::InPremul::Yes,
                    ..Interpolation::default()
                },
            );
            let cx = bounds.left + center[0] * w;
            let cy = bounds.top + center[1] * h;
            let mut local = Matrix::translate((cx, cy));
            local.pre_scale((rx, ry), None);
            shaders::radial_gradient((Point::new(0.0, 0.0), 1.0), &sk_grad, &local)
        }
        Gradient::Sweep {
            center,
            start_angle_rad,
            end_angle_rad,
            stops,
        } => {
            let (colors, positions, cs) = build_gradient_stops(stops, alpha)?;
            let grad_colors = Colors::new(&colors, Some(&positions), TileMode::Clamp, Some(cs));
            let sk_grad = SkGradient::new(
                grad_colors,
                Interpolation {
                    in_premul: interpolation::InPremul::Yes,
                    ..Interpolation::default()
                },
            );
            let start_deg = start_angle_rad.to_degrees();
            let mut end_deg = end_angle_rad.to_degrees();
            if end_deg <= start_deg {
                end_deg = start_deg + 360.0;
            }
            let cx = bounds.left + center[0] * w;
            let cy = bounds.top + center[1] * h;
            let local = Matrix::rotate_deg_pivot(start_deg, (cx, cy));
            let span = (end_deg - start_deg).clamp(1e-3, 360.0);
            shaders::sweep_gradient(Point::new(cx, cy), (0.0, span), &sk_grad, &local)
        }
    }
}
