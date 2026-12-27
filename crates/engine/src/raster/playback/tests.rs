use super::*;
use crate::scene::{
    BoxShadow, Command, Layer, LayerId, LayerKind, LayerTree, Picture, PictureId, StrokeLineStyle,
};

fn push_layer(
    tree: &mut LayerTree,
    tails: &mut Vec<Option<LayerId>>,
    parent: Option<LayerId>,
    kind: LayerKind,
) -> LayerId {
    let id = LayerId(u32::try_from(tree.layers.len()).unwrap());
    if let Some(parent) = parent {
        let index = parent.0 as usize;
        if let Some(tail) = tails[index].replace(id) {
            tree.layers[tail.0 as usize].next = Some(id);
        } else {
            tree.layers[index].first_child = Some(id);
        }
    }
    tails.push(None);
    tree.layers.push(Layer {
        kind,
        parent,
        first_child: None,
        next: None,
    });
    id
}

#[test]
fn compute_platform_view_slices_splits_around_nested_views() {
    let fill = |x: f32| LayerKind::Fill {
        bounds: [x, 0.0, 10.0, 10.0],
        radius: 0.0,
        corners: None,
        color: [1.0, 1.0, 1.0, 1.0],
    };

    // No platform views -> empty slice list.
    let mut tree = LayerTree::empty();
    let mut tails = Vec::new();
    let root = push_layer(
        &mut tree,
        &mut tails,
        None,
        LayerKind::Offset { x: 0.0, y: 0.0 },
    );
    push_layer(&mut tree, &mut tails, Some(root), fill(0.0));
    assert!(compute_platform_view_slices(&tree).is_empty());

    // Two platform views nested under a container yield 3 slices, with ancestors in every used slice.
    let mut tree = LayerTree::empty();
    let mut tails = Vec::new();
    let root = push_layer(
        &mut tree,
        &mut tails,
        None,
        LayerKind::Offset { x: 0.0, y: 0.0 },
    );
    let back = push_layer(&mut tree, &mut tails, Some(root), fill(0.0));
    let group = push_layer(
        &mut tree,
        &mut tails,
        Some(root),
        LayerKind::Opacity {
            x: 0.0,
            y: 0.0,
            w: 100.0,
            h: 100.0,
            alpha: 200,
        },
    );
    let view1_mid = push_layer(&mut tree, &mut tails, Some(group), fill(10.0));
    let _view1 = push_layer(
        &mut tree,
        &mut tails,
        Some(group),
        LayerKind::PlatformView {
            node: 101,
            bounds: [0.0, 0.0, 100.0, 100.0],
        },
    );
    let between = push_layer(&mut tree, &mut tails, Some(group), fill(20.0));
    let _view2 = push_layer(
        &mut tree,
        &mut tails,
        Some(root),
        LayerKind::PlatformView {
            node: 102,
            bounds: [0.0, 0.0, 50.0, 50.0],
        },
    );
    let front = push_layer(&mut tree, &mut tails, Some(root), fill(30.0));

    let slices = compute_platform_view_slices(&tree);
    assert_eq!(slices.len(), 3);
    assert!(slices[0].contains(&root));
    assert!(slices[0].contains(&back));
    assert!(slices[0].contains(&group));
    assert!(slices[0].contains(&view1_mid));
    assert!(!slices[0].contains(&between));
    assert!(!slices[0].contains(&front));

    assert!(slices[1].contains(&root));
    assert!(slices[1].contains(&group));
    assert!(slices[1].contains(&between));
    assert!(!slices[1].contains(&back));
    assert!(!slices[1].contains(&front));

    assert!(slices[2].contains(&root));
    assert!(slices[2].contains(&front));
    assert!(!slices[2].contains(&group));
}

