use super::driver::{
    DEFAULT_MAX_POOL_PER_TYPE, ListAnimationConfig, ListDriver, ListSlotBind,
    ListViewabilityConfig, PIN_SLOT,
};
use super::prefix::PrefixHeights;
use super::window::{
    FLING_VIEW_FACTOR, REFRESH_THRESHOLD, estimate_height, near_end, pull_delta, stabilize_window,
    sticky_translate, thumb_length, thumb_offset, window_range_for_offset,
};
use super::{
    DriverId, DriverSet, ListAlign, ListAxis, ListConfigError, ListDiff, ListLayout,
    ListLayoutMode, ListNodes, ListSeparator,
};
use crate::{scene::SceneChanges, text::MonoShaper, tree::Tree};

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
fn appended_estimates_preserve_measured_prefix_across_power_of_two_boundaries() {
    let mut prefix = PrefixHeights::default();
    prefix.reset_estimate(2, 28.);
    prefix.extend_estimated(3);
    assert!(prefix.is_uniform());
    prefix.add(1, 16.);
    prefix.extend_estimated(17);
    prefix.add(8, 8.);
    for end in 0_u16..=17 {
        let expected =
            f32::from(end) * 28. + if end > 1 { 16. } else { 0. } + if end > 8 { 8. } else { 0. };
        assert!(close(prefix.sum(usize::from(end)), expected));
        assert_eq!(prefix.find_index(expected), usize::from(end));
    }
}

#[test]
fn list_window_overscans_and_prefetches_in_the_fling_direction() {
    let mut prefix = PrefixHeights::default();
    prefix.rebuild(&[10.0, 30.0]);
    let view = window_range_for_offset(&prefix, 0.0, 10.0, 4, None);
    assert_eq!((view.start, view.end), (0, 2));
    let held = window_range_for_offset(&prefix, 0.0, 10.0, 0, None);
    assert_eq!((held.start, held.end), (0, 1));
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

    let past = window_range_for_offset(&prefix, 100.0, 10.0, 4, None);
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
    assert_eq!(window_range_for_offset(&prefix, 5.75, 6.75, 0, None).end, 3);
}

const DRIVER: DriverId = DriverId {
    index: 0,
    generation: 1,
};

fn initial(len: u32) -> ListDiff {
    ListDiff::Splice {
        at: 0,
        removed: 0,
        added: len,
        new_len: len,
    }
}

fn viewport(
    tree: &mut Tree,
    w: f32,
    h: f32,
    axis: crate::motion::ScrollAxis,
) -> Result<(crate::NodeId, crate::NodeId), crate::Error> {
    let view = tree.scroll_with(axis)?;
    tree.set_size(view, w, h)?;
    let content = tree.column(0.0)?;
    tree.add_child(view, content)?;
    tree.layout()?;
    Ok((view, content))
}

struct Pool {
    cells: std::collections::BTreeMap<u32, (crate::NodeId, crate::NodeId)>,
    axis: ListAxis,
    content: crate::NodeId,
    pin: Option<crate::NodeId>,
}

impl Pool {
    fn new(content: crate::NodeId, axis: ListAxis) -> Self {
        Self {
            cells: Default::default(),
            axis,
            content,
            pin: None,
        }
    }

    fn bind(
        &mut self,
        tree: &mut Tree,
        binds: impl IntoIterator<Item = ListSlotBind>,
        extent: impl Fn(u32) -> f32,
    ) -> Result<Vec<(u32, crate::NodeId, u32)>, crate::Error> {
        let mut bound = Vec::new();
        for bind in binds {
            let slot = bind.slot;
            let Ok(index) = u32::try_from(bind.index) else {
                continue;
            };
            let (cell, label) = match self.cells.get(&slot) {
                Some(&cell) => cell,
                None => {
                    let parent = if slot == PIN_SLOT {
                        self.pin.expect("pin container")
                    } else {
                        self.content
                    };
                    let cell = tree.create_list_cell(self.axis)?;
                    let label = tree.text("", 12., [0, 0, 0, 255])?;
                    tree.add_child(cell, label)?;
                    tree.add_child(parent, cell)?;
                    tree.set_focusable(label, true)?;
                    self.cells.insert(slot, (cell, label));
                    (cell, label)
                }
            };
            tree.set_text(label, format!("Item:{index}"))?;
            let (w, h) = self.axis.dimensions(extent(index), 5.0);
            tree.set_axis_size(
                label,
                crate::tree::AxisSize::Points(w),
                crate::tree::AxisSize::Points(h),
            )?;
            bound.push((slot, cell, index));
        }
        Ok(bound)
    }

    fn settle(
        &mut self,
        tree: &mut Tree,
        driver: &mut ListDriver,
        extent: impl Fn(u32) -> f32,
    ) -> Result<(), crate::Error> {
        for _ in 0..8 {
            tree.prepare_list_layout()?;
            driver.layout_and_measure(tree);
            let batch = driver.tick(tree, DRIVER);
            if batch.is_empty() {
                return Ok(());
            }
            let binds = batch
                .binds
                .into_iter()
                .chain(batch.pin_index.map(|(index, type_id)| ListSlotBind {
                    slot: PIN_SLOT,
                    index,
                    type_id,
                }));
            for (slot, cell, index) in self.bind(tree, binds, &extent)? {
                driver.note_cell_bound(slot, cell, index);
            }
        }
        panic!("test list did not settle");
    }
}

#[test]
fn list_slots_recycle_without_root_layout_or_reallocating_cells() -> Result<(), crate::Error> {
    let mut tree = Tree::new(MonoShaper::default());
    let (view, content) = viewport(&mut tree, 120., 80., crate::motion::ScrollAxis::Vertical)?;
    let mut drivers = DriverSet::new();
    let id = drivers.list_create(2, 20.);
    assert!(drivers.list_bind(
        id,
        ListNodes {
            viewport: Some(view),
            content: Some(content),
            ..ListNodes::default()
        }
    ));
    assert!(
        drivers
            .apply_list_diff(&mut tree, id, initial(10_000))
            .is_empty()
    );
    let mut pool = Pool::new(content, ListAxis::Vertical);
    for step in 0..50_u16 {
        tree.set_scroll_offset(view, 0., f32::from(step) * 40.)?;
        for _ in 0..4 {
            drivers.layout_and_measure_lists(&mut tree)?;
            let batches = drivers.tick_lists(&mut tree);
            if batches.is_empty() {
                break;
            }
            for batch in batches {
                for (slot, node, index) in pool.bind(&mut tree, batch.binds, |_| 20.)? {
                    drivers.note_cell_bound(id, slot, node, index);
                }
            }
        }
        assert!(!tree.needs_layout());
        assert_eq!(tree.take_layout_trace().root_layouts, u32::from(step == 0));
        tree.record_layers()?;
        assert!(tree.layer_tree().pictures.len() <= 18);
        tree.clear_paint();
    }
    assert!(tree.child_count(content)? <= 18);
    assert_eq!(tree.rect(content)?.h, 200_000.);
    Ok(())
}

