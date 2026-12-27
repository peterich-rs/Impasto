use std::sync::Arc;

use impasto_engine::scene::{
    BoxShadow, CanvasComposite, CanvasIsolation, CanvasOp, Command, CornerShape, LayerId,
    LayerKind, RectPaint,
};

use super::super::harness::{
    assets::{ImageLibrary, sans},
    capture, headless, pixel,
    scene_builder::{SceneBuilder, bench_text, canvas, group, paint, patch, shader},
};
use super::super::rect;
use impasto_engine::raster::PixelSize;

const SIZE: PixelSize = PixelSize {
    width: 200,
    height: 120,
};

fn mix(shaper: &mut impasto_engine::raster::SkiaShaper) -> Vec<Command> {
    vec![
        rect([0.0, 0.0, 200.0, 120.0], [28, 55, 78, 255]),
        bench_text(shaper, "Compare".into(), 24.0, 125.0, true),
        canvas(
            [0.0, 0.0, 200.0, 120.0],
            vec![CanvasOp::StrokeSegments {
                points: [[10.0, 108.0], [74.0, 59.0], [174.0, 105.0]].into(),
                polyline: true,
                closed: false,
                width: 5.0,
                cap: impasto_engine::scene::LineCap::Round,
                join: impasto_engine::scene::LineJoin::Round,
                miter_limit: 3.0,
                dash: None,
                paint: paint([240, 201, 98, 190], CanvasComposite::SourceOver),
            }],
            CanvasIsolation::Shared,
        ),
    ]
}

#[test]
fn inv_direct_vs_opacity_255() {
    let (fonts, mut shaper) = sans();
    let mut raster = headless(fonts);
    let images = ImageLibrary::standard();
    let commands = mix(&mut shaper);
    raster
        .submit_layers(&super::tree(1, commands.clone()), 1.0, |key| {
            images.get(key)
        })
        .unwrap();
    let direct = raster.render_rgba(SIZE).unwrap();
    assert_eq!(raster.submit_stats().render.offscreen_passes, 0);
    let wrapped = group(
        Command::PushOpacity {
            x: 0.0,
            y: 0.0,
            w: 200.0,
            h: 120.0,
            alpha: 255,
        },
        commands,
    );
    raster
        .submit_layers(&super::tree(2, wrapped), 1.0, |key| images.get(key))
        .unwrap();
    let opacity = raster.render_rgba(SIZE).unwrap();
    assert_eq!(raster.submit_stats().render.offscreen_passes, 0);
    assert!(direct.iter().zip(opacity).all(|(a, b)| a.abs_diff(b) <= 1));
}

#[test]
fn inv_full_submit_vs_layer_delta() {
    let mut builder = SceneBuilder::new(1);
    let offset = builder.layer(Some(LayerId(0)), LayerKind::Offset { x: 10.0, y: 0.0 });
    for i in 0..198u16 {
        builder.picture(
            offset,
            [rect(
                [f32::from(i % 20) * 7.0, f32::from(i / 20) * 8.0, 6.0, 7.0],
                [100, 190, 70, 230],
            )],
        );
    }
    let mut tree = Arc::new(builder.tree);
    let mut raster = headless(impasto_engine::raster::FontLibrary::new());
    raster
        .submit_shared_layers(Arc::clone(&tree), 1.0, |_| None)
        .unwrap();
    raster.render_rgba(SIZE).unwrap();

    Arc::make_mut(&mut tree).layers[offset.0 as usize].kind = LayerKind::Offset { x: 13.0, y: 3.0 };
    let delta = patch(
        Arc::make_mut(&mut tree),
        vec![offset],
        [(
            0,
            Arc::from([rect([0.0, 0.0, 8.0, 8.0], [230, 80, 150, 251])]),
        )],
    );
    assert!(
        raster
            .submit_layer_delta(&tree, 1.0, &delta)
            .unwrap()
            .is_some()
    );
    assert!(raster.submit_stats().delta_applied);
    assert_eq!(raster.submit_stats().picture_rebuilt, 1);
    let incremental = raster.render_rgba(SIZE).unwrap();

    let mut full = headless(impasto_engine::raster::FontLibrary::new());
    full.submit_shared_layers(tree, 1.0, |_| None).unwrap();
    assert!(!full.submit_stats().delta_applied);
    assert_eq!(incremental, full.render_rgba(SIZE).unwrap());
}

