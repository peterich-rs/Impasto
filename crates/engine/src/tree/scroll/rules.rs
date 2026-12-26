use std::sync::Arc;

use super::motion_list::{BindingSource, MotionScrollEngine, NodeScrollBinding};
use crate::Error;
use crate::motion::AnimProp;
use crate::scene::{
    CompositorProp, ScrollCurve, ScrollSource, ScrollTargetProp, ScrollThreshold, ScrollValue,
};
use crate::tree::layout::LayoutEngine;
use crate::tree::node::TransformGeom;
use crate::tree::store::NodeStore;
use crate::tree::{NodeId, Tree};

pub(super) fn add_scroll_threshold(
    tree: &mut Tree,
    node: NodeId,
    rule: ScrollThreshold,
) -> Result<u32, Error> {
    tree.overscroll(node)?;
    if !rule.is_valid() {
        return Err(Error::BadNumber);
    }
    let id = tree.motion.insert_scroll_threshold(node, rule)?;
    tree.store.nodes.add_presence(
        node.index,
        crate::tree::node::NodePresenceFlags::HAS_SCROLL_RULE,
    );
    tree.paint_layer_value();
    Ok(id)
}

pub(super) fn remove_scroll_threshold(tree: &mut Tree, id: u32) {
    if tree.motion.remove_scroll_threshold(id) {
        tree.paint_layer_value();
    }
}

pub(in crate::tree) fn scroll_channel_from(
    store: &NodeStore,
    layout: &LayoutEngine,
    node: NodeId,
    source: ScrollSource,
) -> Option<(f32, f32)> {
    let geom = store.nodes.get(node)?.scroll_geom()?;
    let limits = super::physics::scroll_limits(store, layout, node);
    Some(match source {
        ScrollSource::X => (geom.offset_x, limits.0),
        ScrollSource::Y => (geom.offset_y, limits.1),
        ScrollSource::OverscrollX => (geom.overscroll_x, 0.0),
        ScrollSource::OverscrollY => (geom.overscroll_y, 0.0),
    })
}

pub(super) fn scroll_channel(
    tree: &Tree,
    node: NodeId,
    source: ScrollSource,
) -> Option<(f32, f32)> {
    scroll_channel_from(&tree.store, &tree.layout, node, source)
}

/// Initializes rules after layout and returns each edge once.
pub(super) fn update_scroll_thresholds(tree: &mut Tree) -> Vec<(u32, bool)> {
    let epoch = super::tick::scroll_driver_epoch(tree);
    if tree.motion.scroll_thresholds.is_empty() || tree.motion.scroll_threshold_epoch == Some(epoch)
    {
        return Vec::new();
    }
    tree.motion.scroll_threshold_epoch = Some(epoch);
    let mut changes = Vec::new();
    let mut rules = std::mem::take(&mut tree.motion.scroll_thresholds);
    rules.retain(|&id, state| {
        let Some((value, limit)) = scroll_channel(tree, state.node, state.rule.source) else {
            return false;
        };
        let active = state.rule.evaluate(value, limit, state.active);
        if state.active != Some(active) {
            state.active = Some(active);
            changes.push((id, active));
        }
        true
    });
    tree.motion.scroll_thresholds = rules;
    changes
}

pub(in crate::tree) fn scroll_threshold_range_from(
    store: &NodeStore,
    layout: &LayoutEngine,
    motion: &MotionScrollEngine,
    node: NodeId,
    prop: CompositorProp,
) -> Option<[f32; 2]> {
    let mut range: Option<[f32; 2]> = None;
    for state in motion.scroll_thresholds.values() {
        if state.node != node || state.rule.source.prop() != prop {
            continue;
        }
        let (Some(active), Some((_, limit))) = (
            state.active,
            scroll_channel_from(store, layout, node, state.rule.source),
        ) else {
            // The UI must initialize newly registered rules before installing tracks.
            return Some([0.0, 0.0]);
        };
        let [low, high] = state.rule.stable_range(limit, active);
        range = Some(range.map_or([low, high], |[a, b]| [low.max(a), high.min(b)]));
    }
    range
}

