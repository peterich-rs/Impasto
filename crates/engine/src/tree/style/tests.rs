use super::*;

use crate::style::{
    StyleValue::{Bool, Number, Str},
    theme_vars,
};
use crate::{scene, text::MonoShaper};

#[test]
fn cached_classes_preserve_view_scroll_and_stack_layout() -> Result<(), Error> {
    let mut tree = Tree::new(MonoShaper::default());
    let root = tree.view()?;
    let view = tree.view()?;
    let another = tree.view()?;
    let flex = tree.view()?;
    let stack = tree.stack()?;
    let scroll = tree.scroll()?;
    for node in [view, another, stack, scroll] {
        tree.add_child(root, node)?;
        tree.set_class_str(node, "w-10 bg-red-500")?;
    }
    tree.add_child(root, flex)?;
    tree.set_class_str(flex, "flex")?;
    tree.flush_styles()?;
    assert!(Rc::ptr_eq(
        tree.node(view)?.style(),
        tree.node(another)?.style()
    ));
    assert_eq!(
        tree.node(view)?.style().flex_direction,
        taffy::FlexDirection::Column
    );
    assert_eq!(
        tree.node(flex)?.style().flex_direction,
        taffy::FlexDirection::Row
    );
    assert_eq!(tree.node(stack)?.style().display, Display::Grid);
    assert_eq!(tree.node(scroll)?.style().display, Display::Grid);
    assert!(!Rc::ptr_eq(
        tree.node(stack)?.style(),
        tree.node(scroll)?.style()
    ));
    Ok(())
}

#[test]
fn paint_only_projection_preserves_layout_and_updates_retained_paint() -> Result<(), Error> {
    let mut tree = Tree::new(MonoShaper::default());
    let root = tree.view()?;
    let card = tree.sized(60.0, 30.0)?;
    tree.add_child(root, card)?;
    tree.set_class_str(card, "bg-red-500")?;
    tree.layout()?;
    tree.record_layers()?;
    let before = tree.rect(card)?;
    let initial_color = tree.color(card)?;
    let passes = tree.layout_passes();

    tree.set_class_str(card, "bg-blue-500")?;
    tree.layout()?;
    assert_eq!(tree.layout_passes(), passes);
    assert_eq!(tree.rect(card)?, before);
    assert_ne!(tree.color(card)?, initial_color);
    tree.record_layers()?;
    tree.assert_full_scene_matches()?;

    tree.set_class_str(card, "w-24 bg-blue-500")?;
    tree.layout()?;
    assert!(tree.layout_passes() > passes);
    assert_eq!(tree.rect(card)?.w, 96.0);
    Ok(())
}

#[test]
fn projection_keeps_scene_effects_and_inherited_italic() -> Result<(), Error> {
    let mut tree = Tree::new(MonoShaper::default());
    let root = tree.view()?;
    let card = tree.sized(120.0, 50.0)?;
    let label = tree.text("sample", 16.0, [0, 0, 0, 255])?;
    tree.add_child(root, card)?;
    tree.add_child(card, label)?;
    tree.set_inline_style(
        card,
        Some(StylePatch::parse([
            ("borderRadius", Number(10.0)),
            ("cornerSmoothing", Bool(true)),
            ("boxShadow", Str("1px 2px 8px #123, inset 0 0 5px #fff")),
            ("filter", Str("contrast(120%) invert(0.2) blur(4px)")),
            ("backdropFilter", Str("blur(6px)")),
            (
                "backgroundImage",
                Str("linear-gradient(45deg in oklab, red, blue)"),
            ),
            ("mixBlendMode", Str("multiply")),
            ("translate", Str("50% 0")),
            ("fontStyle", Str("italic")),
            ("color", Str("color-mix(in srgb, red, blue)")),
        ])?),
    )?;
    tree.layout()?;
    let card = tree.node(card)?;
    let paint = card.paint_props().unwrap();
    assert_eq!(paint.corner_curve, 5.0);
    assert_eq!(paint.box_shadows.len(), 2);
    assert!(!paint.box_shadows[0].inset);
    assert_eq!(paint.box_shadows[0].blur_sigma, 4.0);
    assert!(paint.box_shadows[1].inset);
    assert_eq!(paint.box_shadows[1].blur_sigma, 2.5);
    assert_eq!(paint.blur, 4.0);
    assert_eq!(paint.backdrop, 6.0);
    assert!(paint.color_filter.is_some());
    assert_eq!(paint.blend, scene::BlendMode::Multiply);
    assert!(
        matches!(&paint.gradient, Some(scene::Gradient::Linear { stops, .. }) if stops.len() > 2)
    );
    assert_eq!(card.transform().translate_x, 60.0);
    let label = tree.node(label)?.text().unwrap();
    assert_eq!(label.style.slant, scene::FontSlant::Italic);
    assert_eq!(label.color, [128, 0, 128, 255]);
    Ok(())
}