#[test]
fn inv_ui_tick_vs_compositor_track() {
    use impasto_engine::motion::{AnimProp, Easing, Tween};
    use impasto_engine::scene::{
        Extrapolate, PiecewiseColorMap, PiecewiseMap, ScrollCurve, ScrollSource, ScrollTargetProp,
    };
    use impasto_engine::text::MonoShaper;
    use impasto_engine::tree::Tree;

    let mut compositor = headless(impasto_engine::raster::FontLibrary::new());
    let mut ui = headless(impasto_engine::raster::FontLibrary::new());
    let size = PixelSize::new(80, 80);

    let mut tree = Tree::new(MonoShaper::default());
    tree.set_viewport(0.0, 0.0, 80.0, 80.0).unwrap();
    let root = tree.stack().unwrap();
    tree.set_size(root, 80.0, 80.0).unwrap();
    let scroll = tree.scroll().unwrap();
    tree.set_max_size(scroll, 80.0, 80.0).unwrap();
    tree.set_radius(scroll, 8.0).unwrap();
    tree.add_child(root, scroll).unwrap();
    let list = tree.view().unwrap();
    tree.add_child(scroll, list).unwrap();
    for index in 0..10 {
        let color = if index % 2 == 0 {
            [255, 168, 94, 255]
        } else {
            [18, 77, 112, 255]
        };
        let row = tree.decorated(color, 0.0).unwrap();
        tree.set_size(row, 80.0, 40.0).unwrap();
        tree.add_child(list, row).unwrap();
    }
    let header = tree.sized(44.0, 30.0).unwrap();
    tree.add_child(root, header).unwrap();
    for (prop, output) in [
        (ScrollTargetProp::TranslateX, [0.0, 24.0]),
        (ScrollTargetProp::ScaleX, [1.0, 0.7]),
        (ScrollTargetProp::Rotate, [0.0, 0.11]),
        (ScrollTargetProp::Opacity, [1.0, 0.6]),
        (ScrollTargetProp::BlurSigma, [0.0, 1.0]),
        (ScrollTargetProp::BackdropBlurSigma, [0.0, 3.0]),
    ] {
        tree.add_scroll_binding(
            scroll,
            ScrollSource::Y,
            header,
            prop,
            ScrollCurve::Scalar(
                PiecewiseMap::new(Box::new([5.0, 175.0]), Box::new(output), Extrapolate::Clamp)
                    .unwrap(),
            ),
        )
        .unwrap();
    }
    tree.add_scroll_binding(
        scroll,
        ScrollSource::Y,
        header,
        ScrollTargetProp::BackgroundColor,
        ScrollCurve::Color(
            PiecewiseColorMap::new(
                Box::new([5.0, 175.0]),
                Box::new([[0.8, 0.24, 0.1, 0.8], [0.12, 0.35, 0.7, 0.7]]),
                Extrapolate::Clamp,
            )
            .unwrap(),
        ),
    )
    .unwrap();
    tree.layout().unwrap();
    tree.tick_motions(100.0);
    tree.set_scroll_offset(scroll, 0.0, 5.0).unwrap();
    tree.animate(
        scroll,
        AnimProp::ScrollY,
        Box::new(Tween {
            from: 5.0,
            to: 205.0,
            duration_ms: 400.0,
            easing: Easing::Linear,
        }),
    );
    tree.record_layers().unwrap();
    let installed = tree.layer_tree();
    assert_eq!(installed.tracks.len(), 1);
    assert_eq!(installed.tracks[0].scroll_bindings.len(), 7);
    compositor.submit_layers(&installed, 1.0, |_| None).unwrap();

    let mut previous = Vec::new();
    for target in [100.0, 135.0, 200.0, 370.0, 499.0] {
        compositor
            .sample_compositor_tracks(installed.epoch, target)
            .unwrap();
        let actual = compositor.render_rgba(size).unwrap();
        assert_ne!(previous, actual, "test scene must change at {target} ms");
        tree.tick_motions(target);
        tree.record_layers().unwrap();
        ui.submit_layers(&tree.layer_tree(), 1.0, |_| None).unwrap();
        let expected = ui.render_rgba(size).unwrap();
        assert_eq!(actual, expected, "pixel mismatch at {target} ms");
        previous = actual;
    }
}

