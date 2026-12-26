use impasto_engine::{
    input::{DoubleTapConfig, Phase, PointerEvent, RecognizerSet},
    semantics::SemanticsRole,
    text::{Edit, MonoShaper, TextEditor},
    tree::{AxisSize, FocusDirection, Gesture, RowCrossAlign, ScrollEdge, Tree},
};

fn color() -> [u8; 4] {
    [0, 0, 0, 255]
}

#[test]
fn baseline_row_shifts_16_28_40_and_a_column_is_unchanged() -> Result<(), impasto_engine::Error> {
    let mut tree = Tree::new(MonoShaper::default());
    let row = tree.row(0.0)?;
    tree.set_row_cross(row, RowCrossAlign::Baseline)?;
    let small = tree.text("A", 16.0, color())?;
    let mid = tree.text("A", 28.0, color())?;
    let large = tree.text("A", 40.0, color())?;
    tree.add_child(row, small)?;
    tree.add_child(row, mid)?;
    tree.add_child(row, large)?;
    tree.layout()?;
    let small = tree.rect(small)?;
    let mid = tree.rect(mid)?;
    let large = tree.rect(large)?;
    // Taffy aligns on the first baseline and then rounds. The offsets are the
    // rounded form of 19.2 / 9.6 / 0.
    assert!((small.y - 19.0).abs() < 0.05, "small {}", small.y);
    assert!((mid.y - 10.0).abs() < 0.05, "mid {}", mid.y);
    assert!(large.y.abs() < 0.05, "large {}", large.y);

    let mut plain = Tree::new(MonoShaper::default());
    let column = plain.column(0.0)?;
    let child = plain.text("A", 16.0, color())?;
    plain.add_child(column, child)?;
    plain.layout()?;
    let before = plain.rect(child)?;
    plain.set_row_cross(column, RowCrossAlign::Baseline)?;
    plain.layout()?;
    assert_eq!(plain.rect(child)?, before);
    plain.set_viewport(0.0, 0.0, 100.0, 40.0)?;
    plain.set_fill(column)?;
    plain.set_row_cross(column, RowCrossAlign::Center)?;
    plain.layout()?;
    let centered = plain.rect(child)?;
    assert!(
        (centered.x - (100.0 - centered.w) / 2.0).abs() < 0.5,
        "x={} w={}",
        centered.x,
        centered.w
    );
    plain.set_row_cross(column, RowCrossAlign::Stretch)?;
    plain.layout()?;
    let stretched = plain.rect(child)?;
    assert!(
        (stretched.w - 100.0).abs() < 0.5,
        "stretched w={}",
        stretched.w
    );
    Ok(())
}

#[test]
fn commit_replaces_composing_and_insert_keeps_it() {
    let mut editor = TextEditor::new("");
    editor.apply(Edit::SetComposing("ni".to_owned()));
    let mut inserted = editor.clone();
    inserted.apply(Edit::Insert("!".to_owned()));
    assert_eq!(inserted.value().text, "ni!");
    assert!(inserted.value().composing.is_none());
    editor.apply(Edit::Commit("你".to_owned()));
    assert_eq!(editor.value().text, "你");
    assert!(editor.value().composing.is_none());
}

#[test]
fn set_text_clamps_composing_and_undo_still_restores() -> Result<(), impasto_engine::Error> {
    let mut tree = Tree::new(MonoShaper::default());
    let text = tree.text("hello", 16.0, color())?;
    tree.text_edit(text, Edit::Insert("hello".to_owned()))?;
    tree.text_edit(text, Edit::SetComposing("xx".to_owned()))?;
    tree.set_text(text, "ab")?;
    let (_, value) = tree.editor_snapshot(text).unwrap();
    assert_eq!(value.text, "ab");
    assert!(value.composing.is_some());
    assert!(value.composing.unwrap().end <= 2);
    tree.text_edit(text, Edit::Undo)?;
    assert_eq!(tree.editor_text(text).as_deref(), Some("hello"));
    Ok(())
}

