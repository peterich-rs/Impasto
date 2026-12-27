//! Picks motions whose source state can sleep until a compositor handoff.

use std::sync::Arc;

use crate::motion::{AnimProp, MotionCurve};
use crate::scene::{
    Command, CompositorProp, CompositorSnapshot, CompositorTrack, CompositorTransform, LayerId,
    LayerKind, ScrollBinding, ScrollCurve, ScrollSource, ScrollTargetProp,
};

use super::constraints::GeometryImpact;
use super::node::PaintFlags;
use super::picture_id::child_picture_id;
use super::scroll::{ActiveMotion, BindingSource};
use super::{NodeId, Tree};

pub(super) const fn anim_prop_geometry_impact(prop: AnimProp) -> GeometryImpact {
    match prop {
        AnimProp::Opacity
        | AnimProp::ShaderUniform(_)
        | AnimProp::BackgroundColor
        | AnimProp::BorderColor
        | AnimProp::Color
        | AnimProp::BorderRadius => GeometryImpact::None,
        AnimProp::TranslateX
        | AnimProp::TranslateY
        | AnimProp::Rotate
        | AnimProp::Scale
        | AnimProp::ScaleX
        | AnimProp::ScaleY => GeometryImpact::SceneTransform,
        AnimProp::ScrollX | AnimProp::ScrollY | AnimProp::OverscrollX | AnimProp::OverscrollY => {
            GeometryImpact::ScrollOffset
        }
    }
}

const fn scroll_target_geometry_impact(prop: ScrollTargetProp) -> GeometryImpact {
    match prop {
        ScrollTargetProp::Opacity
        | ScrollTargetProp::BlurSigma
        | ScrollTargetProp::BackdropBlurSigma
        | ScrollTargetProp::BackgroundColor
        | ScrollTargetProp::ShaderUniform(_) => GeometryImpact::None,
        ScrollTargetProp::TranslateX
        | ScrollTargetProp::TranslateY
        | ScrollTargetProp::ScaleX
        | ScrollTargetProp::ScaleY
        | ScrollTargetProp::Scale
        | ScrollTargetProp::Rotate => GeometryImpact::SceneTransform,
        ScrollTargetProp::ScrollX | ScrollTargetProp::ScrollY => GeometryImpact::ScrollOffset,
    }
}

/// Links a motion's node to the actual outer/content layers emitted by recording.
#[derive(Default)]
pub(super) struct MotionLayers {
    pub(super) transform: Option<(LayerId, CompositorTransform)>,
    pub(super) opacity: Option<LayerId>,
    pub(super) scroll: Option<LayerId>,
    pub(super) linked_transform: bool,
    pub(super) transition_opacity: bool,
    pub(super) blur: Option<LayerId>,
    pub(super) backdrop: Option<LayerId>,
    pub(super) fill: Option<LayerId>,
    pub(super) paint: Option<LayerId>,
    pub(super) clip: Option<LayerId>,
    pub(super) linked_effect: bool,
    pub(super) linked_radius: bool,
}

impl MotionLayers {
    pub(super) fn forces_layer(&self) -> bool {
        self.linked_transform || self.transition_opacity || self.linked_effect || self.linked_radius
    }
}

pub(in crate::tree) fn resolve_radius_layers(
    tree: &Tree,
    node: NodeId,
) -> Option<[Option<LayerId>; 2]> {
    CompositorCtx::from_tree(tree).resolve_radius_layers(node)
}

/// Geometry exported by a settled list driver after verifying its mounted rows.
#[derive(Clone, Copy, PartialEq)]
pub(super) struct ListCompositorWindow {
    pub bounds: [f32; 2],
    pub viewability_bounds: Option<[f32; 2]>,
    pub prefetch_edges: [Option<f32>; 2],
    pub horizontal_thumb: Option<ListCompositorLink>,
    pub vertical_thumb: Option<ListCompositorLink>,
    pub sticky: Option<ListCompositorLink>,
}

#[derive(Clone, Copy, PartialEq)]
pub(super) struct ListCompositorLink {
    pub node: NodeId,
    pub factor: f32,
    pub offset: f32,
    pub maximum: Option<f32>,
}

fn scroll_scene_prop(prop: AnimProp) -> Option<CompositorProp> {
    match prop {
        AnimProp::ScrollX => Some(CompositorProp::ScrollX),
        AnimProp::ScrollY => Some(CompositorProp::ScrollY),
        AnimProp::OverscrollX => Some(CompositorProp::OverscrollX),
        AnimProp::OverscrollY => Some(CompositorProp::OverscrollY),
        _ => None,
    }
}

struct ResolvedTrackTarget {
    layer: LayerId,
    prop: CompositorProp,
    clamp: Option<[f32; 2]>,
    transform: Option<CompositorTransform>,
}

/// Read-only context for compositor track eligibility, conflict analysis, and sampling.
#[derive(Clone, Copy)]
pub(in crate::tree) struct CompositorCtx<'a> {
    pub(super) store: &'a super::store::NodeStore,
    pub(super) layout: &'a super::layout::LayoutEngine,
    pub(super) interaction: &'a super::gesture::InteractionState,
    pub(super) motion: &'a super::scroll::MotionScrollEngine,
    pub(super) scene: &'a super::record::SceneState,
    pub(super) constraints: &'a super::constraints::Constraints,
    pub(super) viewport: &'a super::viewport::ViewportState,
    pub(super) style: &'a super::style::StyleEngine,
}

impl<'a> CompositorCtx<'a> {
    #[inline]
    pub(in crate::tree) fn from_tree(tree: &'a Tree) -> Self {
        Self {
            store: &tree.store,
            layout: &tree.layout,
            interaction: &tree.interaction,
            motion: &tree.motion,
            scene: &tree.scene,
            constraints: &tree.constraints,
            viewport: &tree.viewport,
            style: &tree.style,
        }
    }

    #[inline]
    fn get(self, id: NodeId) -> Option<super::node::NodeRef<'a>> {
        self.store.nodes.get(id)
    }

    #[inline]
    fn node(self, id: NodeId) -> Result<super::node::NodeRef<'a>, crate::Error> {
        self.store.nodes.node(id)
    }

    #[inline]
    fn scroll_limits(self, id: NodeId) -> (f32, f32) {
        super::scroll::scroll_limits(self.store, self.layout, id)
    }

    #[inline]
    fn scroll_offset(self, id: NodeId) -> Result<(f32, f32), crate::Error> {
        let node = self.node(id)?;
        if node.kind() != super::node::Kind::Scroll {
            return Err(crate::Error::WrongKind);
        }
        Ok(node.scroll_offset())
    }

    #[inline]
    fn overscroll(self, id: NodeId) -> Result<(f32, f32), crate::Error> {
        let node = self.node(id)?;
        if node.kind() != super::node::Kind::Scroll {
            return Err(crate::Error::WrongKind);
        }
        Ok(node.overscroll())
    }

    #[inline]
    fn hit_ctx(self) -> super::hit::HitCtx<'a> {
        super::hit::HitCtx {
            store: self.store,
            layout: self.layout,
            interaction: self.interaction,
            motion: self.motion,
            viewport: self.viewport,
            style: self.style,
        }
    }
}

pub(in crate::tree) fn begin_compositor_record(tree: &mut Tree) {
    let prev = std::mem::take(&mut tree.scene.motion_layers);
    for (&node, rules) in &tree.motion.scroll_bindings {
        let layers = tree.scene.motion_layers.entry(node).or_default();
        for rule in rules.values() {
            layers.linked_transform |= rule.prop.is_transform();
            layers.transition_opacity |= rule.prop == ScrollTargetProp::Opacity;
            layers.linked_effect = true;
        }
    }

    if CompositorCtx::from_tree(tree)
        .platform_view_conflict()
        .is_none()
    {
        let mut radius_nodes = Vec::new();
        for motion in &tree.motion.motions {
            let freeze = tree
                .get(motion.node)
                .is_some_and(|node| node.paint_flags().contains(PaintFlags::TRANSITION_SNAPSHOT));
            let layers = tree.scene.motion_layers.entry(motion.node).or_default();
            if motion.prop == AnimProp::BorderRadius {
                layers.linked_radius = true;
                radius_nodes.push(motion.node);
            }
            if freeze {
                match motion.prop {
                    AnimProp::Opacity => layers.transition_opacity = true,
                    AnimProp::TranslateX
                    | AnimProp::TranslateY
                    | AnimProp::Rotate
                    | AnimProp::Scale
                    | AnimProp::ScaleX
                    | AnimProp::ScaleY => {
                        layers.linked_transform = true;
                    }
                    _ => {}
                }
            }
            if let Some(Some(window)) = tree.motion.list_compositor_windows.get(&motion.node) {
                for link in [
                    window.horizontal_thumb,
                    window.vertical_thumb,
                    window.sticky,
                ]
                .into_iter()
                .flatten()
                {
                    tree.scene
                        .motion_layers
                        .entry(link.node)
                        .or_default()
                        .linked_transform = true;
                }
            }
        }
        for node in radius_nodes {
            if tree
                .get(node)
                .is_some_and(|n| n.fill().is_some() || n.has_border())
            {
                super::record::arm_retained_rect_for_motion(tree, node);
            }
        }
    }
    super::motion_graph::mark_motion_graph_layers(tree);

    let mut changed = Vec::new();
    for (&node, layers) in &prev {
        let now_forces = tree
            .scene
            .motion_layers
            .get(&node)
            .is_some_and(MotionLayers::forces_layer);
        if layers.forces_layer() != now_forces {
            changed.push(node);
        }
    }
    for (&node, layers) in &tree.scene.motion_layers {
        if layers.forces_layer() && !prev.contains_key(&node) {
            changed.push(node);
        }
    }
    for node in changed {
        super::record::invalidate_subtree_layers(tree, node);
    }
}

