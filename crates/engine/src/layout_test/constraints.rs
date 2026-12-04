//! Post-layout geometry, input policies and observer contracts.
use super::*;
use crate::style::{Declaration, PointerEvents, Property, Style};
use crate::tree::{
    AnchorAlign, AnchorBoundary, AnchorConstraint, BoundsLink, BoundsLinkMode, Constraint, Side,
};

#[test]
fn sibling_hit_policies_control_the_box_and_its_children() -> Result<(), crate::Error> {
    let mut tree = Tree::new(MonoShaper::default());
    let root = tree.stack()?;
    let under = tree.sized(100., 40.)?;
    let over = tree.sized(100., 40.)?;
    let child = tree.sized(20., 20.)?;
    tree.set_pointer_target(under)?;
    tree.set_pointer_target(child)?;
    tree.add_child(root, under)?;
    tree.add_child(root, over)?;
    tree.add_child(over, child)?;
    for (policy, corner, middle) in [
        (PointerEvents::None, under, under),
        (PointerEvents::BoxNone, child, under),
        (PointerEvents::BoxOnly, over, over),
        (PointerEvents::Opaque, child, over),
    ] {
        let style = Style::fragment(vec![Declaration::Set(Property::PointerEvents(policy))])?;
        tree.set_style(over, style)?;
        tree.layout()?;
        let mut path = crate::input::HitPath::default();
        for (x, expected) in [(4., corner), (70., middle)] {
            tree.hit_path(x, 4., &mut path);
            assert_eq!(path.leaf(), Some(expected), "{policy:?} at {x}");
        }
    }
    Ok(())
}

#[test]
fn underline_follows_the_wrapped_tab_and_notifies_only_changed_rects() -> Result<(), crate::Error> {
    let mut tree = Tree::new(MonoShaper::default());
    let row = tree.row(0.)?;
    tree.set_wrap(row, true)?;
    let first = tree.sized(60., 26.)?;
    let selected = tree.sized(70., 24.)?;
    let marker = tree.sized(0., 0.)?;
    tree.set_position(marker, true)?;
    for id in [first, selected, marker] {
        tree.add_child(row, id)?;
    }
    tree.set_constraint(
        marker,
        Some(Constraint::Bounds(BoundsLink {
            target: selected,
            space: row,
            animate: None,
            mode: BoundsLinkMode::Underline {
                height: 2.,
                inset_x: 1.,
            },
        })),
    )?;
    tree.observe_rect(marker)?;
    let mut rows = Vec::new();
    for width in [180., 90., 150.] {
        tree.set_viewport(0., 0., width, 100.)?;
        tree.set_size(row, width, 60.)?;
        tree.layout()?;
        let tab = tree.scene_rect(selected)?;
        let ink = tree.scene_rect(marker)?;
        rows.push(tab.y);
        assert_eq!(
            (ink.x, ink.y, ink.w, ink.h),
            (tab.x + 1., tab.y + tab.h - 2., tab.w - 2., 2.)
        );
        assert_eq!(tree.take_rect_changes().len(), 1);
        assert!(tree.take_rect_changes().is_empty());
    }
    assert!(rows[1] > rows[0] && rows[2] == rows[0]);
    Ok(())
}