#[test]
fn caret_is_reported_only_for_the_focused_editor() -> Result<(), impasto_engine::Error> {
    let mut tree = Tree::new(MonoShaper::default());
    let column = tree.column(0.0)?;
    let text = tree.text("hi", 16.0, color())?;
    let other = tree.text("no", 16.0, color())?;
    tree.add_child(column, text)?;
    tree.add_child(column, other)?;
    tree.set_focusable(text, true)?;
    tree.focus(text)?;
    tree.text_edit(text, Edit::Load("hi".to_owned()))?;
    tree.layout()?;
    let update = tree.semantics().expect("semantics");
    let focused = update
        .nodes
        .iter()
        .find(|node| node.id == impasto_engine::semantics::SemanticsId::from_node(text))
        .expect("focused");
    let extent = tree.editor_snapshot(text).unwrap().1.selection.extent;
    assert_eq!(focused.caret, Some(extent));
    let idle = update
        .nodes
        .iter()
        .find(|node| node.id == impasto_engine::semantics::SemanticsId::from_node(other))
        .expect("other");
    assert_eq!(idle.caret, None);
    let _ = SemanticsRole::Text;
    Ok(())
}

#[test]
fn overscroll_past_the_edge_uses_the_curve_and_does_not_rewrite_pictures()
-> Result<(), impasto_engine::Error> {
    let mut tree = Tree::new(MonoShaper::default());
    tree.set_viewport(0.0, 0.0, 100.0, 40.0)?;
    let scroll = tree.scroll()?;
    let child = tree.sized(20.0, 20.0)?;
    tree.add_child(scroll, child)?;
    tree.layout()?;
    tree.record()?;
    tree.set_scroll_offset(scroll, 0.0, 50.0)?;
    let (_, overscroll) = tree.overscroll(scroll)?;
    let expected = impasto_engine::motion::ScrollPhysics::BOUNCING
        .resolved_band()
        .stretch(50.0, tree.rect(scroll)?.h);
    assert!(
        (overscroll - expected).abs() < 0.01,
        "overscroll={overscroll} expected={expected}"
    );
    tree.record()?;
    assert_eq!(tree.picture_writes(), 0);
    Ok(())
}

#[test]
fn double_tap_waits_then_clicks_or_fires_on_the_second_up() -> Result<(), impasto_engine::Error> {
    let mut tree = Tree::new(MonoShaper::default());
    let region = tree.pointer_region()?;
    let child = tree.sized(40.0, 40.0)?;
    tree.add_child(region, child)?;
    tree.set_recognizers(
        region,
        RecognizerSet {
            tap: true,
            double_tap: Some(DoubleTapConfig::default()),
            ..RecognizerSet::default()
        },
    )?;
    tree.layout()?;
    let down = PointerEvent::new(Phase::Down, 10.0, 10.0, 0.0);
    tree.pointer(down);
    let up = tree.pointer(PointerEvent::new(Phase::Up, 10.0, 10.0, 20.0));
    assert!(
        !up.iter()
            .any(|gesture| matches!(gesture, Gesture::Click(_))),
        "first up waits: {up:?}"
    );
    let late = tree.tick(400.0);
    assert!(
        late.iter()
            .any(|gesture| matches!(gesture, Gesture::Click(id) if *id == region)),
        "window emits click: {late:?}"
    );

    tree.pointer(PointerEvent::new(Phase::Down, 10.0, 10.0, 1000.0));
    tree.pointer(PointerEvent::new(Phase::Up, 10.0, 10.0, 1020.0));
    let second = tree.pointer(PointerEvent::new(Phase::Down, 12.0, 12.0, 1100.0));
    assert_eq!(second, vec![Gesture::Press(region)]);
    assert_eq!(
        tree.pointer(PointerEvent::new(Phase::Up, 12.0, 12.0, 1120.0)),
        vec![Gesture::Release(region), Gesture::DoubleTap(region)]
    );
    Ok(())
}

