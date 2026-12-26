use super::super::node::{Content, Kind, LayoutFlags, PaintFlags};
use super::*;

#[derive(Default)]
struct TestStore {
    nodes: NodeArena,
    arena: LayoutArena,
}

impl TestStore {
    fn new_node(&mut self, style: Rc<Style>, measured: bool) -> SlotIdx {
        let idx = self.nodes.allocate_slot().unwrap();
        let kind = if measured { Kind::Image } else { Kind::View };
        self.nodes.init_slot(
            idx,
            kind,
            style,
            Content::Container,
            LayoutFlags::empty(),
            PaintFlags::empty(),
        );
        self.arena.ensure_slot(idx);
        idx
    }

    fn set_children(&mut self, parent: SlotIdx, children: &[SlotIdx]) -> Result<(), Error> {
        let mut prev = self.nodes.topo[parent.slot()].last_child;
        for &child in children {
            self.nodes.topo[child.slot()].parent = Some(parent);
            self.nodes.topo[child.slot()].prev = prev;
            self.nodes.topo[child.slot()].next = None;
            if let Some(p) = prev {
                self.nodes.topo[p.slot()].next = Some(child);
            } else {
                self.nodes.topo[parent.slot()].first_child = Some(child);
            }
            self.nodes.topo[parent.slot()].last_child = Some(child);
            self.nodes.topo[parent.slot()].child_count += 1;
            self.nodes.topo[parent.slot()].flow_child_count += 1;
            prev = Some(child);
            self.arena.on_attach(&self.nodes, parent, child);
        }
        Ok(())
    }

    fn remove(&mut self, idx: SlotIdx) {
        if let Some(parent) = self.nodes.topo[idx.slot()].parent {
            let prev = self.nodes.topo[idx.slot()].prev;
            let next = self.nodes.topo[idx.slot()].next;
            if let Some(p) = prev {
                self.nodes.topo[p.slot()].next = next;
            } else {
                self.nodes.topo[parent.slot()].first_child = next;
            }
            if let Some(n) = next {
                self.nodes.topo[n.slot()].prev = prev;
            } else {
                self.nodes.topo[parent.slot()].last_child = prev;
            }
            self.nodes.topo[idx.slot()].parent = None;
            self.nodes.topo[idx.slot()].prev = None;
            self.nodes.topo[idx.slot()].next = None;
            self.nodes.topo[parent.slot()].child_count -= 1;
            self.nodes.topo[parent.slot()].flow_child_count -= 1;
            self.arena.on_detach(&self.nodes, parent, idx);
        }
        let mut children = Vec::new();
        let mut cur = self.nodes.topo[idx.slot()].first_child;
        while let Some(c) = cur {
            children.push(c);
            cur = self.nodes.topo[c.slot()].next;
        }
        for c in children {
            self.nodes.topo[c.slot()].parent = None;
        }
        self.arena.release_slot(idx);
        self.nodes.clear_slot(idx);
    }

    fn set_style(&mut self, idx: SlotIdx, style: Rc<Style>) {
        let slot = idx.slot();
        if Rc::ptr_eq(&self.nodes.styles[slot], &style) || self.nodes.styles[slot] == style {
            self.nodes.styles[slot] = style;
            return;
        }
        let rp = reads_parent(&style);
        self.nodes.topo[slot].set_flag(TopoFlags::READS_PARENT_W, rp.width);
        self.nodes.topo[slot].set_flag(TopoFlags::READS_PARENT_H, rp.height);
        self.nodes.styles[slot] = Rc::clone(&style);
        self.arena.on_style_changed(&self.nodes, idx, &style);
    }

    fn layout_of(&self, idx: SlotIdx) -> (&Layout, &Layout) {
        assert!(self.arena.is_occupied(idx));
        (
            &self.arena.unrounded[idx.slot()],
            &self.arena.rounded[idx.slot()],
        )
    }
}