#[test]
fn anchor_flips_inside_safe_area_and_matches_width_after_resize() -> Result<(), crate::Error> {
    let mut tree = Tree::new(MonoShaper::default());
    let root = tree.column(0.)?;
    let anchor = tree.sized(35., 20.)?;
    let panel = tree.sized(60., 40.)?;
    tree.set_position(anchor, true)?;
    tree.set_position(panel, true)?;
    tree.set_inset(
        anchor,
        crate::tree::Inset {
            right: Some(2.),
            bottom: Some(5.),
            top: None,
            left: None,
        },
    )?;
    tree.add_child(root, anchor)?;
    tree.add_child(root, panel)?;
    tree.set_constraint(
        panel,
        Some(Constraint::Anchor(AnchorConstraint {
            anchor: crate::tree::AnchorTarget::Node(anchor),
            side: Side::Bottom,
            align: AnchorAlign::Start,
            boundary: AnchorBoundary::SafeArea,
            offset: [0., 0.],
            flip: true,
            shift: true,
            match_width: true,
        })),
    )?;
    for width in [200., 135.] {
        tree.set_safe_area(width, 100., 8., 4., 8., 4.)?;
        tree.set_viewport(0., 0., width, 100.)?;
        tree.set_size(root, width, 100.)?;
        tree.layout()?;
        let trigger = tree.scene_rect(anchor)?;
        let menu = tree.scene_rect(panel)?;
        assert_eq!(menu.w, trigger.w);
        assert_eq!(menu.y + menu.h, trigger.y);
        assert_eq!(menu.x + menu.w, width - 8.);
        assert!(!tree.needs_layout());
    }
    Ok(())
}

#[test]
fn pager_rebases_selected_page_after_children_are_laid_out() -> Result<(), crate::Error> {
    let mut tree = Tree::new(MonoShaper::default());
    let scroll = tree.scroll()?;
    tree.set_scroll_axis(scroll, crate::motion::ScrollAxis::Horizontal)?;
    let body = tree.sized(900., 40.)?;
    tree.add_child(scroll, body)?;
    tree.set_page_anchor(scroll, Some(2))?;
    for width in [140., 95., 155.] {
        tree.set_axis_size(scroll, AxisSize::Points(width), AxisSize::Points(40.))?;
        tree.set_viewport(0., 0., width, 40.)?;
        tree.layout()?;
        assert_eq!(tree.scroll_offset(scroll)?.0, 2. * width);
    }
    Ok(())
}

#[test]
fn named_groups_cross_other_groups_but_stop_at_a_matching_name() -> Result<(), crate::Error> {
    use crate::tree::NodeState;
    let mut tree = Tree::new(MonoShaper::default());
    let outer = tree.column(0.)?;
    let middle = tree.column(0.)?;
    let inner = tree.column(0.)?;
    let label = tree.sized(10., 10.)?;
    tree.add_child(outer, middle)?;
    tree.add_child(middle, inner)?;
    tree.add_child(inner, label)?;
    tree.set_group(outer, Some("tool".into()))?;
    tree.set_group(middle, Some("row".into()))?;
    tree.set_class(label, "bg-[#112233] group-selected/tool:bg-[#336699]")?;
    tree.layout()?;
    tree.set_component_state(outer, NodeState::SELECTED)?;
    tree.flush_styles()?;
    assert_eq!(tree.color(label)?, Some([51, 102, 153, 255]));
    tree.set_group(inner, Some("tool".into()))?;
    tree.flush_styles()?;
    assert_eq!(tree.color(label)?, Some([17, 34, 51, 255]));
    Ok(())
}