#[test]
fn focus_right_stays_in_the_band_above_a_nested_row() -> Result<(), impasto_engine::Error> {
    let mut tree = Tree::new(MonoShaper::default());
    let column = tree.column(10.0)?;
    let row = tree.row(8.0)?;
    let nested = tree.row(0.0)?;
    let left = tree.sized(40.0, 40.0)?;
    let right = tree.sized(40.0, 40.0)?;
    let below = tree.sized(40.0, 40.0)?;
    tree.set_focusable(left, true)?;
    tree.set_focusable(right, true)?;
    tree.set_focusable(below, true)?;
    tree.add_child(row, left)?;
    tree.add_child(row, right)?;
    tree.add_child(nested, below)?;
    tree.add_child(column, row)?;
    tree.add_child(column, nested)?;
    tree.layout()?;
    tree.focus(left)?;
    let moved = tree.focus_step(FocusDirection::Right);
    assert!(
        moved
            .iter()
            .any(|gesture| matches!(gesture, Gesture::Focus(id) if *id == right)),
        "stays in the band: {moved:?}"
    );
    Ok(())
}

#[test]
fn scroll_into_view_arms_a_spring_toward_the_child() -> Result<(), impasto_engine::Error> {
    let mut tree = Tree::new(MonoShaper::default());
    tree.set_viewport(0.0, 0.0, 100.0, 40.0)?;
    let scroll = tree.scroll()?;
    tree.set_axis_size(scroll, AxisSize::Points(100.0), AxisSize::Points(40.0))?;
    let child = tree.sized(20.0, 200.0)?;
    tree.add_child(scroll, child)?;
    tree.layout()?;
    assert!(tree.scroll_into_view(child, ScrollEdge::End)?);
    tree.tick_motions(500.0);
    let (_, y) = tree.scroll_offset(scroll)?;
    assert!(y > 1.0, "scrolled {y}");
    Ok(())
}

#[test]
fn fling_target_is_clamped_to_the_scroll_limit() -> Result<(), impasto_engine::Error> {
    let mut tree = Tree::new(MonoShaper::default());
    tree.set_viewport(0.0, 0.0, 100.0, 40.0)?;
    let scroll = tree.scroll()?;
    let child = tree.sized(20.0, 80.0)?;
    tree.add_child(scroll, child)?;
    tree.layout()?;
    tree.arm_fling(scroll, 0.0, 10.0)?;
    let (_, y) = tree.fling_target(scroll).expect("coasting");
    let content = tree.rect(child)?;
    let view = tree.rect(scroll)?;
    let limit = (content.h - view.h).max(0.0);
    assert!(y <= limit + 0.01, "target {y} limit {limit}");
    Ok(())
}

#[test]
fn transition_animates_without_picture_writes() -> Result<(), impasto_engine::Error> {
    let mut tree = Tree::new(MonoShaper::default());
    let fade = tree.opacity(254)?;
    let text = tree.text("Hi", 16.0, color())?;
    tree.add_child(fade, text)?;
    tree.layout()?;
    let _ = tree.record()?;
    let epoch = tree.layer_epoch();
    let before = held_pictures(&tree.layer_tree());
    for alpha in [200u8, 128] {
        tree.set_alpha(fade, alpha)?;
        let _ = tree.record()?;
        assert_eq!(tree.picture_writes(), 0, "alpha {alpha}");
        assert!(tree.layer_epoch() > epoch);
        let after = held_pictures(&tree.layer_tree());
        assert_eq!(after.len(), before.len());
        for ((generation, commands), (next_generation, next_commands)) in before.iter().zip(&after)
        {
            assert_eq!(generation, next_generation);
            assert!(std::sync::Arc::ptr_eq(commands, next_commands));
        }
    }
    Ok(())
}

