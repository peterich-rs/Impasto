use super::diff::{ShownRow, diff_rows};
use super::prefix::PrefixHeights;
use super::window::{
    FLING_VIEW_FACTOR, REFRESH_THRESHOLD, drag_origin, estimate_height, near_end, pull_delta,
    stabilize_window, sticky_translate, thumb_length, thumb_offset, window_range,
    window_range_for_offset,
};
use super::{DriverSet, ListItem, ListNodes, ListOp};
use crate::{text::MonoShaper, tree::Tree};

fn close(left: f32, right: f32) -> bool {
    (left - right).abs() < 1e-4
}

#[test]
fn fenwick_matches_the_naive_prefix() {
    let mut prefix = PrefixHeights::default();
    prefix.rebuild(&[10.0, 30.0]);
    assert_eq!(prefix.find_index(0.0), 0);
    assert_eq!(prefix.find_index(10.0), 1);
    assert_eq!(prefix.find_index(100.0), 2);
    assert!(close(prefix.item_start(0), 0.0));
    assert!(close(prefix.item_start(1), 10.0));
    assert!(close(prefix.total(), 40.0));

    let mut heights = Vec::new();
    let mut naive = 0.0;
    let mut naive_prefix = vec![0.0];
    for index in 0..1000 {
        let height = if index % 2 == 0 { 12.0 } else { 28.0 };
        heights.push(height);
        naive += height;
        naive_prefix.push(naive);
    }
    let mut alternating = PrefixHeights::default();
    alternating.rebuild(&heights);
    let mut index = 0;
    while index <= 1000 {
        assert!(close(alternating.item_start(index), naive_prefix[index]));
        index += 17;
    }
    assert_eq!(alternating.find_index(naive_prefix[400]), 400);
    let reversed: Vec<f32> = heights.iter().rev().copied().collect();
    alternating.rebuild(&reversed);
    assert!(close(alternating.height_at(0), heights[999]));
    assert!(close(alternating.item_start(1), heights[999]));
    alternating.add(0, 5.0);
    assert!(close(alternating.height_at(0), heights[999] + 5.0));
}