#[test]
fn gaussian_shadow_cache_reuses_blurred_image_and_tracks_passes() {
    let Some(mut surface) = skia_safe::surfaces::raster_n32_premul((128, 128)) else {
        panic!("failed to create raster test surface");
    };
    let fonts = FontLibrary::default();
    let textures = FxHashMap::default();
    let mut effects = RuntimeEffectCache::default();
    let mut path_cache = crate::raster::canvas2d::SkPathCache::default();
    let mut text_cache = TextPlaybackCache::default();
    let mut shadows = ShadowCache::default();
    let overrides = FxHashMap::default();
    let uniforms = FxHashMap::default();

    let make_tree = |x: f32, y: f32| {
        let mut tree = LayerTree::empty();
        let picture_id = PictureId(1);
        tree.pictures.push(Arc::new(Picture::new(
            picture_id,
            1,
            (0.0, 0.0),
            Arc::from([Command::Rect {
                x,
                y,
                w: 40.0,
                h: 24.0,
                corner_radius: 6.0,
                color: [255, 255, 255, 255],
                stroke_width: 0.0,
                stroke_color: [0, 0, 0, 0],
                stroke_style: StrokeLineStyle::Solid,
                gradient: None,
                shadow: None,
                box_shadows: Arc::from([BoxShadow {
                    offset: [0.0, 2.0],
                    blur_sigma: 2.0,
                    spread: 0.0,
                    color: [0, 0, 0, 80],
                    inset: false,
                }]),
            }]),
        )));
        tree.layers.push(Layer {
            kind: LayerKind::Picture {
                picture: picture_id,
            },
            parent: None,
            first_child: None,
            next: None,
        });
        tree
    };

    let first = render_tree(
        &mut surface,
        &make_tree(16.0, 16.0),
        None,
        &fonts,
        &textures,
        &mut effects,
        &mut path_cache,
        &mut text_cache,
        &mut shadows,
        None,
        &overrides,
        &uniforms,
        None,
        None,
        1.0,
        PixelSize::new(128, 128),
        0.0,
    );
    assert_eq!(first.stats.offscreen_passes, 1);
    assert_eq!(first.stats.passes, 2);

    // Second render at a different (x, y) position with identical shape/sigma/color hits cache.
    let second = render_tree(
        &mut surface,
        &make_tree(40.0, 48.0),
        None,
        &fonts,
        &textures,
        &mut effects,
        &mut path_cache,
        &mut text_cache,
        &mut shadows,
        None,
        &overrides,
        &uniforms,
        None,
        None,
        1.0,
        PixelSize::new(128, 128),
        0.0,
    );
    assert_eq!(second.stats.offscreen_passes, 0);
    assert_eq!(second.stats.passes, 1);
}

#[test]
fn tapered_backdrop_blur_and_material_blur_underlying_pixels() {
    use crate::scene::BackdropMaterial;
    use skia_safe::{AlphaType, ColorSpace, ColorType, ImageInfo};

    let (w, h) = (64usize, 64usize);
    let info = ImageInfo::new(
        (64, 64),
        ColorType::RGBA8888,
        AlphaType::Premul,
        Some(ColorSpace::new_srgb()),
    );
    let Some(mut surface) = skia_safe::surfaces::raster(&info, None, None) else {
        panic!("failed to create raster test surface");
    };
    let read_rgba = |s: &mut Surface| -> Vec<u8> {
        let mut buf = vec![0u8; w * h * 4];
        let unpremul = info.with_alpha_type(AlphaType::Unpremul);
        assert!(s.image_snapshot().read_pixels(
            &unpremul,
            &mut buf,
            w * 4,
            (0, 0),
            skia_safe::image::CachingHint::Disallow,
        ));
        buf
    };

    // Draw sharp left-black / right-white split, then tapered BackdropBlur directly over it.
    {
        let c = surface.canvas();
        c.clear(Color::BLACK);
        let mut white = Paint::default();
        white.set_color(Color::WHITE);
        c.draw_rect(Rect::from_xywh(32.0, 0.0, 32.0, 64.0), &white);
        apply_backdrop_blur(c, Rect::from_xywh(0.0, 0.0, 64.0, 64.0), Some(0.8), 6.0);
    }
    let blur_rgba = read_rgba(&mut surface);
    // Just left of the edge near the top (taper alpha ~ 1.0), blur must bleed white into black.
    let left_edge = &blur_rgba[(8 * w + 30) * 4..(8 * w + 30) * 4 + 4];
    assert!(
        left_edge[0] > 20 && left_edge[0] < 240 && left_edge[3] > 240,
        "tapered backdrop blur did not blur underlying content at (30, 8): {left_edge:?}"
    );

    // Same check for BackdropMaterial with taper > 0.
    {
        let c = surface.canvas();
        c.clear(Color::BLACK);
        let mut white = Paint::default();
        white.set_color(Color::WHITE);
        c.draw_rect(Rect::from_xywh(32.0, 0.0, 32.0, 64.0), &white);
        let mat = BackdropMaterial {
            sigma: 6.0,
            saturation: 1.0,
            brightness: 1.0,
            tint: [0.0, 0.0, 0.0, 0.0],
            taper: 0.8,
        };
        apply_backdrop_material(c, Rect::from_xywh(0.0, 0.0, 64.0, 64.0), &mat);
    }
    let mat_rgba = read_rgba(&mut surface);
    let mat_left = &mat_rgba[(8 * w + 30) * 4..(8 * w + 30) * 4 + 4];
    assert!(
        mat_left[0] > 20 && mat_left[0] < 240 && mat_left[3] > 240,
        "tapered backdrop material did not blur underlying content at (30, 8): {mat_left:?}"
    );
}