#[test]
fn spring_timing_drives_the_scene_transform() -> Result<(), Error> {
    let mut tree = Tree::new(MonoShaper::default());
    let root = tree.view()?;
    let child = tree.sized(20.0, 20.0)?;
    tree.add_child(root, child)?;
    let patch = |offset| {
        StylePatch::parse([
            ("translate", Number(offset)),
            ("transitionProperty", Str("transform")),
            ("transitionTimingFunction", Str("spring(170, 26, 1)")),
        ])
    };
    tree.set_inline_style(child, Some(patch(0.0)?))?;
    tree.layout()?;
    tree.set_inline_style(child, Some(patch(100.0)?))?;
    tree.flush_styles()?;
    assert!(tree.motion_active());
    tree.tick_motions(100.0);
    assert!((0.0..100.0).contains(&tree.node(child)?.transform().translate_x));
    tree.finish_motions();
    assert_eq!(tree.node(child)?.transform().translate_x, 100.0);
    assert!(!tree.needs_layout());
    Ok(())
}

#[test]
fn removing_transition_projects_the_new_value_and_stops_the_clock() -> Result<(), Error> {
    let mut tree = Tree::new(MonoShaper::default());
    let root = tree.view()?;
    let child = tree.sized(20.0, 20.0)?;
    tree.add_child(root, child)?;
    tree.set_class_str(child, "translate-x-0 transition-transform duration-500")?;
    tree.flush_styles()?;
    tree.set_class_str(child, "translate-x-10 transition-transform duration-500")?;
    tree.flush_styles()?;
    assert!(tree.motion_active());

    tree.set_class_str(child, "translate-x-4")?;
    tree.flush_styles()?;
    assert!(!tree.motion_active());
    tree.tick_motions(100.0);
    assert_eq!(tree.node(child)?.transform().translate_x, 16.0);
    Ok(())
}

#[test]
fn theme_and_state_patches_restyle_without_layout() -> Result<(), Error> {
    let mut tree = Tree::new(MonoShaper::default());
    let root = tree.view()?;
    let child = tree.sized(40.0, 40.0)?;
    tree.add_child(root, child)?;
    tree.set_class_str(child, "bg-primary")?;
    tree.set_state_style(
        child,
        StateStyle::Checked,
        Some(StylePatch::parse([("backgroundColor", Str("#f00"))])?),
    )?;
    tree.layout()?;

    let tokens = theme_vars::tokens_of(Some(
        r##"{"cssVars":{
        "light":{"primary":"#abc"},"dark":{"primary":"#def"}
    }}"##,
    ))
    .unwrap();
    tree.set_theme_tokens(&tokens);
    tree.set_dark(true);
    tree.flush_styles()?;
    assert_eq!(tree.color(child)?, Some([221, 238, 255, 255]));
    tree.set_node_state(child, NodeState::CHECKED)?;
    tree.flush_styles()?;
    assert_eq!(tree.color(child)?, Some([255, 0, 0, 255]));
    tree.set_node_state(child, NodeState::empty())?;
    tree.set_state_style(
        child,
        StateStyle::Hover,
        Some(StylePatch::parse([("backgroundColor", Str("#00f"))])?),
    )?;
    tree.set_state_bit(child, NodeState::HOVERED, true);
    tree.flush_styles()?;
    assert_eq!(tree.color(child)?, Some([0, 0, 255, 255]));
    tree.set_node_state(child, NodeState::DISABLED)?;
    tree.flush_styles()?;
    assert_eq!(tree.color(child)?, Some([221, 238, 255, 255]));
    assert!(!tree.needs_layout());
    Ok(())
}

