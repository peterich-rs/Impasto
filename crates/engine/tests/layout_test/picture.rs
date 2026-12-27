use super::*;

#[test]
fn collapsed_clip_records_no_text() -> Result<(), impasto_engine::Error> {
    let mut tree = Tree::new(MonoShaper::default());
    tree.set_viewport(0.0, 0.0, 360.0, 640.0)?;
    let page = tree.column(0.0)?;
    tree.set_max_size(page, 360.0, 640.0)?;
    let clip = tree.clip(0.0)?;
    tree.set_min_size(clip, 0.0, 0.0)?;
    tree.set_max_size(clip, 0.0, 0.0)?;
    let text = tree.text("Reset the paper account", 14.0, [0, 0, 0, 255])?;
    tree.add_child(clip, text)?;
    tree.add_child(page, clip)?;
    tree.layout()?;
    let list = tree.record()?;
    let texts: Vec<String> = impasto_engine::text::test_support::texts(&list);
    assert!(
        texts.is_empty(),
        "collapsed text {texts:?} box {:?}",
        tree.rect(text)
    );
    Ok(())
}

#[test]
fn recorded_text_uses_the_ancestor_origin() -> Result<(), impasto_engine::Error> {
    let mut tree = Tree::new(MonoShaper::default());
    let pad = tree.padding(8.0)?;
    let text = tree.text("Hi", 16.0, [1, 2, 3, 4])?;
    tree.add_child(pad, text)?;
    tree.layout()?;
    let list = tree.record()?;
    let Some(impasto_engine::scene::Command::Text {
        x,
        y,
        shaped,
        color,
        ..
    }) = list.commands.first()
    else {
        panic!("text first: {:?}", list.commands);
    };
    assert_eq!((*x, *y), (8.0, 8.0));
    assert_eq!(impasto_engine::text::test_support::texts(&list), ["Hi"]);
    assert_eq!(*color, [1, 2, 3, 4]);
    // The frozen glyphs carry the scaled font size and the committed width.
    let shaped = shaped.as_deref().expect("glyphs");
    assert_eq!(shaped.runs[0].font_size, 16.0);
    assert!(shaped.size[0] >= 16.0, "{:?}", shaped.size);
    Ok(())
}

#[test]
fn decorated_paints_the_box_around_its_child() -> Result<(), impasto_engine::Error> {
    let mut tree = Tree::new(MonoShaper::default());
    let background = tree.decorated([9, 8, 7, 6], 0.0)?;
    let text = tree.text("Hi", 16.0, [1, 2, 3, 4])?;
    tree.add_child(background, text)?;
    tree.layout()?;
    let list = tree.record()?;
    assert!(matches!(
        list.commands.first(),
        Some(impasto_engine::scene::Command::Rect { w, h, color, corner_radius, .. })
            if *w == 16.0 && *h == 16.0 && *color == [9, 8, 7, 6] && *corner_radius == 0.0
    ));
    Ok(())
}

#[test]
fn remove_detaches_the_subtree_from_record_and_hit() -> Result<(), impasto_engine::Error> {
    let mut tree = Tree::new(MonoShaper::default());
    let column = tree.column(0.0)?;
    let keep = tree.text("Keep", 16.0, [0, 0, 0, 255])?;
    let region = tree.pointer_region()?;
    let label = tree.text("-", 16.0, [0, 0, 0, 255])?;
    tree.add_child(region, label)?;
    tree.add_child(column, keep)?;
    tree.add_child(column, region)?;
    tree.layout()?;
    let spot_x = tree.rect(label)?.x + 1.0;
    let spot_y = tree.rect(label)?.y + 1.0;
    assert!(texts(&mut tree)?.contains(&"-".to_string()));
    tree.remove(column, region)?;
    assert!(matches!(
        tree.record(),
        Err(impasto_engine::Error::LayoutRequired)
    ));
    tree.layout()?;
    assert!(!texts(&mut tree)?.contains(&"-".to_string()));
    assert!(tree.pointer(event(Phase::Down, spot_x, spot_y)).is_empty());
    tree.layout()?;
    assert!(tree.pointer(event(Phase::Down, spot_x, spot_y)).is_empty());
    assert!(tree.pointer(event(Phase::Up, spot_x, spot_y)).is_empty());
    assert!(matches!(
        tree.remove(region, keep),
        Err(impasto_engine::Error::NotAChild)
    ));
    Ok(())
}

