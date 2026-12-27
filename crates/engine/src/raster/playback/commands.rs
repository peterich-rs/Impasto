//! Display-command dispatch, clipping/effect stacks, and cached Gaussian shadows.

use std::sync::Arc;

use crate::scene::{Command, CornerShape, RetainedRect};
use skia_safe::canvas::SaveLayerRec;
use skia_safe::{
    AlphaType, ClipOp, Color, FilterMode, MipmapMode, Paint, Rect, SamplingOptions, TileMode,
    image_filters,
};

use crate::raster::color::srgb_u8_to_color;
use crate::raster::geometry::{RectShape, rect_from_array};

use super::filters::{
    apply_backdrop_blur, apply_backdrop_material, apply_gradient_masks, blend_mode_to_sk,
    build_drop_shadow_filter, drop_shadow_layer_bounds, linear_color_matrix_filter,
};
use super::shadow_cache::{MAX_CACHED_SHADOW_DIM, MAX_CACHED_SHADOW_PIXELS, ShadowKey};
use super::text::draw_shaped_paragraph;
use super::{Playback, PushEntry, is_backface_culled};

impl<'a> Playback<'a> {
    pub(super) fn draw_retained_rect(&mut self, slot: &RetainedRect) {
        self.draw_rect_full(
            slot.bounds,
            slot.radius,
            slot.corners,
            slot.color,
            slot.stroke_width,
            slot.stroke_color,
            slot.stroke_style,
            None,
            None,
            &[],
        );
    }

    pub(super) fn replay_commands(
        &mut self,
        commands: &[Command],
        layer_uniforms: Option<&[(u8, f32)]>,
    ) {
        let mut stack: Vec<PushEntry> = Vec::new();
        let mut skip_depth = 0usize;

        for command in commands {
            if skip_depth > 0 {
                self.skip_command(&mut stack, &mut skip_depth, command);
                continue;
            }
            self.replay_command(&mut stack, &mut skip_depth, command, layer_uniforms);
        }

        while let Some(entry) = stack.pop() {
            match entry {
                PushEntry::Restored { saved, offscreen } => {
                    if offscreen {
                        self.layer_depth = self.layer_depth.saturating_sub(1);
                    }
                    self.surface.canvas().restore_to_count(saved);
                }
                PushEntry::Mask {
                    saved,
                    rect,
                    gradients,
                } => {
                    self.layer_depth = self.layer_depth.saturating_sub(1);
                    apply_gradient_masks(self.surface.canvas(), rect, &gradients, &mut self.stats);
                    self.surface.canvas().restore_to_count(saved);
                }
                PushEntry::Skipped => {}
            }
        }
    }

