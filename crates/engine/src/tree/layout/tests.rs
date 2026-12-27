use super::*;

#[cfg(test)]
fn child_ids(tree: &Tree, id: NodeId) -> Vec<NodeId> {
    let mut ids = Vec::new();
    let mut child = tree.node(id).ok().and_then(|node| node.first_child());
    while let Some(current) = child {
        ids.push(current);
        child = tree.node(current).ok().and_then(|node| node.next());
    }
    ids
}

#[cfg(test)]
fn mark_descendants_dirty(tree: &mut Tree, id: NodeId) {
    if let Ok(mut node) = tree.node_mut(id) {
        node.layout_flags_mut().insert(LayoutFlags::LAYOUT_DIRTY);
    }
    for child in child_ids(tree, id) {
        mark_descendants_dirty(tree, child);
    }
}

#[test]
fn relayout_boundary_moves_siblings_and_skips_a_clean_scroll() -> Result<(), Error> {
    let mut tree = Tree::new(crate::text::MonoShaper::default());
    tree.set_viewport(0.0, 0.0, 400.0, 200.0)?;
    let row = tree.row(0.0)?;
    let left = tree.text("A", 16.0, [0, 0, 0, 255])?;
    let middle = tree.text("B", 16.0, [0, 0, 0, 255])?;
    let right = tree.text("C", 16.0, [0, 0, 0, 255])?;
    let scroll = tree.scroll()?;
    let inner = tree.text("Inner", 16.0, [0, 0, 0, 255])?;
    tree.add_child(row, left)?;
    tree.add_child(row, middle)?;
    tree.add_child(row, right)?;
    tree.add_child(scroll, inner)?;
    tree.add_child(row, scroll)?;
    tree.layout()?;

    let left_scene = tree.rect(left)?;
    let right_before = tree.rect(right)?.x;
    tree.node_mut(inner)?.geom_mut().x = 12_345.0;
    tree.set_text(middle, "BBBB")?;
    tree.layout()?;

    assert_eq!(tree.node(inner)?.x(), 12_345.0);
    assert_eq!(tree.rect(left)?.x, left_scene.x);
    assert!(tree.rect(right)?.x > right_before);

    let left_local = tree.node(left)?.x();
    let right_local = tree.node(right)?.x();
    mark_descendants_dirty(&mut tree, row);
    tree.place_boundary(row)?;
    assert_eq!(tree.node(left)?.x(), left_local);
    assert_eq!(tree.node(right)?.x(), right_local);
    let (scene_x, scene_y) = tree.layout_point(left)?;
    assert_eq!((tree.rect(left)?.x, tree.rect(left)?.y), (scene_x, scene_y));
    Ok(())
}

#[test]
fn moving_clean_subtree_updates_scene_geometry() -> Result<(), Error> {
    let mut tree = Tree::new(crate::text::MonoShaper::default());
    let root = tree.column(0.0)?;
    tree.set_size(root, 200.0, 150.0)?;
    let spacer = tree.sized(200.0, 20.0)?;
    let panel = tree.sized(200.0, 60.0)?;
    tree.set_picture_owner(panel, true)?;
    let label = tree.text("Moving label", 14.0, [0, 0, 0, 255])?;
    tree.set_pointer_target(label)?;
    tree.add_child(root, spacer)?;
    tree.add_child(root, panel)?;
    tree.add_child(panel, label)?;
    tree.layout()?;
    tree.record_layers()?;
    let initial = tree.rect(label)?;
    let local = (tree.node(label)?.x(), tree.node(label)?.y());

    tree.set_size(spacer, 200.0, 37.0)?;
    tree.layout()?;
    let moved = tree.rect(label)?;
    assert_eq!(moved.y, initial.y + 17.0);
    assert_eq!((tree.node(label)?.x(), tree.node(label)?.y()), local);
    let mut path = crate::input::HitPath::default();
    tree.hit_path(moved.x + 1.0, moved.y + 1.0, &mut path);
    assert!(path.entries().iter().any(|entry| entry.id == label));
    let semantics = tree.semantics().expect("laid out scene semantics");
    let label_semantics = semantics
        .nodes
        .iter()
        .find(|node| node.label == "Moving label")
        .expect("label in semantics tree");
    assert_eq!(label_semantics.rect, moved);
    tree.record_layers()?;
    tree.assert_full_scene_matches()
}