pub(in crate::tree) fn finish_compositor_record(tree: &mut Tree) {
    let ctx = CompositorCtx::from_tree(tree);
    let mut tracks = Vec::with_capacity(tree.scene.motion_layers.len());
    for motion in &tree.motion.motions {
        let Some(track) = ctx.compositor_track(motion) else {
            tracks.clear();
            break;
        };
        tracks.push(track);
    }
    tracks.sort_by_key(|track| track.layer.0);
    tree.scene.retained.tracked_layers.clear();
    for track in &tracks {
        tree.scene.retained.tracked_layers.insert(track.layer);
        for binding in track.scroll_bindings.iter() {
            tree.scene.retained.tracked_layers.insert(binding.layer);
        }
    }
    let programs = super::motion_graph::build_compositor_programs(tree);
    for program in &programs {
        for binding in program.bindings.iter() {
            tree.scene.retained.tracked_layers.insert(binding.layer);
        }
    }
    let (scroll_programs, scroll_block) =
        match super::motion_graph::build_compositor_scroll_programs(tree, &tracks, &programs) {
            Ok(sp) => (sp, None),
            Err(block) => (Vec::new(), Some(block)),
        };
    tree.motion.graph_engine.scroll_program_block = scroll_block;
    for sp in &scroll_programs {
        for binding in sp.bindings.iter() {
            tree.scene.retained.tracked_layers.insert(binding.layer);
        }
    }
    tree.motion.motions.mark_tracks_fresh();
    tree.scene.layers.tracks = if tracks.is_empty() {
        Arc::default()
    } else {
        Arc::from(tracks)
    };
    tree.scene.layers.programs = if programs.is_empty() {
        Arc::default()
    } else {
        Arc::from(programs)
    };
    tree.scene.layers.scroll_programs = if scroll_programs.is_empty() {
        Arc::default()
    } else {
        Arc::from(scroll_programs)
    };
}

