use impasto_engine::{
    input::{Phase, PointerEvent, RecognizerSet, ScrollPhase as WheelPhase},
    motion::{
        OverscrollMode, PullMode, ScrollAccept, ScrollAxis, ScrollPhase, ScrollPhysics, SnapAlign,
        SnapGrid,
    },
    tree::{Gesture, Tree},
};

fn mono() -> impasto_engine::text::MonoShaper {
    impasto_engine::text::MonoShaper::default()
}

fn event(phase: Phase, x: f32, y: f32, time: f64) -> PointerEvent {
    PointerEvent::new(phase, x, y, time)
}

/// A refresh header sits above the in-flow content. The viewport clips it until
/// overscroll translates the whole scroll subtree down.
#[test]
fn an_absolute_header_above_the_content_is_clipped_until_overscroll()
-> Result<(), impasto_engine::Error> {
    let mut tree = Tree::new(mono());
    tree.set_viewport(0.0, 0.0, 80.0, 40.0)?;
    let root = tree.column(0.0)?;
    tree.set_fill(root)?;
    let scroll = tree.scroll_with(ScrollAxis::Vertical)?;
    tree.set_fill(scroll)?;
    tree.set_scroll_physics(
        scroll,
        ScrollPhysics {
            accept: ScrollAccept::Always,
            ..ScrollPhysics::default()
        },
    )?;
    let content = tree.column(0.0)?;
    let header = tree.decorated([9, 0, 0, 255], 0.0)?;
    tree.set_axis_size(
        header,
        impasto_engine::tree::AxisSize::Points(80.0),
        impasto_engine::tree::AxisSize::Points(16.0),
    )?;
    tree.set_position(header, true)?;
    tree.set_inset(
        header,
        impasto_engine::tree::Inset {
            top: Some(-16.0),
            right: None,
            bottom: None,
            left: Some(0.0),
        },
    )?;
    let body = tree.sized(80.0, 200.0)?;
    tree.add_child(content, header)?;
    tree.add_child(content, body)?;
    tree.add_child(scroll, content)?;
    tree.add_child(root, scroll)?;
    tree.layout()?;

    let content_box = tree.rect(content)?;
    let header_box = tree.rect(header)?;
    assert!(
        (content_box.h - 200.0).abs() < 0.5,
        "header must not lengthen the content, h={}",
        content_box.h
    );
    assert!(
        (header_box.y - (content_box.y - 16.0)).abs() < 0.5,
        "header y {} content y {}",
        header_box.y,
        content_box.y
    );

    let resting = tree.record()?;
    assert!(
        !resting.commands.iter().any(|command| matches!(
            command,
            impasto_engine::scene::Command::Rect {
                color: [9, 0, 0, 255],
                ..
            }
        )),
        "resting frame painted the header"
    );

    let pulled = tree.resolve_scroll(scroll, 0.0, -40.0)?;
    assert!(pulled.overscroll_y < -8.0, "pull {:?}", pulled);
    let revealed = tree.record()?;
    assert!(
        revealed.commands.iter().any(|command| matches!(
            command,
            impasto_engine::scene::Command::Rect {
                color: [9, 0, 0, 255],
                ..
            }
        )),
        "overscroll should bring the header into the viewport"
    );
    Ok(())
}

#[test]
fn horizontal_scroll_stays_the_viewport_width() -> Result<(), impasto_engine::Error> {
    let mut tree = Tree::new(mono());
    tree.set_viewport(0.0, 0.0, 200.0, 100.0)?;
    let root = tree.column(0.0)?;
    tree.set_fill(root)?;
    let scroll = tree.scroll_with(ScrollAxis::Horizontal)?;
    tree.set_fill(scroll)?;
    let row = tree.row(0.0)?;
    for _ in 0..4 {
        let card = tree.sized(80.0, 40.0)?;
        tree.add_child(row, card)?;
    }
    tree.add_child(scroll, row)?;
    tree.add_child(root, scroll)?;
    tree.layout()?;
    assert_eq!(tree.rect(root)?.w, 200.0, "page");
    assert_eq!(tree.rect(scroll)?.w, 200.0, "viewport");
    assert_eq!(tree.rect(row)?.w, 320.0, "content");
    Ok(())
}

#[test]
fn scroll_axis_and_reparenting_preserve_explicit_sizes_without_implicit_caps()
-> Result<(), impasto_engine::Error> {
    let mut tree = Tree::new(mono());
    tree.set_viewport(0.0, 0.0, 200.0, 100.0)?;
    let root = tree.stack()?;
    tree.set_fill(root)?;
    let scroll = tree.scroll_with(ScrollAxis::Horizontal)?;
    tree.set_fill(scroll)?;
    let holder = tree.sized(200.0, 100.0)?;
    tree.add_child(root, holder)?;
    tree.add_child(root, scroll)?;
    let row = tree.row(0.0)?;
    for _ in 0..4 {
        let card = tree.sized(80.0, 40.0)?;
        tree.add_child(row, card)?;
    }
    tree.add_child(scroll, row)?;
    tree.layout()?;
    assert_eq!(tree.rect(row)?.w, 320.0);

    tree.set_scroll_axis(scroll, ScrollAxis::Vertical)?;
    tree.layout()?;
    assert_eq!(tree.rect(row)?.w, 200.0);
    tree.set_scroll_axis(scroll, ScrollAxis::Horizontal)?;
    tree.layout()?;
    assert_eq!(tree.rect(row)?.w, 320.0);

    tree.insert(holder, row, None)?;
    tree.layout()?;
    assert_eq!(tree.rect(row)?.w, 320.0);
    tree.insert(scroll, row, None)?;
    tree.layout()?;
    assert_eq!(tree.rect(row)?.w, 320.0);

    tree.set_max_size(row, 120.0, 100.0)?;
    tree.insert(holder, row, None)?;
    tree.layout()?;
    assert_eq!(tree.rect(row)?.w, 120.0);
    tree.insert(scroll, row, None)?;
    tree.layout()?;
    assert_eq!(tree.rect(row)?.w, 120.0);

    let percent_row = tree.row(0.0)?;
    let card = tree.sized(320.0, 40.0)?;
    tree.add_child(percent_row, card)?;
    tree.set_max_axis(
        percent_row,
        impasto_engine::tree::AxisSize::Fraction(0.5),
        impasto_engine::tree::AxisSize::Auto,
    )?;
    tree.add_child(scroll, percent_row)?;
    tree.set_scroll_axis(scroll, ScrollAxis::Both)?;
    tree.layout()?;
    assert_eq!(tree.rect(percent_row)?.w, 160.0);
    tree.insert(holder, percent_row, None)?;
    tree.layout()?;
    assert_eq!(tree.rect(percent_row)?.w, 100.0);
    tree.insert(scroll, percent_row, None)?;
    tree.layout()?;
    assert_eq!(tree.rect(percent_row)?.w, 160.0);
    Ok(())
}

#[test]
fn vertical_scroll_stretches_a_narrow_child_to_the_viewport() -> Result<(), impasto_engine::Error> {
    let mut tree = Tree::new(mono());
    tree.set_viewport(0.0, 0.0, 200.0, 100.0)?;
    let root = tree.column(0.0)?;
    tree.set_fill(root)?;
    let scroll = tree.scroll_with(ScrollAxis::Vertical)?;
    tree.set_fill(scroll)?;
    let content = tree.column(0.0)?;
    let box_node = tree.sized(20.0, 400.0)?;
    tree.add_child(content, box_node)?;
    tree.add_child(scroll, content)?;
    tree.add_child(root, scroll)?;
    tree.layout()?;
    assert_eq!(tree.rect(scroll)?.w, 200.0);
    assert_eq!(tree.rect(content)?.w, 200.0);
    assert_eq!(tree.rect(content)?.h, 400.0);
    Ok(())
}

