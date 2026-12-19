use std::sync::Arc;

use engine::motion::{AnimProp, Easing, Tween};
use engine::scene::{
    BackdropMaterial, Command, ContentMode, DropShadow, LayerId, LayerKind, LayerTree,
    SceneChanges, SceneDelta,
};
use engine::text::MonoShaper;
use engine::tree::Tree;

use super::harness::{
    headless, pixel, rect,
    scene_builder::{SceneBuilder, patch},
};
use crate::textures::GpuImage;
use crate::{DamageRect, FontLibrary, FullRedrawReason, HeadlessTarget, PixelSize, Rasterizer};

fn render_persistent(
    raster: &mut Rasterizer,
    target: &mut Option<HeadlessTarget>,
    size: PixelSize,
) -> Vec<u8> {
    if let Err(err) = raster.render_offscreen(target, size, false) {
        panic!("render_offscreen failed: {err:?}");
    }
    let Some(t) = target.as_ref() else {
        panic!("missing headless target");
    };
    match raster.read_offscreen_rgba(t) {
        Ok(px) => px,
        Err(err) => panic!("read_offscreen_rgba failed: {err:?}"),
    }
}

fn render_fresh(tree: &Arc<LayerTree>, scale: f32, size: PixelSize) -> Vec<u8> {
    let mut full = headless(FontLibrary::new());
    if let Err(err) = full.submit_shared_layers(Arc::clone(tree), scale, |_| None) {
        panic!("fresh submit failed: {err:?}");
    }
    match full.render_rgba(size) {
        Ok(px) => px,
        Err(err) => panic!("fresh render failed: {err:?}"),
    }
}

fn max_diff(a: &[u8], b: &[u8]) -> u8 {
    assert_eq!(a.len(), b.len());
    a.iter()
        .zip(b.iter())
        .map(|(&x, &y)| x.abs_diff(y))
        .max()
        .unwrap_or(0)
}

/// T6: Same-frame Picture + Offset + Opacity changes (`SceneChanges::Pictures` carrying mixed
/// layer mutations) must union both Picture and Layer bounds with zero missed pixels.
#[test]
fn t6_mixed_picture_offset_and_opacity_delta_matches_full_redraw() {
    let mut builder = SceneBuilder::new(1);
    builder.layer(
        Some(LayerId(0)),
        LayerKind::Fill {
            bounds: [0.0, 0.0, 240.0, 200.0],
            radius: 0.0,
            corners: None,
            color: [0.06, 0.08, 0.11, 1.0],
        },
    );
    // Top-left picture (will mutate picture commands).
    builder.picture(
        LayerId(0),
        [rect([10.0, 10.0, 40.0, 20.0], [220, 70, 70, 255])],
    );
    // Top-right movable box (will mutate Offset in the same Pictures delta).
    let mover = builder.layer(Some(LayerId(0)), LayerKind::Offset { x: 140.0, y: 10.0 });
    builder.picture(mover, [rect([0.0, 0.0, 24.0, 24.0], [70, 210, 120, 255])]);
    // Mid-left fading box (will mutate Opacity in the same Pictures delta).
    let fader = builder.layer(
        Some(LayerId(0)),
        LayerKind::Opacity {
            x: 10.0,
            y: 50.0,
            w: 30.0,
            h: 20.0,
            alpha: 255,
        },
    );
    builder.picture(fader, [rect([10.0, 50.0, 30.0, 20.0], [90, 150, 240, 255])]);
    // Bottom untouched static pictures (should be culled!).
    for i in 0..4u16 {
        let y = 130.0 + f32::from(i) * 16.0;
        builder.picture(
            LayerId(0),
            [rect([10.0, y, 220.0, 12.0], [45, 55, 70, 255])],
        );
    }

    let mut tree = Arc::new(builder.tree);
    let size = PixelSize::new(240, 200);
    let mut raster = headless(FontLibrary::new());
    let mut target = None;

    assert!(
        raster
            .submit_shared_layers(Arc::clone(&tree), 1.0, |_| None)
            .is_ok()
    );
    let frame1 = render_persistent(&mut raster, &mut target, size);
    assert!(!raster.submit_stats().render.partial_redraw);
    assert_eq!(frame1, render_fresh(&tree, 1.0, size));

    // Mutate Picture 0 + Offset `mover` + Opacity `fader` in ONE `SceneChanges::Pictures` delta!
    Arc::make_mut(&mut tree).layers[mover.0 as usize].kind =
        LayerKind::Offset { x: 170.0, y: 18.0 };
    Arc::make_mut(&mut tree).layers[fader.0 as usize].kind = LayerKind::Opacity {
        x: 10.0,
        y: 50.0,
        w: 30.0,
        h: 20.0,
        alpha: 90,
    };
    let delta = patch(
        Arc::make_mut(&mut tree),
        vec![mover, fader],
        [(
            0,
            Arc::from([rect([10.0, 10.0, 40.0, 20.0], [240, 200, 60, 255])]),
        )],
    );
    assert!(matches!(delta.changes, SceneChanges::Pictures(_)));
    assert!(
        raster
            .submit_layer_delta(&tree, 1.0, &delta)
            .ok()
            .flatten()
            .is_some()
    );
    let frame2 = render_persistent(&mut raster, &mut target, size);
    let stats = raster.submit_stats().render;
    assert!(stats.partial_redraw, "expected partial redraw on T6");
    assert!(
        stats.layers_culled >= 4,
        "expected untouched bottom layers to be culled, got {}",
        stats.layers_culled
    );
    assert_eq!(
        frame2,
        render_fresh(&tree, 1.0, size),
        "T6 partial redraw must match full redraw pixel-for-pixel"
    );
}