#[test]
fn cell_origin_only_updates_layer_and_hit_geometry() -> Result<(), crate::Error> {
    let mut tree = Tree::new(MonoShaper::default());
    let (view, content) = viewport(&mut tree, 100., 80., crate::motion::ScrollAxis::Vertical)?;
    let mut driver = ListDriver::new(0, 20.);
    driver.bind(ListNodes {
        viewport: Some(view),
        content: Some(content),
        ..ListNodes::default()
    });
    driver.apply_diff(&mut tree, initial(3));
    let mut pool = Pool::new(content, ListAxis::Vertical);
    pool.settle(&mut tree, &mut driver, |_| 20.)?;
    let (cell, label) = pool.cells[&2];
    tree.record_layers()?;
    tree.clear_paint();
    tree.set_cell_origin(cell, 0., 60.);
    tree.record_layers()?;
    let delta = tree.take_scene_delta().expect("cell origin delta");
    assert_eq!(delta.changes, SceneChanges::LayerValues);
    assert_eq!(delta.inserted_or_changed.len(), 1);
    assert_eq!(tree.layer_record_visits(), 0);
    assert_eq!(tree.picture_writes(), 0);
    assert_eq!(tree.rect(label)?.y, 60.);
    assert!(tree.canvas_local(label, 1., 61.).is_some());
    tree.assert_full_scene_matches()?;
    tree.set_class_str(label, "bg-blue-500")?;
    tree.set_inline_style(
        label,
        Some(
            crate::style::StylePatch::parse([("fontSize", crate::style::StyleValue::Number(18.0))])
                .unwrap(),
        ),
    )?;
    tree.flush_styles()?;
    pool.settle(&mut tree, &mut driver, |_| 20.)?;
    tree.record_layers()?;
    let delta = tree.take_scene_delta().expect("restyled cell delta");
    let SceneChanges::Pictures(updates) = delta.changes else {
        panic!("restyling a flat cell should update its picture");
    };
    assert_eq!(updates.len(), 1);
    assert_eq!(tree.layer_record_visits(), 2);
    tree.assert_full_scene_matches()?;
    let bounds = tree.scene_rect(label)?;
    tree.set_cell_spare(cell, true);
    assert!(
        tree.canvas_local(label, bounds.x + 1., bounds.y + 1.)
            .is_none()
    );
    assert!(!tree.needs_layout());
    Ok(())
}

#[test]
fn steady_scroll_recycles_flat_list_pictures_and_offsets() -> Result<(), crate::Error> {
    let mut tree = Tree::new(MonoShaper::default());
    let (view, content) = viewport(&mut tree, 120., 80., crate::motion::ScrollAxis::Vertical)?;
    let mut driver = ListDriver::new(2, 20.);
    driver.bind(ListNodes {
        viewport: Some(view),
        content: Some(content),
        ..ListNodes::default()
    });
    driver.apply_diff(&mut tree, initial(1000));
    let mut pool = Pool::new(content, ListAxis::Vertical);

    let mut saw_scroll_only = false;
    let mut saw_reorder = false;
    for offset in [0., 200., 208., 320., 440.] {
        let base = tree.layer_tree().epoch;
        tree.set_scroll_offset(view, 0., offset)?;
        pool.settle(&mut tree, &mut driver, |_| 20.)?;
        tree.record_layers()?;
        if let Some(delta) = tree.take_scene_delta() {
            match delta.changes {
                SceneChanges::LayerValues => {
                    assert_eq!(tree.layer_record_visits(), 0);
                    assert_eq!(delta.base_epoch, base);
                    assert_eq!(delta.inserted_or_changed.len(), 1);
                    saw_scroll_only = true;
                    tree.assert_full_scene_matches()?;
                }
                SceneChanges::Pictures(updates) => {
                    assert_eq!(delta.base_epoch, base);
                    assert_eq!(delta.removed_or_changed, delta.inserted_or_changed);
                    assert!(
                        delta
                            .inserted_or_changed
                            .windows(2)
                            .all(|pair| pair[0].0 < pair[1].0)
                    );
                    assert!(delta.inserted_or_changed.len() >= 3);
                    assert_eq!(tree.layer_record_visits() as usize, 2 * updates.len());
                    tree.assert_full_scene_matches()?;
                }
                SceneChanges::Topology => {
                    saw_reorder |= offset > 0.;
                    tree.assert_full_scene_matches()?;
                }
            }
        }
        tree.clear_paint();
    }
    assert!(saw_scroll_only, "expected a retained scroll-only frame");
    assert!(
        saw_reorder,
        "expected a recycled window to change layer order"
    );
    Ok(())
}

#[test]
fn semantics_and_tab_follow_item_order_while_focused_cells_stay_bound() -> Result<(), crate::Error>
{
    let mut tree = Tree::new(MonoShaper::default());
    let (view, content) = viewport(&mut tree, 100., 60., crate::motion::ScrollAxis::Vertical)?;
    let mut driver = ListDriver::new(1, 20.);
    driver.bind(ListNodes {
        viewport: Some(view),
        content: Some(content),
        ..ListNodes::default()
    });
    driver.apply_diff(&mut tree, initial(100));
    let mut pool = Pool::new(content, ListAxis::Vertical);
    pool.settle(&mut tree, &mut driver, |_| 20.)?;
    let (_, first) = pool.cells[&0];
    tree.focus(first)?;
    tree.set_scroll_offset(view, 0., 315.)?;
    pool.settle(&mut tree, &mut driver, |_| 20.)?;
    assert_eq!(tree.focused(), Some(first));
    let ordered = &tree.store.list_child_order[&content];
    assert_eq!(ordered[0], pool.cells[&0].0);
    let expected: Vec<_> = ordered
        .iter()
        .filter_map(|&cell| tree.first_child(cell).ok().flatten())
        .collect();
    tree.focus_step(crate::tree::FocusDirection::Next);
    assert_eq!(tree.focused(), expected.get(1).copied());
    tree.set_semantics_enabled(true);
    let semantics = tree.semantics().expect("semantics tree");
    let indices: Vec<u32> = semantics
        .nodes
        .iter()
        .filter_map(|node| node.label.strip_prefix("Item:")?.parse().ok())
        .collect();
    assert!(indices.len() >= 3, "{indices:?}");
    assert!(
        indices.windows(2).all(|pair| pair[0] < pair[1]),
        "{indices:?}"
    );
    Ok(())
}

#[test]
fn a_pinned_header_is_not_painted_twice_and_keeps_its_height() -> Result<(), crate::Error> {
    let mut tree = Tree::new(MonoShaper::default());
    let root = tree.stack()?;
    let (view, content) = viewport(&mut tree, 120., 80., crate::motion::ScrollAxis::Vertical)?;
    let pin = tree.column(0.)?;
    tree.add_child(root, view)?;
    tree.add_child(root, pin)?;
    tree.layout()?;
    let mut driver = ListDriver::new(1, 20.);
    driver.bind(ListNodes {
        viewport: Some(view),
        content: Some(content),
        pin: Some(pin),
        ..ListNodes::default()
    });
    driver.apply_diff(&mut tree, initial(7));
    driver.set_sticky(vec![0, 4]);
    let mut pool = Pool::new(content, ListAxis::Vertical);
    pool.pin = Some(pin);
    pool.settle(&mut tree, &mut driver, |_| 20.)?;
    let pinned = pool.cells[&PIN_SLOT].0;
    assert_eq!(tree.rect(pool.cells[&0].0)?.h, 20.);
    assert!(
        tree.get(pool.cells[&0].0)
            .unwrap()
            .paint_flags()
            .contains(super::super::node::PaintFlags::CULL_PAINT)
    );
    assert!(tree.is_cell_ready(pinned));
    tree.set_size(view, 120., 40.)?;
    tree.layout()?;
    tree.set_scroll_offset(view, 0., 88.)?;
    pool.settle(&mut tree, &mut driver, |_| 20.)?;
    assert_eq!(pool.cells[&PIN_SLOT].0, pinned);
    assert_eq!(tree.scroll_limits(view).1, 100.);
    Ok(())
}