#[test]
fn linear_flex_matches_taffy_for_nested_trees_and_fallbacks() -> Result<(), Error> {
    let mut seed = 0xb2d9_f034_u32;
    let mut next = |limit| {
        seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        (seed >> 12) % limit
    };
    let points = |value| f32::from(u16::try_from(value).unwrap_or_default());
    let mut eligible = 0;
    for case in 0..768 {
        let root_style = Style {
            flex_direction: if case % 2 == 0 {
                FlexDirection::Row
            } else {
                FlexDirection::Column
            },
            size: Size {
                width: length(96.5),
                height: length(108.25),
            },
            gap: Size {
                width: length(points(next(5)) / 4.0),
                height: length(points(next(5)) / 4.0),
            },
            padding: Rect::length(points(next(5)) / 4.0),
            border: Rect::length(points(next(3)) / 4.0),
            justify_content: [
                JustifyContent::START,
                JustifyContent::END,
                JustifyContent::CENTER,
                JustifyContent::SPACE_AROUND,
                JustifyContent::SPACE_BETWEEN,
                JustifyContent::SPACE_EVENLY,
            ][case % 6],
            align_items: [
                AlignItems::STRETCH,
                AlignItems::CENTER,
                AlignItems::START,
                AlignItems::END,
            ][case / 3 % 4],
            box_sizing: if case % 3 == 0 {
                BoxSizing::ContentBox
            } else {
                BoxSizing::BorderBox
            },
            ..Style::default()
        };
        let mut styles = vec![root_style.clone()];
        let mut children = Vec::new();
        for _ in 0..(next(6) + 1) {
            let mut leaf = Style {
                size: Size {
                    width: length(14.0 + points(next(19)) / 2.0),
                    height: length(14.0 + points(next(19)) / 2.0),
                },
                min_size: Size {
                    width: length(0.0),
                    height: length(0.0),
                },
                margin: Rect::length(points(next(6)) / 4.0),
                flex_grow: points(next(3)),
                flex_shrink: if case % 4 < 2 { points(next(3)) } else { 0.0 },
                ..Style::default()
            };
            if case % 4 >= 2 {
                leaf.padding = Rect::length(points(next(4)) / 4.0);
                leaf.border = Rect::length(points(next(3)) / 4.0);
            }
            if next(4) == 0 {
                if root_style.flex_direction == FlexDirection::Row {
                    leaf.size.width = percent(0.125);
                } else {
                    leaf.size.height = percent(0.125);
                }
            }
            if next(3) == 0 {
                if root_style.flex_direction == FlexDirection::Row {
                    leaf.size.height = auto();
                } else {
                    leaf.size.width = auto();
                }
            }
            let child = styles.len();
            styles.push(leaf);
            children.push(child);
        }
        let nested = styles.len();
        styles.push(Style {
            size: Size {
                width: length(8.5),
                height: length(11.25),
            },
            flex_shrink: 0.0,
            ..Style::default()
        });
        if case >= 640 {
            match case % 4 {
                0 => styles[0].flex_wrap = FlexWrap::Wrap,
                1 => styles[children[0]].position = Position::Absolute,
                2 => styles[children[0]].align_self = Some(AlignItems::BASELINE),
                _ => styles[children[0]].aspect_ratio = Some(2.0),
            }
        }
        let make_store = |force_full_flex| -> Result<_, Error> {
            let mut store = TestStore::default();
            store.arena.force_full_flex = force_full_flex;
            let ids: Vec<_> = styles
                .iter()
                .enumerate()
                .map(|(index, style)| store.new_node(Rc::new(style.clone()), index % 3 == 0))
                .collect();
            let root_children: Vec<_> = children.iter().map(|&index| ids[index]).collect();
            store.set_children(ids[0], &root_children)?;
            store.set_children(ids[children[0]], &[ids[nested]])?;
            store.arena.begin_layout();
            store.arena.compute_layout_with_measure(
                &store.nodes,
                ids[0],
                Size::MAX_CONTENT,
                |input, context, style, _, _| {
                    taffy::compute_leaf_layout(
                        input,
                        style,
                        |_, _| 0.0,
                        |known, _| Size {
                            width: known
                                .width
                                .unwrap_or(if context.is_some() { 7.5 } else { 0.0 }),
                            height: known.height.unwrap_or(if context.is_some() {
                                9.25
                            } else {
                                0.0
                            }),
                        },
                    )
                },
            );
            Ok((store, ids))
        };
        let (fast, ids) = make_store(false)?;
        let (full, full_ids) = make_store(true)?;
        if case < 640 {
            eligible += usize::from(fast.arena.linear_flex_root);
        } else {
            assert!(!fast.arena.linear_flex_root, "case {case} must use Taffy");
        }
        for (&id, &full_id) in ids.iter().zip(&full_ids) {
            let (actual_unrounded, actual_rounded) = fast.layout_of(id);
            let (expected_unrounded, expected_rounded) = full.layout_of(full_id);
            assert_eq!(
                actual_unrounded, expected_unrounded,
                "case {case}, node {id:?}"
            );
            let geometry = |layout: &Layout| {
                [
                    layout.location.x.to_bits(),
                    layout.location.y.to_bits(),
                    layout.size.width.to_bits(),
                    layout.size.height.to_bits(),
                ]
            };
            assert_eq!(
                geometry(actual_rounded),
                geometry(expected_rounded),
                "case {case}, node {id:?}"
            );
        }
    }
    assert!(
        eligible >= 500,
        "only {eligible} trees reached the linear solver"
    );
    Ok(())
}