#[test]
fn alpha_flip_255_254_switches_track() -> Result<(), impasto_engine::Error> {
    let mut tree = Tree::new(MonoShaper::default());
    let root = tree.column(0.0)?;
    let stay = tree.text("stay", 16.0, color())?;
    let fade = tree.opacity(255)?;
    let body = tree.text("body", 16.0, color())?;
    tree.add_child(fade, body)?;
    tree.add_child(root, stay)?;
    tree.add_child(root, fade)?;
    tree.layout()?;
    let _ = tree.record()?;
    assert_eq!(tree.picture_cache_len(), 1);

    tree.set_alpha(fade, 254)?;
    let _ = tree.record()?;
    assert!(tree.picture_writes() > 0);
    assert!(tree.layer_tree().layers.iter().any(|layer| matches!(
        layer.kind,
        impasto_engine::scene::LayerKind::Opacity { alpha: 254, .. }
    )));
    let _ = tree.record()?;
    assert_eq!(tree.picture_writes(), 0);

    tree.set_alpha(fade, 255)?;
    let _ = tree.record()?;
    assert!(tree.picture_writes() > 0);
    assert!(
        tree.layer_tree().layers.iter().all(|layer| {
            !matches!(layer.kind, impasto_engine::scene::LayerKind::Opacity { .. })
        })
    );
    assert_eq!(tree.picture_cache_len(), 1);
    let _ = tree.record()?;
    assert_eq!(tree.picture_writes(), 0);
    Ok(())
}

fn held_pictures(
    tree: &impasto_engine::scene::LayerTree,
) -> Vec<(u64, std::sync::Arc<[impasto_engine::scene::Command]>)> {
    tree.pictures
        .iter()
        .map(|picture| {
            (
                picture.generation,
                std::sync::Arc::clone(picture.commands()),
            )
        })
        .collect()
}