impl CompositorCtx<'_> {
    fn resolve_track_target(
        &self,
        motion: &ActiveMotion,
        curve: &MotionCurve,
    ) -> Option<ResolvedTrackTarget> {
        let layers = self.scene.motion_layers.get(&motion.node)?;
        let (layer, prop, clamp, transform) = match motion.prop {
            AnimProp::Opacity => (
                layers.opacity?,
                CompositorProp::Opacity,
                Some([0.0, 1.0]),
                None,
            ),
            AnimProp::ScrollX | AnimProp::ScrollY => {
                if self.node(motion.node).ok()?.overscroll() != (0.0, 0.0) {
                    return None;
                }
                let (x, y) = self.scroll_limits(motion.node);
                let (limit, prop) = if motion.prop == AnimProp::ScrollX {
                    (x, CompositorProp::ScrollX)
                } else {
                    (y, CompositorProp::ScrollY)
                };
                (layers.scroll?, prop, Some([0.0, limit]), None)
            }
            AnimProp::TranslateX
            | AnimProp::TranslateY
            | AnimProp::Rotate
            | AnimProp::Scale
            | AnimProp::ScaleX
            | AnimProp::ScaleY => {
                let (layer, base) = layers.transform?;
                let prop = match motion.prop {
                    AnimProp::TranslateX => CompositorProp::TranslateX,
                    AnimProp::TranslateY => CompositorProp::TranslateY,
                    AnimProp::Rotate => CompositorProp::Rotate,
                    AnimProp::Scale => CompositorProp::Scale,
                    AnimProp::ScaleX => CompositorProp::ScaleX,
                    AnimProp::ScaleY => CompositorProp::ScaleY,
                    _ => return None,
                };
                (layer, prop, None, Some(base))
            }
            AnimProp::ShaderUniform(index) => {
                if self.node(motion.node).ok()?.first_child().is_some() {
                    return None;
                }
                let picture = self.scene.pictures.get(&motion.node)?;
                if !picture
                    .commands()
                    .iter()
                    .any(|command| matches!(command, Command::ShaderEffect { .. }))
                {
                    return None;
                }
                let picture_id = child_picture_id(motion.node);
                let layer = self.scene.layers.layers.iter().position(|layer| {
                    matches!(layer.kind, LayerKind::Picture { picture } if picture == picture_id)
                })?;
                (
                    LayerId(crate::cast::u32_from_usize(layer)),
                    CompositorProp::ShaderUniform(index),
                    None,
                    None,
                )
            }
            AnimProp::BorderRadius => {
                let [paint, clip] = self.resolve_radius_layers(motion.node)?;
                let layer = match (paint, clip) {
                    (Some(layer), None) | (None, Some(layer)) => layer,
                    _ => return None,
                };
                (layer, CompositorProp::BorderRadius, None, None)
            }
            AnimProp::Color => return None,
            AnimProp::BackgroundColor => {
                motion.color_endpoints?;
                (layers.paint?, CompositorProp::BackgroundColor, None, None)
            }
            AnimProp::BorderColor => {
                motion.color_endpoints?;
                self.node(motion.node).ok()?.borders().uniform()?;
                (layers.paint?, CompositorProp::BorderColor, None, None)
            }
            AnimProp::OverscrollX | AnimProp::OverscrollY => {
                if !matches!(curve, MotionCurve::Spring { .. })
                    || self
                        .motion
                        .list_compositor_windows
                        .get(&motion.node)
                        .is_some_and(Option::is_none)
                {
                    return None;
                }
                let prop = if motion.prop == AnimProp::OverscrollX {
                    CompositorProp::OverscrollX
                } else {
                    CompositorProp::OverscrollY
                };
                (layers.scroll?, prop, None, None)
            }
        };
        Some(ResolvedTrackTarget {
            layer,
            prop,
            clamp,
            transform,
        })
    }

    fn append_list_window_bindings(
        &self,
        motion: &ActiveMotion,
        prop: CompositorProp,
        track: &mut CompositorTrack,
        bindings: &mut Vec<ScrollBinding>,
    ) -> Option<()> {
        let window = self.motion.list_compositor_windows.get(&motion.node);
        match prop {
            CompositorProp::ScrollX | CompositorProp::ScrollY => {
                let Some(window) = window else {
                    return Some(());
                };
                let window = window.as_ref()?;
                track.scroll_window = Some(window.bounds);
                track.list_prefetch_edges = window.prefetch_edges;
                let links = if prop == CompositorProp::ScrollY {
                    [window.vertical_thumb, window.sticky]
                } else {
                    [window.horizontal_thumb, window.sticky]
                };
                let target_prop = if prop == CompositorProp::ScrollX {
                    ScrollTargetProp::TranslateX
                } else {
                    ScrollTargetProp::TranslateY
                };
                for link in links.into_iter().flatten() {
                    let (layer, transform) = self.scene.motion_layers.get(&link.node)?.transform?;
                    bindings.push(ScrollBinding {
                        layer,
                        prop: target_prop,
                        transform: Some(transform),
                        scroll: None,
                        curve: Arc::new(ScrollCurve::Linear {
                            factor: link.factor,
                            offset: link.offset,
                            maximum: link.maximum,
                        }),
                    });
                }
                Some(())
            }
            CompositorProp::OverscrollX | CompositorProp::OverscrollY => {
                let (x, y) = self.scroll_offset(motion.node).ok()?;
                track.overscroll_base = if prop == CompositorProp::OverscrollX {
                    x
                } else {
                    y
                };
                if let Some(Some(window)) = window {
                    let base = track.overscroll_base;
                    let (limit_x, limit_y) = self.scroll_limits(motion.node);
                    let limit = if prop == CompositorProp::OverscrollX {
                        limit_x
                    } else {
                        limit_y
                    };
                    let low = if base == 0.0 {
                        f32::NEG_INFINITY
                    } else {
                        window.bounds[0] - base
                    };
                    let high = if base == limit {
                        f32::INFINITY
                    } else {
                        window.bounds[1] - base
                    };
                    track.scroll_window = Some([low, high]);
                }
                Some(())
            }
            _ => Some(()),
        }
    }

    fn append_scroll_rule_bindings(
        &self,
        motion: &ActiveMotion,
        prop: CompositorProp,
        bindings: &mut Vec<ScrollBinding>,
    ) -> Option<()> {
        for (&target, rules) in &self.motion.scroll_bindings {
            for rule in rules.values().filter(|rule| {
                matches!(
                    rule.source,
                    BindingSource::Scroll { node, channel }
                        if node == motion.node && channel.prop() == prop
                )
            }) {
                let Some(layers) = self.scene.motion_layers.get(&target) else {
                    continue;
                };
                if self.motion.has_non_scroll_motion(target) {
                    return None;
                }
                let mut transform = None;
                let mut scroll = None;
                let layer = match rule.prop {
                    ScrollTargetProp::Opacity => layers.opacity?,
                    ScrollTargetProp::BlurSigma => layers.blur?,
                    ScrollTargetProp::BackdropBlurSigma => layers.backdrop?,
                    ScrollTargetProp::BackgroundColor => layers.fill?,
                    ScrollTargetProp::ShaderUniform(_) => self.scroll_shader_layer(target)?,
                    ScrollTargetProp::ScrollX | ScrollTargetProp::ScrollY => {
                        let channel = rule.prop.scroll_channel()?;
                        if self.motion.scroll_target_blocked(target, channel) {
                            return None;
                        }
                        let (_, limit) = super::scroll::scroll_channel_from(
                            self.store,
                            self.layout,
                            target,
                            channel,
                        )?;
                        let (x, y) = self.overscroll(target).ok()?;
                        scroll = Some([limit, if channel == ScrollSource::X { x } else { y }]);
                        layers.scroll?
                    }
                    _ => {
                        let (layer, base) = layers.transform?;
                        transform = Some(base);
                        layer
                    }
                };
                bindings.push(ScrollBinding {
                    layer,
                    prop: rule.prop,
                    curve: Arc::clone(&rule.curve),
                    transform,
                    scroll,
                });
            }
        }
        Some(())
    }

    fn compositor_track(&self, motion: &ActiveMotion) -> Option<CompositorTrack> {
        let curve = motion.simulation.compositor_curve()?;
        let target = self.resolve_track_target(motion, &curve)?;
        let prop = target.prop;
        let mut track = CompositorTrack::new(
            motion.id,
            target.layer,
            prop,
            motion.started_ms,
            curve,
            target.clamp,
            target.transform,
        );
        track.color_endpoints = motion.color_endpoints;
        track.freeze_subtree = matches!(
            prop,
            CompositorProp::Opacity
                | CompositorProp::TranslateX
                | CompositorProp::TranslateY
                | CompositorProp::Rotate
                | CompositorProp::Scale
                | CompositorProp::ScaleX
                | CompositorProp::ScaleY
        ) && self
            .node(motion.node)
            .ok()?
            .paint_flags()
            .contains(PaintFlags::TRANSITION_SNAPSHOT);
        let mut bindings = Vec::new();
        self.append_list_window_bindings(motion, prop, &mut track, &mut bindings)?;
        self.append_scroll_rule_bindings(motion, prop, &mut bindings)?;
        track.scroll_bindings = bindings.into();
        track.threshold_window = super::scroll::scroll_threshold_range_from(
            self.store,
            self.layout,
            self.motion,
            motion.node,
            prop,
        );
        if matches!(prop, CompositorProp::ScrollX | CompositorProp::ScrollY)
            && let Some(Some(window)) = self.motion.list_compositor_windows.get(&motion.node)
            && let Some(bounds) = window.viewability_bounds
        {
            track.threshold_window = Some(match track.threshold_window {
                Some([a, b]) => [a.max(bounds[0]), b.min(bounds[1])],
                None => bounds,
            });
        }
        track.sample(self.motion.clock_ms)?;
        Some(track)
    }

    fn motion_targets_with_impact(
        &self,
        motion: &ActiveMotion,
    ) -> impl Iterator<Item = (NodeId, bool, GeometryImpact)> + '_ {
        let node = motion.node;
        let prop = motion.prop;
        let impact = anim_prop_geometry_impact(prop);
        let scroll = impact == GeometryImpact::ScrollOffset;
        let links = self
            .motion
            .list_compositor_windows
            .get(&node)
            .and_then(Option::as_ref);
        let list = links
            .into_iter()
            .flat_map(move |window| match prop {
                AnimProp::ScrollX => [window.horizontal_thumb, window.sticky],
                AnimProp::ScrollY => [window.vertical_thumb, window.sticky],
                _ => [None, None],
            })
            .flatten()
            .map(|link| (link.node, false, GeometryImpact::SceneTransform));
        let bindings = self
            .motion
            .scroll_bindings
            .iter()
            .filter_map(move |(&target, rules)| {
                let mut has_any = false;
                let mut all_scroll = true;
                let mut merged = GeometryImpact::None;
                for rule in rules.values().filter(|rule| {
                    matches!(
                        rule.source,
                        BindingSource::Scroll { node: source, channel }
                            if source == node && Some(channel.prop()) == scroll_scene_prop(prop)
                    )
                }) {
                    has_any = true;
                    all_scroll &= rule.prop.scroll_channel().is_some();
                    merged = merged.merge(scroll_target_geometry_impact(rule.prop));
                }
                has_any.then_some((target, all_scroll, merged))
            });
        std::iter::once((node, scroll, impact))
            .chain(list)
            .chain(bindings)
    }

    fn motion_targets(&self, motion: &ActiveMotion) -> impl Iterator<Item = (NodeId, bool)> + '_ {
        self.motion_targets_with_impact(motion)
            .map(|(target, scroll, _)| (target, scroll))
    }

    pub(in crate::tree) fn observes_compositor_motion(&self, node: NodeId) -> bool {
        self.motion.motions.iter().any(|motion| {
            self.motion_targets(motion)
                .any(|(target, _)| self.store.nodes.contains(target, node))
        }) || self
            .motion
            .graph_engine
            .scroll_binding_nodes()
            .into_iter()
            .any(|target| self.store.nodes.contains(target, node))
    }

    pub(in crate::tree) fn platform_view_conflict(&self) -> Option<(NodeId, NodeId)> {
        let root = self.store.root?;
        if self.store.platform_views.is_empty()
            || (self.motion.motions.is_empty()
                && self.motion.graph_engine.timelines.is_empty()
                && self.motion.graph_engine.scroll_values.is_empty())
        {
            return None;
        }
        let vp_origin = self.viewport.origin();
        let vp_size = self.viewport.viewport().unwrap_or((0.0, 0.0));
        let layout_epoch = self
            .layout
            .geometry_epoch
            .wrapping_mul(31)
            .wrapping_add(self.scene.canvas_geometry_epoch)
            .rotate_left(7)
            ^ (u64::from(vp_origin.0.to_bits()) | (u64::from(vp_origin.1.to_bits()) << 32))
            ^ (u64::from(vp_size.0.to_bits()) | (u64::from(vp_size.1.to_bits()) << 32))
                .rotate_left(19);
        let key = super::record::PvConflictKey {
            structure_epoch: self.store.structure_epoch,
            euler_version: self.store.nodes.euler_version(),
            motion_epoch: self.motion.conflict_epoch(),
            layout_epoch,
        };
        if let Some((cached_key, cached_result)) = self.scene.cached_pv_conflict.get()
            && cached_key == key
        {
            return cached_result;
        }
        let result = self.compute_platform_view_conflict(root);
        self.scene.cached_pv_conflict.set(Some((key, result)));
        result
    }

    fn compute_platform_view_conflict(&self, _root: NodeId) -> Option<(NodeId, NodeId)> {
        let mut graph_targets = self.motion.graph_engine.active_binding_nodes();
        for n in self.motion.graph_engine.scroll_binding_nodes() {
            if !graph_targets.contains(&n) {
                graph_targets.push(n);
            }
        }
        if self.motion.motions.is_empty() && graph_targets.is_empty() {
            return None;
        }
        self.store.ensure_euler();
        let mut views: Vec<(u32, NodeId)> = self
            .store
            .platform_views
            .iter()
            .filter_map(|&pv| self.store.euler_tin(pv).map(|tin| (tin, pv)))
            .collect();
        if views.is_empty() {
            return None;
        }
        views.sort_unstable_by_key(|&(tin, _)| tin);
        let targets: Vec<_> = self
            .motion
            .motions
            .iter()
            .flat_map(|motion| {
                self.motion_targets(motion)
                    .map(|(target, scroll)| (target, scroll, motion.node))
            })
            .chain(graph_targets.into_iter().map(|node| (node, false, node)))
            .collect();
        for (view_rank, view) in views {
            let clip = self.hit_ctx().visible_scene_rect(view).ok();
            for &(target, scroll, source) in &targets {
                let Some(rank) = self.store.euler_tin(target) else {
                    continue;
                };
                if self.store.nodes.contains(target, view) {
                    return Some((view, source));
                }
                if rank <= view_rank || clip.is_some_and(|rect| rect.w <= 0.0 || rect.h <= 0.0) {
                    continue;
                }
                let envelope = self.conservative_motion_bounds(target, scroll, &targets);
                if clip.zip(envelope).is_none_or(|(a, b)| {
                    a.x < b.x + b.w && b.x < a.x + a.w && a.y < b.y + b.h && b.y < a.y + a.h
                }) {
                    return Some((view, source));
                }
            }
        }
        None
    }

    fn drag_region_conflict(&self) -> Option<NodeId> {
        if !self.interaction.window_drag_regions_enabled || self.motion.motions.is_empty() {
            return None;
        }
        let envelopes =
            super::window_drag::drag_region_envelopes(super::window_drag::WindowDragCtx {
                store: self.store,
                layout: self.layout,
                interaction: self.interaction,
                viewport: self.viewport,
                hit: self.hit_ctx(),
            });
        if envelopes.is_empty() {
            return None;
        }
        let targets: Vec<_> = self
            .motion
            .motions
            .iter()
            .flat_map(|motion| {
                self.motion_targets(motion)
                    .map(|(target, scroll)| (target, scroll, motion.node))
            })
            .collect();
        for &(target, scroll, source) in &targets {
            if self
                .interaction
                .app_regions
                .keys()
                .any(|&node| self.store.nodes.contains(target, node))
            {
                return Some(source);
            }
            let envelope = self.conservative_motion_bounds(target, scroll, &targets);
            if envelope.is_none_or(|bounds| envelopes.iter().any(|drag| bounds.intersects(*drag)))
                && self.subtree_blocks_window_drag(target)
            {
                return Some(source);
            }
        }
        None
    }

    fn subtree_blocks_window_drag(&self, root: NodeId) -> bool {
        let mut stack = vec![root];
        while let Some(id) = stack.pop() {
            let Some(node) = self.get(id) else {
                continue;
            };
            if node.hidden_from_paint() || node.pointer_events() == super::PointerEvents::None {
                continue;
            }
            if node.pointer_events() != super::PointerEvents::BoxNone && node.blocks_window_drag() {
                return true;
            }
            if node.pointer_events() == super::PointerEvents::BoxOnly {
                continue;
            }
            let mut child = node.first_child();
            while let Some(child_id) = child {
                stack.push(child_id);
                child = self.get(child_id).and_then(|node| node.next());
            }
        }
        false
    }

    fn conservative_motion_bounds(
        &self,
        target: NodeId,
        scroll: bool,
        targets: &[(NodeId, bool, NodeId)],
    ) -> Option<super::Rect> {
        let node = self.get(target)?;
        // A fixed clip bounds the entire dynamic subtree, including overflowing
        // descendants and combinations of transforms. A scroll moves its content
        // inside its viewport. Other motion on that viewport invalidates the bound.
        let mut clip = if scroll && node.is_scroll() {
            Some(target)
        } else {
            node.parent()
        };
        while let Some(id) = clip {
            let node = self.get(id)?;
            if (node.is_scroll() || node.paint_flags().contains(PaintFlags::CLIP))
                && targets.iter().all(|&(moving, scroll, _)| {
                    !self.store.nodes.contains(moving, id) || moving == id && scroll
                })
            {
                return self.hit_ctx().scene_rect(id).ok().filter(|rect| {
                    [rect.x, rect.y, rect.w, rect.h]
                        .into_iter()
                        .all(f32::is_finite)
                });
            }
            clip = node.parent();
        }
        None
    }

    /// Whether all active source motions still match the installed layer tracks.
    pub(in crate::tree) fn compositor_eligibility(
        &self,
        tracks: &[CompositorTrack],
        scroll_observed: impl Fn(NodeId) -> bool,
    ) -> crate::scene::CompositorEligibility {
        use crate::scene::CompositorBlockReason;
        if self.constraints.animating() {
            return Err(CompositorBlockReason::PendingUiWork);
        }

        for motion in &self.motion.motions {
            for (target, _, impact) in self.motion_targets_with_impact(motion) {
                if let Some(node) = self
                    .constraints
                    .geometry_blocker_for(self.store, target, impact)
                {
                    return Err(CompositorBlockReason::GeometryObserver {
                        node: node.to_raw(),
                    });
                }
            }
            if matches!(
                motion.prop,
                AnimProp::ScrollX
                    | AnimProp::ScrollY
                    | AnimProp::OverscrollX
                    | AnimProp::OverscrollY
            ) {
                if scroll_observed(motion.node) {
                    return Err(CompositorBlockReason::ScrollCallback {
                        node: motion.node.to_raw(),
                    });
                }
                for (&target, rules) in &self.motion.scroll_bindings {
                    if scroll_observed(target)
                        && rules.values().any(|rule| {
                            rule.source.on_node(motion.node) && rule.prop.scroll_channel().is_some()
                        })
                    {
                        return Err(CompositorBlockReason::ScrollCallback {
                            node: target.to_raw(),
                        });
                    }
                }
            }
        }
        for (target, impact) in self
            .motion
            .graph_engine
            .active_binding_targets()
            .into_iter()
            .chain(self.motion.graph_engine.scroll_binding_targets())
        {
            if let Some(node) = self
                .constraints
                .geometry_blocker_for(self.store, target, impact)
            {
                return Err(CompositorBlockReason::GeometryObserver {
                    node: node.to_raw(),
                });
            }
        }
        if let Some(block) = self.motion.graph_engine.scroll_program_block {
            return Err(CompositorBlockReason::UnsupportedTrack {
                node: block.scroll_node().to_raw(),
            });
        }
        if let Some((view, motion)) = self.platform_view_conflict() {
            return Err(CompositorBlockReason::PlatformViewPresent {
                node: view.to_raw(),
                motion_node: motion.to_raw(),
            });
        }
        if let Some(motion) = self.drag_region_conflict() {
            return Err(CompositorBlockReason::WindowDragRegionConflict {
                motion_node: motion.to_raw(),
            });
        }
        if self.layout.needs_layout || self.scene.needs_paint || self.style.has_pending_work() {
            return Err(CompositorBlockReason::PendingUiWork);
        }
        for motion in &self.motion.motions {
            if !tracks.iter().any(|track| track.id == motion.id) {
                let node = motion.node.to_raw();
                return Err(
                    if self
                        .motion
                        .list_compositor_windows
                        .get(&motion.node)
                        .is_some_and(Option::is_none)
                    {
                        CompositorBlockReason::ListWindowNotSettled { node }
                    } else {
                        CompositorBlockReason::UnsupportedTrack { node }
                    },
                );
            }
        }
        let programs = self.scene.layers.programs.as_ref();
        let mut bound_timelines = 0usize;
        for entry in &self.motion.graph_engine.timelines {
            if !self
                .motion
                .graph_engine
                .has_live_binding(&entry.timeline.targets)
            {
                continue;
            }
            bound_timelines += 1;
            if !programs
                .iter()
                .any(|program| program.id == entry.timeline.id)
            {
                return Err(CompositorBlockReason::UnsupportedTrack { node: 0 });
            }
        }
        if self.motion.motions.len() != tracks.len() || bound_timelines != programs.len() {
            return Err(CompositorBlockReason::PendingUiWork);
        }
        Ok(())
    }

    pub(in crate::tree) fn resolve_radius_layers(
        &self,
        node: NodeId,
    ) -> Option<[Option<LayerId>; 2]> {
        let n = self.get(node)?;
        if !n.is_box() {
            return None;
        }
        if n.gradient().is_some()
            || n.shadow().is_some()
            || !n.box_shadows().is_empty()
            || n.backdrop_material().is_some()
            || n.paint_props()
                .is_some_and(|paint| paint.outline_width > 0.0 || paint.corner_radii.is_some())
        {
            return None;
        }
        if self.motion.scroll_bindings.contains_key(&node) {
            return None;
        }
        let links = self.scene.motion_layers.get(&node)?;
        let has_paint = n.fill().is_some() || n.has_border();
        let paint_layer = if has_paint {
            let borders = n.borders();
            let slot_compatible = borders.is_empty() || borders.uniform().is_some();
            if !slot_compatible || !self.scene.retained.paint_nodes.contains(&node) {
                return None;
            }
            Some(links.paint?)
        } else {
            None
        };
        let has_clip = n.paint_flags().contains(PaintFlags::CLIP);
        let clip_layer = if has_clip {
            if n.clip_shape().is_some() || n.is_scroll() {
                return None;
            }
            Some(links.clip?)
        } else {
            None
        };
        if paint_layer.is_none() && clip_layer.is_none() {
            return None;
        }
        Some([paint_layer, clip_layer])
    }

    pub(in crate::tree) fn scroll_shader_layer(&self, node: NodeId) -> Option<LayerId> {
        let picture = super::picture_id::self_picture_id(node);
        self.scene.shader_effects.get(&node)?;
        let index = self.scene.layers.layers.iter().position(
            |layer| matches!(layer.kind, LayerKind::Picture { picture: id } if id == picture),
        )?;
        Some(LayerId(crate::cast::u32_from_usize(index)))
    }
}

