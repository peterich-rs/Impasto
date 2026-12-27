//! Tree-level integration tests verifying `SkiaShaper` cross-width reuse,
//! `PendingParagraph` handoff, and multi-cell cache behavior.

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;

use impasto_engine::scene::{PaintBounds, ShapedParagraph, TextAlign, TextOverflow, TextStyle};
use impasto_engine::text::{Shaper as _, metrics_key};
use impasto_engine::tree::{AxisSize, Tree};

use impasto_engine::raster::{DEFAULT_SANS_FONT, FontLibrary, SkiaShaper};

fn test_shaper() -> SkiaShaper {
    let fonts = FontLibrary::new();
    let mut shaper = SkiaShaper::new(fonts);
    assert!(shaper.register_shared("Sans", Arc::from(DEFAULT_SANS_FONT)));
    shaper
}

fn build_text_tree(
    content: &str,
    width: f32,
    align: TextAlign,
    rtl: bool,
    soft_wrap: bool,
    max_lines: Option<u32>,
    overflow: TextOverflow,
) -> Result<(Tree, impasto_engine::NodeId, impasto_engine::NodeId), impasto_engine::Error> {
    let mut tree = Tree::new(test_shaper());
    tree.set_viewport(0.0, 0.0, 400.0, 200.0)?;
    let container = tree.column(0.0)?;
    tree.set_size_axis(container, 0, AxisSize::Points(width))?;
    let text = tree.text(content, 16.0, [255, 255, 255, 255])?;
    tree.set_text_align(text, align)?;
    tree.set_text_direction(text, rtl)?;
    tree.set_soft_wrap(text, soft_wrap)?;
    tree.set_max_lines(text, max_lines)?;
    tree.set_overflow(text, overflow)?;
    tree.add_child(container, text)?;
    tree.layout()?;
    Ok((tree, container, text))
}

fn first_shaped(tree: &mut Tree) -> Result<Arc<ShapedParagraph>, impasto_engine::Error> {
    let list = tree.record()?;
    let found = list.commands.iter().find_map(|cmd| match cmd {
        impasto_engine::scene::Command::Text { shaped, .. } => shaped.clone(),
        _ => None,
    });
    assert!(found.is_some(), "expected a shaped text command");
    Ok(found.unwrap_or_else(|| {
        Arc::new(ShapedParagraph {
            id: ShapedParagraph::next_id(),
            size: [0.0, 0.0],
            ink_bounds: PaintBounds::Empty,
            runs: Box::new([]),
            decorations: Box::new([]),
        })
    }))
}

fn glyph_coords(shaped: &ShapedParagraph) -> Vec<(u16, f32, f32)> {
    shaped
        .runs
        .iter()
        .flat_map(|run| run.glyphs.iter().map(|g| (g.id, g.x, g.y)))
        .collect()
}

#[test]
fn resize_120_to_200_left_center_right_rtl_matches_fresh_tree() -> Result<(), impasto_engine::Error>
{
    for (label, align, rtl) in [
        ("left", TextAlign::Left, false),
        ("center", TextAlign::Center, false),
        ("right", TextAlign::Right, false),
        ("left_rtl", TextAlign::Left, true),
        ("right_rtl", TextAlign::Right, true),
    ] {
        let (mut dynamic, container, _text) = build_text_tree(
            "12345.67",
            120.0,
            align,
            rtl,
            true,
            None,
            TextOverflow::Clip,
        )?;
        let _ = first_shaped(&mut dynamic)?;

        dynamic.set_size_axis(container, 0, AxisSize::Points(200.0))?;
        dynamic.layout()?;
        let dyn_shaped = first_shaped(&mut dynamic)?;

        let (mut fresh, _, _) = build_text_tree(
            "12345.67",
            200.0,
            align,
            rtl,
            true,
            None,
            TextOverflow::Clip,
        )?;
        let fresh_shaped = first_shaped(&mut fresh)?;

        assert_eq!(dyn_shaped.size, fresh_shaped.size, "size mismatch: {label}");
        let dyn_glyphs = glyph_coords(&dyn_shaped);
        let fresh_glyphs = glyph_coords(&fresh_shaped);
        assert_eq!(
            dyn_glyphs.len(),
            fresh_glyphs.len(),
            "glyph count mismatch: {label}"
        );
        for (d, f) in dyn_glyphs.iter().zip(fresh_glyphs.iter()) {
            assert_eq!(d.0, f.0, "glyph id mismatch: {label}");
            assert!(
                (d.1 - f.1).abs() < 1e-3 && (d.2 - f.2).abs() < 1e-3,
                "glyph coord mismatch for {label}: dynamic={d:?} fresh={f:?}"
            );
        }
    }
    Ok(())
}