fn layout_bits(layout: &Layout) -> [u32; 22] {
    let overflow = layout.scrollable_overflow_rect.rect();
    [
        layout.location.x,
        layout.location.y,
        layout.size.width,
        layout.size.height,
        layout.padding.left,
        layout.padding.right,
        layout.padding.top,
        layout.padding.bottom,
        layout.border.left,
        layout.border.right,
        layout.border.top,
        layout.border.bottom,
        layout.margin.left,
        layout.margin.right,
        layout.margin.top,
        layout.margin.bottom,
        overflow.left,
        overflow.right,
        overflow.top,
        overflow.bottom,
        layout.scrollbar_size.width,
        layout.scrollbar_size.height,
    ]
    .map(f32::to_bits)
}

#[test]
fn linear_flex_auto_sizes_match_taffy_bit_for_bit() -> Result<(), Error> {
    use super::super::Tree;
    use crate::text::MonoShaper;

    let mut seed = 0x0e28_76ed_u32;
    let mut next = |limit| {
        seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        (seed >> 12) % limit
    };
    let points = |value| f32::from(u16::try_from(value).unwrap_or_default());
    let align = [
        AlignItems::STRETCH,
        AlignItems::START,
        AlignItems::CENTER,
        AlignItems::END,
    ];
    let justify = [
        JustifyContent::START,
        JustifyContent::END,
        JustifyContent::CENTER,
        JustifyContent::SPACE_AROUND,
        JustifyContent::SPACE_BETWEEN,
        JustifyContent::SPACE_EVENLY,
    ];
    let zero = Size {
        width: length(0.0),
        height: length(0.0),
    };
    let (mut fast_rows, mut fast_columns, mut nested_passes, mut fallbacks) = (0, 0, 0, 0);
    for case in 0..2048 {
        let row = case % 2 == 0;
        let unit = if case % 3 == 0 { 0.1 } else { 0.25 };
        let root = Style {
            flex_direction: if row {
                FlexDirection::Row
            } else {
                FlexDirection::Column
            },
            size: Size {
                width: length(130.0 + points(next(190)) * unit),
                height: if case % 5 == 0 {
                    length(104.0 + points(next(30)) * unit)
                } else {
                    auto()
                },
            },
            gap: Size {
                width: length(points(next(13)) * unit),
                height: length(points(next(11)) * unit),
            },
            padding: Rect::length(points(next(7)) * unit),
            border: Rect::length(points(next(5)) * unit),
            align_items: align[case / 8 % align.len()],
            justify_content: justify[case / 2 % justify.len()],
            box_sizing: if case % 4 == 0 {
                BoxSizing::ContentBox
            } else {
                BoxSizing::BorderBox
            },
            ..Style::default()
        };
        let nested = Style {
            flex_direction: FlexDirection::Column,
            padding: Rect::length(points(next(7)) * unit),
            border: Rect::length(points(next(5)) * unit),
            margin: Rect::length(points(next(5)) * unit),
            gap: Size {
                width: length(0.0),
                height: length(points(next(9)) * unit),
            },
            flex_grow: if row { points(next(3)) } else { 0.0 },
            flex_shrink: 0.0,
            align_items: align[case / 11 % align.len()],
            justify_content: justify[case / 19 % justify.len()],
            min_size: if case % 7 == 0 { Size::auto() } else { zero },
            ..Style::default()
        };
        let mut styles = vec![(None, root, None), (Some(0), nested, None)];
        for index in 0..(1 + next(4)) {
            let leaf = Style {
                size: Size {
                    width: if next(3) == 0 {
                        length(55.0 + points(next(40)) * unit)
                    } else {
                        auto()
                    },
                    height: if next(4) == 0 {
                        length(12.0 + points(next(30)) * unit)
                    } else {
                        auto()
                    },
                },
                padding: Rect::length(points(next(7)) * unit),
                border: Rect::length(points(next(3)) * unit),
                margin: Rect::length(points(next(5)) * unit),
                flex_shrink: 0.0,
                min_size: if next(3) == 0 { Size::auto() } else { zero },
                ..Style::default()
            };
            let text = [
                "A",
                "A wider title",
                "Line one\nLine two",
                "abcdefghijklmnop",
            ][(case + usize::try_from(index).unwrap_or_default()) % 4];
            styles.push((Some(1), leaf, Some(text)));
        }
        if case % 7 != 0 {
            let sibling = Style {
                size: Size {
                    width: if row && case % 3 == 0 {
                        percent(0.18)
                    } else {
                        length(18.0)
                    },
                    height: if !row && case % 5 == 0 {
                        percent(0.12)
                    } else {
                        length(14.0)
                    },
                },
                flex_grow: points(next(3)),
                flex_shrink: 0.0,
                min_size: zero,
                ..Style::default()
            };
            styles.push((Some(0), sibling, None));
            styles.push((
                Some(0),
                Style {
                    size: Size {
                        width: length(21.0),
                        height: length(19.0),
                    },
                    flex_shrink: 0.0,
                    min_size: zero,
                    ..Style::default()
                },
                None,
            ));
        }
        let unsupported = case % 16 == 15;
        if unsupported {
            match case / 16 % 4 {
                0 => styles[0].1.flex_wrap = FlexWrap::Wrap,
                1 => styles[1].1.margin.left = auto(),
                2 => styles[1].1.align_self = Some(AlignItems::BASELINE),
                _ => styles[1].1.aspect_ratio = Some(1.5),
            }
        }

        let layout = |force_full_flex| -> Result<_, Error> {
            let mut tree = Tree::new(MonoShaper::default());
            tree.layout.arena.force_full_flex = force_full_flex;
            tree.set_viewport(0.0, 0.0, 220.0, 170.0)?;
            let mut ids = Vec::new();
            for (parent, style, text) in &styles {
                let id = if let Some(text) = text {
                    let id = tree.text(*text, 13.0, [0, 0, 0, 255])?;
                    tree.write_style(id, style.clone())?;
                    id
                } else {
                    tree.container(Kind::View, style.clone())?
                };
                if let Some(parent) = parent {
                    tree.add_child(ids[*parent], id)?;
                }
                ids.push(id);
            }
            tree.layout()?;
            Ok((tree, ids))
        };
        let (fast, ids) = layout(false)?;
        let (full, full_ids) = layout(true)?;
        if unsupported {
            assert!(
                !fast.layout.arena.linear_flex_root,
                "unsupported case {case}"
            );
            fallbacks += 1;
        } else if fast.layout.arena.linear_flex_root {
            if row {
                fast_rows += 1;
            } else {
                fast_columns += 1;
            }
            nested_passes += fast.layout.arena.linear_flex_layouts - 1;
        }
        for (index, (&id, &full_id)) in ids.iter().zip(&full_ids).enumerate() {
            let a_idx = fast.store.nodes.idx(id)?;
            let e_idx = full.store.nodes.idx(full_id)?;
            assert!(fast.layout.arena.is_occupied(a_idx));
            assert!(full.layout.arena.is_occupied(e_idx));
            for (actual, expected) in [
                (
                    &fast.layout.arena.unrounded[a_idx.slot()],
                    &full.layout.arena.unrounded[e_idx.slot()],
                ),
                (
                    &fast.layout.arena.rounded[a_idx.slot()],
                    &full.layout.arena.rounded[e_idx.slot()],
                ),
            ] {
                assert_eq!(
                    actual, expected,
                    "case {case}, node {index}, styles {styles:#?}"
                );
                assert_eq!(
                    layout_bits(actual),
                    layout_bits(expected),
                    "case {case}, node {index}"
                );
            }
            assert_eq!(
                fast.rect(id)?,
                full.rect(full_id)?,
                "case {case}, node {index}"
            );
        }
    }
    println!(
        "auto flex cases: {fast_rows} fast rows, {fast_columns} fast columns, {nested_passes} nested fast layouts, {fallbacks} explicit fallbacks"
    );
    assert!(fast_rows + fast_columns >= 1_000);
    assert!(fast_rows >= 400 && fast_columns >= 400 && nested_passes >= 1_000);
    Ok(())
}