/// Align the tree with the last frame actually shown before delivering input.
pub(in crate::tree) fn commit_compositor_state(tree: &mut Tree, snapshot: &CompositorSnapshot) {
    tree.motion.clock_ms = tree.motion.clock_ms.max(snapshot.target_ms);
    super::motion_graph::commit_compositor_programs(
        tree,
        snapshot.target_ms,
        &snapshot.program_samples,
    );
    for sample in &snapshot.samples {
        if let Some(motion) = tree
            .motion
            .motions
            .iter()
            .find(|motion| motion.id == sample.id)
        {
            let node = motion.node;
            let prop = motion.prop;
            let color_endpoints = motion.color_endpoints;
            super::layout::apply_motion(tree, node, prop, sample.value, color_endpoints);
            if let Some(Some(window)) = tree.motion.list_compositor_windows.get(&node).copied() {
                let links = match prop {
                    AnimProp::ScrollX => [window.horizontal_thumb, window.sticky],
                    AnimProp::ScrollY => [window.vertical_thumb, window.sticky],
                    _ => [None; 2],
                };
                for link in links.into_iter().flatten() {
                    let curve = ScrollCurve::Linear {
                        factor: link.factor,
                        offset: link.offset,
                        maximum: link.maximum,
                    };
                    if let crate::scene::ScrollValue::Scalar(value) = curve.sample(sample.value) {
                        let (x, y) = if prop == AnimProp::ScrollX {
                            (value, 0.0)
                        } else {
                            (0.0, value)
                        };
                        let _ = super::layout::set_transform(tree, link.node, x, y, 0.0, 1.0);
                    }
                }
            }
        }
    }
    tree.sync_scroll_offsets();
    super::motion_graph::commit_compositor_scroll_programs(tree, &snapshot.scroll_program_samples);
}

#[cfg(test)]
mod tests {
    use crate::motion::{AnimProp, Easing, Tween};
    use crate::scene::{CompositorProp, CompositorSnapshot, LayerKind, apply_compositor_samples};
    use crate::text::MonoShaper;

    use super::Tree;

    #[test]
    fn marked_transition_emits_tracks_at_zero_opacity_and_identity_transform()
    -> Result<(), crate::Error> {
        let mut tree = Tree::new(MonoShaper::default());
        let root = tree.opacity(0)?;
        let child = tree.decorated([200, 0, 0, 255], 0.0)?;
        tree.set_size(child, 12.0, 12.0)?;
        tree.add_child(root, child)?;
        tree.set_transition_snapshot(root, true)?;
        tree.tick_motions(100.0);
        for (prop, to) in [(AnimProp::Opacity, 0.95), (AnimProp::TranslateY, 12.0)] {
            tree.animate(
                root,
                prop,
                Box::new(Tween {
                    from: 0.0,
                    to,
                    duration_ms: 400.0,
                    easing: Easing::Linear,
                }),
            );
        }
        tree.layout()?;
        tree.record_layers()?;
        let scene = tree.layer_tree();
        assert_eq!(scene.tracks.len(), 2);
        assert!(scene.tracks.iter().all(|track| track.freeze_subtree));
        assert!(
            scene
                .pictures
                .iter()
                .any(|picture| !picture.commands().is_empty())
        );
        Ok(())
    }

    #[test]
    fn grouped_transform_tracks_match_the_ui_tree_at_the_same_target() -> Result<(), crate::Error> {
        let mut tree = Tree::new(MonoShaper::default());
        let transform = tree.transform()?;
        let rect = tree.sized(24.0, 16.0)?;
        tree.add_child(transform, rect)?;
        tree.set_transform(transform, 3.0, 7.0, 0.1, 1.0)?;
        tree.node_mut(transform)?.transform_mut().unwrap().pivot = Some((0.0, 0.0, 0.5, 0.5));
        tree.tick_motions(100.0);
        for (prop, from, to) in [
            (AnimProp::TranslateX, 3.0, 30.0),
            (AnimProp::Rotate, 0.1, 0.8),
            (AnimProp::Scale, 1.0, 2.0),
        ] {
            tree.animate(
                transform,
                prop,
                Box::new(Tween {
                    from,
                    to,
                    duration_ms: 400.0,
                    easing: Easing::EaseInOut,
                }),
            );
        }
        tree.layout()?;
        tree.record_layers()?;
        tree.clear_paint();
        let recorded = tree.layer_tree();
        assert_eq!(recorded.tracks.len(), 3);
        assert!(
            tree.compositor_eligibility(&recorded.tracks, |_| false)
                .is_ok()
        );

        let tracks = &recorded.tracks;
        let mut sampled_layers = recorded.layers.clone();
        for time in [108.333, 116.667, 250.0, 320.0] {
            let samples = tracks
                .iter()
                .map(|track| track.sample(time).unwrap())
                .collect::<Vec<_>>();
            assert!(apply_compositor_samples(
                &mut sampled_layers,
                tracks,
                &samples
            ));
            assert!(tree.tick_motions(time));
            tree.record_layers()?;
            let target = tracks[0].layer.0 as usize;
            assert_eq!(
                sampled_layers[target].kind,
                tree.layer_tree().layers[target].kind
            );
        }
        assert!(tracks[0].sample(500.0).is_none());
        assert!(!tree.tick_motions(500.0));
        assert_eq!(tree.take_motion_ends().len(), 3);
        assert!(tree.take_motion_ends().is_empty());
        Ok(())
    }

