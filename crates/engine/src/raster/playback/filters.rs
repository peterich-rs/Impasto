//! Skia blend modes, stroke styles, drop shadows, color matrices, and backdrop effects.

use crate::scene::{
    BackdropMaterial, BlendMode, ColorMatrix, DropShadow, Gradient, StrokeLineStyle,
};
use skia_safe::canvas::SaveLayerRec;
use skia_safe::gradient::{Colors, Gradient as SkGradient, Interpolation, shaders};
use skia_safe::{
    BlendMode as SkBlendMode, Canvas, Color4f, ColorSpace, Paint, PaintCap, Rect, TileMode,
    color_filters, dash_path_effect, image_filters,
};

use crate::raster::RenderStats;
use crate::raster::color::{build_gradient_shader, srgb_u8_to_color};

pub(super) fn apply_gradient_masks(
    canvas: &Canvas,
    rect: Rect,
    gradients: &[Gradient],
    stats: &mut RenderStats,
) {
    for gradient in gradients {
        if let Some(shader) = build_gradient_shader(gradient, rect, 255) {
            let mut paint = Paint::default();
            paint.set_blend_mode(SkBlendMode::DstIn);
            paint.set_shader(shader);
            canvas.draw_rect(rect, &paint);
            stats.draws = stats.draws.saturating_add(1);
        }
    }
}

pub(super) fn blend_mode_to_sk(mode: BlendMode) -> SkBlendMode {
    match mode {
        BlendMode::SrcOver => SkBlendMode::SrcOver,
        BlendMode::Multiply => SkBlendMode::Multiply,
        BlendMode::Screen => SkBlendMode::Screen,
        BlendMode::Overlay => SkBlendMode::Overlay,
        BlendMode::Darken => SkBlendMode::Darken,
        BlendMode::Lighten => SkBlendMode::Lighten,
        BlendMode::ColorDodge => SkBlendMode::ColorDodge,
        BlendMode::ColorBurn => SkBlendMode::ColorBurn,
        BlendMode::HardLight => SkBlendMode::HardLight,
        BlendMode::SoftLight => SkBlendMode::SoftLight,
        BlendMode::Difference => SkBlendMode::Difference,
        BlendMode::Exclusion => SkBlendMode::Exclusion,
        BlendMode::Hue => SkBlendMode::Hue,
        BlendMode::Saturation => SkBlendMode::Saturation,
        BlendMode::Color => SkBlendMode::Color,
        BlendMode::Luminosity => SkBlendMode::Luminosity,
        BlendMode::PlusLighter => SkBlendMode::Plus,
    }
}

pub(super) fn apply_stroke_line_style(paint: &mut Paint, style: StrokeLineStyle, width: f32) {
    match style {
        StrokeLineStyle::Solid => {}
        StrokeLineStyle::Dashed => {
            paint.set_stroke_cap(PaintCap::Butt);
            let on = (width * 3.0).max(2.0);
            let off = (width * 2.0).max(1.5);
            if let Some(effect) = dash_path_effect::new(&[on, off], 0.0) {
                let _: &mut Paint = paint.set_path_effect(effect);
            }
        }
        StrokeLineStyle::Dotted => {
            paint.set_stroke_cap(PaintCap::Round);
            let gap = (width * 2.0).max(2.0);
            if let Some(effect) = dash_path_effect::new(&[0.01, gap], 0.0) {
                let _: &mut Paint = paint.set_path_effect(effect);
            }
        }
    }
}