/// T7: Child Picture inside ancestor `Blur` and `DropShadow` must propagate damage through
/// ancestor filters and keep sibling blur/shadow contributions intact.
#[test]
fn t7_ancestor_blur_and_drop_shadow_damage_propagation_matches_full() {
    let mut builder = SceneBuilder::new(1);
    builder.layer(
        Some(LayerId(0)),
        LayerKind::Fill {
            bounds: [0.0, 0.0, 260.0, 220.0],
            radius: 0.0,
            corners: None,
            color: [0.08, 0.09, 0.12, 1.0],
        },
    );
    let drop_shadow = builder.layer(
        Some(LayerId(0)),
        LayerKind::DropShadow {
            x: 20.0,
            y: 20.0,
            w: 90.0,
            h: 40.0,
            shadows: Arc::from([DropShadow {
                offset: [10.0, 12.0],
                blur_sigma: 4.0,
                color: [0, 0, 0, 200],
            }]),
        },
    );
    let blur = builder.layer(
        Some(drop_shadow),
        LayerKind::Blur {
            x: 20.0,
            y: 20.0,
            w: 90.0,
            h: 40.0,
            sigma: 3.0,
        },
    );
    // Child 0 (mutated) and sibling child 1 (unchanged, close enough to share blur halo).
    let child0_layer = builder.picture(blur, [rect([24.0, 24.0, 24.0, 24.0], [230, 80, 90, 255])]);
    builder.picture(blur, [rect([54.0, 24.0, 24.0, 24.0], [70, 180, 240, 255])]);
    // Far bottom unrelated content (should be culled).
    builder.picture(
        LayerId(0),
        [rect([10.0, 180.0, 240.0, 24.0], [50, 60, 75, 255])],
    );

    let mut tree = Arc::new(builder.tree);
    let size = PixelSize::new(260, 220);
    let mut raster = headless(FontLibrary::new());
    let mut target = None;

    assert!(
        raster
            .submit_shared_layers(Arc::clone(&tree), 1.0, |_| None)
            .is_ok()
    );
    let _ = render_persistent(&mut raster, &mut target, size);

    // Move & recolor child 0 under Blur + DropShadow.
    let delta = patch(
        Arc::make_mut(&mut tree),
        vec![child0_layer],
        [(
            0,
            Arc::from([rect([30.0, 28.0, 20.0, 20.0], [90, 235, 130, 255])]),
        )],
    );
    assert!(
        raster
            .submit_layer_delta(&tree, 1.0, &delta)
            .ok()
            .flatten()
            .is_some()
    );
    let partial = render_persistent(&mut raster, &mut target, size);
    let stats = raster.submit_stats().render;
    assert!(stats.partial_redraw, "expected partial redraw on T7");
    assert!(stats.layers_culled >= 1);
    assert_eq!(
        partial,
        render_fresh(&tree, 1.0, size),
        "T7 ancestor Blur + DropShadow partial redraw must match full redraw pixel-for-pixel"
    );
}

/// T8: Two overlapping `BackdropBlur` / `BackdropMaterial` overlays:
/// - When an update is completely disjoint from both backdrops, BOTH are culled (`backdrop_passes == 0`).
/// - When an update touches the input sample margin of backdrop 1, fixed-point propagation rebuilds
///   both backdrop 1 and overlapping backdrop 2 cleanly with zero double-blurring or ghosting.
#[test]
fn t8_overlapping_backdrops_cull_when_disjoint_and_propagate_fixed_point() {
    let mut builder = SceneBuilder::new(1);
    builder.layer(
        Some(LayerId(0)),
        LayerKind::Fill {
            bounds: [0.0, 0.0, 240.0, 240.0],
            radius: 0.0,
            corners: None,
            color: [0.06, 0.08, 0.12, 1.0],
        },
    );
    // Picture 0: Top header (far from bottom glass).
    let header = builder.picture(
        LayerId(0),
        [rect([8.0, 8.0, 120.0, 20.0], [220, 230, 240, 255])],
    );
    // Picture 1: Mid-bottom stripe right inside backdrop 1's blur sample margin (y=142..154).
    let near_glass = builder.picture(
        LayerId(0),
        [rect([20.0, 142.0, 80.0, 14.0], [240, 80, 100, 255])],
    );
    // Backdrop 1 (y=155..195, sigma=6 -> sample margin 18+2 = 20 -> reads y=135..215).
    builder.layer(
        Some(LayerId(0)),
        LayerKind::BackdropBlur {
            x: 20.0,
            y: 155.0,
            w: 110.0,
            h: 40.0,
            sigma: 6.0,
        },
    );
    // Backdrop 2 overlapping Backdrop 1 (x=90..210, y=165..205, sigma=5).
    builder.layer(
        Some(LayerId(0)),
        LayerKind::BackdropMaterial {
            bounds: [90.0, 165.0, 120.0, 40.0],
            corners: None,
            material: Arc::new(BackdropMaterial {
                sigma: 5.0,
                saturation: 1.2,
                brightness: 1.05,
                tint: [1.0, 1.0, 1.0, 0.15],
                taper: 0.0,
            }),
        },
    );

    let mut tree = Arc::new(builder.tree);
    let size = PixelSize::new(240, 240);
    let mut raster = headless(FontLibrary::new());
    let mut target = None;

    assert!(
        raster
            .submit_shared_layers(Arc::clone(&tree), 1.0, |_| None)
            .is_ok()
    );
    let _ = render_persistent(&mut raster, &mut target, size);
    assert_eq!(raster.submit_stats().render.backdrop_passes, 2);

    // Step A: Update ONLY the top header -> disjoint from both backdrops -> 0 backdrop passes!
    let delta_header = patch(
        Arc::make_mut(&mut tree),
        vec![header],
        [(
            0,
            Arc::from([rect([8.0, 8.0, 120.0, 20.0], [80, 220, 140, 255])]),
        )],
    );
    assert!(
        raster
            .submit_layer_delta(&tree, 1.0, &delta_header)
            .ok()
            .flatten()
            .is_some()
    );
    let after_header = render_persistent(&mut raster, &mut target, size);
    let header_stats = raster.submit_stats().render;
    assert!(header_stats.partial_redraw);
    assert_eq!(
        header_stats.backdrop_passes, 0,
        "top header update must cull both bottom backdrop layers"
    );
    assert_eq!(after_header, render_fresh(&tree, 1.0, size));

    // Step B: Update `near_glass` (inside Backdrop 1's sample margin, outside Backdrop 2's direct
    // rect, so fixed-point propagation MUST expand to Backdrop 1 AND then Backdrop 2!).
    let delta_near = patch(
        Arc::make_mut(&mut tree),
        vec![near_glass],
        [(
            1,
            Arc::from([rect([20.0, 142.0, 80.0, 14.0], [60, 210, 250, 255])]),
        )],
    );
    assert!(
        raster
            .submit_layer_delta(&tree, 1.0, &delta_near)
            .ok()
            .flatten()
            .is_some()
    );
    let after_near = render_persistent(&mut raster, &mut target, size);
    assert!(
        max_diff(&after_near, &render_fresh(&tree, 1.0, size)) <= 1,
        "overlapping backdrop fixed-point redraw must match full redraw"
    );
}

