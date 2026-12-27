use crate::Error;
use crate::input::HitPath;
use crate::motion::ScrollAxis;
use crate::text::MonoShaper;
use crate::tree::{Inset, PointerEvents, node::SlotIdx};
use crate::tree::{NodeId, Tree};

fn pressable_box(tree: &mut Tree, w: f32, h: f32) -> Result<NodeId, Error> {
    let id = tree.sized(w, h)?;
    tree.set_pointer_target(id)?;
    Ok(id)
}

fn place_at(tree: &mut Tree, id: NodeId, left: f32, top: f32) -> Result<(), Error> {
    tree.set_position(id, true)?;
    tree.set_inset(
        id,
        Inset {
            left: Some(left),
            top: Some(top),
            right: None,
            bottom: None,
        },
    )
}

fn subtree_slop_count(tree: &Tree, id: NodeId) -> Result<u32, Error> {
    Ok(tree.node(id)?.topo().subtree_hit_slop)
}

fn assert_subtree_hit_slop_invariants(tree: &Tree) {
    fn verify_node(tree: &Tree, id: NodeId) -> u32 {
        let Some(node) = tree.get(id) else {
            panic!("missing live child {id:?}");
        };
        let mut sum = u32::from(tree.interaction.hit_slop.contains_key(&id));
        let mut child = node.first_child();
        while let Some(c) = child {
            sum += verify_node(tree, c);
            child = tree.get(c).and_then(|n| n.next());
        }
        assert_eq!(
            node.topo().subtree_hit_slop,
            sum,
            "subtree_hit_slop mismatch on {id:?}"
        );
        sum
    }
    for slot in 1..tree.store.nodes.topo.len() {
        if !tree.store.nodes.topo[slot].is_live() {
            continue;
        }
        if let Some(idx) = SlotIdx::try_from_index(crate::cast::u32_from_usize(slot)) {
            let id = tree.store.nodes.id_of(idx);
            if tree.get(id).is_some_and(|node| node.parent().is_none()) {
                let _ = verify_node(tree, id);
            }
        }
    }
}

fn assert_grid_matches_reference(tree: &Tree, width: usize, height: usize, step: usize) {
    assert_subtree_hit_slop_invariants(tree);
    let mut pruned = HitPath::default();
    let mut reference = HitPath::default();
    for y in (0..=height).step_by(step) {
        for x in (0..=width).step_by(step) {
            let fx = x as f32 + 0.5;
            let fy = y as f32 + 0.5;
            tree.hit_path(fx, fy, &mut pruned);
            tree.hit_ctx()
                .hit_path_with::<false>(fx, fy, &mut reference);
            assert_eq!(
                pruned.entries(),
                reference.entries(),
                "hit_path mismatch at ({fx}, {fy})"
            );
        }
    }
}