#[test]
fn fixed_boxes_relayout_with_their_parent_input_and_match_a_root_pass() -> Result<(), Error> {
    fn fixture(absolute: bool) -> Result<(Tree, [NodeId; 4]), Error> {
        let mut tree = Tree::new(crate::text::MonoShaper::default());
        tree.set_viewport(0.0, 0.0, 161.75, 90.5)?;
        let root = tree.column(0.0)?;
        tree.set_size(root, 160.5, 90.5)?;
        tree.set_padding(root, 2.25)?;
        let fixed = tree.sized(96.5, 72.5)?;
        if absolute {
            tree.set_position(fixed, true)?;
            tree.set_inset(
                fixed,
                Inset {
                    left: Some(3.25),
                    top: Some(5.5),
                    right: None,
                    bottom: None,
                },
            )?;
        }
        let moveable = tree.decorated([50, 140, 220, 255], 0.0)?;
        tree.set_size(moveable, 20.0, 24.0)?;
        tree.set_pointer_target(moveable)?;
        tree.set_position(moveable, true)?;
        let full = tree.sized(96.5, 72.5)?;
        tree.add_child(root, fixed)?;
        tree.add_child(fixed, full)?;
        tree.add_child(fixed, moveable)?;
        tree.layout()?;
        tree.record_layers()?;
        let _ = tree.take_layout_trace();
        Ok((tree, [root, fixed, full, moveable]))
    }
    for absolute in [false, true] {
        let (mut local, ids) = fixture(absolute)?;
        let (mut reference, reference_ids) = fixture(absolute)?;
        assert_eq!(ids, reference_ids);
        for tree in [&mut local, &mut reference] {
            tree.set_inset(
                ids[3],
                Inset {
                    left: Some(29.5),
                    top: Some(1.25),
                    right: None,
                    bottom: None,
                },
            )?;
        }
        let root_idx = reference
            .store
            .nodes
            .opt_idx(ids[0])
            .filter(|idx| reference.store.nodes.topo[idx.slot()].is_layout_active())
            .ok_or(Error::NoRoot)?;
        reference
            .layout
            .arena
            .dirty_root(&reference.store.nodes, root_idx, "reference");
        for tree in [&mut local, &mut reference] {
            tree.layout()?;
            tree.record_layers()?;
        }
        let trace = local.take_layout_trace();
        assert_eq!(
            (trace.root_layouts, trace.local_layouts),
            (0, 1),
            "absolute={absolute}"
        );
        assert_eq!(reference.take_layout_trace().root_layouts, 1);
        for id in ids {
            assert_eq!(local.rect(id)?, reference.rect(id)?);
            let local_layout = local.layout.arena.layout(local.store.nodes.idx(id)?)?;
            let reference_layout = reference
                .layout
                .arena
                .layout(reference.store.nodes.idx(id)?)?;
            assert_eq!(local_layout, reference_layout);
        }
        assert_eq!(local.record()?, reference.record()?);
        assert_eq!(local.hit_ctx().hit_root(38.0, 15.0), Some(ids[3]));
        assert_eq!(
            local.hit_ctx().hit_root(38.0, 15.0),
            reference.hit_ctx().hit_root(38.0, 15.0)
        );

        for tree in [&mut local, &mut reference] {
            tree.set_size(ids[3], 233.0, 24.0)?;
        }
        reference
            .layout
            .arena
            .dirty_root(&reference.store.nodes, root_idx, "reference");
        local.layout()?;
        reference.layout()?;
        assert_eq!(local.take_layout_trace().root_layouts, 1);
        assert_eq!(local.rect(ids[3])?, reference.rect(ids[3])?);
        assert_eq!(local.record()?, reference.record()?);
    }
    Ok(())
}