#[test]
fn window_thumb_and_pull_match_the_old_module() {
    let mut prefix = PrefixHeights::default();
    prefix.rebuild(&[10.0, 30.0]);
    let view = window_range(&prefix, 0.0, 10.0, 4);
    assert_eq!(view.start, 0);
    assert!(view.end <= 2);
    let held = window_range_for_offset(&prefix, 0.0, 10.0, 0, None);
    let plain = window_range(&prefix, 0.0, 10.0, 0);
    assert_eq!(held.start, plain.start);
    assert_eq!(held.end, plain.end);
    let flung = window_range_for_offset(&prefix, 0.0, 10.0, 0, Some(40.0));
    assert!(flung.end > held.end);

    let mut rows = PrefixHeights::default();
    rows.rebuild(&vec![10.0; 80]);
    let plain = window_range_for_offset(&rows, 100.0, 200.0, 4, None);
    let led = window_range_for_offset(&rows, 100.0, 200.0, 4, Some(450.0));
    assert!(led.end > plain.end);
    let grown = stabilize_window(
        &rows,
        plain,
        super::window::WindowRange {
            start: plain.start + 1,
            ..plain
        },
        4,
    );
    assert_eq!(grown.start, plain.start);
    let shifted = stabilize_window(
        &rows,
        plain,
        super::window::WindowRange {
            start: plain.start + 5,
            ..plain
        },
        4,
    );
    assert_eq!(shifted.start, plain.start + 5);

    let past = window_range(&prefix, 100.0, 10.0, 4);
    assert_eq!(past.start, 2);
    assert_eq!(past.end, 2);
    assert!(close(past.top, 40.0));
    assert!(close(past.bottom, 0.0));

    assert!(close(estimate_height(28.0), 28.0));
    assert!(close(estimate_height(0.0), 1.0));
    assert!(close(estimate_height(f32::NAN), 1.0));
    assert!(close(estimate_height(-4.0), 1.0));
    assert!(close(sticky_translate(None, 40.0, 20.0), 0.0));
    assert!(close(sticky_translate(Some(100.0), 50.0, 30.0), 0.0));
    assert!(close(sticky_translate(Some(80.0), 50.0, 40.0), -10.0));
    assert!(close(pull_delta(0.0, -12.0, 0.0), 12.0));
    assert!(close(pull_delta(8.0, -4.0, 0.0), 0.0));
    assert!(close(pull_delta(0.0, 4.0, 4.0), 0.0));
    let pulled = drag_origin(0.0, 0.0, 0.0, -22.0, 0.55);
    assert!(close(pulled.1, -40.0));
    assert_eq!(drag_origin(3.0, 4.0, 9.0, 9.0, 0.0), (3.0, 4.0));
    assert!(close(REFRESH_THRESHOLD, 64.0));
    assert!(close(thumb_length(100.0, 400.0), 25.0));
    assert!(close(thumb_offset(100.0, 400.0, 300.0), 75.0));
    assert!(close(thumb_length(40.0, 1000.0), 24.0));
    assert!(!near_end(96, 100, 4));
    assert!(near_end(97, 100, 4));

    let mut long_rows = PrefixHeights::default();
    long_rows.rebuild(&vec![10.0; 200]);
    let capped = window_range_for_offset(&long_rows, 0.0, 100.0, 2, Some(5000.0));
    assert!(close(FLING_VIEW_FACTOR, 3.0));
    #[expect(
        clippy::cast_possible_truncation,
        reason = "10 * FLING_VIEW_FACTOR is 30 rows"
    )]
    let window = (10.0 * FLING_VIEW_FACTOR) as usize;
    assert!(capped.end - capped.start <= window + 4);
    assert_eq!(capped.start, 0);
    let upward = window_range_for_offset(&long_rows, 1000.0, 100.0, 2, Some(0.0));
    assert!(upward.end - upward.start <= window + 4);
    assert!(upward.start <= long_rows.find_index(1000.0));
}

#[test]
fn diff_detaches_adopts_and_places_from_the_end() {
    let first = rows(&[(0, "even"), (1, "odd"), (2, "even")]);
    let ops = diff_rows(&[], &first, false);
    assert!(
        ops.iter()
            .any(|op| matches!(op, ListOp::Adopt { key, .. } if key == "0"))
    );
    let place = ops.iter().find(|op| matches!(op, ListOp::Place { .. }));
    assert!(matches!(place, Some(ListOp::Place { before, .. }) if before.is_empty()));

    let slide = rows(&[(1, "odd"), (2, "even"), (3, "odd")]);
    let ops = diff_rows(&first, &slide, false);
    assert!(
        ops.iter()
            .any(|op| matches!(op, ListOp::Detach { key } if key == "0"))
    );
    assert!(
        ops.iter()
            .any(|op| matches!(op, ListOp::Adopt { key, .. } if key == "3"))
    );
    assert!(
        !ops.iter()
            .any(|op| matches!(op, ListOp::Detach { key } if key == "1"))
    );

    let retype = rows(&[(1, "even")]);
    let stayed = rows(&[(1, "odd")]);
    let ops = diff_rows(&stayed, &retype, false);
    assert!(
        ops.iter()
            .any(|op| matches!(op, ListOp::Detach { key } if key == "1"))
    );
    assert!(
        ops.iter()
            .any(|op| matches!(op, ListOp::Adopt { ty, .. } if ty == "even"))
    );

    let again = diff_rows(&first, &first, false);
    assert!(again.is_empty());
    let forced = diff_rows(&first, &first, true);
    assert_eq!(
        forced
            .iter()
            .filter(|op| matches!(op, ListOp::Set { .. }))
            .count(),
        3
    );
    assert!(!forced.iter().any(|op| matches!(op, ListOp::Place { .. })));
}