#[test]
fn reconcile_replace_with_single_slop_node_never_underflows() -> Result<(), Error> {
    let mut tree = Tree::new(MonoShaper::new());
    let root = tree.column(0.0)?;
    let parent = tree.column(0.0)?;
    tree.set_size(parent, 100.0, 100.0)?;
    let slop_child = pressable_box(&mut tree, 20.0, 20.0)?;
    tree.set_hit_slop(slop_child, [10.0; 4])?;
    let replacement = pressable_box(&mut tree, 20.0, 20.0)?;

    tree.add_child(root, parent)?;
    tree.add_child(parent, slop_child)?;
    tree.layout()?;
    assert_subtree_hit_slop_invariants(&tree);
    assert_eq!(subtree_slop_count(&tree, root)?, 1);

    // Replace `slop_child` with `replacement`: must decrement by 1 without underflow.
    tree.reconcile_range(parent, &[slop_child], &[replacement], None)?;
    tree.layout()?;
    assert_subtree_hit_slop_invariants(&tree);
    assert_eq!(subtree_slop_count(&tree, root)?, 0);
    assert_grid_matches_reference(&tree, 120, 120, 5);

    // Re-attaching a slop subtree via `reconcile_range` `Replace` must restore the ancestor count.
    let slop_subtree = tree.column(0.0)?;
    let deep_slop = pressable_box(&mut tree, 16.0, 16.0)?;
    tree.set_hit_slop(deep_slop, [8.0; 4])?;
    tree.add_child(slop_subtree, deep_slop)?;
    tree.reconcile_range(parent, &[replacement], &[slop_subtree], None)?;
    tree.layout()?;
    assert_subtree_hit_slop_invariants(&tree);
    assert_eq!(subtree_slop_count(&tree, root)?, 1);
    assert_eq!(subtree_slop_count(&tree, slop_subtree)?, 1);
    assert_grid_matches_reference(&tree, 120, 120, 5);

    // Detaching `parent` leaves `hit_slop` non-empty globally while root count == 0.
    tree.remove(root, parent)?;
    tree.layout()?;
    assert_eq!(subtree_slop_count(&tree, root)?, 0);
    assert!(!tree.interaction.hit_slop.is_empty());
    assert_grid_matches_reference(&tree, 120, 120, 10);
    Ok(())
}

#[test]
fn pruned_hit_path_matches_unpruned_reference_across_mutations() -> Result<(), Error> {
    let mut tree = Tree::new(MonoShaper::new());
    let root = tree.stack()?;
    tree.set_size(root, 200.0, 200.0)?;
    tree.node_mut(root)?
        .set_pointer_events(PointerEvents::BoxNone);

    // Branch A: clipped scroll container holding a slop child.
    let clipped = tree.scroll_with(ScrollAxis::Vertical)?;
    tree.set_size(clipped, 80.0, 80.0)?;
    place_at(&mut tree, clipped, 0.0, 0.0)?;
    let clip_btn = pressable_box(&mut tree, 40.0, 40.0)?;
    tree.set_hit_slop(clip_btn, [15.0; 4])?;
    tree.add_child(clipped, clip_btn)?;

    // Branch B & C: overlapping z-index siblings testing occlusion and expanded.contains(direct).
    let base_press = pressable_box(&mut tree, 100.0, 100.0)?;
    place_at(&mut tree, base_press, 40.0, 40.0)?;

    let high_z_slop = pressable_box(&mut tree, 30.0, 30.0)?;
    place_at(&mut tree, high_z_slop, 50.0, 10.0)?;
    tree.set_hit_slop(high_z_slop, [25.0; 4])?;
    tree.set_class_str(high_z_slop, "z-10")?;

    let occluder_no_slop = pressable_box(&mut tree, 30.0, 30.0)?;
    place_at(&mut tree, occluder_no_slop, 45.0, 45.0)?;
    tree.set_class_str(occluder_no_slop, "z-20")?;

    // Branch D: container with list_child_order and PointerEvents::Opaque / None.
    let list_parent = tree.stack()?;
    tree.set_size(list_parent, 80.0, 80.0)?;
    place_at(&mut tree, list_parent, 110.0, 110.0)?;
    let list_a = pressable_box(&mut tree, 30.0, 30.0)?;
    tree.set_hit_slop(list_a, [12.0; 4])?;
    let list_b = pressable_box(&mut tree, 30.0, 30.0)?;
    tree.node_mut(list_b)?
        .set_pointer_events(PointerEvents::Opaque);
    let skipped = pressable_box(&mut tree, 30.0, 30.0)?;
    tree.node_mut(skipped)?
        .set_pointer_events(PointerEvents::None);
    tree.set_hit_slop(skipped, [20.0; 4])?;
    tree.add_child(list_parent, list_a)?;
    tree.add_child(list_parent, list_b)?;
    tree.add_child(list_parent, skipped)?;
    tree.set_list_child_order(list_parent, vec![list_b, list_a, skipped]);

    // Attach children and include a BoxOnly parent holding a slop descendant.
    let box_only = pressable_box(&mut tree, 40.0, 40.0)?;
    place_at(&mut tree, box_only, 10.0, 130.0)?;
    tree.node_mut(box_only)?
        .set_pointer_events(PointerEvents::BoxOnly);
    let hidden_slop = pressable_box(&mut tree, 10.0, 10.0)?;
    tree.set_hit_slop(hidden_slop, [10.0; 4])?;
    tree.add_child(box_only, hidden_slop)?;

    tree.add_child(root, clipped)?;
    tree.add_child(root, base_press)?;
    tree.add_child(root, high_z_slop)?;
    tree.add_child(root, occluder_no_slop)?;
    tree.add_child(root, list_parent)?;
    tree.add_child(root, box_only)?;
    tree.layout()?;
    assert_grid_matches_reference(&tree, 200, 200, 5);

    // Order swap under root via reconcile_range.
    tree.reconcile_range(
        root,
        &[
            clipped,
            base_press,
            high_z_slop,
            occluder_no_slop,
            list_parent,
            box_only,
        ],
        &[
            box_only,
            list_parent,
            occluder_no_slop,
            high_z_slop,
            base_press,
            clipped,
        ],
        None,
    )?;
    tree.layout()?;
    assert_grid_matches_reference(&tree, 200, 200, 5);

    // Cross-parent move via reconcile_range (triggers RangePlan::Fallback).
    tree.reconcile_range(clipped, &[clip_btn], &[clip_btn, list_a], None)?;
    tree.set_list_child_order(list_parent, vec![list_b, skipped]);
    tree.layout()?;
    assert_grid_matches_reference(&tree, 200, 200, 5);

    // Toggle hit_slop off and back on.
    tree.set_hit_slop(high_z_slop, [0.0; 4])?;
    assert_grid_matches_reference(&tree, 200, 200, 5);
    tree.set_hit_slop(high_z_slop, [18.0, 18.0, 18.0, 18.0])?;
    assert_grid_matches_reference(&tree, 200, 200, 5);

    Ok(())
}