#[test]
fn pager_indicator_uses_local_geometry_across_scaled_and_wrapped_tabs() -> Result<(), crate::Error>
{
    let mut tree = Tree::new(MonoShaper::default());
    let root = tree.column(0.)?;
    let list = tree.row(0.)?;
    let pager = tree.scroll_with(crate::motion::ScrollAxis::Horizontal)?;
    let content = tree.sized(300., 30.)?;
    tree.add_child(pager, content)?;
    tree.set_axis_size(pager, AxisSize::Points(100.), AxisSize::Points(30.))?;
    tree.set_size(list, 100., 60.)?;
    tree.set_wrap(list, true)?;
    tree.set_style(
        list,
        Style::fragment(vec![
            Declaration::Set(Property::ScaleX(2.)),
            Declaration::Set(Property::ScaleY(2.)),
        ])?,
    )?;
    tree.add_child(root, list)?;
    tree.add_child(root, pager)?;
    let first = tree.sized(60., 24.)?;
    let next = tree.sized(70., 24.)?;
    let marker = tree.sized(0., 0.)?;
    tree.set_position(marker, true)?;
    for node in [first, next, marker] {
        tree.add_child(list, node)?;
    }
    let spec = BoundsLink {
        target: first,
        space: list,
        mode: BoundsLinkMode::MatchRect,
        animate: Some((220., 30.)),
    };
    tree.set_constraint(marker, Some(Constraint::Bounds(spec)))?;
    tree.set_bounds_pager(marker, Some((pager, vec![first, next])))?;
    tree.set_viewport(0., 0., 130., 120.)?;
    tree.layout()?;
    tree.set_scroll_offset(pager, 50., 0.)?;
    tree.solve_post_layout_constraints()?;
    let a = tree.scene_rect(first)?;
    let b = tree.scene_rect(next)?;
    let m = tree.scene_rect(marker)?;
    assert!(b.y > a.y);
    assert_eq!(
        (m.x, m.y, m.w, m.h),
        (
            (a.x + b.x) * 0.5,
            (a.y + b.y) * 0.5,
            (a.w + b.w) * 0.5,
            (a.h + b.h) * 0.5
        )
    );
    tree.set_constraint(
        marker,
        Some(Constraint::Bounds(BoundsLink {
            target: next,
            ..spec
        })),
    )?;
    tree.set_scroll_offset(pager, 75., 0.)?;
    tree.layout()?;
    let m = tree.scene_rect(marker)?;
    assert!((m.y - (a.y + (b.y - a.y) * 0.75)).abs() < 0.01);
    assert!(!tree.motion_active());
    tree.remove(list, marker)?;
    tree.layout()?;
    assert!(!tree.motion_active());
    Ok(())
}

#[test]
fn reparenting_recomputes_queries_with_unchanged_container_sizes() -> Result<(), crate::Error> {
    let mut tree = Tree::new(MonoShaper::default());
    let root = tree.column(0.)?;
    let wide = tree.sized(900., 40.)?;
    let narrow = tree.sized(120., 40.)?;
    let label = tree.sized(20., 20.)?;
    for node in [wide, narrow] {
        tree.set_style(
            node,
            Style::fragment(vec![Declaration::Set(Property::ContainerType(
                crate::style::ContainerType::InlineSize,
            ))])?,
        )?;
        tree.add_child(root, node)?;
    }
    tree.add_child(wide, label)?;
    tree.set_class(label, "bg-[#112233] @md:bg-[#336699]")?;
    tree.set_viewport(0., 0., 1000., 100.)?;
    tree.layout()?;
    assert_eq!(tree.color(label)?, Some([51, 102, 153, 255]));
    tree.remove(wide, label)?;
    tree.add_child(narrow, label)?;
    tree.layout()?;
    assert_eq!(tree.color(label)?, Some([17, 34, 51, 255]));
    Ok(())
}

fn inline_size_container() -> Result<Style, crate::Error> {
    Ok(Style::fragment(vec![Declaration::Set(
        Property::ContainerType(crate::style::ContainerType::InlineSize),
    )])?)
}

#[test]
fn scoped_container_queries_only_invalidate_consumers_crossing_a_breakpoint()
-> Result<(), crate::Error> {
    let mut tree = Tree::new(MonoShaper::default());
    let container = tree.column(0.)?;
    tree.set_size(container, 600., 80.)?;
    tree.set_style(container, inline_size_container()?)?;
    let narrow = tree.sized(10., 10.)?;
    let wide = tree.sized(10., 10.)?;
    for (id, threshold) in [(narrow, 500.), (wide, 700.)] {
        tree.add_child(container, id)?;
        tree.set_class(id, "bg-[#112233] @md:bg-[#336699]")?;
        let mut env = tree.style_environment().clone();
        env.breakpoints[1] = threshold;
        tree.set_node_style_environment(id, Some(env))?;
    }
    tree.layout()?;
    assert_eq!(tree.color(narrow)?, Some([51, 102, 153, 255]));
    assert_eq!(tree.color(wide)?, Some([17, 34, 51, 255]));
    tree.take_style_resolves();
    tree.set_size(container, 605., 80.)?;
    tree.layout()?;
    assert_eq!(tree.take_style_resolves(), 0);
    let mut env = tree.style_environment().clone();
    env.breakpoints[1] = 595.;
    tree.set_node_style_environment(wide, Some(env))?;
    tree.layout()?;
    assert_eq!(tree.color(wide)?, Some([51, 102, 153, 255]));
    tree.set_size(container, 580., 80.)?;
    tree.layout()?;
    assert_eq!(tree.color(narrow)?, Some([51, 102, 153, 255]));
    assert_eq!(tree.color(wide)?, Some([17, 34, 51, 255]));
    Ok(())
}