#[test]
fn gesture_relations_validate_cycles_and_compose_simultaneous_exclusive_require_failure()
-> Result<(), impasto_engine::Error> {
    use impasto_engine::input::{
        DragAxis, GestureRecognizerKind, GestureRelation, PointerId, PointerKind, RecognizerRef,
    };

    let mut tree = Tree::new(MonoShaper::default());
    tree.set_viewport(0.0, 0.0, 120.0, 100.0)?;
    let root = tree.column(0.0)?;
    tree.set_fill(root)?;
    let scroll = tree.scroll()?;
    tree.set_size(scroll, 120.0, 100.0)?;
    let child = tree.pointer_region()?;
    let inner = tree.sized(120.0, 300.0)?;
    tree.set_recognizers(
        child,
        RecognizerSet {
            drag: Some(DragAxis::Vertical),
            long_press: true,
            ..RecognizerSet::default()
        },
    )?;
    tree.add_child(child, inner)?;
    tree.add_child(scroll, child)?;
    tree.add_child(root, scroll)?;
    tree.layout()?;

    let child_drag = RecognizerRef {
        node: child,
        kind: GestureRecognizerKind::Drag,
    };
    let scroll_rec = RecognizerRef {
        node: scroll,
        kind: GestureRecognizerKind::Scroll,
    };
    let child_tap = RecognizerRef {
        node: child,
        kind: GestureRecognizerKind::Tap,
    };
    let child_lp = RecognizerRef {
        node: child,
        kind: GestureRecognizerKind::LongPress,
    };

    // Cycle in RequireFailure must be rejected.
    assert!(
        tree.set_gesture_relations(
            root,
            vec![
                GestureRelation::RequireFailure {
                    dependent: child_tap,
                    target: child_lp,
                },
                GestureRelation::RequireFailure {
                    dependent: child_lp,
                    target: child_tap,
                },
            ],
        )
        .is_err()
    );

    // Self-relation must be rejected.
    assert!(
        tree.set_gesture_relations(
            root,
            vec![GestureRelation::Simultaneous(child_drag, child_drag)]
        )
        .is_err()
    );

    // Simultaneous child Drag + parent Scroll delivers drag events to child while scroll moves.
    tree.set_gesture_relations(
        root,
        vec![GestureRelation::Simultaneous(child_drag, scroll_rec)],
    )?;
    let mut down = PointerEvent::new(Phase::Down, 20.0, 80.0, 0.0);
    down.kind = PointerKind::Touch;
    down.pointer = PointerId(1);
    tree.pointer(down);

    let mut move_ev = PointerEvent::new(Phase::Move, 20.0, 40.0, 16.0);
    move_ev.kind = PointerKind::Touch;
    move_ev.pointer = PointerId(1);
    move_ev.button = impasto_engine::input::Button::None;
    let moved = tree.pointer(move_ev);
    assert!(moved.contains(&Gesture::DragBegin(scroll)), "got {moved:?}");
    assert!(moved.contains(&Gesture::DragBegin(child)), "got {moved:?}");
    assert!(tree.scroll_offset(scroll)?.1 > 0.0);

    let mut cancel = PointerEvent::new(Phase::Cancel, 20.0, 40.0, 32.0);
    cancel.kind = PointerKind::Touch;
    cancel.pointer = PointerId(1);
    cancel.buttons = impasto_engine::input::Buttons::empty();
    let cancelled = tree.pointer(cancel);
    assert!(cancelled.contains(&Gesture::DragEnd(scroll, 0.0, 0.0)));
    assert!(cancelled.contains(&Gesture::DragEnd(child, 0.0, 0.0)));

    // RequireFailure: child Tap waits for parent DoubleTap before committing.
    let parent_dt = tree.pointer_region()?;
    tree.set_recognizers(
        parent_dt,
        RecognizerSet {
            double_tap: Some(DoubleTapConfig {
                slop: 8.0,
                window_ms: 250.0,
            }),
            ..RecognizerSet::default()
        },
    )?;
    let leaf = tree.pointer_region()?;
    tree.set_size(leaf, 80.0, 40.0)?;
    tree.set_recognizers(
        leaf,
        RecognizerSet {
            tap: true,
            ..RecognizerSet::default()
        },
    )?;
    tree.add_child(parent_dt, leaf)?;
    tree.add_child(root, parent_dt)?;
    tree.layout()?;
    tree.set_gesture_relations(
        parent_dt,
        vec![GestureRelation::RequireFailure {
            dependent: RecognizerRef {
                node: leaf,
                kind: GestureRecognizerKind::Tap,
            },
            target: RecognizerRef {
                node: parent_dt,
                kind: GestureRecognizerKind::DoubleTap,
            },
        }],
    )?;
    let rect = tree.rect(leaf)?;
    let cx = rect.x + 10.0;
    let cy = rect.y + 10.0;
    tree.pointer(PointerEvent::new(Phase::Down, cx, cy, 100.0));
    let up1 = tree.pointer(PointerEvent {
        buttons: impasto_engine::input::Buttons::empty(),
        ..PointerEvent::new(Phase::Up, cx, cy, 110.0)
    });
    assert!(!up1.contains(&Gesture::Click(leaf)));
    // Second tap within window triggers DoubleTap on parent without Click on child.
    tree.pointer(PointerEvent::new(Phase::Down, cx, cy, 150.0));
    let up2 = tree.pointer(PointerEvent {
        buttons: impasto_engine::input::Buttons::empty(),
        ..PointerEvent::new(Phase::Up, cx, cy, 160.0)
    });
    assert!(up2.contains(&Gesture::DoubleTap(parent_dt)), "got {up2:?}");
    assert!(!up2.contains(&Gesture::Click(leaf)));
    Ok(())
}

