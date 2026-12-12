//! Records node effects and placement in the layer tree and flat command stream.

use std::sync::Arc;

use super::retained::{clip_kind, rect_slot};
use super::{
    FlatList, NodeId, PaintClip, PaintKind, RunScope, Tree, intersect, paint_kind, positive_sigma,
};
use crate::scene::{
    BackdropMaterial, BlendMode, ColorMatrix, Command, CompositorTransform, CornerShape,
    MAX_SHADER_UNIFORM_BYTES, ScrollTargetProp, ScrollValue,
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

struct LayerPaint {
    abs: (f32, f32),
    at: (f32, f32),
    size: [f32; 2],
    effect: PaintKind,
    radius: f32,
    corners: Option<CornerShape>,
    opacity: u8,
    flat_opacity: Option<u8>,
    scroll: (f32, f32),
    transform: Transform2D,
    flat_transform: Option<Transform2D>,
    blur: Option<f32>,
    backdrop: Option<f32>,
    fill: Option<[f32; 4]>,
    uniforms: [Option<f32>; MAX_SHADER_UNIFORM_BYTES / size_of::<f32>()],
    backdrop_material: Option<Arc<BackdropMaterial>>,
    color_filter: Option<Arc<ColorMatrix>>,
    blend: Option<BlendMode>,
    caches: bool,
    track_base: CompositorTransform,
}

impl LayerPaint {
    fn push_flat_effects(&self, out: &mut FlatList<'_>) -> usize {
        let [w, h] = self.size;
        let mut pushed = 0;
        if let Some(transform) = self.flat_transform {
            pushed += 1;
            out.push(Command::PushTransform {
                translate_x: transform.translate_x,
                translate_y: transform.translate_y,
                rotate_rad: transform.rotate_rad,
                scale_x: transform.scale_x,
                scale_y: transform.scale_y,
            });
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
        if paint.clip && !self.renders_layer_node(id) {
            self.emit_settled_clip(id, out, parent_abs, ancestor_scroll, clip, child);
            return;
        }
        if self.renders_layer_node(id) {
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
                    stroke_width: 0.0,
                    stroke_color: [0; 4],
                    gradient: None,
                    shadow: None,
                    box_shadows: Arc::from([]),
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
                        gradient: None,
                        shadow: None,
                        box_shadows: Arc::from([]),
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
        } else if effect.transform {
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
        let hosts_rows = self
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
        let blend = node.blend();
        let blend = (blend != BlendMode::SrcOver).then_some(blend);
        let caches = node.caches_picture();
        let track_base = base.compositor_transform(abs.0, abs.1, w, h);
        let opacity = alpha.unwrap_or(255);
        let flat_opacity = (effect.opacity && opacity != 255).then_some(opacity);
        let flat_transform = (effect.transform && !geom.is_identity()).then_some(transform);
        Some(LayerPaint {
            abs,
            at,
            size: [w, h],
            effect,
            radius,
            corners,
            opacity,
            flat_opacity,
            scroll,
            transform,
            flat_transform,
            blur,
            backdrop,
            fill,
            uniforms,
            backdrop_material,
            color_filter,
            blend,
            caches,
            track_base,
        })
    }

    fn push_effect_layers(&mut self, node: NodeId, paint: &LayerPaint) -> usize {
        let abs = paint.abs;
        let [w, h] = paint.size;
        let mut pushed = 0;
        if (paint.effect.transform && !paint.transform.is_identity())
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