#[test]
fn list_keeps_the_visible_index_and_offset_across_reorder_and_removal() -> Result<(), crate::Error>
{
    let mut tree = Tree::new(MonoShaper::default());
    let (view, content) = viewport(&mut tree, 120., 40., crate::motion::ScrollAxis::Vertical)?;
    let mut driver = ListDriver::new(1, 20.);
    driver.bind(ListNodes {
        viewport: Some(view),
        content: Some(content),
        ..ListNodes::default()
    });
    driver.apply_diff(&mut tree, initial(6));
    let mut pool = Pool::new(content, ListAxis::Vertical);
    pool.settle(&mut tree, &mut driver, |_| 20.)?;
    tree.set_scroll_offset(view, 0., 24.)?;
    pool.settle(&mut tree, &mut driver, |_| 20.)?;
    let changes = driver.apply_diff(
        &mut tree,
        ListDiff::Splice {
            at: 0,
            removed: 0,
            added: 1,
            new_len: 7,
        },
    );
    assert!(changes.iter().any(|&(_, index)| index == 2));
    pool.settle(&mut tree, &mut driver, |_| 20.)?;
    assert!(close(tree.scroll_offset(view)?.1, 44.));
    driver.apply_diff(
        &mut tree,
        ListDiff::Map {
            old_indices: vec![0, 1, 4, 5, 3, 6],
        },
    );
    pool.settle(&mut tree, &mut driver, |_| 20.)?;
    assert!(close(tree.scroll_offset(view)?.1, 80.));
    Ok(())
}

#[test]
fn list_at_top_edge_stays_pinned_to_zero_across_reorders_and_prepends() -> Result<(), crate::Error>
{
    let mut tree = Tree::new(MonoShaper::default());
    let (view, content) = viewport(&mut tree, 120., 60., crate::motion::ScrollAxis::Vertical)?;
    let mut driver = ListDriver::new(1, 20.);
    driver.bind(ListNodes {
        viewport: Some(view),
        content: Some(content),
        ..ListNodes::default()
    });
    driver.apply_diff(&mut tree, initial(6));
    let mut pool = Pool::new(content, ListAxis::Vertical);
    pool.settle(&mut tree, &mut driver, |_| 20.)?;
    assert!(close(tree.scroll_offset(view)?.1, 0.));

    // Reordering item 0 down to index 3 while resting at y=0 must keep y=0.
    driver.apply_diff(
        &mut tree,
        ListDiff::Map {
            old_indices: vec![3, 1, 2, 0, 4, 5],
        },
    );
    pool.settle(&mut tree, &mut driver, |_| 20.)?;
    assert!(
        close(tree.scroll_offset(view)?.1, 0.),
        "reordering at top edge should not scroll away from 0, got {}",
        tree.scroll_offset(view)?.1
    );

    // Prepending at index 0 while resting at y=0 must also stay at y=0.
    driver.apply_diff(
        &mut tree,
        ListDiff::Splice {
            at: 0,
            removed: 0,
            added: 2,
            new_len: 8,
        },
    );
    pool.settle(&mut tree, &mut driver, |_| 20.)?;
    assert!(
        close(tree.scroll_offset(view)?.1, 0.),
        "prepending at top edge should stay at 0, got {}",
        tree.scroll_offset(view)?.1
    );
    Ok(())
}