#[test]
fn default_physics_keeps_the_friction_asymptote() -> Result<(), impasto_engine::Error> {
    let mut tree = Tree::new(mono());
    tree.set_viewport(0.0, 0.0, 100.0, 40.0)?;
    let root = tree.column(0.0)?;
    tree.set_fill(root)?;
    let scroll = tree.scroll()?;
    let body = tree.image("asset:a", 80.0, 400.0)?;
    tree.add_child(scroll, body)?;
    tree.add_child(root, scroll)?;
    tree.layout()?;
    tree.set_scroll_offset(scroll, 0.0, 40.0)?;
    tree.arm_fling(scroll, 0.0, -0.2)?;
    let target = tree.fling_target(scroll).expect("coasting");
    let asymptote = 40.0 + 0.2 * impasto_engine::motion::SCROLL_TAU_MS;
    let (max_y, _) = (tree.rect(body)?.h - tree.rect(scroll)?.h, 0.0);
    let _ = max_y;
    let limit = (tree.rect(body)?.h - tree.rect(scroll)?.h).max(0.0);
    assert!(
        (target.1 - asymptote.min(limit)).abs() < 0.5,
        "{target:?} limit {limit}"
    );
    Ok(())
}

#[test]
fn clamp_mode_stores_no_overscroll() -> Result<(), impasto_engine::Error> {
    let mut tree = Tree::new(mono());
    tree.set_viewport(0.0, 0.0, 100.0, 40.0)?;
    let root = tree.column(0.0)?;
    tree.set_fill(root)?;
    let scroll = tree.scroll()?;
    let body = tree.image("asset:a", 80.0, 200.0)?;
    tree.add_child(scroll, body)?;
    tree.add_child(root, scroll)?;
    tree.layout()?;
    let mut physics = ScrollPhysics {
        overscroll: OverscrollMode::Clamp,
        ..ScrollPhysics::default()
    };
    tree.set_scroll_physics(scroll, physics)?;
    tree.set_scroll_offset(scroll, 0.0, -40.0)?;
    assert_eq!(tree.scroll_offset(scroll)?.1, 0.0);
    assert_eq!(tree.overscroll(scroll)?.1, 0.0);
    physics.overscroll = OverscrollMode::RubberBand;
    tree.set_scroll_physics(scroll, physics)?;
    tree.set_scroll_offset(scroll, 0.0, -40.0)?;
    assert_eq!(tree.scroll_offset(scroll)?.1, 0.0);
    assert!(tree.overscroll(scroll)?.1 < -1.0);
    Ok(())
}

#[test]
fn snap_y_settles_on_the_interval() -> Result<(), impasto_engine::Error> {
    let mut tree = Tree::new(mono());
    tree.set_viewport(0.0, 0.0, 100.0, 40.0)?;
    let root = tree.column(0.0)?;
    tree.set_fill(root)?;
    let scroll = tree.scroll()?;
    let body = tree.image("asset:a", 80.0, 400.0)?;
    tree.add_child(scroll, body)?;
    tree.add_child(root, scroll)?;
    tree.layout()?;
    let physics = ScrollPhysics {
        snap_y: Some(SnapGrid {
            interval: 50.0,
            align: SnapAlign::Start,
        }),
        ..ScrollPhysics::default()
    };
    tree.set_scroll_physics(scroll, physics)?;
    tree.set_scroll_offset(scroll, 0.0, 40.0)?;
    tree.arm_fling(scroll, 0.0, 0.0)?;
    tree.finish_motions();
    // No coast. Drive a short friction that ends inside the range, then snap.
    tree.arm_fling(scroll, 0.0, -0.05)?;
    for step in 0..80 {
        tree.tick_motions(f64::from(step) * 16.0);
    }
    let y = tree.scroll_offset(scroll)?.1;
    let nearest = (y / 50.0).round() * 50.0;
    assert!((y - nearest).abs() < 1.0, "offset {y} nearest {nearest}");
    Ok(())
}

#[test]
fn a_coast_that_hits_the_inner_edge_continues_on_the_parent() -> Result<(), impasto_engine::Error> {
    let mut tree = Tree::new(mono());
    tree.set_viewport(0.0, 0.0, 100.0, 80.0)?;
    let root = tree.column(0.0)?;
    tree.set_fill(root)?;
    let outer = tree.scroll()?;
    let column = tree.column(0.0)?;
    let inner = tree.scroll()?;
    tree.set_max_size(inner, 80.0, 40.0)?;
    let inner_body = tree.image("asset:a", 80.0, 200.0)?;
    let tail = tree.sized(80.0, 200.0)?;
    tree.add_child(inner, inner_body)?;
    tree.add_child(column, inner)?;
    tree.add_child(column, tail)?;
    tree.add_child(outer, column)?;
    tree.add_child(root, outer)?;
    tree.layout()?;
    tree.set_scroll_offset(outer, 0.0, 50.0)?;
    assert!(
        tree.scroll_offset(outer)?.1 > 10.0,
        "outer cannot scroll {:?}",
        tree.scroll_offset(outer)
    );
    tree.set_scroll_offset(outer, 0.0, 0.0)?;
    tree.set_scroll_offset(inner, 0.0, 20.0)?;
    tree.arm_fling(inner, 0.0, -1.5)?;
    let mut moved_outer = false;
    for step in 0..120 {
        tree.tick_motions(f64::from(step) * 16.0);
        if tree.scroll_offset(outer)?.1 > 1.0 {
            moved_outer = true;
            break;
        }
    }
    assert!(
        moved_outer,
        "outer {:?} inner {:?} target {:?}",
        tree.scroll_offset(outer),
        tree.scroll_offset(inner),
        tree.fling_target(inner)
    );
    assert!(tree.scroll_offset(inner)?.1 > 100.0);

    tree.set_scroll_chain(inner, false)?;
    tree.set_scroll_offset(inner, 0.0, 20.0)?;
    tree.set_scroll_offset(outer, 0.0, 0.0)?;
    tree.stop_scroll(inner)?;
    tree.stop_scroll(outer)?;
    tree.arm_fling(inner, 0.0, -1.5)?;
    let mut bounced = false;
    for step in 0..120 {
        tree.tick_motions(f64::from(step) * 16.0);
        if tree.overscroll(inner)?.1.abs() > 1.0
            || tree.scroll_phase(inner)? == ScrollPhase::Settling
        {
            bounced = true;
        }
    }
    assert!(
        tree.scroll_offset(outer)?.1 < 0.5,
        "chain off still moved the outer {:?}",
        tree.scroll_offset(outer)
    );
    assert!(tree.scroll_offset(inner)?.1 > 100.0);
    assert!(bounced, "chain off should bounce the inner, not idle");
    Ok(())
}

#[test]
fn overscroll_spring_returns_to_idle_at_zero() -> Result<(), impasto_engine::Error> {
    let mut tree = Tree::new(mono());
    tree.set_viewport(0.0, 0.0, 100.0, 80.0)?;
    let root = tree.column(0.0)?;
    tree.set_fill(root)?;
    let scroll = tree.scroll()?;
    let body = tree.image("asset:a", 80.0, 400.0)?;
    tree.add_child(scroll, body)?;
    tree.add_child(root, scroll)?;
    tree.layout()?;
    tree.pointer(event(Phase::Down, 20.0, 20.0, 0.0));
    tree.pointer(event(Phase::Move, 20.0, 40.0, 20.0));
    tree.set_scroll_offset(scroll, 0.0, -80.0)?;
    assert!(tree.overscroll(scroll)?.1 < -1.0);
    tree.pointer(event(Phase::Up, 20.0, 40.0, 5_000.0));
    let _ = tree.take_scroll_notices();
    let mut idle = false;
    for step in 0..40 {
        tree.tick_motions(f64::from(step + 1) * 16.0);
        for notice in tree.take_scroll_notices() {
            if let Gesture::ScrollPhaseChanged { id, phase, oy, .. } = notice
                && id == scroll
                && phase == ScrollPhase::Idle
            {
                assert!(oy.abs() < 0.5, "idle overscroll {oy}");
                idle = true;
            }
        }
    }
    assert!(idle, "spring never returned to idle");
    assert!(tree.overscroll(scroll)?.1.abs() < 0.5);
    Ok(())
}