#[test]
fn swipe_and_two_finger_rotate_with_mid_lift_work() -> Result<(), impasto_engine::Error> {
    use impasto_engine::input::{PointerId, PointerKind, SwipeConfig, SwipeDirection};

    let mut tree = Tree::new(MonoShaper::default());
    tree.set_viewport(0.0, 0.0, 200.0, 200.0)?;
    let target = tree.pointer_region()?;
    tree.set_size(target, 200.0, 200.0)?;
    tree.set_recognizers(
        target,
        RecognizerSet {
            tap: true,
            swipe: Some(SwipeConfig {
                directions: SwipeDirection::RIGHT | SwipeDirection::LEFT,
                min_distance: 40.0,
                min_velocity: 0.2,
            }),
            rotate: true,
            ..RecognizerSet::default()
        },
    )?;
    tree.layout()?;

    // Fast right swipe fires Swipe and suppresses Click.
    let mut down = PointerEvent::new(Phase::Down, 20.0, 100.0, 0.0);
    down.kind = PointerKind::Touch;
    down.pointer = PointerId(1);
    tree.pointer(down);
    let mut mov = PointerEvent::new(Phase::Move, 70.0, 100.0, 20.0);
    mov.kind = PointerKind::Touch;
    mov.pointer = PointerId(1);
    mov.button = impasto_engine::input::Button::None;
    tree.pointer(mov);
    let mut up = PointerEvent::new(Phase::Up, 110.0, 100.0, 40.0);
    up.kind = PointerKind::Touch;
    up.pointer = PointerId(1);
    up.buttons = impasto_engine::input::Buttons::empty();
    let swipe_out = tree.pointer(up);
    assert!(
        swipe_out.iter().any(|g| matches!(
            g,
            Gesture::Swipe {
                id,
                direction: SwipeDirection::RIGHT,
                ..
            } if *id == target
        )),
        "expected right swipe: {swipe_out:?}"
    );
    assert!(!swipe_out.contains(&Gesture::Click(target)));

    // Two-finger rotation tracks incremental angle & ends cleanly on finger lift.
    let mut t1 = PointerEvent::new(Phase::Down, 120.0, 100.0, 100.0);
    t1.kind = PointerKind::Touch;
    t1.pointer = PointerId(10);
    tree.pointer(t1);
    let mut t2 = PointerEvent::new(Phase::Down, 80.0, 100.0, 100.0);
    t2.kind = PointerKind::Touch;
    t2.pointer = PointerId(11);
    let rot_begin = tree.pointer(t2);
    assert!(rot_begin.iter().any(|g| matches!(
        g,
        Gesture::Rotate {
            id,
            phase: Phase::Down,
            ..
        } if *id == target
    )));

    // Rotate 90 degrees CCW around (100, 100): (100, 80) and (100, 120).
    let mut m1 = PointerEvent::new(Phase::Move, 100.0, 80.0, 120.0);
    m1.kind = PointerKind::Touch;
    m1.pointer = PointerId(10);
    m1.button = impasto_engine::input::Button::None;
    tree.pointer(m1);
    let mut m2 = PointerEvent::new(Phase::Move, 100.0, 120.0, 120.0);
    m2.kind = PointerKind::Touch;
    m2.pointer = PointerId(11);
    m2.button = impasto_engine::input::Button::None;
    let rot_move = tree.pointer(m2);
    let angle = rot_move
        .iter()
        .find_map(|g| match *g {
            Gesture::Rotate {
                id,
                angle,
                phase: Phase::Move,
                ..
            } if id == target => Some(angle),
            _ => None,
        })
        .expect("rotate move");
    assert!(
        (angle.abs() - std::f32::consts::FRAC_PI_2).abs() < 0.05,
        "angle={angle}"
    );

    // Lift one finger: session ends cleanly; next finger down starts fresh at angle 0.
    let mut u2 = PointerEvent::new(Phase::Up, 100.0, 120.0, 140.0);
    u2.kind = PointerKind::Touch;
    u2.pointer = PointerId(11);
    u2.buttons = impasto_engine::input::Buttons::empty();
    let rot_end = tree.pointer(u2);
    assert!(rot_end.iter().any(|g| matches!(
        g,
        Gesture::Rotate {
            id,
            phase: Phase::Up,
            ..
        } if *id == target
    )));

    let mut t3 = PointerEvent::new(Phase::Down, 100.0, 120.0, 160.0);
    t3.kind = PointerKind::Touch;
    t3.pointer = PointerId(12);
    let restart = tree.pointer(t3);
    assert!(restart.iter().any(|g| matches!(
        g,
        Gesture::Rotate {
            id,
            angle,
            delta,
            phase: Phase::Down,
            ..
        } if *id == target && *angle == 0.0 && *delta == 0.0
    )));
    Ok(())
}