#[test]
fn nested_container_queries_settle_in_one_layout_call() -> Result<(), crate::Error> {
    let mut tree = Tree::new(MonoShaper::default());
    let root = tree.column(0.)?;
    let outer = tree.column(0.)?;
    let inner = tree.column(0.)?;
    let leaf = tree.sized(10., 10.)?;
    tree.add_child(root, outer)?;
    tree.add_child(outer, inner)?;
    tree.add_child(inner, leaf)?;
    tree.set_style(root, inline_size_container()?)?;
    tree.set_class(root, "w-[900px]")?;
    tree.set_style(outer, inline_size_container()?)?;
    tree.set_class(outer, "w-[400px] @md:w-[850px]")?;
    tree.set_style(inner, inline_size_container()?)?;
    tree.set_class(inner, "w-[400px] @md:w-[800px]")?;
    tree.set_class(leaf, "bg-[#112233] @md:bg-[#336699]")?;
    tree.layout()?;
    assert_eq!(tree.rect(inner)?.w, 800.);
    assert_eq!(tree.color(leaf)?, Some([51, 102, 153, 255]));
    assert!(!tree.needs_layout());
    Ok(())
}

#[test]
fn singleton_constraint_rejects_self_and_descendant_anchors() -> Result<(), crate::Error> {
    let mut tree = Tree::new(MonoShaper::default());
    let panel = tree.column(0.)?;
    let child = tree.sized(20., 10.)?;
    tree.add_child(panel, child)?;
    for anchor in [panel, child] {
        assert!(matches!(
            tree.set_constraint(
                panel,
                Some(Constraint::Anchor(AnchorConstraint {
                    anchor: crate::tree::AnchorTarget::Node(anchor),
                    side: Side::Bottom,
                    align: AnchorAlign::Start,
                    boundary: AnchorBoundary::Viewport,
                    offset: [0., 0.],
                    flip: false,
                    shift: false,
                    match_width: false,
                }))
            ),
            Err(crate::Error::NotAChild)
        ));
    }
    tree.layout()?;
    Ok(())
}

#[test]
fn anchor_match_width_commits_wrapped_padded_panel_and_positioned_child() -> Result<(), crate::Error>
{
    let mut tree = Tree::new(MonoShaper::default());
    let root = tree.column(0.)?;
    tree.set_viewport(0., 0., 300., 240.)?;
    let trigger = tree.sized(60., 20.)?;
    let panel = tree.column(0.)?;
    let text = tree.text("one two three four five six seven", 10., [0, 0, 0, 255])?;
    let badge = tree.sized(8., 6.)?;
    tree.set_class(panel, "absolute p-[10%]")?;
    tree.set_class(badge, "absolute right-0 bottom-0")?;
    tree.add_child(root, trigger)?;
    tree.add_child(root, panel)?;
    tree.add_child(panel, text)?;
    tree.add_child(panel, badge)?;
    tree.set_constraint(
        panel,
        Some(Constraint::Anchor(AnchorConstraint {
            anchor: crate::tree::AnchorTarget::Node(trigger),
            side: Side::Bottom,
            align: AnchorAlign::Start,
            boundary: AnchorBoundary::Viewport,
            offset: [0., 0.],
            flip: false,
            shift: false,
            match_width: true,
        })),
    )?;
    tree.observe_rect(panel)?;
    let mut heights = Vec::new();
    for width in [60., 120.] {
        tree.set_size(trigger, width, 20.)?;
        tree.layout()?;
        let panel = tree.scene_rect(panel)?;
        let label = tree.scene_rect(text)?;
        let badge = tree.scene_rect(badge)?;
        assert_eq!(panel.w, width);
        assert_eq!(label.x - panel.x, width * 0.1);
        assert_eq!(label.w, width * 0.8);
        assert_eq!(panel.h, label.h + width * 0.2);
        assert_eq!(badge.x + badge.w, panel.x + panel.w);
        assert_eq!(badge.y + badge.h, panel.y + panel.h);
        heights.push(label.h);
    }
    assert!(heights[0] > heights[1]);
    assert_eq!(tree.take_rect_changes().len(), 1);
    assert!(tree.take_rect_changes().is_empty());
    tree.set_transform(trigger, 0., 15., 0., 1.)?;
    tree.solve_post_layout_constraints()?;
    let moved = tree.take_rect_changes();
    assert_eq!(moved.len(), 1);
    assert_eq!(moved[0].1.scene_y, 35.);
    Ok(())
}