#[test]
fn backdrop_runtime_shader_preserves_physical_pixels_at_1x_2x_3x() {
    use crate::scene::{BACKDROP_TEXTURE, ShaderProgram, ShaderProgramId};
    use skia_safe::{AlphaType, ColorSpace, ColorType, ImageInfo};

    let identity_sksl = "
        uniform shader iBackdrop;
        half4 main(float2 coord) {
            return iBackdrop.eval(coord);
        }
    ";

    for scale_int in [1u32, 2, 3] {
        let scale = scale_int as f32;
        let logical_w = 24u32;
        let logical_h = 16u32;
        let px_w = logical_w * scale_int;
        let px_h = logical_h * scale_int;
        let info = ImageInfo::new(
            (px_w as i32, px_h as i32),
            ColorType::RGBA8888,
            AlphaType::Premul,
            Some(ColorSpace::new_srgb()),
        );
        let Some(mut surface) = skia_safe::surfaces::raster(&info, None, None) else {
            panic!("failed to create raster test surface at {scale}x");
        };

        // Paint alternating 1-physical-pixel vertical stripes (255, 0, 255, 0, ...).
        let stripe_w = 1.0 / scale;
        let mut cmds: Vec<Command> = (0..px_w)
            .map(|x| {
                let v = if x % 2 == 0 { 255 } else { 0 };
                Command::Rect {
                    x: x as f32 * stripe_w,
                    y: 0.0,
                    w: stripe_w,
                    h: logical_h as f32,
                    corner_radius: 0.0,
                    color: [v, v, v, 255],
                    stroke_width: 0.0,
                    stroke_color: [0, 0, 0, 0],
                    stroke_style: StrokeLineStyle::Solid,
                    gradient: None,
                    shadow: None,
                    box_shadows: Arc::from([]),
                }
            })
            .collect();
        cmds.push(Command::ShaderEffect {
            bounds: [4.0, 2.0, 16.0, 12.0],
            shader: ShaderProgramId(7),
            uniforms: Arc::from([]),
            textures: Arc::from([Arc::<str>::from(BACKDROP_TEXTURE)]),
        });

        let mut tree = LayerTree::empty();
        tree.shader_programs = Arc::from([ShaderProgram {
            id: ShaderProgramId(7),
            source: Arc::from(identity_sksl),
            animated: false,
        }]);
        let picture_id = PictureId(1);
        tree.pictures.push(Arc::new(Picture::new(
            picture_id,
            1,
            (0.0, 0.0),
            Arc::from(cmds),
        )));
        tree.layers.push(Layer {
            kind: LayerKind::Picture {
                picture: picture_id,
            },
            parent: None,
            first_child: None,
            next: None,
        });

        let fonts = FontLibrary::default();
        let textures = FxHashMap::default();
        let mut effects = RuntimeEffectCache::default();
        let mut path_cache = crate::raster::canvas2d::SkPathCache::default();
        let mut text_cache = TextPlaybackCache::default();
        let mut shadows = ShadowCache::default();
        let overrides = FxHashMap::default();
        let uniforms = FxHashMap::default();

        let out = render_tree(
            &mut surface,
            &tree,
            None,
            &fonts,
            &textures,
            &mut effects,
            &mut path_cache,
            &mut text_cache,
            &mut shadows,
            None,
            &overrides,
            &uniforms,
            None,
            None,
            scale,
            PixelSize::new(px_w, px_h),
            0.0,
        );
        assert!(
            out.effect_failures.is_empty(),
            "unexpected shader failures at {scale}x: {:?}",
            out.effect_failures
        );

        let mut rgba = vec![0u8; px_w as usize * px_h as usize * 4];
        let unpremul = info.with_alpha_type(AlphaType::Unpremul);
        assert!(surface.image_snapshot().read_pixels(
            &unpremul,
            &mut rgba,
            px_w as usize * 4,
            (0, 0),
            skia_safe::image::CachingHint::Disallow,
        ));

        let x0 = (4 * scale_int) as usize;
        let x1 = (20 * scale_int) as usize;
        let y = (8 * scale_int) as usize;
        for x in x0..x1 {
            let expected = if x % 2 == 0 { 255u8 } else { 0u8 };
            let r = rgba[(y * px_w as usize + x) * 4];
            assert_eq!(
                r, expected,
                "iBackdrop lost 1px physical fidelity at {scale}x (x={x}, y={y}): got {r}, expected {expected}"
            );
        }
    }
}