#[test]
fn same_output_text_reuses_layout_until_width_or_baseline_changes() -> Result<(), Error> {
    let mut tree = Tree::new(crate::text::MonoShaper::default());
    tree.trace_text_probes(true);
    let row = tree.row(0.0)?;
    tree.set_row_cross(row, super::super::RowCrossAlign::Baseline)?;
    let quote = tree.text("43.12", 16.0, [255; 4])?;
    let label = tree.text("last", 11.0, [255; 4])?;
    tree.add_child(row, quote)?;
    tree.add_child(row, label)?;
    tree.layout()?;
    let before = (tree.rect(quote)?, tree.rect(label)?);
    let _ = tree.take_layout_trace();

    tree.set_text(quote, "35.24")?;
    tree.layout()?;
    let trace = tree.take_layout_trace();
    assert_eq!((trace.same_text_layouts, trace.root_layouts), (1, 0));
    assert!(trace.text_probes.repeated > 0, "{trace:?}");
    assert_eq!(trace.text_probes.intrinsic, 1, "{trace:?}");
    assert!(trace.text_shaped <= 1, "{trace:?}");
    assert_eq!(
        trace.text_shaped + trace.text_reused,
        trace.text_probes.queries - trace.text_probes.repeated - trace.text_probes.intrinsic,
        "{trace:?}",
    );
    assert_eq!((tree.rect(quote)?, tree.rect(label)?), before);
    let texts = crate::text::test_support::texts(&tree.record()?);
    assert!(texts.contains(&"35.24".to_owned()), "{texts:?}");

    tree.set_text(quote, "-123.45")?;
    tree.layout()?;
    assert_eq!(tree.take_layout_trace().root_layouts, 1);
    assert!(tree.rect(label)?.x > before.1.x);

    tree.set_font_size(quote, 28.0)?;
    tree.layout()?;
    assert_eq!(tree.take_layout_trace().root_layouts, 1);
    assert!(tree.rect(label)?.y > before.1.y);
    Ok(())
}

#[test]
fn fixed_text_keeps_layout_when_new_ink_stays_inside_its_box() -> Result<(), Error> {
    let mut tree = Tree::new(crate::text::MonoShaper::default());
    let row = tree.row(0.0)?;
    let quote = tree.text("9.99", 16.0, [255; 4])?;
    let next = tree.text("next", 16.0, [255; 4])?;
    tree.set_axis_size(quote, AxisSize::Points(80.0), AxisSize::Points(24.0))?;
    tree.set_min_size(quote, 0.0, 0.0)?;
    tree.add_child(row, quote)?;
    tree.add_child(row, next)?;
    tree.layout()?;
    let before = (tree.rect(quote)?, tree.rect(next)?);
    let _ = tree.take_layout_trace();

    tree.set_text(quote, "-1,034.56")?;
    tree.layout()?;
    let trace = tree.take_layout_trace();
    assert_eq!(
        (
            trace.root_layouts,
            trace.local_layouts,
            trace.same_text_layouts
        ),
        (0, 0, 1)
    );
    assert_eq!((tree.rect(quote)?, tree.rect(next)?), before);
    let texts = crate::text::test_support::texts(&tree.record()?);
    assert_eq!(texts, ["-1,034.56", "next"]);

    tree.set_text(quote, "9\n9\n9")?;
    tree.layout()?;
    assert_eq!(tree.take_layout_trace().root_layouts, 1);
    Ok(())
}

#[test]
fn scroll_button_same_width_text_reuses_layout_and_skips_sync() -> Result<(), Error> {
    let mut tree = Tree::new(crate::text::MonoShaper::default());
    tree.set_viewport(0.0, 0.0, 800.0, 600.0)?;
    let scroll = tree.scroll()?;
    tree.set_grow(scroll, 1.0)?;
    let column = tree.column(8.0)?;
    tree.set_padding(column, 16.0)?;
    let button = tree.row(0.0)?;
    let label = tree.text("Row 0 · 0", 16.0, [255; 4])?;
    tree.add_child(button, label)?;
    tree.add_child(column, button)?;
    tree.add_child(scroll, column)?;
    tree.layout()?;
    let before = tree.rect(label)?;
    let _ = tree.take_layout_trace();
    tree.prepare_sync_stats();

    tree.set_text(label, "Row 0 · 1")?;
    tree.layout()?;
    let trace = tree.take_layout_trace();
    assert_eq!(
        (
            trace.same_text_layouts,
            trace.root_layouts,
            trace.local_layouts
        ),
        (1, 0, 0),
        "{trace:?}"
    );
    assert_eq!(tree.sync_stats(), (0, 0));
    assert_eq!(tree.rect(label)?, before);
    let texts = crate::text::test_support::texts(&tree.record()?);
    assert_eq!(texts, ["Row 0 · 1"]);
    Ok(())
}