#[test]
fn bounds_spring_notifies_on_ticks_and_keeps_velocity_through_both_retargets()
-> Result<(), crate::Error> {
    use crate::motion::{Simulation, Spring};
    let mut tree = Tree::new(MonoShaper::default());
    let row = tree.row(0.)?;
    let a = tree.sized(40., 20.)?;
    let b = tree.sized(60., 20.)?;
    let c = tree.sized(30., 20.)?;
    let marker = tree.sized(0., 0.)?;
    tree.set_position(marker, true)?;
    for id in [a, b, c, marker] {
        tree.add_child(row, id)?;
    }
    let spec = BoundsLink {
        target: a,
        space: row,
        mode: BoundsLinkMode::MatchRect,
        animate: Some((220., 30.)),
    };
    let link = |target| Some(Constraint::Bounds(BoundsLink { target, ..spec }));
    tree.set_constraint(marker, link(a))?;
    tree.observe_rect(marker)?;
    tree.layout()?;
    tree.take_rect_changes();

    tree.set_constraint(marker, link(b))?;
    tree.layout()?;
    let original = Spring {
        x0: 0.,
        v0: 0.,
        target: 40.,
        stiffness: 220.,
        damping: 30.,
    };
    tree.tick_motions(30.);
    tree.solve_post_layout_constraints()?;
    let spring_x = tree.scene_rect(marker)?.x;
    assert!((spring_x - original.x(30.)).abs() < 0.01);
    assert_eq!(tree.take_rect_changes().len(), 1);
    assert!(tree.take_rect_changes().is_empty());

    // Style moves the target without replacing the constraint.
    tree.set_transform(b, 20., 0., 0., 1.)?;
    tree.solve_post_layout_constraints()?;
    assert!((tree.scene_rect(marker)?.x - spring_x).abs() < 0.01);
    let retarget = Spring {
        x0: original.x(30.),
        v0: original.dx(30.),
        target: 60.,
        ..original
    };
    tree.tick_motions(50.);
    tree.solve_post_layout_constraints()?;
    assert!((tree.scene_rect(marker)?.x - retarget.x(20.)).abs() < 0.01);
    assert_eq!(tree.take_rect_changes().len(), 1);

    tree.set_constraint(marker, link(c))?;
    tree.layout()?;
    let switched = Spring {
        x0: retarget.x(20.),
        v0: retarget.dx(20.),
        target: 100.,
        ..original
    };
    tree.tick_motions(70.);
    tree.solve_post_layout_constraints()?;
    assert!((tree.scene_rect(marker)?.x - switched.x(20.)).abs() < 0.01);
    assert_eq!(tree.take_rect_changes().len(), 1);
    Ok(())
}