fn rows(items: &[(u32, &str)]) -> Vec<ShownRow> {
    items
        .iter()
        .map(|(index, ty)| ShownRow {
            key: index.to_string(),
            ty: (*ty).to_owned(),
            index: *index,
        })
        .collect()
}

#[test]
fn repeating_the_same_items_does_not_force_another_window() -> Result<(), crate::Error> {
    let mut tree = Tree::new(MonoShaper::default());
    let scroll = tree.scroll()?;
    tree.set_max_size(scroll, 120.0, 80.0)?;
    let content = tree.column(0.0)?;
    tree.add_child(scroll, content)?;
    tree.layout()?;
    let mut drivers = DriverSet::new();
    let id = drivers.list_create(1, 20.0);
    assert!(drivers.list_bind(
        id,
        ListNodes {
            viewport: Some(scroll),
            content: Some(content),
            ..ListNodes::default()
        }
    ));
    let submit = |drivers: &mut DriverSet| {
        assert!(drivers.list_begin(id));
        assert!(drivers.list_item(
            id,
            ListItem {
                key: "a".to_owned(),
                ty: "row".to_owned(),
                sticky: false,
            }
        ));
        assert!(drivers.list_end(id));
    };
    submit(&mut drivers);
    drivers.tick(&mut tree);
    let _ = drivers.take_events();
    submit(&mut drivers);
    drivers.tick(&mut tree);
    let again = drivers.take_events();
    assert!(
        again.iter().all(|event| !matches!(
            event,
            super::DriverEvent::ListOp {
                op: ListOp::Adopt { .. } | ListOp::Set { .. } | ListOp::Detach { .. },
                ..
            }
        )),
        "same keys replayed the window: {again:?}"
    );
    Ok(())
}

#[test]
fn driver_tick_mounts_a_window_and_measures_rows() -> Result<(), crate::Error> {
    let mut tree = Tree::new(MonoShaper::default());
    let scroll = tree.scroll()?;
    tree.set_max_size(scroll, 120.0, 80.0)?;
    let content = tree.column(0.0)?;
    let top = tree.sized(1.0, 1.0)?;
    let rows = tree.column(0.0)?;
    let bottom = tree.sized(1.0, 1.0)?;
    tree.add_child(scroll, content)?;
    tree.add_child(content, top)?;
    tree.add_child(content, rows)?;
    tree.add_child(content, bottom)?;
    tree.layout()?;

    let mut drivers = DriverSet::new();
    let id = drivers.list_create(2, 20.0);
    assert!(drivers.list_bind(
        id,
        ListNodes {
            viewport: Some(scroll),
            content: Some(content),
            top: Some(top),
            bottom: Some(bottom),
            rows: Some(rows),
            ..ListNodes::default()
        }
    ));
    assert!(drivers.list_begin(id));
    for index in 0..12 {
        assert!(drivers.list_item(
            id,
            ListItem {
                key: index.to_string(),
                ty: "row".to_owned(),
                sticky: index == 0,
            }
        ));
    }
    assert!(drivers.list_end(id));
    drivers.tick(&mut tree);
    let events = drivers.take_events();
    let adopts = events
        .iter()
        .filter(|event| {
            matches!(
                event,
                super::DriverEvent::ListOp {
                    op: ListOp::Adopt { .. },
                    ..
                }
            )
        })
        .count();
    assert!(adopts >= 2, "window should adopt rows, events {events:?}");
    assert!(drivers.wants_frame());

    let mut nodes = Vec::new();
    for index in 0..adopts.min(6) {
        let row = tree.sized(40.0, 20.0)?;
        tree.add_child(rows, row)?;
        assert!(drivers.list_note_row(id, &index.to_string(), Some(row)));
        nodes.push(row);
    }
    tree.layout()?;
    drivers.tick(&mut tree);
    let _ = drivers.take_events();
    let top_box = tree.rect(top)?;
    assert!(top_box.h >= 0.0);
    assert!(tree.rect(content)?.h >= 20.0);
    let _ = nodes;
    Ok(())
}