#[test]
fn quick_reject_skips_offscreen_opacity_and_backdrop_shader_passes_on_full_redraw() {
    use crate::scene::{BACKDROP_TEXTURE, BackdropMaterial, ShaderProgram, ShaderProgramId};

    let identity_sksl = r#"
        uniform shader iBackdrop;
        half4 main(float2 coord) {
            return iBackdrop.eval(coord);
        }
    "#;

    let Some(mut surface) = skia_safe::surfaces::raster_n32_premul((128, 128)) else {
        panic!("failed to create raster test surface");
    };
    let mut tree = LayerTree::empty();
    tree.shader_programs = Arc::from([ShaderProgram {
        id: ShaderProgramId(11),
        source: Arc::from(identity_sksl),
        animated: false,
    }]);

    let offscreen_shader_pic = PictureId(10);
    tree.pictures.push(Arc::new(Picture::new(
        offscreen_shader_pic,
        1,
        (0.0, 0.0),
        Arc::from([Command::ShaderEffect {
            bounds: [400.0, 20.0, 120.0, 80.0],
            shader: ShaderProgramId(11),
            uniforms: Arc::from([]),
            textures: Arc::from([Arc::<str>::from(BACKDROP_TEXTURE)]),
        }]),
    )));
    let material = Arc::new(BackdropMaterial {
        sigma: 12.0,
        saturation: 1.5,
        brightness: 0.0,
        tint: [1.0, 1.0, 1.0, 0.2],
        taper: 0.0,
    });
    let offscreen_direct_pic = PictureId(11);
    tree.pictures.push(Arc::new(Picture::new(
        offscreen_direct_pic,
        1,
        (0.0, 0.0),
        Arc::from([
            Command::ShaderEffect {
                bounds: [400.0, 140.0, 120.0, 80.0],
                shader: ShaderProgramId(11),
                uniforms: Arc::from([]),
                textures: Arc::from([Arc::<str>::from(BACKDROP_TEXTURE)]),
            },
            Command::PushBackdropBlur {
                x: 400.0,
                y: 260.0,
                w: 80.0,
                h: 40.0,
                sigma: 8.0,
            },
            Command::Pop,
            Command::PushBackdropMaterial {
                bounds: [400.0, 320.0, 80.0, 40.0],
                corners: None,
                material: Arc::clone(&material),
            },
            Command::Pop,
        ]),
    )));

    let mut tails = Vec::new();
    let root = push_layer(
        &mut tree,
        &mut tails,
        None,
        LayerKind::Offset { x: 0.0, y: 0.0 },
    );
    // Offscreen card wrapped in LayerKind::Opacity with nested iBackdrop ShaderEffect.
    let opacity = push_layer(
        &mut tree,
        &mut tails,
        Some(root),
        LayerKind::Opacity {
            x: 400.0,
            y: 20.0,
            w: 120.0,
            h: 80.0,
            alpha: 180,
        },
    );
    push_layer(
        &mut tree,
        &mut tails,
        Some(opacity),
        LayerKind::Picture {
            picture: offscreen_shader_pic,
        },
    );
    // Direct offscreen backdrop shader & commands without Opacity wrapper.
    push_layer(
        &mut tree,
        &mut tails,
        Some(root),
        LayerKind::Picture {
            picture: offscreen_direct_pic,
        },
    );
    // Offscreen BackdropBlur & BackdropMaterial layers.
    push_layer(
        &mut tree,
        &mut tails,
        Some(root),
        LayerKind::BackdropBlur {
            x: 400.0,
            y: 400.0,
            w: 80.0,
            h: 40.0,
            sigma: 10.0,
        },
    );
    push_layer(
        &mut tree,
        &mut tails,
        Some(root),
        LayerKind::BackdropMaterial {
            bounds: [400.0, 460.0, 80.0, 40.0],
            corners: None,
            material,
        },
    );

    let fonts = FontLibrary::default();
    let textures = FxHashMap::default();
    let mut effects = RuntimeEffectCache::default();
    let mut path_cache = crate::raster::canvas2d::SkPathCache::default();
    let mut text_cache = TextPlaybackCache::default();
    let mut shadows = ShadowCache::default();
    let overrides = FxHashMap::default();
    let uniforms = FxHashMap::default();

    // Full redraw (`damage_logical: None`, `layer_bounds: None`).
    let out = render_tree(
        &mut surface,
        &tree,
        None,
        &fonts,
        &textures,
        &mut effects,
        &mut path_cache,
        &mut text_cache,
        &mut shadows,
        None,
        &overrides,
        &uniforms,
        None,
        None,
        1.0,
        PixelSize::new(128, 128),
        0.0,
    );
    assert!(out.effect_failures.is_empty());
    assert_eq!(
        out.stats.offscreen_passes, 0,
        "offscreen Opacity card must skip save_layer_alpha"
    );
    assert_eq!(
        out.stats.backdrop_passes, 0,
        "offscreen backdrop shaders/blurs/materials must skip backdrop passes"
    );
}