pub(super) fn build_drop_shadow_filter(shadows: &[DropShadow]) -> Option<skia_safe::ImageFilter> {
    let valid: Vec<_> = shadows
        .iter()
        .filter(|s| s.color[3] > 0 && s.blur_sigma.is_finite())
        .collect();
    if valid.is_empty() {
        return None;
    }
    if valid.len() == 1 {
        let s = valid[0];
        let sigma = s.blur_sigma.max(0.0);
        return image_filters::drop_shadow(
            (s.offset[0], s.offset[1]),
            (sigma, sigma),
            srgb_u8_to_color(s.color),
            None,
            None,
            None,
        );
    }
    let mut filters = Vec::with_capacity(valid.len() + 1);
    for s in valid {
        let sigma = s.blur_sigma.max(0.0);
        if let Some(f) = image_filters::drop_shadow_only(
            (s.offset[0], s.offset[1]),
            (sigma, sigma),
            srgb_u8_to_color(s.color),
            None,
            None,
            None,
        ) {
            filters.push(f);
        }
    }
    // `merge` composites input filters in order; passing `None` at the end draws the original source over all shadows.
    let mut filter_opts: Vec<Option<skia_safe::ImageFilter>> =
        filters.into_iter().map(Some).collect();
    filter_opts.push(None);
    image_filters::merge(filter_opts, None)
}

pub(super) fn linear_color_matrix_filter(matrix: &ColorMatrix) -> skia_safe::ColorFilter {
    let row_major: [f32; 20] = [
        matrix[0][0],
        matrix[0][1],
        matrix[0][2],
        matrix[0][3],
        matrix[0][4],
        matrix[1][0],
        matrix[1][1],
        matrix[1][2],
        matrix[1][3],
        matrix[1][4],
        matrix[2][0],
        matrix[2][1],
        matrix[2][2],
        matrix[2][3],
        matrix[2][4],
        matrix[3][0],
        matrix[3][1],
        matrix[3][2],
        matrix[3][3],
        matrix[3][4],
    ];
    color_filters::matrix_row_major(&row_major, None)
        .with_working_color_space(ColorSpace::new_srgb_linear())
        .unwrap_or_else(|| color_filters::matrix_row_major(&row_major, None))
}

pub(super) fn apply_backdrop_blur(canvas: &Canvas, rect: Rect, taper: Option<f32>, sigma: f32) {
    let Some(blur) = image_filters::blur((sigma, sigma), TileMode::Clamp, None, None) else {
        return;
    };
    if let Some(taper) = taper
        && taper > 1e-4
    {
        // Composite blurred backdrop with vertical alpha taper toward the bottom sharp backdrop.
        let mut mask_paint = Paint::default();
        mask_paint.set_blend_mode(SkBlendMode::DstIn);
        let top_a = 1.0_f32;
        let bot_a = (1.0 - taper.clamp(0.0, 1.0)).max(0.0);
        let cols = [
            Color4f::new(1.0, 1.0, 1.0, top_a),
            Color4f::new(1.0, 1.0, 1.0, bot_a),
        ];
        let pos = [0.0, 1.0];
        let grad_colors = Colors::new(&cols, Some(&pos), TileMode::Clamp, None);
        let sk_grad = SkGradient::new(grad_colors, Interpolation::default());
        if let Some(shader) = shaders::linear_gradient(
            ((rect.left, rect.top), (rect.left, rect.bottom)),
            &sk_grad,
            None,
        ) {
            mask_paint.set_shader(shader);
            let bd_rec = SaveLayerRec::default().bounds(&rect).backdrop(&blur);
            let bd = canvas.save_layer(&bd_rec);
            canvas.draw_rect(rect, &mask_paint);
            canvas.restore_to_count(bd);
            return;
        }
    }
    let rec = SaveLayerRec::default().bounds(&rect).backdrop(&blur);
    let saved = canvas.save_layer(&rec);
    canvas.restore_to_count(saved);
}

