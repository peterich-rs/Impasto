//! Records node effects and placement in the layer tree and flat command stream.

use std::sync::Arc;

use super::retained::{clip_kind, rect_slot};
use super::{
    FlatList, NodeId, PaintClip, PaintKind, RunScope, Tree, intersect, outside, paint_kind,
    positive_sigma,
};
use crate::scene::{
    BackdropMaterial, BlendMode, ColorMatrix, Command, CompositorTransform, CornerShape,
    DropShadow, MAX_SHADER_UNIFORM_BYTES, ScrollTargetProp, ScrollValue,
};

#[derive(Clone, Copy)]
struct Transform2D {
    translate_x: f32,
    translate_y: f32,
    rotate_rad: f32,
    scale_x: f32,
    scale_y: f32,
}

impl Transform2D {
    fn is_identity(self) -> bool {
        self.translate_x == 0.0
            && self.translate_y == 0.0
            && self.rotate_rad == 0.0
            && self.scale_x == 1.0
            && self.scale_y == 1.0
    }
}

#[derive(Clone)]
enum ClipPathCmd {
    Inset {
        bounds: [f32; 4],
        corners: CornerShape,
    },
    Path {
        path: crate::scene::CanvasPath,
    },
}

fn resolve_clip_len(len: style::geometry::DefiniteLength, base: f32) -> f32 {
    len.to_points(
        style::geometry::AbsoluteLength::Points(style::geometry::px(base)),
        style::geometry::REM_SIZE,
    )
    .0
}

pub(super) fn resolve_clip_inset(
    inset: &style::effects::ClipInset,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
) -> ([f32; 4], CornerShape) {
    let (rect, radii) = inset.resolve(style::geometry::size(
        style::geometry::px(w),
        style::geometry::px(h),
    ));
    let bounds = [
        x + rect.origin.x.0,
        y + rect.origin.y.0,
        rect.size.width.0,
        rect.size.height.0,
    ];
    let corners = CornerShape {
        radii: [
            radii.top_left.0,
            radii.top_right.0,
            radii.bottom_right.0,
            radii.bottom_left.0,
        ],
        curve: if radii.continuous { 5.0 } else { 2.0 },
    };
    (bounds, corners)
}