#[test]
fn overscroll_return_builds_speed_then_eases_into_the_edge() -> Result<(), impasto_engine::Error> {
    let (mut tree, scroll) = filled_scroll(200.0)?;
    tree.pointer(event(Phase::Down, 10.0, 10.0, 0.0));
    tree.pointer(event(Phase::Move, 10.0, 75.0, 16.0));
    tree.tick_motions(16.0);
    let pulled = tree.overscroll(scroll)?.1.abs();
    assert!(pulled > 10.0, "the gesture stretched only {pulled} points");
    tree.pointer(event(Phase::Cancel, 10.0, 75.0, 16.0));

    let mut samples = [0.0; 4];
    for (sample, elapsed) in samples.iter_mut().zip([16.0, 64.0, 80.0, 160.0]) {
        tree.tick_motions(16.0 + elapsed);
        *sample = tree.overscroll(scroll)?.1.abs();
    }
    let [early, mid_start, mid_end, late] = samples;
    assert!(
        pulled - early < mid_start - mid_end,
        "the first frame moved too far: {pulled} -> {early}, then {mid_start} -> {mid_end}"
    );
    assert!(mid_end > late && late > 0.5, "return samples {samples:?}");
    tree.tick_motions(656.0);
    assert_eq!(tree.overscroll(scroll)?.1, 0.0);
    assert_eq!(tree.scroll_phase(scroll)?, ScrollPhase::Idle);
    Ok(())
}

#[test]
fn a_new_drag_takes_the_overscroll_spring() -> Result<(), impasto_engine::Error> {
    let mut tree = Tree::new(mono());
    tree.set_viewport(0.0, 0.0, 100.0, 80.0)?;
    let root = tree.column(0.0)?;
    tree.set_fill(root)?;
    let scroll = tree.scroll()?;
    let body = tree.image("asset:a", 80.0, 400.0)?;
    tree.add_child(scroll, body)?;
    tree.add_child(root, scroll)?;
    tree.layout()?;
    tree.pointer(event(Phase::Down, 20.0, 20.0, 0.0));
    tree.pointer(event(Phase::Move, 20.0, 40.0, 20.0));
    tree.set_scroll_offset(scroll, 0.0, -80.0)?;
    tree.pointer(event(Phase::Up, 20.0, 40.0, 40.0));
    assert_eq!(tree.scroll_phase(scroll)?, ScrollPhase::Settling);
    tree.tick_motions(56.0);
    tree.pointer(event(Phase::Down, 20.0, 40.0, 80.0));
    tree.pointer(event(Phase::Move, 20.0, 60.0, 100.0));
    let held = tree.overscroll(scroll)?.1;
    assert_eq!(tree.scroll_phase(scroll)?, ScrollPhase::Dragging);
    tree.tick_motions(500.0);
    let after = tree.overscroll(scroll)?.1;
    assert!(
        (after - held).abs() < 0.01,
        "spring kept running {held} -> {after}"
    );
    Ok(())
}

fn viewport_scroll(
    axis: ScrollAxis,
    content_w: f32,
    content_h: f32,
) -> Result<(Tree, impasto_engine::tree::NodeId), impasto_engine::Error> {
    let mut tree = Tree::new(mono());
    tree.set_viewport(0.0, 0.0, 100.0, 80.0)?;
    let root = tree.column(0.0)?;
    tree.set_fill(root)?;
    let scroll = tree.scroll_with(axis)?;
    tree.set_fill(scroll)?;
    tree.set_max_size(scroll, 100.0, 80.0)?;
    let body = tree.sized(content_w, content_h)?;
    tree.add_child(scroll, body)?;
    tree.add_child(root, scroll)?;
    tree.layout()?;
    Ok((tree, scroll))
}

fn began(gestures: &[Gesture], id: impasto_engine::tree::NodeId) -> bool {
    gestures
        .iter()
        .any(|gesture| matches!(gesture, Gesture::DragBegin(node) if *node == id))
}

#[test]
fn both_still_scrolls_on_either_axis() -> Result<(), impasto_engine::Error> {
    let (mut tree, scroll) = viewport_scroll(ScrollAxis::Both, 400.0, 400.0)?;
    tree.set_scroll_offset(scroll, 30.0, 20.0)?;
    let (x, y) = tree.scroll_offset(scroll)?;
    assert!(x > 1.0 && y > 1.0, "both axes move: {x} {y}");
    let _ = tree.pointer(event(Phase::Down, 20.0, 20.0, 0.0));
    let dragged = tree.pointer(event(Phase::Move, 50.0, 20.0, 16.0));
    assert!(
        began(&dragged, scroll),
        "horizontal drag locks a both scroll: {dragged:?}"
    );
    Ok(())
}

#[test]
fn vertical_drops_horizontal_offset_overscroll_and_fling() -> Result<(), impasto_engine::Error> {
    let (mut tree, scroll) = viewport_scroll(ScrollAxis::Vertical, 400.0, 400.0)?;
    tree.set_scroll_offset(scroll, 80.0, 24.0)?;
    let (x, y) = tree.scroll_offset(scroll)?;
    assert_eq!(x, 0.0);
    assert!(y > 1.0, "vertical offset {y}");
    tree.set_scroll_offset(scroll, -40.0, -30.0)?;
    assert_eq!(tree.scroll_offset(scroll)?.0, 0.0);
    assert_eq!(tree.overscroll(scroll)?.0, 0.0);
    assert!(tree.overscroll(scroll)?.1 < -1.0);
    tree.set_scroll_offset(scroll, 0.0, 24.0)?;
    tree.arm_fling(scroll, 0.4, -0.2)?;
    let target = tree.fling_target(scroll).expect("y coast");
    assert!(target.0.abs() < 0.5, "x fling {target:?}");
    assert!(target.1 > 24.0, "y fling {target:?}");
    Ok(())
}

#[test]
fn vertical_drag_ignores_sideways_motion_but_keeps_raw_drag_by() -> Result<(), impasto_engine::Error>
{
    let (mut tree, scroll) = viewport_scroll(ScrollAxis::Vertical, 400.0, 400.0)?;
    tree.set_scroll_offset(scroll, 0.0, 30.0)?;
    tree.layout()?;
    let _ = tree.pointer(event(Phase::Down, 20.0, 20.0, 0.0));
    let sideways = tree.pointer(event(Phase::Move, 50.0, 20.0, 16.0));
    assert!(
        !began(&sideways, scroll),
        "pure cross-axis drag is not claimed: {sideways:?}"
    );

    let _ = tree.pointer(event(Phase::Down, 20.0, 20.0, 32.0));
    let diagonal = tree.pointer(event(Phase::Move, 42.0, 36.0, 48.0));
    assert!(
        began(&diagonal, scroll),
        "a diagonal drag with dy still locks the vertical scroll: {diagonal:?}"
    );
    assert!(
        diagonal.iter().any(|gesture| {
            matches!(gesture, Gesture::DragBy(_, dx, dy) if dx.abs() > 1.0 && dy.abs() > 1.0)
        }),
        "DragBy keeps both components: {diagonal:?}"
    );
    tree.set_scroll_offset(scroll, 90.0, 12.0)?;
    let (x, y) = tree.scroll_offset(scroll)?;
    assert_eq!(x, 0.0);
    assert!((y - 12.0).abs() < 0.5, "only y was written: {y}");
    Ok(())
}

#[test]
fn declared_axis_edge_follows_accept_and_both_still_locks() -> Result<(), impasto_engine::Error> {
    let (mut tree, scroll) = viewport_scroll(ScrollAxis::Vertical, 80.0, 400.0)?;
    let _ = tree.pointer(event(Phase::Down, 20.0, 20.0, 0.0));
    let content = tree.pointer(event(Phase::Move, 20.0, 44.0, 16.0));
    assert!(
        !began(&content, scroll),
        "content at the start edge does not claim: {content:?}"
    );

    let (mut tree, scroll) = viewport_scroll(ScrollAxis::Vertical, 80.0, 400.0)?;
    let physics = ScrollPhysics {
        accept: ScrollAccept::Always,
        ..ScrollPhysics::default()
    };
    tree.set_scroll_physics(scroll, physics)?;
    let _ = tree.pointer(event(Phase::Down, 20.0, 20.0, 0.0));
    let always = tree.pointer(event(Phase::Move, 20.0, 44.0, 16.0));
    assert!(
        began(&always, scroll),
        "always claims at the edge: {always:?}"
    );
    tree.set_scroll_offset(scroll, -20.0, -40.0)?;
    assert_eq!(tree.overscroll(scroll)?.0, 0.0);
    assert!(tree.overscroll(scroll)?.1 < -1.0);

    let (mut tree, scroll) = viewport_scroll(ScrollAxis::Both, 80.0, 400.0)?;
    let _ = tree.pointer(event(Phase::Down, 20.0, 20.0, 0.0));
    let locked = tree.pointer(event(Phase::Move, 20.0, 44.0, 16.0));
    assert!(
        began(&locked, scroll),
        "both still locks the overflowing edge: {locked:?}"
    );
    Ok(())
}