#[test]
fn clip_path_shapes_prune_hit_testing() -> Result<(), Error> {
    let mut tree = Tree::new(MonoShaper::new());
    let root = pressable_box(&mut tree, 200.0, 200.0)?;

    // Circle clip centered at (50, 50), radius 40 in a 100x100 box.
    let circle_box = pressable_box(&mut tree, 100.0, 100.0)?;
    tree.set_inline_style(
        circle_box,
        Some(
            crate::style::StylePatch::parse([(
                "clipPath",
                crate::style::StyleValue::Str("circle(40px at 50px 50px)"),
            )])
            .unwrap(),
        ),
    )?;
    tree.add_child(root, circle_box)?;

    // Triangle polygon clip placed at (100, 0).
    let poly_box = pressable_box(&mut tree, 100.0, 100.0)?;
    place_at(&mut tree, poly_box, 100.0, 0.0)?;
    tree.set_inline_style(
        poly_box,
        Some(
            crate::style::StylePatch::parse([(
                "clipPath",
                crate::style::StyleValue::Str("polygon(50% 0%, 100% 100%, 0% 100%)"),
            )])
            .unwrap(),
        ),
    )?;
    tree.add_child(root, poly_box)?;
    tree.layout()?;

    // Inside circle (50, 50) hits circle_box; corner (5, 5) misses to root.
    assert_eq!(tree.hit_ctx().hit_root(50.0, 50.0), Some(circle_box));
    assert_eq!(tree.hit_ctx().hit_root(5.0, 5.0), Some(root));

    // Inside triangle center (150, 75) hits poly_box; top-left (105, 5) misses to root.
    assert_eq!(tree.hit_ctx().hit_root(150.0, 75.0), Some(poly_box));
    assert_eq!(tree.hit_ctx().hit_root(105.0, 5.0), Some(root));

    Ok(())
}