#[test]
fn a_pinned_header_is_not_painted_and_keeps_its_height() -> Result<(), crate::Error> {
    let mut tree = Tree::new(MonoShaper::default());
    let scroll = tree.scroll()?;
    tree.set_max_size(scroll, 120.0, 40.0)?;
    let content = tree.column(0.0)?;
    let top = tree.sized(1.0, 0.0)?;
    let rows = tree.column(0.0)?;
    let bottom = tree.sized(1.0, 0.0)?;
    tree.add_child(scroll, content)?;
    tree.add_child(content, top)?;
    tree.add_child(content, rows)?;
    tree.add_child(content, bottom)?;

    let mut drivers = DriverSet::new();
    let id = drivers.list_create(1, 20.0);
    assert!(drivers.list_bind(
        id,
        ListNodes {
            viewport: Some(scroll),
            content: Some(content),
            top: Some(top),
            bottom: Some(bottom),
            rows: Some(rows),
            ..ListNodes::default()
        }
    ));
    assert!(drivers.list_begin(id));
    assert!(drivers.list_item(
        id,
        ListItem {
            key: "h".to_owned(),
            ty: "header".to_owned(),
            sticky: true,
        }
    ));
    for index in 0..6 {
        assert!(drivers.list_item(
            id,
            ListItem {
                key: index.to_string(),
                ty: "row".to_owned(),
                sticky: false,
            }
        ));
    }
    assert!(drivers.list_end(id));

    let header = tree.column(0.0)?;
    let label = tree.text("Group", 16.0, [0, 0, 0, 255])?;
    tree.add_child(header, label)?;
    tree.add_child(rows, header)?;
    assert!(drivers.list_note_row(id, "h", Some(header)));
    tree.layout()?;
    let height = tree.rect(header)?.h;
    assert!(
        paints_group(&mut tree),
        "the header paints before it sticks"
    );
    drivers.tick(&mut tree);
    assert!(
        (tree.rect(header)?.h - height).abs() < 0.5,
        "cull changed the height from {height}"
    );
    assert!(
        !paints_group(&mut tree),
        "the in-window copy is hidden while the overlay shows it"
    );
    Ok(())
}

fn paints_group(tree: &mut Tree) -> bool {
    let Ok(_) = tree.record() else {
        return false;
    };
    tree.layer_tree().pictures.iter().any(|picture| {
        picture.commands().iter().any(|command| {
            matches!(command, crate::scene::Command::Text { shaped, .. }
                if shaped.as_deref().is_some_and(|shaped| crate::text::test_support::mono_text(shaped) == "Group"))
        })
    })
}

#[test]
fn list_keeps_the_visible_key_and_offset_across_reorder_and_removal() -> Result<(), crate::Error> {
    let mut tree = Tree::new(MonoShaper::default());
    let scroll = tree.scroll()?;
    tree.set_size(scroll, 120.0, 40.0)?;
    let content = tree.column(0.0)?;
    tree.add_child(scroll, content)?;
    tree.layout()?;
    tree.set_content_min(scroll, 120.0)?;
    let mut drivers = DriverSet::new();
    let id = drivers.list_create(1, 20.0);
    assert!(drivers.list_bind(
        id,
        ListNodes {
            viewport: Some(scroll),
            content: Some(content),
            ..ListNodes::default()
        }
    ));
    let submit = |drivers: &mut DriverSet, keys: &[&str]| {
        assert!(drivers.list_begin(id));
        for key in keys {
            assert!(drivers.list_item(
                id,
                ListItem {
                    key: (*key).to_owned(),
                    ty: "row".to_owned(),
                    sticky: false
                }
            ));
        }
        assert!(drivers.list_end(id));
    };
    submit(&mut drivers, &["a", "b", "c", "d", "e", "f"]);
    tree.set_scroll_offset(scroll, 0.0, 24.0)?;
    drivers.tick(&mut tree);
    submit(&mut drivers, &["x", "a", "b", "b", "c", "d", "e", "f"]);
    drivers.tick(&mut tree);
    assert!(close(tree.scroll_offset(scroll)?.1, 44.0));
    submit(&mut drivers, &["x", "a", "d", "e", "c", "f"]);
    drivers.tick(&mut tree);
    assert!(close(tree.scroll_offset(scroll)?.1, 80.0));
    Ok(())
}