#[test]
fn empty_text_is_omitted_from_the_draw_list() -> Result<(), impasto_engine::Error> {
    let mut tree = Tree::new(MonoShaper::default());
    let text = tree.text("", 16.0, [0, 0, 0, 255])?;
    tree.layout()?;
    assert!(tree.record()?.commands.is_empty());
    tree.set_text(text, "Hi")?;
    tree.layout()?;
    assert_eq!(texts(&mut tree)?, vec!["Hi".to_string()]);
    Ok(())
}

#[test]
fn decorated_records_its_corner_radius() -> Result<(), impasto_engine::Error> {
    let mut tree = Tree::new(MonoShaper::default());
    let background = tree.decorated([1, 2, 3, 4], 6.0)?;
    let child = tree.sized(40.0, 20.0)?;
    tree.add_child(background, child)?;
    tree.layout()?;
    assert!(matches!(
        tree.record()?.commands.first(),
        Some(impasto_engine::scene::Command::Rect { corner_radius, .. }) if *corner_radius == 6.0
    ));
    Ok(())
}

#[test]
fn transparent_image_demands_decode_until_paint_culled() -> Result<(), impasto_engine::Error> {
    use impasto_engine::style::{StylePatch, StyleValue::Number};
    let mut tree = Tree::new(MonoShaper::default());
    let root = tree.sized(100.0, 100.0)?;
    let image = tree.image("asset:fade", 10.0, 12.0)?;
    tree.add_child(root, image)?;
    let patch = StylePatch::parse([
        ("width", Number(10.0)),
        ("height", Number(12.0)),
        ("opacity", Number(0.0)),
    ])?;
    tree.set_inline_style(image, Some(patch))?;
    tree.layout()?;
    assert!(
        !tree
            .record()?
            .commands
            .iter()
            .any(|command| matches!(command, impasto_engine::scene::Command::Image { .. }))
    );
    let source = std::sync::Arc::<str>::from("asset:fade");
    assert_eq!(
        tree.layer_tree().image_requirements(),
        vec![(std::sync::Arc::clone(&source), false)]
    );
    assert_eq!(
        tree.layer_tree().image_decode_extents().get(&source),
        Some(&[10.0, 12.0])
    );
    tree.set_cull_paint(image, true)?;
    tree.record_layers()?;
    assert!(tree.layer_tree().image_requirements().is_empty());
    Ok(())
}

#[test]
fn clip_wraps_an_image_and_nested_clips_stay_balanced() -> Result<(), impasto_engine::Error> {
    let mut tree = Tree::new(MonoShaper::default());
    let clip = tree.clip(4.0)?;
    let image = tree.image("asset:logo", 10.0, 12.0)?;
    tree.add_child(clip, image)?;
    tree.layout()?;
    assert!(matches!(
        tree.record()?.commands.as_slice(),
        [
            impasto_engine::scene::Command::PushClip {
                corner_radius,
                w,
                h,
                ..
            },
            impasto_engine::scene::Command::Image { source, .. },
            impasto_engine::scene::Command::Pop,
        ] if *corner_radius == 4.0 && *w == 10.0 && *h == 12.0 && source.as_ref() == "asset:logo"
    ));

    let mut tree = Tree::new(MonoShaper::default());
    let outer = tree.clip(3.0)?;
    let inner = tree.clip(1.0)?;
    let text = tree.text("Hi", 16.0, [0, 0, 0, 255])?;
    tree.add_child(outer, inner)?;
    tree.add_child(inner, text)?;
    tree.layout()?;
    let list = tree.record()?;
    assert!(matches!(
        list.commands.as_slice(),
        [
            impasto_engine::scene::Command::PushClip { corner_radius: outer_radius, .. },
            impasto_engine::scene::Command::PushClip { corner_radius: inner_radius, .. },
            impasto_engine::scene::Command::Text { .. },
            impasto_engine::scene::Command::Pop,
            impasto_engine::scene::Command::Pop,
        ] if *outer_radius == 3.0 && *inner_radius == 1.0
    ));
    assert_eq!(impasto_engine::text::test_support::texts(&list), ["Hi"]);
    Ok(())
}

#[test]
fn opacity_wraps_text() -> Result<(), impasto_engine::Error> {
    let mut tree = Tree::new(MonoShaper::default());
    let fade = tree.opacity(128)?;
    let text = tree.text("Hi", 16.0, [1, 2, 3, 4])?;
    tree.add_child(fade, text)?;
    tree.layout()?;
    let list = tree.record()?;
    assert!(matches!(
        list.commands.as_slice(),
        [
            impasto_engine::scene::Command::PushOpacity { alpha, .. },
            impasto_engine::scene::Command::Text { .. },
            impasto_engine::scene::Command::Pop,
        ] if *alpha == 128
    ));
    assert_eq!(impasto_engine::text::test_support::texts(&list), ["Hi"]);
    Ok(())
}

