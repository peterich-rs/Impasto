//! Picks motions whose source state can sleep until a compositor handoff.

use std::{collections::HashMap, sync::Arc};

use crate::motion::{AnimProp, MotionCurve};
use crate::scene::{
    Command, CompositorProp, CompositorSnapshot, CompositorTrack, CompositorTransform, LayerId,
    LayerKind, ScrollBinding, ScrollCurve, ScrollSource, ScrollTargetProp,
};

use super::node::PaintFlags;
use super::picture_id::child_picture_id;
use super::scroll::{ActiveMotion, BindingSource};
use super::{NodeId, Tree};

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
    pub(super) linked_effect: bool,
}

impl MotionLayers {
    pub(super) fn forces_layer(&self) -> bool {
        self.linked_transform || self.transition_opacity || self.linked_effect
    }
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
        for motion in &tree.motion.motions {
            let freeze = tree
                .get(motion.node)
                .is_some_and(|node| node.paint_flags().contains(PaintFlags::TRANSITION_SNAPSHOT));
            let layers = tree.scene.motion_layers.entry(motion.node).or_default();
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
                Some([0.0, 255.0]),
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
            AnimProp::BorderRadius | AnimProp::Color => return None,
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

    fn motion_targets(&self, motion: &ActiveMotion) -> impl Iterator<Item = (NodeId, bool)> + '_ {
        let node = motion.node;
        let prop = motion.prop;
        let scroll = matches!(
            prop,
            AnimProp::ScrollX | AnimProp::ScrollY | AnimProp::OverscrollX | AnimProp::OverscrollY
        );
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
            .map(|link| (link.node, false));
        let bindings = self
            .motion
            .scroll_bindings
            .iter()
            .filter_map(move |(&target, rules)| {
                let mut active = rules
                    .values()
                    .filter(|rule| {
                        matches!(
                            rule.source, BindingSource::Scroll { node: source, channel }
                                if source == node && Some(channel.prop()) == scroll_scene_prop(prop)
                        )
                    })
                    .peekable();
                active.peek()?;
                Some((
                    target,
                    active.all(|rule| rule.prop.scroll_channel().is_some()),
                ))
            });
        std::iter::once((node, scroll)).chain(list).chain(bindings)
    }

    pub(in crate::tree) fn observes_compositor_motion(&self, node: NodeId) -> bool {
        self.motion.motions.iter().any(|motion| {
            self.motion_targets(motion)
                .any(|(target, _)| self.store.nodes.contains(target, node))
        })
    }

    pub(in crate::tree) fn platform_view_conflict(&self) -> Option<(NodeId, NodeId)> {
        let root = self.store.root?;
        let graph_targets = self.motion.graph_engine.active_binding_nodes();
        if self.store.platform_views.is_empty()
            || (self.motion.motions.is_empty() && graph_targets.is_empty())
        {
            return None;
        }
        let mut order = HashMap::new();
        let mut views = Vec::new();
        let mut pending = vec![root];
        while let Some(id) = pending.pop() {
            order.insert(id, order.len());
            if self.store.platform_views.contains(&id) {
                views.push(id);
            }
            if let Some(children) = super::store::ordered_children(self.store, id, true) {
                pending.extend(children);
            } else if let Some(order) = self.store.list_child_order.get(&id) {
                pending.extend(order.iter().rev().copied());
            } else if let Some(node) = self.get(id) {
                let mut child = node.last_child();
                while let Some(id) = child {
                    pending.push(id);
                    child = self.get(id).and_then(|node| node.prev());
                }
            }
        }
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
        for view in views {
            let clip = self.hit_ctx().visible_scene_rect(view).ok();
            for &(target, scroll, source) in &targets {
                let Some(&rank) = order.get(&target) else {
                    continue;
                };
                if self.store.nodes.contains(target, view) {
                    return Some((view, source));
                }
                if rank <= order[&view] || clip.is_some_and(|rect| rect.w <= 0.0 || rect.h <= 0.0) {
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
            for (target, _) in self.motion_targets(motion) {
                if let Some(node) = self.constraints.geometry_observer_below(self.store, target) {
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
        for target in self.motion.graph_engine.active_binding_nodes() {
            if let Some(node) = self.constraints.geometry_observer_below(self.store, target) {
                return Err(CompositorBlockReason::GeometryObserver {
                    node: node.to_raw(),
                });
            }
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
        for (prop, to) in [(AnimProp::Opacity, 250.0), (AnimProp::TranslateY, 12.0)] {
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
            Some(style::StylePatch::parse([(
                "backgroundColor",
                style::StyleValue::Str("#f00"),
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
            Some(style::StylePatch::parse([
                ("overflow", style::StyleValue::Str("hidden")),
                ("backgroundColor", style::StyleValue::Str("#ffffff")),
            ])?),
        )?;
        tree.set_inline_style(
            fill,
            Some(style::StylePatch::parse([(
                "backgroundColor",
                style::StyleValue::Str("#3b82f6"),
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
            Some(style::StylePatch::parse([(
                "transform",
                style::StyleValue::Str("translateX(0)"),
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
}