fn resolve_clip_shape(shape: &style::effects::ClipShape, w: f32, h: f32) -> ClipPathCmd {
    use style::effects::{ClipRadius, ClipShape};
    let empty_inset = || ClipPathCmd::Inset {
        bounds: [0.0, 0.0, 0.0, 0.0],
        corners: CornerShape {
            radii: [0.0; 4],
            curve: 2.0,
        },
    };
    match shape {
        ClipShape::Inset(inset) => {
            let (bounds, corners) = resolve_clip_inset(inset, 0.0, 0.0, w, h);
            ClipPathCmd::Inset { bounds, corners }
        }
        ClipShape::Circle { radius, center } => {
            let cx = resolve_clip_len(center[0], w);
            let cy = resolve_clip_len(center[1], h);
            let r = match *radius {
                ClipRadius::ClosestSide => cx
                    .abs()
                    .min((w - cx).abs())
                    .min(cy.abs())
                    .min((h - cy).abs()),
                ClipRadius::FarthestSide => cx
                    .abs()
                    .max((w - cx).abs())
                    .max(cy.abs())
                    .max((h - cy).abs()),
                ClipRadius::Length(l) => {
                    resolve_clip_len(l, w.hypot(h) * std::f32::consts::FRAC_1_SQRT_2)
                }
            }
            .max(0.0);
            let mut path = crate::canvas::Path2D::new();
            let _ = path.ellipse(
                f64::from(cx),
                f64::from(cy),
                f64::from(r),
                f64::from(r),
                0.0,
                0.0,
                std::f64::consts::TAU,
                false,
            );
            crate::canvas::path_to_scene(&path, crate::canvas::FillRule::NonZero)
                .map_or_else(empty_inset, |path| ClipPathCmd::Path { path })
        }
        ClipShape::Ellipse { rx, ry, center } => {
            let cx = resolve_clip_len(center[0], w);
            let cy = resolve_clip_len(center[1], h);
            let rx_pts = match *rx {
                ClipRadius::ClosestSide => cx.abs().min((w - cx).abs()),
                ClipRadius::FarthestSide => cx.abs().max((w - cx).abs()),
                ClipRadius::Length(l) => resolve_clip_len(l, w),
            }
            .max(0.0);
            let ry_pts = match *ry {
                ClipRadius::ClosestSide => cy.abs().min((h - cy).abs()),
                ClipRadius::FarthestSide => cy.abs().max((h - cy).abs()),
                ClipRadius::Length(l) => resolve_clip_len(l, h),
            }
            .max(0.0);
            let mut path = crate::canvas::Path2D::new();
            let _ = path.ellipse(
                f64::from(cx),
                f64::from(cy),
                f64::from(rx_pts),
                f64::from(ry_pts),
                0.0,
                0.0,
                std::f64::consts::TAU,
                false,
            );
            crate::canvas::path_to_scene(&path, crate::canvas::FillRule::NonZero)
                .map_or_else(empty_inset, |path| ClipPathCmd::Path { path })
        }
        ClipShape::Polygon { even_odd, points } => {
            let mut path = crate::canvas::Path2D::new();
            if let Some((first, rest)) = points.split_first() {
                let _ = path.move_to(
                    f64::from(resolve_clip_len(first.0, w)),
                    f64::from(resolve_clip_len(first.1, h)),
                );
                for &(px, py) in rest {
                    let _ = path.line_to(
                        f64::from(resolve_clip_len(px, w)),
                        f64::from(resolve_clip_len(py, h)),
                    );
                }
                let _ = path.close();
            }
            let rule = if *even_odd {
                crate::canvas::FillRule::EvenOdd
            } else {
                crate::canvas::FillRule::NonZero
            };
            crate::canvas::path_to_scene(&path, rule)
                .map_or_else(empty_inset, |path| ClipPathCmd::Path { path })
        }
        ClipShape::Path { even_odd, data } => {
            let path = crate::canvas::Path2D::from_svg(data);
            let rule = if *even_odd {
                crate::canvas::FillRule::EvenOdd
            } else {
                crate::canvas::FillRule::NonZero
            };
            crate::canvas::path_to_scene(&path, rule)
                .map_or_else(empty_inset, |path| ClipPathCmd::Path { path })
        }
    }
}

struct LayerPaint {
    abs: (f32, f32),
    at: (f32, f32),
    size: [f32; 2],
    effect: PaintKind,
    radius: f32,
    corners: Option<CornerShape>,
    clip_path_cmd: Option<ClipPathCmd>,
    opacity: u8,
    flat_opacity: Option<u8>,
    scroll: (f32, f32),
    transform: Transform2D,
    flat_transform: Option<Transform2D>,
    transform_matrix: Option<([f32; 16], bool)>,
    flat_transform_matrix: Option<([f32; 16], bool)>,
    mask_images: Arc<[crate::scene::Gradient]>,
    blur: Option<f32>,
    backdrop: Option<f32>,
    fill: Option<[f32; 4]>,
    uniforms: [Option<f32>; MAX_SHADER_UNIFORM_BYTES / size_of::<f32>()],
    backdrop_material: Option<Arc<BackdropMaterial>>,
    color_filter: Option<Arc<ColorMatrix>>,
    drop_shadows: Option<Arc<[DropShadow]>>,
    blend: Option<BlendMode>,
    caches: bool,
    track_base: CompositorTransform,
}