#[test]
fn non_finite_gap_does_not_mark_the_tree() -> Result<(), impasto_engine::Error> {
    let mut tree = Tree::new(MonoShaper::default());
    let column = tree.column(0.0)?;
    tree.layout()?;
    assert!(matches!(
        tree.set_gap(column, f32::NAN),
        Err(impasto_engine::Error::BadNumber)
    ));
    assert!(!tree.is_dirty());
    Ok(())
}

#[test]
fn text_scale_multiplies_measurement_and_the_recorded_size() -> Result<(), impasto_engine::Error> {
    let mut tree = Tree::new(MonoShaper::default());
    let text = tree.text("Hi", 16.0, [0, 0, 0, 255])?;
    tree.layout()?;
    let logical = tree.rect(text)?.w;
    tree.set_text_scale(2.0)?;
    tree.layout()?;
    assert!((tree.rect(text)?.w - logical * 2.0).abs() < 0.01);
    let list = tree.record()?;
    let size = list.commands.iter().find_map(|command| match command {
        impasto_engine::scene::Command::Text { shaped, .. } => shaped
            .as_ref()
            .and_then(|shaped| shaped.runs.first())
            .map(|run| run.font_size),
        _ => None,
    });
    assert_eq!(size, Some(32.0));
    Ok(())
}

#[test]
fn text_scale_grows_the_ancestor_boxes_of_the_button() -> Result<(), impasto_engine::Error> {
    let mut tree = Tree::new(MonoShaper::default());
    tree.set_viewport(0.0, 0.0, 360.0, 640.0)?;
    let root = tree.column(16.0)?;
    tree.set_fill(root)?;
    let pointer = tree.pointer_region()?;
    let decorated = tree.decorated([9, 9, 9, 255], 999.0)?;
    let pad = tree.padding(16.0)?;
    let row = tree.row(4.0)?;
    let text = tree.text("微任务改字", 14.0, [0, 0, 0, 255])?;
    tree.add_child(row, text)?;
    tree.add_child(pad, row)?;
    tree.add_child(decorated, pad)?;
    tree.add_child(pointer, decorated)?;
    tree.add_child(root, pointer)?;
    tree.set_min_size(decorated, 0.0, 44.0)?;
    tree.layout()?;
    let before = tree.rect(decorated)?;
    assert_eq!((before.w, before.h), (67.0, 46.0));
    tree.set_text_scale(2.0)?;
    tree.layout()?;
    let after = tree.rect(decorated)?;
    // The wrapper boxes grow with the scaled label. An orphan subtree must not
    // become a relayout boundary, or Taffy's new sizes never reach the ancestors.
    assert_eq!((after.w, after.h), (102.0, 60.0));
    let text_rect = tree.rect(text)?;
    assert_eq!((text_rect.w, text_rect.h), (70.0, 28.0));
    Ok(())
}

#[test]
fn transform_wraps_children_and_hit_uses_the_inverse() -> Result<(), impasto_engine::Error> {
    let mut tree = Tree::new(MonoShaper::default());
    let clip = tree.clip(0.0)?;
    let shifted = tree.transform()?;
    let text = tree.text("Hi", 16.0, [1, 2, 3, 4])?;
    tree.add_child(shifted, text)?;
    tree.add_child(clip, shifted)?;
    tree.layout()?;
    let before = tree.rect(text)?;
    tree.set_transform(shifted, 40.0, 0.0, 0.0, 2.0)?;
    assert!(tree.needs_paint());
    assert!(!tree.needs_layout());
    assert_eq!(tree.rect(text)?, before);
    let list = tree.record()?;
    assert!(matches!(
        list.commands.as_slice(),
        [
            impasto_engine::scene::Command::PushClip { .. },
            impasto_engine::scene::Command::PushTransform {
                translate_x,
                translate_y,
                rotate_rad,
                scale_x,
                scale_y,
            },
            impasto_engine::scene::Command::Text { x, y, .. },
            impasto_engine::scene::Command::Pop,
            impasto_engine::scene::Command::Pop,
        ] if *translate_x == 40.0
            && *translate_y == 0.0
            && *rotate_rad == 0.0
            && *scale_x == 2.0
            && *scale_y == 2.0
            && *x == before.x
            && *y == before.y
    ));
    assert_eq!(
        impasto_engine::text::test_support::texts(&tree.record()?),
        ["Hi"]
    );
    assert!(tree.set_transform(text, 0.0, 0.0, 0.0, 1.0).is_ok());

    let mut tree = Tree::new(MonoShaper::default());
    let shifted = tree.transform()?;
    let region = tree.pointer_region()?;
    let target = tree.sized(16.0, 16.0)?;
    tree.add_child(region, target)?;
    tree.add_child(shifted, region)?;
    tree.set_transform(shifted, 40.0, 0.0, 0.0, 2.0)?;
    tree.layout()?;
    let spot = tree.rect(target)?;
    let visual_x = spot.x * 2.0 + 40.0;
    let visual_y = spot.y * 2.0;
    assert!(
        tree.pointer(event(Phase::Down, spot.x + 1.0, spot.y + 1.0))
            .is_empty(),
        "the untransformed layout point is not the painted point"
    );
    assert_eq!(
        tree.pointer(event(Phase::Down, visual_x + 1.0, visual_y + 1.0)),
        vec![Gesture::Press(region)]
    );
    Ok(())
}