#[test]
fn four_way_push_pop_agreement_with_skipped_noop_blur_and_blend() {
    use crate::scene::{BlendMode, PaintBounds, RectPaint};

    let commands: Arc<[Command]> = Arc::from([
        // Offscreen opacity group (`rejects_local_rect` enters `skip_depth = 1`).
        Command::PushOpacity {
            x: 400.0,
            y: 20.0,
            w: 100.0,
            h: 80.0,
            alpha: 160,
        },
        // No-op pushes inside the skipped group: none of these emit a matching Pop.
        Command::PushBlur {
            x: 400.0,
            y: 20.0,
            w: 100.0,
            h: 80.0,
            sigma: 0.0,
        },
        Command::PushBlur {
            x: 400.0,
            y: 20.0,
            w: 100.0,
            h: 80.0,
            sigma: f32::NAN,
        },
        Command::PushBlend {
            x: 400.0,
            y: 20.0,
            w: 100.0,
            h: 80.0,
            mode: BlendMode::SrcOver,
        },
        // Valid nested push inside the skipped group (HAS matching Pop).
        Command::PushTransform {
            translate_x: 5.0,
            translate_y: 5.0,
            rotate_rad: 0.0,
            scale_x: 1.0,
            scale_y: 1.0,
        },
        RectPaint {
            color: [0, 255, 0, 255],
            ..Default::default()
        }
        .command([400.0, 20.0, 40.0, 40.0], 0.0, None),
        Command::Pop, // closes PushTransform
        Command::Pop, // closes PushOpacity — skip_depth MUST return to 0!
        // Onscreen visible red rect after the skipped group, plus active blur & blend scopes.
        Command::PushBlur {
            x: 10.0,
            y: 10.0,
            w: 20.0,
            h: 20.0,
            sigma: 0.0,
        },
        Command::PushBlend {
            x: 10.0,
            y: 10.0,
            w: 20.0,
            h: 20.0,
            mode: BlendMode::SrcOver,
        },
        RectPaint {
            color: [255, 0, 0, 255],
            ..Default::default()
        }
        .command([10.0, 10.0, 20.0, 20.0], 0.0, None),
        // Active scopes with matching Pops.
        Command::PushBlend {
            x: 40.0,
            y: 10.0,
            w: 16.0,
            h: 16.0,
            mode: BlendMode::Multiply,
        },
        Command::PushBlur {
            x: 40.0,
            y: 10.0,
            w: 16.0,
            h: 16.0,
            sigma: 2.0,
        },
        RectPaint {
            color: [0, 0, 255, 255],
            ..Default::default()
        }
        .command([40.0, 10.0, 16.0, 16.0], 0.0, None),
        Command::Pop, // closes PushBlur(2.0)
        Command::Pop, // closes PushBlend(Multiply)
    ]);

    // 1. Command::pushes_scope() balance check.
    let mut depth: isize = 0;
    for cmd in commands.iter() {
        if cmd.pushes_scope() {
            depth += 1;
        } else if matches!(cmd, Command::Pop) {
            depth -= 1;
            assert!(depth >= 0, "command stream popped below zero");
        }
    }
    assert_eq!(depth, 0, "pushes_scope() and Pop counts must agree");

    // 2. compute_picture_meta (via Picture::new) agrees on scope bounds.
    let pic_id = PictureId(42);
    let picture = Arc::new(Picture::new(pic_id, 1, (0.0, 0.0), commands));
    let PaintBounds::Finite(meta_bounds) = picture.bounds() else {
        panic!("expected finite picture bounds, got {:?}", picture.bounds());
    };
    assert!(
        meta_bounds[0] <= 10.0
            && meta_bounds[1] <= 10.0
            && meta_bounds[0] + meta_bounds[2] >= 445.0,
        "unexpected compute_picture_meta bounds: {meta_bounds:?}"
    );

    // 3. damage::compute_layer_bounds agrees on world bounds without CTM/filter stack misalignment.
    let mut tree = LayerTree::empty();
    tree.pictures.push(picture);
    let mut tails = Vec::new();
    let root = push_layer(
        &mut tree,
        &mut tails,
        None,
        LayerKind::Offset { x: 0.0, y: 0.0 },
    );
    let pic_layer = push_layer(
        &mut tree,
        &mut tails,
        Some(root),
        LayerKind::Picture { picture: pic_id },
    );
    let mut picture_index = FxHashMap::default();
    picture_index.insert(pic_id, 0);
    let overrides = FxHashMap::default();
    let layer_bounds =
        crate::raster::damage::compute_layer_bounds(&tree, &picture_index, &overrides);
    assert_eq!(
        layer_bounds.world_bounds[pic_layer.0 as usize],
        PaintBounds::Finite(meta_bounds),
        "damage::compute_layer_bounds must match compute_picture_meta"
    );

    // 4. Playback renders the onscreen red rect (proving skip_depth returned to 0).
    let Some(mut surface) = skia_safe::surfaces::raster_n32_premul((96, 64)) else {
        panic!("failed to create raster test surface");
    };
    let fonts = FontLibrary::default();
    let textures = FxHashMap::default();
    let mut effects = RuntimeEffectCache::default();
    let mut path_cache = crate::raster::canvas2d::SkPathCache::default();
    let mut text_cache = TextPlaybackCache::default();
    let mut shadows = ShadowCache::default();
    let uniforms = FxHashMap::default();

    let out = render_tree(
        &mut surface,
        &tree,
        None,
        &fonts,
        &textures,
        &mut effects,
        &mut path_cache,
        &mut text_cache,
        &mut shadows,
        None,
        &overrides,
        &uniforms,
        None,
        None,
        1.0,
        PixelSize::new(96, 64),
        0.0,
    );
    assert!(out.effect_failures.is_empty());
    // Only the active Multiply + Blur(2.0) offscreen layers should run, NOT the offscreen Opacity.
    assert_eq!(out.stats.offscreen_passes, 2);

    let mut rgba = vec![0u8; 96 * 64 * 4];
    let info = skia_safe::ImageInfo::new(
        (96, 64),
        skia_safe::ColorType::RGBA8888,
        AlphaType::Premul,
        None,
    );
    assert!(surface.read_pixels(&info, &mut rgba, 96 * 4, (0, 0)));
    let px = (15 * 96 + 15) * 4;
    assert_eq!(
        &rgba[px..px + 4],
        &[255, 0, 0, 255],
        "onscreen red rect after skipped offscreen opacity + noop blur/blend must be rendered"
    );
}