impl LayerPaint {
    fn push_flat_effects(&self, out: &mut FlatList<'_>) -> usize {
        let [w, h] = self.size;
        let mut pushed = 0;
        if let Some((matrix, backface_hidden)) = self.flat_transform_matrix {
            pushed += 1;
            out.push(Command::PushTransformMatrix {
                matrix,
                backface_hidden,
            });
        } else if let Some(transform) = self.flat_transform {
            pushed += 1;
            out.push(Command::PushTransform {
                translate_x: transform.translate_x,
                translate_y: transform.translate_y,
                rotate_rad: transform.rotate_rad,
                scale_x: transform.scale_x,
                scale_y: transform.scale_y,
            });
        }
        if let Some(cmd) = self.clip_path_cmd.as_ref() {
            pushed += 1;
            match cmd {
                ClipPathCmd::Inset { bounds, corners } => out.push(Command::PushClipPath {
                    bounds: [
                        self.at.0 + bounds[0],
                        self.at.1 + bounds[1],
                        bounds[2],
                        bounds[3],
                    ],
                    corners: *corners,
                }),
                ClipPathCmd::Path { path } => out.push(Command::PushPathClip {
                    origin: [self.at.0, self.at.1],
                    path: path.clone(),
                }),
            }
        }
        if let Some(alpha) = self.flat_opacity {
            pushed += 1;
            out.push(Command::PushOpacity {
                x: self.at.0,
                y: self.at.1,
                w,
                h,
                alpha,
            });
        }
        if let Some(mode) = self.blend {
            pushed += 1;
            out.push(Command::PushBlend {
                x: self.at.0,
                y: self.at.1,
                w,
                h,
                mode,
            });
        }
        if !self.mask_images.is_empty() {
            pushed += 1;
            out.push(Command::PushMask {
                bounds: [self.at.0, self.at.1, w, h],
                gradients: Arc::clone(&self.mask_images),
            });
        }
        if let Some(sigma) = self.backdrop {
            pushed += 1;
            out.push(Command::PushBackdropBlur {
                x: self.at.0,
                y: self.at.1,
                w,
                h,
                sigma,
            });
        }
        if let Some(matrix) = &self.color_filter {
            pushed += 1;
            out.push(Command::PushColorFilter {
                matrix: Arc::clone(matrix),
            });
        }
        if let Some(shadows) = &self.drop_shadows {
            pushed += 1;
            out.push(Command::PushDropShadow {
                x: self.at.0,
                y: self.at.1,
                w,
                h,
                shadows: Arc::clone(shadows),
            });
        }
        if let Some(sigma) = self.blur {
            pushed += 1;
            out.push(Command::PushBlur {
                x: self.at.0,
                y: self.at.1,
                w,
                h,
                sigma,
            });
        }
        pushed
    }
}

impl Tree {
    pub(super) fn emit_node(
        &mut self,
        id: NodeId,
        out: &mut FlatList<'_>,
        parent_abs: (f32, f32),
        ancestor_scroll: (f32, f32),
        clip: Option<PaintClip>,
    ) {
        self.scene.layer_record_visits = self.scene.layer_record_visits.saturating_add(1);
        let Some(node) = self.get(id) else {
            return;
        };
        let transition_opacity = self
            .scene
            .motion_layers
            .get(&id)
            .is_some_and(|layers| layers.transition_opacity);
        if node
            .paint_flags()
            .contains(crate::tree::node::PaintFlags::CULL_PAINT)
            || node.layout_flags().intersects(
                crate::tree::node::LayoutFlags::HIDDEN
                    | crate::tree::node::LayoutFlags::INLINE_HIDDEN
                    | crate::tree::node::LayoutFlags::LIST_SPARE,
            )
            || node.alpha() == Some(0) && !transition_opacity
        {
            return;
        }
        let paint = paint_kind(node);
        let alpha = node.alpha();
        let abs = (parent_abs.0 + node.x(), parent_abs.1 + node.y());
        let child = node.first_child();
        if paint.opacity && alpha == Some(0) && !transition_opacity {
            self.capture(id, parent_abs, out, clip);
            return;
        }
        let renders_layer = self.renders_layer_node(id);
        if paint.clip && !renders_layer {
            self.emit_settled_clip(id, out, parent_abs, ancestor_scroll, clip, child);
            return;
        }
        if renders_layer {
            self.emit_layer(id, out, parent_abs, ancestor_scroll, clip);
            return;
        }
        if !self.subtree_has_platform_view(id) && self.is_picture_owner(id) && self.subtree_flat(id)
        {
            self.emit_picture_owner(id, out, parent_abs, ancestor_scroll, clip);
            return;
        }
        self.capture(id, parent_abs, out, clip);
        self.emit_platform_view(id, abs);
        self.emit_children(id, out, abs, ancestor_scroll, clip);
    }