#[test]
fn independent_cell_invalidations_do_not_dirty_the_main_root() -> Result<(), Error> {
    let mut store = TestStore::default();
    let cell = store.new_node(Rc::new(Style::default()), false);
    let leaf = store.new_node(Rc::new(Style::default()), false);
    store.arena.set_independent_root(&mut store.nodes, cell);
    store.set_children(cell, &[leaf])?;
    assert_eq!(
        std::mem::take(&mut store.arena.dirty_roots),
        FxHashSet::from_iter([cell])
    );

    store.arena.invalidate_node(&store.nodes, leaf, "text");
    assert!(store.arena.root_dirty.is_none());
    assert!(store.arena.is_cell_dirty(cell));
    store.arena.dirty_roots.clear();
    store.arena.dirty_root(&store.nodes, leaf, "test");
    assert!(store.arena.root_dirty.is_none());
    assert!(store.arena.is_cell_dirty(cell));

    store.remove(cell);
    assert!(!store.arena.has_dirty_roots());
    Ok(())
}

fn measure(
    input: LayoutInput,
    _: Option<usize>,
    style: &Style,
    _: bool,
    _: &[InlineBoxKey],
) -> LayoutOutput {
    taffy::compute_leaf_layout(
        input,
        style,
        |_, _| 0.,
        |_, _| Size {
            width: 20.,
            height: 10.,
        },
    )
}