pub(super) fn add_scroll_binding(
    tree: &mut Tree,
    source: NodeId,
    channel: ScrollSource,
    target: NodeId,
    prop: ScrollTargetProp,
    curve: ScrollCurve,
) -> Result<u32, Error> {
    tree.overscroll(source)?;
    add_visual_binding(
        tree,
        BindingSource::Scroll {
            node: source,
            channel,
        },
        target,
        prop,
        curve,
    )
}

pub(super) fn bind_back_progress_opacity(
    tree: &mut Tree,
    target: NodeId,
    curve: crate::scene::PiecewiseMap,
) -> Result<u32, Error> {
    add_visual_binding(
        tree,
        BindingSource::BackProgress,
        target,
        ScrollTargetProp::Opacity,
        ScrollCurve::Scalar(curve),
    )
}

pub(super) fn set_back_progress(tree: &mut Tree, progress: f32) {
    if !progress.is_finite() {
        return;
    }
    let progress = progress.clamp(0.0, 1.0);
    if progress != tree.motion.back_progress {
        tree.motion.back_progress = progress;
        tree.paint_layer_value();
    }
}

pub(super) fn add_visual_binding(
    tree: &mut Tree,
    source: BindingSource,
    target: NodeId,
    prop: ScrollTargetProp,
    curve: ScrollCurve,
) -> Result<u32, Error> {
    tree.node(target)?;
    if !curve.is_valid()
        || matches!(curve, ScrollCurve::Color(_)) != (prop == ScrollTargetProp::BackgroundColor)
    {
        return Err(Error::BadNumber);
    }
    if let Some(channel) = prop.scroll_channel() {
        let BindingSource::Scroll { node: source, .. } = source else {
            return Err(Error::WrongKind);
        };
        tree.overscroll(target)?;
        let anim = match channel {
            ScrollSource::X => AnimProp::ScrollX,
            _ => AnimProp::ScrollY,
        };
        if !super::physics::axis_of(&tree.store, target).allows(anim)
            || source == target
            || tree
                .motion
                .scroll_bindings
                .get(&source)
                .is_some_and(|rules| {
                    rules
                        .values()
                        .any(|rule| rule.prop.scroll_channel().is_some())
                })
            || tree.motion.scroll_bindings.values().any(|rules| {
                rules
                    .values()
                    .any(|rule| rule.source.on_node(target) && rule.prop.scroll_channel().is_some())
            })
        {
            return Err(Error::WrongKind);
        }
    }
    // A channel has one owner. Uniform and axis-specific scale overlap.
    if tree
        .motion
        .scroll_bindings
        .get(&target)
        .is_some_and(|rules| {
            rules.values().any(|rule| {
                rule.prop == prop
                    || matches!(
                        (rule.prop, prop),
                        (
                            ScrollTargetProp::Scale,
                            ScrollTargetProp::ScaleX | ScrollTargetProp::ScaleY
                        ) | (
                            ScrollTargetProp::ScaleX | ScrollTargetProp::ScaleY,
                            ScrollTargetProp::Scale
                        )
                    )
            })
        })
    {
        return Err(Error::WrongKind);
    }
    tree.motion.next_scroll_rule = tree
        .motion
        .next_scroll_rule
        .checked_add(1)
        .ok_or(Error::BadNumber)?;
    let id = tree.motion.next_scroll_rule;
    tree.motion
        .scroll_bindings
        .entry(target)
        .or_default()
        .insert(
            id,
            NodeScrollBinding {
                source,
                prop,
                curve: Arc::new(curve),
            },
        );
    tree.motion.bump_rules_epoch();
    tree.store.nodes.add_presence(
        target.index,
        crate::tree::node::NodePresenceFlags::HAS_SCROLL_RULE,
    );
    if let BindingSource::Scroll {
        node: source_node, ..
    } = source
    {
        tree.store.nodes.add_presence(
            source_node.index,
            crate::tree::node::NodePresenceFlags::HAS_SCROLL_RULE,
        );
    }
    tree.repaint_ancestors(target);
    Ok(id)
}