#[test]
fn non_finite_margin_does_not_mark_the_tree() -> Result<(), impasto_engine::Error> {
    let mut tree = Tree::new(MonoShaper::default());
    let column = tree.column(0.0)?;
    tree.layout()?;
    assert!(matches!(
        tree.set_margin(column, Edges::all(f32::NAN)),
        Err(impasto_engine::Error::BadNumber)
    ));
    assert!(!tree.is_dirty());
    assert!(matches!(
        tree.set_shrink(column, -1.0),
        Err(impasto_engine::Error::BadNumber)
    ));
    assert!(!tree.is_dirty());
    assert!(matches!(
        tree.set_viewport(f32::NAN, 0.0, 10.0, 10.0),
        Err(impasto_engine::Error::BadNumber)
    ));
    assert!(!tree.is_dirty());
    Ok(())
}

#[test]
fn a_rounded_clip_misses_its_corner() -> Result<(), impasto_engine::Error> {
    let mut tree = Tree::new(MonoShaper::default());
    let clip = tree.clip(8.0)?;
    let region = tree.pointer_region()?;
    let child = tree.sized(20.0, 20.0)?;
    tree.add_child(region, child)?;
    tree.add_child(clip, region)?;
    tree.layout()?;
    assert!(
        tree.pointer(event(Phase::Down, 1.0, 1.0)).is_empty(),
        "the corner outside the radius is clipped"
    );
    assert_eq!(
        tree.pointer(event(Phase::Down, 10.0, 10.0)),
        vec![Gesture::Press(region)]
    );
    Ok(())
}

#[test]
fn discard_drops_the_picture_cache() -> Result<(), impasto_engine::Error> {
    let mut tree = Tree::new(MonoShaper::default());
    tree.set_viewport(0.0, 0.0, 40.0, 40.0)?;
    let scroll = tree.scroll()?;
    tree.set_max_size(scroll, 40.0, 40.0)?;
    let text = tree.text("row", 16.0, [0, 0, 0, 255])?;
    tree.add_child(scroll, text)?;
    tree.layout()?;
    let _ = tree.record()?;
    assert!(tree.picture_cache_len() > 0);
    tree.remove(scroll, text)?;
    assert!(tree.picture_cache_len() > 0);
    tree.discard(text)?;
    tree.discard(scroll)?;
    assert_eq!(tree.picture_cache_len(), 0);
    Ok(())
}

#[test]
fn a_wrapped_tab_stays_inside_the_viewport() -> Result<(), impasto_engine::Error> {
    let mut tree = Tree::new(MonoShaper::default());
    tree.set_viewport(0.0, 0.0, 200.0, 400.0)?;
    let column = tree.column(8.0)?;
    tree.set_fill(column)?;
    let row = tree.row(8.0)?;
    tree.set_axis_size(row, AxisSize::Fraction(1.0), AxisSize::Auto)?;
    tree.set_wrap(row, true)?;
    let mut buttons = Vec::new();
    for _ in 0..3 {
        let button = tree.pointer_region()?;
        tree.set_min_size(button, 80.0, 44.0)?;
        tree.add_child(row, button)?;
        buttons.push(button);
    }
    tree.add_child(column, row)?;
    tree.layout()?;
    let list = buttons[2];
    let list_box = tree.rect(list)?;
    assert!(
        list_box.x >= 0.0 && list_box.x + list_box.w <= 200.5 && list_box.y >= 44.0,
        "third tab should wrap onto the next line: {list_box:?}"
    );
    let hit = tree.pointer(event(
        Phase::Down,
        list_box.x + list_box.w * 0.5,
        list_box.y + list_box.h * 0.5,
    ));
    assert!(
        hit.iter()
            .any(|gesture| matches!(gesture, Gesture::Press(id) if *id == list)),
        "wrapped tab was not hit: {hit:?} {list_box:?}"
    );
    Ok(())
}