#[test]
fn inv_asymmetric_continuous_corners_and_shadow() {
    let mut raster = headless(impasto_engine::raster::FontLibrary::new());
    let bounds = [2.0, 2.0, 24.0, 20.0];
    let corners = CornerShape {
        radii: [12.0, 0.0, 8.0, 3.0],
        curve: 4.0,
    };
    let size = PixelSize::new(28, 24);
    let shape = capture(
        &mut raster,
        1,
        vec![Command::ShapedRect {
            bounds,
            corners,
            paint: RectPaint {
                color: [255; 4],
                ..Default::default()
            },
        }],
        size,
    );
    let clipped = capture(
        &mut raster,
        2,
        vec![
            Command::PushCornerClip { bounds, corners },
            rect([0.0, 0.0, 28.0, 24.0], [255; 4]),
            Command::Pop,
        ],
        size,
    );
    let premul = |px: [u8; 4]| -> [u8; 4] {
        let a = u16::from(px[3]);
        [
            u8::try_from((u16::from(px[0]) * a + 127) / 255).unwrap_or(255),
            u8::try_from((u16::from(px[1]) * a + 127) / 255).unwrap_or(255),
            u8::try_from((u16::from(px[2]) * a + 127) / 255).unwrap_or(255),
            px[3],
        ]
    };
    let max_diff = shape
        .as_chunks::<4>()
        .0
        .iter()
        .zip(clipped.as_chunks::<4>().0)
        .map(|(&a, &b)| {
            let pa = premul(a);
            let pb = premul(b);
            pa.into_iter()
                .zip(pb)
                .map(|(x, y)| x.abs_diff(y))
                .max()
                .unwrap_or(0)
        })
        .max()
        .unwrap_or(0);
    assert!(max_diff <= 2, "paint vs clip premul max diff: {max_diff}");
    assert_eq!(pixel(&shape, 28, 2, 2)[3], 0);
    assert_eq!(pixel(&shape, 28, 25, 2)[3], 255);
    assert_eq!(pixel(&shape, 28, 25, 21)[3], 0);
    assert_eq!(pixel(&shape, 28, 6, 20)[3], 255);

    // Shadow blur checks.
    let shadow = BoxShadow {
        offset: [0.0; 2],
        blur_sigma: 3.0,
        spread: 0.0,
        color: [255; 4],
        inset: false,
    };
    let mut shadowed = rect([10.0, 10.0, 12.0, 10.0], [0; 4]);
    if let Command::Rect {
        corner_radius,
        box_shadows,
        ..
    } = &mut shadowed
    {
        *corner_radius = 4.0;
        *box_shadows = Arc::from([shadow]);
    }
    let shadow_rgba = capture(&mut raster, 3, vec![shadowed], PixelSize::new(32, 32));
    assert!(pixel(&shadow_rgba, 32, 16, 15)[3] > 200);
    assert!(pixel(&shadow_rgba, 32, 8, 8)[3] > 0);
}

#[test]
fn inv_zero_work_culling_and_invalid_shader_failure() {
    let mut raster = headless(impasto_engine::raster::FontLibrary::new());
    let mut scene = SceneBuilder::new(1);
    let empty_clip = scene.layer(
        Some(LayerId(0)),
        LayerKind::Clip {
            x: 0.0,
            y: 0.0,
            w: 0.0,
            h: 100.0,
            corner_radius: 0.0,
        },
    );
    scene.picture(empty_clip, [rect([0.0, 0.0, 100.0, 100.0], [255; 4])]);
    raster.submit_layers(&scene.tree, 1.0, |_| None).unwrap();
    let rgba = raster.render_rgba(SIZE).unwrap();
    assert!(rgba.iter().all(|&b| b == 0));
    assert!(raster.submit_stats().render.occluded_siblings > 0);

    // Invalid runtime shader reports failure gracefully.
    let mut bad_scene = SceneBuilder::new(2);
    bad_scene.tree.shader_programs = [shader(7, "fn invalid_sksl() {}", false)].into();
    bad_scene.picture(
        LayerId(0),
        [Command::ShaderEffect {
            bounds: [10.0, 10.0, 40.0, 40.0],
            shader: impasto_engine::scene::ShaderProgramId(7),
            uniforms: Arc::from([]),
            textures: Arc::from([]),
        }],
    );
    raster
        .submit_layers(&bad_scene.tree, 1.0, |_| None)
        .unwrap();
    raster.render_rgba(SIZE).unwrap();
    let failures = raster.take_effect_failures();
    assert_eq!(failures.len(), 1);
    assert_eq!(failures[0].shader.0, 7);
}