    #[test]
    fn a_scroll_edge_hands_off_and_commit_restores_only_visible_samples() -> Result<(), crate::Error>
    {
        let mut tree = Tree::new(MonoShaper::default());
        tree.set_viewport(0.0, 0.0, 40.0, 40.0)?;
        let scroll = tree.scroll()?;
        let body = tree.sized(40.0, 200.0)?;
        tree.set_max_size(scroll, 40.0, 40.0)?;
        tree.add_child(scroll, body)?;
        tree.layout()?;
        tree.tick_motions(10.0);
        tree.set_scroll_offset(scroll, 0.0, 90.0)?;
        tree.arm_fling(scroll, 0.0, -1.0)?;
        tree.record_layers()?;
        tree.clear_paint();

        let mut recorded = tree.layer_tree();
        let [track] = recorded.tracks.as_ref() else {
            panic!("one scroll track")
        };
        assert_eq!(track.prop, CompositorProp::ScrollY);
        assert!(
            tree.compositor_eligibility(&recorded.tracks, |_| false)
                .is_ok()
        );
        assert!(
            tree.compositor_eligibility(&recorded.tracks, |node| node == scroll)
                .is_err()
        );
        let target_ms = 10.0 + 1000.0 / 120.0;
        let sample = track.sample(target_ms).unwrap();
        assert!(apply_compositor_samples(
            &mut recorded.layers,
            &recorded.tracks,
            &[sample]
        ));
        assert_eq!(
            recorded.layers[track.layer.0 as usize].kind,
            LayerKind::Offset {
                x: 0.0,
                y: -sample.value
            }
        );
        tree.commit_compositor_state(&CompositorSnapshot {
            target_ms,
            samples: vec![sample],
            program_samples: Vec::new(),
            scroll_program_samples: Vec::new(),
        });
        assert_eq!(tree.scroll_offset(scroll)?, (0.0, sample.value));
        assert!(
            tree.take_motion_ends().is_empty(),
            "interrupt is not completion"
        );

        assert!(track.sample(100.0).is_none());
        tree.tick_motions(100.0);
        assert_eq!(tree.take_motion_ends(), vec![(scroll, AnimProp::ScrollY)]);
        assert!(tree.take_motion_ends().is_empty());
        Ok(())
    }

    #[test]
    fn scroll_value_paint_y_compiles_compositor_scroll_program_and_handles_conflicts()
    -> Result<(), crate::Error> {
        use crate::motion::{DerivedOp, Extrapolate};
        use crate::scene::{CompositorScrollProgramRunner, ScrollValueSource};

        let mut tree = Tree::new(MonoShaper::default());
        tree.set_viewport(0.0, 0.0, 120.0, 120.0)?;
        let root = tree.column(0.0)?;
        let hero = tree.sized(120.0, 80.0)?;
        let header = tree.sized(120.0, 40.0)?;
        let scroll = tree.scroll()?;
        let body = tree.sized(120.0, 400.0)?;
        tree.set_size(scroll, 120.0, 120.0)?;
        tree.add_child(root, hero)?;
        tree.add_child(root, header)?;
        tree.add_child(root, scroll)?;
        tree.add_child(scroll, body)?;
        tree.layout()?;

        let paint_y = tree.create_motion_value(0.0);
        let hero_scale = tree
            .create_derived_value(DerivedOp::Interpolate {
                input: paint_y,
                input_range: vec![-100.0, 0.0],
                output_range: vec![1.5, 1.0],
                extrapolate_left: Extrapolate::Extend,
                extrapolate_right: Extrapolate::Clamp,
            })
            .expect("hero scale derived");
        let nav_shift = tree
            .create_derived_value(DerivedOp::DiffClamp {
                input: paint_y,
                min: 0.0,
                max: 40.0,
                state: 0.0,
                last_input: None,
            })
            .expect("diff clamp derived");

        // Non-scroll node and derived target must be rejected explicitly.
        assert!(matches!(
            tree.bind_scroll_value(hero, ScrollValueSource::PaintY, paint_y),
            Err(crate::Error::WrongKind)
        ));
        assert!(matches!(
            tree.bind_scroll_value(scroll, ScrollValueSource::PaintY, hero_scale),
            Err(crate::Error::BadNumber)
        ));

        tree.bind_scroll_value(scroll, ScrollValueSource::PaintY, paint_y)?;
        tree.bind_motion(hero_scale, hero, AnimProp::Scale)?;
        tree.bind_motion(nav_shift, header, AnimProp::TranslateY)?;

        // Arm a scroll fling and confirm off-thread CompositorScrollProgram compilation + eligibility.
        tree.tick_motions(10.0);
        tree.set_scroll_offset(scroll, 0.0, 50.0)?;
        tree.arm_fling(scroll, 0.0, -1.2)?;
        tree.record_layers()?;
        tree.clear_paint();

        let scene = tree.layer_tree();
        assert_eq!(scene.tracks.len(), 1);
        assert_eq!(scene.scroll_programs.len(), 1);
        assert!(
            tree.compositor_eligibility(&scene.tracks, |_| false)
                .is_ok()
        );

        // Sample off-thread runner across two ticks and commit back with DiffClamp preserved.
        let mut runner = CompositorScrollProgramRunner::new(&scene.scroll_programs[0]);
        let t1 = 26.0;
        let s1 = scene.tracks[0].sample(t1).expect("track sample 1");
        let sp1 = runner.sample(&[s1]).expect("scroll program sample 1");
        let t2 = 42.0;
        let s2 = scene.tracks[0].sample(t2).expect("track sample 2");
        let sp2 = runner.sample(&[s2]).expect("scroll program sample 2");
        assert!(sp2.source_values[0].1 > sp1.source_values[0].1);

        tree.commit_compositor_state(&CompositorSnapshot {
            target_ms: t2,
            samples: vec![s2],
            program_samples: Vec::new(),
            scroll_program_samples: vec![sp2.clone()],
        });
        assert!((tree.motion_value_get(paint_y).unwrap() - s2.value).abs() < 1e-3);
        assert!((tree.motion_value_get(nav_shift).unwrap() - sp2.binding_values[1]).abs() < 1e-3);

        // Non-compositable BorderRadius binding (bare node with no paint or clip layer) forces exact
        // scroll-node fallback instead of silent drop.
        let radius_binding = tree.bind_motion(nav_shift, header, AnimProp::BorderRadius)?;
        tree.record_layers()?;
        tree.clear_paint();
        let blocked_scene = tree.layer_tree();
        assert!(blocked_scene.scroll_programs.is_empty());
        assert_eq!(
            tree.compositor_eligibility(&blocked_scene.tracks, |_| false),
            Err(crate::scene::CompositorBlockReason::UnsupportedTrack {
                node: scroll.to_raw()
            })
        );
        tree.unbind_motion(radius_binding);
        Ok(())
    }
}

#[cfg(test)]
mod platform_conflicts {
    use crate::motion::{AnimProp, Easing, Tween};
    use crate::scene::CompositorBlockReason;
    use crate::text::MonoShaper;
    use crate::{Error, NodeId};

    use super::Tree;

    fn animate(tree: &mut Tree, node: NodeId, prop: AnimProp, to: f32) {
        tree.animate(
            node,
            prop,
            Box::new(Tween {
                from: 0.0,
                to,
                duration_ms: 300.0,
                easing: Easing::Linear,
            }),
        );
    }

    #[test]
    fn static_platform_view_allows_an_independent_scroll_and_keeps_its_layer() -> Result<(), Error>
    {
        let mut tree = Tree::new(MonoShaper::default());
        let root = tree.column(16.0)?;
        let view = tree.sized(80.0, 40.0)?;
        let scroll = tree.scroll()?;
        let content = tree.sized(80.0, 250.0)?;
        tree.set_size(scroll, 80.0, 60.0)?;
        tree.add_child(root, view)?;
        tree.add_child(root, scroll)?;
        tree.add_child(scroll, content)?;
        tree.set_platform_view(view, "native")?;
        tree.layout()?;
        animate(&mut tree, scroll, AnimProp::ScrollY, 80.0);
        tree.record_layers()?;
        tree.clear_paint();
        let scene = tree.layer_tree();
        assert_eq!(
            tree.compositor_eligibility(&scene.tracks, |_| false),
            Ok(())
        );
        assert_eq!(scene.tracks.len(), 1);
        assert_eq!(tree.platform_views()[0].node, view);

        tree.observe_rect(content)?;
        assert_eq!(
            tree.compositor_eligibility(&scene.tracks, |_| false),
            Err(CompositorBlockReason::GeometryObserver {
                node: content.to_raw()
            }),
        );
        Ok(())
    }

    #[test]
    fn clipped_or_moving_native_views_still_block() -> Result<(), Error> {
        let mut tree = Tree::new(MonoShaper::default());
        let scroll = tree.scroll()?;
        tree.set_size(scroll, 80.0, 60.0)?;
        let content = tree.column(0.0)?;
        tree.add_child(scroll, content)?;
        let spacer = tree.sized(80.0, 120.0)?;
        let view = tree.sized(80.0, 40.0)?;
        tree.add_child(content, spacer)?;
        tree.add_child(content, view)?;
        tree.set_platform_view(view, "native")?;
        tree.layout()?;
        assert!(tree.platform_views().is_empty());
        animate(&mut tree, scroll, AnimProp::ScrollY, 100.0);
        assert_eq!(
            super::CompositorCtx::from_tree(&tree).platform_view_conflict(),
            Some((view, scroll))
        );
        tree.motion.motions.clear();
        animate(&mut tree, view, AnimProp::TranslateY, -100.0);
        assert_eq!(
            super::CompositorCtx::from_tree(&tree).platform_view_conflict(),
            Some((view, view))
        );
        Ok(())
    }

    #[test]
    fn geometry_observer_on_a_linked_sibling_blocks_scroll_compositing() -> Result<(), Error> {
        use crate::scene::{ScrollCurve, ScrollSource, ScrollTargetProp};

        let mut tree = Tree::new(MonoShaper::default());
        let root = tree.column(0.0)?;
        let scroll = tree.scroll()?;
        let content = tree.sized(90.0, 200.0)?;
        let linked = tree.sized(90.0, 40.0)?;
        tree.set_size(scroll, 90.0, 50.0)?;
        tree.add_child(root, scroll)?;
        tree.add_child(scroll, content)?;
        tree.add_child(root, linked)?;
        tree.add_scroll_binding(
            scroll,
            ScrollSource::Y,
            linked,
            ScrollTargetProp::TranslateY,
            ScrollCurve::Linear {
                factor: 0.5,
                offset: 0.0,
                maximum: None,
            },
        )?;
        tree.layout()?;
        animate(&mut tree, scroll, AnimProp::ScrollY, 100.0);
        tree.observe_rect(linked)?;
        assert_eq!(
            tree.compositor_eligibility(&[], |_| false),
            Err(CompositorBlockReason::GeometryObserver {
                node: linked.to_raw()
            }),
        );
        Ok(())
    }

    #[test]
    fn independent_drawer_with_combined_tracks_blocks_when_overlap_is_possible() -> Result<(), Error>
    {
        let mut tree = Tree::new(MonoShaper::default());
        let root = tree.column(80.0)?;
        let view = tree.sized(40.0, 20.0)?;
        let drawer = tree.sized(40.0, 20.0)?;
        tree.add_child(root, view)?;
        tree.add_child(root, drawer)?;
        tree.set_platform_view(view, "native")?;
        tree.layout()?;
        animate(&mut tree, drawer, AnimProp::TranslateX, 60.0);
        animate(&mut tree, drawer, AnimProp::TranslateY, -100.0);
        assert_eq!(
            super::CompositorCtx::from_tree(&tree).platform_view_conflict(),
            Some((view, drawer))
        );
        Ok(())
    }