#[test]
fn second_layout_touches_cached_text_and_color_only_repaints() -> Result<(), Error> {
    use std::cell::Cell;
    use std::rc::Rc;

    struct Count {
        inner: crate::text::MonoShaper,
        touches: Rc<Cell<u32>>,
        metrics: Rc<Cell<u32>>,
    }

    impl Shaper for Count {
        fn metrics(&mut self, key: &crate::text::MetricsKey) -> Arc<crate::text::ParagraphMetrics> {
            self.metrics.set(self.metrics.get().saturating_add(1));
            self.inner.metrics(key)
        }
        fn touch(&mut self, _key: &crate::text::MetricsKey) {
            self.touches.set(self.touches.get().saturating_add(1));
        }
        fn caret_at_unit(
            &mut self,
            key: &crate::text::MetricsKey,
            unit: u32,
            affinity: crate::text::Affinity,
        ) -> crate::text::Caret {
            self.inner.caret_at_unit(key, unit, affinity)
        }
        fn caret_at_point(
            &mut self,
            key: &crate::text::MetricsKey,
            x: f32,
            y: f32,
        ) -> crate::text::Caret {
            self.inner.caret_at_point(key, x, y)
        }
        fn word_range(&mut self, key: &crate::text::MetricsKey, unit: u32) -> (u32, u32) {
            self.inner.word_range(key, unit)
        }
    }

    let touches = Rc::new(Cell::new(0));
    let metrics = Rc::new(Cell::new(0));
    let mut tree = Tree::new(Count {
        inner: crate::text::MonoShaper::new(),
        touches: Rc::clone(&touches),
        metrics: Rc::clone(&metrics),
    });
    tree.set_viewport(0.0, 0.0, 200.0, 400.0)?;
    let text = tree.text("Hi", 16.0, [0, 0, 0, 255])?;
    tree.layout()?;
    let shaped = metrics.get();
    assert!(shaped > 0);
    tree.touch_measure(text)?;
    tree.layout()?;
    assert!(touches.get() >= 1);
    assert_eq!(metrics.get(), shaped);
    let passes = tree.layout_passes();
    tree.set_color(text, [255, 0, 0, 255])?;
    assert!(!tree.needs_layout());
    tree.layout()?;
    assert_eq!(tree.layout_passes(), passes);
    // A color change repaints without another shape.
    assert_eq!(metrics.get(), shaped);
    let list = tree.record()?;
    let Some(crate::scene::Command::Text {
        color,
        shaped,
        span_paints,
        ..
    }) = list
        .commands
        .iter()
        .find(|command| matches!(command, crate::scene::Command::Text { .. }))
    else {
        panic!("text command");
    };
    assert_eq!(*color, [255, 0, 0, 255]);
    assert!(span_paints.is_empty());
    assert!(shaped.as_ref().is_some_and(|shaped| !shaped.is_empty()));
    Ok(())
}