#[test]
fn list_driver_supports_header_footer_rtl_anchor_and_bounded_scroll_to_index()
-> Result<(), crate::Error> {
    use super::driver::{ListAlign, ListAxis, ListConfigError, ListDriver, ListLayout};
    let mut driver = ListDriver::new(1, 20.0);
    assert_eq!(
        driver.configure_layout(ListLayout {
            main_gap: -1.0,
            ..ListLayout::default()
        }),
        Err(ListConfigError::InvalidGap)
    );
    assert_eq!(
        driver.configure_layout(ListLayout {
            footer_extent: f32::NAN,
            ..ListLayout::default()
        }),
        Err(ListConfigError::InvalidExtent)
    );

    driver
        .configure_layout(ListLayout {
            axis: ListAxis::Horizontal,
            columns: std::num::NonZeroU16::new(2).expect("non-zero"),
            main_gap: 10.0,
            cross_gap: 4.0,
            rtl: true,
            header_extent: 30.0,
            footer_extent: 15.0,
        })
        .expect("valid layout");

    driver.begin_items();
    for i in 0..6 {
        driver.push_item(ListItem {
            key: format!("k{i}"),
            ty: "cell".to_owned(),
            sticky: false,
        });
    }
    driver.end_items();

    // 6 items across 2 columns = 3 rows * 20 + 2 gaps * 10 + 30 header + 15 footer = 125 total.
    // Viewport 50 => max scroll = 75. Item 0 logical start = 30 => RTL physical = 75 - 30 = 45.
    let offset0 = driver.offset_for_index(0, ListAlign::Start, 50.0);
    assert_eq!(offset0, Some(45.0));

    // Bounded scrollToIndex convergence refines when row measurements expand target offset.
    let mut tree = Tree::new(MonoShaper::default());
    let scroll = tree.scroll()?;
    let content = tree.column(0.0)?;
    let rows = tree.column(0.0)?;
    tree.set_viewport(0.0, 0.0, 100.0, 60.0)?;
    tree.set_size(scroll, 100.0, 60.0)?;
    tree.add_child(scroll, content)?;
    tree.add_child(content, rows)?;
    tree.layout()?;

    let mut conv = ListDriver::new(1, 20.0);
    conv.bind(ListNodes {
        viewport: Some(scroll),
        content: Some(content),
        rows: Some(rows),
        ..ListNodes::default()
    });
    conv.begin_items();
    let mut row_nodes = Vec::new();
    for i in 0..10 {
        conv.push_item(ListItem {
            key: format!("r{i}"),
            ty: "row".to_owned(),
            sticky: false,
        });
        let r = tree.sized(100.0, if i == 5 { 50.0 } else { 20.0 })?;
        tree.add_child(rows, r)?;
        row_nodes.push(r);
    }
    conv.end_items();
    tree.layout()?;
    for (i, &r) in row_nodes.iter().enumerate() {
        conv.note_row(&format!("r{i}"), Some(r));
    }
    let _ = conv.tick(&mut tree);
    assert!(conv.scroll_to_index(&mut tree, scroll, 8, ListAlign::Start, false));
    // Measure row 5 at 50 instead of estimate 20 => multiple bounded passes settle cleanly.
    for _ in 0..6 {
        let _ = conv.tick(&mut tree);
    }
    // Item 8 starts after 7*20 + 50 = 190 (total = 9*20 + 50 = 230; max scroll = 230 - 60 = 170).
    assert!(close(tree.scroll_offset(scroll)?.1, 170.0));
    Ok(())
}