#[test]
fn never_yields_and_a_cross_axis_parent_can_win_before_lock() -> Result<(), impasto_engine::Error> {
    let mut tree = Tree::new(mono());
    tree.set_viewport(0.0, 0.0, 120.0, 80.0)?;
    let root = tree.column(0.0)?;
    tree.set_fill(root)?;
    let outer = tree.scroll_with(ScrollAxis::Horizontal)?;
    tree.set_fill(outer)?;
    tree.set_max_size(outer, 120.0, 80.0)?;
    let row = tree.row(0.0)?;
    let inner = tree.scroll_with(ScrollAxis::Vertical)?;
    tree.set_max_size(inner, 80.0, 60.0)?;
    let inner_body = tree.sized(200.0, 300.0)?;
    let wide = tree.sized(400.0, 40.0)?;
    tree.add_child(inner, inner_body)?;
    tree.add_child(row, inner)?;
    tree.add_child(row, wide)?;
    tree.add_child(outer, row)?;
    tree.add_child(root, outer)?;
    tree.layout()?;
    tree.set_scroll_offset(inner, 0.0, 40.0)?;
    tree.layout()?;

    let _ = tree.pointer(event(Phase::Down, 16.0, 16.0, 0.0));
    let diagonal = tree.pointer(event(Phase::Move, 36.0, 32.0, 16.0));
    assert!(
        began(&diagonal, inner),
        "inner vertical wins a diagonal drag: {diagonal:?}"
    );

    let _ = tree.pointer(event(Phase::Up, 36.0, 32.0, 32.0));
    let _ = tree.pointer(event(Phase::Down, 16.0, 16.0, 48.0));
    let sideways = tree.pointer(event(Phase::Move, 2.0, 16.0, 64.0));
    assert!(
        began(&sideways, outer),
        "a pure horizontal drag falls through to the pager: {sideways:?}"
    );

    let physics = ScrollPhysics {
        accept: ScrollAccept::Never,
        ..ScrollPhysics::default()
    };
    tree.set_scroll_physics(inner, physics)?;
    tree.set_scroll_offset(outer, 20.0, 0.0)?;
    let _ = tree.pointer(event(Phase::Up, 2.0, 16.0, 80.0));
    let _ = tree.pointer(event(Phase::Down, 16.0, 16.0, 96.0));
    let yielded = tree.pointer(event(Phase::Move, 16.0, 40.0, 112.0));
    assert!(
        !began(&yielded, inner),
        "never skipped the inner scroll: {yielded:?}"
    );
    assert!(
        !began(&yielded, outer),
        "a vertical drag does not lock the horizontal pager: {yielded:?}"
    );
    Ok(())
}

#[test]
fn vertical_wheel_drops_horizontal_and_fling_does_not_push_a_pager()
-> Result<(), impasto_engine::Error> {
    let (mut tree, scroll) = viewport_scroll(ScrollAxis::Vertical, 400.0, 400.0)?;
    tree.set_scroll_offset(scroll, 0.0, 30.0)?;
    tree.layout()?;
    let horizontal = tree.pointer(PointerEvent::wheel(20.0, 20.0, 0.0, 12.0, 0.0));
    assert!(horizontal.is_empty(), "horizontal wheel: {horizontal:?}");
    let mixed = tree.pointer(PointerEvent::wheel(20.0, 20.0, 1.0, 12.0, 8.0));
    assert!(
        mixed.iter().any(|gesture| matches!(gesture, Gesture::Wheel(id, dx, dy) if *id == scroll && *dx == 0.0 && *dy == 8.0)),
        "wheel keeps only dy: {mixed:?}"
    );

    let mut tree = Tree::new(mono());
    tree.set_viewport(0.0, 0.0, 120.0, 80.0)?;
    let root = tree.column(0.0)?;
    tree.set_fill(root)?;
    let outer = tree.scroll_with(ScrollAxis::Horizontal)?;
    tree.set_fill(outer)?;
    tree.set_max_size(outer, 120.0, 80.0)?;
    let column = tree.column(0.0)?;
    let inner = tree.scroll_with(ScrollAxis::Vertical)?;
    tree.set_max_size(inner, 100.0, 40.0)?;
    let inner_body = tree.sized(80.0, 300.0)?;
    let wide = tree.sized(400.0, 40.0)?;
    tree.add_child(inner, inner_body)?;
    tree.add_child(column, inner)?;
    tree.add_child(column, wide)?;
    tree.add_child(outer, column)?;
    tree.add_child(root, outer)?;
    tree.layout()?;
    tree.set_scroll_offset(inner, 0.0, 20.0)?;
    tree.arm_fling(inner, 1.2, -1.5)?;
    for step in 0..80 {
        tree.tick_motions(f64::from(step) * 16.0);
    }
    assert!(
        tree.scroll_offset(outer)?.0 < 0.5,
        "vertical fling moved the pager {:?}",
        tree.scroll_offset(outer)
    );
    assert!(tree.scroll_offset(inner)?.1 > 20.0);
    Ok(())
}

#[test]
fn scroll_into_view_on_a_vertical_scroll_leaves_x() -> Result<(), impasto_engine::Error> {
    let mut tree = Tree::new(mono());
    tree.set_viewport(0.0, 0.0, 100.0, 40.0)?;
    let scroll = tree.scroll_with(ScrollAxis::Vertical)?;
    tree.set_axis_size(
        scroll,
        impasto_engine::tree::AxisSize::Points(100.0),
        impasto_engine::tree::AxisSize::Points(40.0),
    )?;
    let child = tree.sized(240.0, 200.0)?;
    tree.add_child(scroll, child)?;
    tree.layout()?;
    assert!(tree.scroll_into_view(child, impasto_engine::tree::ScrollEdge::End)?);
    tree.tick_motions(800.0);
    let (x, y) = tree.scroll_offset(scroll)?;
    assert_eq!(x, 0.0);
    assert!(y > 1.0, "revealed y {y}");
    Ok(())
}

#[test]
fn scroll_to_supports_default_spring_instant_and_validated_spring()
-> Result<(), impasto_engine::Error> {
    use impasto_engine::motion::{RestThreshold, ScrollMotion, Simulation, Spring};
    let mut tree = Tree::new(mono());
    tree.set_viewport(0.0, 0.0, 100.0, 40.0)?;
    let scroll = tree.scroll()?;
    tree.set_axis_size(
        scroll,
        impasto_engine::tree::AxisSize::Points(100.0),
        impasto_engine::tree::AxisSize::Points(40.0),
    )?;
    let body = tree.sized(80.0, 400.0)?;
    tree.add_child(scroll, body)?;
    tree.layout()?;

    tree.scroll_to(scroll, 0.0, 80.0, ScrollMotion::DefaultSpring)?;
    tree.tick_motions(800.0);
    let y = tree.scroll_offset(scroll)?.1;
    assert!(y > 1.0, "springed y {y}");

    tree.scroll_to(scroll, 0.0, 0.0, ScrollMotion::Instant)?;
    assert_eq!(tree.scroll_offset(scroll)?.1, 0.0);

    let stiffness = 400.0;
    let damping = 40.0;
    tree.scroll_to(
        scroll,
        0.0,
        100.0,
        ScrollMotion::Spring { stiffness, damping },
    )?;
    tree.tick_motions(896.0);
    let expected = Spring {
        x0: 0.0,
        v0: 0.0,
        target: 100.0,
        stiffness,
        damping,
        threshold: RestThreshold::SCROLL,
    }
    .x(96.0);
    let actual = tree.scroll_offset(scroll)?.1;
    assert!(
        (actual - expected).abs() < 0.5,
        "custom spring mismatch: actual={actual} expected={expected}"
    );

    for (s, d) in [
        (0.0, 30.0),
        (250.0, 0.0),
        (-10.0, 30.0),
        (250.0, -10.0),
        (f32::NAN, 30.0),
        (250.0, f32::NAN),
        (f32::INFINITY, 30.0),
        (250.0, f32::INFINITY),
    ] {
        assert!(
            matches!(
                tree.scroll_to(
                    scroll,
                    0.0,
                    0.0,
                    ScrollMotion::Spring {
                        stiffness: s,
                        damping: d,
                    },
                ),
                Err(impasto_engine::Error::BadNumber)
            ),
            "expected BadNumber for stiffness={s} damping={d}"
        );
    }

    let text = tree.text("no", 16.0, [0, 0, 0, 255])?;
    assert!(
        tree.scroll_to(text, 0.0, 0.0, ScrollMotion::DefaultSpring)
            .is_err()
    );
    Ok(())
}

