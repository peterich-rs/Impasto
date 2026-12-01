use std::sync::Arc;

use engine::scene::{
    CanvasComposite, CanvasIsolation, CanvasOp, Command, ContentMode, LayerId, LayerKind,
};

use super::super::{
    harness::{
        PresentModeKind,
        assets::{ImageLibrary, map_path, sans, vector_asset},
        output_format,
        scene_builder::{
            CLOCK_SHADER, SceneBuilder, canvas, effect, group, image, paint, patch, shader,
            transform,
        },
    },
    headless, p0, rect, tree,
};
use crate::{FontLibrary, PixelSize, Rasterizer, surface::read_rgba};

const SIZE: PixelSize = PixelSize {
    width: 200,
    height: 120,
};

fn mix(shaper: &mut crate::ParleyShaper) -> Vec<Command> {
    vec![
        rect([0.0, 0.0, 200.0, 120.0], [28, 55, 78, 255]),
        image("wheel", [55.0, 14.0, 75.0, 89.0], ContentMode::Fit),
        p0::bench_text(shaper, "Compare".into(), 24.0, 125.0, true),
        canvas(
            [0.0, 0.0, 200.0, 120.0],
            vec![CanvasOp::StrokeSegments {
                points: [[10.0, 108.0], [74.0, 59.0], [174.0, 105.0]].into(),
                polyline: true,
                closed: false,
                width: 5.0,
                cap: engine::scene::LineCap::Round,
                join: engine::scene::LineJoin::Round,
                miter_limit: 3.0,
                dash: None,
                paint: paint([240, 201, 98, 190], CanvasComposite::SourceOver),
            }],
            CanvasIsolation::Shared,
        ),
    ]
}

fn render(raster: &mut Rasterizer, mode: PresentModeKind) -> Vec<u8> {
    let gpu = raster.device.as_ref().unwrap().gpu.clone();
    let format = wgpu::TextureFormat::Rgba8UnormSrgb;
    let target = p0::output(&gpu, format, SIZE);
    mode.encode(
        raster,
        &target.create_view(&Default::default()),
        output_format(format, SIZE, wgpu::SurfaceColorSpace::Srgb),
        SIZE,
    )
    .unwrap();
    read_rgba(&gpu, &target, SIZE).unwrap()
}

#[test]
fn inv_direct_vs_opacity_255() {
    let (fonts, mut shaper) = sans();
    let Some(mut raster) = headless(fonts) else {
        return;
    };
    let images = ImageLibrary::standard();
    let commands = mix(&mut shaper);
    raster
        .submit_layers(&tree(1, commands.clone()), 1.0, |key| images.get(key))
        .unwrap();
    let direct = render(&mut raster, PresentModeKind::DirectEncode);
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
        .submit_layers(&tree(2, wrapped), 1.0, |key| images.get(key))
        .unwrap();
    let opacity = render(&mut raster, PresentModeKind::DirectEncode);
    assert!(direct.iter().zip(opacity).all(|(a, b)| a.abs_diff(b) <= 2));
}

#[test]
fn inv_serial_vs_parallel_prepare() {
    let (fonts, mut shaper) = sans();
    let Some(mut serial) = headless(fonts.clone()) else {
        return;
    };
    let Some(mut parallel) = headless(fonts) else {
        return;
    };
    let images = ImageLibrary::standard();
    let path = vector_asset(3);
    let mut builder = SceneBuilder::new(1);
    for index in 0..8u16 {
        let mut commands = mix(&mut shaper);
        commands[0] = rect(
            [f32::from(index) * 24.0, 100.0, 23.0, 20.0],
            [28, 55, 78, 255],
        );
        commands.push(canvas(
            [0.0, 0.0, 200.0, 120.0],
            vec![CanvasOp::Fill {
                path: map_path(&path, [1.0, 0.0, 0.0, 1.0, f32::from(index) * 23.0, 75.0]),
                paint: paint([70, 170, 200, 221], CanvasComposite::SourceOver),
            }],
            CanvasIsolation::Shared,
        ));
        builder.picture(LayerId(0), commands);
    }
    serial.parallel_prepare = false;
    parallel.parallel_prepare = true;
    for raster in [&mut serial, &mut parallel] {
        raster.set_resource_viewport(Some(SIZE));
        raster
            .submit_layers(&builder.tree, 1.0, |key| images.get(key))
            .unwrap();
    }
    assert_eq!(serial.submit_stats().picture_workers, 0);
    if crate::prepare::pool().is_some() {
        assert!(parallel.submit_stats().picture_workers > 1);
    }
    assert_eq!(
        render(&mut serial, PresentModeKind::DirectEncode),
        render(&mut parallel, PresentModeKind::DirectEncode)
    );
}

#[test]
fn inv_cold_vs_warm_resident() {
    let Some(mut raster) = headless(FontLibrary::new()) else {
        return;
    };
    let scene = Arc::new(tree(
        1,
        (0..96u16)
            .map(|i| {
                rect(
                    [
                        f32::from(i % 12) * 15.0,
                        f32::from(i / 12) * 14.0,
                        12.0,
                        11.0,
                    ],
                    [32, 190, 156, 201],
                )
            })
            .collect::<Vec<_>>(),
    ));
    let mut previous = None;
    for frame in 0..3 {
        raster
            .submit_shared_layers(Arc::clone(&scene), 1.0, |_| None)
            .unwrap();
        let pixels = render(&mut raster, PresentModeKind::DirectEncode);
        let stats = raster.submit_stats();
        if let Some(reference) = &previous {
            assert_eq!(&pixels, reference);
        } else {
            assert!(stats.render.streamed_draws > 0);
            assert_eq!(stats.render.resident_draws, 0);
        }
        previous = Some(pixels);
        if frame == 2 {
            assert_eq!(stats.render.buffers_created, 0);
            assert_eq!(stats.render.bind_groups_created, 0);
            assert!(stats.render.resident_draws > 0, "{stats:?}");
            assert_eq!(stats.picture_reused, 1);
        }
    }
}