pub(super) fn remove_scroll_binding(tree: &mut Tree, id: u32) {
    if let Some(target) = tree.motion.remove_scroll_binding(id) {
        tree.repaint_ancestors(target);
    }
}

pub(in crate::tree) fn forget_scroll_rules(tree: &mut Tree, node: NodeId) {
    for target in tree.motion.forget_scroll_rules(node) {
        tree.repaint_ancestors(target);
    }
}

fn binding_values_from<'a>(
    store: &'a NodeStore,
    layout: &'a LayoutEngine,
    motion: &'a MotionScrollEngine,
    target: NodeId,
) -> impl Iterator<Item = (ScrollTargetProp, ScrollValue)> + 'a {
    motion
        .scroll_bindings
        .get(&target)
        .into_iter()
        .flat_map(|rules| rules.values())
        .filter_map(move |rule| {
            let value = match rule.source {
                BindingSource::Scroll { node, channel } => {
                    scroll_channel_from(store, layout, node, channel)?.0
                }
                BindingSource::BackProgress => motion.back_progress,
            };
            Some((rule.prop, rule.prop.evaluate(&rule.curve, value)))
        })
}

pub(in crate::tree) fn binding_values(
    tree: &Tree,
    target: NodeId,
) -> impl Iterator<Item = (ScrollTargetProp, ScrollValue)> + '_ {
    binding_values_from(&tree.store, &tree.layout, &tree.motion, target)
}

pub(in crate::tree) fn effective_transform(
    store: &NodeStore,
    layout: &LayoutEngine,
    motion: &MotionScrollEngine,
    id: NodeId,
) -> Option<TransformGeom> {
    let geometry = store.nodes.get(id)?.transform();
    if !motion.scroll_bindings.contains_key(&id) {
        return Some(geometry);
    }
    let mut transform = geometry.compositor_transform(0.0, 0.0, 0.0, 0.0);
    for (prop, value) in binding_values_from(store, layout, motion, id) {
        if let ScrollValue::Scalar(value) = value {
            prop.apply_transform(&mut transform, value);
        }
    }
    Some(TransformGeom {
        translate_x: transform.translate[0],
        translate_y: transform.translate[1],
        rotate_rad: transform.rotate_rad,
        scale_x: transform.scale[0],
        scale_y: transform.scale[1],
        pivot: geometry.pivot,
        matrix4: geometry.matrix4,
        backface_hidden: geometry.backface_hidden,
        child_perspective: geometry.child_perspective,
    })
}

/// Reconcile linked offsets before list measurement or input sees the tree.
pub(super) fn sync_scroll_offsets(tree: &mut Tree) {
    let offsets: Vec<_> = tree
        .motion
        .scroll_bindings
        .keys()
        .flat_map(|&target| {
            binding_values(tree, target).filter_map(move |(prop, value)| {
                let channel = prop.scroll_channel()?;
                let ScrollValue::Scalar(value) = value else {
                    return None;
                };
                let anim = if channel == ScrollSource::X {
                    AnimProp::ScrollX
                } else {
                    AnimProp::ScrollY
                };
                Some((target, anim, value))
            })
        })
        .collect();
    for (target, prop, value) in offsets {
        crate::tree::layout::apply_motion(tree, target, prop, value, None);
    }
    crate::tree::motion_graph::sync_scroll_value_bindings(tree);
}

#[cfg(test)]
mod tests {

    use crate::motion::{AnimProp, Easing, Tween};
    use crate::scene::{CompositorProp, ScrollSource, ScrollThreshold};
    use crate::text::MonoShaper;