    #[test]
    fn color_animation_offloads_to_retained_rect_and_interpolates_transparent_endpoints()
    -> Result<(), Error> {
        use crate::scene::{CompositorProp, LayerKind};
        let mut tree = Tree::new(MonoShaper::default());
        let root = tree.column(0.0)?;
        let card = tree.sized(60.0, 40.0)?;
        tree.set_inline_style(
            card,
            Some(crate::style::StylePatch::parse([(
                "backgroundColor",
                crate::style::StyleValue::Str("#f00"),
            )])?),
        )?;
        tree.add_child(root, card)?;
        tree.layout()?;
        tree.record_layers()?;

        let _track = tree.animate_color(
            card,
            AnimProp::BackgroundColor,
            [255, 0, 0, 255],
            [0, 255, 0, 0],
            100.0,
            Easing::Linear,
            0.0,
        )?;
        tree.record_layers()?;
        let snapshot = tree.layer_tree();
        assert_eq!(snapshot.tracks.len(), 1);
        assert_eq!(snapshot.tracks[0].prop, CompositorProp::BackgroundColor);
        let sample = snapshot.tracks[0].sample(50.0).expect("mid sample");
        assert!((sample.value - 0.5).abs() < 1e-4);
        let sampled_layers =
            crate::scene::compositor_layer_samples(&snapshot.layers, &snapshot.tracks, &[sample])
                .expect("paint slot sample");
        let mid = sampled_layers
            .values()
            .find_map(|layer| match layer.kind {
                LayerKind::Paint(slot) => Some(slot.color),
                _ => None,
            })
            .expect("sampled RetainedRect color");
        assert!(mid[3] > 100 && mid[3] < 160, "mid alpha {mid:?}");
        Ok(())
    }

    #[test]
    fn clipped_parent_promotes_when_child_has_motion_graph_binding() -> Result<(), Error> {
        use crate::scene::LayerKind;
        let mut tree = Tree::new(MonoShaper::default());
        let root = tree.column(0.0)?;
        let clip_box = tree.sized(120.0, 20.0)?;
        let fill = tree.sized(120.0, 20.0)?;
        tree.set_inline_style(
            clip_box,
            Some(crate::style::StylePatch::parse([
                ("overflow", crate::style::StyleValue::Str("hidden")),
                ("backgroundColor", crate::style::StyleValue::Str("#ffffff")),
            ])?),
        )?;
        tree.set_inline_style(
            fill,
            Some(crate::style::StylePatch::parse([(
                "backgroundColor",
                crate::style::StyleValue::Str("#3b82f6"),
            )])?),
        )?;
        tree.add_child(root, clip_box)?;
        tree.add_child(clip_box, fill)?;
        tree.layout()?;

        // First record caches clip_box as a settled clip (flat subtree).
        tree.record_layers()?;

        // Attaching a MotionGraph transform binding to the child must invalidate
        // clip_box's cached subtree_layers and promote it to a Clip layer so the
        // child's transform layer does not split a settled clip run.
        let mv = tree.create_motion_value(0.5);
        let binding = tree.bind_motion(mv, fill, AnimProp::ScaleX)?;
        tree.record_layers()?;
        assert!(
            tree.layer_tree()
                .layers
                .iter()
                .any(|layer| matches!(layer.kind, LayerKind::Clip { .. })),
            "clip parent must promote to LayerKind::Clip for motion-bound child",
        );

        tree.unbind_motion(binding);
        tree.record_layers()?;
        Ok(())
    }

    #[test]
    fn drag_region_conflict_blocks_only_overlapping_interactive_scroll() -> Result<(), Error> {
        let mut tree = Tree::new(MonoShaper::default());
        tree.set_window_drag_regions_enabled(true);
        tree.set_viewport(0.0, 0.0, 800.0, 600.0)?;
        tree.set_titlebar_area(crate::Rect {
            x: 70.0,
            y: 0.0,
            w: 730.0,
            h: 32.0,
        })?;
        let root = tree.column(0.0)?;
        let header = tree.sized(800.0, 44.0)?;
        let scroll = tree.scroll()?;
        tree.set_size(scroll, 800.0, 500.0)?;
        let content = tree.column(0.0)?;
        let btn = tree.sized(120.0, 40.0)?;
        tree.set_event_listener(
            btn,
            crate::input::EventKind::Click,
            crate::input::EventPhase::Bubble,
            true,
        )?;
        let filler = tree.sized(800.0, 900.0)?;
        tree.add_child(root, header)?;
        tree.add_child(root, scroll)?;
        tree.add_child(scroll, content)?;
        tree.add_child(content, btn)?;
        tree.add_child(content, filler)?;
        tree.layout()?;

        // Scroll container starts at y=44 (below titlebar y=0..32): compositor-only stays eligible.
        animate(&mut tree, scroll, AnimProp::ScrollY, 120.0);
        tree.record_layers()?;
        tree.clear_paint();
        let scene = tree.layer_tree();
        assert_eq!(
            tree.compositor_eligibility(&scene.tracks, |_| false),
            Ok(())
        );
        tree.motion.motions.clear();

        // Remove header so scroll starts at y=0 and overlaps the titlebar with an interactive button.
        tree.remove(root, header)?;
        tree.layout()?;
        animate(&mut tree, scroll, AnimProp::ScrollY, 120.0);
        assert_eq!(
            super::CompositorCtx::from_tree(&tree).drag_region_conflict(),
            Some(scroll)
        );
        Ok(())
    }

    #[test]
    fn style_flush_preserves_bind_motion_and_derived_retire_does_not_block_compositing()
    -> Result<(), Error> {
        use crate::motion::{DerivedOp, Easing, StartPolicy, TimelineSpec};

        let mut tree = Tree::new(MonoShaper::default());
        tree.set_viewport(0.0, 0.0, 400.0, 400.0)?;
        let root = tree.column(0.0)?;
        let card = tree.sized(100.0, 100.0)?;
        let scroll = tree.scroll()?;
        tree.set_size(scroll, 200.0, 200.0)?;
        let filler = tree.sized(200.0, 600.0)?;
        tree.add_child(root, card)?;
        tree.add_child(root, scroll)?;
        tree.add_child(scroll, filler)?;
        tree.layout()?;

        // 1. Style flush preserves channels driven by bind_motion.
        let src = tree.create_motion_value(42.0);
        let derived = tree
            .create_derived_value(DerivedOp::AddConst(src, 8.0))
            .expect("derived");
        tree.bind_motion(derived, card, AnimProp::TranslateX)?;
        assert!((tree.read_motion_prop(card, AnimProp::TranslateX) - 50.0).abs() < 1e-4);

        tree.set_inline_style(
            card,
            Some(crate::style::StylePatch::parse([(
                "transform",
                crate::style::StyleValue::Str("translateX(0)"),
            )])?),
        )?;
        tree.layout()?;
        assert!((tree.read_motion_prop(card, AnimProp::TranslateX) - 50.0).abs() < 1e-4);

        // 2. Active timeline driving a derived binding on `card` retires transitively when `card`
        // is discarded, leaving an unrelated compositor scroll completely eligible.
        let spec = TimelineSpec::Timing {
            target: src,
            from: Some(0.0),
            to: 100.0,
            duration_ms: 200.0,
            easing: Easing::Linear,
        };
        let tl_id = tree.play_timeline(spec, StartPolicy::AbsoluteTime, None, vec![], vec![]);
        tree.remove(root, card)?;
        let _ = tree.discard_detached();
        let ended = tree.take_timeline_end_events();
        assert_eq!(ended.len(), 1);
        assert_eq!(ended[0].id, tl_id);
        assert_eq!(
            ended[0].reason,
            crate::motion::MotionEndReason::TargetRemoved
        );
        assert_eq!(tree.active_timeline_count(), 0);

        // 3. A pure-script timeline with zero live node bindings never poisons unrelated scrolls.
        let script_val = tree.create_motion_value(0.0);
        tree.play_timeline(
            TimelineSpec::Timing {
                target: script_val,
                from: Some(0.0),
                to: 100.0,
                duration_ms: 200.0,
                easing: Easing::Linear,
            },
            StartPolicy::AbsoluteTime,
            None,
            vec![],
            vec![],
        );
        animate(&mut tree, scroll, AnimProp::ScrollY, 120.0);
        tree.layout()?;
        tree.record_layers()?;
        tree.clear_paint();
        let scene = tree.layer_tree();
        assert_eq!(
            tree.compositor_eligibility(&scene.tracks, |_| false),
            Ok(())
        );
        Ok(())
    }

    #[test]
    fn detach_cancels_active_motion_so_detached_subtree_does_not_block_compositing()
    -> Result<(), Error> {
        let mut tree = Tree::new(MonoShaper::default());
        tree.set_viewport(0.0, 0.0, 400.0, 400.0)?;
        let root = tree.column(0.0)?;
        let child = tree.sized(50.0, 50.0)?;
        tree.add_child(root, child)?;
        tree.layout()?;

        animate(&mut tree, child, AnimProp::TranslateX, 100.0);
        assert_eq!(tree.motion.motions.len(), 1);
        let _ = tree.detach(root, child)?;
        assert!(tree.motion.motions.is_empty());
        Ok(())
    }