#[test]
fn inv_direct_encode_vs_late_acquire() {
    let Some(mut raster) = headless(FontLibrary::new()) else {
        return;
    };
    let mut commands = vec![rect([0.0, 0.0, 100.0, 120.0], [212, 70, 49, 255])];
    commands.extend(group(
        transform(83.0, 10.0, 0.33, 1.0, 1.0),
        group(
            Command::clip([3.0, 4.0, 90.0, 80.0], 21.0, None),
            [rect([0.0, 0.0, 100.0, 100.0], [100, 170, 130, 155])],
        ),
    ));
    commands.extend([
        Command::PushBackdropBlur {
            x: 60.0,
            y: 11.0,
            w: 91.0,
            h: 62.0,
            sigma: 3.0,
        },
        Command::Pop,
    ]);
    raster
        .submit_layers(&tree(1, commands), 1.0, |_| None)
        .unwrap();
    let direct = render(&mut raster, PresentModeKind::DirectEncode);
    let before = raster.submit_stats().render;
    assert!(before.clip_mask_passes > 0);
    assert!(before.backdrop_passes > 0);
    let late = render(&mut raster, PresentModeKind::LateAcquireSurface);
    assert_eq!(direct, late);
    let after = raster.submit_stats().render;
    assert_eq!(before.direct_present, after.direct_present);
    assert_eq!(before.passes - before.clip_mask_passes, after.passes);
    assert_eq!(after.clip_mask_passes, 0);
}

#[test]
fn inv_full_submit_vs_layer_delta() {
    let Some(mut raster) = headless(FontLibrary::new()) else {
        return;
    };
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
    raster
        .submit_shared_layers(Arc::clone(&tree), 1.0, |_| None)
        .unwrap();
    render(&mut raster, PresentModeKind::DirectEncode);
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
    let incremental = render(&mut raster, PresentModeKind::DirectEncode);
    assert!(raster.submit_stats().delta_applied);
    assert_eq!(raster.submit_stats().picture_rebuilt, 1);
    let mut full = headless(FontLibrary::new()).unwrap();
    full.submit_shared_layers(tree, 1.0, |_| None).unwrap();
    assert!(!full.submit_stats().delta_applied);
    assert_eq!(
        incremental,
        render(&mut full, PresentModeKind::DirectEncode)
    );
}

#[test]
fn inv_ui_tick_vs_compositor_track() {
    p0::declarative_scroll_bindings_render_identical_pixels_on_ui_and_raster();
}

#[test]
fn inv_analytic_math_oracles() {
    p0::asymmetric_continuous_corners_agree_in_paint_and_clip();
    p0::rounded_shadow_matches_two_dimensional_reference();
    p0::srgb_format_fallback_encodes_gamma();
    p0::display_p3_output_maps_linear_srgb_and_preserves_p3_gradient_stops();
}

#[test]
fn inv_zero_work_culling() {
    let (fonts, mut shaper) = sans();
    let Some(mut raster) = headless(fonts) else {
        return;
    };
    raster.set_resource_viewport(Some(SIZE));
    let label = p0::bench_text(&mut shaper, "Hidden".into(), 20.0, 80.0, false);
    let hidden = group(
        Command::PushBlur {
            x: 0.0,
            y: 0.0,
            w: 90.0,
            h: 32.0,
            sigma: 2.0,
        },
        [label, effect(1, [10.0, 10.0, 35.0, 20.0], &[], &[])],
    );
    let cover = rect([0.0, 0.0, 200.0, 120.0], [20, 72, 160, 255]);
    raster
        .submit_layers(&tree(1, [cover.clone()]), 1.0, |_| None)
        .unwrap();
    let expected = render(&mut raster, PresentModeKind::DirectEncode);
    for (index, (kind, occluded)) in [
        (LayerKind::Offset { x: 500.0, y: 0.0 }, false),
        (
            LayerKind::Clip {
                x: 0.0,
                y: 0.0,
                w: 0.0,
                h: 100.0,
                corner_radius: 0.0,
            },
            false,
        ),
        (LayerKind::Offset { x: 30.0, y: 30.0 }, true),
    ]
    .into_iter()
    .enumerate()
    {
        let mut scene = SceneBuilder::new(u64::try_from(index).unwrap() + 2);
        scene.tree.shader_programs = [shader(1, CLOCK_SHADER, true)].into();
        if occluded {
            let parent = scene.layer(Some(LayerId(0)), kind);
            scene.picture(parent, hidden.clone());
            let cover_layer = scene.picture(LayerId(0), [cover.clone()]);
            scene.tree.layers[parent.0 as usize].next = None;
            scene.tree.layers[cover_layer.0 as usize].parent = None;
            scene.tree.layers[0].next = Some(cover_layer);
        } else {
            scene.picture(LayerId(0), [cover.clone()]);
            let parent = scene.layer(Some(LayerId(0)), kind);
            scene.picture(parent, hidden.clone());
        }
        raster.submit_layers(&scene.tree, 1.0, |_| None).unwrap();
        let actual = render(&mut raster, PresentModeKind::DirectEncode);
        let stats = raster.submit_stats();
        assert_eq!(stats.atlas.uploads, 0, "case {index}: {stats:?}");
        assert_eq!(stats.render.offscreen_passes, 0, "case {index}: {stats:?}");
        assert_eq!(stats.render.shader_effect_passes, 0);
        if occluded {
            assert!(stats.render.occluded_siblings > 0);
        }
        assert!(actual == expected, "hidden branch {index} changed output");
    }
}