    pub(super) fn emit_children(
        &mut self,
        id: NodeId,
        out: &mut FlatList<'_>,
        abs: (f32, f32),
        scroll: (f32, f32),
        clip: Option<PaintClip>,
    ) {
        if let Some(children) = self.ordered_children(id, false) {
            for child in children {
                self.emit_node(child, out, abs, scroll, clip);
            }
        } else {
            self.for_each_logical_child_mut(id, |tree, child| {
                tree.emit_node(child, out, abs, scroll, clip);
            });
        }
        if let Some(seps) = self.store.list_separators.get(&id).cloned() {
            let local = self.local_xy(abs);
            let paint = (abs.0 - scroll.0, abs.1 - scroll.1);
            for [sx, sy, sw, sh] in seps.rects {
                if outside(clip, paint.0 + sx, paint.1 + sy, sw, sh) {
                    continue;
                }
                self.push_run_bracket(
                    Some(id),
                    Command::Rect {
                        x: local.0 + sx,
                        y: local.1 + sy,
                        w: sw,
                        h: sh,
                        corner_radius: 0.0,
                        color: seps.color,
                        stroke_width: 0.0,
                        stroke_color: [0; 4],
                        stroke_style: crate::scene::StrokeLineStyle::Solid,
                        gradient: None,
                        shadow: None,
                        box_shadows: Arc::default(),
                    },
                    out,
                );
            }
        }
    }

    fn emit_settled_clip(
        &mut self,
        id: NodeId,
        out: &mut FlatList<'_>,
        parent_abs: (f32, f32),
        ancestor_scroll: (f32, f32),
        clip: Option<PaintClip>,
        _child: Option<NodeId>,
    ) {
        let Some(node) = self.get(id) else {
            return;
        };
        let (w, h) = (node.w(), node.h());
        let radius = node.corner_radius();
        let corners = node.corners();
        let abs = (parent_abs.0 + node.x(), parent_abs.1 + node.y());
        self.capture(id, parent_abs, out, clip);
        self.emit_platform_view(id, abs);
        let paint = (abs.0 - ancestor_scroll.0, abs.1 - ancestor_scroll.1);
        let local = self.local_xy(abs);
        self.push_run_bracket(
            Some(id),
            Command::clip([local.0, local.1, w, h], radius, corners),
            out,
        );
        let child_clip = intersect(clip, paint.0, paint.1, w, h);
        self.emit_children(id, out, abs, ancestor_scroll, child_clip);
        self.push_run_bracket(None, Command::Pop, out);
    }