    #[test]
    fn observation_mask_matrix_across_geometry_impacts_and_take_rect_changes() -> Result<(), Error>
    {
        use crate::motion::{Easing, StartPolicy, TimelineSpec};
        use crate::scene::{ScrollCurve, ScrollSource, ScrollTargetProp};
        use crate::tree::{BoundsLink, BoundsLinkMode, Constraint, ObservationMask};

        let mut tree = Tree::new(MonoShaper::default());
        tree.set_viewport(0.0, 0.0, 320.0, 480.0)?;
        let root = tree.column(0.0)?;
        let scroll = tree.scroll()?;
        tree.set_size(scroll, 320.0, 200.0)?;
        let inner = tree.column(0.0)?;
        let child = tree.sized(120.0, 60.0)?;
        let filler = tree.sized(320.0, 600.0)?;
        let sibling = tree.sized(100.0, 50.0)?;
        tree.add_child(root, scroll)?;
        tree.add_child(scroll, inner)?;
        tree.add_child(inner, child)?;
        tree.add_child(inner, filler)?;
        tree.add_child(root, sibling)?;
        tree.layout()?;

        // 1. Opacity (GeometryImpact::None) NEVER blocks even FULL_LAYOUT on self or descendants.
        tree.set_transition_snapshot(scroll, true)?;
        tree.set_rect_observation(child, ObservationMask::FULL_LAYOUT)?;
        tree.set_rect_observation(scroll, ObservationMask::FULL_LAYOUT)?;
        animate(&mut tree, scroll, AnimProp::Opacity, 0.5);
        tree.record_layers()?;
        tree.clear_paint();
        let scene = tree.layer_tree();
        assert_eq!(
            tree.compositor_eligibility(&scene.tracks, |_| false),
            Ok(())
        );
        tree.motion.motions.clear();
        tree.set_transition_snapshot(scroll, false)?;

        // MotionGraph Opacity timeline also never blocks FULL_LAYOUT.
        let op_mv = tree.create_motion_value(1.0);
        let op_bind = tree.bind_motion(op_mv, scroll, AnimProp::Opacity)?;
        let op_tl = tree.play_timeline(
            TimelineSpec::Timing {
                target: op_mv,
                from: Some(1.0),
                to: 0.2,
                duration_ms: 200.0,
                easing: Easing::Linear,
            },
            StartPolicy::AbsoluteTime,
            None,
            vec![],
            vec![],
        );
        tree.record_layers()?;
        tree.clear_paint();
        assert_eq!(
            tree.compositor_eligibility(&tree.layer_tree().tracks, |_| false),
            Ok(())
        );
        tree.stop_timeline(op_tl);
        tree.unbind_motion(op_bind);

        // 2. ScrollY / OverscrollY (GeometryImpact::ScrollOffset):
        //    - FULL_LAYOUT / SCENE_RECT on the scroll container itself does NOT block!
        //    - LAYOUT_SIZE / LOCAL_RECT / CONTENT_SIZE on strict descendants do NOT block!
        //    - SCENE_RECT / FULL_LAYOUT on a strict descendant DOES block!
        tree.unobserve_rect(child);
        for scroll_prop in [AnimProp::ScrollY, AnimProp::OverscrollY] {
            tree.set_rect_observation(scroll, ObservationMask::FULL_LAYOUT)?;
            for non_scene_mask in [
                ObservationMask::LAYOUT_SIZE,
                ObservationMask::LOCAL_RECT,
                ObservationMask::CONTENT_SIZE,
                ObservationMask::LAYOUT_SIZE
                    | ObservationMask::LOCAL_RECT
                    | ObservationMask::CONTENT_SIZE,
            ] {
                tree.set_rect_observation(child, non_scene_mask)?;
                tree.motion.motions.clear();
                if scroll_prop == AnimProp::OverscrollY {
                    tree.animate(
                        scroll,
                        scroll_prop,
                        Box::new(crate::motion::Spring {
                            x0: -20.0,
                            v0: 0.0,
                            target: 0.0,
                            stiffness: 300.0,
                            damping: 30.0,
                            threshold: crate::motion::RestThreshold::SCROLL,
                        }),
                    );
                } else {
                    animate(&mut tree, scroll, scroll_prop, 120.0);
                }
                tree.record_layers()?;
                tree.clear_paint();
                let scene = tree.layer_tree();
                assert_eq!(
                    tree.compositor_eligibility(&scene.tracks, |_| false),
                    Ok(()),
                    "scroll_prop={scroll_prop:?} mask={non_scene_mask:?} must stay compositor-eligible"
                );
            }

            // Adding SCENE_RECT on strict descendant MUST block with child's NodeId.
            tree.set_rect_observation(child, ObservationMask::SCENE_RECT)?;
            assert_eq!(
                tree.compositor_eligibility(&tree.layer_tree().tracks, |_| false),
                Err(CompositorBlockReason::GeometryObserver {
                    node: child.to_raw(),
                }),
                "scroll_prop={scroll_prop:?} must block on descendant SCENE_RECT"
            );
            tree.unobserve_rect(child);
        }
        tree.motion.motions.clear();
        tree.unobserve_rect(scroll);

        // 3. TranslateX / Scale (GeometryImpact::SceneTransform):
        //    - LAYOUT_SIZE / LOCAL_RECT / CONTENT_SIZE on self or descendant do NOT block!
        //    - SCENE_RECT on self or descendant DOES block!
        tree.set_transition_snapshot(sibling, true)?;
        for transform_prop in [AnimProp::TranslateX, AnimProp::Scale] {
            for non_scene_mask in [
                ObservationMask::LAYOUT_SIZE,
                ObservationMask::LOCAL_RECT,
                ObservationMask::CONTENT_SIZE,
            ] {
                tree.set_rect_observation(sibling, non_scene_mask)?;
                tree.motion.motions.clear();
                animate(&mut tree, sibling, transform_prop, 1.5);
                tree.record_layers()?;
                tree.clear_paint();
                assert_eq!(
                    tree.compositor_eligibility(&tree.layer_tree().tracks, |_| false),
                    Ok(()),
                    "transform_prop={transform_prop:?} mask={non_scene_mask:?} must stay eligible"
                );
            }
            tree.set_rect_observation(sibling, ObservationMask::SCENE_RECT)?;
            assert_eq!(
                tree.compositor_eligibility(&tree.layer_tree().tracks, |_| false),
                Err(CompositorBlockReason::GeometryObserver {
                    node: sibling.to_raw(),
                }),
            );
            tree.unobserve_rect(sibling);
        }
        tree.motion.motions.clear();
        tree.set_transition_snapshot(sibling, false)?;

        // 4. Legacy scroll_binding with Opacity (GeometryImpact::None) does NOT block FULL_LAYOUT on target.
        tree.add_scroll_binding(
            scroll,
            ScrollSource::Y,
            sibling,
            ScrollTargetProp::Opacity,
            ScrollCurve::Linear {
                factor: 0.01,
                offset: 0.0,
                maximum: Some(1.0),
            },
        )?;
        tree.set_rect_observation(sibling, ObservationMask::FULL_LAYOUT)?;
        animate(&mut tree, scroll, AnimProp::ScrollY, 120.0);
        tree.record_layers()?;
        tree.clear_paint();
        assert_eq!(
            tree.compositor_eligibility(&tree.layer_tree().tracks, |_| false),
            Ok(())
        );
        tree.motion.motions.clear();
        tree.unobserve_rect(sibling);

        // 5. Rigid inner-scroll Constraint::Bounds does NOT block outer scroll or transform.
        let inner_tab = tree.sized(40.0, 20.0)?;
        let inner_marker = tree.sized(0.0, 0.0)?;
        tree.set_position(inner_marker, true)?;
        tree.add_child(inner, inner_tab)?;
        tree.add_child(inner, inner_marker)?;
        tree.set_constraint(
            inner_marker,
            Some(Constraint::Bounds(BoundsLink {
                target: inner_tab,
                space: inner,
                mode: BoundsLinkMode::MatchRect,
                animate: None,
            })),
        )?;
        tree.layout()?;
        animate(&mut tree, scroll, AnimProp::ScrollY, 100.0);
        tree.record_layers()?;
        tree.clear_paint();
        assert_eq!(
            tree.compositor_eligibility(&tree.layer_tree().tracks, |_| false),
            Ok(())
        );
        tree.motion.motions.clear();
        tree.set_constraint(inner_marker, None)?;

        // 6. take_rect_changes fast path: LAYOUT_SIZE observer fires once on initial layout,
        //    returns 0 notifications on pure scroll & transform frames, and fires again on resize.
        tree.set_rect_observation(child, ObservationMask::LAYOUT_SIZE)?;
        let initial = tree.take_rect_changes();
        assert_eq!(initial.len(), 1);
        assert_eq!(initial[0].0, child);
        assert_eq!(initial[0].1, ObservationMask::LAYOUT_SIZE);
        assert_eq!((initial[0].2.w, initial[0].2.h), (120.0, 60.0));
        assert_eq!((initial[0].2.scene_x, initial[0].2.scene_y), (0.0, 0.0));

        // Pure scroll and pure transform bump canvas_geometry_epoch, NOT layout_geometry_epoch.
        tree.set_scroll_offset(scroll, 0.0, 80.0)?;
        assert!(tree.take_rect_changes().is_empty());
        tree.set_transform(child, 25.0, 10.0, 0.0, 1.0)?;
        assert!(tree.take_rect_changes().is_empty());

        // Upgrading mask to FULL_LAYOUT delivers only the newly subscribed bits without spuriously
        // re-flagging LAYOUT_SIZE when size didn't change, and reports real scene coordinates.
        tree.set_rect_observation(child, ObservationMask::FULL_LAYOUT)?;
        let upgraded = tree.take_rect_changes();
        assert_eq!(upgraded.len(), 1);
        assert!(!upgraded[0].1.intersects(ObservationMask::LAYOUT_SIZE));
        assert!(upgraded[0].1.intersects(ObservationMask::SCENE_RECT));
        assert!((upgraded[0].2.scene_x - 25.0).abs() < 0.01);

        // Downgrading back to LAYOUT_SIZE restores observed_scene_count == 0 -> scroll stays empty.
        tree.set_rect_observation(child, ObservationMask::LAYOUT_SIZE)?;
        tree.set_scroll_offset(scroll, 0.0, 140.0)?;
        assert!(tree.take_rect_changes().is_empty());

        // Resizing child triggers LAYOUT_SIZE notification.
        tree.set_size(child, 150.0, 75.0)?;
        tree.layout()?;
        let resized = tree.take_rect_changes();
        assert_eq!(resized.len(), 1);
        assert_eq!(resized[0].1, ObservationMask::LAYOUT_SIZE);
        assert_eq!((resized[0].2.w, resized[0].2.h), (150.0, 75.0));

        // Retiring a SCENE_RECT observer cleanly decrements observed_scene_count.
        let ephemeral = tree.sized(20.0, 20.0)?;
        tree.add_child(root, ephemeral)?;
        tree.layout()?;
        tree.set_rect_observation(ephemeral, ObservationMask::SCENE_RECT)?;
        assert_eq!(tree.take_rect_changes().len(), 1);
        tree.remove(root, ephemeral)?;
        let _ = tree.discard_detached();
        tree.set_scroll_offset(scroll, 0.0, 180.0)?;
        assert!(tree.take_rect_changes().is_empty());
        Ok(())
    }