#[test]
fn fractional_fenwick_boundaries_survive_linear_build_and_point_updates() {
    let mut prefix = PrefixHeights::default();
    prefix.rebuild(&[2.5, 3.25, 7.125, 1.75, 4.375]);
    for (index, offset) in [0., 2.5, 5.75, 12.875, 14.625, 19.].into_iter().enumerate() {
        assert_eq!(prefix.item_start(index), offset);
        assert_eq!(prefix.find_index(offset), index);
        if index > 0 {
            assert_eq!(prefix.find_index(offset - 0.001), index - 1);
        }
    }
    prefix.add(2, -0.375);
    assert_eq!(prefix.total(), 18.625);
    assert_eq!(window_range(&prefix, 5.75, 6.75, 0).end, 3);
}

#[test]
fn estimate_only_update_changes_unmeasured_item_offsets() {
    use super::driver::{ListAlign, ListDriver};
    let mut driver = ListDriver::new(0, 10.);
    driver.begin_items();
    for key in ["a", "b", "c"] {
        driver.push_item(ListItem {
            key: key.into(),
            ty: "row".into(),
            sticky: false,
        });
    }
    driver.end_items();
    assert_eq!(driver.offset_for_index(1, ListAlign::Start, 5.), Some(10.));
    driver.configure(25., 0, false);
    assert_eq!(driver.offset_for_index(1, ListAlign::Start, 5.), Some(25.));
}

#[test]
fn multi_column_windows_and_sticky_offsets_use_row_maxima_and_gaps() -> Result<(), crate::Error> {
    use super::driver::{ListAlign, ListDriver, ListLayout};
    let mut tree = Tree::new(MonoShaper::default());
    let view = tree.scroll()?;
    tree.set_size(view, 100., 25.)?;
    let content = tree.column(0.)?;
    let top = tree.sized(1., 0.)?;
    let bottom = tree.sized(1., 0.)?;
    let rows = tree.column(0.)?;
    tree.add_child(view, content)?;
    for id in [top, rows, bottom] {
        tree.add_child(content, id)?;
    }
    let mut driver = ListDriver::new(0, 20.);
    driver
        .configure_layout(ListLayout {
            columns: std::num::NonZeroU16::new(2).unwrap(),
            main_gap: 5.,
            ..ListLayout::default()
        })
        .unwrap();
    driver.bind(ListNodes {
        viewport: Some(view),
        content: Some(content),
        rows: Some(rows),
        top: Some(top),
        bottom: Some(bottom),
        ..ListNodes::default()
    });
    driver.begin_items();
    let mut nodes = Vec::new();
    for (index, height) in [30., 10., 45., 25., 35., 15., 20.].into_iter().enumerate() {
        let key = index.to_string();
        let node = tree.sized(100., height)?;
        tree.add_child(rows, node)?;
        driver.push_item(ListItem {
            key,
            ty: "cell".into(),
            sticky: index == 0 || index == 2,
        });
        nodes.push(node);
    }
    driver.end_items();
    for (index, &node) in nodes.iter().enumerate() {
        driver.note_row(&index.to_string(), Some(node));
    }
    tree.layout()?;
    let (ops, chrome, _, _) = driver.tick(&mut tree);
    assert!(
        ops.iter()
            .any(|op| matches!(op, ListOp::Adopt { index: 1, .. }))
    );
    assert!(
        !ops.iter()
            .any(|op| matches!(op, ListOp::Adopt { index: 2, .. }))
    );
    let chrome = chrome.unwrap();
    assert_eq!(chrome.extent, 145.);
    assert_eq!(chrome.pin_index, 0);
    tree.layout()?;
    // The visible row supplies 30 points. Its trailing gap belongs to the spacer.
    assert_eq!(tree.rect(bottom)?.h, 115.);
    assert_eq!(driver.offset_for_index(4, ListAlign::Start, 25.), Some(85.));
    tree.set_size(nodes[2], 100., 12.)?;
    tree.layout()?;
    let (_, chrome, _, _) = driver.tick(&mut tree);
    assert_eq!(chrome.unwrap().extent, 125.);
    assert_eq!(driver.offset_for_index(4, ListAlign::Start, 25.), Some(65.));
    tree.set_scroll_offset(view, 0., 40.)?;
    let (_, chrome, _, _) = driver.tick(&mut tree);
    assert_eq!(chrome.unwrap().pin_index, 2);
    driver
        .configure_layout(ListLayout {
            columns: std::num::NonZeroU16::new(3).unwrap(),
            main_gap: 5.,
            ..ListLayout::default()
        })
        .unwrap();
    assert_eq!(driver.offset_for_index(3, ListAlign::Start, 25.), Some(35.));
    Ok(())
}