#[test]
fn flat_and_layer_trees_agree() -> Result<(), impasto_engine::Error> {
    let mut tree = Tree::new(MonoShaper::default());
    tree.set_viewport(0.0, 0.0, 200.0, 200.0)?;
    let root = tree.column(0.0)?;
    let chrome = tree.decorated([20, 20, 20, 255], 0.0)?;
    let label = tree.text("chrome", 16.0, [0, 0, 0, 255])?;
    tree.add_child(chrome, label)?;
    tree.add_child(root, chrome)?;
    let fade = tree.opacity(200)?;
    let faded = tree.text("fade", 16.0, [0, 0, 0, 255])?;
    tree.add_child(fade, faded)?;
    tree.add_child(root, fade)?;
    let frame = tree.clip(4.0)?;
    let clipped = tree.text("clip", 16.0, [0, 0, 0, 255])?;
    tree.add_child(frame, clipped)?;
    tree.add_child(root, frame)?;
    let shifted = tree.transform()?;
    tree.set_transform(shifted, 50.0, 0.0, 0.0, 1.0)?;
    let moved = tree.text("move", 16.0, [0, 0, 0, 255])?;
    tree.add_child(shifted, moved)?;
    tree.add_child(root, shifted)?;
    let scroll = tree.scroll()?;
    tree.set_max_size(scroll, 180.0, 40.0)?;
    let row = tree.text("row", 16.0, [0, 0, 0, 255])?;
    let image = tree.image("asset:logo", 12.0, 8.0)?;
    tree.add_child(scroll, row)?;
    tree.add_child(scroll, image)?;
    tree.add_child(root, scroll)?;
    tree.layout()?;
    agree(&mut tree)?;

    tree.set_scroll_offset(scroll, 0.0, 8.0)?;
    assert_eq!(record_writes(&mut tree)?, 0);
    agree(&mut tree)?;

    tree.set_text(label, "CHROME")?;
    tree.layout()?;
    agree(&mut tree)?;

    tree.set_alpha(fade, 128)?;
    assert_eq!(record_writes(&mut tree)?, 0);
    agree(&mut tree)?;

    tree.set_transform(shifted, 50.0, 10.0, 0.0, 1.0)?;
    assert_eq!(record_writes(&mut tree)?, 0);
    agree(&mut tree)?;

    let mut shifted_origin = Tree::new(MonoShaper::default());
    shifted_origin.set_viewport(12.0, 30.0, 80.0, 40.0)?;
    let origin_text = shifted_origin.text("origin", 16.0, [0, 0, 0, 255])?;
    shifted_origin.layout()?;
    agree(&mut shifted_origin)?;
    let list = shifted_origin.record()?;
    assert_eq!(impasto_engine::text::test_support::texts(&list), ["origin"]);
    let spot = list.commands.iter().find_map(|command| match command {
        impasto_engine::scene::Command::Text { x, y, .. } => Some((*x, *y)),
        _ => None,
    });
    let rect = shifted_origin.rect(origin_text)?;
    assert_eq!(spot, Some((rect.x, rect.y)));
    Ok(())
}

#[test]
fn tab_bar_merges_into_one_run() -> Result<(), impasto_engine::Error> {
    let mut counts = Vec::new();
    for buttons in [4usize, 12] {
        let mut tree = Tree::new(MonoShaper::default());
        tree.set_viewport(0.0, 0.0, 360.0, 640.0)?;
        let root = tree.column(0.0)?;
        for index in 0..buttons {
            let channel = u8::try_from(index).unwrap_or(u8::MAX);
            let button = tree.decorated([channel, 0, 0, 255], 0.0)?;
            let label = tree.text(format!("tab{index}"), 16.0, [0, 0, 0, 255])?;
            tree.add_child(button, label)?;
            tree.add_child(root, button)?;
        }
        let scroll = tree.scroll()?;
        tree.set_max_size(scroll, 360.0, 400.0)?;
        let row = tree.text("row", 16.0, [0, 0, 0, 255])?;
        tree.add_child(scroll, row)?;
        tree.add_child(root, scroll)?;
        tree.layout()?;
        let _ = tree.record()?;
        assert_eq!(tree.picture_cache_len(), 2, "buttons={buttons}");
        counts.push(tree.layer_tree().layers.len());
    }
    assert_eq!(counts[0], counts[1]);
    Ok(())
}

