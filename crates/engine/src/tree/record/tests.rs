use crate::motion::ScrollAxis;
use crate::scene::{SceneChanges, ScrollCurve, ScrollSource, ScrollTargetProp};
use crate::text::MonoShaper;
use crate::tree::Tree;

#[test]
fn scroll_zero_blur_omits_flat_push_blur_but_preserves_compositor_layer_anchor()
-> Result<(), crate::Error> {
    let mut tree = Tree::new(MonoShaper::new());
    let viewport = tree.scroll_with(ScrollAxis::Vertical)?;
    tree.set_viewport(0.0, 0.0, 120.0, 80.0)?;
    tree.set_size(viewport, 120.0, 80.0)?;
    let content = tree.column(0.0)?;
    let card = tree.sized(120.0, 160.0)?;
    tree.set_class_str(card, "bg-blue-500")?;
    tree.add_child(viewport, content)?;
    tree.add_child(content, card)?;
    tree.add_scroll_binding(
        viewport,
        ScrollSource::Y,
        card,
        ScrollTargetProp::BlurSigma,
        ScrollCurve::Linear {
            factor: 0.1,
            offset: 0.0,
            maximum: Some(12.0),
        },
    )?;
    tree.layout()?;
    tree.record_layers()?;

    // Layer tree MUST preserve the zero-sigma Blur anchor so scroll-driven BlurSigma
    // compositor tracks can bind to `layers.blur`.
    let layer_tree = tree.layer_tree();
    assert!(
        layer_tree.layers.iter().any(|layer| matches!(
            layer.kind,
            crate::scene::LayerKind::Blur { sigma, .. } if sigma == 0.0
        )),
        "push_effect_layers must retain zero-sigma Blur anchor for scroll BlurSigma bindings"
    );

    // Flat command stream MUST omit no-op PushBlur(0.0) and maintain exact push/pop balance.
    let draw_list = tree.record()?;
    let mut depth: isize = 0;
    for cmd in &draw_list.commands {
        assert!(
            !matches!(cmd, crate::scene::Command::PushBlur { sigma, .. } if !sigma.is_finite() || *sigma <= 0.0),
            "Tree::record() must not emit non-positive PushBlur: {cmd:?}"
        );
        if cmd.pushes_scope() {
            depth += 1;
        } else if matches!(cmd, crate::scene::Command::Pop) {
            depth -= 1;
            assert!(depth >= 0, "flat command stream popped below zero");
        }
    }
    assert_eq!(depth, 0, "flat command stream ended with unbalanced stack");
    Ok(())
}

#[test]
fn stale_retained_patch_references_fall_back_to_full_record_without_panicking()
-> Result<(), crate::Error> {
    let mut tree = Tree::new(MonoShaper::new());
    let root = tree.column(0.0)?;
    let box_node = tree.sized(60.0, 40.0)?;
    tree.set_class_str(box_node, "bg-red-500")?;
    tree.add_child(root, box_node)?;
    let stale_node = tree.sized(10.0, 10.0)?;
    tree.add_child(root, stale_node)?;
    tree.remove(root, stale_node)?;
    tree.set_viewport(0.0, 0.0, 120.0, 120.0)?;
    tree.layout()?;
    tree.record_layers()?;

    // 1. Stale NodeId in picture_patches triggers invalidation + full record fallback.
    tree.scene.retained.picture_patches.insert(stale_node);
    tree.scene.needs_paint = true;
    tree.record_layers()?;
    assert!(tree.layer_record_visits() > 0);
    tree.assert_full_scene_matches()?;

    // 2. Out-of-bounds LayerId in pending triggers invalidation + full record fallback.
    tree.scene.retained.pending.insert(
        crate::scene::LayerId(u32::MAX),
        crate::scene::LayerKind::Offset { x: 1.0, y: 2.0 },
    );
    tree.scene.needs_paint = true;
    tree.record_layers()?;
    assert!(tree.layer_record_visits() > 0);
    tree.assert_full_scene_matches()
}

#[test]
fn scroll_offset_only_moves_layers_and_refreshes_hidden_image_demand() -> Result<(), crate::Error> {
    let mut tree = Tree::new(MonoShaper::new());
    let viewport = tree.scroll_with(ScrollAxis::Vertical)?;
    tree.set_viewport(0.0, 0.0, 80.0, 40.0)?;
    tree.set_size(viewport, 80.0, 40.0)?;
    let content = tree.column(0.0)?;
    let layer = tree.opacity(128)?;
    let spacer = tree.sized(80.0, 100.0)?;
    let image = tree.image("hidden.png", 12.0, 12.0)?;
    tree.set_class_str(image, "opacity-0")?;
    tree.add_child(viewport, content)?;
    tree.add_child(content, layer)?;
    tree.add_child(layer, spacer)?;
    tree.add_child(content, image)?;
    tree.layout()?;
    tree.record_layers()?;
    let before = tree.layer_tree();
    assert!(before.hidden_image_demands.is_empty());

    tree.set_scroll_offset(viewport, 0.0, 80.0)?;
    tree.record_layers()?;
    let delta = tree.take_scene_delta().expect("scroll layer delta");
    assert_eq!(delta.changes, SceneChanges::LayerValues);
    assert_eq!(delta.inserted_or_changed.len(), 1);
    assert_eq!(delta.base_epoch, before.epoch);
    assert_eq!(tree.layer_record_visits(), 0);
    assert_eq!(
        tree.layer_tree().hidden_image_demands[0].source.as_ref(),
        "hidden.png"
    );
    tree.assert_full_scene_matches()
}

#[test]
fn scroll_with_cached_content_or_a_scroll_binding_rebuilds_scene() -> Result<(), crate::Error> {
    let mut tree = Tree::new(MonoShaper::new());
    let viewport = tree.scroll_with(ScrollAxis::Vertical)?;
    tree.set_viewport(0.0, 0.0, 80.0, 40.0)?;
    tree.set_size(viewport, 80.0, 40.0)?;
    let content = tree.sized(80.0, 100.0)?;
    tree.set_class_str(content, "bg-blue-500")?;
    tree.add_child(viewport, content)?;
    tree.layout()?;
    tree.record_layers()?;
    tree.set_scroll_offset(viewport, 0.0, 10.0)?;
    tree.record_layers()?;
    assert!(tree.layer_record_visits() > 0);
    tree.assert_full_scene_matches()?;

    tree.add_scroll_binding(
        viewport,
        ScrollSource::Y,
        content,
        ScrollTargetProp::TranslateY,
        ScrollCurve::Linear {
            factor: -0.5,
            offset: 0.0,
            maximum: None,
        },
    )?;
    tree.record_layers()?;
    let before = tree.layer_tree();
    tree.set_scroll_offset(viewport, 0.0, 20.0)?;
    tree.record_layers()?;
    assert!(tree.layer_record_visits() > 0);
    let after = tree.layer_tree();
    assert!(
        before
            .layers
            .iter()
            .zip(&after.layers)
            .any(|(before, after)| {
                matches!(after.kind, crate::scene::LayerKind::Transform { .. })
                    && before.kind != after.kind
            })
    );
    tree.assert_full_scene_matches()
}