/// T9: Skipped frames (`A -> B -> C` where `B` was never rendered to backing, or `delta.base_epoch`
/// does not match the installed tree) must fall back to a clean full redraw.
#[test]
fn t9_skipped_frame_and_epoch_mismatch_fall_back_to_full() {
    let mut builder = SceneBuilder::new(1);
    let pic_layer = builder.picture(
        LayerId(0),
        [rect([10.0, 10.0, 30.0, 30.0], [200, 50, 50, 255])],
    );
    let mut tree = Arc::new(builder.tree);
    let size = PixelSize::new(120, 120);
    let mut raster = headless(FontLibrary::new());
    let mut target = None;

    // Frame A (epoch 1) rendered into backing.
    assert!(
        raster
            .submit_shared_layers(Arc::clone(&tree), 1.0, |_| None)
            .is_ok()
    );
    let _ = render_persistent(&mut raster, &mut target, size);

    // Frame B (epoch 2) submitted via delta, NOT rendered!
    let delta_b = patch(
        Arc::make_mut(&mut tree),
        vec![pic_layer],
        [(
            0,
            Arc::from([rect([50.0, 10.0, 30.0, 30.0], [50, 200, 50, 255])]),
        )],
    );
    assert!(
        raster
            .submit_layer_delta(&tree, 1.0, &delta_b)
            .ok()
            .flatten()
            .is_some()
    );

    // Frame C (epoch 3) submitted via delta, THEN rendered -> backing still holds A, NOT B!
    let delta_c = patch(
        Arc::make_mut(&mut tree),
        vec![pic_layer],
        [(
            0,
            Arc::from([rect([80.0, 80.0, 24.0, 24.0], [60, 120, 240, 255])]),
        )],
    );
    assert!(
        raster
            .submit_layer_delta(&tree, 1.0, &delta_c)
            .ok()
            .flatten()
            .is_some()
    );
    let out_c = render_persistent(&mut raster, &mut target, size);
    assert!(!raster.submit_stats().render.partial_redraw);
    assert_eq!(
        raster.submit_stats().render.full_redraw_reason,
        FullRedrawReason::RevisionMismatch
    );
    assert_eq!(out_c, render_fresh(&tree, 1.0, size));

    // Also verify mismatched `delta.base_epoch` is rejected by `submit_layer_delta` and triggers
    // `EpochMismatch` on `submit_scene`.
    let mut stale_delta = patch(
        Arc::make_mut(&mut tree),
        vec![pic_layer],
        [(
            0,
            Arc::from([rect([10.0, 80.0, 24.0, 24.0], [240, 200, 50, 255])]),
        )],
    );
    stale_delta.base_epoch = 999;
    assert!(
        raster
            .submit_layer_delta(&tree, 1.0, &stale_delta)
            .ok()
            .flatten()
            .is_none()
    );
    assert!(
        raster
            .submit_scene(Arc::clone(&tree), 1.0, Some(&stale_delta), |_| None)
            .is_ok()
    );
    let out_stale = render_persistent(&mut raster, &mut target, size);
    assert!(!raster.submit_stats().render.partial_redraw);
    assert_eq!(
        raster.submit_stats().render.full_redraw_reason,
        FullRedrawReason::EpochMismatch
    );
    assert_eq!(out_stale, render_fresh(&tree, 1.0, size));
}