    fn emit_layer(
        &mut self,
        id: NodeId,
        out: &mut FlatList<'_>,
        parent_abs: (f32, f32),
        ancestor_scroll: (f32, f32),
        clip: Option<PaintClip>,
    ) {
        let Some(paint) = self.layer_paint(id, parent_abs, ancestor_scroll) else {
            return;
        };
        let abs = paint.abs;
        let at = paint.at;
        let [w, h] = paint.size;
        let effect = paint.effect;
        let radius = paint.radius;
        let corners = paint.corners;
        let scroll = paint.scroll;
        let fill = paint.fill;
        let uniforms = paint.uniforms;
        let caches = paint.caches;
        self.close_run();
        let Some(saved) = self.scene.scratch.run.scope else {
            return;
        };
        self.scene.scratch.run.scope = Some(RunScope {
            owner: id,
            base: abs,
            mirror: at,
            segment: if saved.owner == id { saved.segment } else { 0 },
        });
        let mut pushed = self.push_effect_layers(id, &paint);
        let mut flat_pushed = paint.push_flat_effects(out);
        if let Some(material) = paint.backdrop_material.as_ref() {
            let corners = corners.or_else(|| {
                (radius > 0.0).then_some(CornerShape {
                    radii: [radius; 4],
                    curve: 2.0,
                })
            });
            self.push_layer(
                id,
                crate::scene::LayerKind::BackdropMaterial {
                    bounds: [abs.0, abs.1, w, h],
                    corners,
                    material: Arc::clone(material),
                },
            );
            pushed += 1;
            flat_pushed += 1;
            out.push(Command::PushBackdropMaterial {
                bounds: [at.0, at.1, w, h],
                corners,
                material: Arc::clone(material),
            });
        }
        if let Some(color) = fill {
            let layer = self.note_layer(
                id,
                crate::scene::LayerKind::Fill {
                    bounds: [abs.0, abs.1, w, h],
                    radius,
                    corners,
                    color,
                },
            );
            if let Some(links) = self.scene.motion_layers.get_mut(&id) {
                links.fill = Some(layer);
            }
            out.push(
                crate::scene::RectPaint {
                    color: crate::scene::linear_color_bytes(color),
                    ..Default::default()
                }
                .command([at.0, at.1, w, h], radius, corners),
            );
        }
        let uses_paint_slot = self.uses_paint_slot(id);
        if uses_paint_slot && let Some(node) = self.get(id) {
            let slot = rect_slot(node, [abs.0, abs.1, w, h]);
            let layer = self.note_layer(id, crate::scene::LayerKind::Paint(slot));
            self.scene.retained.paint.insert(id, layer);
            if let Some(links) = self.scene.motion_layers.get_mut(&id) {
                links.paint = Some(layer);
            }
            if slot.bounds[2] > 0.0
                && slot.bounds[3] > 0.0
                && (slot.color[3] > 0 || slot.stroke_width > 0.0)
            {
                out.push(
                    crate::scene::RectPaint {
                        color: slot.color,
                        stroke_width: slot.stroke_width,
                        stroke_color: slot.stroke_color,
                        stroke_style: slot.stroke_style,
                        ..Default::default()
                    }
                    .command([at.0, at.1, w, h], radius, corners),
                );
            }
        }
        self.capture(id, parent_abs, out, clip);
        if uniforms.iter().any(Option::is_some) {
            self.close_run();
            if let Some(layer) = self.scroll_shader_layer(id) {
                self.scene.layers.shader_uniforms.insert(layer, uniforms);
            }
        }
        if !effect.clip {
            self.emit_platform_view(id, abs);
        }
        if effect.clip || effect.scroll {
            flat_pushed += 1;
            out.push(if effect.scroll {
                Command::clip([at.0, at.1, w, h], 0.0, None)
            } else {
                Command::clip([at.0, at.1, w, h], radius, corners)
            });
        }
        self.close_run();
        let next_scroll = if effect.scroll {
            (ancestor_scroll.0 + scroll.0, ancestor_scroll.1 + scroll.1)
        } else {
            ancestor_scroll
        };
        let child_clip = if effect.scroll || effect.clip {
            intersect(clip, at.0, at.1, w, h)
        } else if effect.transform || effect.clip_path {
            None
        } else {
            clip
        };
        if let Some(scope) = self.scene.scratch.run.scope.as_mut() {
            scope.mirror = (abs.0 - next_scroll.0, abs.1 - next_scroll.1);
        }
        pushed +=
            self.push_content_layers(id, effect, [abs.0, abs.1, w, h], radius, corners, scroll);
        if effect.clip {
            self.emit_platform_view(id, abs);
        }
        let hosts_rows = self.store.list_separators.contains_key(&id)
            || self
                .scene
                .subtree_layers
                .get(&id)
                .is_some_and(|value| value.picture_owners);
        let fresh = self.picture_fresh(id, abs);
        if !self.subtree_has_platform_view(id)
            && caches
            && !hosts_rows
            && (fresh || self.subtree_flat(id))
        {
            if !fresh {
                let commands = self.record_children(id, abs);
                self.store_picture(id, commands, abs);
            } else if let Some(picture) = self.scene.pictures.get(&id).cloned() {
                self.adopt_picture(picture);
            }
            let dx = abs.0 - next_scroll.0;
            let dy = abs.1 - next_scroll.1;
            self.blit(id, out, dx, dy, child_clip);
            self.close_run();
        } else {
            self.scene.pictures.remove(&id);
            let picture = self.scene.layers.pictures.len();
            let layer = self.scene.layers.layers.len();
            let segment = self
                .scene
                .scratch
                .run
                .scope
                .map_or(0, |scope| scope.segment);
            self.emit_children(id, out, abs, next_scroll, child_clip);
            self.close_run();
            // A standalone paint slot can replace a single flat child run
            // while preserving the run's picture ID and paint order.
            if uses_paint_slot
                && !self.subtree_has_platform_view(id)
                && !hosts_rows
                && self.subtree_flat(id)
                && self.scene.layers.pictures.len() == picture + 1
                && self.scene.layers.layers.len() == layer + 1
            {
                self.remember_owner(
                    id,
                    super::OwnerCommands::Run {
                        origin: abs,
                        segment,
                    },
                    picture,
                    layer,
                );
            }
        }
        if saved.owner != id {
            self.leave_owner(id);
            self.scene.scratch.run.scope = Some(saved);
        } else if let Some(scope) = self.scene.scratch.run.scope.as_mut() {
            scope.base = saved.base;
            scope.mirror = saved.mirror;
        }
        self.scene.scratch.run.commands.clear();
        self.scene.scratch.run.first = None;
        self.pop_layers(pushed);
        for _ in 0..flat_pushed {
            out.push(Command::Pop);
        }
    }