#[test]
fn changed_picture_owner_records_only_its_own_commands() -> Result<(), crate::Error> {
    let mut tree = Tree::new(MonoShaper::new());
    let root = tree.stack()?;
    let first = tree.text("first", 16.0, [0, 0, 0, 255])?;
    let second = tree.text("second", 16.0, [0, 0, 0, 255])?;
    for row in [first, second] {
        tree.add_child(root, row)?;
        tree.set_picture_owner(row, true)?;
    }
    tree.layout()?;
    tree.record_layers()?;
    tree.clear_paint();
    let before = tree.layer_tree();
    tree.set_color(second, [0, 0, 255, 255])?;
    tree.record_layers()?;
    let delta = tree.take_scene_delta().expect("picture delta");
    let SceneChanges::Pictures(updates) = delta.changes else {
        panic!("expected a picture replacement");
    };
    assert_eq!(updates.len(), 1);
    assert_eq!(delta.base_epoch, before.epoch);
    assert_eq!(tree.layer_record_visits(), 1);
    let after = tree.layer_tree();
    assert!(std::sync::Arc::ptr_eq(
        &before.pictures[0],
        &after.pictures[0]
    ));
    assert!(!std::sync::Arc::ptr_eq(
        &before.pictures[1],
        &after.pictures[1]
    ));

    let third = tree.text("third", 16.0, [0, 0, 0, 255])?;
    tree.add_child(root, third)?;
    tree.layout()?;
    tree.record_layers()?;
    let delta = tree.take_scene_delta().expect("topology delta");
    assert_eq!(delta.changes, SceneChanges::Topology);
    Ok(())
}

#[test]
fn same_size_text_replaces_only_its_standalone_picture() -> Result<(), crate::Error> {
    let mut tree = Tree::new(MonoShaper::new());
    tree.set_viewport(0.0, 0.0, 200.0, 80.0)?;
    let root = tree.column(0.0)?;
    let card = tree.decorated([10, 20, 30, 255], 4.0)?;
    let title = tree.text("One", 14.0, [255; 4])?;
    tree.add_child(card, title)?;
    tree.add_child(root, card)?;
    for _ in 0..20 {
        let sibling = tree.text("Sibling", 14.0, [255; 4])?;
        tree.add_child(root, sibling)?;
    }
    tree.layout()?;
    tree.record_layers()?;
    tree.set_color(card, [30, 20, 10, 255])?;
    tree.record_layers()?;
    let before = tree.layer_tree();
    let title_bounds = tree.rect(title)?;

    tree.set_text(title, "Two")?;
    tree.layout()?;
    tree.record_layers()?;
    let Some(delta) = tree.take_scene_delta() else {
        panic!("same-size text produced no scene change");
    };
    let SceneChanges::Pictures(pictures) = delta.changes else {
        panic!("same-size text must replace its picture");
    };
    assert_eq!(pictures.len(), 1);
    assert_eq!(delta.base_epoch, before.epoch);
    assert_eq!(tree.layer_record_visits(), 1);
    assert_eq!(tree.rect(title)?, title_bounds);
    tree.assert_full_scene_matches()?;

    tree.set_text(title, "Six")?;
    let inserted = tree.sized(24.0, 24.0)?;
    tree.add_child(root, inserted)?;
    tree.layout()?;
    tree.record_layers()?;
    assert!(tree.layer_record_visits() > 1);
    tree.assert_full_scene_matches()?;

    tree.set_text(title, "Text that wraps onto the next line")?;
    tree.layout()?;
    tree.record_layers()?;
    assert_ne!(tree.rect(title)?, title_bounds);
    assert!(tree.layer_record_visits() > 1);
    tree.assert_full_scene_matches()
}

#[test]
fn unrelated_node_fast_patches_while_compositor_track_active() -> Result<(), crate::Error> {
    use crate::motion::{AnimProp, Easing, Tween};

    let mut tree = Tree::new(MonoShaper::new());
    let root = tree.column(8.0)?;
    let animated = tree.sized(60.0, 40.0)?;
    tree.set_class_str(animated, "opacity-50")?;
    let sibling = tree.sized(60.0, 40.0)?;
    tree.set_class_str(sibling, "bg-red-500")?;
    tree.add_child(root, animated)?;
    tree.add_child(root, sibling)?;
    tree.layout()?;
    tree.animate(
        animated,
        AnimProp::Opacity,
        Box::new(Tween {
            from: 0.5,
            to: 1.0,
            duration_ms: 300.0,
            easing: Easing::Linear,
        }),
    );
    tree.record_layers()?;
    tree.set_color(sibling, [10, 20, 30, 255])?;
    tree.record_layers()?;
    let before = tree.layer_tree();
    assert!(!before.tracks.is_empty());

    tree.set_color(sibling, [0, 0, 255, 255])?;
    tree.record_layers()?;
    let delta = tree.take_scene_delta().expect("sibling fast patch delta");
    assert_eq!(delta.changes, SceneChanges::LayerValues);
    assert_eq!(tree.layer_record_visits(), 0);
    assert_eq!(delta.base_epoch, before.epoch);
    tree.assert_full_scene_matches()
}

#[test]
fn tracked_layer_and_binding_target_fall_back_to_full_record() -> Result<(), crate::Error> {
    use crate::motion::{AnimProp, Easing, Tween};
    use crate::tree::compositor_motion::{ListCompositorLink, ListCompositorWindow};

    let mut tree = Tree::new(MonoShaper::new());
    let root = tree.column(8.0)?;
    let animated = tree.sized(60.0, 40.0)?;
    tree.set_class_str(animated, "opacity-50")?;
    let scroll = tree.scroll_with(ScrollAxis::Vertical)?;
    tree.set_size(scroll, 80.0, 40.0)?;
    let content = tree.sized(80.0, 200.0)?;
    let thumb = tree.sized(6.0, 20.0)?;
    tree.add_child(root, animated)?;
    tree.add_child(root, scroll)?;
    tree.add_child(scroll, content)?;
    tree.add_child(root, thumb)?;
    tree.layout()?;
    tree.set_scroll_offset(scroll, 0.0, 10.0)?;
    tree.set_transform(thumb, 1.0, 0.0, 0.0, 1.0)?;

    tree.motion.list_compositor_windows.insert(
        scroll,
        Some(ListCompositorWindow {
            bounds: [0.0, 160.0],
            viewability_bounds: None,
            prefetch_edges: [None; 2],
            horizontal_thumb: None,
            vertical_thumb: Some(ListCompositorLink {
                node: thumb,
                factor: 0.25,
                offset: 0.0,
                maximum: Some(20.0),
            }),
            sticky: None,
        }),
    );
    tree.animate(
        animated,
        AnimProp::Opacity,
        Box::new(Tween {
            from: 0.5,
            to: 1.0,
            duration_ms: 300.0,
            easing: Easing::Linear,
        }),
    );
    tree.animate(
        scroll,
        AnimProp::ScrollY,
        Box::new(Tween {
            from: 10.0,
            to: 120.0,
            duration_ms: 400.0,
            easing: Easing::Linear,
        }),
    );
    tree.record_layers()?;
    let scene = tree.layer_tree();
    assert_eq!(scene.tracks.len(), 2);
    let binding_layer = scene
        .tracks
        .iter()
        .find_map(|track| track.scroll_bindings.first().map(|b| b.layer))
        .expect("list compositor thumb binding");
    assert!(tree.scene.retained.tracked_layers.contains(&binding_layer));

    // Mutating the node whose own layer is tracked must fall back to full rebuild.
    tree.set_alpha(animated, 190)?;
    tree.record_layers()?;
    assert!(tree.layer_record_visits() > 0);
    tree.assert_full_scene_matches()?;

    // Mutating the scroll_bindings target node must also fall back to full rebuild.
    tree.set_transform(thumb, 12.0, 0.0, 0.0, 1.0)?;
    tree.record_layers()?;
    assert!(tree.layer_record_visits() > 0);
    tree.assert_full_scene_matches()
}