#[test]
fn editing_text_rewrites_only_the_owner_run() -> Result<(), impasto_engine::Error> {
    let mut tree = Tree::new(MonoShaper::default());
    tree.set_viewport(0.0, 0.0, 80.0, 80.0)?;
    let root = tree.column(0.0)?;
    let label = tree.text("chrome", 16.0, [0, 0, 0, 255])?;
    let scroll = tree.scroll()?;
    tree.set_max_size(scroll, 80.0, 40.0)?;
    let row = tree.text("row", 16.0, [0, 0, 0, 255])?;
    tree.add_child(scroll, row)?;
    tree.add_child(root, label)?;
    tree.add_child(root, scroll)?;
    tree.layout()?;
    let _ = tree.record()?;
    let before = tree.layer_tree();
    let kept = before
        .picture(impasto_engine::tree::picture_id::child_picture_id(scroll))
        .expect("scroll picture");
    let generation = kept.generation;
    let commands = std::sync::Arc::clone(kept.commands());
    tree.set_text(label, "edited")?;
    tree.layout()?;
    let _ = tree.record()?;
    let after = tree.layer_tree();
    let chrome = after
        .picture(impasto_engine::tree::picture_id::self_picture_id(label))
        .expect("chrome run");
    assert_eq!(tree.picture_writes(), chrome.commands().len());
    let again = after
        .picture(impasto_engine::tree::picture_id::child_picture_id(scroll))
        .expect("scroll picture");
    assert_eq!(again.generation, generation);
    assert!(std::sync::Arc::ptr_eq(again.commands(), &commands));
    let _ = tree.record()?;
    assert_eq!(tree.picture_writes(), 0);
    Ok(())
}

#[test]
fn settled_clip_is_a_command() -> Result<(), impasto_engine::Error> {
    let mut tree = Tree::new(MonoShaper::default());
    let clip = tree.clip(4.0)?;
    let text = tree.text("Hi", 16.0, [0, 0, 0, 255])?;
    tree.add_child(clip, text)?;
    tree.layout()?;
    let _ = tree.record()?;
    let layers = tree.layer_tree();
    assert!(
        layers
            .layers
            .iter()
            .all(|layer| !matches!(layer.kind, impasto_engine::scene::LayerKind::Clip { .. }))
    );
    assert_eq!(tree.picture_cache_len(), 1);
    let picture = layers.pictures.first().expect("picture");
    assert!(
        picture
            .commands()
            .iter()
            .any(|command| matches!(command, impasto_engine::scene::Command::PushClip { .. }))
    );
    Ok(())
}

#[test]
fn clip_promotes_over_compositing_subtree() -> Result<(), impasto_engine::Error> {
    let mut tree = Tree::new(MonoShaper::default());
    tree.set_viewport(0.0, 0.0, 80.0, 80.0)?;
    let root = tree.column(0.0)?;
    let stay = tree.text("stay", 16.0, [0, 0, 0, 255])?;
    let clip = tree.clip(2.0)?;
    let fade = tree.opacity(128)?;
    let body = tree.text("body", 16.0, [0, 0, 0, 255])?;
    tree.add_child(fade, body)?;
    tree.add_child(clip, fade)?;
    tree.add_child(root, stay)?;
    tree.add_child(root, clip)?;
    tree.layout()?;
    let _ = tree.record()?;
    let before = tree.layer_tree();
    assert!(
        before
            .layers
            .iter()
            .any(|layer| matches!(layer.kind, impasto_engine::scene::LayerKind::Clip { .. }))
    );
    assert!(
        before
            .layers
            .iter()
            .any(|layer| matches!(layer.kind, impasto_engine::scene::LayerKind::Opacity { .. }))
    );
    let root_generation = before
        .picture(impasto_engine::tree::picture_id::self_picture_id(stay))
        .expect("root run")
        .generation;
    tree.set_text(body, "BODY")?;
    tree.layout()?;
    let _ = tree.record()?;
    let after = tree.layer_tree();
    assert_eq!(
        after
            .picture(impasto_engine::tree::picture_id::self_picture_id(stay))
            .expect("root run")
            .generation,
        root_generation
    );
    let rewritten = after
        .picture(impasto_engine::tree::picture_id::self_picture_id(body))
        .expect("opacity run");
    assert_eq!(tree.picture_writes(), rewritten.commands().len());
    Ok(())
}