#[test]
fn rate_decay_matches_its_tau_equivalent() {
    use impasto_engine::motion::{Decay, Friction, Simulation};
    // rate 0.998 per millisecond is tau = -1/ln(0.998) ≈ 499.5ms.
    let decay = Decay::Rate(0.998);
    let tau = decay.tau_ms();
    assert!((tau - 499.5).abs() < 1.0, "tau {tau}");
    let friction = Friction {
        x0: 0.0,
        v0: -1.0,
        tau_ms: impasto_engine::cast::f32_from_f64(tau),
    };
    let terminal = friction.terminal();
    // v0 * tau with the converted tau: the coast travels the same distance.
    assert!(
        (terminal + impasto_engine::cast::f32_from_f64(tau)).abs() < 0.5,
        "terminal {terminal}"
    );
}

#[test]
fn curve_band_stretches_less_per_point_the_deeper_it_goes() {
    use impasto_engine::motion::Band;
    let band = Band::Curve {
        c: 0.55,
        max_dimension: None,
    };
    let dimension = 400.0_f32;
    let first = band.stretch(10.0, dimension);
    let second = band.stretch(20.0, dimension);
    // d(x) = D * c * x / (c * x + D)... the slope must shrink: the second
    // ten points add less stretch than the first ten.
    assert!(second - first < first, "{first} then {second}");
    // The band approaches one viewport of stretch.
    let deep = band.stretch(10_000.0, dimension);
    assert!(deep < dimension, "{deep} must stay under {dimension}");
    // The linear band is unchanged behavior: factor * over.
    let linear = Band::Linear { factor: 0.55 };
    assert!((linear.stretch(20.0, dimension) - 11.0).abs() < 1e-4);
}

#[test]
fn a_settling_scroll_lands_on_whole_device_pixels() -> Result<(), impasto_engine::Error> {
    let mut tree = Tree::new(mono());
    tree.set_viewport(0.0, 0.0, 100.0, 40.0)?;
    let root = tree.column(0.0)?;
    tree.set_fill(root)?;
    let scroll = tree.scroll()?;
    let body = tree.image("asset:a", 80.0, 400.0)?;
    tree.add_child(scroll, body)?;
    tree.add_child(root, scroll)?;
    tree.layout()?;
    // A 2x screen: scene points land on half-pixel boundaries when settled.
    tree.set_pixel_scale(2.0)?;
    tree.set_scroll_offset(scroll, 0.0, 10.3)?;
    tree.tick_motions(16.0);
    // A direct write is a finger write; the settle runs when a motion ends.
    tree.scroll_to(
        scroll,
        0.0,
        33.3,
        impasto_engine::motion::ScrollMotion::DefaultSpring,
    )?;
    let mut now = 0.0f64;
    while tree.tick_motions(now + 16.0) {
        now += 16.0;
    }
    let y = tree.scroll_offset(scroll)?.1;
    assert!(
        (y * 2.0).fract().abs() < 1e-3,
        "offset {y} is off the pixel grid"
    );
    Ok(())
}

#[test]
fn pixel_settle_keeps_overscroll() -> Result<(), impasto_engine::Error> {
    let mut tree = Tree::new(mono());
    tree.set_viewport(0.0, 0.0, 100.0, 40.0)?;
    let root = tree.column(0.0)?;
    tree.set_fill(root)?;
    let scroll = tree.scroll()?;
    let body = tree.image("asset:a", 80.0, 400.0)?;
    tree.add_child(scroll, body)?;
    tree.add_child(root, scroll)?;
    tree.layout()?;
    tree.set_pixel_scale(2.625)?;
    tree.set_scroll_offset(scroll, 0.0, -40.0)?;
    let held = tree.overscroll(scroll)?.1;
    assert!(held < -1.0, "pull {held}");
    tree.scroll_to(
        scroll,
        0.0,
        33.3,
        impasto_engine::motion::ScrollMotion::DefaultSpring,
    )?;
    let mut now = 0.0f64;
    while tree.tick_motions(now + 16.0) {
        now += 16.0;
        if now > 2_000.0 {
            break;
        }
    }
    let y = tree.scroll_offset(scroll)?.1;
    let snapped = (y * 2.625).round() / 2.625;
    assert!(
        (snapped - y).abs() < 1e-3,
        "offset {y} is off the pixel grid"
    );
    assert!(
        (tree.overscroll(scroll)?.1 - held).abs() < 0.01,
        "settle cleared overscroll {held} -> {:?}",
        tree.overscroll(scroll)
    );
    Ok(())
}

fn filled_scroll(
    height: f32,
) -> Result<(Tree, impasto_engine::tree::NodeId), impasto_engine::Error> {
    let mut tree = Tree::new(mono());
    tree.set_viewport(0.0, 0.0, 80.0, 40.0)?;
    let root = tree.column(0.0)?;
    tree.set_fill(root)?;
    let scroll = tree.scroll_with(ScrollAxis::Vertical)?;
    tree.set_fill(scroll)?;
    tree.set_scroll_physics(
        scroll,
        ScrollPhysics {
            accept: ScrollAccept::Always,
            ..ScrollPhysics::default()
        },
    )?;
    let body = tree.sized(80.0, height)?;
    tree.add_child(scroll, body)?;
    tree.add_child(root, scroll)?;
    tree.layout()?;
    Ok((tree, scroll))
}

#[test]
fn resolve_scroll_stretches_past_the_edge() -> Result<(), impasto_engine::Error> {
    let (mut tree, scroll) = filled_scroll(200.0)?;
    let sample = tree.resolve_scroll(scroll, 0.0, -40.0)?;
    assert_eq!(sample.offset_y, 0.0);
    assert!(sample.overscroll_y < 0.0, "stretch {:?}", sample);
    Ok(())
}

fn tick_until_bounce(
    tree: &mut Tree,
    scroll: impasto_engine::tree::NodeId,
) -> Result<(f32, ScrollPhase), impasto_engine::Error> {
    let mut peak = 0.0f32;
    let mut now = 0.0f64;
    for _ in 0..80 {
        now += 16.0;
        tree.tick_motions(now);
        let over = tree.overscroll(scroll)?.1;
        peak = if over.abs() > peak.abs() { over } else { peak };
        let phase = tree.scroll_phase(scroll)?;
        if peak.abs() > 1.0 && phase == ScrollPhase::Settling {
            return Ok((peak, phase));
        }
        if phase == ScrollPhase::Idle && peak.abs() > 1.0 {
            return Ok((peak, phase));
        }
    }
    Ok((peak, tree.scroll_phase(scroll)?))
}

#[test]
fn a_coast_that_hits_the_far_edge_bounces() -> Result<(), impasto_engine::Error> {
    let (mut tree, scroll) = filled_scroll(200.0)?;
    tree.set_scroll_offset(scroll, 0.0, 40.0)?;
    tree.arm_fling(scroll, 0.0, -2.0)?;
    let (peak, phase) = tick_until_bounce(&mut tree, scroll)?;
    assert!(
        peak > 1.0,
        "far-edge bounce never stretched: peak {peak} phase {phase:?} offset {:?}",
        tree.scroll_offset(scroll)
    );
    let limit = tree.scroll_offset(scroll)?.1;
    assert!(limit > 100.0, "should rest on the far edge, offset {limit}");
    let mut now = 1_280.0;
    for _ in 0..40 {
        now += 16.0;
        tree.tick_motions(now);
    }
    assert_eq!(tree.scroll_phase(scroll)?, ScrollPhase::Idle);
    assert!(tree.overscroll(scroll)?.1.abs() < 0.5);
    Ok(())
}