#[test]
fn motion_value_set_uses_retained_patch_when_disjoint_from_active_programs()
-> Result<(), crate::Error> {
    use crate::motion::{AnimProp, DerivedOp, Easing, StartPolicy, TimelineSpec};

    let mut tree = Tree::new(MonoShaper::new());
    let root = tree.column(8.0)?;
    let static_bar = tree.decorated([20, 40, 60, 255], 4.0)?;
    tree.set_size(static_bar, 120.0, 24.0)?;
    let animated = tree.decorated([80, 120, 200, 255], 4.0)?;
    tree.set_size(animated, 60.0, 40.0)?;
    tree.add_child(root, static_bar)?;
    tree.add_child(root, animated)?;

    let bar_scale = tree.create_motion_value(0.25);
    tree.bind_motion(bar_scale, static_bar, AnimProp::ScaleX)?;

    let anim_x = tree.create_motion_value(0.0);
    let anim_scale = tree.create_motion_value(1.0);
    let coupled_scale = tree
        .create_derived_value(DerivedOp::Mul(anim_x, anim_scale))
        .expect("derived value");
    tree.bind_motion(coupled_scale, animated, AnimProp::TranslateX)?;

    tree.layout()?;
    tree.record_layers()?;

    // 1. With no active timelines, MotionValue.set() should fast-patch without full scene record.
    let before = tree.layer_tree();
    tree.motion_value_set(bar_scale, 0.6);
    tree.record_layers()?;
    let delta = tree
        .take_scene_delta()
        .expect("disjoint motion_value_set fast patch");
    assert_eq!(delta.changes, SceneChanges::LayerValues);
    assert_eq!(tree.layer_record_visits(), 0);
    assert_eq!(delta.base_epoch, before.epoch);
    tree.assert_full_scene_matches()?;

    // 2. With an active timeline on `animated`, setting unrelated `bar_scale` still fast-patches.
    let _timeline = tree.play_timeline(
        TimelineSpec::Timing {
            target: anim_x,
            from: Some(0.0),
            to: 100.0,
            duration_ms: 300.0,
            easing: Easing::Linear,
        },
        StartPolicy::AbsoluteTime,
        None,
        Vec::new(),
        Vec::new(),
    );
    tree.record_layers()?;
    let active_scene = tree.layer_tree();
    assert_eq!(active_scene.programs.len(), 1);

    tree.motion_value_set(bar_scale, 0.85);
    tree.record_layers()?;
    let delta = tree
        .take_scene_delta()
        .expect("disjoint motion_value_set during active program");
    assert_eq!(delta.changes, SceneChanges::LayerValues);
    assert_eq!(tree.layer_record_visits(), 0);
    assert_eq!(delta.base_epoch, active_scene.epoch);
    tree.assert_full_scene_matches()?;

    // 3. Setting an input coupled into the active timeline's derived subgraph marks programs stale.
    tree.motion_value_set(anim_scale, 2.0);
    tree.record_layers()?;
    assert!(tree.layer_record_visits() > 0);
    let updated_scene = tree.layer_tree();
    assert_eq!(updated_scene.programs.len(), 1);
    let sample = updated_scene.programs[0]
        .sample(150.0)
        .expect("sampled updated program");
    assert!((sample.binding_values[0] - 100.0).abs() < 1.0);
    tree.assert_full_scene_matches()
}

#[test]
fn interactive_drag_on_bind_motion_uses_layer_values_fast_patch() -> Result<(), crate::Error> {
    use crate::motion::AnimProp;

    let mut tree = Tree::new(MonoShaper::new());
    let root = tree.column(0.0)?;
    let card = tree.decorated([30, 60, 120, 255], 0.0)?;
    tree.set_size(card, 160.0, 120.0)?;
    tree.set_inline_style(
        card,
        Some(crate::style::StylePatch::parse([(
            "overflow",
            crate::style::StyleValue::Str("hidden"),
        )])?),
    )?;
    let inner = tree.decorated([200, 200, 200, 255], 0.0)?;
    tree.set_size(inner, 80.0, 40.0)?;
    tree.add_child(root, card)?;
    tree.add_child(card, inner)?;

    // Bind all four channels starting from identity / opaque / zero radius.
    let mv_y = tree.create_motion_value(0.0);
    let mv_scale = tree.create_motion_value(1.0);
    let mv_opacity = tree.create_motion_value(1.0);
    let mv_radius = tree.create_motion_value(0.0);
    tree.bind_motion(mv_y, card, AnimProp::TranslateY)?;
    tree.bind_motion(mv_scale, card, AnimProp::Scale)?;
    tree.bind_motion(mv_opacity, card, AnimProp::Opacity)?;
    tree.bind_motion(mv_radius, card, AnimProp::BorderRadius)?;

    tree.layout()?;
    tree.record_layers()?;
    let before = tree.layer_tree();

    // Interactive drag (no active motions or timelines) patches all four channels via LayerValues.
    tree.motion_value_set(mv_y, 24.0);
    tree.motion_value_set(mv_scale, 0.92);
    tree.motion_value_set(mv_opacity, 0.75);
    tree.motion_value_set(mv_radius, 18.0);
    tree.record_layers()?;
    let delta = tree
        .take_scene_delta()
        .expect("interactive drag fast patch delta");
    assert_eq!(delta.changes, SceneChanges::LayerValues);
    assert_eq!(tree.layer_record_visits(), 0);
    assert_eq!(tree.picture_writes(), 0);
    assert_eq!(delta.base_epoch, before.epoch);
    tree.assert_full_scene_matches()?;

    // Subsequent drag frame returning to identity/opaque also stays on LayerValues.
    tree.motion_value_set(mv_y, 0.0);
    tree.motion_value_set(mv_scale, 1.0);
    tree.motion_value_set(mv_opacity, 1.0);
    tree.motion_value_set(mv_radius, 0.0);
    tree.record_layers()?;
    let delta2 = tree.take_scene_delta().expect("return-to-rest fast patch");
    assert_eq!(delta2.changes, SceneChanges::LayerValues);
    assert_eq!(tree.layer_record_visits(), 0);
    tree.assert_full_scene_matches()
}