/// T10: Clearing active compositor overrides when a new UI scene arrives must cover the
/// previously overridden layer's visual bounds with zero ghosting.
#[test]
fn t10_compositor_override_clear_leaves_zero_ghosting() {
    let mut tree = Tree::new(MonoShaper::default());
    assert!(tree.set_viewport(0.0, 0.0, 160.0, 160.0).is_ok());
    let root = tree.stack().unwrap_or_else(|e| panic!("{e:?}"));
    assert!(tree.set_size(root, 160.0, 160.0).is_ok());
    let bg = tree
        .decorated([16, 20, 28, 255], 0.0)
        .unwrap_or_else(|e| panic!("{e:?}"));
    assert!(tree.set_size(bg, 160.0, 160.0).is_ok());
    assert!(tree.add_child(root, bg).is_ok());

    let mover = tree.transform().unwrap_or_else(|e| panic!("{e:?}"));
    assert!(tree.set_transform(mover, 1.0, 0.0, 0.0, 1.0).is_ok());
    let badge = tree
        .decorated([240, 90, 80, 255], 4.0)
        .unwrap_or_else(|e| panic!("{e:?}"));
    assert!(tree.set_size(badge, 32.0, 24.0).is_ok());
    assert!(tree.add_child(mover, badge).is_ok());
    assert!(tree.add_child(root, mover).is_ok());
    assert!(tree.layout().is_ok());
    tree.tick_motions(100.0);
    tree.animate(
        mover,
        AnimProp::TranslateX,
        Box::new(Tween {
            from: 1.0,
            to: 101.0,
            duration_ms: 100.0,
            easing: Easing::Linear,
        }),
    );
    assert!(tree.record_layers().is_ok());
    let scene_a = Arc::new(tree.layer_tree());
    assert_eq!(scene_a.tracks.len(), 1);

    let size = PixelSize::new(160, 160);
    let mut raster = headless(FontLibrary::new());
    let mut target = None;

    assert!(
        raster
            .submit_shared_layers(Arc::clone(&scene_a), 1.0, |_| None)
            .is_ok()
    );
    let _ = render_persistent(&mut raster, &mut target, size);

    // Sample compositor track at t = 180ms (80ms into 100ms tween) -> badge moves to x = 80!
    assert!(
        raster
            .sample_compositor_tracks(scene_a.epoch, 180.0)
            .is_some()
    );
    let mid = render_persistent(&mut raster, &mut target, size);
    assert!(
        raster.submit_stats().render.partial_redraw,
        "compositor override should partial redraw"
    );
    // Confirm badge is actually drawn around x = 90..105.
    assert_eq!(pixel(&mid, 160, 96, 12), [240, 90, 80, 255]);

    // Now submit an empty-delta scene clearing compositor overrides back to resting x = 0!
    let mut next_tree = (*scene_a).clone();
    next_tree.epoch += 1;
    let empty_delta = SceneDelta {
        base_epoch: scene_a.epoch,
        removed_or_changed: Arc::from([]),
        inserted_or_changed: Arc::from([]),
        changes: SceneChanges::LayerValues,
    };
    let next_arc = Arc::new(next_tree);
    assert!(
        raster
            .submit_layer_delta(&next_arc, 1.0, &empty_delta)
            .ok()
            .flatten()
            .is_some()
    );
    let after_clear = render_persistent(&mut raster, &mut target, size);
    // Badge must be gone from x = 96 (no ghosting!) and back at x = 10.
    assert_eq!(pixel(&after_clear, 160, 96, 12), [16, 20, 28, 255]);
    assert_eq!(pixel(&after_clear, 160, 10, 12), [240, 90, 80, 255]);
    assert_eq!(after_clear, render_fresh(&next_arc, 1.0, size));
}

/// T11: Resize, `DamageRect::Empty` fast path (same revision + offscreen change), and async
/// texture mutation invalidation (`install_uploaded` / `install_texture_alias`).
#[test]
fn t11_resize_empty_fast_path_and_texture_mutation_invalidation() {
    let uri: Arc<str> = Arc::from("https://cdn.example.com/live-badge.png");
    let mut builder = SceneBuilder::new(1);
    builder.layer(
        Some(LayerId(0)),
        LayerKind::Fill {
            bounds: [0.0, 0.0, 120.0, 120.0],
            radius: 0.0,
            corners: None,
            color: [0.1, 0.1, 0.14, 1.0],
        },
    );
    builder.picture(
        LayerId(0),
        [Command::Image {
            x: 16.0,
            y: 16.0,
            w: 32.0,
            h: 32.0,
            source: Arc::clone(&uri),
            mode: ContentMode::Fill,
            natural_size: None,
            tint: None,
            required: false,
        }],
    );
    // Offscreen picture at y = 300 (outside 120x120 viewport).
    let offscreen_layer = builder.picture(
        LayerId(0),
        [rect([10.0, 300.0, 40.0, 20.0], [200, 100, 50, 255])],
    );

    let mut tree = Arc::new(builder.tree);
    let size = PixelSize::new(120, 120);
    let mut raster = headless(FontLibrary::new());
    let mut target = None;

    assert!(
        raster
            .submit_shared_layers(Arc::clone(&tree), 1.0, |_| None)
            .is_ok()
    );
    let frame1 = render_persistent(&mut raster, &mut target, size);

    // 1. Re-presenting the exact same revision takes `DamageRect::Empty` fast path (0 draws).
    let same = render_persistent(&mut raster, &mut target, size);
    assert_eq!(raster.submit_stats().damage, DamageRect::Empty);
    assert!(raster.submit_stats().render.partial_redraw);
    assert_eq!(raster.submit_stats().render.draws, 0);
    assert_eq!(same, frame1);

    // 2. Updating an offscreen picture clamps to `DamageRect::Empty` (0 draws) and advances rev.
    let off_delta = patch(
        Arc::make_mut(&mut tree),
        vec![offscreen_layer],
        [(
            1,
            Arc::from([rect([10.0, 300.0, 40.0, 20.0], [50, 200, 250, 255])]),
        )],
    );
    assert!(
        raster
            .submit_layer_delta(&tree, 1.0, &off_delta)
            .ok()
            .flatten()
            .is_some()
    );
    let after_off = render_persistent(&mut raster, &mut target, size);
    assert_eq!(raster.submit_stats().damage, DamageRect::Empty);
    assert!(raster.submit_stats().render.partial_redraw);
    assert_eq!(raster.submit_stats().render.draws, 0);
    assert_eq!(after_off, frame1);

    // 3. Async texture upload WITHOUT changing the scene invalidates backing -> image appears!
    let cyan_rgba = [0u8, 220, 240, 255].repeat(8 * 8);
    let Some(cyan_img) = GpuImage::from_rgba(1, 8, 8, &cyan_rgba) else {
        panic!("GpuImage::from_rgba failed");
    };
    raster.install_uploaded(&uri, &cyan_img);
    let after_tex = render_persistent(&mut raster, &mut target, size);
    assert!(!raster.submit_stats().render.partial_redraw);
    assert_eq!(
        raster.submit_stats().render.full_redraw_reason,
        FullRedrawReason::DynamicContent
    );
    assert_eq!(pixel(&after_tex, 120, 24, 24), [0, 220, 240, 255]);

    // 4. Resize invalidates backing cleanly and renders at new size.
    let bigger = PixelSize::new(160, 140);
    let resized = render_persistent(&mut raster, &mut target, bigger);
    assert!(!raster.submit_stats().render.partial_redraw);
    assert_eq!(
        raster.submit_stats().render.full_redraw_reason,
        FullRedrawReason::ResizeOrDeviceChange
    );
    assert_eq!(resized.len(), 160 * 140 * 4);
    assert_eq!(pixel(&resized, 160, 24, 24), [0, 220, 240, 255]);
}