#[test]
fn clear_classes_override_initial_border_outline_and_clip() -> Result<(), Error> {
    let mut tree = Tree::new(MonoShaper::default());
    let node = tree.clip(4.0)?;
    tree.set_stroke(node, 2.0, [0, 0, 0, 255])?;
    tree.node_mut(node)?.write_paint(|paint| {
        paint.outline_width = 3.0;
        paint.outline_color = [0, 0, 0, 255];
    });
    tree.set_class_str(node, "bg-white")?;
    tree.flush_styles()?;

    let initial = tree.node(node)?;
    assert_eq!(initial.borders().widths, [2.0; 4]);
    assert_eq!(initial.paint_props().unwrap().outline_width, 3.0);
    assert!(initial.paint_flags().contains(PaintFlags::CLIP));

    tree.set_class_str(node, "bg-white border-0 outline-none overflow-visible")?;
    tree.flush_styles()?;
    let cleared = tree.node(node)?;
    assert!(cleared.borders().is_empty());
    assert_eq!(cleared.paint_props().unwrap().outline_width, 0.0);
    assert!(!cleared.paint_flags().contains(PaintFlags::CLIP));
    Ok(())
}

#[test]
fn mixed_3d_transform_preserves_2d_translation() -> Result<(), Error> {
    let mut tree = Tree::new(MonoShaper::default());
    let node = tree.sized(80.0, 40.0)?;
    tree.set_tailwind_theme(Theme::from_json(r#"{"spacing": 1}"#).expect("one-point spacing"));
    tree.set_class_str(node, "rotate-x-45 translate-x-4")?;
    tree.layout()?;
    assert_eq!(tree.node(node)?.transform().translate_x, 4.0);
    Ok(())
}

#[test]
fn bulk_attach_resolves_positional_styles_for_every_child() -> Result<(), Error> {
    let mut tree = Tree::new(MonoShaper::default());
    let root = tree.view()?;
    let children = (0..200)
        .map(|_| {
            let child = tree.view()?;
            tree.set_class_str(child, "odd:bg-[#111111] even:bg-[#222222]")?;
            Ok(child)
        })
        .collect::<Result<Vec<_>, Error>>()?;
    tree.reconcile_range(root, &[], &children, None)?;
    tree.flush_styles()?;
    for (index, child) in children.into_iter().enumerate() {
        let shade = if index.is_multiple_of(2) { 0x11 } else { 0x22 };
        assert_eq!(
            tree.color(child)?,
            Some([shade, shade, shade, 255]),
            "child {index}"
        );
    }
    Ok(())
}

#[test]
fn hovered_styles_share_cache_entries_inside_scroll_and_stack() -> Result<(), Error> {
    let mut tree = Tree::new(MonoShaper::default());
    let root = tree.view()?;
    let scroll = tree.scroll()?;
    let stack = tree.stack()?;
    for parent in [scroll, stack] {
        tree.add_child(root, parent)?;
        // A direct grid item has an adjusted layout preset of its own.
        let content = tree.view()?;
        tree.add_child(parent, content)?;
        let first = tree.view()?;
        let second = tree.view()?;
        for child in [first, second] {
            tree.add_child(content, child)?;
            tree.set_class_str(child, "bg-black hover:bg-white")?;
        }
        tree.flush_styles()?;

        tree.set_state_bit(first, NodeState::HOVERED, true);
        tree.flush_styles()?;
        let cached = Rc::clone(
            tree.style
                .nodes
                .get(first.index)
                .and_then(|slot| slot.resolved.as_ref())
                .ok_or(Error::UnknownNode)?,
        );
        tree.set_state_bit(first, NodeState::HOVERED, false);
        tree.set_state_bit(second, NodeState::HOVERED, true);
        tree.flush_styles()?;

        let resolved = tree
            .style
            .nodes
            .get(second.index)
            .and_then(|slot| slot.resolved.as_ref())
            .ok_or(Error::UnknownNode)?;
        assert!(
            Rc::ptr_eq(&cached, resolved),
            "cache miss in {:?}",
            tree.node(parent)?.kind()
        );
        assert_eq!(tree.color(first)?, Some([0, 0, 0, 255]));
        assert_eq!(tree.color(second)?, Some([255, 255, 255, 255]));
    }
    Ok(())
}

#[test]
fn positional_single_inserts_scale_linearly() -> Result<(), Error> {
    let mut tree = Tree::new(MonoShaper::default());
    let root = tree.view()?;
    let list = tree.view()?;
    tree.add_child(root, list)?;
    let count = 1000usize;
    let mut children = Vec::with_capacity(count);
    let classes = "odd:bg-black even:bg-white first:border-t-2 last:border-b-4";
    for _ in 0..count {
        let child = tree.sized(20.0, 20.0)?;
        tree.add_child(list, child)?;
        tree.set_class_str(child, classes)?;
        children.push(child);
    }
    tree.flush_styles()?;
    let initial_resolves = tree.take_style_resolves();
    assert_eq!(
        initial_resolves, 1000,
        "expected one linear style resolve per mounted child, got {initial_resolves}"
    );

    let extra = tree.sized(20.0, 20.0)?;
    tree.add_child(list, extra)?;
    tree.set_class_str(extra, classes)?;
    tree.flush_styles()?;
    let resolves = tree.take_style_resolves();
    assert_eq!(
        resolves, 2,
        "expected only previous-last and new-last resolves, got {resolves}"
    );
    assert_eq!(tree.color(children[0])?, Some([0, 0, 0, 255]));
    assert_eq!(
        tree.node(children[0])?.borders().widths,
        [2.0, 0.0, 0.0, 0.0]
    );
    assert_eq!(tree.color(children[1])?, Some([255, 255, 255, 255]));
    assert_eq!(tree.node(children[1])?.borders().widths, [0.0; 4]);
    assert_eq!(
        tree.color(*children.last().unwrap())?,
        Some([255, 255, 255, 255])
    );
    assert_eq!(
        tree.node(*children.last().unwrap())?.borders().widths,
        [0.0; 4]
    );
    assert_eq!(tree.color(extra)?, Some([0, 0, 0, 255]));
    assert_eq!(tree.node(extra)?.borders().widths, [0.0, 0.0, 4.0, 0.0]);

    // Verify space-* parents still apply spacing to inserted children.
    let spaced = tree.column(0.0)?;
    tree.add_child(root, spaced)?;
    tree.set_class_str(spaced, "space-y-4")?;
    let first = tree.sized(20.0, 20.0)?;
    let second = tree.sized(20.0, 20.0)?;
    tree.add_child(spaced, first)?;
    tree.add_child(spaced, second)?;
    tree.layout()?;
    assert_eq!(tree.node(second)?.y(), 36.0);
    Ok(())
}

#[test]
fn outline_overflow_and_non_finite_width_emit_no_command() -> Result<(), Error> {
    let count_outlines = |list: &scene::DrawList| {
        list.commands
            .iter()
            .filter(|cmd| match cmd {
                scene::Command::Rect {
                    stroke_width,
                    color,
                    ..
                } => *stroke_width > 0.0 && *color == [0; 4],
                scene::Command::ShapedRect { paint, .. } => {
                    paint.stroke_width > 0.0 && paint.color == [0; 4]
                }
                _ => false,
            })
            .count()
    };

    for bad_width in [f32::MAX, f32::INFINITY, f32::NAN] {
        let mut tree = Tree::new(MonoShaper::default());
        let node = tree.sized(40.0, 20.0)?;
        tree.layout()?;
        tree.node_mut(node)?.write_paint(|paint| {
            paint.outline_width = bad_width;
            paint.outline_color = [255, 0, 0, 255];
        });
        assert_eq!(
            count_outlines(&tree.record()?),
            0,
            "width {bad_width:?} should emit no outline command"
        );
    }
    Ok(())
}

#[test]
fn outset_outline_is_not_culled_by_ancestor_clip() -> Result<(), Error> {
    let mut tree = Tree::new(MonoShaper::default());
    let root = tree.view()?;
    let owner = tree.view()?;
    tree.set_picture_owner(owner, true)?;
    let viewport = tree.row(0.0)?;
    tree.set_size(viewport, 100.0, 100.0)?;
    tree.set_class_str(viewport, "overflow-hidden")?;
    let spacer = tree.sized(102.0, 20.0)?;
    let child = tree.sized(20.0, 20.0)?;
    tree.add_child(root, owner)?;
    tree.add_child(owner, viewport)?;
    tree.add_child(viewport, spacer)?;
    tree.add_child(viewport, child)?;
    tree.layout()?;
    tree.node_mut(child)?.write_paint(|paint| {
        paint.outline_width = 4.0;
        paint.outline_color = [255, 0, 0, 255];
    });
    tree.record_layers()?;
    let has_outline = tree.layer_tree().pictures.iter().any(|picture| {
        picture.commands().iter().any(|cmd| {
            matches!(
                cmd,
                scene::Command::Rect {
                    x,
                    stroke_width,
                    color,
                    ..
                } if *stroke_width == 4.0 && *color == [0; 4] && (*x - 98.0).abs() < 1e-4
            )
        })
    });
    assert!(
        has_outline,
        "outset outline intersecting clip should not be culled: {:?}",
        tree.layer_tree().pictures
    );
    Ok(())
}

#[test]
fn retained_rect_radius_change_refreshes_outline_corners() -> Result<(), Error> {
    let mut tree = Tree::new(MonoShaper::default());
    let root = tree.view()?;
    let card = tree.sized(60.0, 30.0)?;
    tree.add_child(root, card)?;
    tree.set_class_str(card, "bg-red-500 outline-2 rounded-[4px]")?;
    tree.layout()?;
    tree.record_layers()?;

    // Arm the node's RectPaint on a color mutation, then mutate corner radius.
    tree.set_class_str(card, "bg-blue-500 outline-2 rounded-[4px]")?;
    tree.record_layers()?;
    tree.set_class_str(card, "bg-blue-500 outline-2 rounded-[10px]")?;
    tree.record_layers()?;
    tree.assert_full_scene_matches()
}

#[test]
fn lazy_inheritance_propagates_text_through_unstyled_containers() -> Result<(), Error> {
    let mut tree = Tree::new(MonoShaper::default());
    let root = tree.view()?;
    let styled = tree.view()?;
    let mid1 = tree.view()?;
    let mid2 = tree.view()?;
    let text = tree.text("hello", 16.0, [0, 0, 0, 255])?;
    tree.add_child(root, styled)?;
    tree.add_child(styled, mid1)?;
    tree.add_child(mid1, mid2)?;
    tree.add_child(mid2, text)?;

    tree.set_class_str(styled, "text-red-500 text-2xl font-bold")?;
    tree.flush_styles()?;

    assert!(tree.style.nodes.get(mid1.index).is_none());
    assert!(tree.style.nodes.get(mid2.index).is_none());
    let t = tree.node(text)?.text().unwrap();
    assert_eq!(t.color, [251, 44, 54, 255]);
    assert_eq!(t.font_size, 24.0);
    assert_eq!(t.style.weight, 700);

    tree.set_class_str(styled, "text-white text-xs")?;
    tree.flush_styles()?;
    assert!(tree.style.nodes.get(mid1.index).is_none());
    assert!(tree.style.nodes.get(mid2.index).is_none());
    let t = tree.node(text)?.text().unwrap();
    assert_eq!(t.color, [255, 255, 255, 255]);
    assert_eq!(t.font_size, 12.0);
    assert_eq!(t.style.weight, 400);
    Ok(())
}

#[test]
fn lazy_inheritance_propagates_and_reverts_rtl_through_unstyled_containers() -> Result<(), Error> {
    let mut tree = Tree::new(MonoShaper::default());
    let root = tree.view()?;
    let ancestor = tree.view()?;
    let mid1 = tree.view()?;
    let mid2 = tree.view()?;
    let text = tree.text("rtl", 14.0, [0, 0, 0, 255])?;
    tree.add_child(root, ancestor)?;
    tree.add_child(ancestor, mid1)?;
    tree.add_child(mid1, mid2)?;
    tree.add_child(mid2, text)?;

    tree.set_inline_style(
        ancestor,
        Some(StylePatch::parse([("direction", Str("rtl"))])?),
    )?;
    tree.flush_styles()?;
    assert!(tree.style.nodes.get(mid1.index).is_none());
    assert!(tree.style.nodes.get(mid2.index).is_none());
    assert_eq!(tree.node(mid1)?.style().direction, taffy::Direction::Rtl);
    assert_eq!(tree.node(mid2)?.style().direction, taffy::Direction::Rtl);
    assert_eq!(tree.node(text)?.style().direction, taffy::Direction::Rtl);
    assert!(tree.node(text)?.text().unwrap().style.direction_rtl);

    tree.set_inline_style(
        ancestor,
        Some(StylePatch::parse([("direction", Str("ltr"))])?),
    )?;
    tree.flush_styles()?;
    assert!(tree.style.nodes.get(mid1.index).is_none());
    assert!(tree.style.nodes.get(mid2.index).is_none());
    assert_eq!(tree.node(mid1)?.style().direction, taffy::Direction::Ltr);
    assert_eq!(tree.node(mid2)?.style().direction, taffy::Direction::Ltr);
    assert_eq!(tree.node(text)?.style().direction, taffy::Direction::Ltr);
    assert!(!tree.node(text)?.text().unwrap().style.direction_rtl);
    Ok(())
}

#[test]
fn dynamic_reparenting_of_unstyled_subtree_updates_inherited_text_and_rtl() -> Result<(), Error> {
    let mut tree = Tree::new(MonoShaper::default());
    let root = tree.view()?;
    let styled = tree.view()?;
    let plain_host = tree.view()?;
    tree.set_class_str(styled, "text-red-500")?;
    tree.set_inline_style(
        styled,
        Some(StylePatch::parse([("direction", Str("rtl"))])?),
    )?;
    tree.add_child(root, styled)?;
    tree.add_child(root, plain_host)?;

    let subtree = tree.view()?;
    let text = tree.text("moved", 14.0, [0, 0, 0, 255])?;
    tree.add_child(subtree, text)?;
    tree.add_child(plain_host, subtree)?;
    tree.flush_styles()?;
    assert!(!tree.node(text)?.text().unwrap().style.direction_rtl);
    assert_eq!(tree.node(text)?.text().unwrap().color, [0, 0, 0, 255]);

    // Move unstyled subtree under styled RTL+red ancestor.
    tree.add_child(styled, subtree)?;
    tree.flush_styles()?;
    assert!(tree.style.nodes.get(subtree.index).is_none());
    assert_eq!(tree.node(subtree)?.style().direction, taffy::Direction::Rtl);
    assert!(tree.node(text)?.text().unwrap().style.direction_rtl);
    assert_eq!(tree.node(text)?.text().unwrap().color, [251, 44, 54, 255]);

    // Move back under plain LTR host.
    tree.add_child(plain_host, subtree)?;
    tree.flush_styles()?;
    assert_eq!(tree.node(subtree)?.style().direction, taffy::Direction::Ltr);
    assert!(!tree.node(text)?.text().unwrap().style.direction_rtl);
    assert_eq!(tree.node(text)?.text().unwrap().color, [0, 0, 0, 255]);
    Ok(())
}

#[test]
fn border_overrides_merge_per_physical_side_and_restore() -> Result<(), Error> {
    let red = [255, 0, 0, 255];
    let blue = [43, 127, 255, 255];
    let mut tree = Tree::new(MonoShaper::default());
    let root = tree.view()?;
    let node = tree.sized(80.0, 40.0)?;
    tree.add_child(root, node)?;
    tree.set_stroke(node, 2.0, red)?;

    // Single physical width override preserves the other three sides and restores on removal.
    // Note: Tailwind's `border-t-0` also emits `Decl::CurrentColor(BorderColor)` per preflight.
    tree.set_class_str(node, "border-t-0")?;
    tree.flush_styles()?;
    assert_eq!(tree.node(node)?.borders().widths, [0.0, 2.0, 2.0, 2.0]);
    tree.set_class_str(node, "")?;
    tree.flush_styles()?;
    assert_eq!(tree.node(node)?.borders().widths, [2.0; 4]);
    assert_eq!(tree.node(node)?.borders().colors, [red; 4]);

    // Inline `borderTopWidth: 0` implies `currentColor` only on the top side; the other three stay red.
    tree.set_inline_style(
        node,
        Some(StylePatch::parse([("borderTopWidth", Number(0.0))])?),
    )?;
    tree.flush_styles()?;
    assert_eq!(tree.node(node)?.borders().widths, [0.0, 2.0, 2.0, 2.0]);
    assert_eq!(
        tree.node(node)?.borders().colors,
        [[0, 0, 0, 255], red, red, red]
    );
    tree.set_inline_style(node, None)?;

    // Logical border width override resolves by direction (LTR: left, RTL: right).
    tree.set_class_str(node, "border-s-0")?;
    tree.flush_styles()?;
    assert_eq!(tree.node(node)?.borders().widths, [2.0, 2.0, 2.0, 0.0]);
    tree.set_inline_style(root, Some(StylePatch::parse([("direction", Str("rtl"))])?))?;
    tree.flush_styles()?;
    assert_eq!(tree.node(node)?.borders().widths, [2.0, 0.0, 2.0, 2.0]);
    tree.set_inline_style(root, None)?;

    // Single physical color override preserves the other three colors and all widths.
    tree.set_class_str(node, "border-t-blue-500")?;
    tree.flush_styles()?;
    assert_eq!(tree.node(node)?.borders().widths, [2.0; 4]);
    assert_eq!(tree.node(node)?.borders().colors, [blue, red, red, red]);

    // `border-none` collapses all four widths to zero (dropping empty paint storage).
    tree.set_class_str(node, "border-t-blue-500 border-none")?;
    tree.flush_styles()?;
    assert_eq!(tree.node(node)?.borders().widths, [0.0; 4]);
    Ok(())
}

#[test]
fn corner_overrides_merge_per_physical_corner_and_restore() -> Result<(), Error> {
    let mut tree = Tree::new(MonoShaper::default());
    let root = tree.view()?;
    let node = tree.sized(80.0, 40.0)?;
    tree.add_child(root, node)?;
    tree.set_radius(node, 12.0)?;

    tree.set_class_str(node, "rounded-tl-none")?;
    tree.flush_styles()?;
    let paint = tree.node(node)?.paint_props().unwrap();
    assert_eq!(paint.corner_radii, Some([0.0, 12.0, 12.0, 12.0]));

    // Logical start-start corner resolves by direction (LTR: top-left, RTL: top-right).
    tree.set_class_str(node, "rounded-ss-none")?;
    tree.flush_styles()?;
    assert_eq!(
        tree.node(node)?.paint_props().unwrap().corner_radii,
        Some([0.0, 12.0, 12.0, 12.0])
    );
    tree.set_inline_style(root, Some(StylePatch::parse([("direction", Str("rtl"))])?))?;
    tree.flush_styles()?;
    assert_eq!(
        tree.node(node)?.paint_props().unwrap().corner_radii,
        Some([12.0, 0.0, 12.0, 12.0])
    );

    // Removing the class restores the uniform initial radius.
    tree.set_class_str(node, "")?;
    tree.flush_styles()?;
    let restored = tree.node(node)?.paint_props().unwrap();
    assert_eq!(restored.corner_radius, 12.0);
    assert_eq!(restored.corner_radii, None);
    Ok(())
}

#[test]
fn outline_and_perspective_merge_independently_onto_initial_state() -> Result<(), Error> {
    let mut tree = Tree::new(MonoShaper::default());
    let root = tree.view()?;
    let node = tree.sized(80.0, 40.0)?;
    tree.add_child(root, node)?;
    tree.node_mut(node)?.write_paint(|paint| {
        paint.outline_width = 3.0;
        paint.outline_color = [255, 0, 0, 255];
        paint.outline_style = scene::StrokeLineStyle::Dashed;
        paint.outline_offset = 1.0;
    });
    tree.set_transform(node, 20.0, 0.0, 0.0, 1.0)?;

    // Single outline subproperty leaves initial width, color, and style intact.
    tree.set_class_str(node, "outline-offset-4")?;
    tree.flush_styles()?;
    let paint = tree.node(node)?.paint_props().unwrap();
    assert_eq!(paint.outline_width, 3.0);
    assert_eq!(paint.outline_color, [255, 0, 0, 255]);
    assert_eq!(paint.outline_style, scene::StrokeLineStyle::Dashed);
    assert_eq!(paint.outline_offset, 4.0);

    // `perspective-[500px]` sets only `child_perspective`, keeping initial `translate_x`.
    tree.set_class_str(node, "perspective-[500px]")?;
    tree.flush_styles()?;
    let t = tree.node(node)?.transform();
    assert_eq!(t.translate_x, 20.0);
    assert_eq!(t.child_perspective, Some(500.0));

    // Switching to `perspective-none` clears only `child_perspective`.
    tree.set_class_str(node, "perspective-none")?;
    tree.flush_styles()?;
    let t = tree.node(node)?.transform();
    assert_eq!(t.translate_x, 20.0);
    assert_eq!(t.child_perspective, None);
    Ok(())
}