#[test]
fn runtime_effect_binds_builtins_uniforms_backdrop_and_textures() {
    use super::super::harness::scene_builder::{effect, shader};
    use impasto_engine::motion::{Easing, MotionCurve};
    use impasto_engine::scene::{CompositorProp, CompositorTrack, CompositorTrackId};

    let mut raster = headless(impasto_engine::raster::FontLibrary::new());
    let tex_rgba: Vec<u8> = [0, 255, 0, 255].repeat(4 * 4);
    let factory = raster.texture_factory().unwrap();
    let tex = factory.upload_rgba(4, 4, &tex_rgba).unwrap();
    raster.install_texture_alias("asset:green", &tex);

    let mut scene = SceneBuilder::new(1);
    let proc_sksl = r#"
        uniform float2 iResolution;
        uniform float iTime;
        uniform float gain;
        uniform shader iTex;
        half4 main(float2 coord) {
            float2 uv = coord / max(iResolution, float2(1.0));
            half4 tex = iTex.eval(coord);
            float pulse = clamp(iTime * 0.5, 0.0, 1.0);
            return half4(uv.x * gain, tex.g, pulse, 1.0);
        }
    "#;
    let backdrop_sksl = r#"
        uniform float2 iResolution;
        uniform shader iBackdrop;
        uniform float shift;
        half4 main(float2 coord) {
            float2 p = clamp(coord + float2(shift, 0.0), float2(0.5), iResolution - float2(0.5));
            half4 bg = iBackdrop.eval(p);
            return half4(bg.b, bg.g, bg.r, bg.a);
        }
    "#;
    scene.tree.shader_programs = [
        shader(10, proc_sksl, true),
        shader(11, backdrop_sksl, false),
    ]
    .into();
    scene.picture(
        LayerId(0),
        [
            rect([0.0, 0.0, 50.0, 100.0], [255, 0, 0, 255]),
            rect([50.0, 0.0, 50.0, 100.0], [0, 0, 255, 255]),
            effect(11, [30.0, 10.0, 40.0, 40.0], &[25.0], &["backdrop:"]),
        ],
    );
    let pic2 = scene.picture(
        LayerId(0),
        [effect(
            10,
            [60.0, 60.0, 30.0, 30.0],
            &[0.1],
            &["asset:green"],
        )],
    );
    scene.tree.tracks = [CompositorTrack::new(
        CompositorTrackId(1),
        pic2,
        CompositorProp::ShaderUniform(0),
        1000.0,
        MotionCurve::Tween {
            from: 0.0,
            to: 1.0,
            duration_ms: 1000.0,
            easing: Easing::Linear,
        },
        None,
        None,
    )]
    .into();

    raster.set_render_time_ms(1000.0);
    raster.set_render_time_ms(1500.0);
    raster.submit_layers(&scene.tree, 1.0, |_| None).unwrap();
    raster.sample_compositor_tracks(1, 1990.0);
    let rgba = raster.render_rgba(SIZE).unwrap();
    assert!(raster.take_effect_failures().is_empty());

    // Backdrop shader at canvas (40, 20) -> local (10, 10), shifted +25 -> local (35, 10) -> canvas (65, 20) blue [0,0,255],
    // swapped R/B -> red [255, 0, 0].
    let bd_px = pixel(&rgba, SIZE.width as usize, 40, 20);
    assert!(
        bd_px[0] > 200 && bd_px[2] < 20,
        "backdrop swap blue->red failed: {bd_px:?}"
    );

    // Procedural shader at canvas (75, 75) -> local (15, 15) on 30x30 => uv.x = 0.5, gain overridden to ~0.99, tex.g = 1.0, iTime=0.5 -> pulse=0.25.
    let proc_px = pixel(&rgba, SIZE.width as usize, 75, 75);
    assert!(
        proc_px[0] > 100 && proc_px[1] > 200 && proc_px[2] > 40,
        "procedural pixel: {proc_px:?}"
    );
}