#[test]
fn large_leading_offset_does_not_defeat_virtual_window_or_adoption() -> Result<(), crate::Error> {
    use super::driver::ListDriver;

    let lead_height = 33_554_432.0f32;
    let small_rows = 100_000usize;
    let mut heights = Vec::with_capacity(small_rows + 1);
    heights.push(lead_height);
    heights.resize(small_rows + 1, 1.0);

    let mut prefix = PrefixHeights::default();
    prefix.rebuild(&heights);
    let range = window_range(&prefix, lead_height, 16.0, 0);
    assert_eq!(range.start, 1);
    assert_eq!(range.end, 17);
    assert!(close(range.top, lead_height));
    assert!(close(range.bottom, (small_rows - 16) as f32));

    let mut tree = Tree::new(MonoShaper::default());
    let view = tree.scroll()?;
    tree.set_size(view, 100., 16.)?;
    let content = tree.column(0.)?;
    let top = tree.sized(1., 0.)?;
    let bottom = tree.sized(1., 0.)?;
    let rows = tree.column(0.)?;
    tree.add_child(view, content)?;
    for id in [top, rows, bottom] {
        tree.add_child(content, id)?;
    }
    let mut driver = ListDriver::new(0, 1.0);
    driver.bind(ListNodes {
        viewport: Some(view),
        content: Some(content),
        rows: Some(rows),
        top: Some(top),
        bottom: Some(bottom),
        ..ListNodes::default()
    });
    driver.begin_items();
    for index in 0..=small_rows {
        driver.push_item(ListItem {
            key: index.to_string(),
            ty: "cell".into(),
            sticky: false,
        });
    }
    driver.end_items();

    // Prime the list so row 0 exists, then measure row 0 at 33,554,432 pt.
    tree.layout()?;
    let (ops, _, _, _) = driver.tick(&mut tree);
    assert!(
        ops.iter()
            .any(|op| matches!(op, ListOp::Adopt { index: 0, .. }))
    );
    let row0_node = tree.sized(100., lead_height)?;
    tree.add_child(rows, row0_node)?;
    driver.note_row("0", Some(row0_node));
    tree.layout()?;
    let _ = driver.tick(&mut tree);
    tree.layout()?;

    // Jump right past the huge first row into the 1pt tail rows.
    tree.set_scroll_offset(view, 0., lead_height)?;
    let (tail_ops, _, _, _) = driver.tick(&mut tree);
    let adopted: Vec<u32> = tail_ops
        .iter()
        .filter_map(|op| match op {
            ListOp::Adopt { index, .. } => Some(*index),
            _ => None,
        })
        .collect();
    assert!(
        !adopted.is_empty() && adopted.len() <= 32,
        "expected only a small visible slice to be adopted, got {} rows",
        adopted.len()
    );
    assert!(
        adopted.iter().all(|&index| (1..=48).contains(&index)),
        "expected adopted indices near viewport, got {adopted:?}"
    );
    Ok(())
}