    use crate::tree::{Tree, compositor_motion::ListCompositorWindow};

    #[test]
    fn threshold_crossings_are_discrete_and_keep_their_state_inside_the_band()
    -> Result<(), crate::Error> {
        let mut tree = Tree::new(MonoShaper::default());
        tree.set_viewport(0.0, 0.0, 40.0, 40.0)?;
        let scroll = tree.scroll()?;
        let content = tree.sized(40.0, 1000.0)?;
        tree.set_max_size(scroll, 40.0, 40.0)?;
        tree.add_child(scroll, content)?;
        tree.layout()?;
        let id = tree.add_scroll_threshold(
            scroll,
            ScrollThreshold {
                source: ScrollSource::Y,
                value: 300.0,
                from_end: false,
                hysteresis: 4.0,
            },
        )?;
        let end = tree.add_scroll_threshold(
            scroll,
            ScrollThreshold {
                source: ScrollSource::Y,
                value: -200.0,
                from_end: true,
                hysteresis: 0.0,
            },
        )?;
        assert_eq!(tree.update_scroll_thresholds(), [(id, false), (end, false)]);
        for (y, changes) in [
            (300.0, vec![]),
            (304.0, vec![(id, true)]),
            (303.0, vec![]),
            (296.0, vec![]),
            (295.0, vec![(id, false)]),
            (760.0, vec![(id, true), (end, true)]),
            (780.0, vec![]),
            (759.0, vec![(end, false)]),
        ] {
            tree.set_scroll_offset(scroll, 0.0, y)?;
            assert_eq!(tree.update_scroll_thresholds(), changes);
        }
        Ok(())
    }

    #[test]
    fn list_and_discrete_thresholds_both_limit_takeover() -> Result<(), crate::Error> {
        let mut tree = Tree::new(MonoShaper::default());
        tree.set_viewport(0.0, 0.0, 40.0, 40.0)?;
        let scroll = tree.scroll()?;
        let content = tree.sized(40.0, 700.0)?;
        tree.set_max_size(scroll, 40.0, 40.0)?;
        tree.add_child(scroll, content)?;
        tree.layout()?;
        tree.tick_motions(100.0);
        tree.set_scroll_offset(scroll, 0.0, 100.0)?;
        let id = tree.add_scroll_threshold(
            scroll,
            ScrollThreshold {
                source: ScrollSource::Y,
                value: 300.0,
                from_end: false,
                hysteresis: 0.0,
            },
        )?;
        tree.motion.list_compositor_windows.insert(
            scroll,
            Some(ListCompositorWindow {
                bounds: [70.0, 350.0],
                viewability_bounds: None,
                prefetch_edges: [None; 2],
                horizontal_thumb: None,
                vertical_thumb: None,
                sticky: None,
            }),
        );
        tree.animate(
            scroll,
            AnimProp::ScrollY,
            Box::new(Tween {
                from: 100.0,
                to: 500.0,
                duration_ms: 400.0,
                easing: Easing::Linear,
            }),
        );
        assert_eq!(tree.update_scroll_thresholds(), [(id, false)]);
        tree.record_layers()?;
        let installed = tree.layer_tree();
        let [track] = installed.tracks.as_ref() else {
            panic!("expected one scroll track")
        };
        assert_eq!(track.prop, CompositorProp::ScrollY);
        assert_eq!(track.sample(299.0).map(|sample| sample.value), Some(299.0));
        assert!(track.sample(300.0).is_none());
        tree.tick_motions(300.0);
        assert_eq!(tree.update_scroll_thresholds(), [(id, true)]);
        tree.record_layers()?;
        let installed = tree.layer_tree();
        let [track] = installed.tracks.as_ref() else {
            panic!("expected reinstalled track")
        };
        assert!(track.sample(301.0).is_some());
        assert!(track.sample(350.0).is_none());
        Ok(())
    }
}