#[test]
fn scroll_program_constant_update_hot_swaps_preserving_diff_clamp_history()
-> Result<(), crate::Error> {
    use crate::motion::{AnimProp, DerivedOp, Extrapolate};
    use crate::scene::{CompositorScrollProgramRunner, ScrollValueSource};

    let mut tree = Tree::new(MonoShaper::new());
    tree.set_viewport(0.0, 0.0, 200.0, 200.0)?;
    let root = tree.column(0.0)?;
    let card = tree.decorated([60, 120, 200, 255], 0.0)?;
    tree.set_size(card, 160.0, 80.0)?;
    let header = tree.decorated([40, 40, 40, 255], 0.0)?;
    tree.set_size(header, 200.0, 40.0)?;
    let scroll = tree.scroll()?;
    tree.set_size(scroll, 200.0, 200.0)?;
    let body = tree.column(0.0)?;
    tree.set_size(body, 200.0, 800.0)?;
    let inner_cell = tree.opacity(220)?;
    tree.set_size(inner_cell, 200.0, 100.0)?;
    tree.add_child(body, inner_cell)?;
    tree.add_child(root, card)?;
    tree.add_child(root, header)?;
    tree.add_child(root, scroll)?;
    tree.add_child(scroll, body)?;
    tree.layout()?;

    let paint_y = tree.create_motion_value(0.0);
    let center = tree.create_motion_value(0.0);
    let relative = tree
        .create_derived_value(DerivedOp::Sub(paint_y, center))
        .expect("relative");
    let card_scale = tree
        .create_derived_value(DerivedOp::Interpolate {
            input: relative,
            input_range: vec![-100.0, 0.0, 100.0],
            output_range: vec![0.9, 1.0, 0.9],
            extrapolate_left: Extrapolate::Clamp,
            extrapolate_right: Extrapolate::Clamp,
        })
        .expect("card_scale");
    let nav_shift = tree
        .create_derived_value(DerivedOp::DiffClamp {
            input: paint_y,
            min: 0.0,
            max: 40.0,
            state: 0.0,
            last_input: None,
        })
        .expect("nav_shift");

    tree.bind_scroll_value(scroll, ScrollValueSource::PaintY, paint_y)?;
    tree.bind_motion(card_scale, card, AnimProp::Scale)?;
    tree.bind_motion(nav_shift, header, AnimProp::TranslateY)?;

    // 1. During interactive drag (no fling), scroll + constant update uses LayerValues.
    tree.record_layers()?;
    tree.set_scroll_offset(scroll, 0.0, 20.0)?;
    tree.motion_value_set(center, 20.0);
    tree.record_layers()?;
    let drag_delta = tree.take_scene_delta().expect("drag fast patch");
    assert_eq!(drag_delta.changes, SceneChanges::LayerValues);
    assert_eq!(tree.layer_record_visits(), 0);

    // 2. During an active fling, updating constant `center` recompiles the scroll program
    //    without bumping `topology_version` so Raster hot-swaps and preserves DiffClamp history.
    tree.tick_motions(0.0);
    tree.set_scroll_offset(scroll, 0.0, 40.0)?;
    tree.arm_fling(scroll, 0.0, -1.5)?;
    tree.record_layers()?;
    let scene1 = tree.layer_tree();
    assert_eq!(scene1.tracks.len(), 1);
    assert_eq!(scene1.scroll_programs.len(), 1);
    let sp1 = &scene1.scroll_programs[0];

    let mut runner1 = CompositorScrollProgramRunner::new(sp1);
    let s1 = scene1.tracks[0].sample(16.0).expect("sample 1");
    let _ = runner1.sample(&[s1]).expect("sp sample 1");
    let s2 = scene1.tracks[0].sample(32.0).expect("sample 2");
    let out2 = runner1.sample(&[s2]).expect("sp sample 2");
    let accumulated = out2.diff_clamp_states[0].1;
    assert!(
        accumulated > 0.0,
        "DiffClamp should accumulate positive scroll delta: {accumulated}"
    );

    // Simulate recycled list cell updating its center constant while fling continues.
    tree.motion_value_set(center, 200.0);
    tree.record_layers()?;
    let scene2 = tree.layer_tree();
    assert_eq!(scene2.scroll_programs.len(), 1);
    let sp2 = &scene2.scroll_programs[0];
    assert_eq!(sp2.id, sp1.id);
    assert_eq!(
        sp2.topology_version, sp1.topology_version,
        "scalar constant update must keep scroll topology_version stable for hot-swap"
    );

    let mut runner2 = runner1.transfer_history_to(sp2);
    assert_eq!(
        runner2.diff_clamp_states(),
        runner1.diff_clamp_states(),
        "transfer_history_to must preserve DiffClamp state across constant hot-swap"
    );
    let s3 = scene2.tracks[0].sample(48.0).expect("sample 3");
    let out3 = runner2.sample(&[s3]).expect("sp sample 3");
    assert!(out3.diff_clamp_states[0].1 >= accumulated);
    // Relative to new center=200.0, s3 (~100) is ~-100 -> scale clamped near 0.9.
    assert!(
        out3.binding_values[0] < 0.96,
        "updated center constant must take effect in hot-swapped program: {}",
        out3.binding_values[0]
    );
    Ok(())
}

#[test]
fn platform_view_allows_unrelated_fast_patch_but_blocks_ancestor_clip_or_transform()
-> Result<(), crate::Error> {
    let mut tree = Tree::new(MonoShaper::new());
    let root = tree.column(8.0)?;
    let container = tree.decorated([20, 40, 60, 255], 4.0)?;
    tree.set_class_str(container, "overflow-hidden")?;
    tree.set_size(container, 80.0, 40.0)?;
    let view = tree.sized(60.0, 20.0)?;
    let sibling = tree.sized(80.0, 40.0)?;
    tree.set_class_str(sibling, "bg-red-500")?;
    tree.add_child(root, container)?;
    tree.add_child(container, view)?;
    tree.add_child(root, sibling)?;
    tree.set_platform_view(view, "native")?;
    tree.layout()?;
    tree.record_layers()?;
    tree.set_color(sibling, [10, 20, 30, 255])?;
    tree.record_layers()?;

    // Unrelated sibling uses fast patch despite the PlatformView elsewhere in the tree.
    tree.set_color(sibling, [0, 255, 0, 255])?;
    tree.record_layers()?;
    let delta = tree.take_scene_delta().expect("sibling fast patch delta");
    assert_eq!(delta.changes, SceneChanges::LayerValues);
    assert_eq!(tree.layer_record_visits(), 0);
    tree.assert_full_scene_matches()?;

    // Ancestor clip-radius change containing the PlatformView must fall back to full rebuild.
    tree.set_radius(container, 12.0)?;
    tree.record_layers()?;
    assert!(tree.layer_record_visits() > 0);
    tree.assert_full_scene_matches()?;

    // Ancestor transform change containing the PlatformView must fall back to full rebuild.
    tree.set_transform(container, 10.0, 0.0, 0.0, 1.0)?;
    tree.record_layers()?;
    assert!(tree.layer_record_visits() > 0);
    tree.set_transform(container, 20.0, 0.0, 0.0, 1.0)?;
    tree.record_layers()?;
    assert!(tree.layer_record_visits() > 0);
    tree.assert_full_scene_matches()
}

#[test]
fn removing_motion_mid_frame_invalidates_pending_patch_and_rebuilds_tracks()
-> Result<(), crate::Error> {
    use crate::motion::{AnimProp, Easing, Tween};

    let mut tree = Tree::new(MonoShaper::new());
    let root = tree.column(8.0)?;
    let scroll = tree.scroll_with(ScrollAxis::Vertical)?;
    tree.set_size(scroll, 80.0, 40.0)?;
    let content = tree.sized(80.0, 200.0)?;
    let sibling = tree.sized(80.0, 40.0)?;
    tree.set_class_str(sibling, "bg-blue-500")?;
    tree.add_child(root, scroll)?;
    tree.add_child(scroll, content)?;
    tree.add_child(root, sibling)?;
    tree.layout()?;
    tree.record_layers()?;
    tree.set_color(sibling, [10, 20, 30, 255])?;
    tree.record_layers()?;
    tree.animate(
        scroll,
        AnimProp::ScrollY,
        Box::new(Tween {
            from: 0.0,
            to: 100.0,
            duration_ms: 400.0,
            easing: Easing::Linear,
        }),
    );
    tree.record_layers()?;
    assert!(!tree.layer_tree().tracks.is_empty());

    // Queue a valid fast patch for sibling, then remove the scroll motion before recording.
    tree.set_color(sibling, [255, 0, 0, 255])?;
    assert!(!tree.scene.retained.pending.is_empty());
    tree.clear_fling();
    tree.record_layers()?;
    assert!(tree.layer_record_visits() > 0);
    assert!(tree.layer_tree().tracks.is_empty());
    tree.assert_full_scene_matches()
}