    fn layer_paint(
        &self,
        id: NodeId,
        parent_abs: (f32, f32),
        ancestor_scroll: (f32, f32),
    ) -> Option<LayerPaint> {
        let node = self.get(id)?;
        let abs = (parent_abs.0 + node.x(), parent_abs.1 + node.y());
        let at = (abs.0 - ancestor_scroll.0, abs.1 - ancestor_scroll.1);
        let (w, h) = (node.w(), node.h());
        let mut effect = paint_kind(node);
        let radius = node.corner_radius();
        let corners = node.corners();
        let mut alpha = node.alpha();
        let scroll = node.scroll_paint();
        let base = self
            .effective_transform(id)
            .unwrap_or_else(|| node.transform());
        effect.transform |= !base.is_identity();
        let geom = base.placed(abs.0, abs.1, w, h);
        let transform = Transform2D {
            translate_x: geom.translate_x,
            translate_y: geom.translate_y,
            rotate_rad: geom.rotate_rad,
            scale_x: geom.scale_x,
            scale_y: geom.scale_y,
        };
        let mut blur = positive_sigma(node.blur());
        let mut backdrop = positive_sigma(node.backdrop());
        let mut fill = None;
        let mut uniforms = [None; MAX_SHADER_UNIFORM_BYTES / size_of::<f32>()];
        for (prop, value) in self.binding_values(id) {
            match (prop, value) {
                (ScrollTargetProp::Opacity, ScrollValue::Alpha(value)) => {
                    effect.opacity = true;
                    alpha = Some(value);
                }
                (ScrollTargetProp::BlurSigma, ScrollValue::Scalar(value)) => blur = Some(value),
                (ScrollTargetProp::BackdropBlurSigma, ScrollValue::Scalar(value)) => {
                    backdrop = Some(value)
                }
                (ScrollTargetProp::BackgroundColor, ScrollValue::Color(value)) => {
                    fill = Some(value)
                }
                (ScrollTargetProp::ShaderUniform(index), ScrollValue::Scalar(value)) => {
                    if let Some(slot) = uniforms.get_mut(usize::from(index)) {
                        *slot = Some(value);
                    }
                }
                _ => {}
            }
        }
        let backdrop_material = node.backdrop_material().cloned();
        let color_filter = node.color_filter().cloned();
        let raw_drop_shadows = node.drop_shadows();
        let drop_shadows = (!raw_drop_shadows.is_empty()).then_some(raw_drop_shadows);
        let blend = node.blend();
        let blend = (blend != BlendMode::SrcOver).then_some(blend);
        let clip_path_cmd = node
            .clip_shape()
            .map(|shape| resolve_clip_shape(shape, w, h));
        let mask_images = node.mask_images();
        let parent_perspective = self.parent_perspective(id, parent_abs);
        let transform_matrix = base
            .placed_matrix4(abs.0, abs.1, w, h, parent_perspective)
            .map(|m| (m, base.backface_hidden));
        let flat_parent_perspective = parent_perspective
            .map(|(d, cx, cy)| (d, cx - ancestor_scroll.0, cy - ancestor_scroll.1));
        let flat_transform_matrix = base
            .placed_matrix4(at.0, at.1, w, h, flat_parent_perspective)
            .map(|m| (m, base.backface_hidden));
        let caches = node.caches_picture();
        let track_base = base.compositor_transform(abs.0, abs.1, w, h);
        let opacity = alpha.unwrap_or(255);
        let flat_opacity = (effect.opacity && opacity != 255).then_some(opacity);
        let flat_transform =
            (flat_transform_matrix.is_none() && effect.transform && !geom.is_identity())
                .then_some(transform);
        Some(LayerPaint {
            abs,
            at,
            size: [w, h],
            effect,
            radius,
            corners,
            clip_path_cmd,
            opacity,
            flat_opacity,
            scroll,
            transform,
            flat_transform,
            transform_matrix,
            flat_transform_matrix,
            mask_images,
            blur,
            backdrop,
            fill,
            uniforms,
            backdrop_material,
            color_filter,
            drop_shadows,
            blend,
            caches,
            track_base,
        })
    }