#[test]
fn a_coast_that_hits_the_near_edge_bounces() -> Result<(), impasto_engine::Error> {
    let (mut tree, scroll) = filled_scroll(200.0)?;
    tree.set_scroll_offset(scroll, 0.0, 40.0)?;
    tree.arm_fling(scroll, 0.0, 2.0)?;
    let (peak, phase) = tick_until_bounce(&mut tree, scroll)?;
    assert!(
        peak < -1.0,
        "near-edge bounce never stretched: peak {peak} phase {phase:?} offset {:?}",
        tree.scroll_offset(scroll)
    );
    assert!(tree.scroll_offset(scroll)?.1.abs() < 0.5);
    Ok(())
}

#[test]
fn clamp_mode_does_not_bounce_at_the_wall() -> Result<(), impasto_engine::Error> {
    let (mut tree, scroll) = filled_scroll(200.0)?;
    tree.set_scroll_physics(
        scroll,
        ScrollPhysics {
            overscroll: OverscrollMode::Clamp,
            accept: ScrollAccept::Always,
            ..ScrollPhysics::default()
        },
    )?;
    tree.set_scroll_offset(scroll, 0.0, 40.0)?;
    tree.arm_fling(scroll, 0.0, -2.0)?;
    let mut now = 0.0f64;
    for _ in 0..80 {
        now += 16.0;
        tree.tick_motions(now);
    }
    assert_eq!(tree.overscroll(scroll)?.1, 0.0);
    assert_eq!(tree.scroll_phase(scroll)?, ScrollPhase::Idle);
    Ok(())
}

#[test]
fn leftover_velocity_not_the_asymptote_seeds_the_bounce() -> Result<(), impasto_engine::Error> {
    let (mut tree, scroll) = filled_scroll(120.0)?;
    tree.set_scroll_offset(scroll, 0.0, 20.0)?;
    tree.arm_fling(scroll, 0.0, -2.0)?;
    let (peak, _) = tick_until_bounce(&mut tree, scroll)?;
    let asymptote = 2.0 * impasto_engine::motion::SCROLL_TAU_MS;
    assert!(
        peak.abs() > 1.0 && peak.abs() < asymptote * 0.2,
        "bounce used the destination leftover, peak {peak} asymptote {asymptote}"
    );
    Ok(())
}

#[test]
fn a_drag_continues_from_the_unclamped_desired_position() -> Result<(), impasto_engine::Error> {
    let (mut tree, scroll) = filled_scroll(200.0)?;
    tree.pointer(event(Phase::Down, 10.0, 20.0, 0.0));
    tree.pointer(event(Phase::Move, 10.0, 36.0, 16.0));
    let first = tree.overscroll(scroll)?.1;
    tree.pointer(event(Phase::Move, 10.0, 56.0, 32.0));
    let second = tree.overscroll(scroll)?.1;
    assert!(second < first, "stretch should grow: {first} -> {second}");
    assert_eq!(tree.scroll_offset(scroll)?.1, 0.0);
    Ok(())
}

#[test]
fn a_vertical_drag_drops_the_cross_axis() -> Result<(), impasto_engine::Error> {
    let (mut tree, scroll) = filled_scroll(200.0)?;
    tree.set_scroll_offset(scroll, 0.0, 40.0)?;
    tree.pointer(event(Phase::Down, 10.0, 20.0, 0.0));
    tree.pointer(event(Phase::Move, 40.0, 4.0, 16.0));
    let (x, y) = tree.scroll_offset(scroll)?;
    assert_eq!(x, 0.0);
    assert!(
        y > 40.0,
        "vertical component moved, horizontal did not: {x} {y}"
    );
    Ok(())
}

#[test]
fn both_with_no_horizontal_content_hands_x_to_the_parent() -> Result<(), impasto_engine::Error> {
    let mut tree = Tree::new(mono());
    tree.set_viewport(0.0, 0.0, 80.0, 80.0)?;
    let root = tree.column(0.0)?;
    tree.set_fill(root)?;
    let outer = tree.scroll_with(ScrollAxis::Horizontal)?;
    tree.set_fill(outer)?;
    let wide = tree.sized(240.0, 80.0)?;
    let inner = tree.scroll()?;
    tree.set_max_size(inner, 80.0, 80.0)?;
    let tall = tree.sized(80.0, 80.0)?;
    tree.add_child(inner, tall)?;
    tree.add_child(wide, inner)?;
    tree.add_child(outer, wide)?;
    tree.add_child(root, outer)?;
    tree.layout()?;
    tree.set_scroll_offset(outer, 40.0, 0.0)?;
    tree.pointer(event(Phase::Down, 10.0, 10.0, 0.0));
    tree.pointer(event(Phase::Move, 30.0, 10.0, 16.0));
    let (x, _) = tree.scroll_offset(outer)?;
    assert!(x < 40.0, "parent took the horizontal remainder: {x}");
    Ok(())
}

#[test]
fn edge_pull_commits_on_drag_end() -> Result<(), impasto_engine::Error> {
    let (mut tree, scroll) = filled_scroll(200.0)?;
    tree.set_scroll_pull(scroll, PullMode::Edge, 8.0)?;
    tree.pointer(event(Phase::Down, 10.0, 10.0, 0.0));
    tree.pointer(event(Phase::Move, 10.0, 40.0, 16.0));
    tree.pointer(event(Phase::Up, 10.0, 40.0, 32.0));
    assert!(tree.take_refresh().contains(&scroll));
    Ok(())
}

#[test]
fn overscroll_pull_commits_when_the_phase_returns_to_idle() -> Result<(), impasto_engine::Error> {
    let (mut tree, scroll) = filled_scroll(200.0)?;
    tree.set_scroll_pull(scroll, PullMode::Overscroll, 1.0)?;
    tree.pointer(event(Phase::Down, 10.0, 10.0, 0.0));
    tree.pointer(event(Phase::Move, 10.0, 40.0, 16.0));
    assert!(tree.overscroll(scroll)?.1 < 0.0);
    tree.pointer(event(Phase::Up, 10.0, 40.0, 32.0));
    let mut now = 32.0;
    for _ in 0..80 {
        now += 16.0;
        tree.tick_motions(now);
        if tree.scroll_phase(scroll)? == ScrollPhase::Idle {
            break;
        }
    }
    assert!(tree.take_refresh().contains(&scroll));
    Ok(())
}

#[test]
fn a_still_finger_long_press_fires_from_tick() -> Result<(), impasto_engine::Error> {
    let mut tree = Tree::new(mono());
    let region = tree.pointer_region()?;
    tree.set_recognizers(
        region,
        RecognizerSet {
            long_press: true,
            ..RecognizerSet::default()
        },
    )?;
    let child = tree.sized(40.0, 40.0)?;
    tree.add_child(region, child)?;
    tree.layout()?;
    tree.pointer(event(Phase::Down, 8.0, 8.0, 0.0));
    assert!(tree.tick(400.0).is_empty());
    assert_eq!(
        tree.tick(500.0),
        vec![
            Gesture::Release(region),
            Gesture::LongPress(region, event(Phase::Down, 8.0, 8.0, 0.0))
        ]
    );
    assert_eq!(
        tree.pointer(event(Phase::Up, 8.0, 8.0, 520.0)),
        Vec::<Gesture>::new()
    );
    Ok(())
}

#[test]
fn release_velocity_keeps_pulling_the_band() -> Result<(), impasto_engine::Error> {
    let (mut tree, scroll) = filled_scroll(200.0)?;
    tree.tick_motions(32.0);
    tree.pointer(event(Phase::Down, 10.0, 20.0, 0.0));
    tree.pointer(event(Phase::Move, 10.0, 40.0, 16.0));
    tree.pointer(event(Phase::Move, 10.0, 70.0, 32.0));
    let pulled = tree.overscroll(scroll)?.1;
    assert!(pulled < -1.0, "{pulled}");
    tree.pointer(event(Phase::Up, 10.0, 70.0, 36.0));
    tree.tick_motions(48.0);
    let next = tree.overscroll(scroll)?.1;
    assert!(next < pulled, "band should keep going {pulled} -> {next}");
    Ok(())
}