#[test]
fn scroll_picture_cache_localized_around_platform_views() -> Result<(), crate::Error> {
    let mut tree = Tree::new(MonoShaper::new());
    tree.set_viewport(0.0, 0.0, 200.0, 100.0)?;
    let root = tree.column(0.0)?;

    let cached_scroll = tree.scroll_with(ScrollAxis::Vertical)?;
    tree.set_size(cached_scroll, 80.0, 40.0)?;
    let cached_content = tree.sized(80.0, 120.0)?;
    tree.set_class_str(cached_content, "bg-blue-500")?;
    tree.add_child(cached_scroll, cached_content)?;

    let pv_scroll = tree.scroll_with(ScrollAxis::Vertical)?;
    tree.set_size(pv_scroll, 80.0, 40.0)?;
    let pv_content = tree.column(0.0)?;
    let pv = tree.sized(80.0, 40.0)?;
    let pv_child = tree.sized(80.0, 80.0)?;
    tree.set_class_str(pv_child, "bg-red-500")?;
    tree.add_child(pv_content, pv)?;
    tree.add_child(pv_content, pv_child)?;
    tree.add_child(pv_scroll, pv_content)?;
    tree.set_platform_view(pv, "native")?;

    tree.add_child(root, cached_scroll)?;
    tree.add_child(root, pv_scroll)?;
    tree.layout()?;
    tree.record_layers()?;
    assert!(tree.scene.pictures.contains_key(&cached_scroll));
    assert!(!tree.scene.pictures.contains_key(&pv_scroll));

    // Seed a stale picture entry to prove `fresh` alone does not bypass the platform-view check.
    if let Some(picture) = tree.scene.pictures.get(&cached_scroll).cloned() {
        tree.scene.pictures.insert(pv_scroll, picture);
    }
    tree.set_scroll_offset(cached_scroll, 0.0, 12.0)?;
    tree.record_layers()?;
    assert!(tree.scene.pictures.contains_key(&cached_scroll));
    assert!(!tree.scene.pictures.contains_key(&pv_scroll));
    tree.assert_full_scene_matches()
}

fn build_ticker_tree(rows: usize, cols: usize) -> Result<(Tree, Vec<crate::NodeId>), crate::Error> {
    let mut tree = Tree::new(MonoShaper::new());
    tree.set_viewport(0.0, 0.0, 640.0, 1200.0)?;
    let root = tree.column(2.0)?;
    tree.set_size(root, 640.0, 1200.0)?;
    let mut cells = Vec::with_capacity(rows * cols);
    for r in 0..rows {
        let row = tree.row(4.0)?;
        tree.set_size(row, 620.0, 24.0)?;
        tree.add_child(root, row)?;
        for c in 0..cols {
            let cell = tree.column(0.0)?;
            tree.set_size(cell, 120.0, 24.0)?;
            tree.add_child(row, cell)?;
            let text = tree.text(
                format!("{:08.2}", 10000.0 + (r * cols + c) as f64),
                16.0,
                [232, 238, 246, 255],
            )?;
            tree.add_child(cell, text)?;
            cells.push(text);
        }
    }
    tree.layout()?;
    tree.record_layers()?;
    let _ = tree.take_scene_delta();
    let _ = tree.take_layout_trace();
    Ok((tree, cells))
}

#[test]
fn batch_200_same_size_text_updates_emit_picture_scene_delta() -> Result<(), crate::Error> {
    let (mut tree, cells) = build_ticker_tree(40, 5)?;
    for (i, &cell) in cells.iter().enumerate() {
        tree.set_text(cell, format!("{:08.2}", 20000.0 + i as f64 * 0.01))?;
    }
    // Duplicate updates in the same batch must dedup via LayoutFlags::CHANGED_TEXT.
    for &cell in cells.iter().take(16) {
        tree.set_text(cell, "99999.99")?;
    }
    assert_eq!(tree.layout.changed_text.len(), 200);

    tree.layout()?;
    tree.record_layers()?;
    let trace = tree.take_layout_trace();
    let delta = tree.take_scene_delta().expect("picture scene delta");
    assert_eq!(trace.root_layouts, 0);
    assert_eq!(trace.local_layouts, 0);
    assert_eq!(trace.same_text_layouts, 200);
    assert!(
        matches!(delta.changes, SceneChanges::Pictures(ref u) if u.len() == 1),
        "expected Pictures(1) delta, got {:?}, visits={}",
        delta.changes,
        tree.layer_record_visits()
    );
    // Patching the shared root Run picture re-emits its 440 descendants (40 rows + 200 cells + 200 texts)
    // without visiting the root or rebuilding layer topology.
    assert_eq!(tree.layer_record_visits(), 440);
    assert!(tree.layout.changed_text.is_empty());
    tree.assert_full_scene_matches()
}

#[test]
fn batch_text_updates_one_resized_falls_back_cleanly() -> Result<(), crate::Error> {
    let (mut tree, cells) = build_ticker_tree(40, 5)?;
    for (i, &cell) in cells.iter().enumerate() {
        if i == 100 {
            tree.set_text(
                cell,
                "A much longer value that wraps onto multiple lines inside the fixed cell",
            )?;
        } else {
            tree.set_text(cell, format!("{:08.2}", 30000.0 + i as f64 * 0.01))?;
        }
    }
    tree.layout()?;
    tree.record_layers()?;
    let delta = tree.take_scene_delta().expect("fallback delta");
    assert_eq!(delta.changes, SceneChanges::Topology);
    assert!(tree.layer_record_visits() > 0);
    tree.assert_full_scene_matches()
}

#[test]
fn batch_text_plus_style_layout_change_invalidates_retained() -> Result<(), crate::Error> {
    let (mut tree, cells) = build_ticker_tree(40, 5)?;
    for (i, &cell) in cells.iter().enumerate() {
        tree.set_text(cell, format!("{:08.2}", 40000.0 + i as f64 * 0.01))?;
    }
    let parent_cell = tree.node(cells[0])?.parent().expect("cell parent");
    tree.set_size(parent_cell, 140.0, 24.0)?;
    tree.layout()?;
    tree.record_layers()?;
    let delta = tree.take_scene_delta().expect("invalidated delta");
    assert_eq!(delta.changes, SceneChanges::Topology);
    assert!(tree.layer_record_visits() > 0);
    tree.assert_full_scene_matches()
}

#[test]
fn flat_root_with_margin_preserves_text_origin_on_picture_patch() -> Result<(), crate::Error> {
    let mut tree = Tree::new(MonoShaper::new());
    tree.set_viewport(10.0, 20.0, 300.0, 300.0)?;
    let root = tree.column(0.0)?;
    tree.set_size(root, 200.0, 200.0)?;
    tree.set_margin(root, crate::tree::Edges::all(15.0))?;
    let text = tree.text("111", 16.0, [255; 4])?;
    tree.add_child(root, text)?;
    tree.layout()?;
    tree.record_layers()?;
    let _ = tree.take_scene_delta();

    tree.set_text(text, "222")?;
    tree.layout()?;
    tree.record_layers()?;
    let delta = tree.take_scene_delta().expect("picture patch delta");
    assert!(
        matches!(delta.changes, SceneChanges::Pictures(ref u) if u.len() == 1),
        "expected Pictures(1) delta for margin root text patch, got {:?}",
        delta.changes
    );
    let pic = &tree.layer_tree().pictures[0];
    assert_eq!(pic.origin, (10.0, 20.0));
    match &pic.commands()[0] {
        crate::scene::Command::Text { x, y, .. } => {
            assert_eq!((*x, *y), (15.0, 15.0));
        }
        other => panic!("expected Text command, got {other:?}"),
    }
    tree.assert_full_scene_matches()
}