#[test]
fn horizontal_rtl_columns_and_extras_use_independent_cells() -> Result<(), crate::Error> {
    let mut tree = Tree::new(MonoShaper::default());
    let (view, content) = viewport(&mut tree, 50., 80., crate::motion::ScrollAxis::Horizontal)?;
    let mut driver = ListDriver::new(1, 20.);
    assert_eq!(
        driver.configure_layout(ListLayout {
            main_gap: -1.,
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
    let header = tree.create_list_cell(ListAxis::Horizontal)?;
    let footer = tree.create_list_cell(ListAxis::Horizontal)?;
    for (cell, width) in [(header, 30.), (footer, 15.)] {
        tree.add_child(content, cell)?;
        let child = tree.sized(width, 10.)?;
        tree.add_child(cell, child)?;
    }
    driver
        .configure_layout(ListLayout {
            axis: ListAxis::Horizontal,
            columns: std::num::NonZeroU16::new(2).unwrap(),
            main_gap: 10.,
            cross_gap: 4.,
            rtl: true,
            ..ListLayout::default()
        })
        .unwrap();
    driver.bind(ListNodes {
        viewport: Some(view),
        content: Some(content),
        header: Some(header),
        footer: Some(footer),
        ..ListNodes::default()
    });
    driver.apply_diff(&mut tree, initial(6));
    let mut pool = Pool::new(content, ListAxis::Horizontal);
    pool.settle(&mut tree, &mut driver, |_| 20.)?;
    assert_eq!(tree.rect(header)?.x, 95.);
    assert_eq!(tree.rect(footer)?.x, 0.);
    assert_eq!(tree.scroll_limits(view), (75., 0.));
    assert_eq!(driver.offset_for_index(0, ListAlign::Start, 50.), Some(45.));
    assert!(driver.scroll_to_index(&mut tree, view, 0, ListAlign::Start, false));
    pool.settle(&mut tree, &mut driver, |_| 20.)?;
    assert_eq!(tree.scroll_offset(view)?.0, 45.);
    assert!(
        pool.cells
            .values()
            .all(|&(cell, _)| tree.rect(cell).unwrap().h == 38.)
    );
    Ok(())
}

#[test]
fn scroll_to_index_converges_after_measuring_variable_rows() -> Result<(), crate::Error> {
    let mut tree = Tree::new(MonoShaper::default());
    let (view, content) = viewport(&mut tree, 100., 60., crate::motion::ScrollAxis::Vertical)?;
    let mut driver = ListDriver::new(2, 20.);
    driver.bind(ListNodes {
        viewport: Some(view),
        content: Some(content),
        ..ListNodes::default()
    });
    driver.apply_diff(&mut tree, initial(10));
    let mut pool = Pool::new(content, ListAxis::Vertical);
    let height = |index| if index == 5 { 50. } else { 20. };
    pool.settle(&mut tree, &mut driver, height)?;
    assert!(driver.scroll_to_index(&mut tree, view, 8, ListAlign::Start, false));
    pool.settle(&mut tree, &mut driver, height)?;
    assert_eq!(tree.scroll_offset(view)?.1, 170.);
    Ok(())
}

#[test]
fn estimate_only_update_changes_unmeasured_item_offsets() {
    let mut tree = Tree::new(MonoShaper::default());
    let mut driver = ListDriver::new(0, 10.);
    driver.apply_diff(&mut tree, initial(3));
    assert_eq!(driver.offset_for_index(1, ListAlign::Start, 5.), Some(10.));
    driver.configure(25., 0, false, DEFAULT_MAX_POOL_PER_TYPE);
    assert_eq!(driver.offset_for_index(1, ListAlign::Start, 5.), Some(25.));
}

#[test]
fn multi_column_windows_use_row_maxima_and_gaps() -> Result<(), crate::Error> {
    let mut tree = Tree::new(MonoShaper::default());
    let (view, content) = viewport(&mut tree, 100., 100., crate::motion::ScrollAxis::Vertical)?;
    let mut driver = ListDriver::new(0, 20.);
    driver
        .configure_layout(ListLayout {
            columns: std::num::NonZeroU16::new(2).unwrap(),
            main_gap: 5.,
            cross_gap: 10.,
            rtl: true,
            ..ListLayout::default()
        })
        .unwrap();
    driver.bind(ListNodes {
        viewport: Some(view),
        content: Some(content),
        ..ListNodes::default()
    });
    driver.apply_diff(&mut tree, initial(7));
    let mut pool = Pool::new(content, ListAxis::Vertical);
    let heights = [30., 10., 45., 25., 35., 15., 20.];
    pool.settle(&mut tree, &mut driver, |index| heights[index as usize])?;
    assert_eq!(driver.offset_for_index(4, ListAlign::Start, 25.), Some(85.));
    assert_eq!(tree.rect(pool.cells[&0].0)?.x, 55.);
    assert_eq!(tree.rect(pool.cells[&0].0)?.w, 45.);
    assert_eq!(tree.rect(content)?.h, 145.);
    tree.set_axis_size(
        pool.cells[&2].1,
        crate::tree::AxisSize::Points(5.),
        crate::tree::AxisSize::Points(12.),
    )?;
    pool.settle(&mut tree, &mut driver, |index| heights[index as usize])?;
    assert_eq!(tree.rect(content)?.h, 125.);
    assert_eq!(driver.offset_for_index(4, ListAlign::Start, 25.), Some(65.));
    Ok(())
}

#[test]
fn large_leading_offset_does_not_defeat_virtual_window_or_adoption() -> Result<(), crate::Error> {
    let lead_height = 33_554_432.0f32;
    let mut tree = Tree::new(MonoShaper::default());
    let (view, content) = viewport(&mut tree, 100., 16., crate::motion::ScrollAxis::Vertical)?;
    let mut driver = ListDriver::new(0, 1.);
    driver.bind(ListNodes {
        viewport: Some(view),
        content: Some(content),
        ..ListNodes::default()
    });
    driver.apply_diff(&mut tree, initial(100_001));
    let mut pool = Pool::new(content, ListAxis::Vertical);
    pool.settle(&mut tree, &mut driver, |index| {
        if index == 0 { lead_height } else { 1. }
    })?;
    tree.set_scroll_offset(view, 0., lead_height)?;
    let tail = driver.tick(&mut tree, DRIVER);
    let adopted: Vec<_> = tail
        .binds
        .iter()
        .filter(|bind| bind.index >= 0)
        .map(|bind| bind.index)
        .collect();
    assert!(!adopted.is_empty() && adopted.len() <= 48, "{adopted:?}");
    assert!(
        adopted.iter().all(|index| (1..=48).contains(index)),
        "{adopted:?}"
    );
    Ok(())
}

#[test]
fn resize_and_text_scale_remeasure_visible_cells() -> Result<(), crate::Error> {
    let mut tree = Tree::new(MonoShaper::default());
    let (view, content) = viewport(&mut tree, 120., 90., crate::motion::ScrollAxis::Vertical)?;
    let mut driver = ListDriver::new(1, 20.);
    driver.bind(ListNodes {
        viewport: Some(view),
        content: Some(content),
        ..ListNodes::default()
    });
    driver.apply_diff(&mut tree, initial(1));
    tree.prepare_list_layout()?;
    driver.layout_and_measure(&mut tree);
    let batch = driver.tick(&mut tree, DRIVER);
    let slot = batch.binds[0].slot;
    let cell = tree.create_list_cell(ListAxis::Vertical)?;
    tree.add_child(content, cell)?;
    let label = tree.text(
        "alpha bravo charlie delta echo foxtrot",
        12.,
        [0, 0, 0, 255],
    )?;
    tree.add_child(cell, label)?;
    driver.note_cell_bound(slot, cell, 0);
    let mut pool = Pool::new(content, ListAxis::Vertical);
    pool.settle(&mut tree, &mut driver, |_| 20.)?;
    let wide = tree.rect(cell)?;
    assert_eq!(wide.w, 120.);

    tree.set_size(view, 72., 90.)?;
    tree.layout()?;
    pool.settle(&mut tree, &mut driver, |_| 20.)?;
    let narrow = tree.rect(cell)?;
    assert_eq!(narrow.w, 72.);
    assert!(narrow.h > wide.h, "{narrow:?} should wrap beyond {wide:?}");

    tree.set_text_scale(1.6)?;
    pool.settle(&mut tree, &mut driver, |_| 20.)?;
    let scaled = tree.rect(cell)?;
    assert!(
        scaled.h > narrow.h,
        "{scaled:?} should grow beyond {narrow:?}"
    );
    assert_eq!(scaled.w, narrow.w);
    assert!(!tree.needs_layout());
    Ok(())
}

#[test]
fn reordered_equal_z_index_cells_rebuild_layers_and_debug_probe() -> Result<(), crate::Error> {
    let mut tree = Tree::new(MonoShaper::default());
    let (view, content) = viewport(&mut tree, 120., 80., crate::motion::ScrollAxis::Vertical)?;
    let cell_a = tree.create_list_cell(ListAxis::Vertical)?;
    let cell_b = tree.create_list_cell(ListAxis::Vertical)?;
    tree.add_child(content, cell_a)?;
    tree.add_child(content, cell_b)?;
    let z_one =
        crate::style::StylePatch::parse([("zIndex", crate::style::StyleValue::Number(1.0))])
            .map_err(|_| crate::Error::BadNumber)?;
    for (cell, label, color) in [
        (cell_a, "red", [255, 0, 0, 255]),
        (cell_b, "blue", [0, 0, 255, 255]),
    ] {
        tree.set_inline_style(cell, Some(z_one.clone()))?;
        let child = tree.text(label, 14., color)?;
        tree.set_axis_size(
            child,
            crate::tree::AxisSize::Points(120.),
            crate::tree::AxisSize::Points(30.),
        )?;
        tree.add_child(cell, child)?;
    }
    tree.flush_styles()?;
    tree.set_cell_spare(cell_a, false);
    tree.set_cell_spare(cell_b, false);
    tree.layout_list_cell(cell_a, ListAxis::Vertical, 120.)?;
    tree.layout_list_cell(cell_b, ListAxis::Vertical, 120.)?;
    tree.set_list_child_order(content, vec![cell_a, cell_b]);
    tree.set_cell_origin(cell_a, 0., 0.);
    tree.set_cell_origin(cell_b, 0., 0.);
    tree.layout()?;
    crate::tree::scroll::set_list_content_extent(&mut tree, view, content, 120., 80.);
    tree.record_layers()?;
    let before = tree.layer_tree();
    let before_pair = [
        before.pictures[before.pictures.len() - 2].id,
        before.pictures[before.pictures.len() - 1].id,
    ];
    assert!(crate::tree::debug::debug_probe_chain(&tree, 10., 10.).contains(&cell_b));
    tree.clear_paint();

    // Reorder overlapping equal-z_index cells while updating origin.
    tree.set_list_child_order(content, vec![cell_b, cell_a]);
    tree.set_cell_origin(cell_b, 0., 5.);
    tree.record_layers()?;
    assert_eq!(
        tree.take_scene_delta().map(|delta| delta.changes),
        Some(SceneChanges::Topology)
    );
    let after = tree.layer_tree();
    let after_pair = [
        after.pictures[after.pictures.len() - 2].id,
        after.pictures[after.pictures.len() - 1].id,
    ];
    assert_eq!(after_pair, [before_pair[1], before_pair[0]]);
    assert!(crate::tree::debug::debug_probe_chain(&tree, 10., 10.).contains(&cell_a));
    Ok(())
}

#[test]
fn a_tick_places_columns_using_the_current_viewport_width() -> Result<(), crate::Error> {
    let mut tree = Tree::new(MonoShaper::default());
    let (view, content) = viewport(&mut tree, 100., 80., crate::motion::ScrollAxis::Vertical)?;
    let mut driver = ListDriver::new(0, 20.);
    driver.bind(ListNodes {
        viewport: Some(view),
        content: Some(content),
        ..ListNodes::default()
    });
    driver
        .configure_layout(ListLayout {
            columns: std::num::NonZeroU16::new(2).unwrap(),
            ..ListLayout::default()
        })
        .unwrap();
    driver.apply_diff(&mut tree, initial(2));
    let mut pool = Pool::new(content, ListAxis::Vertical);
    pool.settle(&mut tree, &mut driver, |_| 20.)?;
    let second = pool.cells[&1].0;
    assert_eq!(tree.rect(second)?.x, 50.);

    tree.set_size(view, 180., 80.)?;
    tree.layout()?;
    driver.configure(20., 1, false, DEFAULT_MAX_POOL_PER_TYPE);
    driver.tick(&mut tree, DRIVER);
    assert_eq!(tree.rect(second)?.x, 90.);
    Ok(())
}

#[test]
fn repeating_an_invalid_list_estimate_does_not_request_more_frames() -> Result<(), crate::Error> {
    let mut tree = Tree::new(MonoShaper::default());
    let (view, content) = viewport(&mut tree, 100., 20., crate::motion::ScrollAxis::Vertical)?;
    let mut driver = ListDriver::new(0, f32::NAN);
    driver.bind(ListNodes {
        viewport: Some(view),
        content: Some(content),
        ..ListNodes::default()
    });
    driver.apply_diff(&mut tree, initial(40));
    let mut pool = Pool::new(content, ListAxis::Vertical);
    pool.settle(&mut tree, &mut driver, |_| 1.)?;
    assert_eq!(tree.rect(content)?.h, 40.);
    assert!(!driver.wants_frame(&tree));
    driver.configure(f32::NAN, 0, false, DEFAULT_MAX_POOL_PER_TYPE);
    assert!(!driver.wants_frame(&tree));
    driver.configure(2., 0, false, DEFAULT_MAX_POOL_PER_TYPE);
    assert!(driver.wants_frame(&tree));
    Ok(())
}

#[test]
fn overlapping_cells_paint_and_hit_in_logical_order_after_range_removal() -> Result<(), crate::Error>
{
    use crate::scene::Command;

    let mut tree = Tree::new(MonoShaper::default());
    let (view, content) = viewport(&mut tree, 100., 60., crate::motion::ScrollAxis::Vertical)?;
    let red = [255, 0, 0, 255];
    let blue = [0, 0, 255, 255];
    let mut cells = Vec::new();
    for color in [red, blue] {
        let cell = tree.create_list_cell(ListAxis::Vertical)?;
        let marker = tree.decorated(color, 0.)?;
        tree.set_size(marker, 100., 25.)?;
        tree.set_pointer_target(marker)?;
        tree.add_child(cell, marker)?;
        tree.add_child(content, cell)?;
        tree.set_cell_spare(cell, false);
        tree.layout_list_cell(cell, ListAxis::Vertical, 100.)?;
        tree.set_cell_origin(cell, 0., 10.);
        cells.push((cell, marker));
    }
    let [(back, red_marker), (front, blue_marker)] = cells.as_slice() else {
        panic!("expected two cells");
    };
    crate::tree::scroll::set_list_container_extent(&mut tree, content, 100., 100.);
    tree.layout()?;
    tree.set_list_child_order(content, vec![*back, *front]);
    let paint_colors = |tree: &mut Tree| -> Result<Vec<_>, crate::Error> {
        let colors = tree.record()?.commands.into_iter().filter_map(|command| {
            if let Command::Rect { color, .. } = command
                && matches!(color, [255, 0, 0, 255] | [0, 0, 255, 255])
            {
                return Some(color);
            }
            None
        });
        Ok(colors.collect())
    };
    let mut hit = crate::input::HitPath::default();
    assert_eq!(paint_colors(&mut tree)?, [red, blue]);
    tree.hit_path(5., 20., &mut hit);
    assert_eq!(hit.leaf(), Some(*blue_marker));

    tree.set_list_child_order(content, vec![*front, *back]);
    assert_eq!(paint_colors(&mut tree)?, [blue, red]);
    tree.hit_path(5., 20., &mut hit);
    assert_eq!(hit.leaf(), Some(*red_marker));
    tree.clear_paint();
    tree.set_scroll_offset(view, 0., 8.)?;
    tree.record_layers()?;
    assert_eq!(
        tree.take_scene_delta().expect("scroll patch").changes,
        SceneChanges::LayerValues
    );
    tree.assert_full_scene_matches()?;

    tree.reconcile_range(content, &[*back, *front], &[*front], None)?;
    tree.layout()?;
    assert_eq!(paint_colors(&mut tree)?, [blue]);
    tree.hit_path(5., 12., &mut hit);
    assert_eq!(hit.leaf(), Some(*blue_marker));
    Ok(())
}

#[test]
fn estimated_prefix_matches_a_materialized_tree_through_updates() {
    let mut estimated = PrefixHeights::default();
    let mut dense = PrefixHeights::default();
    estimated.reset_estimate(10_003, 27.125);
    dense.rebuild(&vec![27.125; 10_003]);
    let check = |estimated: &PrefixHeights, dense: &PrefixHeights| {
        assert_eq!(estimated.total_f64(), dense.total_f64());
        for index in (0..10_003).step_by(47) {
            let start = dense.sum_f64(index);
            assert_eq!(estimated.sum_f64(index), start);
            assert_eq!(estimated.find_index_f64(start), index);
            assert_eq!(
                estimated.find_index_f64(start - 0.001),
                index.saturating_sub(1)
            );
        }
    };
    check(&estimated, &dense);
    for (index, delta) in [(0, 8.5), (1_234, -3.25), (10_002, 5.0)] {
        estimated.add(index, delta);
        dense.add(index, delta);
    }
    check(&estimated, &dense);
}

#[test]
fn horizontal_list_exports_compositor_window_and_prefetch_edges() -> Result<(), crate::Error> {
    let mut tree = Tree::new(MonoShaper::default());
    let (view, content) = viewport(&mut tree, 80., 60., crate::motion::ScrollAxis::Horizontal)?;
    let mut driver = ListDriver::new(2, 20.);
    driver
        .configure_layout(ListLayout {
            axis: ListAxis::Horizontal,
            ..ListLayout::default()
        })
        .unwrap();
    driver.bind(ListNodes {
        viewport: Some(view),
        content: Some(content),
        ..ListNodes::default()
    });
    driver.apply_diff(&mut tree, initial(100));
    let mut pool = Pool::new(content, ListAxis::Horizontal);
    pool.settle(&mut tree, &mut driver, |_| 20.)?;
    tree.set_scroll_offset(view, 40., 0.)?;
    pool.settle(&mut tree, &mut driver, |_| 20.)?;
    tree.arm_fling(view, -1.5, 0.0)?;
    let window = driver
        .compositor_window(&tree)
        .expect("horizontal list compositor window");
    assert!(window.bounds[0] < window.bounds[1]);
    assert!(window.prefetch_edges[1].is_some());
    tree.motion
        .list_compositor_windows
        .insert(view, Some(window));
    tree.record_layers()?;
    tree.clear_paint();
    let tracks = tree.layer_tree().tracks;
    assert_eq!(tracks.len(), 1);
    assert_eq!(tracks[0].prop, crate::scene::CompositorProp::ScrollX);
    assert_eq!(tree.compositor_eligibility(&tracks, |_| false), Ok(()));
    assert!(tracks[0].needs_list_prefetch(48.0, 16.0));
    Ok(())
}

#[test]
fn visible_range_tracks_exact_viewport_items_without_overscan() -> Result<(), crate::Error> {
    let mut tree = Tree::new(MonoShaper::default());
    let (view, content) = viewport(&mut tree, 100., 60., crate::motion::ScrollAxis::Vertical)?;
    let mut driver = ListDriver::new(4, 20.);
    driver.bind(ListNodes {
        viewport: Some(view),
        content: Some(content),
        ..ListNodes::default()
    });
    driver.apply_diff(&mut tree, initial(50));
    let mut pool = Pool::new(content, ListAxis::Vertical);
    pool.settle(&mut tree, &mut driver, |_| 20.)?;
    assert_eq!(driver.visible_range(&tree), Some(0..3));
    tree.set_scroll_offset(view, 0., 50.)?;
    pool.settle(&mut tree, &mut driver, |_| 20.)?;
    assert_eq!(driver.visible_range(&tree), Some(2..6));
    Ok(())
}

#[test]
fn view_type_buckets_reuse_matching_slots_and_retire_overflow() -> Result<(), crate::Error> {
    let mut tree = Tree::new(MonoShaper::default());
    let (view, content) = viewport(&mut tree, 100., 40., crate::motion::ScrollAxis::Vertical)?;
    let mut driver = ListDriver::new(0, 20.);
    driver.configure(20., 0, false, 1);
    driver.bind(ListNodes {
        viewport: Some(view),
        content: Some(content),
        ..ListNodes::default()
    });
    driver.apply_diff(&mut tree, initial(12));
    // Rows 0, 1 are type 0; rows 2..6 are type 1; rows 6..12 are type 0.
    driver.set_item_types(&mut tree, vec![0, 0, 1, 1, 1, 1, 0, 0, 0, 0, 0, 0]);
    let mut pool = Pool::new(content, ListAxis::Vertical);
    pool.settle(&mut tree, &mut driver, |_| 20.)?;
    let initial_type0_slots: Vec<_> = pool.cells.keys().copied().collect();
    assert_eq!(initial_type0_slots.len(), 2);

    // Scroll to rows 2..4 (type 1): type-0 slots go into bucket 0, exceeding max_pool_per_type=1 -> 1 retired!
    tree.set_scroll_offset(view, 0., 40.)?;
    driver.layout_and_measure(&mut tree);
    let batch = driver.tick(&mut tree, DRIVER);
    assert_eq!(batch.retired.len(), 1);
    assert!(batch.binds.iter().all(|b| b.index < 0 || b.type_id == 1));
    let type1_slots: Vec<_> = batch
        .binds
        .iter()
        .filter(|b| b.index >= 0)
        .map(|b| b.slot)
        .collect();
    assert!(
        type1_slots.iter().all(|s| !initial_type0_slots.contains(s)),
        "type 1 must not steal type 0 slots"
    );
    Ok(())
}

#[test]
fn viewability_emits_entered_exited_and_preserves_compositor_eligibility()
-> Result<(), crate::Error> {
    let mut tree = Tree::new(MonoShaper::default());
    let (view, content) = viewport(&mut tree, 100., 60., crate::motion::ScrollAxis::Vertical)?;
    let mut driver = ListDriver::new(2, 20.);
    driver.bind(ListNodes {
        viewport: Some(view),
        content: Some(content),
        ..ListNodes::default()
    });
    driver.set_viewability(Some(ListViewabilityConfig {
        item_visible_percent_threshold: 50.0,
        minimum_view_time_ms: 0.0,
        wait_for_interaction: false,
    }));
    driver.apply_diff(&mut tree, initial(30));
    let mut pool = Pool::new(content, ListAxis::Vertical);
    tree.prepare_list_layout()?;
    driver.layout_and_measure(&mut tree);
    let batch = driver.tick(&mut tree, DRIVER);
    let v = batch.viewability.expect("initial viewability");
    assert_eq!(v.viewable, vec![0, 1, 2]);
    assert_eq!(v.entered, vec![0, 1, 2]);
    for (slot, cell, index) in pool.bind(&mut tree, batch.binds, |_| 20.)? {
        driver.note_cell_bound(slot, cell, index);
    }
    pool.settle(&mut tree, &mut driver, |_| 20.)?;

    // Scroll by 12px: item 0 has 8px visible (40% < 50% -> exits), item 3 has 12px visible (60% >= 50% -> enters).
    tree.set_scroll_offset(view, 0., 12.)?;
    driver.layout_and_measure(&mut tree);
    let batch = driver.tick(&mut tree, DRIVER);
    let v = batch.viewability.expect("crossing viewability");
    assert_eq!(v.entered, vec![3]);
    assert_eq!(v.exited, vec![0]);
    assert_eq!(v.viewable, vec![1, 2, 3]);
    for (slot, cell, index) in pool.bind(&mut tree, batch.binds, |_| 20.)? {
        driver.note_cell_bound(slot, cell, index);
    }
    pool.settle(&mut tree, &mut driver, |_| 20.)?;

    // Must remain eligible for compositor-thread scrolling between crossings!
    tree.arm_fling(view, 0.0, -1.0)?;
    let window = driver
        .compositor_window(&tree)
        .expect("viewability keeps compositor window");
    assert!(window.viewability_bounds.is_some());
    tree.motion
        .list_compositor_windows
        .insert(view, Some(window));
    tree.record_layers()?;
    tree.clear_paint();
    let tracks = tree.layer_tree().tracks;
    assert_eq!(tree.compositor_eligibility(&tracks, |_| false), Ok(()));
    Ok(())
}

#[test]
fn viewability_minimum_view_time_defers_confirmation_until_deadline() -> Result<(), crate::Error> {
    let mut tree = Tree::new(MonoShaper::default());
    let (view, content) = viewport(&mut tree, 100., 40., crate::motion::ScrollAxis::Vertical)?;
    let mut driver = ListDriver::new(1, 20.);
    driver.bind(ListNodes {
        viewport: Some(view),
        content: Some(content),
        ..ListNodes::default()
    });
    driver.set_viewability(Some(ListViewabilityConfig {
        item_visible_percent_threshold: 50.0,
        minimum_view_time_ms: 250.0,
        wait_for_interaction: false,
    }));
    driver.apply_diff(&mut tree, initial(10));
    tree.tick_motions(100.0);
    tree.prepare_list_layout()?;
    driver.layout_and_measure(&mut tree);
    let batch = driver.tick(&mut tree, DRIVER);
    assert!(batch.viewability.is_none());
    assert_eq!(driver.next_wake_ms(), Some(350.0));
    assert!(!driver.wants_frame(&tree));

    // Before deadline: still pending.
    tree.tick_motions(300.0);
    assert!(!driver.wants_frame(&tree));
    assert!(driver.tick(&mut tree, DRIVER).viewability.is_none());

    // At deadline: confirmed.
    tree.tick_motions(350.0);
    assert!(driver.wants_frame(&tree));
    let batch = driver.tick(&mut tree, DRIVER);
    let v = batch.viewability.expect("confirmed after dwell");
    assert_eq!(v.viewable, vec![0, 1]);
    assert_eq!(v.entered, vec![0, 1]);
    assert_eq!(driver.next_wake_ms(), None);
    Ok(())
}

#[test]
fn range_update_reports_direction_visible_and_prefetch_ranges() -> Result<(), crate::Error> {
    let mut tree = Tree::new(MonoShaper::default());
    let (view, content) = viewport(&mut tree, 100., 40., crate::motion::ScrollAxis::Vertical)?;
    let mut driver = ListDriver::new(2, 20.);
    driver.bind(ListNodes {
        viewport: Some(view),
        content: Some(content),
        ..ListNodes::default()
    });
    driver.set_observe_range(true);
    driver.apply_diff(&mut tree, initial(20));
    tree.prepare_list_layout()?;
    driver.layout_and_measure(&mut tree);
    let batch = driver.tick(&mut tree, DRIVER);
    let r = batch.range_update.expect("initial range");
    assert_eq!(r.visible, 0..2);
    assert_eq!(r.mounted, 0..4);
    assert_eq!(r.prefetch, 2..4);
    assert_eq!(r.direction, 0);

    tree.set_scroll_offset(view, 0., 120.)?;
    driver.layout_and_measure(&mut tree);
    let r = driver
        .tick(&mut tree, DRIVER)
        .range_update
        .expect("forward range");
    assert_eq!(r.direction, 1);
    assert_eq!(r.visible, 6..8);
    assert_eq!(r.prefetch, 8..10);

    tree.set_scroll_offset(view, 0., 80.)?;
    driver.layout_and_measure(&mut tree);
    let r = driver
        .tick(&mut tree, DRIVER)
        .range_update
        .expect("backward range");
    assert_eq!(r.direction, -1);
    assert_eq!(r.visible, 4..6);
    assert_eq!(r.prefetch.end, 4);
    Ok(())
}

#[test]
fn list_diff_move_remaps_slots_and_sizes_in_place() -> Result<(), crate::Error> {
    let mut tree = Tree::new(MonoShaper::default());
    let (view, content) = viewport(&mut tree, 100., 80., crate::motion::ScrollAxis::Vertical)?;
    let mut driver = ListDriver::new(0, 20.);
    driver.bind(ListNodes {
        viewport: Some(view),
        content: Some(content),
        ..ListNodes::default()
    });
    driver.apply_diff(&mut tree, initial(4));
    let mut pool = Pool::new(content, ListAxis::Vertical);
    pool.settle(&mut tree, &mut driver, |i| if i == 0 { 30. } else { 20. })?;
    let slot0_cell = pool.cells[&0].0;
    assert_eq!(tree.rect(slot0_cell)?.y, 0.);

    // Move item 0 (height 30) to index 2 -> item 1 shifts to 0 (h=20), item 2 shifts to 1 (h=20), item 0 lands at 2 (y=40).
    let shifts = driver.apply_diff(&mut tree, ListDiff::Move { from: 0, to: 2 });
    assert_eq!(shifts.len(), 3);
    pool.settle(&mut tree, &mut driver, |_| 20.)?;
    assert_eq!(tree.rect(slot0_cell)?.y, 40.);
    assert_eq!(tree.rect(content)?.h, 90.);
    Ok(())
}

#[test]
fn list_item_animation_flips_moved_cells_and_delays_removed_slot_recycling()
-> Result<(), crate::Error> {
    let mut tree = Tree::new(MonoShaper::default());
    let (view, content) = viewport(&mut tree, 100., 80., crate::motion::ScrollAxis::Vertical)?;
    let mut driver = ListDriver::new(0, 20.);
    driver.bind(ListNodes {
        viewport: Some(view),
        content: Some(content),
        ..ListNodes::default()
    });
    driver.set_animation(
        &mut tree,
        ListAnimationConfig {
            enabled: true,
            ..ListAnimationConfig::default()
        },
    );
    driver.apply_diff(&mut tree, initial(4));
    let mut pool = Pool::new(content, ListAxis::Vertical);
    pool.settle(&mut tree, &mut driver, |_| 20.)?;
    let cell0 = pool.cells[&0].0;
    let cell1 = pool.cells[&1].0;
    let cell2 = pool.cells[&2].0;

    // Delete item 1: cell1 enters dying_slots (not spare yet, fades out); cell2 flips up from y=40 to y=20!
    let shifts = driver.apply_diff(
        &mut tree,
        ListDiff::Splice {
            at: 1,
            removed: 1,
            added: 0,
            new_len: 3,
        },
    );
    assert!(!shifts.iter().any(|&(slot, _)| slot == 1));
    assert!(
        !tree
            .get(cell1)
            .unwrap()
            .layout_flags()
            .contains(super::super::node::LayoutFlags::LIST_SPARE)
    );
    driver.layout_and_measure(&mut tree);
    let _ = driver.tick(&mut tree, DRIVER);
    assert_eq!(tree.rect(cell0)?.y, 0.);
    assert_eq!(tree.rect(cell2)?.y, 20.);
    assert!(
        tree.motion_position(cell2, crate::motion::AnimProp::TranslateY)
            .is_some()
    );
    assert!(driver.wants_frame(&tree));
    assert!(driver.compositor_window(&tree).is_none());

    // Finish motions -> dying slot reaps on next tick and returns to pool cleanly.
    tree.finish_motions();
    let batch = driver.tick(&mut tree, DRIVER);
    assert!(batch.binds.iter().any(|b| b.slot == 1 && b.index == -1));
    assert!(
        tree.get(cell1)
            .unwrap()
            .layout_flags()
            .contains(super::super::node::LayoutFlags::LIST_SPARE)
    );
    Ok(())
}

#[test]
fn list_item_animation_interrupts_dying_slots_when_scroll_starts() -> Result<(), crate::Error> {
    let mut tree = Tree::new(MonoShaper::default());
    let (view, content) = viewport(&mut tree, 100., 80., crate::motion::ScrollAxis::Vertical)?;
    let mut driver = ListDriver::new(0, 20.);
    driver.bind(ListNodes {
        viewport: Some(view),
        content: Some(content),
        ..ListNodes::default()
    });
    driver.set_animation(
        &mut tree,
        ListAnimationConfig {
            enabled: true,
            ..ListAnimationConfig::default()
        },
    );
    driver.apply_diff(&mut tree, initial(10));
    let mut pool = Pool::new(content, ListAxis::Vertical);
    pool.settle(&mut tree, &mut driver, |_| 20.)?;

    driver.apply_diff(
        &mut tree,
        ListDiff::Splice {
            at: 0,
            removed: 1,
            added: 0,
            new_len: 9,
        },
    );
    assert!(driver.wants_frame(&tree));

    // Simulate active coasting -> dying slots are immediately reaped.
    tree.arm_fling(view, 0.0, -1.0)?;
    let batch = driver.tick(&mut tree, DRIVER);
    assert!(batch.binds.iter().any(|b| b.slot == 0 && b.index == -1));
    Ok(())
}

#[test]
fn span_grid_places_full_width_headers_and_multi_column_items() -> Result<(), crate::Error> {
    let mut tree = Tree::new(MonoShaper::default());
    let (view, content) = viewport(&mut tree, 100., 120., crate::motion::ScrollAxis::Vertical)?;
    let mut driver = ListDriver::new(1, 20.);
    driver.bind(ListNodes {
        viewport: Some(view),
        content: Some(content),
        ..ListNodes::default()
    });
    driver
        .configure_layout(ListLayout {
            columns: std::num::NonZeroU16::new(2).unwrap(),
            main_gap: 5.0,
            cross_gap: 10.0,
            ..ListLayout::default()
        })
        .expect("valid layout");
    driver.set_spans(vec![2, 1, 1, 2, 1]);
    driver.apply_diff(&mut tree, initial(5));
    let mut pool = Pool::new(content, ListAxis::Vertical);
    pool.settle(&mut tree, &mut driver, |_| 20.)?;

    let mut origins: Vec<(f32, f32, f32)> = Vec::new();
    for &(cell, _) in pool.cells.values() {
        let r = tree.rect(cell)?;
        origins.push((r.x, r.y, r.w));
    }
    // Check mounted cell coordinates directly by (x, y, w).
    origins.sort_by(|a, b| a.1.total_cmp(&b.1).then(a.0.total_cmp(&b.0)));
    assert_eq!(
        origins,
        vec![
            (0.0, 0.0, 100.0),
            (0.0, 25.0, 45.0),
            (55.0, 25.0, 45.0),
            (0.0, 50.0, 100.0),
            (0.0, 75.0, 45.0),
        ]
    );
    Ok(())
}

#[test]
fn masonry_places_items_in_shortest_column_and_respects_full_span_barriers()
-> Result<(), crate::Error> {
    let mut tree = Tree::new(MonoShaper::default());
    let (view, content) = viewport(&mut tree, 100., 160., crate::motion::ScrollAxis::Vertical)?;
    let mut driver = ListDriver::new(1, 20.);
    driver.bind(ListNodes {
        viewport: Some(view),
        content: Some(content),
        ..ListNodes::default()
    });
    driver
        .configure_layout(ListLayout {
            columns: std::num::NonZeroU16::new(2).unwrap(),
            main_gap: 5.0,
            cross_gap: 10.0,
            mode: ListLayoutMode::Masonry,
            ..ListLayout::default()
        })
        .expect("valid layout");
    driver.set_spans(vec![1, 1, 1, 2, 1]);
    driver.apply_diff(&mut tree, initial(5));
    let heights = [40.0, 20.0, 25.0, 30.0, 15.0];
    let mut pool = Pool::new(content, ListAxis::Vertical);
    pool.settle(&mut tree, &mut driver, |idx| heights[idx as usize])?;

    let mut rects: Vec<(f32, f32, f32, f32)> = Vec::new();
    for &(cell, _) in pool.cells.values() {
        let r = tree.rect(cell)?;
        rects.push((r.x, r.y, r.w, r.h));
    }
    rects.sort_by(|a, b| a.1.total_cmp(&b.1).then(a.0.total_cmp(&b.0)));
    assert_eq!(
        rects,
        vec![
            (0.0, 0.0, 45.0, 40.0),
            (55.0, 0.0, 45.0, 20.0),
            (55.0, 25.0, 45.0, 25.0),
            (0.0, 55.0, 100.0, 30.0),
            (0.0, 90.0, 45.0, 15.0),
        ]
    );
    Ok(())
}

#[test]
fn inverted_list_starts_at_bottom_and_anchors_prepends() -> Result<(), crate::Error> {
    let mut tree = Tree::new(MonoShaper::default());
    let (view, content) = viewport(&mut tree, 100., 80., crate::motion::ScrollAxis::Vertical)?;
    let mut driver = ListDriver::new(1, 20.);
    driver.bind(ListNodes {
        viewport: Some(view),
        content: Some(content),
        ..ListNodes::default()
    });
    driver
        .configure_layout(ListLayout {
            inverted: true,
            ..ListLayout::default()
        })
        .expect("valid layout");
    driver.apply_diff(&mut tree, initial(20));
    let mut pool = Pool::new(content, ListAxis::Vertical);
    pool.settle(&mut tree, &mut driver, |_| 20.)?;

    // Physical scroll starts at max_scroll (320) so index 0 is at the visual bottom (y = 380).
    assert_eq!(tree.scroll_offset(view)?.1, 320.0);
    let vis = driver.visible_range(&tree).expect("visible range");
    assert_eq!(vis, 0..4);
    let mut cell_ys: Vec<f32> = pool
        .cells
        .values()
        .filter_map(|&(cell, _)| {
            (!tree
                .get(cell)?
                .layout_flags()
                .contains(super::super::node::LayoutFlags::LIST_SPARE))
            .then(|| tree.rect(cell).ok().map(|r| r.y))
            .flatten()
        })
        .collect();
    cell_ys.sort_by(f32::total_cmp);
    assert_eq!(cell_ys.last().copied(), Some(380.0));

    // Append older messages at tail (visual top) -> scroll offset advances by +100 to stay pinned at item 0.
    driver.apply_diff(
        &mut tree,
        ListDiff::Splice {
            at: 20,
            removed: 0,
            added: 5,
            new_len: 25,
        },
    );
    pool.settle(&mut tree, &mut driver, |_| 20.)?;
    assert_eq!(tree.scroll_offset(view)?.1, 420.0);
    Ok(())
}

#[test]
fn list_snap_to_item_snaps_after_fling() -> Result<(), crate::Error> {
    let mut tree = Tree::new(MonoShaper::default());
    let (view, content) = viewport(&mut tree, 100., 100., crate::motion::ScrollAxis::Vertical)?;
    tree.drivers.list_install(DRIVER, 1, 40.);
    tree.drivers.list_bind(
        DRIVER,
        ListNodes {
            viewport: Some(view),
            content: Some(content),
            ..ListNodes::default()
        },
    );
    let _ = tree.drivers.list_configure_layout(
        DRIVER,
        ListLayout {
            snap_to_item: Some(ListAlign::Start),
            ..ListLayout::default()
        },
    );
    let _ = tree.with_drivers(|drivers, tree| drivers.apply_list_diff(tree, DRIVER, initial(10)));
    let mut pool = Pool::new(content, ListAxis::Vertical);
    loop {
        tree.with_drivers(|drivers, tree| drivers.layout_and_measure_lists(tree))?;
        let batches = tree.with_drivers(|drivers, tree| drivers.tick_lists(tree));
        let mut bound_any = false;
        for batch in batches {
            for (slot, cell, index) in pool.bind(&mut tree, batch.binds, |_| 40.)? {
                tree.drivers.note_cell_bound(DRIVER, slot, cell, index);
                bound_any = true;
            }
        }
        if !bound_any && !tree.needs_layout() {
            break;
        }
    }

    tree.arm_fling(view, 0.0, -0.3)?;
    let mut clock = 0.0;
    for _ in 0..400 {
        clock += 16.0;
        let _ = tree.tick_motions(clock);
        tree.with_drivers(|drivers, tree| drivers.layout_and_measure_lists(tree))?;
        let batches = tree.with_drivers(|drivers, tree| drivers.tick_lists(tree));
        for batch in batches {
            for (slot, cell, index) in pool.bind(&mut tree, batch.binds, |_| 40.)? {
                tree.drivers.note_cell_bound(DRIVER, slot, cell, index);
            }
        }
        if tree.scroll_phase(view)? == crate::motion::ScrollPhase::Idle && !tree.motion_active() {
            break;
        }
    }
    let final_y = tree.scroll_offset(view)?.1;
    assert_eq!(tree.scroll_phase(view)?, crate::motion::ScrollPhase::Idle);
    assert!(
        final_y > 155.0,
        "expected fling + snap to reach ~160, got {final_y}"
    );
    let nearest = (final_y / 40.0).round() * 40.0;
    assert!(
        (final_y - nearest).abs() <= 0.5,
        "expected settled snap within 0.5px of {nearest}, got {final_y}"
    );
    Ok(())
}

#[test]
fn list_separators_emit_rect_commands_without_extra_nodes() -> Result<(), crate::Error> {
    let mut tree = Tree::new(MonoShaper::default());
    let (view, content) = viewport(&mut tree, 100., 80., crate::motion::ScrollAxis::Vertical)?;
    let mut driver = ListDriver::new(1, 20.);
    driver.bind(ListNodes {
        viewport: Some(view),
        content: Some(content),
        ..ListNodes::default()
    });
    let sep_color = [10, 20, 30, 255];
    driver
        .configure_layout(ListLayout {
            main_gap: 2.0,
            separator: Some(ListSeparator {
                thickness: 2.0,
                color: sep_color,
                inset_start: 8.0,
                inset_end: 4.0,
            }),
            ..ListLayout::default()
        })
        .expect("valid layout");
    driver.apply_diff(&mut tree, initial(5));
    let mut pool = Pool::new(content, ListAxis::Vertical);
    pool.settle(&mut tree, &mut driver, |_| 20.)?;
    let child_count_before = tree.live_node_count();

    tree.record_layers()?;
    tree.clear_paint();
    tree.assert_full_scene_matches()?;
    let dl = tree.record()?;
    let sep_rects: Vec<_> = dl
        .commands
        .iter()
        .filter_map(|cmd| match cmd {
            crate::scene::Command::Rect {
                x, y, w, h, color, ..
            } if *color == sep_color => Some((*x, *y, *w, *h)),
            _ => None,
        })
        .collect();
    assert_eq!(
        sep_rects,
        vec![
            (8.0, 20.0, 88.0, 2.0),
            (8.0, 42.0, 88.0, 2.0),
            (8.0, 64.0, 88.0, 2.0),
        ]
    );
    assert_eq!(tree.live_node_count(), child_count_before);
    Ok(())
}