#[test]
fn the_rubber_band_does_not_cross_zero() -> Result<(), impasto_engine::Error> {
    let (mut tree, scroll) = filled_scroll(200.0)?;
    tree.pointer(event(Phase::Down, 10.0, 20.0, 0.0));
    tree.pointer(event(Phase::Move, 10.0, 50.0, 16.0));
    tree.pointer(event(Phase::Move, 10.0, 50.0, 200.0));
    tree.pointer(event(Phase::Up, 10.0, 50.0, 210.0));
    assert!(tree.overscroll(scroll)?.1 < -1.0);
    let mut now = 210.0;
    for _ in 0..40 {
        now += 16.0;
        tree.tick_motions(now);
        assert!(tree.overscroll(scroll)?.1 <= 0.5, "crossed zero at {now}");
    }
    assert!(tree.overscroll(scroll)?.1.abs() < 0.5);
    Ok(())
}

#[test]
fn scroll_offset_publishes_a_layer_tree_without_rebuilding_pictures()
-> Result<(), impasto_engine::Error> {
    let (mut tree, scroll) = filled_scroll(400.0)?;
    tree.set_scroll_offset(scroll, 0.0, 20.0)?;
    tree.layout()?;
    tree.record()?;
    let epoch = tree.layer_epoch();
    let generations: Vec<u64> = tree
        .layer_tree()
        .pictures
        .iter()
        .map(|picture| picture.generation)
        .collect();
    assert!(!generations.is_empty());
    tree.set_scroll_offset(scroll, 0.0, 28.0)?;
    assert!(tree.layer_epoch() > epoch);
    tree.record()?;
    assert_eq!(tree.picture_writes(), 0);
    let next: Vec<u64> = tree
        .layer_tree()
        .pictures
        .iter()
        .map(|picture| picture.generation)
        .collect();
    assert_eq!(generations, next);
    Ok(())
}

#[test]
fn a_row_picture_rebuilds_without_the_rest_of_the_scroll() -> Result<(), impasto_engine::Error> {
    let mut tree = Tree::new(mono());
    tree.set_viewport(0.0, 0.0, 100.0, 80.0)?;
    let scroll = tree.scroll_with(ScrollAxis::Vertical)?;
    tree.set_axis_size(
        scroll,
        impasto_engine::tree::AxisSize::Points(100.0),
        impasto_engine::tree::AxisSize::Points(80.0),
    )?;
    let column = tree.column(0.0)?;
    let top = tree.sized(1.0, 10.0)?;
    let row = tree.column(0.0)?;
    let text = tree.text("one", 16.0, [0, 0, 0, 255])?;
    tree.add_child(row, text)?;
    tree.add_child(column, top)?;
    tree.add_child(column, row)?;
    tree.add_child(scroll, column)?;
    let epoch = tree.layer_epoch();
    tree.set_picture_owner(row, true)?;
    assert!(tree.layer_epoch() > epoch);
    let pinned = tree.layer_epoch();
    tree.set_picture_owner(row, true)?;
    assert_eq!(tree.layer_epoch(), pinned);
    tree.layout()?;
    let list = tree.record()?;
    let copies = list
        .commands
        .iter()
        .filter(|command| matches!(command, impasto_engine::scene::Command::Text { shaped, .. }
            if shaped.as_deref().is_some_and(|shaped| impasto_engine::text::test_support::mono_text(shaped) == "one")))
        .count();
    assert_eq!(copies, 1, "the row must not paint twice");
    let row_picture = impasto_engine::tree::picture_id::child_picture_id(row);
    let generation = tree
        .layer_tree()
        .pictures
        .iter()
        .find(|picture| picture.id == row_picture)
        .map(|picture| picture.generation)
        .expect("row picture");
    let scroll_picture = impasto_engine::tree::picture_id::child_picture_id(scroll);
    assert!(
        tree.layer_tree()
            .pictures
            .iter()
            .all(|picture| picture.id != scroll_picture),
        "a scroll with row owners does not keep one child picture"
    );
    tree.set_text(text, "two")?;
    tree.layout()?;
    tree.record()?;
    let rebuilt = tree
        .layer_tree()
        .pictures
        .iter()
        .find(|picture| picture.id == row_picture)
        .map(|picture| picture.generation)
        .expect("row picture");
    assert_ne!(generation, rebuilt);
    tree.set_size(top, 1.0, 30.0)?;
    tree.layout()?;
    tree.record()?;
    let held = tree
        .layer_tree()
        .pictures
        .iter()
        .find(|picture| picture.id == row_picture)
        .map(|picture| picture.generation)
        .expect("row picture");
    assert_eq!(rebuilt, held, "moving the spacer must reuse the row");
    Ok(())
}

#[test]
fn continuous_wheel_overscroll_accumulates_and_returns_cleanly() -> Result<(), impasto_engine::Error>
{
    let (mut tree, scroll) = viewport_scroll(ScrollAxis::Vertical, 200.0, 600.0)?;
    tree.set_scroll_physics(
        scroll,
        ScrollPhysics {
            accept: ScrollAccept::Always,
            ..ScrollPhysics::default()
        },
    )?;
    tree.layout()?;

    tree.pointer(PointerEvent::wheel_with_phase(
        20.0,
        20.0,
        0.0,
        0.0,
        -20.0,
        impasto_engine::input::ScrollPhase::Began,
    ));
    let first = tree.overscroll(scroll)?.1;
    assert!(first < 0.0, "expected negative top overscroll, got {first}");

    tree.pointer(PointerEvent::wheel_with_phase(
        20.0,
        20.0,
        16.0,
        0.0,
        -10.0,
        impasto_engine::input::ScrollPhase::Changed,
    ));
    let second = tree.overscroll(scroll)?.1;
    assert!(
        second < first,
        "continued pull must deepen overscroll ({first} -> {second})"
    );

    tree.pointer(PointerEvent::wheel_with_phase(
        20.0,
        20.0,
        32.0,
        0.0,
        0.0,
        impasto_engine::input::ScrollPhase::Ended,
    ));
    assert!(tree.tick_motions(32.0));
    let returning = tree.overscroll(scroll)?.1;
    tree.pointer(PointerEvent::wheel_with_phase(
        20.0,
        20.0,
        40.0,
        0.0,
        -500.0,
        WheelPhase::MomentumBegan,
    ));
    assert!(
        tree.motion_active(),
        "momentum interrupted the return spring"
    );
    assert_eq!(tree.overscroll(scroll)?.1, returning);
    for step in 1..=30 {
        let _ = tree.tick_motions(32.0 + f64::from(step) * 16.0);
    }
    assert!(
        tree.overscroll(scroll)?.1.abs() < 0.5,
        "overscroll spring should settle to zero, got {:?}",
        tree.overscroll(scroll)?
    );
    Ok(())
}

#[test]
fn trackpad_momentum_stays_with_its_scroll_and_bounces_once() -> Result<(), impasto_engine::Error> {
    let mut tree = Tree::new(mono());
    tree.set_viewport(0.0, 0.0, 200.0, 200.0)?;
    let root = tree.row(0.0)?;
    tree.set_fill(root)?;
    let left = tree.scroll_with(ScrollAxis::Vertical)?;
    let right = tree.scroll_with(ScrollAxis::Vertical)?;
    for id in [left, right] {
        tree.set_axis_size(
            id,
            impasto_engine::tree::AxisSize::Points(100.0),
            impasto_engine::tree::AxisSize::Points(200.0),
        )?;
        let body = tree.sized(100.0, 600.0)?;
        tree.add_child(id, body)?;
        tree.add_child(root, id)?;
    }
    tree.layout()?;
    let left_x = tree.rect(left)?.x + 10.0;
    let right_x = tree.rect(right)?.x + 10.0;
    let wheel = |x, time, dy, phase| PointerEvent::wheel_with_phase(x, 10.0, time, 0.0, dy, phase);
    tree.pointer(wheel(left_x, 0.0, 20.0, WheelPhase::Began));
    tree.pointer(wheel(left_x, 8.0, 0.0, WheelPhase::Ended));
    tree.pointer(wheel(right_x, 16.0, 40.0, WheelPhase::MomentumBegan));
    assert_eq!(tree.scroll_offset(left)?.1, 60.0);
    assert_eq!(tree.scroll_offset(right)?.1, 0.0);
    assert_eq!(tree.scroll_phase(left)?, ScrollPhase::Coasting);

    tree.set_motion_clock(24.0);
    tree.pointer(wheel(right_x, 24.0, 4000.0, WheelPhase::MomentumChanged));
    assert_eq!(tree.scroll_offset(left)?.1, 400.0);
    assert_eq!(
        tree.overscroll(left)?.1,
        0.0,
        "impact starts at the boundary"
    );
    assert_eq!(tree.scroll_phase(left)?, ScrollPhase::Settling);
    let _ = tree.tick_motions(66.0);
    let peak = tree.overscroll(left)?.1;
    assert!((15.0..=30.01).contains(&peak), "impact peaked at {peak}");
    assert!(
        tree.pointer(wheel(right_x, 70.0, -3000.0, WheelPhase::MomentumChanged))
            .is_empty()
    );
    tree.pointer(wheel(right_x, 100.0, 0.0, WheelPhase::MomentumEnded));
    assert_eq!(tree.overscroll(left)?.1, peak, "tail disturbed the bounce");
    assert_eq!(tree.scroll_offset(right)?.1, 0.0);
    assert!(!tree.tick_motions(324.0));
    assert_eq!(tree.overscroll(left)?.1, 0.0);
    assert_eq!(tree.scroll_phase(left)?, ScrollPhase::Idle);
    tree.pointer(wheel(right_x, 330.0, 20.0, WheelPhase::Began));
    assert_eq!(tree.scroll_offset(right)?.1, 20.0);
    Ok(())
}