#[test]
fn narrow_by_0_25pt_below_natural_width_wraps_correctly() -> Result<(), impasto_engine::Error> {
    let mut shaper = test_shaper();
    let key = metrics_key(
        Arc::from("12345.67"),
        Arc::new(TextStyle::default()),
        &[],
        16.0,
        impasto_engine::text::SINGLE_LINE_MAX,
    );
    let natural = shaper.metrics(&key).size.width;
    let narrow = natural - 0.25;

    let (mut dynamic, container, text) = build_text_tree(
        "12345.67",
        natural,
        TextAlign::Left,
        false,
        true,
        None,
        TextOverflow::Clip,
    )?;
    let initial_rect = dynamic.rect(text)?;

    dynamic.set_size_axis(container, 0, AxisSize::Points(narrow))?;
    dynamic.layout()?;
    let dyn_rect = dynamic.rect(text)?;
    let dyn_shaped = first_shaped(&mut dynamic)?;

    let (mut fresh, _, fresh_text) = build_text_tree(
        "12345.67",
        narrow,
        TextAlign::Left,
        false,
        true,
        None,
        TextOverflow::Clip,
    )?;
    let fresh_rect = fresh.rect(fresh_text)?;
    let fresh_shaped = first_shaped(&mut fresh)?;

    assert!(
        dyn_rect.h > initial_rect.h,
        "narrowing from {natural} to {narrow} must wrap: before={} after={}",
        initial_rect.h,
        dyn_rect.h
    );
    assert_eq!(dyn_rect.h, fresh_rect.h);
    assert_eq!(glyph_coords(&dyn_shaped), glyph_coords(&fresh_shaped));
    Ok(())
}

#[test]
fn ellipsis_single_line_widening_reexpands_text() -> Result<(), impasto_engine::Error> {
    let content = "1234567890.12345";
    let (mut dynamic, container, _text) = build_text_tree(
        content,
        60.0,
        TextAlign::Left,
        false,
        true,
        Some(1),
        TextOverflow::Ellipsis,
    )?;
    let narrow_shaped = first_shaped(&mut dynamic)?;

    dynamic.set_size_axis(container, 0, AxisSize::Points(240.0))?;
    dynamic.layout()?;
    let wide_shaped = first_shaped(&mut dynamic)?;

    let (mut fresh, _, _) = build_text_tree(
        content,
        240.0,
        TextAlign::Left,
        false,
        true,
        Some(1),
        TextOverflow::Ellipsis,
    )?;
    let fresh_shaped = first_shaped(&mut fresh)?;

    assert!(
        wide_shaped.size[0] > narrow_shaped.size[0] + 20.0,
        "expected widening to re-expand: narrow={} wide={}",
        narrow_shaped.size[0],
        wide_shaped.size[0]
    );
    assert_eq!(wide_shaped.size, fresh_shaped.size);
    assert_eq!(glyph_coords(&wide_shaped), glyph_coords(&fresh_shaped));
    Ok(())
}

#[test]
fn max_content_probe_does_not_overwrite_committed_definite_width()
-> Result<(), impasto_engine::Error> {
    let mut tree = Tree::new(test_shaper());
    tree.set_viewport(0.0, 0.0, 400.0, 200.0)?;
    let container = tree.column(0.0)?;
    tree.set_size_axis(container, 0, AxisSize::Points(120.0))?;
    let text = tree.text("12345.67", 16.0, [255, 255, 255, 255])?;
    tree.set_text_align(text, TextAlign::Right)?;
    tree.add_child(container, text)?;
    tree.layout()?;
    let before = first_shaped(&mut tree)?;

    // Trigger a parent layout that probes MaxContent without changing the definite 120pt width.
    let sibling = tree.text("x", 16.0, [255, 255, 255, 255])?;
    tree.add_child(container, sibling)?;
    tree.layout()?;
    let after = first_shaped(&mut tree)?;
    let (mut fresh, _, _) = build_text_tree(
        "12345.67",
        120.0,
        TextAlign::Right,
        false,
        true,
        None,
        TextOverflow::Clip,
    )?;
    let fresh_shaped = first_shaped(&mut fresh)?;

    assert_eq!(glyph_coords(&before), glyph_coords(&after));
    assert_eq!(glyph_coords(&after), glyph_coords(&fresh_shaped));
    Ok(())
}