#[test]
fn repeated_root_layout_does_not_duplicate_fixed_children_and_reuses_removed_slots()
-> Result<(), Error> {
    let mut store = TestStore::default();
    let root = store.new_node(Rc::new(Style::default()), false);
    let wrapper = store.new_node(Rc::new(Style::default()), false);
    let fixed_style = Rc::new(Style {
        position: Position::Fixed,
        size: Size {
            width: Dimension::length(20.),
            height: Dimension::length(10.),
        },
        ..Style::default()
    });
    let fixed = store.new_node(Rc::clone(&fixed_style), false);
    store.set_children(root, &[wrapper])?;
    store.set_children(wrapper, &[fixed])?;
    let available = Size {
        width: AvailableSpace::Definite(200.),
        height: AvailableSpace::Definite(100.),
    };
    for _ in 0..5 {
        store
            .arena
            .compute_layout_with_measure(&store.nodes, root, available, measure);
        assert_eq!(store.arena.hoisted[&root].as_slice(), [fixed]);
        assert_eq!(store.arena.containing.len(), 1);
    }
    store.remove(fixed);
    assert_eq!(store.arena.containing.len(), 0);
    assert!(!store.arena.hoisted.contains_key(&root));
    assert!(!store.arena.can_relayout(&store.nodes, fixed));
    store.arena.release_slot(fixed);
    store.nodes.clear_slot(fixed);
    let reused = store.new_node(fixed_style, false);
    assert!(!store.arena.can_relayout(&store.nodes, reused));
    store.set_children(wrapper, &[reused])?;
    store
        .arena
        .compute_layout_with_measure(&store.nodes, root, available, measure);
    assert_eq!(store.arena.hoisted[&root].as_slice(), [reused]);
    assert_eq!(store.arena.containing.len(), 1);
    Ok(())
}