#[test]
fn trackpad_release_after_a_pause_starts_at_the_held_stretch() -> Result<(), impasto_engine::Error>
{
    let (mut tree, scroll) = viewport_scroll(ScrollAxis::Vertical, 100.0, 1600.0)?;
    tree.set_viewport(0.0, 0.0, 100.0, 900.0)?;
    tree.set_max_size(scroll, 100.0, 900.0)?;
    tree.set_scroll_physics(
        scroll,
        ScrollPhysics {
            accept: ScrollAccept::Overflow,
            ..ScrollPhysics::default()
        },
    )?;
    tree.layout()?;
    let wheel = |time, dy, phase| PointerEvent::wheel_with_phase(20.0, 20.0, time, 0.0, dy, phase);
    tree.pointer(wheel(0.0, -300.0, WheelPhase::MayBegin));
    assert_eq!(tree.overscroll(scroll)?.1, 0.0);
    tree.pointer(wheel(8.0, -300.0, WheelPhase::Began));
    let held = tree.overscroll(scroll)?.1;
    assert!(
        (-80.0..=-70.0).contains(&held),
        "desktop pull stretched to {held}"
    );
    assert!(!tree.tick_motions(8.0));

    tree.set_motion_clock(508.0);
    tree.pointer(wheel(508.0, 0.0, WheelPhase::Ended));
    assert!(tree.tick_motions(508.0));
    assert_eq!(tree.overscroll(scroll)?.1, held);
    assert!(tree.tick_motions(608.0));
    let returning = tree.overscroll(scroll)?.1;
    assert!(
        returning < 0.0 && returning > held * 0.35,
        "returning stretch: {returning}"
    );
    assert!(!tree.tick_motions(858.0));
    assert_eq!(tree.overscroll(scroll)?.1, 0.0);
    Ok(())
}

#[test]
fn overflow_wheel_skips_short_content_and_keeps_explicit_always()
-> Result<(), impasto_engine::Error> {
    let (mut tree, scroll) = viewport_scroll(ScrollAxis::Vertical, 100.0, 50.0)?;
    tree.set_scroll_physics(
        scroll,
        ScrollPhysics {
            accept: ScrollAccept::Overflow,
            ..ScrollPhysics::default()
        },
    )?;
    let pull = PointerEvent::wheel_with_phase(20.0, 20.0, 0.0, 0.0, -60.0, WheelPhase::Began);
    assert!(tree.pointer(pull).is_empty());
    assert_eq!(tree.overscroll(scroll)?.1, 0.0);
    tree.set_scroll_physics(
        scroll,
        ScrollPhysics {
            accept: ScrollAccept::Always,
            ..ScrollPhysics::default()
        },
    )?;
    assert_eq!(tree.pointer(pull), [Gesture::Wheel(scroll, 0.0, -60.0)]);
    assert!(tree.overscroll(scroll)?.1 < 0.0);
    Ok(())
}

#[test]
fn regrabbing_during_overscroll_preserves_stretch_without_snap() -> Result<(), impasto_engine::Error>
{
    let (mut tree, scroll) = viewport_scroll(ScrollAxis::Vertical, 200.0, 600.0)?;
    tree.set_scroll_physics(
        scroll,
        ScrollPhysics {
            accept: ScrollAccept::Always,
            ..ScrollPhysics::default()
        },
    )?;
    tree.layout()?;

    tree.resolve_scroll(scroll, 0.0, -60.0)?;
    let pulled = tree.overscroll(scroll)?.1;
    assert!(pulled < -10.0);

    tree.pointer(event(Phase::Down, 20.0, 40.0, 0.0));
    // Drag past slop downward (further into negative offset/overscroll).
    let _ = tree.pointer(event(Phase::Move, 20.0, 55.0, 16.0));
    let after_grab = tree.overscroll(scroll)?.1;
    assert!(
        after_grab <= pulled + 0.5,
        "re-grabbing should not snap overscroll back ({pulled} -> {after_grab})"
    );
    Ok(())
}

#[test]
fn nested_pre_scroll_conserves_deltas_collapses_before_inner_and_hands_off_fling()
-> Result<(), impasto_engine::Error> {
    let mut tree = Tree::new(mono());
    tree.set_viewport(0.0, 0.0, 120.0, 200.0)?;
    let root = tree.column(0.0)?;
    tree.set_fill(root)?;
    let outer = tree.scroll()?;
    tree.set_size(outer, 120.0, 200.0)?;
    let outer_content = tree.column(0.0)?;
    let header = tree.sized(120.0, 80.0)?;
    let inner = tree.scroll()?;
    tree.set_size(inner, 120.0, 200.0)?;
    let body = tree.sized(120.0, 600.0)?;
    tree.add_child(inner, body)?;
    tree.add_child(outer_content, header)?;
    tree.add_child(outer_content, inner)?;
    tree.add_child(outer, outer_content)?;
    tree.add_child(root, outer)?;
    tree.set_scroll_chain_mode(
        outer,
        impasto_engine::tree::ScrollChainMode::PreScroll {
            min: 0.0,
            max: 80.0,
            axis: ScrollAxis::Vertical,
        },
    )?;
    tree.layout()?;

    // Pull forward 120pt: outer PreScroll consumes 80pt first, inner gets 40pt; total == 120pt.
    let s1 = tree.apply_chained_delta(inner, 0.0, 120.0)?;
    assert_eq!(tree.scroll_offset(outer)?.1, 80.0);
    assert_eq!(s1.offset_y, 40.0);
    assert_eq!(tree.overscroll(outer)?.1, 0.0);
    assert_eq!(s1.overscroll_y, 0.0);

    // Pull backward 100pt: inner scrolls back 40 -> 0 first, then outer expands 80 -> 20, total == 100pt, no overscroll.
    let s2 = tree.apply_chained_delta(inner, 0.0, -100.0)?;
    assert_eq!(s2.offset_y, 0.0);
    assert_eq!(tree.scroll_offset(outer)?.1, 20.0);
    assert_eq!(tree.overscroll(outer)?.1, 0.0);
    assert_eq!(s2.overscroll_y, 0.0);

    // Further backward pull of 50pt expands outer to 0 and stretches ONLY outer (final receiver).
    let s3 = tree.apply_chained_delta(inner, 0.0, -50.0)?;
    assert_eq!(tree.scroll_offset(outer)?.1, 0.0);
    assert_eq!(s3.overscroll_y, 0.0);
    assert!(tree.overscroll(outer)?.1 < 0.0);

    // Fling forward from 0 on inner: PreScroll outer finishes 0 -> 80 then hands off remaining velocity to inner.
    tree.resolve_scroll(outer, 0.0, 0.0)?;
    tree.resolve_scroll(inner, 0.0, 0.0)?;
    tree.arm_fling(inner, 0.0, -1.5)?;
    let mut now = 0.0;
    for _ in 0..40 {
        now += 16.0;
        tree.tick_motions(now);
    }
    assert!(
        tree.scroll_offset(outer)?.1 >= 79.0 && tree.scroll_offset(inner)?.1 > 10.0,
        "expected outer=80 + inner>10 after handoff, got outer={}, inner={}",
        tree.scroll_offset(outer)?.1,
        tree.scroll_offset(inner)?.1
    );
    Ok(())
}