#[test]
fn masonry_layout_places_items_into_shortest_columns_supports_rtl_and_clears() -> Result<(), Error>
{
    let mut tree = Tree::new(crate::text::MonoShaper::new());
    let root = tree.column(0.0)?;
    tree.set_size(root, 230.0, 400.0)?;
    let grid = tree.view()?;
    tree.set_padding_edges(grid, Edges::all(10.0))?;
    tree.set_layout_spec(
        grid,
        Some(super::super::LayoutSpec::Masonry {
            columns: 2,
            column_gap: 10.0,
            row_gap: 8.0,
        }),
    )?;
    // Inner width = 230 - 20 = 210, column width = (210 - 10) / 2 = 100.
    let a = tree.sized(10.0, 40.0)?;
    let b = tree.sized(10.0, 20.0)?;
    let c = tree.sized(10.0, 30.0)?;
    let d = tree.sized(10.0, 25.0)?;
    tree.set_size_axis(a, 0, AxisSize::Auto)?;
    tree.set_size_axis(b, 0, AxisSize::Auto)?;
    tree.set_size_axis(c, 0, AxisSize::Auto)?;
    tree.set_size_axis(d, 0, AxisSize::Auto)?;
    for item in [a, b, c, d] {
        tree.add_child(grid, item)?;
    }
    tree.add_child(root, grid)?;
    tree.layout()?;

    let ra = tree.rect(a)?;
    let rb = tree.rect(b)?;
    let rc = tree.rect(c)?;
    let rd = tree.rect(d)?;
    assert_eq!((ra.x, ra.y, ra.w, ra.h), (10.0, 10.0, 100.0, 40.0));
    assert_eq!((rb.x, rb.y, rb.w, rb.h), (120.0, 10.0, 100.0, 20.0));
    // Column 1 is shorter (20 vs 40), so `c` goes under `b`.
    assert_eq!((rc.x, rc.y, rc.w, rc.h), (120.0, 38.0, 100.0, 30.0));
    // Now Column 0 is shorter (40 vs 58), so `d` goes under `a`.
    assert_eq!((rd.x, rd.y, rd.w, rd.h), (10.0, 58.0, 100.0, 25.0));

    // Switch container to RTL and re-layout.
    tree.set_inline_style(
        grid,
        Some(crate::style::StylePatch::parse([(
            "direction",
            crate::style::StyleValue::Str("rtl"),
        )])?),
    )?;
    tree.layout()?;
    assert_eq!(tree.rect(a)?.x, 120.0);
    assert_eq!(tree.rect(b)?.x, 10.0);
    assert_eq!(tree.rect(c)?.x, 10.0);
    assert_eq!(tree.rect(d)?.x, 120.0);

    // Clearing restores flex column stacking.
    tree.set_layout_spec(grid, None)?;
    tree.layout()?;
    assert_eq!(tree.rect(a)?.x, tree.rect(b)?.x);
    assert_eq!(tree.rect(b)?.y, 50.0);
    Ok(())
}

#[test]
fn masonry_lays_out_absolute_children_enforces_column_cap_and_persists_spec_across_revive()
-> Result<(), Error> {
    let mut tree = Tree::new(crate::text::MonoShaper::default());
    let root = tree.column(0.0)?;
    tree.set_size(root, 240.0, 300.0)?;
    let spacer = tree.sized(10.0, 30.0)?;
    tree.add_child(root, spacer)?;
    let masonry = tree.view()?;
    tree.set_size(masonry, 240.0, 100.0)?;
    tree.set_layout_spec(
        masonry,
        Some(super::super::LayoutSpec::Masonry {
            columns: 2,
            column_gap: 0.0,
            row_gap: 0.0,
        }),
    )?;
    assert!(matches!(
        tree.set_layout_spec(
            masonry,
            Some(super::super::LayoutSpec::Masonry {
                columns: super::super::MAX_MASONRY_COLUMNS + 1,
                column_gap: 0.0,
                row_gap: 0.0,
            })
        ),
        Err(Error::BadNumber)
    ));
    let first = tree.sized(10.0, 20.0)?;
    let second = tree.sized(10.0, 20.0)?;
    let badge = tree.sized(31.0, 17.0)?;
    let static_parent = tree.sized(10.0, 20.0)?;
    let mut style = tree.node(static_parent)?.style().as_ref().clone();
    style.position = Position::Static;
    tree.write_style(static_parent, style)?;
    let nested_badge = tree.sized(11.0, 13.0)?;
    tree.set_position(nested_badge, true)?;
    tree.add_child(static_parent, nested_badge)?;
    let fixed_badge = tree.sized(12.0, 14.0)?;
    let mut style = tree.node(fixed_badge)?.style().as_ref().clone();
    style.position = Position::Fixed;
    tree.write_style(fixed_badge, style)?;
    tree.set_inset(
        fixed_badge,
        Inset {
            left: Some(19.0),
            top: Some(21.0),
            right: None,
            bottom: None,
        },
    )?;
    tree.set_position(badge, true)?;
    tree.set_inset(
        badge,
        Inset {
            left: Some(7.0),
            top: Some(9.0),
            right: None,
            bottom: None,
        },
    )?;
    for child in [first, second, badge, static_parent, fixed_badge] {
        tree.add_child(masonry, child)?;
    }
    tree.add_child(root, masonry)?;
    tree.layout()?;
    assert_eq!(tree.rect(second)?.x, 120.0);
    let rect = tree.rect(badge)?;
    assert_eq!((rect.x, rect.y, rect.w, rect.h), (7.0, 39.0, 31.0, 17.0));

    let nested = tree.rect(nested_badge)?;
    let parent = tree.rect(static_parent)?;
    assert_eq!(
        (nested.x, nested.y, nested.w, nested.h),
        (parent.x, parent.y, 11.0, 13.0)
    );
    let fixed = tree.rect(fixed_badge)?;
    assert_eq!(
        (fixed.x, fixed.y, fixed.w, fixed.h),
        (19.0, 21.0, 12.0, 14.0)
    );

    tree.detach(root, masonry)?;
    tree.release_taffy(masonry)?;
    assert!(!tree.node(masonry)?.has_layout());
    tree.add_child(root, masonry)?;
    tree.layout()?;
    assert_eq!(tree.rect(second)?.x, 120.0);
    assert_eq!(tree.rect(badge)?, rect);
    assert_eq!(tree.rect(nested_badge)?, nested);
    assert_eq!(tree.rect(fixed_badge)?, fixed);
    Ok(())
}