#[test]
fn flat_root_gaining_paint_props_falls_back_to_full_record() -> Result<(), crate::Error> {
    let shadow = crate::scene::BoxShadow {
        offset: [5.0, 5.0],
        blur_sigma: 2.0,
        spread: 1.0,
        color: [255; 4],
        inset: false,
    };
    for mode in 0..4 {
        let mut tree = Tree::new(MonoShaper::new());
        tree.set_viewport(0.0, 0.0, 300.0, 300.0)?;
        let root = tree.column(0.0)?;
        tree.set_size(root, 200.0, 200.0)?;
        let text = tree.text("111", 16.0, [255; 4])?;
        tree.add_child(root, text)?;
        tree.layout()?;
        tree.record_layers()?;
        let _ = tree.take_scene_delta();

        match mode {
            0 => tree.set_box_shadows(root, vec![shadow])?,
            1 => tree.set_stroke(root, 2.0, [255; 4])?,
            2 => tree.set_shadow(
                root,
                Some(crate::scene::Shadow {
                    elevation: 4.0,
                    color: [0, 0, 0, 128],
                }),
            )?,
            _ => {
                // Paint-slot root promoted first, then box_shadows disqualifies the paint slot.
                tree.set_stroke(root, 2.0, [255; 4])?;
                tree.record_layers()?;
                let _ = tree.take_scene_delta();
                tree.set_box_shadows(root, vec![shadow])?;
            }
        }
        tree.record_layers()?;
        let delta = tree.take_scene_delta().expect("fallback delta");
        assert_eq!(
            delta.changes,
            SceneChanges::Topology,
            "mode {mode} must fall back to full topology record"
        );
        tree.assert_full_scene_matches()?;
    }
    Ok(())
}

#[test]
fn parallel_timeline_shared_derived_matches_ui_and_raster() -> Result<(), crate::Error> {
    use crate::motion::{AnimProp, DerivedOp, RestThreshold, StartPolicy, TimelineSpec};
    use crate::scene::CompositorProgramRunner;

    let mut tree = Tree::new(MonoShaper::new());
    tree.set_viewport(0.0, 0.0, 400.0, 80.0)?;
    let root = tree.stack()?;
    tree.set_size(root, 400.0, 40.0)?;

    let ind_left = tree.decorated([255, 255, 255, 255], 6.0)?;
    tree.set_size(ind_left, 14.0, 28.0)?;
    let ind_mid = tree.decorated([255, 255, 255, 255], 0.0)?;
    tree.set_size(ind_mid, 1.0, 28.0)?;
    let ind_right = tree.decorated([255, 255, 255, 255], 6.0)?;
    tree.set_size(ind_right, 14.0, 28.0)?;
    for slice in [ind_left, ind_mid, ind_right] {
        tree.add_child(root, slice)?;
    }

    let x_lead = tree.create_motion_value(0.0);
    let x_trail = tree.create_motion_value(0.0);
    let w_base = tree.create_motion_value(72.0);

    let raw_lag = tree
        .create_derived_value(DerivedOp::Sub(x_lead, x_trail))
        .expect("raw_lag");
    let lag_right = tree
        .create_derived_value(DerivedOp::Clamp {
            input: raw_lag,
            min: 0.0,
            max: 46.0,
        })
        .expect("lag_right");
    let lag_left_neg = tree
        .create_derived_value(DerivedOp::Clamp {
            input: raw_lag,
            min: -46.0,
            max: 0.0,
        })
        .expect("lag_left_neg");
    let lag_left = tree
        .create_derived_value(DerivedOp::MulConst(lag_left_neg, -1.0))
        .expect("lag_left");
    let left_eff = tree
        .create_derived_value(DerivedOp::Sub(x_lead, lag_right))
        .expect("left_eff");
    let base_right = tree
        .create_derived_value(DerivedOp::Add(x_lead, w_base))
        .expect("base_right");
    let right_eff = tree
        .create_derived_value(DerivedOp::Add(base_right, lag_left))
        .expect("right_eff");
    let width_eff = tree
        .create_derived_value(DerivedOp::Sub(right_eff, left_eff))
        .expect("width_eff");
    let mid_x = tree
        .create_derived_value(DerivedOp::AddConst(left_eff, 13.5))
        .expect("mid_x");
    let body_raw = tree
        .create_derived_value(DerivedOp::SubConst(width_eff, 27.0))
        .expect("body_raw");
    let body_scale_x = tree
        .create_derived_value(DerivedOp::Clamp {
            input: body_raw,
            min: 0.0,
            max: 2000.0,
        })
        .expect("body_scale_x");
    let right_x = tree
        .create_derived_value(DerivedOp::SubConst(right_eff, 14.0))
        .expect("right_x");

    tree.bind_motion(left_eff, ind_left, AnimProp::TranslateX)?;
    tree.bind_motion(mid_x, ind_mid, AnimProp::TranslateX)?;
    tree.bind_motion(body_scale_x, ind_mid, AnimProp::ScaleX)?;
    tree.bind_motion(right_x, ind_right, AnimProp::TranslateX)?;

    tree.layout()?;
    let _timeline = tree.play_timeline(
        TimelineSpec::Parallel(vec![
            TimelineSpec::Spring {
                target: x_lead,
                from: None,
                to: 180.0,
                stiffness: 320.0,
                damping: 23.0,
                mass: 1.0,
                velocity: None,
                threshold: RestThreshold::POINTS,
            },
            TimelineSpec::Sequence(vec![
                TimelineSpec::Delay { duration_ms: 18.0 },
                TimelineSpec::Spring {
                    target: x_trail,
                    from: None,
                    to: 180.0,
                    stiffness: 200.0,
                    damping: 20.0,
                    mass: 1.0,
                    velocity: None,
                    threshold: RestThreshold::POINTS,
                },
            ]),
            TimelineSpec::Spring {
                target: w_base,
                from: None,
                to: 96.0,
                stiffness: 320.0,
                damping: 26.0,
                mass: 1.0,
                velocity: None,
                threshold: RestThreshold::POINTS,
            },
        ]),
        StartPolicy::AbsoluteTime,
        None,
        Vec::new(),
        Vec::new(),
    );

    tree.record_layers()?;
    let scene = tree.layer_tree();
    assert_eq!(scene.programs.len(), 1);
    let program = &scene.programs[0];
    let mut runner = CompositorProgramRunner::new(program);

    for t in [16.0, 48.0, 80.0, 96.0, 112.0, 160.0] {
        let sample = runner.sample(t).expect("compositor sample");
        crate::tree::motion_graph::tick_motion_graph(&mut tree, t);

        let mut raster_by_val = std::collections::HashMap::new();
        for (binding, &value) in program.bindings.iter().zip(&sample.binding_values) {
            raster_by_val.insert(binding.value, value);
        }

        let r_left = raster_by_val[&left_eff];
        let r_mid = raster_by_val[&mid_x];
        let r_body = raster_by_val[&body_scale_x];
        let r_right = raster_by_val[&right_x];

        for (id, raster_val) in [
            (left_eff, r_left),
            (mid_x, r_mid),
            (body_scale_x, r_body),
            (right_x, r_right),
        ] {
            let ui_val = tree.motion_value_get(id).expect("ui derived value");
            assert!(
                (raster_val - ui_val).abs() < 0.05,
                "t={t}ms value {id:?} mismatch: raster={raster_val} ui={ui_val}"
            );
        }

        assert!(r_body > 40.0, "t={t}ms body_scale_x collapsed: {r_body}");
        let ui_w_base = tree.motion_value_get(w_base).expect("w_base");
        let ui_width_eff = tree.motion_value_get(width_eff).expect("width_eff");
        assert!(
            ui_width_eff - ui_w_base <= 46.01,
            "t={t}ms extra stretch exceeded cap: width_eff={ui_width_eff} w_base={ui_w_base}"
        );
        assert!(
            (r_mid - (r_left + 13.5)).abs() < 1e-3,
            "t={t}ms mid_x discontinuity: mid_x={r_mid} left_eff={r_left}"
        );
        assert!(
            ((r_mid + r_body) - (r_right + 0.5)).abs() < 1e-3,
            "t={t}ms right seam discontinuity: mid_x={r_mid} body={r_body} right_x={r_right}"
        );
    }

    Ok(())
}