struct XorShift64(u64);

impl XorShift64 {
    fn next(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.0 = x;
        x
    }

    fn range(&mut self, upper: usize) -> usize {
        usize::try_from(self.next() % (upper as u64)).unwrap_or(0)
    }

    fn color(&mut self) -> [u8; 4] {
        let v = self.next();
        [
            40 + ((v & 0xFF) as u8 % 200),
            40 + (((v >> 8) & 0xFF) as u8 % 200),
            40 + (((v >> 16) & 0xFF) as u8 % 200),
            255,
        ]
    }
}

/// Randomized 120-frame differential fuzz test:
/// Drives both a persistent partial-redraw renderer and a full-redraw reference renderer through
/// 120 random mutations (Pictures, Offset, Opacity, Blur/DropShadow children, overlapping
/// BackdropBlur/BackdropMaterial overlays, clipped scroll containers, offscreen edits, and
/// skipped frames) and asserts pixel-for-pixel equality on every single frame.
#[test]
fn randomized_120_frame_partial_vs_full_differential_fuzz() {
    let mut rng = XorShift64(0x5EED_C0DE_2026_1213);
    let size = PixelSize::new(240, 280);

    let mut builder = SceneBuilder::new(1);
    builder.layer(
        Some(LayerId(0)),
        LayerKind::Fill {
            bounds: [0.0, 0.0, 240.0, 280.0],
            radius: 0.0,
            corners: None,
            color: [0.05, 0.07, 0.1, 1.0],
        },
    );

    // 8 independent grid cards (Picture indices 0..8).
    let mut card_layers = Vec::new();
    let mut card_rects = Vec::new();
    for i in 0..8usize {
        let col = (i % 2) as f32;
        let row = (i / 2) as f32;
        let r = [8.0 + col * 116.0, 8.0 + row * 38.0, 108.0, 30.0];
        let color = rng.color();
        let lid = builder.picture(LayerId(0), [rect(r, color)]);
        card_layers.push(lid);
        card_rects.push(r);
    }

    // Ancestor DropShadow -> Blur -> 2 sibling children (Picture indices 8, 9).
    let ds_layer = builder.layer(
        Some(LayerId(0)),
        LayerKind::DropShadow {
            x: 10.0,
            y: 165.0,
            w: 100.0,
            h: 36.0,
            shadows: Arc::from([DropShadow {
                offset: [6.0, 6.0],
                blur_sigma: 3.0,
                color: [0, 0, 0, 190],
            }]),
        },
    );
    let blur_layer = builder.layer(
        Some(ds_layer),
        LayerKind::Blur {
            x: 10.0,
            y: 165.0,
            w: 100.0,
            h: 36.0,
            sigma: 2.5,
        },
    );
    let blur_child_a = builder.picture(blur_layer, [rect([14.0, 170.0, 34.0, 24.0], rng.color())]);
    let blur_child_b = builder.picture(blur_layer, [rect([54.0, 170.0, 34.0, 24.0], rng.color())]);

    // Clipped scrolling container with offset + opacity child (Picture index 10).
    let clip_layer = builder.layer(
        Some(LayerId(0)),
        LayerKind::Clip {
            x: 124.0,
            y: 165.0,
            w: 108.0,
            h: 44.0,
            corner_radius: 6.0,
        },
    );
    let scroll_offset = builder.layer(Some(clip_layer), LayerKind::Offset { x: 0.0, y: 0.0 });
    let scroll_opacity = builder.layer(
        Some(scroll_offset),
        LayerKind::Opacity {
            x: 124.0,
            y: 165.0,
            w: 108.0,
            h: 44.0,
            alpha: 255,
        },
    );
    let scroll_pic = builder.picture(
        scroll_opacity,
        [rect([130.0, 170.0, 72.0, 28.0], rng.color())],
    );

    // Underlying stripe near bottom glass (Picture index 11).
    let stripe_pic = builder.picture(LayerId(0), [rect([20.0, 222.0, 200.0, 18.0], rng.color())]);
    // Two overlapping glass overlays at bottom.
    builder.layer(
        Some(LayerId(0)),
        LayerKind::BackdropBlur {
            x: 16.0,
            y: 230.0,
            w: 120.0,
            h: 36.0,
            sigma: 4.0,
        },
    );
    builder.layer(
        Some(LayerId(0)),
        LayerKind::BackdropMaterial {
            bounds: [104.0, 234.0, 120.0, 34.0],
            corners: None,
            material: Arc::new(BackdropMaterial {
                sigma: 4.0,
                saturation: 1.15,
                brightness: 1.0,
                tint: [1.0, 1.0, 1.0, 0.12],
                taper: 0.0,
            }),
        },
    );
    // Offscreen picture (Picture index 12) for DamageRect::Empty frames.
    let offscreen_pic = builder.picture(LayerId(0), [rect([10.0, 400.0, 40.0, 20.0], rng.color())]);

    let mut tree = Arc::new(builder.tree);
    let mut partial_raster = headless(FontLibrary::new());
    let mut partial_target = None;

    assert!(
        partial_raster
            .submit_shared_layers(Arc::clone(&tree), 1.0, |_| None)
            .is_ok()
    );
    let first = render_persistent(&mut partial_raster, &mut partial_target, size);
    assert_eq!(first, render_fresh(&tree, 1.0, size));

    let mut partial_frames = 0u32;
    let mut empty_frames = 0u32;
    let mut culled_total = 0u64;

    for step in 0..120u32 {
        let action = rng.range(8);
        let mut skipped_frame = false;
        let delta = match action {
            0..=2 => {
                // Single card Picture update.
                let idx = rng.range(card_layers.len());
                let r = card_rects[idx];
                let color = rng.color();
                patch(
                    Arc::make_mut(&mut tree),
                    vec![card_layers[idx]],
                    [(idx, Arc::from([rect(r, color)]))],
                )
            }
            3 => {
                // Mixed: card Picture + scroll Offset + Opacity in one Pictures delta!
                let idx = rng.range(card_layers.len());
                let r = card_rects[idx];
                let dx = (rng.range(40) as f32) - 10.0;
                let dy = (rng.range(24) as f32) - 12.0;
                let alpha = 60 + u8::try_from(rng.range(196)).unwrap_or(0);
                Arc::make_mut(&mut tree).layers[scroll_offset.0 as usize].kind =
                    LayerKind::Offset { x: dx, y: dy };
                Arc::make_mut(&mut tree).layers[scroll_opacity.0 as usize].kind =
                    LayerKind::Opacity {
                        x: 124.0,
                        y: 165.0,
                        w: 108.0,
                        h: 44.0,
                        alpha,
                    };
                patch(
                    Arc::make_mut(&mut tree),
                    vec![card_layers[idx], scroll_offset, scroll_opacity],
                    [(idx, Arc::from([rect(r, rng.color())]))],
                )
            }
            4 => {
                // Ancestor Blur + DropShadow child mutation.
                let which = rng.range(2);
                let (lid, pic_idx, base_x) = if which == 0 {
                    (blur_child_a, 8, 14.0)
                } else {
                    (blur_child_b, 9, 54.0)
                };
                let jitter = rng.range(8) as f32;
                patch(
                    Arc::make_mut(&mut tree),
                    vec![lid],
                    [(
                        pic_idx,
                        Arc::from([rect([base_x + jitter, 170.0, 30.0, 24.0], rng.color())]),
                    )],
                )
            }
            5 => {
                // Underlying stripe touching overlapping glass backdrops.
                let w = 80.0 + (rng.range(120) as f32);
                patch(
                    Arc::make_mut(&mut tree),
                    vec![stripe_pic],
                    [(11, Arc::from([rect([20.0, 222.0, w, 18.0], rng.color())]))],
                )
            }
            6 => {
                // Offscreen-only update -> DamageRect::Empty fast path.
                patch(
                    Arc::make_mut(&mut tree),
                    vec![offscreen_pic],
                    [(
                        12,
                        Arc::from([rect([10.0, 400.0, 40.0, 20.0], rng.color())]),
                    )],
                )
            }
            _ => {
                // Two back-to-back submits skipping render of the first (A -> B -> C).
                skipped_frame = true;
                let d1 = patch(
                    Arc::make_mut(&mut tree),
                    vec![scroll_pic],
                    [(
                        10,
                        Arc::from([rect([130.0, 170.0, 72.0, 28.0], rng.color())]),
                    )],
                );
                assert!(
                    partial_raster
                        .submit_layer_delta(&tree, 1.0, &d1)
                        .ok()
                        .flatten()
                        .is_some()
                );
                let idx = rng.range(card_layers.len());
                patch(
                    Arc::make_mut(&mut tree),
                    vec![card_layers[idx]],
                    [(idx, Arc::from([rect(card_rects[idx], rng.color())]))],
                )
            }
        };

        assert!(
            partial_raster
                .submit_layer_delta(&tree, 1.0, &delta)
                .ok()
                .flatten()
                .is_some()
        );
        let actual = render_persistent(&mut partial_raster, &mut partial_target, size);
        let expected = render_fresh(&tree, 1.0, size);
        let stats = partial_raster.submit_stats().render;
        if stats.partial_redraw {
            partial_frames += 1;
            if partial_raster.submit_stats().damage == DamageRect::Empty {
                empty_frames += 1;
            }
            culled_total += u64::from(stats.layers_culled);
        }
        let diff = max_diff(&expected, &actual);
        assert!(
            diff <= 1,
            "fuzz step {step} (action={action}, skipped={skipped_frame}, partial={}) diverged: max_diff={diff}",
            stats.partial_redraw
        );
    }

    assert!(
        partial_frames >= 60,
        "expected majority of 120 fuzz frames to partial redraw, got {partial_frames}"
    );
    assert!(
        empty_frames >= 5,
        "expected offscreen frames to hit DamageRect::Empty, got {empty_frames}"
    );
    assert!(
        culled_total > 100,
        "expected layers_culled > 100, got {culled_total}"
    );
}