pub(super) fn apply_backdrop_material(canvas: &Canvas, rect: Rect, material: &BackdropMaterial) {
    let s = material.saturation;
    let b = material.brightness;
    let (lr, lg, lb) = (0.2126_f32, 0.7152_f32, 0.0722_f32);
    let inv_s = 1.0 - s;
    let sat_bright: [f32; 20] = [
        (lr * inv_s + s) * b,
        (lg * inv_s) * b,
        (lb * inv_s) * b,
        0.0,
        0.0,
        (lr * inv_s) * b,
        (lg * inv_s + s) * b,
        (lb * inv_s) * b,
        0.0,
        0.0,
        (lr * inv_s) * b,
        (lg * inv_s) * b,
        (lb * inv_s + s) * b,
        0.0,
        0.0,
        0.0,
        0.0,
        0.0,
        1.0,
        0.0,
    ];
    let cf = color_filters::matrix_row_major(&sat_bright, None)
        .with_working_color_space(ColorSpace::new_srgb_linear());
    let blur = (material.sigma > 0.0)
        .then(|| {
            image_filters::blur(
                (material.sigma, material.sigma),
                TileMode::Clamp,
                None,
                None,
            )
        })
        .flatten();
    let backdrop_filter = match (cf, blur.as_ref()) {
        (Some(cf), Some(blur_filter)) => {
            image_filters::color_filter(cf, Some(blur_filter.clone()), None)
                .or(Some(blur_filter.clone()))
        }
        (Some(cf), None) => image_filters::color_filter(cf, None, None),
        (None, Some(blur_filter)) => Some(blur_filter.clone()),
        (None, None) => None,
    };

    if material.taper > 1e-4 {
        // First keep sharp filtered backdrop at bottom by applying color filter over the whole box.
        if let Some(cf) = color_filters::matrix_row_major(&sat_bright, None)
            .with_working_color_space(ColorSpace::new_srgb_linear())
            && let Some(sharp_cf) = image_filters::color_filter(cf, None, None)
        {
            let sharp_rec = SaveLayerRec::default().bounds(&rect).backdrop(&sharp_cf);
            let s_id = canvas.save_layer(&sharp_rec);
            canvas.restore_to_count(s_id);
        }
        if let Some(filter) = backdrop_filter {
            let mut mask_paint = Paint::default();
            mask_paint.set_blend_mode(SkBlendMode::DstIn);
            let bot_a = (1.0 - material.taper.clamp(0.0, 1.0)).max(0.0);
            let cols = [
                Color4f::new(1.0, 1.0, 1.0, 1.0),
                Color4f::new(1.0, 1.0, 1.0, bot_a),
            ];
            let pos = [0.0, 1.0];
            let grad_colors = Colors::new(&cols, Some(&pos), TileMode::Clamp, None);
            let sk_grad = SkGradient::new(grad_colors, Interpolation::default());
            if let Some(shader) = shaders::linear_gradient(
                ((rect.left, rect.top), (rect.left, rect.bottom)),
                &sk_grad,
                None,
            ) {
                mask_paint.set_shader(shader);
                let bd_rec = SaveLayerRec::default().bounds(&rect).backdrop(&filter);
                let bd = canvas.save_layer(&bd_rec);
                canvas.draw_rect(rect, &mask_paint);
                canvas.restore_to_count(bd);
            }
        }
    } else if let Some(filter) = backdrop_filter {
        let rec = SaveLayerRec::default().bounds(&rect).backdrop(&filter);
        let saved = canvas.save_layer(&rec);
        canvas.restore_to_count(saved);
    }

    // Apply tint overlay in linear space.
    if material.tint[3] > 0.0 {
        let c4f = Color4f::new(
            material.tint[0].max(0.0),
            material.tint[1].max(0.0),
            material.tint[2].max(0.0),
            material.tint[3].clamp(0.0, 1.0),
        );
        let mut tint_paint = Paint::new(c4f, &ColorSpace::new_srgb_linear());
        tint_paint.set_blend_mode(SkBlendMode::SrcATop);
        canvas.draw_rect(rect, &tint_paint);
    }

    // Top 1.5pt edge highlight.
    let highlight_h = 1.5_f32.min(rect.height());
    let highlight_cols = [
        Color4f::new(1.0, 1.0, 1.0, 0.045),
        Color4f::new(1.0, 1.0, 1.0, 0.0),
    ];
    let pos = [0.0, 1.0];
    let grad_colors = Colors::new(&highlight_cols, Some(&pos), TileMode::Clamp, None);
    let sk_grad = SkGradient::new(grad_colors, Interpolation::default());
    if let Some(shader) = shaders::linear_gradient(
        ((rect.left, rect.top), (rect.left, rect.top + highlight_h)),
        &sk_grad,
        None,
    ) {
        let mut hi_paint = Paint::default();
        hi_paint.set_shader(shader);
        hi_paint.set_blend_mode(SkBlendMode::Plus);
        canvas.draw_rect(
            Rect::from_xywh(rect.left, rect.top, rect.width(), highlight_h),
            &hi_paint,
        );
    }
}