#[test]
fn nested_wrapper_and_body_independent_scales_compose_cleanly() -> Result<(), crate::Error> {
    use crate::motion::{AnimProp, RestThreshold, StartPolicy, TimelineSpec};
    use crate::scene::{CompositorProgramRunner, LayerKind, apply_compositor_programs};

    let mut tree = Tree::new(MonoShaper::new());
    tree.set_viewport(0.0, 0.0, 200.0, 80.0)?;
    let root = tree.stack()?;
    let pill_wrap = tree.decorated([20, 40, 80, 255], 8.0)?;
    tree.set_size(pill_wrap, 80.0, 32.0)?;
    let pill_body = tree.decorated([200, 100, 160, 255], 8.0)?;
    tree.set_size(pill_body, 80.0, 32.0)?;
    tree.add_child(root, pill_wrap)?;
    tree.add_child(pill_wrap, pill_body)?;

    let sx = tree.create_motion_value(1.24);
    let w_scale = tree.create_motion_value(0.8);
    tree.bind_motion(sx, pill_wrap, AnimProp::ScaleX)?;
    tree.bind_motion(w_scale, pill_body, AnimProp::ScaleX)?;

    tree.layout()?;
    let _t1 = tree.play_timeline(
        TimelineSpec::Spring {
            target: sx,
            from: Some(1.24),
            to: 1.0,
            stiffness: 460.0,
            damping: 14.0,
            mass: 1.0,
            velocity: None,
            threshold: RestThreshold::UNIT,
        },
        StartPolicy::AbsoluteTime,
        None,
        Vec::new(),
        Vec::new(),
    );
    let _t2 = tree.play_timeline(
        TimelineSpec::Spring {
            target: w_scale,
            from: Some(0.8),
            to: 1.35,
            stiffness: 360.0,
            damping: 18.0,
            mass: 1.0,
            velocity: None,
            threshold: RestThreshold::UNIT,
        },
        StartPolicy::AbsoluteTime,
        None,
        Vec::new(),
        Vec::new(),
    );

    tree.record_layers()?;
    let scene = tree.layer_tree();
    assert_eq!(scene.programs.len(), 2);

    let wrap_layer = scene
        .programs
        .iter()
        .flat_map(|p| p.bindings.iter().map(move |b| (p, b)))
        .find(|(p, b)| p.graph.original_id(b.value) == sx)
        .expect("pill_wrap binding")
        .1
        .layer;
    let body_layer = scene
        .programs
        .iter()
        .flat_map(|p| p.bindings.iter().map(move |b| (p, b)))
        .find(|(p, b)| p.graph.original_id(b.value) == w_scale)
        .expect("pill_body binding")
        .1
        .layer;
    assert_ne!(wrap_layer, body_layer);

    let mut runners: Vec<_> = scene
        .programs
        .iter()
        .map(CompositorProgramRunner::new)
        .collect();

    for t in [32.0, 80.0, 140.0] {
        let samples: Vec<_> = runners
            .iter_mut()
            .map(|r| r.sample(t).expect("runner sample"))
            .collect();
        let mut overrides = rustc_hash::FxHashMap::default();
        let mut shader_uniforms = rustc_hash::FxHashMap::default();
        assert!(apply_compositor_programs(
            &scene.layers,
            &scene.programs,
            &samples,
            &mut overrides,
            &mut shader_uniforms,
        ));
        crate::tree::motion_graph::tick_motion_graph(&mut tree, t);

        let LayerKind::Transform {
            scale_x: wrap_sx, ..
        } = overrides[&wrap_layer].kind
        else {
            panic!("expected Transform override for pill_wrap");
        };
        let LayerKind::Transform {
            scale_x: body_sx, ..
        } = overrides[&body_layer].kind
        else {
            panic!("expected Transform override for pill_body");
        };

        let ui_wrap_sx = tree.motion_value_get(sx).expect("ui sx");
        let ui_body_sx = tree.motion_value_get(w_scale).expect("ui w_scale");
        assert!(
            (wrap_sx - ui_wrap_sx).abs() < 0.01,
            "t={t}ms wrap scale mismatch: raster={wrap_sx} ui={ui_wrap_sx}"
        );
        assert!(
            (body_sx - ui_body_sx).abs() < 0.01,
            "t={t}ms body scale mismatch: raster={body_sx} ui={ui_body_sx}"
        );
    }

    Ok(())
}