#[test]
fn t13_compositor_program_executes_multistage_sequence_and_loop_autonomously_on_raster() {
    use engine::motion::{AnimProp, Easing, StartPolicy, TimelineSpec};
    use engine::text::MonoShaper;
    use engine::tree::Tree;

    let mut tree = Tree::new(MonoShaper::default());
    assert!(tree.set_viewport(0.0, 0.0, 160.0, 160.0).is_ok());
    let root = tree.stack().expect("root");
    assert!(tree.set_size(root, 160.0, 160.0).is_ok());
    let bg = tree.decorated([24, 26, 32, 255], 0.0).expect("bg");
    assert!(tree.set_size(bg, 160.0, 160.0).is_ok());
    assert!(tree.add_child(root, bg).is_ok());

    let badge = tree.decorated([240, 90, 80, 255], 0.0).expect("badge");
    assert!(tree.set_size(badge, 20.0, 20.0).is_ok());
    assert!(tree.add_child(root, badge).is_ok());
    assert!(tree.layout().is_ok());

    // Bind a MotionValue initialized at identity (0.0) and start an infinite ping-pong
    // Sequence inside a Loop: 0 -> 100 in 100ms, then 100 -> 0 in 100ms.
    tree.set_motion_clock(100.0);
    let x = tree.create_motion_value(0.0);
    assert!(tree.bind_motion(x, badge, AnimProp::TranslateX).is_ok());
    let spec = TimelineSpec::Loop {
        body: Box::new(TimelineSpec::Sequence(vec![
            TimelineSpec::Timing {
                target: x,
                from: Some(0.0),
                to: 100.0,
                duration_ms: 100.0,
                easing: Easing::Linear,
            },
            TimelineSpec::Timing {
                target: x,
                from: Some(100.0),
                to: 0.0,
                duration_ms: 100.0,
                easing: Easing::Linear,
            },
        ])),
        iterations: None,
    };
    tree.play_timeline(
        spec,
        StartPolicy::AbsoluteTime,
        None,
        Vec::new(),
        Vec::new(),
    );
    // Infinite loop must never arm a background occluded deadline timer.
    assert!(tree.next_motion_deadline_ms().is_none());

    assert!(tree.record_layers().is_ok());
    tree.clear_paint();
    let scene = Arc::new(tree.layer_tree());
    assert_eq!(scene.programs.len(), 1, "expected 1 CompositorProgram");
    assert_eq!(
        tree.compositor_eligibility(&scene.tracks, |_| false),
        Ok(()),
        "CompositorProgram must be eligible for off-thread Raster ownership"
    );

    let size = PixelSize::new(160, 160);
    let mut raster = headless(FontLibrary::new());
    let mut target = None;
    assert!(
        raster
            .submit_shared_layers(Arc::clone(&scene), 1.0, |_| None)
            .is_ok()
    );
    let _ = render_persistent(&mut raster, &mut target, size);

    // Stage 1 (t = 150ms -> x = 50): Raster evaluates autonomously without waking UI!
    let snap1 = raster
        .sample_compositor_tracks(scene.epoch, 150.0)
        .expect("stage 1 must stay on Raster");
    assert_eq!(snap1.program_samples.len(), 1);
    let img1 = render_persistent(&mut raster, &mut target, size);
    assert_eq!(pixel(&img1, 160, 60, 10), [240, 90, 80, 255]);

    // Stage 2 (t = 250ms -> crossed 100ms Sequence boundary autonomously -> x = 50 on return!).
    let snap2 = raster
        .sample_compositor_tracks(scene.epoch, 250.0)
        .expect("stage 2 transition must execute autonomously on Raster with zero UI handoffs");
    assert!((snap2.program_samples[0].binding_values[0] - 50.0).abs() < 1e-3);

    // Iteration 2 (t = 380ms -> crossed Loop boundary autonomously -> x = 80!).
    let snap3 = raster
        .sample_compositor_tracks(scene.epoch, 380.0)
        .expect("loop wrap must execute autonomously on Raster");
    assert!((snap3.program_samples[0].binding_values[0] - 80.0).abs() < 1e-3);
    let img3 = render_persistent(&mut raster, &mut target, size);
    assert_eq!(pixel(&img3, 160, 90, 10), [240, 90, 80, 255]);

    // Handoff snapshot back to UI preserves exact sampled state seamlessly.
    tree.commit_compositor_state(&snap3);
    assert!((tree.motion_value_get(x).unwrap() - 80.0).abs() < 1e-3);
}