    fn push_effect_layers(&mut self, node: NodeId, paint: &LayerPaint) -> usize {
        let abs = paint.abs;
        let [w, h] = paint.size;
        let mut pushed = 0;
        if let Some((matrix, backface_hidden)) = paint.transform_matrix {
            let layer = self.push_layer(
                node,
                crate::scene::LayerKind::TransformMatrix {
                    matrix,
                    backface_hidden,
                },
            );
            self.scene
                .retained
                .transforms
                .insert(node, (layer, [abs.0, abs.1, w, h]));
            pushed += 1;
        } else if (paint.effect.transform && !paint.transform.is_identity())
            || self
                .scene
                .motion_layers
                .get(&node)
                .is_some_and(|layers| layers.linked_transform)
        {
            let layer = self.push_layer(
                node,
                crate::scene::LayerKind::Transform {
                    translate_x: paint.transform.translate_x,
                    translate_y: paint.transform.translate_y,
                    rotate_rad: paint.transform.rotate_rad,
                    scale_x: paint.transform.scale_x,
                    scale_y: paint.transform.scale_y,
                },
            );
            self.scene
                .retained
                .transforms
                .insert(node, (layer, [abs.0, abs.1, w, h]));
            if let Some(links) = self.scene.motion_layers.get_mut(&node) {
                links.transform = Some((layer, paint.track_base));
            }
            pushed += 1;
        }
        if let Some(cmd) = paint.clip_path_cmd.as_ref() {
            match cmd {
                ClipPathCmd::Inset { bounds, corners } => {
                    let layer = self.push_layer(
                        node,
                        crate::scene::LayerKind::ClipPath {
                            bounds: [abs.0 + bounds[0], abs.1 + bounds[1], bounds[2], bounds[3]],
                            corners: *corners,
                        },
                    );
                    self.scene
                        .retained
                        .clip_paths
                        .insert(node, (layer, [abs.0, abs.1, w, h]));
                }
                ClipPathCmd::Path { path } => {
                    self.push_layer(
                        node,
                        crate::scene::LayerKind::PathClip {
                            origin: [abs.0, abs.1],
                            path: path.clone(),
                        },
                    );
                }
            }
            pushed += 1;
        }
        if paint.flat_opacity.is_some()
            || self
                .scene
                .motion_layers
                .get(&node)
                .is_some_and(|layers| layers.transition_opacity)
        {
            let layer = self.push_layer(
                node,
                crate::scene::LayerKind::Opacity {
                    alpha: paint.opacity,
                    x: abs.0,
                    y: abs.1,
                    w,
                    h,
                },
            );
            self.scene.retained.opacity.insert(node, layer);
            if let Some(links) = self.scene.motion_layers.get_mut(&node) {
                links.opacity = Some(layer);
            }
            pushed += 1;
        }
        if let Some(mode) = paint.blend {
            self.push_layer(
                node,
                crate::scene::LayerKind::Blend {
                    x: abs.0,
                    y: abs.1,
                    w,
                    h,
                    mode,
                },
            );
            pushed += 1;
        }
        if !paint.mask_images.is_empty() {
            self.push_layer(
                node,
                crate::scene::LayerKind::Mask {
                    bounds: [abs.0, abs.1, w, h],
                    gradients: Arc::clone(&paint.mask_images),
                },
            );
            pushed += 1;
        }
        if let Some(sigma) = paint.backdrop {
            let layer = self.push_layer(
                node,
                crate::scene::LayerKind::BackdropBlur {
                    x: abs.0,
                    y: abs.1,
                    w,
                    h,
                    sigma,
                },
            );
            if let Some(links) = self.scene.motion_layers.get_mut(&node) {
                links.backdrop = Some(layer);
            }
            pushed += 1;
        }
        if let Some(matrix) = paint.color_filter.as_ref() {
            self.push_layer(
                node,
                crate::scene::LayerKind::ColorFilter {
                    matrix: Arc::clone(matrix),
                },
            );
            pushed += 1;
        }
        if let Some(shadows) = paint.drop_shadows.as_ref() {
            self.push_layer(
                node,
                crate::scene::LayerKind::DropShadow {
                    x: abs.0,
                    y: abs.1,
                    w,
                    h,
                    shadows: Arc::clone(shadows),
                },
            );
            pushed += 1;
        }
        if let Some(sigma) = paint.blur {
            let layer = self.push_layer(
                node,
                crate::scene::LayerKind::Blur {
                    x: abs.0,
                    y: abs.1,
                    w,
                    h,
                    sigma,
                },
            );
            if let Some(links) = self.scene.motion_layers.get_mut(&node) {
                links.blur = Some(layer);
            }
            pushed += 1;
        }
        pushed
    }

    fn push_content_layers(
        &mut self,
        node: NodeId,
        effect: PaintKind,
        bounds: [f32; 4],
        radius: f32,
        corners: Option<CornerShape>,
        scroll: (f32, f32),
    ) -> usize {
        let [x, y, w, h] = bounds;
        let mut pushed = 0;
        if effect.scroll {
            self.push_layer(
                node,
                crate::scene::LayerKind::Clip {
                    x,
                    y,
                    w,
                    h,
                    corner_radius: 0.0,
                },
            );
            let layer = self.push_layer(
                node,
                crate::scene::LayerKind::Offset {
                    x: -scroll.0,
                    y: -scroll.1,
                },
            );
            self.scene.retained.scrolls.insert(node, layer);
            if let Some(links) = self.scene.motion_layers.get_mut(&node) {
                links.scroll = Some(layer);
            }
            pushed += 2;
        } else if effect.clip {
            let layer = self.push_layer(node, clip_kind(bounds, radius, corners));
            self.scene.retained.clips.insert(node, (layer, bounds));
            pushed += 1;
        }
        pushed
    }
}