#[test]
fn stretched_fixed_height_row_replays_local_resize_and_escalates_overflow() -> Result<(), Error> {
    let mut tree = Tree::new(crate::text::MonoShaper::default());
    tree.set_viewport(0.0, 0.0, 400.0, 200.0)?;
    let root = tree.column(4.0)?;
    let row = tree.row(4.0)?;
    tree.set_size_axis(row, 1, AxisSize::Points(48.0))?;
    let tall = tree.sized(20.0, 48.0)?;
    let badge = tree.sized(20.0, 12.0)?;
    let next = tree.sized(20.0, 20.0)?;
    tree.add_child(root, row)?;
    tree.add_child(row, tall)?;
    tree.add_child(row, badge)?;
    tree.add_child(root, next)?;
    tree.layout()?;
    let next_before = tree.rect(next)?;
    let _ = tree.take_layout_trace();

    tree.set_size(badge, 20.0, 24.0)?;
    tree.layout()?;
    let inside = tree.take_layout_trace();
    assert_eq!((inside.root_layouts, inside.local_layouts), (0, 1));
    assert_eq!(tree.rect(badge)?.h, 24.0);
    assert_eq!(tree.rect(next)?, next_before);

    tree.set_size(badge, 20.0, 60.0)?;
    tree.layout()?;
    let outside = tree.take_layout_trace();
    assert_eq!(outside.root_layouts, 1);
    assert_eq!(tree.rect(badge)?.h, 60.0);
    assert_eq!(tree.rect(next)?, next_before);
    Ok(())
}