    /// Drop shadow using the same Gaussian image filter as layer blurs.
    /// `MaskFilter` uses a different kernel than that sigma.
    ///
    /// For axis-aligned transforms, caches the blurred shadow image per
    /// `(size, corners, color, sigma, scale)` so subsequent frames draw a single
    /// textured quad without allocating a `save_layer` or re-running the blur.
    pub(super) fn draw_gaussian_shape(
        &mut self,
        rect: Rect,
        radius: f32,
        corners: Option<CornerShape>,
        color: [u8; 4],
        sigma: f32,
    ) {
        let mut paint = Paint::default();
        paint.set_anti_alias(true);
        paint.set_color(srgb_u8_to_color(color));
        if !(sigma.is_finite() && sigma > 0.0) {
            let shape = RectShape::from_corner_shape(rect, radius, corners);
            shape.draw(self.surface.canvas(), &paint);
            return;
        }
        let margin = sigma * 3.0;
        let m = self.surface.canvas().local_to_device_as_3x3();
        let axis_aligned = m.skew_x() == 0.0
            && m.skew_y() == 0.0
            && m.persp_x() == 0.0
            && m.persp_y() == 0.0
            && m.scale_x().is_finite()
            && m.scale_y().is_finite()
            && m.scale_x() > 0.0
            && m.scale_y() > 0.0;
        if axis_aligned {
            let scale_x = m.scale_x();
            let scale_y = m.scale_y();
            let logical_w = rect.width() + margin * 2.0;
            let logical_h = rect.height() + margin * 2.0;
            let pw_f = (logical_w * scale_x).ceil();
            let ph_f = (logical_h * scale_y).ceil();
            if pw_f >= 1.0
                && ph_f >= 1.0
                && pw_f <= MAX_CACHED_SHADOW_DIM as f32
                && ph_f <= MAX_CACHED_SHADOW_DIM as f32
            {
                #[expect(
                    clippy::cast_possible_truncation,
                    reason = "pw_f and ph_f are finite integers bounded to 1..=MAX_CACHED_SHADOW_DIM"
                )]
                let (pw, ph) = (pw_f as i32, ph_f as i32);
                let pixels = usize::try_from(pw)
                    .unwrap_or(usize::MAX)
                    .saturating_mul(usize::try_from(ph).unwrap_or(usize::MAX));
                if pixels <= MAX_CACHED_SHADOW_PIXELS {
                    let key = ShadowKey {
                        w_bits: rect.width().to_bits(),
                        h_bits: rect.height().to_bits(),
                        radius_bits: radius.to_bits(),
                        corners_bits: corners
                            .map(|c| (c.radii.map(f32::to_bits), c.curve.to_bits())),
                        color,
                        sigma_bits: sigma.to_bits(),
                        scale_x_bits: scale_x.to_bits(),
                        scale_y_bits: scale_y.to_bits(),
                    };
                    let cached = if let Some(image) = self.shadows.get(&key) {
                        Some(image)
                    } else {
                        let info = self
                            .surface
                            .canvas()
                            .image_info()
                            .with_dimensions((pw, ph))
                            .with_alpha_type(AlphaType::Premul);
                        self.surface
                            .canvas()
                            .new_surface(&info, None)
                            .map(|mut surface| {
                                let sc = surface.canvas();
                                sc.clear(Color::TRANSPARENT);
                                sc.scale((scale_x, scale_y));
                                let local_rect =
                                    Rect::from_xywh(margin, margin, rect.width(), rect.height());
                                let local_bounds = Rect::from_xywh(0.0, 0.0, logical_w, logical_h);
                                let mut layer_paint = Paint::default();
                                if let Some(filter) =
                                    image_filters::blur((sigma, sigma), TileMode::Decal, None, None)
                                {
                                    layer_paint.set_image_filter(filter);
                                }
                                let rec = SaveLayerRec::default()
                                    .bounds(&local_bounds)
                                    .paint(&layer_paint);
                                let saved = sc.save_layer(&rec);
                                let local_shape =
                                    RectShape::from_corner_shape(local_rect, radius, corners);
                                local_shape.draw(sc, &paint);
                                sc.restore_to_count(saved);
                                self.stats.offscreen_passes =
                                    self.stats.offscreen_passes.saturating_add(1);
                                self.stats.passes = self.stats.passes.saturating_add(1);
                                let image = surface.image_snapshot();
                                let bytes = pixels.saturating_mul(4);
                                self.shadows.insert(key, image.clone(), bytes);
                                image
                            })
                    };
                    if let Some(image) = cached {
                        let dst = Rect::from_xywh(
                            rect.left - margin,
                            rect.top - margin,
                            pw as f32 / scale_x,
                            ph as f32 / scale_y,
                        );
                        let sampling = SamplingOptions::new(FilterMode::Linear, MipmapMode::None);
                        self.surface.canvas().draw_image_rect_with_sampling_options(
                            &image,
                            None,
                            dst,
                            sampling,
                            &Paint::default(),
                        );
                        return;
                    }
                }
            }
        }
        let shape = RectShape::from_corner_shape(rect, radius, corners);
        let bounds = shape.bounds();
        let layer_bounds = Rect::from_ltrb(
            bounds.left - margin,
            bounds.top - margin,
            bounds.right + margin,
            bounds.bottom + margin,
        );
        let mut layer_paint = Paint::default();
        if let Some(filter) = image_filters::blur((sigma, sigma), TileMode::Decal, None, None) {
            layer_paint.set_image_filter(filter);
        }
        let rec = SaveLayerRec::default()
            .bounds(&layer_bounds)
            .paint(&layer_paint);
        let saved = self.surface.canvas().save_layer(&rec);
        self.stats.offscreen_passes = self.stats.offscreen_passes.saturating_add(1);
        self.stats.passes = self.stats.passes.saturating_add(1);
        shape.draw(self.surface.canvas(), &paint);
        self.surface.canvas().restore_to_count(saved);
    }

    fn skip_command(
        &mut self,
        stack: &mut Vec<PushEntry>,
        skip_depth: &mut usize,
        command: &Command,
    ) {
        match command.classify_scope() {
            crate::scene::CommandAction::Push(_) => {
                *skip_depth += 1;
                stack.push(PushEntry::Skipped);
            }
            crate::scene::CommandAction::Pop => {
                if let Some(entry) = stack.pop() {
                    match entry {
                        PushEntry::Skipped => {
                            *skip_depth -= 1;
                        }
                        PushEntry::Restored { saved, offscreen } => {
                            *skip_depth = 0;
                            if offscreen {
                                self.layer_depth = self.layer_depth.saturating_sub(1);
                            }
                            self.surface.canvas().restore_to_count(saved);
                        }
                        PushEntry::Mask {
                            saved,
                            rect,
                            gradients,
                        } => {
                            *skip_depth = 0;
                            self.layer_depth = self.layer_depth.saturating_sub(1);
                            apply_gradient_masks(
                                self.surface.canvas(),
                                rect,
                                &gradients,
                                &mut self.stats,
                            );
                            self.surface.canvas().restore_to_count(saved);
                        }
                    }
                }
            }
            crate::scene::CommandAction::NoopPush | crate::scene::CommandAction::Draw(_) => {}
        }
    }

    fn push_offscreen_layer(
        &mut self,
        stack: &mut Vec<PushEntry>,
        bounds: Option<Rect>,
        paint: &Paint,
    ) {
        let rec = match bounds.as_ref() {
            Some(bounds) => SaveLayerRec::default().bounds(bounds).paint(paint),
            None => SaveLayerRec::default().paint(paint),
        };
        let saved = self.surface.canvas().save_layer(&rec);
        self.stats.offscreen_passes = self.stats.offscreen_passes.saturating_add(1);
        self.stats.passes = self.stats.passes.saturating_add(1);
        self.layer_depth += 1;
        stack.push(PushEntry::Restored {
            saved,
            offscreen: true,
        });
    }

    fn replay_command(
        &mut self,
        stack: &mut Vec<PushEntry>,
        skip_depth: &mut usize,
        command: &Command,
        layer_uniforms: Option<&[(u8, f32)]>,
    ) {
        use crate::scene::{CommandAction, CommandScope};
        match command.classify_scope() {
            CommandAction::NoopPush => {}
            CommandAction::Pop => match stack.pop() {
                Some(PushEntry::Restored { saved, offscreen }) => {
                    if offscreen {
                        self.layer_depth = self.layer_depth.saturating_sub(1);
                    }
                    self.surface.canvas().restore_to_count(saved);
                }
                Some(PushEntry::Mask {
                    saved,
                    rect,
                    gradients,
                }) => {
                    self.layer_depth = self.layer_depth.saturating_sub(1);
                    apply_gradient_masks(self.surface.canvas(), rect, &gradients, &mut self.stats);
                    self.surface.canvas().restore_to_count(saved);
                }
                Some(PushEntry::Skipped) | None => {}
            },
            CommandAction::Push(scope) => match scope {
                CommandScope::Clip {
                    bounds,
                    radius,
                    corners,
                } => {
                    if let Some(rect) = rect_from_array(bounds) {
                        let saved = self.surface.canvas().save();
                        let shape = RectShape::from_corner_shape(rect, radius, corners);
                        shape.clip(self.surface.canvas(), ClipOp::Intersect, true);
                        stack.push(PushEntry::Restored {
                            saved,
                            offscreen: false,
                        });
                    } else {
                        *skip_depth = 1;
                        stack.push(PushEntry::Skipped);
                    }
                }
                CommandScope::ClipPath { bounds, corners } => {
                    if let Some(rect) = rect_from_array(bounds) {
                        let saved = self.surface.canvas().save();
                        let shape = RectShape::from_corner_shape(rect, 0.0, Some(corners));
                        shape.clip(self.surface.canvas(), ClipOp::Intersect, true);
                        stack.push(PushEntry::Restored {
                            saved,
                            offscreen: false,
                        });
                    } else {
                        *skip_depth = 1;
                        stack.push(PushEntry::Skipped);
                    }
                }
                CommandScope::PathClip { origin, path } => {
                    let saved = self.surface.canvas().save();
                    let sk_path = self.path_cache.get_or_build(path);
                    self.surface.canvas().translate((origin[0], origin[1]));
                    self.surface
                        .canvas()
                        .clip_path(&sk_path, ClipOp::Intersect, true);
                    self.surface.canvas().translate((-origin[0], -origin[1]));
                    stack.push(PushEntry::Restored {
                        saved,
                        offscreen: false,
                    });
                }
                CommandScope::TransformMatrix {
                    matrix,
                    backface_hidden,
                } => {
                    let saved = self.surface.canvas().save();
                    self.surface
                        .canvas()
                        .concat_44(&skia_safe::M44::col_major(matrix));
                    if backface_hidden && is_backface_culled(self.surface.canvas()) {
                        self.surface.canvas().restore_to_count(saved);
                        *skip_depth = 1;
                        stack.push(PushEntry::Skipped);
                    } else {
                        stack.push(PushEntry::Restored {
                            saved,
                            offscreen: false,
                        });
                    }
                }
                CommandScope::Mask { bounds, gradients } => {
                    if gradients.is_empty() {
                        let saved = self.surface.canvas().save();
                        stack.push(PushEntry::Restored {
                            saved,
                            offscreen: false,
                        });
                    } else if let Some(rect) = rect_from_array(bounds) {
                        let rec = SaveLayerRec::default().bounds(&rect);
                        let saved = self.surface.canvas().save_layer(&rec);
                        self.stats.offscreen_passes = self.stats.offscreen_passes.saturating_add(1);
                        self.stats.passes = self.stats.passes.saturating_add(1);
                        self.layer_depth += 1;
                        stack.push(PushEntry::Mask {
                            saved,
                            rect,
                            gradients: Arc::clone(gradients),
                        });
                    } else {
                        *skip_depth = 1;
                        stack.push(PushEntry::Skipped);
                    }
                }
                CommandScope::Opacity { bounds, alpha } => {
                    if alpha == 0 {
                        *skip_depth = 1;
                        stack.push(PushEntry::Skipped);
                    } else if alpha == 255 {
                        let saved = self.surface.canvas().save();
                        stack.push(PushEntry::Restored {
                            saved,
                            offscreen: false,
                        });
                    } else {
                        let bounds = rect_from_array(bounds);
                        if let Some(rect) = bounds
                            && self.rejects_local_rect(rect, 0.0)
                        {
                            *skip_depth = 1;
                            stack.push(PushEntry::Skipped);
                        } else {
                            let saved = self
                                .surface
                                .canvas()
                                .save_layer_alpha(bounds, u32::from(alpha));
                            self.stats.offscreen_passes =
                                self.stats.offscreen_passes.saturating_add(1);
                            self.stats.passes = self.stats.passes.saturating_add(1);
                            self.layer_depth += 1;
                            stack.push(PushEntry::Restored {
                                saved,
                                offscreen: true,
                            });
                        }
                    }
                }
                CommandScope::Transform {
                    translate_x,
                    translate_y,
                    rotate_rad,
                    scale_x,
                    scale_y,
                } => {
                    let saved = self.surface.canvas().save();
                    self.surface.canvas().translate((translate_x, translate_y));
                    if rotate_rad != 0.0 {
                        self.surface.canvas().rotate(rotate_rad.to_degrees(), None);
                    }
                    if scale_x != 1.0 || scale_y != 1.0 {
                        self.surface.canvas().scale((scale_x, scale_y));
                    }
                    stack.push(PushEntry::Restored {
                        saved,
                        offscreen: false,
                    });
                }
                CommandScope::Blur {
                    bounds: [x, y, w, h],
                    sigma,
                } => {
                    let margin = sigma * 3.0;
                    let bounds = rect_from_array([
                        x - margin,
                        y - margin,
                        w + margin * 2.0,
                        h + margin * 2.0,
                    ]);
                    let mut paint = Paint::default();
                    if let Some(filter) =
                        image_filters::blur((sigma, sigma), TileMode::Decal, None, None)
                    {
                        paint.set_image_filter(filter);
                    }
                    self.push_offscreen_layer(stack, bounds, &paint);
                }
                CommandScope::ColorFilter { bounds, matrix } => {
                    let mut paint = Paint::default();
                    paint.set_color_filter(linear_color_matrix_filter(matrix));
                    let layer_bounds = if matrix[3][4].abs() <= 1e-6 {
                        bounds.and_then(rect_from_array)
                    } else {
                        None
                    };
                    self.push_offscreen_layer(stack, layer_bounds, &paint);
                }
                CommandScope::DropShadow { bounds, shadows } => {
                    if shadows.is_empty() {
                        let saved = self.surface.canvas().save();
                        stack.push(PushEntry::Restored {
                            saved,
                            offscreen: false,
                        });
                        return;
                    }
                    let mut paint = Paint::default();
                    if let Some(filter) = build_drop_shadow_filter(shadows) {
                        paint.set_image_filter(filter);
                    }
                    let layer_bounds =
                        rect_from_array(bounds).and_then(|r| drop_shadow_layer_bounds(r, shadows));
                    self.push_offscreen_layer(stack, layer_bounds, &paint);
                }
                CommandScope::BackdropBlur { bounds, sigma } => {
                    if let Some(rect) = rect_from_array(bounds) {
                        let pad = if sigma.is_finite() && sigma > 0.0 {
                            sigma * 3.0
                        } else {
                            0.0
                        };
                        let rejected = self.rejects_local_rect(rect, pad);
                        let saved = self.surface.canvas().save();
                        self.surface
                            .canvas()
                            .clip_rect(rect, ClipOp::Intersect, true);
                        if !rejected && sigma.is_finite() && sigma > 0.0 {
                            apply_backdrop_blur(self.surface.canvas(), rect, None, sigma);
                            self.stats.backdrop_passes =
                                self.stats.backdrop_passes.saturating_add(1);
                            self.stats.passes = self.stats.passes.saturating_add(1);
                        }
                        stack.push(PushEntry::Restored {
                            saved,
                            offscreen: false,
                        });
                    } else {
                        *skip_depth = 1;
                        stack.push(PushEntry::Skipped);
                    }
                }
                CommandScope::BackdropMaterial {
                    bounds,
                    corners,
                    material,
                } => {
                    if let Some(rect) = rect_from_array(bounds) {
                        let rejected = self.rejects_local_rect(rect, 0.0);
                        let saved = self.surface.canvas().save();
                        let shape = RectShape::from_corner_shape(rect, 0.0, corners);
                        shape.clip(self.surface.canvas(), ClipOp::Intersect, true);
                        if !rejected && material.is_valid() {
                            apply_backdrop_material(self.surface.canvas(), rect, material);
                            self.stats.backdrop_passes =
                                self.stats.backdrop_passes.saturating_add(1);
                            self.stats.passes = self.stats.passes.saturating_add(1);
                        }
                        stack.push(PushEntry::Restored {
                            saved,
                            offscreen: false,
                        });
                    } else {
                        *skip_depth = 1;
                        stack.push(PushEntry::Skipped);
                    }
                }
                CommandScope::Blend { bounds, mode } => {
                    let mut paint = Paint::default();
                    paint.set_blend_mode(blend_mode_to_sk(mode));
                    let bounds = rect_from_array(bounds);
                    self.push_offscreen_layer(stack, bounds, &paint);
                }
            },
            CommandAction::Draw(draw) => match draw {
                Command::Fill { color } => {
                    if color[3] > 0
                        && let Some(rect) = rect_from_array([
                            0.0,
                            0.0,
                            self.pixels.width as f32 / self.point_scale,
                            self.pixels.height as f32 / self.point_scale,
                        ])
                    {
                        let mut paint = Paint::default();
                        paint.set_color(srgb_u8_to_color(*color));
                        self.surface.canvas().draw_rect(rect, &paint);
                        self.stats.draws = self.stats.draws.saturating_add(1);
                    }
                }
                Command::Rect {
                    x,
                    y,
                    w,
                    h,
                    corner_radius,
                    color,
                    stroke_width,
                    stroke_color,
                    stroke_style,
                    gradient,
                    shadow,
                    box_shadows,
                } => {
                    self.draw_rect_full(
                        [*x, *y, *w, *h],
                        *corner_radius,
                        None,
                        *color,
                        *stroke_width,
                        *stroke_color,
                        *stroke_style,
                        gradient.as_ref(),
                        shadow.as_ref(),
                        box_shadows,
                    );
                }
                Command::ShapedRect {
                    bounds,
                    corners,
                    paint,
                } => {
                    self.draw_rect_full(
                        *bounds,
                        0.0,
                        Some(*corners),
                        paint.color,
                        paint.stroke_width,
                        paint.stroke_color,
                        paint.stroke_style,
                        paint.gradient.as_ref(),
                        paint.shadow.as_ref(),
                        &paint.box_shadows,
                    );
                }
                Command::BorderRect {
                    bounds,
                    radius,
                    corners,
                    borders,
                } => {
                    self.draw_border_rect(*bounds, *radius, *corners, *borders);
                }
                Command::Text {
                    x,
                    y,
                    shaped,
                    color,
                    span_paints,
                    shadow,
                } => {
                    if let Some(shaped) = shaped.as_deref() {
                        draw_shaped_paragraph(
                            self.surface.canvas(),
                            *x,
                            *y,
                            shaped,
                            self.fonts,
                            self.text_cache,
                            *color,
                            span_paints,
                            *shadow,
                            &mut self.stats,
                            self.point_scale,
                        );
                    }
                }
                Command::Image {
                    x,
                    y,
                    w,
                    h,
                    source,
                    mode,
                    natural_size,
                    tint,
                    required: _,
                } => {
                    self.draw_image([*x, *y, *w, *h], source, *mode, *natural_size, *tint);
                }
                Command::Canvas {
                    x,
                    y,
                    width,
                    height,
                    list,
                } => {
                    crate::raster::canvas2d::draw_canvas(
                        self.surface.canvas(),
                        *x,
                        *y,
                        *width,
                        *height,
                        list.ops(),
                        list.isolation(),
                        self.fonts,
                        self.textures,
                        self.path_cache,
                        self.text_cache,
                        &mut self.stats,
                        self.point_scale,
                    );
                }
                Command::ShaderEffect {
                    bounds,
                    shader,
                    uniforms,
                    textures,
                } => {
                    self.draw_shader_effect(*bounds, *shader, uniforms, textures, layer_uniforms);
                }
                _ => {}
            },
        }
    }
}
