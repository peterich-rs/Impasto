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