#[test]
fn translate_transform_matches_flat() -> Result<(), impasto_engine::Error> {
    let mut tree = Tree::new(MonoShaper::default());
    let shifted = tree.transform()?;
    let text = tree.text("Hi", 16.0, [0, 0, 0, 255])?;
    tree.add_child(shifted, text)?;
    tree.set_transform(shifted, 50.0, 0.0, 0.0, 1.0)?;
    tree.layout()?;
    let list = tree.record()?;
    agree_list(&tree, &list)?;
    assert!(list.commands.iter().any(|command| matches!(
        command,
        impasto_engine::scene::Command::PushTransform {
            translate_x,
            translate_y,
            rotate_rad,
            scale_x,
            scale_y,
            ..
        } if *translate_x == 50.0
            && *translate_y == 0.0
            && *rotate_rad == 0.0
            && *scale_x == 1.0
            && *scale_y == 1.0
    )));
    let layers = tree.layer_tree();
    assert!(layers.layers.iter().any(|layer| matches!(
        layer.kind,
        impasto_engine::scene::LayerKind::Transform { .. }
    )));
    let picture = layers.pictures.first().expect("picture");
    let local = picture.commands().iter().find_map(|command| match command {
        impasto_engine::scene::Command::Text { x, .. } => Some(*x),
        _ => None,
    });
    assert_eq!(local, Some(0.0));
    Ok(())
}

#[test]
fn widened_layer_button_shifts_and_repaints_adjacent_sibling() -> Result<(), impasto_engine::Error>
{
    let mut tree = Tree::new(MonoShaper::default());
    tree.set_viewport(0.0, 0.0, 400.0, 60.0)?;
    let row = tree.row(8.0)?;

    let tool1 = tree.decorated([10, 20, 30, 255], 4.0)?;
    let label1 = tree.text("Show raw", 12.0, [255, 255, 255, 255])?;
    tree.add_child(tool1, label1)?;

    let tool2 = tree.decorated([10, 20, 30, 255], 4.0)?;
    let label2 = tree.text("Copy stack", 12.0, [255, 255, 255, 255])?;
    tree.add_child(tool2, label2)?;

    tree.add_child(row, tool1)?;
    tree.add_child(row, tool2)?;
    tree.layout()?;

    // Promote tool1 to its own retained layer via a rect color update (like hover).
    let patch = impasto_engine::style::StylePatch::parse([(
        "backgroundColor",
        impasto_engine::style::StyleValue::Str("#28323c"),
    )])?;
    tree.set_inline_style(tool1, Some(patch))?;
    let before = tree.record()?;
    let copy_x_before = before
        .commands
        .iter()
        .find_map(|command| match command {
            impasto_engine::scene::Command::Text { x, shaped, .. }
                if shaped.as_deref().is_some_and(|s| {
                    impasto_engine::text::test_support::mono_text(s) == "Copy stack"
                }) =>
            {
                Some(*x)
            }
            _ => None,
        })
        .expect("Copy stack drawn before");
    assert_eq!(copy_x_before, tree.rect(tool2)?.x);

    tree.set_text(label1, "Show symbolicated")?;
    tree.layout()?;
    let after = tree.record()?;
    agree_list(&tree, &after)?;
    let copy_x_after = after
        .commands
        .iter()
        .find_map(|command| match command {
            impasto_engine::scene::Command::Text { x, shaped, .. }
                if shaped.as_deref().is_some_and(|s| {
                    impasto_engine::text::test_support::mono_text(s) == "Copy stack"
                }) =>
            {
                Some(*x)
            }
            _ => None,
        })
        .expect("Copy stack drawn after");
    assert!(
        copy_x_after > copy_x_before,
        "Copy stack x should shift right ({copy_x_before} -> {copy_x_after})"
    );
    assert_eq!(copy_x_after, tree.rect(tool2)?.x);
    Ok(())
}