#[test]
fn fixed_size_container_relayout_boundary_contains_wrapping_text_growth() -> Result<(), Error> {
    // Include a fixed-height leading child inside the clipping boundary card so
    // `linear_flex`'s first-child baseline fallback does not change when the text
    // wraps; see Stage E audit notes for the unclipped / child-0 baseline cases.
    fn fixture(clip_overflow: bool) -> Result<(Tree, [NodeId; 6]), Error> {
        let mut tree = Tree::new(crate::text::MonoShaper::default());
        tree.set_viewport(0.0, 0.0, 320.0, 260.0)?;
        let root = tree.column(6.0)?;
        tree.set_size(root, 320.0, 260.0)?;
        tree.set_padding(root, 8.0)?;
        let header = tree.decorated([30, 40, 50, 255], 0.0)?;
        tree.set_size(header, 160.0, 24.0)?;
        tree.set_pointer_target(header)?;
        let card = tree.decorated([60, 70, 80, 255], 4.0)?;
        tree.set_size(card, 140.0, 140.0)?;
        tree.set_padding(card, 8.0)?;
        if clip_overflow {
            let mut card_style = tree.node(card)?.style().as_ref().clone();
            card_style.overflow = taffy::Point {
                x: taffy::Overflow::Hidden,
                y: taffy::Overflow::Hidden,
            };
            tree.write_style(card, card_style)?;
        }
        tree.set_pointer_target(card)?;
        let badge = tree.decorated([110, 120, 130, 255], 2.0)?;
        tree.set_size(badge, 40.0, 16.0)?;
        tree.set_pointer_target(badge)?;
        let label = tree.text("Hi", 14.0, [240, 245, 250, 255])?;
        tree.set_pointer_target(label)?;
        let footer = tree.decorated([90, 100, 110, 255], 0.0)?;
        tree.set_size(footer, 160.0, 28.0)?;
        tree.set_pointer_target(footer)?;
        tree.add_child(root, header)?;
        tree.add_child(root, card)?;
        tree.add_child(card, badge)?;
        tree.add_child(card, label)?;
        tree.add_child(root, footer)?;
        tree.layout()?;
        tree.record_layers()?;
        let _ = tree.take_layout_trace();
        Ok((tree, [root, header, card, badge, label, footer]))
    }

    for clip_overflow in [true, false] {
        let (mut local, ids) = fixture(clip_overflow)?;
        let (mut reference, ref_ids) = fixture(clip_overflow)?;
        assert_eq!(ids, ref_ids);
        let card_before = local.rect(ids[2])?;
        let footer_before = local.rect(ids[5])?;
        let label_before = local.rect(ids[4])?;

        let wrapped = "Wrapping text inside a fixed-size boundary container";
        for tree in [&mut local, &mut reference] {
            tree.set_text(ids[4], wrapped)?;
        }
        let root_idx = reference
            .store
            .nodes
            .opt_idx(ids[0])
            .filter(|idx| reference.store.nodes.topo[idx.slot()].is_layout_active())
            .ok_or(Error::NoRoot)?;
        reference
            .layout
            .arena
            .dirty_root(&reference.store.nodes, root_idx, "reference");
        for tree in [&mut local, &mut reference] {
            tree.layout()?;
            tree.record_layers()?;
        }

        let trace = local.take_layout_trace();
        let expected_counts = if clip_overflow { (0, 1) } else { (1, 0) };
        assert_eq!(
            (trace.root_layouts, trace.local_layouts),
            expected_counts,
            "clip_overflow={clip_overflow}: {trace:?}"
        );
        assert_eq!(reference.take_layout_trace().root_layouts, 1);
        assert_eq!(local.rect(ids[2])?, card_before);
        assert_eq!(local.rect(ids[5])?, footer_before);
        assert!(
            local.rect(ids[4])?.h > label_before.h,
            "wrapped text should grow taller than single-line initial label"
        );

        for id in ids {
            assert_eq!(local.rect(id)?, reference.rect(id)?);
            let local_layout = local.layout.arena.layout(local.store.nodes.idx(id)?)?;
            let ref_layout = reference
                .layout
                .arena
                .layout(reference.store.nodes.idx(id)?)?;
            if clip_overflow && id == ids[2] {
                // Local boundary replay skips updating the parent-stored
                // `scrollable_overflow_rect` on the clipping card itself.
                assert_eq!(local_layout.order, ref_layout.order);
                assert_eq!(local_layout.location, ref_layout.location);
                assert_eq!(local_layout.size, ref_layout.size);
                assert_eq!(local_layout.scrollbar_size, ref_layout.scrollbar_size);
                assert_eq!(local_layout.border, ref_layout.border);
                assert_eq!(local_layout.padding, ref_layout.padding);
                assert_eq!(local_layout.margin, ref_layout.margin);
            } else {
                assert_eq!(local_layout, ref_layout);
            }
        }
        assert_eq!(local.record()?, reference.record()?);

        // Hit-test queries across header, card, badge, wrapped label, and footer must match reference.
        let label_rect = local.rect(ids[4])?;
        let probes = [
            (20.0, 16.0),
            (card_before.x + 12.0, card_before.y + 12.0),
            (label_rect.x + 2.0, label_rect.y + 2.0),
            (label_rect.x + 2.0, label_rect.y + label_rect.h - 2.0),
            (
                card_before.x + card_before.w - 4.0,
                card_before.y + card_before.h - 4.0,
            ),
            (footer_before.x + 8.0, footer_before.y + 8.0),
        ];
        for (x, y) in probes {
            assert_eq!(
                local.hit_ctx().hit_root(x, y),
                reference.hit_ctx().hit_root(x, y),
                "clip_overflow={clip_overflow} hit-test mismatch at ({x}, {y})"
            );
        }
    }
    Ok(())
}