#[test]
fn content_box_anchor_match_width_accounts_for_padding_and_border() -> Result<(), crate::Error> {
    let mut tree = Tree::new(MonoShaper::default());
    let root = tree.column(0.)?;
    tree.set_viewport(0., 0., 300., 240.)?;
    let trigger = tree.sized(100., 20.)?;
    let panel = tree.column(0.)?;
    let text = tree.text("one two three four", 10., [0, 0, 0, 255])?;
    let badge = tree.sized(8., 6.)?;
    tree.set_class(panel, "absolute p-[10%] border-[2px]")?;
    tree.set_style(
        panel,
        Style::fragment(vec![Declaration::Set(Property::BoxSizing(
            crate::style::BoxSizingMode::ContentBox,
        ))])?,
    )?;
    tree.set_class(badge, "absolute right-0 bottom-0")?;
    tree.add_child(root, trigger)?;
    tree.add_child(root, panel)?;
    tree.add_child(panel, text)?;
    tree.add_child(panel, badge)?;
    tree.set_constraint(
        panel,
        Some(Constraint::Anchor(AnchorConstraint {
            anchor: crate::tree::AnchorTarget::Node(trigger),
            side: Side::Bottom,
            align: AnchorAlign::Start,
            boundary: AnchorBoundary::Viewport,
            offset: [0., 0.],
            flip: false,
            shift: false,
            match_width: true,
        })),
    )?;
    tree.layout()?;
    let panel_rect = tree.scene_rect(panel)?;
    let label_rect = tree.scene_rect(text)?;
    let badge_rect = tree.scene_rect(badge)?;
    // Border-box width must match trigger (100pt): 100 - 2*(10% + 2px border) = 76pt content.
    assert!((panel_rect.w - 100.).abs() < 0.01);
    assert!((label_rect.x - panel_rect.x - 12.).abs() < 0.01);
    assert!((label_rect.w - 76.).abs() < 0.01);
    assert!((badge_rect.x + badge_rect.w - (panel_rect.x + panel_rect.w - 2.)).abs() < 0.01);

    // Definite height override under ContentBox must also yield total height `definite.height`.
    let measured = tree.measure_panel(
        panel,
        SubtreeSpace::Definite {
            width: 100.,
            height: Some(80.),
        },
    )?;
    assert!((measured.0 - 100.).abs() < 0.01);
    assert!((measured.1 - 80.).abs() < 0.01);
    Ok(())
}

#[test]
fn deep_container_queries_converge_and_oscillating_queries_terminate() -> Result<(), crate::Error> {
    // 7 nested containers exceed the old 4-pass limit cleanly and settle in 1 layout() call.
    let mut tree = Tree::new(MonoShaper::default());
    tree.set_viewport(0., 0., 1200., 200.)?;
    let root = tree.column(0.)?;
    tree.set_style(root, inline_size_container()?)?;
    tree.set_class(root, "w-[900px]")?;
    let mut parent = root;
    let mut nodes = Vec::new();
    for _ in 0..7 {
        let child = tree.column(0.)?;
        tree.set_style(child, inline_size_container()?)?;
        tree.set_class(child, "w-[400px] @md:w-[880px]")?;
        tree.add_child(parent, child)?;
        nodes.push(child);
        parent = child;
    }
    let leaf = tree.sized(10., 10.)?;
    tree.set_class(leaf, "bg-[#112233] @md:bg-[#336699]")?;
    tree.add_child(parent, leaf)?;
    tree.layout()?;
    for &node in &nodes {
        assert_eq!(tree.rect(node)?.w, 880.);
    }
    assert_eq!(tree.color(leaf)?, Some([51, 102, 153, 255]));
    assert!(!tree.needs_layout());

    // Oscillating container width cycle (child flips between narrow/wide breakpoints) must stop cleanly.
    let mut osc = Tree::new(MonoShaper::default());
    osc.set_viewport(0., 0., 1200., 200.)?;
    let box_a = osc.column(0.)?;
    let trigger = osc.column(0.)?;
    osc.set_style(box_a, inline_size_container()?)?;
    osc.add_child(box_a, trigger)?;
    // When box_a is narrow (< md), trigger is 800px widening box_a; when box_a >= md, trigger shrinks to 400px!
    osc.set_class(trigger, "w-[800px] @md:w-[400px]")?;
    osc.layout()?;
    assert!(osc.rect(box_a)?.w >= 0.);
    Ok(())
}