    #[test]
    fn compositor_border_radius_compiles_dual_clip_and_squircle_and_falls_back_safely()
    -> Result<(), Error> {
        use crate::motion::{Easing, StartPolicy, TimelineSpec};
        use crate::scene::{
            BoxShadow, ColorStop, CompositorProgramRunner, CompositorProp, Gradient, LayerKind,
            apply_compositor_programs,
        };

        // (a) Filled + clipped node emits dual Paint + Clip ProgramBindings and matches UI.
        let mut tree = Tree::new(MonoShaper::default());
        let root = tree.column(0.0)?;
        let card = tree.decorated([40, 80, 160, 255], 4.0)?;
        tree.set_size(card, 120.0, 80.0)?;
        tree.set_inline_style(
            card,
            Some(crate::style::StylePatch::parse([(
                "overflow",
                crate::style::StyleValue::Str("hidden"),
            )])?),
        )?;
        let child = tree.decorated([220, 220, 220, 255], 0.0)?;
        tree.set_size(child, 60.0, 40.0)?;
        tree.add_child(root, card)?;
        tree.add_child(card, child)?;
        tree.layout()?;

        let radius = tree.create_motion_value(4.0);
        tree.bind_motion(radius, card, AnimProp::BorderRadius)?;
        tree.tick_motions(0.0);
        tree.play_timeline(
            TimelineSpec::Timing {
                target: radius,
                from: Some(4.0),
                to: 24.0,
                duration_ms: 200.0,
                easing: Easing::Linear,
            },
            StartPolicy::AbsoluteTime,
            None,
            Vec::new(),
            Vec::new(),
        );
        tree.record_layers()?;
        tree.clear_paint();
        let scene = tree.layer_tree();
        assert_eq!(scene.programs.len(), 1);
        assert_eq!(scene.programs[0].bindings.len(), 2);
        assert!(
            scene.programs[0]
                .bindings
                .iter()
                .all(|b| b.prop == CompositorProp::BorderRadius)
        );
        assert_eq!(
            tree.compositor_eligibility(&scene.tracks, |_| false),
            Ok(())
        );

        let mut runner = CompositorProgramRunner::new(&scene.programs[0]);
        let sample = runner.sample(100.0).expect("mid-flight radius sample");
        assert!((sample.binding_values[0] - 14.0).abs() < 1e-3);
        let mut overrides = rustc_hash::FxHashMap::default();
        let mut uniforms = rustc_hash::FxHashMap::default();
        assert!(apply_compositor_programs(
            &scene.layers,
            &scene.programs,
            &[sample],
            &mut overrides,
            &mut uniforms,
        ));
        let mut saw_paint = false;
        let mut saw_clip = false;
        for layer in overrides.values() {
            match layer.kind {
                LayerKind::Paint(slot) => {
                    assert!((slot.radius - 14.0).abs() < 1e-3);
                    saw_paint = true;
                }
                LayerKind::Clip { corner_radius, .. } => {
                    assert!((corner_radius - 14.0).abs() < 1e-3);
                    saw_clip = true;
                }
                _ => panic!("unexpected layer kind: {:?}", layer.kind),
            }
        }
        assert!(saw_paint && saw_clip, "must update both Paint and Clip");

        // (b) Clip-only node (no fill/border) emits exactly one Clip binding and no Paint layer.
        let mut clip_tree = Tree::new(MonoShaper::default());
        let root = clip_tree.column(0.0)?;
        let clip_only = clip_tree.sized(100.0, 60.0)?;
        clip_tree.set_inline_style(
            clip_only,
            Some(crate::style::StylePatch::parse([(
                "overflow",
                crate::style::StyleValue::Str("hidden"),
            )])?),
        )?;
        let inner = clip_tree.decorated([10, 200, 10, 255], 0.0)?;
        clip_tree.set_size(inner, 80.0, 40.0)?;
        clip_tree.add_child(root, clip_only)?;
        clip_tree.add_child(clip_only, inner)?;
        clip_tree.layout()?;
        let r_clip = clip_tree.create_motion_value(0.0);
        clip_tree.bind_motion(r_clip, clip_only, AnimProp::BorderRadius)?;
        clip_tree.tick_motions(0.0);
        clip_tree.play_timeline(
            TimelineSpec::Timing {
                target: r_clip,
                from: Some(0.0),
                to: 20.0,
                duration_ms: 200.0,
                easing: Easing::Linear,
            },
            StartPolicy::AbsoluteTime,
            None,
            Vec::new(),
            Vec::new(),
        );
        clip_tree.record_layers()?;
        clip_tree.clear_paint();
        let clip_scene = clip_tree.layer_tree();
        assert_eq!(clip_scene.programs.len(), 1);
        assert_eq!(clip_scene.programs[0].bindings.len(), 1);
        assert!(matches!(
            clip_scene.layers[clip_scene.programs[0].bindings[0].layer.0 as usize].kind,
            LayerKind::Clip { .. }
        ));
        assert!(
            !clip_scene
                .layers
                .iter()
                .any(|l| matches!(l.kind, LayerKind::Paint(_))),
            "clip-only node must not arm a spurious Paint layer"
        );
        assert_eq!(
            clip_tree.compositor_eligibility(&clip_scene.tracks, |_| false),
            Ok(())
        );

        // (c) Continuous squircle (CornerClip + Paint.corners) preserves curve and updates radii.
        let mut sq_tree = Tree::new(MonoShaper::default());
        let root = sq_tree.column(0.0)?;
        let squircle = sq_tree.sized(120.0, 80.0)?;
        sq_tree.set_inline_style(
            squircle,
            Some(crate::style::StylePatch::parse([
                ("backgroundColor", crate::style::StyleValue::Str("#224488")),
                ("overflow", crate::style::StyleValue::Str("hidden")),
                ("borderCurve", crate::style::StyleValue::Str("continuous")),
                ("borderRadius", crate::style::StyleValue::Number(8.0)),
            ])?),
        )?;
        let sq_child = sq_tree.sized(50.0, 50.0)?;
        sq_tree.add_child(root, squircle)?;
        sq_tree.add_child(squircle, sq_child)?;
        sq_tree.layout()?;
        let r_sq = sq_tree.create_motion_value(8.0);
        sq_tree.bind_motion(r_sq, squircle, AnimProp::BorderRadius)?;
        sq_tree.tick_motions(0.0);
        sq_tree.play_timeline(
            TimelineSpec::Timing {
                target: r_sq,
                from: Some(8.0),
                to: 28.0,
                duration_ms: 200.0,
                easing: Easing::Linear,
            },
            StartPolicy::AbsoluteTime,
            None,
            Vec::new(),
            Vec::new(),
        );
        sq_tree.record_layers()?;
        sq_tree.clear_paint();
        let sq_scene = sq_tree.layer_tree();
        assert_eq!(sq_scene.programs.len(), 1);
        assert_eq!(sq_scene.programs[0].bindings.len(), 2);
        let sq_sample = sq_scene.programs[0].sample(100.0).expect("squircle sample");
        let mut sq_overrides = rustc_hash::FxHashMap::default();
        let mut sq_uniforms = rustc_hash::FxHashMap::default();
        assert!(apply_compositor_programs(
            &sq_scene.layers,
            &sq_scene.programs,
            &[sq_sample],
            &mut sq_overrides,
            &mut sq_uniforms,
        ));
        let mut saw_sq_paint = false;
        let mut saw_sq_clip = false;
        for layer in sq_overrides.values() {
            match layer.kind {
                LayerKind::Paint(slot) => {
                    assert!((slot.radius - 18.0).abs() < 1e-3);
                    let c = slot.corners.expect("squircle paint corners");
                    assert!((c.curve - 5.0).abs() < 1e-3);
                    assert!(c.radii.iter().all(|&v| (v - 18.0).abs() < 1e-3));
                    saw_sq_paint = true;
                }
                LayerKind::CornerClip { corners, .. } => {
                    assert!((corners.curve - 5.0).abs() < 1e-3);
                    assert!(corners.radii.iter().all(|&v| (v - 18.0).abs() < 1e-3));
                    saw_sq_clip = true;
                }
                _ => panic!("unexpected squircle layer kind: {:?}", layer.kind),
            }
        }
        assert!(saw_sq_paint && saw_sq_clip);

        // (d) Safe fallback on nodes with gradient, box-shadow, or outline.
        for kind in ["gradient", "shadow", "outline"] {
            let mut fb = Tree::new(MonoShaper::default());
            let root = fb.column(0.0)?;
            let box_node = fb.decorated([50, 50, 50, 255], 4.0)?;
            fb.set_size(box_node, 100.0, 60.0)?;
            match kind {
                "gradient" => {
                    fb.set_gradient(
                        box_node,
                        Some(Gradient::Linear {
                            start: [0.0, 0.0],
                            end: [1.0, 1.0],
                            stops: vec![
                                ColorStop::srgb(0.0, [255, 0, 0, 255]),
                                ColorStop::srgb(1.0, [0, 0, 255, 255]),
                            ],
                        }),
                    )?;
                }
                "shadow" => {
                    fb.set_box_shadows(
                        box_node,
                        vec![BoxShadow {
                            offset: [0.0, 4.0],
                            blur_sigma: 4.0,
                            spread: 0.0,
                            color: [0, 0, 0, 80],
                            inset: false,
                        }],
                    )?;
                }
                "outline" => {
                    fb.set_inline_style(
                        box_node,
                        Some(crate::style::StylePatch::parse([
                            ("outlineWidth", crate::style::StyleValue::Number(2.0)),
                            ("outlineColor", crate::style::StyleValue::Str("#ffffff")),
                        ])?),
                    )?;
                }
                _ => unreachable!(),
            }
            fb.add_child(root, box_node)?;
            fb.layout()?;
            let mv = fb.create_motion_value(4.0);
            fb.bind_motion(mv, box_node, AnimProp::BorderRadius)?;
            fb.tick_motions(0.0);
            fb.play_timeline(
                TimelineSpec::Timing {
                    target: mv,
                    from: Some(4.0),
                    to: 20.0,
                    duration_ms: 200.0,
                    easing: Easing::Linear,
                },
                StartPolicy::AbsoluteTime,
                None,
                Vec::new(),
                Vec::new(),
            );
            fb.record_layers()?;
            fb.clear_paint();
            let fb_scene = fb.layer_tree();
            assert!(
                fb_scene.programs.is_empty(),
                "{kind} node must fall back to UI thread"
            );
            assert!(
                matches!(
                    fb.compositor_eligibility(&fb_scene.tracks, |_| false),
                    Err(CompositorBlockReason::UnsupportedTrack { .. })
                ),
                "{kind} node must report UnsupportedTrack"
            );
        }
        Ok(())
    }
}