#[test]
fn retained_rect_child_run_updates_origin_when_ancestor_moves() -> Result<(), impasto_engine::Error>
{
    let mut tree = Tree::new(MonoShaper::default());
    tree.set_viewport(0.0, 0.0, 700.0, 200.0)?;
    let root = tree.row(0.0)?;
    let left = tree.sized(400.0, 200.0)?;
    let right = tree.column(0.0)?;
    tree.set_size(right, 300.0, 200.0)?;
    let button = tree.decorated([30, 50, 90, 255], 4.0)?;
    tree.set_size(button, 120.0, 28.0)?;
    let label = tree.text("Breakdown", 12.0, [100, 180, 255, 255])?;
    tree.add_child(button, label)?;
    tree.add_child(right, button)?;
    tree.add_child(root, left)?;
    tree.add_child(root, right)?;
    tree.layout()?;
    tree.record_layers()?;
    let _ = tree.take_scene_delta();
    tree.clear_paint();

    // Promote button into retained paint_nodes (uses_retained_rect(button) == true).
    let patch = impasto_engine::style::StylePatch::parse([(
        "backgroundColor",
        impasto_engine::style::StyleValue::Str("#283c6e"),
    )])?;
    tree.set_inline_style(button, Some(patch))?;
    tree.record_layers()?;
    let _ = tree.take_scene_delta();
    tree.clear_paint();

    let label_picture_id = impasto_engine::tree::picture_id::self_picture_id(label);
    let initial = tree.layer_tree();
    let initial_slot_x = initial
        .layers
        .iter()
        .find_map(|layer| match &layer.kind {
            impasto_engine::scene::LayerKind::Paint(slot) => Some(slot.bounds[0]),
            _ => None,
        })
        .expect("initial RetainedRect");
    assert_eq!(initial_slot_x, 400.0);
    assert_eq!(
        initial
            .picture(label_picture_id)
            .expect("initial label picture")
            .origin
            .0,
        400.0
    );

    // Move right pane left by 100px without changing button's local geometry.
    tree.set_size(left, 300.0, 200.0)?;
    tree.set_size(right, 400.0, 200.0)?;
    tree.layout()?;
    tree.record_layers()?;

    let updated = tree.layer_tree();
    let updated_slot_x = updated
        .layers
        .iter()
        .find_map(|layer| match &layer.kind {
            impasto_engine::scene::LayerKind::Paint(slot) => Some(slot.bounds[0]),
            _ => None,
        })
        .expect("updated RetainedRect");
    assert_eq!(updated_slot_x, 300.0);
    assert_eq!(
        updated
            .picture(label_picture_id)
            .expect("updated label picture")
            .origin
            .0,
        300.0
    );
    let delta = tree.take_scene_delta().expect("scene delta after resize");
    assert_eq!(delta.changes, impasto_engine::scene::SceneChanges::Topology);
    let picture_layer = updated
        .layers
        .iter()
        .position(|layer| matches!(layer.kind, impasto_engine::scene::LayerKind::Picture { picture } if picture == label_picture_id))
        .expect("picture layer");
    assert!(
        delta
            .inserted_or_changed
            .iter()
            .any(|id| id.0 as usize == picture_layer),
        "delta must mark moved picture layer dirty"
    );
    Ok(())
}

#[test]
fn cached_scroll_picture_updates_origin_when_ancestor_moves() -> Result<(), impasto_engine::Error> {
    let mut tree = Tree::new(MonoShaper::default());
    tree.set_viewport(0.0, 0.0, 700.0, 200.0)?;
    let root = tree.row(0.0)?;
    let left = tree.sized(400.0, 200.0)?;
    let right = tree.column(0.0)?;
    tree.set_size(right, 300.0, 200.0)?;
    let scroll = tree.scroll()?;
    tree.set_size(scroll, 200.0, 100.0)?;
    let text = tree.text("Scrolled", 12.0, [255, 255, 255, 255])?;
    tree.add_child(scroll, text)?;
    tree.add_child(right, scroll)?;
    tree.add_child(root, left)?;
    tree.add_child(root, right)?;
    tree.layout()?;
    tree.record_layers()?;
    let _ = tree.take_scene_delta();
    tree.clear_paint();

    let scroll_picture_id = impasto_engine::tree::picture_id::child_picture_id(scroll);
    assert_eq!(
        tree.layer_tree()
            .picture(scroll_picture_id)
            .expect("initial scroll picture")
            .origin
            .0,
        400.0
    );

    // Move right pane left by 100px without changing scroll's local geometry.
    tree.set_size(left, 300.0, 200.0)?;
    tree.set_size(right, 400.0, 200.0)?;
    tree.layout()?;
    tree.record_layers()?;

    assert_eq!(
        tree.layer_tree()
            .picture(scroll_picture_id)
            .expect("updated scroll picture")
            .origin
            .0,
        300.0
    );
    Ok(())
}