#[test]
fn clip_path_inset_patch_updates_layer_in_place() -> Result<(), Error> {
    let mut tree = Tree::new(MonoShaper::new());
    let root = tree.view()?;
    tree.set_size(root, 100.0, 100.0)?;
    tree.set_inline_style(
        root,
        Some(
            crate::style::StylePatch::parse([(
                "clipPath",
                crate::style::StyleValue::Str("inset(10px round 8px)"),
            )])
            .unwrap(),
        ),
    )?;
    tree.layout()?;
    tree.record_layers()?;
    let _ = tree.take_scene_delta();

    tree.set_inline_style(
        root,
        Some(
            crate::style::StylePatch::parse([(
                "clipPath",
                crate::style::StyleValue::Str("inset(20px round 4px)"),
            )])
            .unwrap(),
        ),
    )?;
    tree.record_layers()?;
    let delta = tree.take_scene_delta().expect("expected LayerValues delta");
    assert!(matches!(
        delta.changes,
        crate::scene::SceneChanges::LayerValues
    ));
    let clipped = tree.layer_tree();
    assert!(clipped.layers.iter().any(|layer| matches!(
        layer.kind,
        crate::scene::LayerKind::ClipPath {
            bounds: [20.0, 20.0, 60.0, 60.0],
            ..
        }
    )));
    Ok(())
}

#[test]
fn transform_matrix_homography_and_backface_cull() -> Result<(), Error> {
    let mut tree = Tree::new(MonoShaper::new());
    let root = pressable_box(&mut tree, 200.0, 200.0)?;

    // Flip card rotated 180deg around Y: front face with backfaceVisibility: "hidden" is culled;
    // back face nested inside rotated another 180deg faces the viewer and is hit!
    let card = tree.stack()?;
    tree.set_size(card, 100.0, 100.0)?;
    place_at(&mut tree, card, 50.0, 50.0)?;
    tree.set_inline_style(
        card,
        Some(
            crate::style::StylePatch::parse([(
                "transform",
                crate::style::StyleValue::Str("rotateY(180deg)"),
            )])
            .unwrap(),
        ),
    )?;

    let front = pressable_box(&mut tree, 100.0, 100.0)?;
    tree.set_inline_style(
        front,
        Some(
            crate::style::StylePatch::parse([(
                "backfaceVisibility",
                crate::style::StyleValue::Str("hidden"),
            )])
            .unwrap(),
        ),
    )?;
    let back = pressable_box(&mut tree, 100.0, 100.0)?;
    tree.set_inline_style(
        back,
        Some(
            crate::style::StylePatch::parse([
                (
                    "transform",
                    crate::style::StyleValue::Str("rotateY(180deg)"),
                ),
                (
                    "backfaceVisibility",
                    crate::style::StyleValue::Str("hidden"),
                ),
            ])
            .unwrap(),
        ),
    )?;
    tree.add_child(card, front)?;
    tree.add_child(card, back)?;
    tree.add_child(root, card)?;

    // SkewX(45deg) box at (0, 0) size (40, 40) centered at (20, 20): bottom shifts +20 in x.
    let skew_box = pressable_box(&mut tree, 40.0, 40.0)?;
    tree.set_inline_style(
        skew_box,
        Some(
            crate::style::StylePatch::parse([(
                "transform",
                crate::style::StyleValue::Str("skewX(45deg)"),
            )])
            .unwrap(),
        ),
    )?;
    tree.add_child(root, skew_box)?;

    tree.layout()?;
    // Hit inside flipped card hits `back`, NOT `front` (culled).
    assert_eq!(tree.hit_ctx().hit_root(100.0, 100.0), Some(back));
    // Inside skewed bottom corner (55, 38) hits `skew_box`!
    assert_eq!(tree.hit_ctx().hit_root(55.0, 38.0), Some(skew_box));
    Ok(())
}