#[test]
fn compositor_program_runner_persists_first_frame_spring_sequence_and_diff_clamp() {
    use engine::motion::{AnimProp, DerivedOp, Easing, RestThreshold, StartPolicy, TimelineSpec};
    use engine::text::MonoShaper;
    use engine::tree::Tree;

    let mut tree = Tree::new(MonoShaper::default());
    assert!(tree.set_viewport(0.0, 0.0, 200.0, 200.0).is_ok());
    let root = tree.stack().expect("root");
    assert!(tree.set_size(root, 200.0, 200.0).is_ok());
    let box_node = tree.decorated([20, 180, 90, 255], 0.0).expect("box");
    assert!(tree.set_size(box_node, 40.0, 40.0).is_ok());
    assert!(tree.add_child(root, box_node).is_ok());
    assert!(tree.layout().is_ok());

    let x = tree.create_motion_value(0.0);
    let clamped = tree
        .create_derived_value(DerivedOp::DiffClamp {
            input: x,
            min: 0.0,
            max: 100.0,
            state: 0.0,
            last_input: Some(0.0),
        })
        .expect("diff clamp");
    assert!(
        tree.bind_motion(clamped, box_node, AnimProp::TranslateX)
            .is_ok()
    );

    // StartPolicy::FirstDisplayFrame with a > 48ms initial stall followed by Spring -> Sequence!
    let spec = TimelineSpec::Sequence(vec![
        TimelineSpec::Spring {
            target: x,
            from: Some(0.0),
            to: 100.0,
            stiffness: 600.0,
            damping: 50.0,
            mass: 1.0,
            velocity: Some(0.0),
            threshold: RestThreshold::for_prop(AnimProp::TranslateX),
        },
        TimelineSpec::Timing {
            target: x,
            from: Some(100.0),
            to: 0.0,
            duration_ms: 100.0,
            easing: Easing::Linear,
        },
    ]);
    tree.set_motion_clock(0.0);
    tree.play_timeline(
        spec,
        StartPolicy::FirstDisplayFrame,
        None,
        Vec::new(),
        Vec::new(),
    );

    assert!(tree.record_layers().is_ok());
    tree.clear_paint();
    let scene = Arc::new(tree.layer_tree());
    assert_eq!(scene.programs.len(), 1);

    let size = PixelSize::new(200, 200);
    let mut raster = headless(FontLibrary::new());
    let mut target = None;
    assert!(
        raster
            .submit_shared_layers(Arc::clone(&scene), 1.0, |_| None)
            .is_ok()
    );
    let _ = render_persistent(&mut raster, &mut target, size);

    // Frame 1 arrives 120ms late: FirstDisplayFrame shifts start to 104ms (16ms progress).
    let snap1 = raster
        .sample_compositor_tracks(scene.epoch, 120.0)
        .expect("frame 1");
    let v1 = snap1.program_samples[0].binding_values[0];
    assert!(
        v1 > 0.0,
        "expected progress after first frame stall, got {v1}"
    );

    // Frame 2 arrives at 200ms: MUST advance well past 16ms (not freeze at 16ms!).
    let snap2 = raster
        .sample_compositor_tracks(scene.epoch, 200.0)
        .expect("frame 2");
    let v2 = snap2.program_samples[0].binding_values[0];
    assert!(v2 > v1 + 10.0, "FirstDisplayFrame froze: v1={v1}, v2={v2}");

    // Advance until spring completes and sequence stage 2 runs partway back toward 0.
    let mut last_snap = snap2;
    let mut saw_return = false;
    let mut prev = v2;
    for step in 1..=80 {
        let t = 200.0 + (step as f64) * 16.0;
        let Some(snap) = raster.sample_compositor_tracks(scene.epoch, t) else {
            break;
        };
        let v = snap.program_samples[0].binding_values[0];
        if v < prev - 5.0 {
            saw_return = true;
            last_snap = snap;
            break;
        }
        prev = v;
        last_snap = snap;
    }
    assert!(
        saw_return,
        "Spring -> Sequence stage 2 must advance off-thread"
    );

    // Handoff preserves timeline state and DiffClamp history without rewinding.
    let handoff_val = last_snap.program_samples[0].binding_values[0];
    tree.commit_compositor_state(&last_snap);
    assert!((tree.motion_value_get(clamped).unwrap() - handoff_val).abs() < 1e-2);
    // Re-running a fresh runner from the committed tree state must NOT rewind back to frame 1!
    assert!(tree.record_layers().is_ok());
    tree.clear_paint();
    let resumed_scene = tree.layer_tree();
    assert_eq!(resumed_scene.programs.len(), 1);
    let next_snap = resumed_scene.programs[0]
        .sample(last_snap.target_ms + 16.0)
        .expect("continued sample");
    assert!(
        next_snap.binding_values[0] <= handoff_val + 1.0,
        "handoff rewound timeline: handoff={handoff_val}, next={}",
        next_snap.binding_values[0]
    );
}