#[test]
fn set_bounds_pager_validates_cycles_and_orders_target_constraints() -> Result<(), crate::Error> {
    let mut tree = Tree::new(MonoShaper::default());
    let root = tree.column(0.)?;
    tree.set_viewport(0., 0., 400., 200.)?;
    let pager = tree.scroll_with(crate::motion::ScrollAxis::Horizontal)?;
    let pager_content = tree.sized(400., 20.)?;
    tree.add_child(pager, pager_content)?;
    tree.set_axis_size(pager, AxisSize::Points(100.), AxisSize::Points(20.))?;

    let row = tree.row(0.)?;
    let tab1 = tree.sized(60., 20.)?;
    let tab2 = tree.sized(60., 20.)?;
    let marker = tree.sized(0., 0.)?;
    let panel = tree.column(0.)?;
    let nested_in_panel = tree.sized(20., 20.)?;
    tree.set_position(marker, true)?;
    tree.set_position(tab2, true)?;
    tree.set_position(panel, true)?;
    tree.add_child(root, row)?;
    tree.add_child(root, pager)?;
    tree.add_child(panel, nested_in_panel)?;
    // Register `marker` BEFORE `tab2` so ordering must flip them via pager dependency.
    for id in [tab1, marker, tab2, panel] {
        tree.add_child(row, id)?;
    }

    tree.set_constraint(
        marker,
        Some(Constraint::Bounds(BoundsLink {
            target: tab1,
            space: row,
            mode: BoundsLinkMode::MatchRect,
            animate: None,
        })),
    )?;
    tree.set_constraint(
        tab2,
        Some(Constraint::Bounds(BoundsLink {
            target: tab1,
            space: row,
            mode: BoundsLinkMode::MatchRect,
            animate: None,
        })),
    )?;
    tree.set_constraint(
        panel,
        Some(Constraint::Anchor(AnchorConstraint {
            anchor: crate::tree::AnchorTarget::Node(marker),
            side: Side::Bottom,
            align: AnchorAlign::Start,
            boundary: AnchorBoundary::Viewport,
            offset: [0., 0.],
            flip: false,
            shift: false,
            match_width: false,
        })),
    )?;

    // Self-containment inside marker must fail cleanly.
    let marker_child = tree.sized(10., 10.)?;
    tree.add_child(marker, marker_child)?;
    assert!(matches!(
        tree.set_bounds_pager(marker, Some((pager, vec![marker_child]))),
        Err(crate::Error::NotAChild)
    ));
    // Target nested under `panel` (which depends on `marker`) creates a pager cycle -> rejected.
    assert!(matches!(
        tree.set_bounds_pager(marker, Some((pager, vec![tab1, nested_in_panel]))),
        Err(crate::Error::NotAChild)
    ));

    // Valid pager targets where `tab2` is itself constrained: `tab2` must settle before `marker`.
    tree.set_bounds_pager(marker, Some((pager, vec![tab1, tab2])))?;
    tree.set_transform(tab1, 30., 0., 0., 1.)?;
    tree.layout()?;
    tree.set_scroll_offset(pager, 100., 0.)?;
    tree.solve_post_layout_constraints()?;
    let t1 = tree.scene_rect(tab1)?;
    let t2 = tree.scene_rect(tab2)?;
    let m = tree.scene_rect(marker)?;
    assert_eq!((t2.x, t2.y, t2.w, t2.h), (t1.x, t1.y, t1.w, t1.h));
    assert_eq!((m.x, m.y, m.w, m.h), (t2.x, t2.y, t2.w, t2.h));
    Ok(())
}