#[test]
fn flex_grid_wrap_200_cards_taffy_cache_baseline() -> Result<(), Error> {
    const CARDS: usize = 200;
    for mode in ["flex", "grid", "wrap"] {
        let mut tree = Tree::new(crate::text::MonoShaper::default());
        tree.set_viewport(0.0, 0.0, 640.0, 1600.0)?;
        let container = match mode {
            "flex" => tree.column(4.0)?,
            "grid" => tree.grid(4)?,
            "wrap" => {
                let row = tree.row(4.0)?;
                tree.set_wrap(row, true)?;
                row
            }
            _ => unreachable!(),
        };
        tree.set_size_axis(container, 0, AxisSize::Points(640.0))?;
        let mut labels = Vec::with_capacity(CARDS);
        for i in 0..CARDS {
            let card = tree.decorated([24, 28, 36, 255], 6.0)?;
            tree.set_size(card, 148.0, 64.0)?;
            tree.set_padding(card, 6.0)?;
            let mut card_style = tree.node(card)?.style().as_ref().clone();
            card_style.overflow = taffy::Point {
                x: taffy::Overflow::Hidden,
                y: taffy::Overflow::Hidden,
            };
            tree.write_style(card, card_style)?;
            let badge = tree.sized(24.0, 10.0)?;
            let label = tree.text(format!("Card {i:03}"), 12.0, [232, 238, 246, 255])?;
            tree.add_child(card, badge)?;
            tree.add_child(card, label)?;
            tree.add_child(container, card)?;
            labels.push(label);
        }
        tree.layout()?;
        let initial = tree.take_layout_trace();

        // Incremental same-size text update must reuse layout without touching Taffy.
        tree.set_text(labels[100], "Card 999")?;
        tree.layout()?;
        let same_size = tree.take_layout_trace();
        assert_eq!(
            (
                same_size.same_text_layouts,
                same_size.root_layouts,
                same_size.local_layouts
            ),
            (1, 0, 0),
            "{mode}: {same_size:?}"
        );

        // Growing one card's text inside a clipping fixed-size card stays local for Flex
        // parents; `layout_arena::eligible` restricts local boundaries to `Display::Flex`,
        // so Grid escalates with Taffy cache hits on the 199 unchanged cards.
        tree.set_text(labels[50], "Expanded card title\nline 2")?;
        tree.layout()?;
        let local_grow = tree.take_layout_trace();
        let expected_grow = if mode == "grid" { (1, 0) } else { (0, 1) };
        assert_eq!(
            (local_grow.root_layouts, local_grow.local_layouts),
            expected_grow,
            "{mode}: {local_grow:?}"
        );

        // Resizing one card triggers root relayout with Taffy cache hits on the 199 clean cards.
        let resized_card = tree.node(labels[75])?.parent().expect("card parent");
        tree.set_size(resized_card, 148.0, 88.0)?;
        tree.layout()?;
        let resize = tree.take_layout_trace();
        assert_eq!(resize.root_layouts, 1, "{mode}: {resize:?}");
        assert!(
            resize.cache_hits > 0,
            "{mode}: expected Taffy cache hits on 199 unchanged cards, got {resize:?}"
        );
        println!(
            "TAFFY_CACHE mode={mode} initial=(hits:{},misses:{}) same_size=(hits:{},misses:{}) local_grow=(hits:{},misses:{}) resize=(hits:{},misses:{})",
            initial.cache_hits,
            initial.cache_misses,
            same_size.cache_hits,
            same_size.cache_misses,
            local_grow.cache_hits,
            local_grow.cache_misses,
            resize.cache_hits,
            resize.cache_misses,
        );
    }
    Ok(())
}
