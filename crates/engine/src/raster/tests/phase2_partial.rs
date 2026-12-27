use std::sync::Arc;

use crate::motion::{AnimProp, Easing, Tween};
use crate::scene::{
    BackdropMaterial, Command, ContentMode, DropShadow, LayerId, LayerKind, LayerTree,
    SceneChanges, SceneDelta, ShaderProgram, ShaderProgramId,
};
use crate::text::MonoShaper;
use crate::tree::Tree;

use super::harness::{
    headless, pixel, rect,
    scene_builder::{SceneBuilder, patch},
};
use crate::raster::textures::GpuImage;
use crate::raster::{
    DamageRect, FontLibrary, FullRedrawReason, HeadlessTarget, PixelSize, Rasterizer,
};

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
    assert!(
        raster.submit_stats().render.partial_redraw,
        "local texture upload should partial redraw (full_reason={:?})",
        raster.submit_stats().render.full_redraw_reason
    );
    assert!(raster.submit_stats().render.damage_area_pct < 55.0);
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
    use crate::motion::{AnimProp, Easing, StartPolicy, TimelineSpec};
    use crate::text::MonoShaper;
    use crate::tree::Tree;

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
    use crate::motion::{AnimProp, DerivedOp, Easing, RestThreshold, StartPolicy, TimelineSpec};
    use crate::text::MonoShaper;
    use crate::tree::Tree;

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
fn compositor_scroll_program_samples_off_thread_and_transfers_diff_clamp_history() {
    use crate::motion::{AnimProp, DerivedOp, Extrapolate};
    use crate::scene::ScrollValueSource;
    use crate::text::MonoShaper;
    use crate::tree::Tree;

    let mut tree = Tree::new(MonoShaper::default());
    tree.set_viewport(0.0, 0.0, 200.0, 200.0).unwrap();
    let root = tree.column(0.0).unwrap();
    let header = tree.decorated([40, 120, 240, 255], 0.0).unwrap();
    tree.set_size(header, 200.0, 48.0).unwrap();
    let scroll = tree.scroll().unwrap();
    tree.set_size(scroll, 200.0, 152.0).unwrap();
    let content = tree.decorated([200, 210, 220, 255], 0.0).unwrap();
    tree.set_size(content, 200.0, 800.0).unwrap();
    tree.add_child(root, header).unwrap();
    tree.add_child(root, scroll).unwrap();
    tree.add_child(scroll, content).unwrap();
    tree.layout().unwrap();

    let paint_y = tree.create_motion_value(0.0);
    let nav_y = tree
        .create_derived_value(DerivedOp::DiffClamp {
            input: paint_y,
            min: 0.0,
            max: 48.0,
            state: 0.0,
            last_input: None,
        })
        .unwrap();
    let opacity = tree
        .create_derived_value(DerivedOp::Interpolate {
            input: paint_y,
            input_range: vec![0.0, 200.0],
            output_range: vec![1.0, 0.2],
            extrapolate_left: Extrapolate::Clamp,
            extrapolate_right: Extrapolate::Clamp,
        })
        .unwrap();
    tree.bind_scroll_value(scroll, ScrollValueSource::PaintY, paint_y)
        .unwrap();
    tree.bind_motion(nav_y, header, AnimProp::TranslateY)
        .unwrap();
    tree.bind_motion(opacity, header, AnimProp::Opacity)
        .unwrap();

    tree.tick_motions(0.0);
    tree.set_scroll_offset(scroll, 0.0, 40.0).unwrap();
    tree.arm_fling(scroll, 0.0, -1.5).unwrap();
    tree.record_layers().unwrap();
    tree.clear_paint();

    let scene = Arc::new(tree.layer_tree());
    assert_eq!(scene.scroll_programs.len(), 1);
    let mut raster = headless(FontLibrary::new());
    raster
        .submit_shared_layers(Arc::clone(&scene), 1.0, |_| None)
        .unwrap();

    let snap1 = raster
        .sample_compositor_tracks(scene.epoch, 16.0)
        .expect("sample 1");
    let snap2 = raster
        .sample_compositor_tracks(scene.epoch, 32.0)
        .expect("sample 2");
    assert_eq!(snap2.scroll_program_samples.len(), 1);
    assert!(
        snap2.scroll_program_samples[0].binding_values[0]
            >= snap1.scroll_program_samples[0].binding_values[0]
    );
    assert!(
        snap2.scroll_program_samples[0].binding_values[1]
            <= snap1.scroll_program_samples[0].binding_values[1]
    );

    // Re-submitting a compatible scene preserves DiffClamp history instead of resetting to 0.
    let saved_diff = snap2.scroll_program_samples[0].diff_clamp_states[0].1;
    raster
        .submit_shared_layers(Arc::clone(&scene), 1.0, |_| None)
        .unwrap();
    let snap3 = raster
        .sample_compositor_tracks(scene.epoch, 48.0)
        .expect("sample 3");
    assert!(
        snap3.scroll_program_samples[0].diff_clamp_states[0].1 >= saved_diff - 1e-3,
        "DiffClamp state reset on compatible re-submit: before={saved_diff}, after={}",
        snap3.scroll_program_samples[0].diff_clamp_states[0].1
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

fn render_fresh_at_time(
    tree: &Arc<LayerTree>,
    scale: f32,
    size: PixelSize,
    first_ms: f64,
    time_ms: f64,
    uploads: &[(&str, &GpuImage)],
) -> Vec<u8> {
    let mut full = headless(FontLibrary::new());
    full.set_render_time_ms(first_ms);
    full.set_render_time_ms(time_ms);
    for (src, img) in uploads {
        full.install_uploaded(src, img);
    }
    if let Err(err) = full.submit_shared_layers(Arc::clone(tree), scale, |_| None) {
        panic!("fresh submit failed: {err:?}");
    }
    match full.render_rgba(size) {
        Ok(px) => px,
        Err(err) => panic!("fresh render failed: {err:?}"),
    }
}

const ANIMATED_PULSE_SKSL: &str = r#"
    uniform float2 iResolution;
    uniform float iTime;
    half4 main(float2 coord) {
        float2 uv = coord / max(iResolution, float2(1.0));
        float pulse = fract(iTime * 0.75);
        return half4(pulse, uv.x, uv.y, 1.0);
    }
"#;

const STATIC_TEX_SKSL: &str = r#"
    uniform shader iTex;
    half4 main(float2 coord) {
        return iTex.eval(coord);
    }
"#;

/// M6-1: Static list + bottom 48x48 `iTime` shader keeps partial redraw across 5 consecutive
/// same-revision frames with 0 pixel diff vs full redraw.
#[test]
fn local_damage_animated_shader_5_consecutive_frames_pixel_exact() {
    use super::harness::scene_builder::{effect, shader};

    let mut builder = SceneBuilder::new(1);
    builder.tree.shader_programs = [shader(1, ANIMATED_PULSE_SKSL, true)].into();
    builder.layer(
        Some(LayerId(0)),
        LayerKind::Fill {
            bounds: [0.0, 0.0, 240.0, 320.0],
            radius: 0.0,
            corners: None,
            color: [0.06, 0.08, 0.12, 1.0],
        },
    );
    for i in 0..8u16 {
        let y = 8.0 + f32::from(i) * 28.0;
        builder.picture(
            LayerId(0),
            [rect([12.0, y, 216.0, 20.0], [34, 48, 70, 255])],
        );
    }
    builder.picture(LayerId(0), [effect(1, [96.0, 260.0, 48.0, 48.0], &[], &[])]);

    let tree = Arc::new(builder.tree);
    let size = PixelSize::new(240, 320);
    let mut raster = headless(FontLibrary::new());
    let mut target = None;

    raster.set_render_time_ms(1000.0);
    assert!(
        raster
            .submit_shared_layers(Arc::clone(&tree), 1.0, |_| None)
            .is_ok()
    );
    let first = render_persistent(&mut raster, &mut target, size);
    assert_eq!(
        first,
        render_fresh_at_time(&tree, 1.0, size, 1000.0, 1000.0, &[])
    );

    for step in 1..=5u32 {
        let t = 1000.0 + f64::from(step) * 200.0;
        raster.set_render_time_ms(t);
        let partial = render_persistent(&mut raster, &mut target, size);
        let stats = raster.submit_stats().render;
        assert!(
            stats.partial_redraw,
            "step {step} expected partial redraw, got {:?}",
            stats.full_redraw_reason
        );
        assert!(
            stats.damage_area_pct < 10.0,
            "step {step} expected small damage area for 48x48 shader, got {}%",
            stats.damage_area_pct
        );
        let expected = render_fresh_at_time(&tree, 1.0, size, 1000.0, t, &[]);
        assert_eq!(
            max_diff(&partial, &expected),
            0,
            "step {step} animated shader partial redraw must be bit-exact vs full"
        );
    }
}

/// M6-2: Static page + one GPU view producing distinct frames takes local partial redraw
/// with 0 pixel diff vs full redraw.
#[test]
fn local_damage_gpu_view_update_pixel_exact() {
    use crate::raster::{GpuContext, GpuViewError, GpuViewFrame, GpuViewId, GpuViewProducer};

    struct ColorView {
        step: u8,
    }

    impl GpuViewProducer for ColorView {
        fn prepare_or_render(
            &mut self,
            ctx: &mut GpuContext<'_>,
            _size: PixelSize,
            _time_ms: f64,
        ) -> Result<GpuViewFrame, GpuViewError> {
            self.step = self.step.wrapping_add(1);
            let color = match self.step {
                1 => skia_safe::Color::from_argb(255, 220, 60, 80),
                2 => skia_safe::Color::from_argb(255, 40, 210, 120),
                _ => skia_safe::Color::from_argb(255, 70, 140, 250),
            };
            ctx.canvas().clear(color);
            Ok(GpuViewFrame::Rendered)
        }
    }

    let view_id = GpuViewId::new("ticker_chart").unwrap_or_else(|err| panic!("{err}"));
    let source: Arc<str> = Arc::from(view_id.source());

    let mut builder = SceneBuilder::new(1);
    builder.layer(
        Some(LayerId(0)),
        LayerKind::Fill {
            bounds: [0.0, 0.0, 240.0, 240.0],
            radius: 0.0,
            corners: None,
            color: [0.07, 0.09, 0.13, 1.0],
        },
    );
    for i in 0..5u16 {
        let y = 10.0 + f32::from(i) * 24.0;
        builder.picture(
            LayerId(0),
            [rect([12.0, y, 216.0, 16.0], [40, 52, 74, 255])],
        );
    }
    builder.picture(
        LayerId(0),
        [Command::Image {
            x: 160.0,
            y: 160.0,
            w: 48.0,
            h: 48.0,
            source: Arc::clone(&source),
            mode: ContentMode::Fill,
            natural_size: None,
            tint: None,
            required: true,
        }],
    );
    let tree = Arc::new(builder.tree);
    let size = PixelSize::new(240, 240);

    let mut raster = headless(FontLibrary::new());
    let mut target = None;
    assert!(
        raster
            .register_gpu_view(view_id, ColorView { step: 0 })
            .is_ok()
    );
    assert!(
        raster
            .submit_shared_layers(Arc::clone(&tree), 1.0, |_| None)
            .is_ok()
    );
    let frame1 = render_persistent(&mut raster, &mut target, size);
    assert_eq!(pixel(&frame1, 240, 184, 184), [220, 60, 80, 255]);

    // Second render refreshes the GPU view only -> partial redraw covering [160, 160, 48, 48]!
    let frame2 = render_persistent(&mut raster, &mut target, size);
    let stats = raster.submit_stats().render;
    assert!(
        stats.partial_redraw,
        "GPU view update should partial redraw, got {:?}",
        stats.full_redraw_reason
    );
    assert!(stats.damage_area_pct < 15.0);
    assert_eq!(pixel(&frame2, 240, 184, 184), [40, 210, 120, 255]);

    // Compare against a full redraw producing the same green frame via the real GpuView path.
    let mut full = headless(FontLibrary::new());
    let ref_view_id = GpuViewId::new("ticker_chart").unwrap_or_else(|err| panic!("{err}"));
    assert!(
        full.register_gpu_view(ref_view_id, ColorView { step: 1 })
            .is_ok()
    );
    assert!(
        full.submit_shared_layers(Arc::clone(&tree), 1.0, |_| None)
            .is_ok()
    );
    let expected = full
        .render_rgba(size)
        .unwrap_or_else(|err| panic!("{err:?}"));
    assert_eq!(max_diff(&frame2, &expected), 0);
}

#[test]
fn gpu_view_unchanged_and_linear_float_preserve_retained_backing() {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use crate::raster::{
        GpuContext, GpuViewError, GpuViewFormat, GpuViewFrame, GpuViewId, GpuViewProducer,
    };

    struct ControlledView {
        mode: Arc<AtomicUsize>,
        render_calls: Arc<AtomicUsize>,
    }

    impl GpuViewProducer for ControlledView {
        fn format(&self) -> GpuViewFormat {
            GpuViewFormat::LinearFloat
        }

        fn needs_redraw(&self, _size: PixelSize, _time_ms: f64) -> bool {
            self.mode.load(Ordering::Acquire) != 1
        }

        fn prepare_or_render(
            &mut self,
            ctx: &mut GpuContext<'_>,
            _size: PixelSize,
            _time_ms: f64,
        ) -> Result<GpuViewFrame, GpuViewError> {
            self.render_calls.fetch_add(1, Ordering::AcqRel);
            match self.mode.load(Ordering::Acquire) {
                0 => {
                    ctx.canvas()
                        .clear(skia_safe::Color::from_argb(255, 200, 80, 60));
                    Ok(GpuViewFrame::Rendered)
                }
                2 => Ok(GpuViewFrame::Unchanged),
                _ => {
                    ctx.canvas()
                        .clear(skia_safe::Color::from_argb(255, 40, 190, 230));
                    Ok(GpuViewFrame::Rendered)
                }
            }
        }
    }

    let mode = Arc::new(AtomicUsize::new(0));
    let render_calls = Arc::new(AtomicUsize::new(0));
    let view_id = GpuViewId::new("linear_float_view").unwrap_or_else(|err| panic!("{err}"));
    let source: Arc<str> = Arc::from(view_id.source());

    let mut builder = SceneBuilder::new(1);
    builder.layer(
        Some(LayerId(0)),
        LayerKind::Fill {
            bounds: [0.0, 0.0, 120.0, 120.0],
            radius: 0.0,
            corners: None,
            color: [0.05, 0.06, 0.09, 1.0],
        },
    );
    builder.picture(
        LayerId(0),
        [Command::Image {
            x: 20.0,
            y: 20.0,
            w: 40.0,
            h: 40.0,
            source,
            mode: ContentMode::Fill,
            natural_size: None,
            tint: None,
            required: true,
        }],
    );
    let tree = Arc::new(builder.tree);
    let size = PixelSize::new(120, 120);

    let mut raster = headless(FontLibrary::new());
    let mut target = None;
    assert!(
        raster
            .register_gpu_view(
                view_id,
                ControlledView {
                    mode: Arc::clone(&mode),
                    render_calls: Arc::clone(&render_calls),
                },
            )
            .is_ok()
    );
    assert!(
        raster
            .submit_shared_layers(Arc::clone(&tree), 1.0, |_| None)
            .is_ok()
    );

    // Frame 1: initial LinearFloat RGBAF16 render.
    let frame1 = render_persistent(&mut raster, &mut target, size);
    assert_eq!(render_calls.load(Ordering::Acquire), 1);
    let p1 = pixel(&frame1, 120, 40, 40);
    assert!(
        p1[0] > 180 && p1[2] < 80,
        "expected warm red-orange pixel, got {p1:?}"
    );

    // Frame 2: needs_redraw() == false -> skips prepare_or_render AND DamageRect::Empty!
    mode.store(1, Ordering::Release);
    let frame2 = render_persistent(&mut raster, &mut target, size);
    assert_eq!(render_calls.load(Ordering::Acquire), 1);
    assert_eq!(raster.submit_stats().damage, DamageRect::Empty);
    assert_eq!(frame2, frame1);

    // Frame 3: prepare_or_render returns Ok(GpuViewFrame::Unchanged) -> DamageRect::Empty!
    mode.store(2, Ordering::Release);
    let frame3 = render_persistent(&mut raster, &mut target, size);
    assert_eq!(render_calls.load(Ordering::Acquire), 2);
    assert_eq!(raster.submit_stats().damage, DamageRect::Empty);
    assert_eq!(frame3, frame1);

    // Frame 4: producer draws new color -> partial redraw updates only the GPU view rect.
    mode.store(3, Ordering::Release);
    let frame4 = render_persistent(&mut raster, &mut target, size);
    assert_eq!(render_calls.load(Ordering::Acquire), 3);
    assert!(raster.submit_stats().render.partial_redraw);
    assert_ne!(raster.submit_stats().damage, DamageRect::Empty);
    let p4 = pixel(&frame4, 120, 40, 40);
    assert!(
        p4[2] > 200 && p4[0] < 60,
        "expected cyan-blue pixel, got {p4:?}"
    );
}

/// M6-3: Shared texture used by both a top-left `Image` and a static `ShaderEffect`
/// updates both regions on `install_uploaded` with partial redraw and 0 pixel diff vs full.
#[test]
fn local_damage_shared_texture_image_and_static_shader_pixel_exact() {
    use super::harness::scene_builder::{effect, shader};

    let uri: Arc<str> = Arc::from("https://cdn.example.com/shared-swatch.png");
    let mut builder = SceneBuilder::new(1);
    builder.tree.shader_programs = [shader(2, STATIC_TEX_SKSL, false)].into();
    builder.layer(
        Some(LayerId(0)),
        LayerKind::Fill {
            bounds: [0.0, 0.0, 240.0, 240.0],
            radius: 0.0,
            corners: None,
            color: [0.05, 0.07, 0.11, 1.0],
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
    builder.picture(
        LayerId(0),
        [effect(2, [110.0, 90.0, 32.0, 32.0], &[], &[uri.as_ref()])],
    );
    let tree = Arc::new(builder.tree);
    let size = PixelSize::new(240, 240);
    let mut raster = headless(FontLibrary::new());
    let mut target = None;
    assert!(
        raster
            .submit_shared_layers(Arc::clone(&tree), 1.0, |_| None)
            .is_ok()
    );
    let _ = render_persistent(&mut raster, &mut target, size);

    let teal_rgba = [20u8, 210, 190, 255].repeat(32 * 32);
    let teal_img = GpuImage::from_rgba(1, 32, 32, &teal_rgba).unwrap_or_else(|| panic!("img"));
    raster.install_uploaded(&uri, &teal_img);
    let partial = render_persistent(&mut raster, &mut target, size);
    let stats = raster.submit_stats().render;
    assert!(
        stats.partial_redraw,
        "shared texture update should partial redraw, got {:?}",
        stats.full_redraw_reason
    );
    let expected = render_fresh_at_time(&tree, 1.0, size, 0.0, 0.0, &[(&uri, &teal_img)]);
    assert_eq!(max_diff(&partial, &expected), 0);
    assert_eq!(pixel(&partial, 240, 32, 32), [20, 210, 190, 255]);
    assert_eq!(pixel(&partial, 240, 126, 106), [20, 210, 190, 255]);
}

/// M6-4: Animated shader and uploaded image inside Picture-level `PushBlur` / `PushDropShadow`
/// expand conservatively to the full Picture halo with 0 pixel diff vs full redraw.
#[test]
fn local_damage_picture_internal_blur_and_drop_shadow_pixel_exact() {
    use super::harness::scene_builder::{effect, shader};

    let uri: Arc<str> = Arc::from("https://cdn.example.com/blur-icon.png");
    let mut builder = SceneBuilder::new(1);
    builder.tree.shader_programs = [shader(3, ANIMATED_PULSE_SKSL, true)].into();
    builder.layer(
        Some(LayerId(0)),
        LayerKind::Fill {
            bounds: [0.0, 0.0, 280.0, 280.0],
            radius: 0.0,
            corners: None,
            color: [0.05, 0.07, 0.11, 1.0],
        },
    );
    builder.picture(
        LayerId(0),
        vec![
            Command::PushBlur {
                x: 20.0,
                y: 20.0,
                w: 36.0,
                h: 36.0,
                sigma: 4.0,
            },
            effect(3, [20.0, 20.0, 36.0, 36.0], &[], &[]),
            Command::Pop,
        ],
    );
    builder.picture(
        LayerId(0),
        vec![
            Command::PushDropShadow {
                x: 40.0,
                y: 90.0,
                w: 32.0,
                h: 32.0,
                shadows: Arc::from([DropShadow {
                    offset: [8.0, 10.0],
                    blur_sigma: 4.0,
                    color: [255, 40, 120, 220],
                }]),
            },
            Command::Image {
                x: 40.0,
                y: 90.0,
                w: 32.0,
                h: 32.0,
                source: Arc::clone(&uri),
                mode: ContentMode::Fill,
                natural_size: None,
                tint: None,
                required: false,
            },
            Command::Pop,
        ],
    );
    let tree = Arc::new(builder.tree);
    let size = PixelSize::new(280, 280);

    let mut raster = headless(FontLibrary::new());
    let mut target = None;
    raster.set_render_time_ms(1000.0);
    assert!(
        raster
            .submit_shared_layers(Arc::clone(&tree), 1.0, |_| None)
            .is_ok()
    );
    let _ = render_persistent(&mut raster, &mut target, size);

    let gold_rgba = [250u8, 200, 40, 255].repeat(16 * 16);
    let gold_img = GpuImage::from_rgba(1, 16, 16, &gold_rgba).unwrap_or_else(|| panic!("img"));
    raster.install_uploaded(&uri, &gold_img);
    raster.set_render_time_ms(1400.0);
    let partial = render_persistent(&mut raster, &mut target, size);
    assert!(
        raster.submit_stats().render.partial_redraw,
        "expected partial redraw for localized blurred/shadowed dynamic content"
    );
    let expected = render_fresh_at_time(&tree, 1.0, size, 1000.0, 1400.0, &[(&uri, &gold_img)]);
    assert_eq!(max_diff(&partial, &expected), 0);
}

/// M6-5: `BackdropBlur` overlapping an animated shader updates via fixed-point backdrop
/// propagation with 0 pixel diff vs full redraw (no stale frosted pixels).
#[test]
fn local_damage_backdrop_blur_over_animated_shader_pixel_exact() {
    use super::harness::scene_builder::{effect, shader};

    let mut builder = SceneBuilder::new(1);
    builder.tree.shader_programs = [shader(4, ANIMATED_PULSE_SKSL, true)].into();
    builder.layer(
        Some(LayerId(0)),
        LayerKind::Fill {
            bounds: [0.0, 0.0, 240.0, 240.0],
            radius: 0.0,
            corners: None,
            color: [0.05, 0.07, 0.12, 1.0],
        },
    );
    builder.picture(LayerId(0), [effect(4, [20.0, 150.0, 48.0, 48.0], &[], &[])]);
    builder.layer(
        Some(LayerId(0)),
        LayerKind::BackdropBlur {
            x: 40.0,
            y: 165.0,
            w: 80.0,
            h: 40.0,
            sigma: 6.0,
        },
    );

    let tree = Arc::new(builder.tree);
    let size = PixelSize::new(240, 240);
    let mut raster = headless(FontLibrary::new());
    let mut target = None;
    raster.set_render_time_ms(1000.0);
    assert!(
        raster
            .submit_shared_layers(Arc::clone(&tree), 1.0, |_| None)
            .is_ok()
    );
    let _ = render_persistent(&mut raster, &mut target, size);

    raster.set_render_time_ms(1500.0);
    let partial = render_persistent(&mut raster, &mut target, size);
    assert!(
        raster.submit_stats().render.partial_redraw,
        "expected partial redraw for localized animated shader + overlapping backdrop"
    );
    let expected = render_fresh_at_time(&tree, 1.0, size, 1000.0, 1500.0, &[]);
    assert_eq!(max_diff(&partial, &expected), 0);
}

/// M6-6: Perspective `TransformMatrix` wrapping an animated shader conservatively falls back
/// to `FullRedrawReason::DynamicContent` with 0 pixel diff.
#[test]
fn local_damage_perspective_animated_shader_falls_back_to_full() {
    use super::harness::scene_builder::{effect, shader};

    let mut builder = SceneBuilder::new(1);
    builder.tree.shader_programs = [shader(5, ANIMATED_PULSE_SKSL, true)].into();
    let persp = builder.layer(
        Some(LayerId(0)),
        LayerKind::TransformMatrix {
            matrix: [
                1.0, 0.0, 0.0, 0.0, // col 0
                0.0, 1.0, 0.0, 0.002, // col 1 (perspective w)
                0.0, 0.0, 1.0, 0.0, // col 2
                20.0, 20.0, 0.0, 1.0, // col 3
            ],
            backface_hidden: false,
        },
    );
    builder.picture(persp, [effect(5, [0.0, 0.0, 48.0, 48.0], &[], &[])]);

    let tree = Arc::new(builder.tree);
    let size = PixelSize::new(200, 200);
    let mut raster = headless(FontLibrary::new());
    let mut target = None;
    raster.set_render_time_ms(1000.0);
    assert!(
        raster
            .submit_shared_layers(Arc::clone(&tree), 1.0, |_| None)
            .is_ok()
    );
    let _ = render_persistent(&mut raster, &mut target, size);

    raster.set_render_time_ms(1350.0);
    let out = render_persistent(&mut raster, &mut target, size);
    let stats = raster.submit_stats().render;
    assert!(!stats.partial_redraw);
    assert_eq!(stats.full_redraw_reason, FullRedrawReason::DynamicContent);
    let expected = render_fresh_at_time(&tree, 1.0, size, 1000.0, 1350.0, &[]);
    assert_eq!(max_diff(&out, &expected), 0);
}

/// M6-7: Two retained targets consuming interleaved `install_uploaded` updates track their own
/// `valid_texture_epoch` independently, and overflowing `MAX_TEXTURE_LOG` falls back to `Full`.
#[test]
fn local_damage_two_backings_interleaved_and_log_overflow_fallback() {
    let uri_a: Arc<str> = Arc::from("https://cdn.example.com/a.png");
    let uri_b: Arc<str> = Arc::from("https://cdn.example.com/b.png");
    let mut builder = SceneBuilder::new(1);
    builder.layer(
        Some(LayerId(0)),
        LayerKind::Fill {
            bounds: [0.0, 0.0, 200.0, 200.0],
            radius: 0.0,
            corners: None,
            color: [0.06, 0.07, 0.1, 1.0],
        },
    );
    builder.picture(
        LayerId(0),
        [Command::Image {
            x: 16.0,
            y: 16.0,
            w: 32.0,
            h: 32.0,
            source: Arc::clone(&uri_a),
            mode: ContentMode::Fill,
            natural_size: None,
            tint: None,
            required: false,
        }],
    );
    builder.picture(
        LayerId(0),
        [Command::Image {
            x: 80.0,
            y: 80.0,
            w: 32.0,
            h: 32.0,
            source: Arc::clone(&uri_b),
            mode: ContentMode::Fill,
            natural_size: None,
            tint: None,
            required: false,
        }],
    );
    let tree = Arc::new(builder.tree);
    let size = PixelSize::new(200, 200);
    let mut raster = headless(FontLibrary::new());
    let mut target_1 = None;
    let mut target_2 = None;

    assert!(
        raster
            .submit_shared_layers(Arc::clone(&tree), 1.0, |_| None)
            .is_ok()
    );
    let _ = render_persistent(&mut raster, &mut target_1, size);
    let _ = render_persistent(&mut raster, &mut target_2, size);

    // Update A, render target_1 ONLY (target_2 stays behind at old epoch).
    let red_img =
        GpuImage::from_rgba(1, 8, 8, &[230u8, 60, 60, 255].repeat(64)).unwrap_or_else(|| panic!());
    raster.install_uploaded(&uri_a, &red_img);
    let t1_a = render_persistent(&mut raster, &mut target_1, size);
    assert!(raster.submit_stats().render.partial_redraw);
    assert_eq!(pixel(&t1_a, 200, 32, 32), [230, 60, 60, 255]);

    // Update B, render target_2 (must catch up with BOTH A and B!).
    let blue_img =
        GpuImage::from_rgba(1, 8, 8, &[60u8, 120, 240, 255].repeat(64)).unwrap_or_else(|| panic!());
    raster.install_uploaded(&uri_b, &blue_img);
    let t2_ab = render_persistent(&mut raster, &mut target_2, size);
    assert!(raster.submit_stats().render.partial_redraw);
    let expected_ab = render_fresh_at_time(
        &tree,
        1.0,
        size,
        0.0,
        0.0,
        &[(&uri_a, &red_img), (&uri_b, &blue_img)],
    );
    assert_eq!(max_diff(&t2_ab, &expected_ab), 0);

    // Render target_1 again (must pick up B!).
    let t1_ab = render_persistent(&mut raster, &mut target_1, size);
    assert!(raster.submit_stats().render.partial_redraw);
    assert_eq!(max_diff(&t1_ab, &expected_ab), 0);

    // Overflow MAX_TEXTURE_LOG (128) with unrelated uploads -> safe FullRedrawReason::DynamicContent!
    for i in 0..140u8 {
        let img =
            GpuImage::from_rgba(1, 2, 2, &[i, 100, 150, 255].repeat(4)).unwrap_or_else(|| panic!());
        raster.install_uploaded(&format!("https://cdn.example.com/spam-{i}.png"), &img);
    }
    let after_overflow = render_persistent(&mut raster, &mut target_1, size);
    let stats = raster.submit_stats().render;
    assert!(!stats.partial_redraw);
    assert_eq!(stats.full_redraw_reason, FullRedrawReason::DynamicContent);
    assert_eq!(max_diff(&after_overflow, &expected_ab), 0);
}

/// Dynamic content outside an outer clip whose ancestor `DropShadow` casts into the clip
/// must still trigger damage and match a full redraw pixel-for-pixel.
#[test]
fn clipped_drop_shadow_from_off_clip_dynamic_shader_refreshes_shadow() {
    let mut builder = SceneBuilder::new(1);
    builder.tree.shader_programs = [ShaderProgram {
        id: ShaderProgramId(1),
        source: Arc::from(
            "uniform float iTime; half4 main(float2 coord) { return half4(1.0, 0.0, 0.0, fract(iTime * 0.75)); }",
        ),
        animated: true,
    }]
    .into();
    let clip = builder.layer(
        Some(LayerId(0)),
        LayerKind::Clip {
            x: 50.0,
            y: 5.0,
            w: 120.0,
            h: 100.0,
            corner_radius: 0.0,
        },
    );
    let shadow = builder.layer(
        Some(clip),
        LayerKind::DropShadow {
            x: 0.0,
            y: 0.0,
            w: 180.0,
            h: 120.0,
            shadows: Arc::from([DropShadow {
                offset: [60.0, 0.0],
                blur_sigma: 2.0,
                color: [0, 255, 0, 255],
            }]),
        },
    );
    builder.layer(
        Some(shadow),
        LayerKind::Fill {
            bounds: [85.0, 70.0, 30.0, 10.0],
            radius: 0.0,
            corners: None,
            color: [0.0, 0.0, 1.0, 1.0],
        },
    );
    builder.picture(
        shadow,
        [Command::ShaderEffect {
            bounds: [10.0, 20.0, 30.0, 30.0],
            shader: ShaderProgramId(1),
            uniforms: Arc::from([]),
            textures: Arc::from([]),
        }],
    );

    let tree = Arc::new(builder.tree);
    let size = PixelSize::new(200, 150);
    let mut raster = headless(FontLibrary::new());
    let mut target = None;

    raster.set_render_time_ms(1000.0);
    assert!(
        raster
            .submit_shared_layers(Arc::clone(&tree), 1.0, |_| None)
            .is_ok()
    );
    let _ = render_persistent(&mut raster, &mut target, size);

    raster.set_render_time_ms(2000.0);
    let partial = render_persistent(&mut raster, &mut target, size);
    assert_ne!(
        raster.submit_stats().damage,
        DamageRect::Empty,
        "off-clip animated shader with in-clip drop shadow must produce non-empty damage"
    );
    let full = raster.render_rgba(size).expect("full redraw");
    assert_eq!(max_diff(&partial, &full), 0);
}

/// Clipped `iBackdrop` shader sampling across its clip boundary must invalidate when background
/// pixels outside the clip change.
#[test]
fn clipped_backdrop_shader_sampling_across_clip_boundary_refreshes() {
    let mut builder = SceneBuilder::new(1);
    builder.tree.shader_programs = [
        ShaderProgram {
            id: ShaderProgramId(1),
            source: Arc::from(
                "uniform float iTime; half4 main(float2 coord) { return half4(fract(iTime * 0.75), 0.0, 0.0, 1.0); }",
            ),
            animated: true,
        },
        ShaderProgram {
            id: ShaderProgramId(2),
            source: Arc::from(
                "uniform shader iBackdrop; half4 main(float2 p) { return iBackdrop.eval(p - float2(25.0, 0.0)); }",
            ),
            animated: false,
        },
    ]
    .into();
    builder.picture(
        LayerId(0),
        [Command::ShaderEffect {
            bounds: [25.0, 20.0, 15.0, 30.0],
            shader: ShaderProgramId(1),
            uniforms: Arc::from([]),
            textures: Arc::from([]),
        }],
    );
    let clip = builder.layer(
        Some(LayerId(0)),
        LayerKind::Clip {
            x: 50.0,
            y: 5.0,
            w: 120.0,
            h: 100.0,
            corner_radius: 0.0,
        },
    );
    builder.picture(
        clip,
        [Command::ShaderEffect {
            bounds: [50.0, 20.0, 15.0, 30.0],
            shader: ShaderProgramId(2),
            uniforms: Arc::from([]),
            textures: Arc::from([Arc::from(crate::scene::BACKDROP_TEXTURE)]),
        }],
    );

    let tree = Arc::new(builder.tree);
    let size = PixelSize::new(200, 150);
    let mut raster = headless(FontLibrary::new());
    let mut target = None;

    raster.set_render_time_ms(1000.0);
    assert!(
        raster
            .submit_shared_layers(Arc::clone(&tree), 1.0, |_| None)
            .is_ok()
    );
    let _ = render_persistent(&mut raster, &mut target, size);

    raster.set_render_time_ms(2000.0);
    let partial = render_persistent(&mut raster, &mut target, size);
    assert!(
        raster.submit_stats().render.partial_redraw,
        "expected partial redraw for localized backdrop update"
    );
    let full = raster.render_rgba(size).expect("full redraw");
    assert_eq!(max_diff(&partial, &full), 0);
}