/// Returns the upper bound on linear scaling of a 2D affine Skia [`skia_safe::Matrix`],
/// or `None` if the matrix has perspective or non-finite entries.
pub(super) fn matrix_max_scale(ctm: &skia_safe::Matrix) -> Option<f32> {
    if ctm.has_perspective() {
        return None;
    }
    let sx = ctm.scale_x();
    let kx = ctm.skew_x();
    let ky = ctm.skew_y();
    let sy = ctm.scale_y();
    let x_scale = sx.hypot(ky);
    let y_scale = kx.hypot(sy);
    let max_scale = x_scale.max(y_scale);
    (max_scale.is_finite() && max_scale > 0.0).then_some(max_scale)
}

/// Computes local `SaveLayerRec::bounds` uniting unfiltered content bounds with all
/// `offset + 3 * sigma` drop-shadow kernels.
pub(super) fn drop_shadow_layer_bounds(
    local_content: Rect,
    shadows: &[DropShadow],
) -> Option<Rect> {
    if !local_content.left.is_finite()
        || !local_content.top.is_finite()
        || !local_content.right.is_finite()
        || !local_content.bottom.is_finite()
    {
        return None;
    }
    let mut bounds = local_content;
    for s in shadows {
        if s.color[3] == 0 {
            continue;
        }
        if !s.offset[0].is_finite() || !s.offset[1].is_finite() || !s.blur_sigma.is_finite() {
            return None;
        }
        let pad = s.blur_sigma.max(0.0) * 3.0 + 1.0;
        let shifted = Rect::from_ltrb(
            local_content.left + s.offset[0] - pad,
            local_content.top + s.offset[1] - pad,
            local_content.right + s.offset[0] + pad,
            local_content.bottom + s.offset[1] + pad,
        );
        bounds.join(shifted);
    }
    (bounds.left.is_finite()
        && bounds.top.is_finite()
        && bounds.right.is_finite()
        && bounds.bottom.is_finite()
        && bounds.width() > 0.0
        && bounds.height() > 0.0)
        .then_some(bounds)
}

/// Expands world-space logical damage by the reverse Gaussian blur kernel radius so
/// neighbor geometry contributing to damaged output pixels is not culled.
pub(super) fn expand_damage_for_blur_input(
    damage_world: Rect,
    sigma: f32,
    ctm_max_scale: f32,
) -> Rect {
    let pad = (sigma * 3.0 * ctm_max_scale).ceil() + 2.0;
    damage_world.with_outset((pad, pad))
}

/// Expands world-space logical damage by the reverse offset and blur kernel of every
/// drop shadow so off-damage source geometry casting shadows into `damage_world` is not culled.
pub(super) fn expand_damage_for_drop_shadow_input(
    damage_world: Rect,
    shadows: &[DropShadow],
    logical_ctm: &skia_safe::Matrix,
) -> Option<Rect> {
    let max_scale = matrix_max_scale(logical_ctm)?;
    let mut expanded = damage_world;
    for s in shadows {
        if s.color[3] == 0 {
            continue;
        }
        if !s.offset[0].is_finite() || !s.offset[1].is_finite() || !s.blur_sigma.is_finite() {
            return None;
        }
        let offset_world = logical_ctm.map_vector((s.offset[0], s.offset[1]));
        if !offset_world.x.is_finite() || !offset_world.y.is_finite() {
            return None;
        }
        let pad = (s.blur_sigma.max(0.0) * 3.0 * max_scale).ceil() + 2.0;
        let reverse_src = Rect::from_ltrb(
            damage_world.left - offset_world.x - pad,
            damage_world.top - offset_world.y - pad,
            damage_world.right - offset_world.x + pad,
            damage_world.bottom - offset_world.y + pad,
        );
        expanded.join(reverse_src);
    }
    (expanded.left.is_finite()
        && expanded.top.is_finite()
        && expanded.right.is_finite()
        && expanded.bottom.is_finite())
    .then_some(expanded)
}