#[test]
fn reinstall_identical_uploaded_texture_preserves_partial_redraw() {
    let mut builder = SceneBuilder::new(1);
    let changed = builder.picture(
        LayerId(0),
        [rect([10.0, 10.0, 20.0, 20.0], [200, 60, 60, 255])],
    );
    builder.picture(
        LayerId(0),
        [rect([10.0, 100.0, 180.0, 20.0], [60, 120, 200, 255])],
    );
    let tree = Arc::new(builder.tree);
    let size = PixelSize::new(200, 200);
    let mut raster = headless(FontLibrary::new());
    let mut target = None;

    let rgba = [255u8; 4 * 4 * 4];
    let Some(img) = GpuImage::from_rgba(1, 4, 4, &rgba) else {
        panic!("GpuImage::from_rgba failed");
    };
    raster.install_uploaded("asset://logo.png", &img);
    assert!(
        raster
            .submit_shared_layers(Arc::clone(&tree), 1.0, |_| None)
            .is_ok()
    );
    let _ = render_persistent(&mut raster, &mut target, size);

    // Re-installing the exact same revision must NOT bump texture_mutation_epoch.
    raster.install_uploaded("asset://logo.png", &img);
    let mut next = (*tree).clone();
    let delta = patch(
        &mut next,
        vec![changed],
        [(
            0,
            Arc::from([rect([10.0, 10.0, 20.0, 20.0], [60, 200, 90, 255])]),
        )],
    );
    assert!(
        raster
            .submit_scene(Arc::new(next), 1.0, Some(&delta), |_| None)
            .is_ok()
    );
    let _ = render_persistent(&mut raster, &mut target, size);
    let stats = raster.submit_stats().render;
    assert!(
        stats.partial_redraw,
        "re-installing unchanged uploaded image must keep partial redraw active (full_reason={:?})",
        stats.full_redraw_reason
    );
}

#[test]
fn full_redraw_culls_offscreen_layers_outside_viewport() {
    let mut builder = SceneBuilder::new(1);
    // Visible layer inside 200x200 viewport.
    builder.picture(
        LayerId(0),
        [rect([10.0, 10.0, 40.0, 40.0], [220, 80, 80, 255])],
    );
    // Offscreen layers well below viewport bottom (y = 400..700).
    for i in 0..5u16 {
        let y = 400.0 + f32::from(i) * 50.0;
        builder.picture(
            LayerId(0),
            [rect([10.0, y, 100.0, 30.0], [80, 160, 220, 255])],
        );
    }
    let tree = Arc::new(builder.tree);
    let size = PixelSize::new(200, 200);
    let mut raster = headless(FontLibrary::new());
    let mut target = None;
    assert!(raster.submit_shared_layers(tree, 1.0, |_| None).is_ok());
    let _ = render_persistent(&mut raster, &mut target, size);
    let stats = raster.submit_stats().render;
    assert!(!stats.partial_redraw);
    assert!(
        stats.layers_culled >= 5,
        "expected full redraw to frustum-cull 5 offscreen layers, got {}",
        stats.layers_culled
    );
}