#[test]
fn ticker_200_unique_stream_hits_pending_slot_every_cell() -> Result<(), impasto_engine::Error> {
    let shaper = Rc::new(RefCell::new(test_shaper()));
    let mut tree = Tree::new(Rc::clone(&shaper));
    tree.set_viewport(0.0, 0.0, 640.0, 1200.0)?;
    let root = tree.column(2.0)?;
    tree.set_size(root, 640.0, 1200.0)?;
    let mut cells = Vec::with_capacity(200);
    for r in 0..40 {
        let row = tree.row(4.0)?;
        tree.set_size(row, 620.0, 24.0)?;
        tree.add_child(root, row)?;
        for c in 0..5 {
            let cell = tree.column(0.0)?;
            tree.set_size(cell, 120.0, 24.0)?;
            tree.add_child(row, cell)?;
            let text = tree.text(
                format!("{:08.2}", 10000.0 + (r * 5 + c) as f64),
                16.0,
                [232, 238, 246, 255],
            )?;
            tree.add_child(cell, text)?;
            cells.push(text);
        }
    }
    tree.layout()?;
    tree.record_layers()?;
    let _ = shaper.borrow_mut().take_shape_stats();

    for (i, cell) in cells.iter().enumerate() {
        tree.set_text(*cell, format!("{:08.2}", 20000.0 + i as f64 * 0.01))?;
    }
    tree.layout()?;
    tree.record_layers()?;
    let stats = shaper.borrow_mut().take_shape_stats();
    assert_eq!(stats.built, 200, "{stats:?}");
    assert_eq!(stats.layout_calls, 200, "{stats:?}");
    assert_eq!(stats.freeze_calls, 200, "{stats:?}");
    assert_eq!(stats.pending_paragraph_hits, 200, "{stats:?}");
    assert!(!shaper.borrow().has_pending_paragraphs());
    Ok(())
}

#[test]
fn two_state_toggle_200_distinct_cells_zero_misses() -> Result<(), impasto_engine::Error> {
    let shaper = Rc::new(RefCell::new(test_shaper()));
    let mut tree = Tree::new(Rc::clone(&shaper));
    tree.set_viewport(0.0, 0.0, 640.0, 1200.0)?;
    let root = tree.column(2.0)?;
    tree.set_size(root, 640.0, 1200.0)?;
    let mut cells = Vec::with_capacity(200);
    for r in 0..40 {
        let row = tree.row(4.0)?;
        tree.set_size(row, 620.0, 24.0)?;
        tree.add_child(root, row)?;
        for c in 0..5 {
            let idx = r * 5 + c;
            let cell = tree.column(0.0)?;
            tree.set_size(cell, 120.0, 24.0)?;
            tree.add_child(row, cell)?;
            let text = tree.text(
                format!("{:08.2}", 10000.0 + idx as f64 * 0.13),
                16.0,
                [232, 238, 246, 255],
            )?;
            tree.add_child(cell, text)?;
            cells.push(text);
        }
    }
    tree.layout()?;
    tree.record_layers()?;

    // Warm both distinct per-cell states (400 distinct strings > old 256 half-gen cap).
    for tick in 0..2usize {
        for (idx, cell) in cells.iter().enumerate() {
            let val = 20000.0 + idx as f64 * 1.11 + (tick % 2) as f64 * 0.25;
            tree.set_text(*cell, format!("{val:08.2}"))?;
        }
        tree.layout()?;
        tree.record_layers()?;
    }
    let _ = shaper.borrow_mut().take_shape_stats();

    for tick in 2..6usize {
        for (idx, cell) in cells.iter().enumerate() {
            let val = 20000.0 + idx as f64 * 1.11 + (tick % 2) as f64 * 0.25;
            tree.set_text(*cell, format!("{val:08.2}"))?;
        }
        tree.layout()?;
        tree.record_layers()?;
    }
    let stats = shaper.borrow_mut().take_shape_stats();
    assert_eq!(stats.built, 0, "{stats:?}");
    assert_eq!(stats.measure_miss, 0, "{stats:?}");
    assert_eq!(stats.paint_miss, 0, "{stats:?}");
    assert_eq!(stats.evicted, 0, "{stats:?}");
    Ok(())
}