#[test]
fn conflicting_derived_timelines_fall_back_to_ui_motion_graph() -> Result<(), crate::Error> {
    use crate::motion::{AnimProp, DerivedOp, RestThreshold, StartPolicy, TimelineSpec};

    let mut tree = Tree::new(MonoShaper::new());
    tree.set_viewport(0.0, 0.0, 200.0, 80.0)?;
    let root = tree.stack()?;
    let button = tree.decorated([20, 40, 80, 255], 8.0)?;
    tree.set_size(button, 120.0, 44.0)?;
    tree.add_child(root, button)?;

    // Mirrors Sakuga `useSquashy`: `scaleX = (1 + (1 - squash) * 0.55) * pop`, `scaleY = squash * pop`.
    let squash = tree.create_motion_value(1.0);
    let pop = tree.create_motion_value(1.0);
    let tilt = tree.create_motion_value(0.0);
    let one = tree.create_motion_value(1.0);
    let wide = tree.create_motion_value(0.55);
    let one_minus_squash = tree
        .create_derived_value(DerivedOp::Sub(one, squash))
        .expect("one_minus_squash");
    let spread = tree
        .create_derived_value(DerivedOp::Mul(one_minus_squash, wide))
        .expect("spread");
    let widened = tree
        .create_derived_value(DerivedOp::Add(one, spread))
        .expect("widened");
    let scale_x = tree
        .create_derived_value(DerivedOp::Mul(widened, pop))
        .expect("scale_x");
    let scale_y = tree
        .create_derived_value(DerivedOp::Mul(squash, pop))
        .expect("scale_y");

    tree.bind_motion(scale_x, button, AnimProp::ScaleX)?;
    tree.bind_motion(scale_y, button, AnimProp::ScaleY)?;
    tree.bind_motion(tilt, button, AnimProp::Rotate)?;
    tree.layout()?;

    // 1. Non-conflicting timelines on the same layer (`squash` -> scaleX/scaleY, `tilt` -> rotate)
    // still compile into 2 off-thread CompositorPrograms.
    let squash_tl = tree.play_timeline(
        TimelineSpec::Spring {
            target: squash,
            from: Some(0.6),
            to: 1.0,
            stiffness: 520.0,
            damping: 15.0,
            mass: 1.0,
            velocity: None,
            threshold: RestThreshold::UNIT,
        },
        StartPolicy::AbsoluteTime,
        None,
        Vec::new(),
        Vec::new(),
    );
    let tilt_tl = tree.play_timeline(
        TimelineSpec::Spring {
            target: tilt,
            from: Some(0.1),
            to: 0.0,
            stiffness: 260.0,
            damping: 10.0,
            mass: 1.0,
            velocity: None,
            threshold: RestThreshold::UNIT,
        },
        StartPolicy::AbsoluteTime,
        None,
        Vec::new(),
        Vec::new(),
    );
    tree.record_layers()?;
    assert_eq!(
        tree.layer_tree().programs.len(),
        2,
        "non-conflicting scale + rotate timelines on same layer should stay off-thread"
    );

    // 2. Adding a concurrent `pop` timeline shares derived `scaleX`/`scaleY` bindings with
    // `squash`, so compilation must fall back to the unified UI MotionGraph rather than emitting
    // overwriting Raster programs.
    tree.stop_timeline(tilt_tl);
    let _pop_tl = tree.play_timeline(
        TimelineSpec::Spring {
            target: pop,
            from: Some(1.24),
            to: 1.0,
            stiffness: 300.0,
            damping: 12.0,
            mass: 1.0,
            velocity: None,
            threshold: RestThreshold::UNIT,
        },
        StartPolicy::AbsoluteTime,
        None,
        Vec::new(),
        Vec::new(),
    );
    tree.record_layers()?;
    assert!(
        tree.layer_tree().programs.is_empty(),
        "shared derived bindings across active timelines must fall back to UI MotionGraph"
    );

    // UI MotionGraph evaluates the true product `squash(t) * pop(t)` at every timestamp.
    for t in [48.0, 96.0, 128.0] {
        crate::tree::motion_graph::tick_motion_graph(&mut tree, t);
        let s = tree.motion_value_get(squash).expect("squash");
        let p = tree.motion_value_get(pop).expect("pop");
        let sy = tree.motion_value_get(scale_y).expect("scale_y");
        let sx = tree.motion_value_get(scale_x).expect("scale_x");
        assert!(
            (sy - s * p).abs() < 1e-4,
            "t={t}ms scaleY={sy} expected squash*pop={}",
            s * p
        );
        let expected_sx = (1.0 + (1.0 - s) * 0.55) * p;
        assert!(
            (sx - expected_sx).abs() < 1e-4,
            "t={t}ms scaleX={sx} expected={expected_sx}"
        );
    }

    // 3. Stopping `squash` leaves only `pop`, which immediately re-enables off-thread compilation.
    tree.stop_timeline(squash_tl);
    tree.record_layers()?;
    assert_eq!(
        tree.layer_tree().programs.len(),
        1,
        "single remaining timeline should re-enable off-thread CompositorProgram"
    );

    Ok(())
}

mod bench {
    use crate::Error;
    use crate::scene::DrawList;
    use crate::text::MonoShaper;
    use crate::tree::NodeId;
    use crate::tree::Tree;
    use std::hint::black_box;
    use std::time::{Duration, Instant};

    const WARMUP: usize = 10;
    const SAMPLES: usize = 40;
    const P95_INDEX: usize = 37;

    fn build_rows(n: usize, scrolled: bool) -> Result<(Tree, Option<NodeId>, NodeId), Error> {
        let mut tree = Tree::new(MonoShaper::default());
        let scroll = if scrolled { Some(tree.scroll()?) } else { None };
        let column = tree.column(0.0)?;
        for index in 0..n {
            let row = tree.pointer_region()?;
            let pad = tree.padding(4.0)?;
            let deco = tree.decorated([20, 20, 20, 255], 0.0)?;
            let text = tree.text(format!("Row {index}"), 16.0, [240, 240, 240, 255])?;
            tree.add_child(deco, text)?;
            tree.add_child(pad, deco)?;
            tree.add_child(row, pad)?;
            tree.add_child(column, row)?;
        }
        if let Some(scroll) = scroll {
            tree.add_child(scroll, column)?;
        }
        Ok((tree, scroll, column))
    }

    fn p95(samples: &mut [Duration]) -> Duration {
        samples.sort();
        samples[P95_INDEX]
    }

    fn sample_pass(tree: &mut Tree, previous: &DrawList) -> (Duration, Duration, Duration) {
        let started = Instant::now();
        tree.layout().unwrap();
        let layout = started.elapsed();
        let started = Instant::now();
        let list = tree.record().unwrap();
        let record = started.elapsed();
        let started = Instant::now();
        let _ = black_box(previous == &list);
        let compare = started.elapsed();
        black_box(list);
        (layout, record, compare)
    }

    fn run_samples(n: usize, viewport_h: f32) -> Result<(Duration, Duration, Duration), Error> {
        let (mut tree, _, _) = build_rows(n, false)?;
        tree.set_viewport(0.0, 0.0, 360.0, viewport_h)?;
        tree.layout()?;
        let mut previous = tree.record()?;
        let mut layouts = Vec::with_capacity(SAMPLES);
        let mut records = Vec::with_capacity(SAMPLES);
        let mut compares = Vec::with_capacity(SAMPLES);
        for index in 0..WARMUP + SAMPLES {
            let (layout, record, compare) = sample_pass(&mut tree, &previous);
            previous = tree.record()?;
            if index >= WARMUP {
                layouts.push(layout);
                records.push(record);
                compares.push(compare);
            }
        }
        Ok((p95(&mut layouts), p95(&mut records), p95(&mut compares)))
    }

    #[test]
    #[ignore]
    fn record_bench() {
        for n in [100usize, 1000, 5000] {
            let height = 1_000_000.0;
            let (layout, record, compare) = run_samples(n, height).expect("bench tree");
            println!(
                "visible n={n} layout_p95={:.3}ms record_p95={:.3}ms compare_p95={:.3}ms",
                layout.as_secs_f64() * 1000.0,
                record.as_secs_f64() * 1000.0,
                compare.as_secs_f64() * 1000.0
            );
            if n == 5000 && cfg!(all(target_os = "macos", target_arch = "aarch64")) {
                assert!(
                    record.as_secs_f64() * 1000.0 <= 2.0,
                    "record p95 {}ms",
                    record.as_secs_f64() * 1000.0
                );
                assert!(
                    compare.as_secs_f64() * 1000.0 <= 1.0,
                    "compare p95 {}ms",
                    compare.as_secs_f64() * 1000.0
                );
            }
        }

        let (mut tree, scroll, column) = build_rows(5000, true).expect("scroll tree");
        let scroll = scroll.expect("scroll");
        tree.set_viewport(0.0, 0.0, 360.0, 640.0).expect("viewport");
        tree.layout().expect("layout");
        let content = tree.rect(column).expect("content");
        tree.set_scroll_offset(scroll, 0.0, (content.h * 0.5 - 320.0).max(0.0))
            .expect("offset");
        let started = Instant::now();
        let visits = tree.record_visit_count().expect("visits");
        let record = started.elapsed();
        println!(
            "scroll 5000 visits={visits} record={:.3}ms",
            record.as_secs_f64() * 1000.0
        );
    }
}