#[test]
fn cache_keys_ignore_unused_parent_height_but_preserve_input_for_replay() -> Result<(), Error> {
    let mut store = TestStore::default();
    let root = store.new_node(Rc::new(Style::default()), false);
    let leaf = store.new_node(Rc::new(Style::default()), true);
    store.set_children(root, &[leaf])?;
    let mut calls = 0;
    let mut counted = |input, id, style: &Style, baseline, inline: &[InlineBoxKey]| {
        calls += 1;
        measure(input, id, style, baseline, inline)
    };
    let mut view = View::new(
        &store.nodes,
        &mut store.arena,
        &mut counted,
        false,
        Some(root),
    );
    for height in [100., 200.] {
        let input = LayoutInput {
            parent_size: Size {
                width: Some(100.),
                height: Some(height),
            },
            run_mode: RunMode::PerformLayout,
            ..LayoutInput::HIDDEN
        };
        view.compute_child_layout(leaf.to_taffy(), input);
        assert_eq!(
            view.arena.queries.get(&leaf).and_then(|q| q.latest_layout),
            Some(input)
        );
    }
    assert_eq!(view.arena.take_cache_counts(), (1, 1));
    assert_eq!(calls, 1);
    Ok(())
}

#[test]
fn changes_to_hoisted_children_invalidate_the_containing_block() -> Result<(), Error> {
    for position in [Position::Absolute, Position::Fixed] {
        let mut store = TestStore::default();
        let root = store.new_node(
            Rc::new(Style {
                position: Position::Relative,
                ..Style::default()
            }),
            false,
        );
        let wrapper = store.new_node(
            Rc::new(Style {
                position: if position == Position::Absolute {
                    Position::Static
                } else {
                    Position::Relative
                },
                size: Size {
                    width: Dimension::length(80.),
                    height: Dimension::length(60.),
                },
                ..Style::default()
            }),
            false,
        );
        let mut item_style = Style {
            position,
            size: Size {
                width: Dimension::length(20.),
                height: Dimension::length(10.),
            },
            ..Style::default()
        };
        let item = store.new_node(Rc::new(item_style.clone()), false);
        store.set_children(root, &[wrapper])?;
        store.set_children(wrapper, &[item])?;
        let available = Size {
            width: AvailableSpace::Definite(200.),
            height: AvailableSpace::Definite(100.),
        };
        store
            .arena
            .compute_layout_with_measure(&store.nodes, root, available, measure);
        assert_eq!(
            store.arena.containing.get(&item).copied(),
            Some(root),
            "{position:?}"
        );
        store.arena.root_dirty = None;
        item_style.inset.left = LengthPercentageAuto::length(35.);
        store.set_style(item, Rc::new(item_style.clone()));
        assert!(store.arena.root_dirty.is_some(), "{position:?}");
        assert!(!store.arena.can_relayout(&store.nodes, item));
        store
            .arena
            .compute_layout_with_measure(&store.nodes, root, available, measure);
        assert_eq!(store.arena.layout(item)?.location.x, 35.);
        item_style.display = Display::None;
        store.set_style(item, Rc::new(item_style));
        assert_eq!(store.arena.containing.get(&item).copied(), None);
        assert_eq!(store.arena.containing.len(), 0);
    }
    Ok(())
}
