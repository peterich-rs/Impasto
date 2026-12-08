use std::collections::HashSet;

use engine::scene::{BoxShadow, ColorStop, CornerShape, Gradient, RectPaint};

use super::*;
use crate::{compositor::extent, surface::read_rgba};

use super::harness;
mod p3;

fn capture(
    raster: &mut Rasterizer,
    generation: u64,
    commands: Vec<Command>,
    size: PixelSize,
) -> Vec<u8> {
    raster
        .submit_layers(&tree(generation, commands), 1.0, |_| None)
        .unwrap();
    raster.render_rgba(size).unwrap()
}

pub(super) fn gradient() -> Gradient {
    Gradient::Linear {
        start: [0.0, 0.0],
        end: [1.0, 0.0],
        stops: vec![
            ColorStop::srgb(0.0, [255, 255, 255, 255]),
            ColorStop::srgb(1.0, [0, 0, 255, 255]),
        ],
    }
}

pub(super) fn rounded(rect: [f32; 4], radius: f32) -> Command {
    let [x, y, w, h] = rect;
    Command::PushClip {
        x,
        y,
        w,
        h,
        corner_radius: radius,
    }
}

pub(super) fn shadowed(bounds: [f32; 4]) -> Command {
    let mut command = rect(bounds, [255, 0, 0, 255]);
    if let Command::Rect { box_shadows, .. } = &mut command {
        *box_shadows = Arc::from([BoxShadow {
            offset: [12.0, 0.0],
            blur_sigma: 2.0,
            spread: 5.0,
            color: [0, 255, 0, 255],
        }]);
    }
    command
}

#[test]
fn mixed_rectangles_keep_shadow_and_fill_order_in_one_pass() {
    let Some(mut raster) = headless(FontLibrary::new()) else {
        return;
    };
    let commands: Vec<_> = (0u16..300)
        .map(|index| {
            let bounds = [
                f32::from(index % 30) * 4.0,
                f32::from(index / 30) * 4.0,
                4.0,
                4.0,
            ];
            if index % 3 == 0 {
                return shadowed(bounds);
            }
            let mut command = rect(bounds, [255, 0, 0, 255]);
            if index % 3 == 1
                && let Command::Rect {
                    gradient: paint, ..
                } = &mut command
            {
                *paint = Some(gradient());
            }
            command
        })
        .collect();
    let size = PixelSize::new(120, 40);
    let scene = tree(1, commands);
    raster.submit_layers(&scene, 1.0, |_| None).unwrap();
    let pixels = raster.render_rgba(size).unwrap();
    let cold = raster.submit_stats().render;
    assert!(cold.direct_present, "{cold:?}");
    assert_eq!(cold.passes, 1);
    assert_eq!(cold.draws, 200);
    // Each shadow contributes a second instance for its rectangle.
    assert_eq!(cold.vertex_bytes, 400 * 64);
    assert_eq!(
        (
            cold.mesh_upload_bytes,
            cold.atlas_upload_bytes,
            cold.copy_pixels
        ),
        (0, 0, 0)
    );
    raster.submit_layers(&scene, 1.0, |_| None).unwrap();
    assert_eq!(raster.render_rgba(size).unwrap(), pixels);
    // Repeated pictures promote on the second frame. Their third replay
    // preserves the same output and order with warm resources.
    assert_eq!(raster.render_rgba(size).unwrap(), pixels);
    let warm = raster.submit_stats().render;
    assert_eq!((warm.buffers_created, warm.bind_groups_created), (0, 0));
    assert_eq!(warm.passes, 1);
    assert!(warm.draws <= 200);
    assert!(warm.vertex_bytes <= cold.vertex_bytes);
}

pub(super) fn output(
    gpu: &crate::Gpu,
    format: wgpu::TextureFormat,
    size: PixelSize,
) -> wgpu::Texture {
    gpu.device.create_texture(&wgpu::TextureDescriptor {
        label: Some("test surface"),
        size: extent([size.width, size.height]),
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
        view_formats: &[],
    })
}

pub(super) fn srgb_format_fallback_encodes_gamma() {
    let Some(mut raster) = headless(FontLibrary::new()) else {
        return;
    };
    let size = PixelSize::new(9, 9);
    let color = [80, 135, 205, 255];
    let scene = tree(1, [Command::Fill { color }]);
    raster.submit_layers(&scene, 1.0, |_| None).unwrap();
    let gpu = raster.device.as_ref().unwrap().gpu.clone();
    let format = wgpu::TextureFormat::Bgra8Unorm;
    let target = output(&gpu, format, size);
    raster
        .encode_and_submit(&target.create_view(&Default::default()), format, size)
        .unwrap();
    assert!(!raster.stats.render.direct_present);
    assert_eq!(
        pixel(&read_rgba(&gpu, &target, size).unwrap(), 9, 4, 4),
        [205, 135, 80, 255]
    );
}

pub(super) fn asymmetric_continuous_corners_agree_in_paint_and_clip() {
    let Some(mut raster) = headless(FontLibrary::new()) else {
        return;
    };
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
                stroke_width: 0.0,
                stroke_color: [0; 4],
                gradient: None,
                shadow: None,
                box_shadows: Arc::from([]),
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
    assert_eq!(shape, clipped);
    assert_eq!(pixel(&shape, 28, 2, 2)[3], 0);
    assert_eq!(pixel(&shape, 28, 25, 2)[3], 255);
    assert_eq!(pixel(&shape, 28, 25, 21)[3], 0);
    assert_eq!(pixel(&shape, 28, 6, 20)[3], 255);
}

pub(super) fn rounded_shadow_matches_two_dimensional_reference() {
    let Some(mut raster) = headless(FontLibrary::new()) else {
        return;
    };
    let bounds = [10.0_f32, 10.0_f32, 12.0_f32, 10.0_f32];
    let corners = CornerShape {
        radii: [4.0; 4],
        curve: 2.0,
    };
    let sigma = 3.0_f32;
    let shadow = BoxShadow {
        offset: [0.0; 2],
        blur_sigma: sigma,
        spread: 0.0,
        color: [255; 4],
    };
    let mut ordinary = rect(bounds, [0; 4]);
    if let Command::Rect {
        corner_radius,
        box_shadows,
        ..
    } = &mut ordinary
    {
        *corner_radius = corners.radii[0];
        *box_shadows = Arc::from([shadow]);
    }
    let commands = [
        ordinary,
        Command::ShapedRect {
            bounds,
            corners,
            paint: RectPaint {
                color: [0; 4],
                stroke_width: 0.0,
                stroke_color: [0; 4],
                gradient: None,
                shadow: None,
                box_shadows: Arc::from([shadow]),
            },
        },
    ];
    let frames = commands
        .into_iter()
        .enumerate()
        .map(|(index, command)| {
            capture(
                &mut raster,
                index as u64 + 1,
                vec![command],
                PixelSize::new(32, 32),
            )
        })
        .collect::<Vec<_>>();
    let steps = 16;
    for [x, y] in [[9, 9], [10, 10], [10, 14], [16, 14]] {
        let mut expected = 0.0;
        for sy in 0..10 * steps {
            for sx in 0..12 * steps {
                let u = (sx as f32 + 0.5) / steps as f32;
                let v = (sy as f32 + 0.5) / steps as f32;
                if corners.contains([12.0, 10.0], [u, v]) {
                    let dx = 9.5 + u - x as f32;
                    let dy = 9.5 + v - y as f32;
                    expected += (-(dx * dx + dy * dy) / (2.0 * sigma * sigma)).exp();
                }
            }
        }
        expected /= std::f32::consts::TAU * sigma * sigma * (steps * steps) as f32;
        for pixels in &frames {
            let actual = f32::from(pixel(pixels, 32, x, y)[3]) / 255.0;
            assert!(
                (actual - expected).abs() < 0.02,
                "{x}, {y}: {actual} vs {expected}"
            );
        }
    }
}

#[test]
fn frame_slabs_survive_growing_between_slices() {
    let Some(mut raster) = headless(FontLibrary::new()) else {
        return;
    };
    let mut scene = tree(1, [rect([0.0, 0.0, 12.0, 12.0], [255, 0, 0, 255])]);
    let other = PictureId(2);
    scene.pictures.push(Arc::new(Picture::new(
        other,
        1,
        (0.0, 0.0),
        Arc::from(vec![rect([0.0, 0.0, 12.0, 12.0], [0, 0, 255, 255]); 2300]),
    )));
    scene.layers[0].next = Some(LayerId(1));
    scene.layers.push(Layer {
        kind: LayerKind::Picture { picture: other },
        parent: None,
        first_child: None,
        next: None,
    });
    raster.submit_layers(&scene, 1.0, |_| None).unwrap();
    let format = wgpu::TextureFormat::Rgba8UnormSrgb;
    let size = PixelSize::new(12, 12);
    let device = raster.device.as_mut().unwrap();
    let frame = raster.frame.as_ref().unwrap();
    let gpu = &device.gpu;
    let compositor = &mut device.compositor;
    let targets = [output(gpu, format, size), output(gpu, format, size)];
    compositor.begin_frame(gpu, None, None).unwrap();
    gpu.validation(|| {
        let mut commands = Vec::new();
        for (target, id) in targets.iter().zip([LayerId(0), LayerId(1)]) {
            let slice = HashSet::from([id]);
            if !commands.is_empty() {
                compositor.trim();
            }
            commands.push(
                compositor
                    .encode(
                        gpu,
                        frame.scene(&raster.fonts, &device.textures, Some(&slice)),
                        &target.create_view(&Default::default()),
                        format,
                        [12, 12],
                        None,
                        None,
                    )?
                    .finish(),
            );
        }
        let (_, prelude) = compositor.flush(gpu)?;
        let index = gpu.submit(prelude.into_iter().chain(commands));
        compositor.submitted(gpu, index);
        Ok(())
    })
    .unwrap();
    assert!(compositor.render_stats().buffers_created >= 4);
    assert_eq!(
        pixel(&read_rgba(gpu, &targets[0], size).unwrap(), 12, 6, 6),
        [255, 0, 0, 255]
    );
    assert_eq!(
        pixel(&read_rgba(gpu, &targets[1], size).unwrap(), 12, 6, 6),
        [0, 0, 255, 255]
    );
}

#[test]
fn rounded_clips_stay_in_the_root_pass_until_the_fifth_clip() {
    let Some(mut raster) = headless(FontLibrary::new()) else {
        return;
    };
    for count in [4, 5] {
        let mut commands = vec![rounded([4.0, 4.0, 24.0, 24.0], 7.0); count];
        commands.extend([
            rect([0.0, 0.0, 40.0, 40.0], [255, 0, 0, 255]),
            Command::PushTransform {
                translate_x: 2.0,
                translate_y: 0.0,
                rotate_rad: 0.0,
                scale_x: 1.0,
                scale_y: 1.0,
            },
            rect([0.0, 0.0, 40.0, 40.0], [0, 0, 255, 255]),
            Command::Pop,
        ]);
        commands.extend(std::iter::repeat_n(Command::Pop, count));
        let pixels = capture(&mut raster, count as u64, commands, PixelSize::new(40, 40));
        let stats = raster.submit_stats().render;
        assert_eq!(pixel(&pixels, 40, 4, 4), [0; 4]);
        assert_eq!(pixel(&pixels, 40, 16, 16), [0, 0, 255, 255]);
        assert_eq!(stats.offscreen_passes, u32::from(count == 5), "{stats:?}");
    }
}

pub(super) fn path(rect: [f32; 4]) -> CanvasPath {
    let [x, y, w, h] = rect;
    CanvasPath {
        fill: FillRule::EvenOdd,
        verbs: Arc::from([
            PathVerb::Move(x, y),
            PathVerb::Line(x + w, y),
            PathVerb::Line(x + w, y + h),
            PathVerb::Line(x, y + h),
            PathVerb::Close,
        ]),
    }
}

pub(super) fn fill_path(path: CanvasPath, color: [u8; 4], composite: CanvasComposite) -> CanvasOp {
    CanvasOp::Fill {
        path,
        paint: CanvasPaint {
            brush: CanvasBrush::Color(color),
            alpha: 255,
            composite,
        },
    }
}

pub(super) fn canvas(ops: Vec<CanvasOp>, width: f32, height: f32) -> Command {
    Command::Canvas {
        x: 0.0,
        y: 0.0,
        width,
        height,
        list: CanvasList {
            body: Arc::new(CanvasBody {
                isolation: CanvasIsolation::Shared,
                bytes: 0,
                images: Box::new([]),
                ops: ops.into_boxed_slice(),
            }),
        },
    }
}

#[test]
fn consecutive_meshes_resolve_once_and_reuse_picture_geometry() {
    let Some(mut raster) = headless(FontLibrary::new()) else {
        return;
    };
    let ops = (0u16..500)
        .map(|index| {
            let x = f32::from(index % 25) * 2.0;
            let y = f32::from(index / 25) * 2.0;
            fill_path(
                path([x, y, 2.0, 2.0]),
                [0, 255, 0, 255],
                CanvasComposite::SourceOver,
            )
        })
        .collect();
    let scene = tree(1, [canvas(ops, 56.0, 48.0)]);
    let size = PixelSize::new(64, 64);
    raster.submit_layers(&scene, 1.0, |_| None).unwrap();
    let pixels = raster.render_rgba(size).unwrap();
    assert_eq!(pixel(&pixels, 64, 44, 34), [0, 255, 0, 255]);
    assert_eq!(pixel(&pixels, 64, 55, 51), [0; 4]);
    assert_eq!(raster.stats.render.offscreen_passes, 0,);
    raster.submit_layers(&scene, 1.0, |_| None).unwrap();
    assert_eq!(raster.render_rgba(size).unwrap(), pixels);
    assert_eq!(raster.stats.picture_reused, 1);
    assert_eq!(raster.stats.render.buffers_created, 0);
    assert_eq!(raster.stats.render.bind_groups_created, 0);
}

#[test]
fn independent_concave_canvases_share_one_multisample_resolve() {
    let Some(mut raster) = headless(FontLibrary::new()) else {
        return;
    };
    let concave = CanvasPath {
        fill: FillRule::NonZero,
        verbs: Arc::from([
            PathVerb::Move(0.0, 0.0),
            PathVerb::Line(16.0, 0.0),
            PathVerb::Line(16.0, 6.0),
            PathVerb::Line(6.0, 6.0),
            PathVerb::Line(6.0, 16.0),
            PathVerb::Line(0.0, 16.0),
            PathVerb::Close,
        ]),
    };
    let draw = |x, color| {
        let mut command = canvas(
            vec![fill_path(
                concave.clone(),
                color,
                CanvasComposite::SourceOver,
            )],
            16.0,
            16.0,
        );
        if let Command::Canvas { x: offset, .. } = &mut command {
            *offset = x;
        }
        command
    };
    let scene = tree(
        1,
        [
            draw(1.0, [255, 0, 0, 255]),
            draw(9.0, [0, 255, 0, 255]),
            draw(28.0, [0, 0, 255, 255]),
        ],
    );
    raster.submit_layers(&scene, 1.0, |_| None).unwrap();
    let pixels = raster.render_rgba(PixelSize::new(48, 20)).unwrap();
    assert_eq!(pixel(&pixels, 48, 3, 3), [255, 0, 0, 255]);
    assert_eq!(pixel(&pixels, 48, 11, 3), [0, 255, 0, 255]);
    assert_eq!(pixel(&pixels, 48, 30, 3), [0, 0, 255, 255]);
    assert_eq!(pixel(&pixels, 48, 36, 12), [0; 4]);
    assert_eq!(
        raster.stats.render.offscreen_passes, 1,
        "{:?}",
        raster.stats.render
    );
    assert_eq!(raster.stats.render.passes, 2);
    assert_eq!(raster.stats.render.canvas_msaa_passes, 1);
}

#[test]
fn packed_path_clips_intersect_and_use_their_own_ranges() {
    let Some(mut raster) = headless(FontLibrary::new()) else {
        return;
    };
    let triangle = |right| CanvasPath {
        fill: FillRule::NonZero,
        verbs: Arc::from(if right {
            [
                PathVerb::Move(0.0, 0.0),
                PathVerb::Line(32.0, 0.0),
                PathVerb::Line(32.0, 32.0),
                PathVerb::Close,
            ]
        } else {
            [
                PathVerb::Move(0.0, 0.0),
                PathVerb::Line(32.0, 0.0),
                PathVerb::Line(0.0, 32.0),
                PathVerb::Close,
            ]
        }),
    };
    let ops = vec![
        CanvasOp::Clip {
            path: triangle(false),
        },
        CanvasOp::Clip {
            path: triangle(true),
        },
        fill_path(
            path([0.0, 0.0, 32.0, 32.0]),
            [255, 0, 0, 255],
            CanvasComposite::SourceOver,
        ),
    ];
    let other = PictureId(2);
    let mut scene = tree(1, [canvas(ops, 32.0, 32.0)]);
    scene.pictures.push(Arc::new(Picture::new(
        other,
        1,
        (32.0, 0.0),
        Arc::from([canvas(
            vec![
                CanvasOp::Clip {
                    path: triangle(true),
                },
                fill_path(
                    path([0.0, 0.0, 32.0, 32.0]),
                    [0, 0, 255, 255],
                    CanvasComposite::SourceOver,
                ),
            ],
            32.0,
            32.0,
        )]),
    )));
    scene.layers[0].next = Some(LayerId(1));
    scene.layers.push(Layer {
        kind: LayerKind::Picture { picture: other },
        parent: None,
        first_child: None,
        next: None,
    });
    raster.submit_layers(&scene, 1.0, |_| None).unwrap();
    let pixels = raster.render_rgba(PixelSize::new(64, 32)).unwrap();
    assert_eq!(pixel(&pixels, 64, 15, 5), [255, 0, 0, 255]);
    assert_eq!(pixel(&pixels, 64, 5, 15), [0; 4]);
    assert_eq!(pixel(&pixels, 64, 25, 16), [0; 4]);
    assert_eq!(pixel(&pixels, 64, 57, 16), [0, 0, 255, 255]);
    assert_eq!(pixel(&pixels, 64, 37, 15), [0; 4]);
}

#[test]
fn fixed_blends_and_multiply_keep_linear_premultiplied_color() {
    use CanvasComposite::*;
    let Some(mut raster) = headless(FontLibrary::new()) else {
        return;
    };
    let modes = [
        (SourceOver, [188, 0, 187, 255]),
        (DestinationOver, [0, 0, 255, 255]),
        (DestinationOut, [0, 0, 255, 127]),
        (Lighter, [188, 0, 255, 255]),
        (Xor, [0, 0, 255, 127]),
        (Screen, [188, 0, 255, 255]),
        (Multiply, [0, 0, 187, 255]),
    ];
    for (index, (mode, expected)) in modes.into_iter().enumerate() {
        let ops = vec![fill_path(
            path([0.0, 0.0, 20.0, 20.0]),
            [255, 0, 0, 128],
            mode,
        )];
        let pixels = capture(
            &mut raster,
            index as u64,
            vec![
                Command::Fill {
                    color: [0, 0, 255, 255],
                },
                canvas(ops, 32.0, 32.0),
            ],
            PixelSize::new(32, 32),
        );
        let actual = pixel(&pixels, 32, 8, 8);
        assert!(
            actual
                .into_iter()
                .zip(expected)
                .all(|(a, b)| a.abs_diff(b) <= 2),
            "{mode:?}: {actual:?}"
        );
        assert_eq!(pixel(&pixels, 32, 25, 25), [0, 0, 255, 255]);
        assert_eq!(raster.stats.render.direct_present, mode != Multiply);
    }
}

#[test]
fn opacity_and_blur_keep_shadows_outside_the_layout_box() {
    let Some(mut raster) = headless(FontLibrary::new()) else {
        return;
    };
    let bounds = [30.0, 20.0, 12.0, 12.0];
    let [x, y, w, h] = bounds;
    for (generation, effect) in [
        Command::PushOpacity {
            x,
            y,
            w,
            h,
            alpha: 160,
        },
        Command::PushBlur {
            x,
            y,
            w,
            h,
            sigma: 2.0,
        },
    ]
    .into_iter()
    .enumerate()
    {
        let pixels = capture(
            &mut raster,
            generation as u64,
            vec![effect, shadowed(bounds), Command::Pop],
            PixelSize::new(128, 96),
        );
        let shadow = pixel(&pixels, 128, 51, 25);
        assert!(shadow[3] > 72 && shadow[1] > 220, "{shadow:?}");
        assert_eq!(pixel(&pixels, 128, 90, 25), [0; 4]);
        assert!(raster.stats.render.pooled_texture_bytes < 3 * 128 * 96 * 4);
    }
}

#[test]
fn local_backdrop_reuses_buckets_without_sampling_old_pixels() {
    let Some(mut raster) = headless(FontLibrary::new()) else {
        return;
    };
    let mut fresh = headless(FontLibrary::new()).unwrap();
    let size = PixelSize::new(256, 192);
    let scene = |x, w, h| {
        vec![
            Command::Fill {
                color: [0, 0, 0, 255],
            },
            rect([0.0, 0.0, 23.0, 192.0], [255; 4]),
            Command::PushBackdropBlur {
                x,
                y: 50.0,
                w,
                h,
                sigma: 3.0,
            },
            Command::Pop,
        ]
    };
    capture(&mut raster, 1, scene(12.0, 39.0, 41.0), size);
    let pixels = capture(&mut raster, 2, scene(0.0, 28.0, 26.0), size);
    assert_eq!(pixels, capture(&mut fresh, 2, scene(0.0, 28.0, 26.0), size));
    assert!(raster.stats.render.pooled_texture_bytes < 2 * 256 * 192 * 4);
    assert_eq!(pixel(&pixels, 256, 0, 60), [255; 4]);
    assert_eq!(pixel(&pixels, 256, 30, 60), [0, 0, 0, 255]);
}

#[test]
fn disjoint_backdrop_reads_keep_earlier_draws_in_painter_order() {
    let Some(mut raster) = headless(FontLibrary::new()) else {
        return;
    };
    let blur = |x| Command::PushBackdropBlur {
        x,
        y: 12.0,
        w: 28.0,
        h: 32.0,
        sigma: 3.0,
    };
    let pixels = capture(
        &mut raster,
        1,
        vec![
            Command::Fill {
                color: [14, 21, 34, 255],
            },
            rect([9.0, 0.0, 15.0, 64.0], [255; 4]),
            blur(16.0),
            Command::Pop,
            rect([45.0, 16.0, 15.0, 24.0], [217, 53, 80, 255]),
            blur(90.0),
            Command::Pop,
        ],
        PixelSize::new(128, 64),
    );
    assert_eq!(raster.stats.render.main_passes, 2);
    assert!(
        pixel(&pixels, 128, 24, 22)[0] > 80,
        "the first blur read earlier paint"
    );
    assert_eq!(pixel(&pixels, 128, 51, 22), [217, 53, 80, 255]);
    assert_eq!(pixel(&pixels, 128, 100, 22), [14, 21, 34, 255]);
}

#[test]
fn dense_mask_glyphs_share_a_draw_and_coalesce_uploads() {
    let fonts = FontLibrary::new();
    let mut shaper = ParleyShaper::new(fonts.clone());
    assert!(shaper.register("Sans", ROBOTO));
    let font = Arc::new(TextStyle::default());
    let key = metrics_key(
        Arc::from("ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789"),
        font,
        &[],
        18.0,
        640.0,
    );
    let text = Command::Text {
        x: 0.0,
        y: 0.0,
        shaped: shaper.metrics(&key).shaped.clone(),
        color: [0, 0, 255, 255],
        span_paints: Arc::from([]),
    };
    let Some(mut raster) = headless(fonts) else {
        return;
    };
    capture(&mut raster, 1, vec![text], PixelSize::new(640, 30));
    let stats = raster.submit_stats();
    assert_eq!(stats.render.draws, 1);
    assert!(
        stats.atlas.uploads >= 50 && stats.atlas.upload_calls <= 8,
        "{stats:?}"
    );
    assert_eq!(stats.render.atlas_upload_bytes, stats.atlas.upload_bytes);
    assert!((1..2048 * 64).contains(&stats.render.atlas_upload_bytes));
}

pub(super) fn bench_text(
    shaper: &mut ParleyShaper,
    text: Arc<str>,
    size: f32,
    width: f32,
    decorated: bool,
) -> Command {
    let spans = if decorated {
        vec![engine::scene::TextSpan {
            utf8: text.to_string(),
            color: [255, 255, 255, 255],
            gradient: Some(gradient()),
            weight: 400,
            underline: true,
            line_through: false,
            family: None,
        }]
    } else {
        Vec::new()
    };
    let key = metrics_key(text, Arc::new(TextStyle::default()), &spans, size, width);
    Command::Text {
        x: 4.0,
        y: 4.0,
        shaped: shaper.metrics(&key).shaped.clone(),
        color: [255; 4],
        span_paints: spans.iter().map(engine::scene::TextSpan::paint).collect(),
    }
}

#[test]
fn anisotropic_group_bounds_preserve_blur_and_antialiasing() {
    let Some(mut raster) = headless(FontLibrary::new()) else {
        return;
    };
    let size = PixelSize::new(128, 96);
    let scenes = [
        (
            [1.0, 0.1],
            vec![
                Command::PushBlur {
                    x: 38.0,
                    y: 300.0,
                    w: 20.0,
                    h: 140.0,
                    sigma: 10.0,
                },
                rect([38.0, 300.0, 20.0, 140.0], [255; 4]),
                Command::Pop,
            ],
            [48, 24],
        ),
        (
            [10.0, 0.1],
            vec![
                rect([5.0, 300.0, 3.0, 140.0], [255; 4]),
                rect([9.0, 300.0, 2.0, 140.0], [255; 4]),
            ],
            [35, 37],
        ),
    ];
    for ([sx, sy], body, [x, y]) in scenes {
        let mut plain = tree(1, body.clone());
        plain.root = LayerId(1);
        plain.layers[0].parent = Some(plain.root);
        plain.layers.push(Layer {
            kind: LayerKind::Transform {
                translate_x: 0.0,
                translate_y: 0.0,
                rotate_rad: 0.0,
                scale_x: sx,
                scale_y: sy,
            },
            parent: None,
            first_child: Some(LayerId(0)),
            next: None,
        });
        let mut grouped = plain.clone();
        let mut commands = vec![Command::PushOpacity {
            x: 0.0,
            y: 0.0,
            w: 2.0,
            h: 2.0,
            alpha: 255,
        }];
        commands.extend(body);
        commands.push(Command::Pop);
        grouped.pictures[0] = Arc::new(Picture::new(PictureId(1), 2, (0.0, 0.0), commands.into()));
        raster.invalidate_pictures();
        raster.submit_layers(&plain, 1.0, |_| None).unwrap();
        let reference = raster.render_rgba(size).unwrap();
        raster.submit_layers(&grouped, 1.0, |_| None).unwrap();
        let actual = raster.render_rgba(size).unwrap();
        assert!(pixel(&reference, 128, x, y)[3] > 0);
        assert!(
            actual
                .iter()
                .zip(&reference)
                .all(|(a, b)| a.abs_diff(*b) <= 1),
            "offscreen replay cropped visible pixels under {sx} × {sy}"
        );
    }
}

#[test]
fn resident_mask_pages_color_gradients_and_decorations_share_a_draw() {
    let fonts = FontLibrary::new();
    let mut shaper = ParleyShaper::new(fonts.clone());
    assert!(shaper.register("Sans", ROBOTO));
    let command = bench_text(&mut shaper, Arc::from("AB😀"), 930.0, 2800.0, true);
    let Some(mut raster) = headless(fonts) else {
        return;
    };
    let size = PixelSize::new(2800, 1200);
    let pixels = capture(&mut raster, 1, vec![command], size);
    let stats = raster.submit_stats();
    assert_eq!(stats.render.draws, 1, "{stats:?}");
    assert!(stats.atlas.bytes >= 2 * 1024 * 1024, "{stats:?}");
    if cfg!(target_os = "macos") {
        assert!(
            stats.atlas.bytes >= 6 * 1024 * 1024,
            "expected the system color emoji atlas: {stats:?}"
        );
        assert!(
            pixels
                .as_chunks::<4>()
                .0
                .iter()
                .any(|p| p[0] > 230 && p[1] > 150 && p[2] < 120 && p[3] == 255),
            "expected the system emoji's yellow pixels"
        );
    }
}

#[test]
fn rotated_rounded_mask_is_shared_by_separate_scopes() {
    let Some(mut raster) = headless(FontLibrary::new()) else {
        return;
    };
    let pixels = capture(
        &mut raster,
        1,
        vec![
            Command::PushTransform {
                translate_x: 20.0,
                translate_y: 20.0,
                rotate_rad: std::f32::consts::FRAC_PI_4,
                scale_x: 1.0,
                scale_y: 1.0,
            },
            rounded([-10.0, -10.0, 20.0, 20.0], 5.0),
            rect([-20.0, -20.0, 40.0, 40.0], [255, 0, 0, 255]),
            Command::PushTransform {
                translate_x: 2.0,
                translate_y: 0.0,
                rotate_rad: 0.0,
                scale_x: 1.0,
                scale_y: 1.0,
            },
            rect([-20.0, -20.0, 40.0, 40.0], [0, 0, 255, 255]),
            Command::Pop,
            Command::Pop,
            Command::Pop,
        ],
        PixelSize::new(40, 40),
    );
    assert_eq!(pixel(&pixels, 40, 20, 20), [0, 0, 255, 255]);
    assert_eq!(pixel(&pixels, 40, 10, 10), [0; 4]);
    assert_eq!(raster.stats.render.offscreen_passes, 1);
}

#[test]
fn timestamp_readback_keeps_frame_and_device_identity() {
    let mut raster = match Rasterizer::headless(
        RasterOptions {
            enable_gpu_timing: true,
            validation: crate::ValidationMode::AsyncOnly,
            ..RasterOptions::default()
        },
        FontLibrary::new(),
    ) {
        Ok(raster) => raster,
        Err(Status::NoDevice(_)) if std::env::var_os("IMPASTO_TEST_GPU").is_none() => return,
        Err(error) => panic!("headless renderer: {error}"),
    };
    let size = PixelSize::new(32, 32);
    let scene = tree(1, [rect([0.0, 0.0, 32.0, 32.0], [255; 4])]);
    raster.submit_layers(&scene, 1.0, |_| None).unwrap();
    for _ in 0..3 {
        raster.render_rgba(size).unwrap();
    }
    let reference = raster.submit_stats().render;
    let frame_id = 42;
    raster.begin_gpu_frame(Some(frame_id));
    raster.render_rgba(size).unwrap();
    let sample = raster.gpu_sample();
    let counters = raster.submit_stats().render;
    assert_eq!(sample.frame_id, frame_id);
    assert_eq!((counters.passes, counters.draws), (1, 1));
    assert_eq!(counters.vertex_bytes, reference.vertex_bytes);
    assert_eq!(counters.buffers_created, 0);
    if raster.device.as_ref().unwrap().gpu.caps.has_timestamp_query {
        assert_eq!(sample.status, crate::GpuTimingStatus::Pending);
        let mut updates = raster.drain_gpu_timings();
        if raster.gpu_timings_pending() {
            harness::wait_for_gpu(&raster.device.as_ref().unwrap().gpu);
            updates.extend(raster.drain_gpu_timings());
        }
        let [update] = updates.try_into().unwrap();
        let update: crate::GpuTimingUpdate = update;
        assert_eq!(update.sample.frame_id, frame_id);
        assert_eq!(update.sample.device_generation, sample.device_generation);
        assert_eq!(update.sample.status, crate::GpuTimingStatus::Ready);
        let timing = update.timing.unwrap();
        assert_eq!(timing.passes.len(), 1);
        assert_eq!(timing.passes[0].kind, crate::GpuPassKind::Main);
        assert_eq!(timing.passes[0].draws, 1);
        assert_eq!(timing.frame_span_us, timing.passes_sum_us);
        assert!(timing.frame_span_us > 0.0);
    } else {
        assert_eq!(sample.status, crate::GpuTimingStatus::Unsupported);
        assert!(raster.drain_gpu_timings().is_empty());
    }
}

#[test]
fn timestamp_capture_reports_unsupported_without_an_enabled_feature() {
    let Some(mut raster) = headless(FontLibrary::new()) else {
        return;
    };
    let size = PixelSize::new(16, 16);
    raster
        .submit_layers(
            &tree(1, [rect([0.0, 0.0, 16.0, 16.0], [255; 4])]),
            1.0,
            |_| None,
        )
        .unwrap();
    raster.begin_gpu_frame(Some(8));
    raster.render_rgba(size).unwrap();
    assert_eq!(
        raster.gpu_sample().status,
        crate::GpuTimingStatus::Unsupported
    );
    assert!(!raster.gpu_timings_pending());
}

#[test]
fn opaque_segments_preserve_painter_order() {
    let Some(mut raster) = headless(FontLibrary::new()) else {
        return;
    };
    let mut commands = vec![rect([2.0, 2.0, 11.0, 13.0], [255, 0, 0, 255]); 24];
    commands.push(rect([5.0, 5.0, 9.0, 9.0], [0, 0, 255, 255]));
    let pixels = capture(&mut raster, 1, commands, PixelSize::new(19, 23));
    assert_eq!(pixel(&pixels, 19, 2, 2), [255, 0, 0, 255]);
    assert_eq!(pixel(&pixels, 19, 6, 6), [0, 0, 255, 255]);
    assert_eq!(pixel(&pixels, 19, 4, 1), [0; 4]);
    let stats = raster.submit_stats().render;
    assert!(stats.direct_present);
    assert_eq!(stats.passes, 1);
}

#[test]
fn rounded_rectangles_leave_antialiased_edges_in_painter_order() {
    let Some(mut raster) = headless(FontLibrary::new()) else {
        return;
    };
    let mut back = rect([3.0, 3.0, 23.0, 23.0], [255, 0, 0, 255]);
    let mut front = rect([6.25, 6.5, 23.0, 23.0], [0, 0, 255, 255]);
    for command in [&mut back, &mut front] {
        if let Command::Rect { corner_radius, .. } = command {
            *corner_radius = 6.0;
        }
    }
    let mut commands = vec![back; 64];
    commands.push(front);
    let size = PixelSize::new(32, 32);
    // The rectangular scissor excludes the depth path without clipping the cards.
    let mut reference = vec![rounded([0.0, 0.0, 31.0, 31.0], 0.0)];
    reference.extend_from_slice(&commands);
    reference.push(Command::Pop);
    let expected = capture(&mut raster, 1, reference, size);
    let actual = capture(&mut raster, 2, commands, size);
    assert!(expected.iter().zip(actual).all(|(a, b)| a.abs_diff(b) <= 2));
}

#[test]
fn color_matrix_filters_composited_children_and_keeps_holes_clear() {
    let Some(mut raster) = headless(FontLibrary::new()) else {
        return;
    };
    let matrix = Arc::new([
        [0.0, 0.0, 1.0, 0.0, 0.0],
        [0.0, 1.0, 0.0, 0.0, 0.0],
        [1.0, 0.0, 0.0, 0.0, 0.0],
        [0.0, 0.0, 0.0, 0.5, 0.0],
    ]);
    let children = [
        rect([0.0, 0.0, 12.0, 12.0], [255, 0, 0, 255]),
        rect([8.0, 8.0, 12.0, 12.0], [0, 0, 255, 255]),
    ];
    let size = PixelSize::new(24, 24);
    let mut commands = vec![Command::PushColorFilter {
        matrix: Arc::clone(&matrix),
    }];
    commands.extend_from_slice(&children);
    commands.push(Command::Pop);
    let pixels = capture(&mut raster, 1, commands, size);
    assert!(pixel(&pixels, 24, 4, 4)[2] > 180);
    assert_eq!(pixel(&pixels, 24, 9, 9)[3], 128);
    assert!(pixel(&pixels, 24, 9, 9)[0] > 180);
    assert_eq!(pixel(&pixels, 24, 2, 18), [0; 4]);

    let mut scene = tree(2, children);
    scene.root = LayerId(1);
    scene.layers[0].parent = Some(scene.root);
    scene.layers.push(Layer {
        kind: LayerKind::ColorFilter { matrix },
        parent: None,
        first_child: Some(LayerId(0)),
        next: None,
    });
    raster.submit_layers(&scene, 1.0, |_| None).unwrap();
    assert_eq!(raster.render_rgba(size).unwrap(), pixels);
    assert_eq!(raster.render_rgba(size).unwrap(), pixels);
    let warm = raster.submit_stats().render;
    assert_eq!((warm.buffers_created, warm.bind_groups_created), (0, 0));
}

#[test]
fn backdrop_material_tapers_blur_and_clips_its_corners() {
    let Some(mut raster) = headless(FontLibrary::new()) else {
        return;
    };
    let commands = vec![
        rect([0.0, 0.0, 24.0, 48.0], [255, 0, 0, 255]),
        rect([24.0, 0.0, 24.0, 48.0], [0, 0, 255, 255]),
        Command::PushBackdropMaterial {
            bounds: [4.0, 4.0, 40.0, 40.0],
            corners: Some(CornerShape {
                radii: [8.0; 4],
                curve: 2.0,
            }),
            material: Arc::new(engine::scene::BackdropMaterial {
                sigma: 5.0,
                saturation: 1.0,
                brightness: 1.0,
                tint: [0.0; 4],
                taper: 1.0,
            }),
        },
        Command::Pop,
    ];
    let size = PixelSize::new(48, 48);
    let scene = tree(1, commands);
    raster.submit_layers(&scene, 1.0, |_| None).unwrap();
    let pixels = raster.render_rgba(size).unwrap();
    assert_eq!(pixel(&pixels, 48, 4, 4), [255, 0, 0, 255]);
    let upper = pixel(&pixels, 48, 23, 12);
    let lower = pixel(&pixels, 48, 23, 39);
    assert!(upper[2] > lower[2] + 50, "{upper:?} {lower:?}");
    assert!(lower[0] > upper[0]);
    assert_eq!(pixel(&pixels, 48, 23, 45), [255, 0, 0, 255]);
    raster.submit_layers(&scene, 1.0, |_| None).unwrap();
    assert_eq!(raster.render_rgba(size).unwrap(), pixels);
    assert_eq!(raster.render_rgba(size).unwrap(), pixels);
    let warm = raster.submit_stats().render;
    assert_eq!((warm.buffers_created, warm.bind_groups_created), (0, 0));
}

#[test]
fn mask_intersects_pixel_aligned_canvas_clips_with_even_odd_holes() {
    let Some(mut raster) = headless(FontLibrary::new()) else {
        return;
    };
    let mut ring = path([2.0, 2.0, 26.0, 26.0]).verbs.to_vec();
    ring.extend_from_slice(&path([8.0, 8.0, 8.0, 8.0]).verbs);
    let pixels = capture(
        &mut raster,
        1,
        vec![canvas(
            vec![
                CanvasOp::Clip {
                    path: CanvasPath {
                        fill: FillRule::EvenOdd,
                        verbs: ring.into(),
                    },
                },
                CanvasOp::Save,
                CanvasOp::Clip {
                    path: path([0.0, 0.0, 20.0, 32.0]),
                },
                fill_path(
                    path([0.0, 0.0, 32.0, 32.0]),
                    [255, 0, 0, 255],
                    CanvasComposite::SourceOver,
                ),
                CanvasOp::Restore,
                fill_path(
                    path([20.0, 0.0, 12.0, 32.0]),
                    [0, 0, 255, 255],
                    CanvasComposite::SourceOver,
                ),
            ],
            32.0,
            32.0,
        )],
        PixelSize::new(32, 32),
    );
    assert_eq!(pixel(&pixels, 32, 2, 2), [255, 0, 0, 255]);
    assert_eq!(pixel(&pixels, 32, 10, 10), [0; 4]);
    assert_eq!(pixel(&pixels, 32, 21, 10), [0, 0, 255, 255]);
    assert_eq!(pixel(&pixels, 32, 29, 10), [0; 4]);
}

#[test]
fn lyon_fills_preserve_winding_and_holes() {
    let Some(mut raster) = headless(FontLibrary::new()) else {
        return;
    };
    let ring = |fill| {
        let mut verbs = Vec::new();
        for ([x, y, w, h], reverse) in [
            ([4.0, 4.0, 24.0, 24.0], false),
            ([11.0, 11.0, 10.0, 10.0], fill == FillRule::NonZero),
        ] {
            let mut outline = [
                [x, y],
                [x + w * 0.5, y],
                [x + w, y],
                [x + w, y + h * 0.5],
                [x + w, y + h],
                [x + w * 0.5, y + h],
                [x, y + h],
                [x, y + h * 0.5],
            ];
            if reverse {
                outline.reverse();
            }
            verbs.push(PathVerb::Move(outline[0][0], outline[0][1]));
            verbs.extend(outline[1..].iter().map(|&[x, y]| PathVerb::Line(x, y)));
            verbs.push(PathVerb::Close);
        }
        CanvasPath {
            verbs: verbs.into(),
            fill,
        }
    };
    let commands = |force_lyon, fill| {
        let mut ops = Vec::new();
        if force_lyon {
            ops.push(CanvasOp::Clip {
                path: path([0.0, 0.0, 32.0, 32.0]),
            });
        }
        ops.push(fill_path(
            ring(fill),
            [225, 30, 56, 255],
            CanvasComposite::SourceOver,
        ));
        ops.push(fill_path(
            path([13.0, 13.0, 3.0, 3.0]),
            [50, 110, 200, 255],
            CanvasComposite::SourceOver,
        ));
        vec![canvas(ops, 32.0, 32.0)]
    };
    let size = PixelSize::new(32, 32);
    for (i, rule) in (1..).zip([FillRule::NonZero, FillRule::EvenOdd]) {
        let expected = capture(&mut raster, i * 2, commands(true, rule), size);
        let actual = capture(&mut raster, i * 2 + 1, commands(false, rule), size);
        assert_eq!(expected, actual);
        assert_eq!(pixel(&actual, 32, 13, 13), [50, 110, 200, 255]);
        assert_eq!(pixel(&actual, 32, 16, 16), [0; 4]);
    }
}

#[test]
fn scrolling_picture_reuses_rect_image_and_glyph_geometry() {
    let fonts = FontLibrary::new();
    let mut shaper = ParleyShaper::new(fonts.clone());
    assert!(shaper.register("Sans", ROBOTO));
    let Some(mut raster) = headless(fonts) else {
        return;
    };
    let mut scene = tree(
        1,
        [
            rect([0.0, 0.0, 64.0, 32.0], [0, 0, 255, 255]),
            Command::Image {
                x: 50.0,
                y: 2.0,
                w: 8.0,
                h: 8.0,
                source: Arc::from("icon"),
                mode: ContentMode::Fill,
                natural_size: None,
                tint: None,
                required: true,
            },
            bench_text(&mut shaper, Arc::from("Scroll"), 14.0, 48.0, false),
        ],
    );
    scene.root = LayerId(1);
    scene.layers[0].parent = Some(scene.root);
    scene.layers.push(Layer {
        kind: LayerKind::Offset { x: 0.0, y: 0.0 },
        parent: None,
        first_child: Some(LayerId(0)),
        next: None,
    });
    let size = PixelSize::new(72, 42);
    let resolve = |_: &str| {
        Some(ImagePixels {
            original_size: None,
            geometry: Default::default(),
            width: 1,
            height: 1,
            rgba: &[255, 0, 0, 255],
        })
    };
    let mut scene = Arc::new(scene);
    raster
        .submit_shared_layers(Arc::clone(&scene), 1.0, resolve)
        .unwrap();
    let original = raster.render_rgba(size).unwrap();
    assert!(raster.submit_stats().render.vertex_bytes > 0);
    Arc::make_mut(&mut scene).layers[1].kind = LayerKind::Offset { x: 4.0, y: 4.0 };
    raster.submit_shared_layers(scene, 1.0, resolve).unwrap();
    let translated = raster.render_rgba(size).unwrap();
    assert_eq!(pixel(&original, 72, 52, 5), [255, 0, 0, 255]);
    assert_eq!(pixel(&translated, 72, 56, 9), [255, 0, 0, 255]);
    let stats = raster.submit_stats();
    assert_eq!(stats.picture_reused, 1);
    assert_eq!(stats.atlas.upload_bytes, 0);
    assert!(stats.render.vertex_bytes > 0);
    assert_eq!(raster.render_rgba(size).unwrap(), translated);
    assert_eq!(raster.submit_stats().render.bind_groups_created, 0);
}

#[test]
fn image_runs_preserve_source_order_and_filtering() {
    let Some(mut raster) = headless(FontLibrary::new()) else {
        return;
    };
    let images = [
        ("red", &[255, 0, 0, 255]),
        ("green", &[0, 255, 0, 255]),
        ("blue", &[0, 0, 255, 255]),
    ];
    let scene = tree(
        1,
        images
            .iter()
            .zip([0.0, 4.0, 8.0])
            .map(|((source, _), x)| Command::Image {
                x,
                y: 0.0,
                w: 8.0,
                h: 8.0,
                source: Arc::from(*source),
                mode: ContentMode::Fill,
                natural_size: None,
                tint: None,
                required: true,
            })
            .collect::<Vec<_>>(),
    );
    raster
        .submit_layers(&scene, 1.0, |source| {
            let (_, rgba) = images.iter().find(|(name, _)| *name == source)?;
            Some(ImagePixels {
                original_size: None,
                geometry: Default::default(),
                width: 1,
                height: 1,
                rgba: rgba.as_slice(),
            })
        })
        .unwrap();
    let pixels = raster.render_rgba(PixelSize::new(16, 8)).unwrap();
    assert_eq!(pixel(&pixels, 16, 3, 3), *images[0].1);
    assert_eq!(pixel(&pixels, 16, 7, 3), *images[1].1);
    assert_eq!(pixel(&pixels, 16, 11, 3), *images[2].1);
}

#[test]
fn large_glyph_masks_track_physical_scale() {
    let fonts = FontLibrary::new();
    let mut shaper = ParleyShaper::new(fonts.clone());
    assert!(shaper.register("Sans", ROBOTO));
    let Some(mut raster) = headless(fonts) else {
        return;
    };
    let text = bench_text(&mut shaper, Arc::from("I"), 56.0, 70.0, false);
    let size = PixelSize::new(400, 400);
    let first_scene = tree(1, [text.clone()]);
    raster.submit_layers(&first_scene, 3.0, |_| None).unwrap();
    let first = raster.render_rgba(size).unwrap();
    let cold = raster.submit_stats();
    assert!(first.as_chunks::<4>().0.iter().any(|pixel| pixel[3] > 200));
    assert_eq!(cold.render.mesh_upload_bytes, 0);
    assert!(cold.atlas.uploads > 0);

    let enlarged = tree(
        2,
        [
            Command::PushTransform {
                translate_x: 0.0,
                translate_y: 0.0,
                rotate_rad: 0.0,
                scale_x: 1.25,
                scale_y: 1.25,
            },
            text,
            Command::Pop,
        ],
    );
    raster.submit_layers(&enlarged, 3.0, |_| None).unwrap();
    assert_ne!(first, raster.render_rgba(size).unwrap());
    assert_eq!(raster.submit_stats().render.mesh_upload_bytes, 0);
    assert!(raster.submit_stats().atlas.uploads > 0);
    raster.render_rgba(size).unwrap();
    assert_eq!(raster.submit_stats().atlas.uploads, 0);
}

#[test]
fn cold_static_and_rotated_text_use_masks_across_dprs() {
    let fonts = FontLibrary::new();
    let mut shaper = ParleyShaper::new(fonts.clone());
    assert!(shaper.register("Sans", ROBOTO));
    let Some(mut raster) = headless(fonts) else {
        return;
    };
    let text = bench_text(&mut shaper, Arc::from("Cold text"), 14.0, 28.0, false);
    let size = PixelSize::new(300, 120);
    for (index, dpr) in [1.0, 2.0, 2.625, 3.0].into_iter().enumerate() {
        let transform = Command::PushTransform {
            translate_x: 4.0,
            translate_y: 4.0,
            rotate_rad: if index % 2 == 1 { 0.1 } else { 0.0 },
            scale_x: 1.0,
            scale_y: 1.0,
        };
        let layers = tree(
            u64::try_from(index).unwrap() + 1,
            [transform, text.clone(), Command::Pop],
        );
        raster.submit_layers(&layers, dpr, |_| None).unwrap();
        let rgba = raster.render_rgba(size).unwrap();
        assert!(
            rgba.as_chunks::<4>().0.iter().any(|pixel| pixel[3] > 200),
            "DPR {dpr}"
        );
        let stats = raster.submit_stats();
        assert!(stats.atlas.uploads > 0, "DPR {dpr}");
    }
}

pub(super) fn display_p3_output_maps_linear_srgb_and_preserves_p3_gradient_stops() {
    let Some(mut raster) = headless(FontLibrary::new()) else {
        return;
    };
    let red = [255, 0, 0, 255];
    let mut p3 = rect([4.0, 0.0, 4.0, 4.0], red);
    if let Command::Rect { gradient, .. } = &mut p3 {
        *gradient = Some(Gradient::Linear {
            start: [0.0, 0.0],
            end: [1.0, 0.0],
            stops: [0.0, 1.0]
                .map(|offset| ColorStop {
                    offset,
                    color: red,
                    space: engine::scene::ColorSpace::DisplayP3,
                })
                .to_vec(),
        });
    }
    raster
        .submit_layers(&tree(1, [rect([0.0, 0.0, 4.0, 4.0], red), p3]), 1.0, |_| {
            None
        })
        .unwrap();
    let size = PixelSize::new(8, 4);
    let format = wgpu::TextureFormat::Rgba8UnormSrgb;
    let gpu = raster.device.as_ref().unwrap().gpu.clone();
    let target = output(&gpu, format, size);
    let config = wgpu::SurfaceConfiguration {
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
        format,
        width: size.width,
        height: size.height,
        present_mode: wgpu::PresentMode::Fifo,
        desired_maximum_frame_latency: 2,
        alpha_mode: wgpu::CompositeAlphaMode::PreMultiplied,
        view_formats: vec![],
        color_space: wgpu::SurfaceColorSpace::DisplayP3,
    };
    raster
        .encode_and_submit(
            &target.create_view(&Default::default()),
            crate::compositor::OutputFormat::surface(&config),
            size,
        )
        .unwrap();
    let bytes = read_rgba(&gpu, &target, size).unwrap();
    let rgb = pixel(&bytes, 8, 2, 2);
    assert!(
        rgb[0].abs_diff(234) <= 2 && rgb[1].abs_diff(51) <= 2 && rgb[2].abs_diff(35) <= 2,
        "{rgb:?}"
    );
    let wide = pixel(&bytes, 8, 6, 2);
    assert!(wide[0] >= 254 && wide[1] <= 4 && wide[2] <= 4, "{wide:?}");
}

pub(super) fn declarative_scroll_bindings_render_identical_pixels_on_ui_and_raster() {
    use engine::motion::{AnimProp, Easing, Tween};
    use engine::scene::{
        Extrapolate, PiecewiseColorMap, PiecewiseMap, ScrollCurve, ScrollSource, ScrollTargetProp,
    };
    use engine::text::MonoShaper;
    use engine::tree::Tree;

    let Some(mut compositor) = headless(FontLibrary::new()) else {
        return;
    };
    let Some(mut ui) = headless(FontLibrary::new()) else {
        return;
    };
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

    let mut previous = vec![];
    for target in [100.0, 135.0, 200.0, 370.0, 499.0] {
        compositor
            .sample_compositor_tracks(installed.epoch, target)
            .unwrap();
        let actual = compositor.render_rgba(size).unwrap();
        assert_ne!(previous, actual, "test scene must change at {target} ms");
        tree.tick_motions(target);
        tree.record_layers().unwrap();
        ui.submit_layers(&tree.layer_tree(), 1.0, |_| None).unwrap();
        assert!(
            actual == ui.render_rgba(size).unwrap(),
            "pixel mismatch at {target} ms"
        );
        previous = actual;
    }
}

#[test]
fn ordered_runs_preserve_overlapping_draws_across_transforms_and_clips() {
    let Some(mut raster) = headless(FontLibrary::new()) else {
        return;
    };
    let size = PixelSize::new(256, 64);
    let mut draws = Vec::new();
    for x in [10.0, 65.0, 120.0, 175.0] {
        draws.push(Command::PushTransform {
            translate_x: x,
            translate_y: 12.0,
            rotate_rad: 0.0,
            scale_x: 1.0,
            scale_y: 1.0,
        });
        draws.push(shadowed([0.0, 0.0, 22.0, 24.0]));
        draws.push(rounded([0.0, 0.0, 22.0, 24.0], 5.0));
        draws.push(rect([0.0, 0.0, 22.0, 24.0], [255, 44, 32, 168]));
        draws.push(Command::Pop);
        draws.push(Command::Pop);
    }
    let pixels = capture(&mut raster, 1, draws.clone(), size);
    assert_eq!(raster.submit_stats().render.passes, 1);
    for x in [20, 75, 130, 185] {
        assert_eq!(pixel(&pixels, 256, x, 24), pixel(&pixels, 256, 20, 24));
        assert!(pixel(&pixels, 256, x, 24)[0] > 0);
    }
    assert_eq!(capture(&mut raster, 2, draws, size), pixels);
}

#[test]
fn independent_offscreen_producers_keep_one_main_pass() {
    let Some(mut raster) = headless(FontLibrary::new()) else {
        return;
    };
    let size = PixelSize::new(384, 384);
    let mut draws = Vec::new();
    for index in 0u16..64 {
        let x = f32::from(index % 8) * 48.0 + 8.0;
        let y = f32::from(index / 8) * 48.0 + 8.0;
        draws.extend([
            Command::PushBlur {
                x,
                y,
                w: 24.0,
                h: 24.0,
                sigma: 1.0,
            },
            rect([x + 4.0, y + 4.0, 16.0, 16.0], [255, 50, 30, 255]),
            Command::Pop,
        ]);
    }
    let pixels = capture(&mut raster, 1, draws.clone(), size);
    let stats = raster.submit_stats().render;
    assert_eq!(stats.passes - stats.offscreen_passes, 1);
    assert!(stats.offscreen_passes > 0);
    assert_eq!(capture(&mut raster, 2, draws, size), pixels);
}

#[test]
fn doubled_convex_outline_respects_winding_and_alpha() {
    let Some(mut raster) = headless(FontLibrary::new()) else {
        return;
    };
    let color = [218, 102, 15, 128];
    let size = PixelSize::new(24, 24);
    let outline = [
        PathVerb::Line(18.0, 4.0),
        PathVerb::Line(18.0, 18.0),
        PathVerb::Line(4.0, 18.0),
        PathVerb::Line(4.0, 4.0),
    ];
    for (id, fill) in [(1, FillRule::EvenOdd), (2, FillRule::NonZero)] {
        let path = CanvasPath {
            fill,
            verbs: std::iter::once(PathVerb::Move(4.0, 4.0))
                .chain(outline)
                .chain(outline)
                .chain(std::iter::once(PathVerb::Close))
                .collect(),
        };
        let pixels = capture(
            &mut raster,
            id,
            vec![canvas(
                vec![fill_path(path, color, CanvasComposite::SourceOver)],
                24.0,
                24.0,
            )],
            size,
        );
        let alpha = pixel(&pixels, 24, 8, 8)[3];
        assert_eq!(
            alpha,
            if fill == FillRule::EvenOdd {
                0
            } else {
                color[3]
            }
        );
    }
}

#[test]
fn exhausted_glyph_budget_keeps_the_previous_output_until_resources_are_ready() {
    use std::sync::mpsc;
    use std::time::{Duration, Instant};

    if crate::prepare::pool().is_none() {
        return;
    }
    let fonts = FontLibrary::new();
    let mut shaper = ParleyShaper::new(fonts.clone());
    assert!(shaper.register("Sans", ROBOTO));
    let Some(mut raster) = headless(fonts) else {
        return;
    };
    let size = PixelSize::new(150, 60);
    let format = wgpu::TextureFormat::Rgba8UnormSrgb;
    let gpu = raster.device.as_ref().unwrap().gpu.clone();
    let texture = output(&gpu, format, size);
    let view = texture.create_view(&Default::default());
    raster
        .submit_layers(
            &tree(1, [rect([0.0, 0.0, 150.0, 60.0], [0, 32, 191, 255])]),
            1.0,
            |_| None,
        )
        .unwrap();
    raster.encode_and_submit(&view, format, size).unwrap();
    let previous = read_rgba(&gpu, &texture, size).unwrap();

    let (wake, signal) = mpsc::channel();
    raster.set_resource_wake(move || {
        let _ = wake.send(());
    });
    raster.set_resource_prepare_deadline(Some(Instant::now()));
    raster
        .submit_layers(
            &tree(
                2,
                [bench_text(
                    &mut shaper,
                    Arc::from("Cold text"),
                    20.0,
                    150.0,
                    false,
                )],
            ),
            1.0,
            |_| None,
        )
        .unwrap();
    assert_eq!(
        raster.encode_and_submit(&view, format, size),
        Err(Status::ResourcesPending)
    );
    assert_eq!(read_rgba(&gpu, &texture, size).unwrap(), previous);

    signal.recv_timeout(Duration::from_secs(5)).unwrap();
    assert!(raster.collect_resources());
    raster.set_resource_prepare_deadline(None);
    raster.encode_and_submit(&view, format, size).unwrap();
    assert_ne!(read_rgba(&gpu, &texture, size).unwrap(), previous);
}

#[test]
fn backdrop_impulse_tracks_gaussian_across_pyramid_levels() {
    let Some(mut raster) = headless(FontLibrary::new()) else {
        return;
    };
    // A one-column impulse gives the 1-D marginal of the separable kernel.
    // Opaque black avoids alpha quantization. Compare in linear light.
    let size = PixelSize::new(257, 19);
    for (generation, sigma) in (1..).zip([4.0f32, 8.0, 8.1, 16.0, 32.0]) {
        let pixels = capture(
            &mut raster,
            generation,
            vec![
                Command::Fill {
                    color: [0, 0, 0, 255],
                },
                rect([128.0, 0.0, 1.0, 19.0], [255; 4]),
                Command::PushBackdropBlur {
                    x: 0.0,
                    y: 0.0,
                    w: 257.0,
                    h: 19.0,
                    sigma,
                },
                Command::Pop,
            ],
            size,
        );
        let mut squared_error = 0.0;
        let mut mass = 0.0;
        for x in 0..257u16 {
            let srgb = f32::from(pixel(&pixels, 257, usize::from(x), 9)[0]) / 255.0;
            let actual = if srgb <= 0.04045 {
                srgb / 12.92
            } else {
                ((srgb + 0.055) / 1.055).powf(2.4)
            };
            let distance = (f32::from(x) - 128.0) / sigma;
            let gaussian =
                (-0.5 * distance * distance).exp() / (std::f32::consts::TAU.sqrt() * sigma);
            squared_error += (actual - gaussian).powi(2);
            mass += actual;
        }
        assert!((mass - 1.0).abs() < 0.08, "sigma {sigma}, mass {mass}");
        assert!(
            (squared_error / 257.0).sqrt() < 1.0 / 255.0,
            "sigma {sigma}, squared error {squared_error}"
        );
    }
}

#[test]
fn shared_backdrops_match_independent_snapshots_and_keep_foreground() {
    let Some(mut raster) = headless(FontLibrary::new()) else {
        return;
    };
    let size = PixelSize::new(151, 71);
    let scene = |cards: &[u16]| {
        let mut commands = vec![Command::Fill {
            color: [16, 25, 39, 255],
        }];
        for x in (0..151u16).step_by(12) {
            commands.push(rect([f32::from(x), 0.0, 4.0, 71.0], [255; 4]));
        }
        for &x in cards {
            commands.push(Command::PushBackdropBlur {
                x: f32::from(x),
                y: 8.0,
                w: 24.0,
                h: 52.0,
                sigma: 9.0,
            });
            commands.push(rect([f32::from(x) + 4.0, 10.0, 8.0, 8.0], [255, 0, 0, 255]));
            commands.push(Command::Pop);
        }
        commands
    };
    let left = capture(&mut raster, 1, scene(&[31]), size);
    let right = capture(&mut raster, 2, scene(&[86]), size);
    let both = capture(&mut raster, 3, scene(&[31, 86]), size);
    assert_eq!(
        raster.stats.render.backdrop_passes, 4,
        "one snapshot and three blur passes"
    );
    for y in 0..71 {
        for x in 0..151 {
            let reference = if x < 75 { &left } else { &right };
            assert_eq!(
                pixel(&both, 151, x, y),
                pixel(reference, 151, x, y),
                "pixel {x},{y}"
            );
        }
    }
}

#[test]
fn direct_arena_recovers_after_flush_without_submission() {
    let Some(raster) = headless(FontLibrary::new()) else {
        return;
    };
    let gpu = &raster.device.as_ref().unwrap().gpu;
    if !gpu.caps.direct_upload {
        return;
    }
    let mut arena = crate::arena::FrameArena::new(gpu);
    for frame in 0..4 {
        arena.reset(gpu).unwrap();
        arena.vertices(gpu, &[frame; 4]).unwrap();
        let mut prelude = None;
        arena.flush(gpu, &mut prelude).unwrap();
        assert!(prelude.is_none());
        if frame > 0 {
            arena.submitted(gpu, gpu.submit([]));
            gpu.device
                .poll(wgpu::PollType::wait_indefinitely())
                .unwrap();
        }
    }
    assert_eq!(arena.buffers_created, 0);
}

#[test]
fn scrolling_backdrop_preserves_the_grid_at_odd_viewport_edges() {
    let Some(mut raster) = headless(FontLibrary::new()) else {
        return;
    };
    let size = PixelSize::new(253, 137);
    let scene = |x| {
        let mut commands = vec![Command::Fill {
            color: [12, 32, 82, 255],
        }];
        for i in 0..24u16 {
            commands.push(rect(
                [f32::from(i) * 11.0, f32::from(i % 5) * 8.0, 5.0, 110.0],
                [255; 4],
            ));
        }
        commands.extend([
            Command::PushBackdropBlur {
                x,
                y: 24.0,
                w: 200.0,
                h: 120.0,
                sigma: 18.0,
            },
            Command::Pop,
        ]);
        commands
    };
    let a = capture(&mut raster, 1, scene(61.0), size);
    let b = capture(&mut raster, 2, scene(62.0), size);
    for y in 25..137 {
        for x in 65..253 {
            assert_eq!(pixel(&a, 253, x, y), pixel(&b, 253, x, y), "pixel {x},{y}");
        }
    }
}

#[test]
fn elliptical_radial_gradient_scales_axes_independently() {
    let Some(mut raster) = headless(FontLibrary::new()) else {
        return;
    };
    let size = PixelSize::new(200, 80);
    let paint_with = |radii, repeat| {
        vec![
            RectPaint {
                color: [0, 0, 0, 255],
                stroke_width: 0.0,
                stroke_color: [0; 4],
                gradient: Some(Gradient::Radial {
                    center: [0.5, 0.5],
                    radii,
                    repeat,
                    stops: vec![
                        ColorStop::srgb(0.0, [255, 0, 0, 255]),
                        ColorStop::srgb(1.0, [0, 0, 255, 255]),
                    ],
                }),
                shadow: None,
                box_shadows: [].into(),
            }
            .command([0.0, 0.0, 200.0, 80.0], 0.0, None),
        ]
    };

    // Elliptical closest-side on 200x80 => rx = 100pt, ry = 40pt ([0.5, 0.5]).
    let ellipse = capture(&mut raster, 1, paint_with([0.5, 0.5], None), size);
    let half_x = pixel(&ellipse, 200, 150, 40);
    let half_y = pixel(&ellipse, 200, 100, 60);
    assert!(
        half_x[0] > 80 && half_x[2] > 80 && half_y[0] > 80 && half_y[2] > 80,
        "midpoint ellipse samples should blend red and blue: x={half_x:?} y={half_y:?}"
    );
    assert!(
        half_x[0].abs_diff(half_y[0]) <= 4 && half_x[2].abs_diff(half_y[2]) <= 4,
        "ellipse should progress equally along x/rx and y/ry: x={half_x:?} y={half_y:?}"
    );

    // Circular closest-side on 200x80 => rx = ry = 40pt ([0.2, 0.5]); x=150 is dx=50 > 40 -> pure blue.
    let circle = capture(&mut raster, 2, paint_with([0.2, 0.5], None), size);
    let outside_circle = pixel(&circle, 200, 150, 40);
    assert!(
        outside_circle[0] <= 4 && outside_circle[2] >= 250,
        "circular control should reach end stop at dx=50 > r=40: {outside_circle:?}"
    );

    // Dense 1% repeating ellipse (`closest-side`, 2 authored stops) + visible border.
    let dense = capture(
        &mut raster,
        3,
        vec![
            RectPaint {
                color: [0, 0, 0, 255],
                stroke_width: 4.0,
                stroke_color: [0, 255, 0, 255],
                gradient: Some(Gradient::Radial {
                    center: [0.5, 0.5],
                    radii: [0.5, 0.5],
                    repeat: Some([0.0, 0.01]),
                    stops: vec![
                        ColorStop::srgb(0.0, [255, 0, 0, 255]),
                        ColorStop::srgb(1.0, [0, 0, 255, 255]),
                    ],
                }),
                shadow: None,
                box_shadows: [].into(),
            }
            .command([0.0, 0.0, 200.0, 80.0], 0.0, None),
        ],
        size,
    );
    let border_px = pixel(&dense, 200, 1, 40);
    assert!(
        border_px[1] >= 200 && border_px[0] <= 10,
        "expected visible green border with dense repeating ellipse: {border_px:?}"
    );
    let mut saw_red_phase = false;
    let mut saw_blue_phase = false;
    for y in 12..68 {
        for x in 105..190 {
            let px = pixel(&dense, 200, x, y);
            if px[0] > 160 && px[2] < 100 {
                saw_red_phase = true;
            }
            if px[2] > 160 && px[0] < 100 {
                saw_blue_phase = true;
            }
        }
    }
    assert!(
        saw_red_phase && saw_blue_phase,
        "dense repeating rings must render both red and blue phases: red={saw_red_phase} blue={saw_blue_phase}"
    );

    // Repeating farthest-corner (`red 0%, blue 50%`) keeps red->blue transitions in the outer ring (75%).
    let half_sqrt2 = 0.5 * std::f32::consts::SQRT_2;
    let outer_ring = capture(
        &mut raster,
        4,
        paint_with([half_sqrt2, half_sqrt2], Some([0.0, 0.5])),
        size,
    );
    let ring_75 = pixel(&outer_ring, 200, 175, 70);
    assert!(
        ring_75[0] > 80 && ring_75[2] > 80,
        "outer repeating ring at 75% should blend red and blue: {ring_75:?}"
    );

    // Non-repeating `closest-side` ending at 200% puts the closest-side boundary at 50% mix.
    let over_100 = capture(&mut raster, 5, paint_with([1.0, 1.0], None), size);
    let edge_x = pixel(&over_100, 200, 199, 40);
    let edge_y = pixel(&over_100, 200, 100, 79);
    assert!(
        edge_x[0] > 80 && edge_x[2] > 80 && edge_y[0] > 80 && edge_y[2] > 80,
        "stops >100% must still be midway at closest-side boundary: x={edge_x:?} y={edge_y:?}"
    );

    // Oversized gradient stop count (> MAX_STOPS) must fall back to base fill and border instead of dropping the rect.
    let too_many_stops = (0..300)
        .map(|i| ColorStop::srgb(i as f32 / 299.0, [255, 0, 0, 255]))
        .collect();
    let fallback = capture(
        &mut raster,
        6,
        vec![
            RectPaint {
                color: [0, 255, 0, 255],
                stroke_width: 4.0,
                stroke_color: [255, 255, 0, 255],
                gradient: Some(Gradient::Linear {
                    start: [0.0, 0.0],
                    end: [1.0, 0.0],
                    stops: too_many_stops,
                }),
                shadow: None,
                box_shadows: [].into(),
            }
            .command([0.0, 0.0, 200.0, 80.0], 0.0, None),
        ],
        size,
    );
    let fallback_fill = pixel(&fallback, 200, 100, 40);
    let fallback_border = pixel(&fallback, 200, 1, 40);
    assert!(
        fallback_fill[1] >= 250 && fallback_fill[0] <= 4 && fallback_fill[2] <= 4,
        "failed gradient packing must preserve base fill: {fallback_fill:?}"
    );
    assert!(
        fallback_border[0] >= 240 && fallback_border[1] >= 240 && fallback_border[2] <= 10,
        "failed gradient packing must preserve border: {fallback_border:?}"
    );
}

#[test]
fn translucent_gradients_preserve_base_fill_across_zero_and_positive_radius() {
    use engine::text::MonoShaper;
    use engine::tree::Tree;

    let Some(mut raster) = headless(FontLibrary::new()) else {
        return;
    };
    let size = PixelSize::new(200, 80);
    let mut render_over_black_parent = |gradient| {
        let mut tree = Tree::new(MonoShaper::default());
        tree.set_viewport(0.0, 0.0, 200.0, 80.0).unwrap();
        let parent = tree.decorated([0, 0, 0, 255], 0.0).unwrap();
        tree.set_size(parent, 200.0, 80.0).unwrap();
        let child = tree.decorated([255, 255, 255, 255], 0.0).unwrap();
        tree.set_size(child, 200.0, 80.0).unwrap();
        tree.set_gradient(child, Some(gradient)).unwrap();
        tree.add_child(parent, child).unwrap();
        tree.layout().unwrap();
        tree.record_layers().unwrap();
        raster
            .submit_layers(&tree.layer_tree(), 1.0, |_| None)
            .unwrap();
        raster.render_rgba(size).unwrap()
    };

    let stops = vec![
        ColorStop::srgb(0.0, [255, 0, 0, 255]),
        ColorStop::srgb(1.0, [0, 0, 255, 128]),
    ];

    // Zero-radius collapsed path (`closest-side at 0% 50%`) composites in engine::tree::record::pass.
    let collapsed = render_over_black_parent(Gradient::Radial {
        center: [0.0, 0.5],
        radii: [0.0, 0.5],
        repeat: None,
        stops: stops.clone(),
    });
    // Positive-radius GPU path (`closest-side at 1% 50%`) composites over white fill in compiler + ui.wgsl.
    let positive = render_over_black_parent(Gradient::Radial {
        center: [0.01, 0.5],
        radii: [0.01, 0.5],
        repeat: None,
        stops,
    });

    let collapsed_edge = pixel(&collapsed, 200, 190, 40);
    let positive_edge = pixel(&positive, 200, 190, 40);
    assert_eq!(
        collapsed_edge[3], 255,
        "collapsed translucent stop over white must remain opaque: {collapsed_edge:?}"
    );
    assert_eq!(
        positive_edge[3], 255,
        "positive-radius translucent gradient over white must remain opaque: {positive_edge:?}"
    );
    assert!(
        positive_edge[0] > 160 && positive_edge[1] > 160 && positive_edge[2] >= 250,
        "far edge should show translucent blue over white (not black parent): {positive_edge:?}"
    );
    for ch in 0..4 {
        assert!(
            collapsed_edge[ch].abs_diff(positive_edge[ch]) <= 2,
            "zero-radius and positive-radius far-edge color diverged on channel {ch}: collapsed={collapsed_edge:?} positive={positive_edge:?}"
        );
    }

    // Two-stop translucent linear gradient over white must bypass inline shortcut and keep white base fill.
    let linear_translucent = render_over_black_parent(Gradient::Linear {
        start: [0.0, 0.5],
        end: [1.0, 0.5],
        stops: vec![
            ColorStop::srgb(0.0, [255, 0, 0, 128]),
            ColorStop::srgb(1.0, [0, 0, 255, 128]),
        ],
    });
    let linear_mid = pixel(&linear_translucent, 200, 100, 40);
    assert_eq!(
        linear_mid[3], 255,
        "translucent linear gradient over opaque white must remain opaque: {linear_mid:?}"
    );
    assert!(
        linear_mid[1] > 150,
        "expected preserved white base fill to contribute green channel: {linear_mid:?}"
    );
}

fn wide_glyph_ttf(head_xmax: i16) -> Vec<u8> {
    fn be16(buf: &mut Vec<u8>, v: u16) {
        buf.extend_from_slice(&v.to_be_bytes());
    }
    fn be16i(buf: &mut Vec<u8>, v: i16) {
        buf.extend_from_slice(&v.to_be_bytes());
    }
    fn be32(buf: &mut Vec<u8>, v: u32) {
        buf.extend_from_slice(&v.to_be_bytes());
    }
    fn table_checksum(bytes: &[u8]) -> u32 {
        let mut sum = 0u32;
        for chunk in bytes.chunks(4) {
            let mut word = [0u8; 4];
            word[..chunk.len()].copy_from_slice(chunk);
            sum = sum.wrapping_add(u32::from_be_bytes(word));
        }
        sum
    }

    let mut head = Vec::with_capacity(54);
    be32(&mut head, 0x0001_0000);
    be32(&mut head, 0x0001_0000);
    be32(&mut head, 0);
    be32(&mut head, 0x5F0F_3CF5);
    be16(&mut head, 0x000B);
    be16(&mut head, 1000);
    head.extend_from_slice(&[0u8; 16]);
    be16i(&mut head, 0);
    be16i(&mut head, 0);
    be16i(&mut head, head_xmax);
    be16i(&mut head, 800);
    be16(&mut head, 0);
    be16(&mut head, 8);
    be16i(&mut head, 2);
    be16i(&mut head, 0);
    be16i(&mut head, 0);

    let mut hhea = Vec::with_capacity(36);
    be32(&mut hhea, 0x0001_0000);
    be16i(&mut hhea, 800);
    be16i(&mut hhea, -200);
    be16i(&mut hhea, 0);
    be16(&mut hhea, 3500);
    be16i(&mut hhea, 0);
    be16i(&mut hhea, 0);
    be16i(&mut hhea, 3500);
    be16i(&mut hhea, 1);
    be16i(&mut hhea, 0);
    be16i(&mut hhea, 0);
    hhea.extend_from_slice(&[0u8; 10]);
    be16(&mut hhea, 2);

    let mut maxp = Vec::with_capacity(32);
    be32(&mut maxp, 0x0001_0000);
    be16(&mut maxp, 2);
    be16(&mut maxp, 4);
    be16(&mut maxp, 1);
    maxp.extend_from_slice(&[0u8; 18]);
    be16(&mut maxp, 1);
    maxp.extend_from_slice(&[0u8; 4]);

    let mut os2 = Vec::with_capacity(96);
    be16(&mut os2, 4);
    be16i(&mut os2, 1000);
    be16(&mut os2, 400);
    be16(&mut os2, 5);
    os2.extend_from_slice(&[0u8; 26]);
    be32(&mut os2, 1);
    os2.extend_from_slice(&[0u8; 12]);
    os2.extend_from_slice(b"IMPA");
    be16(&mut os2, 0x0040);
    be16(&mut os2, 0x0041);
    be16(&mut os2, 0x0041);
    be16i(&mut os2, 800);
    be16i(&mut os2, -200);
    be16i(&mut os2, 0);
    be16(&mut os2, 800);
    be16(&mut os2, 200);
    be32(&mut os2, 1);
    be32(&mut os2, 0);
    be16i(&mut os2, 500);
    be16i(&mut os2, 700);
    be16(&mut os2, 0);
    be16(&mut os2, 0x0020);
    be16(&mut os2, 0);

    let mut hmtx = Vec::with_capacity(8);
    be16(&mut hmtx, 500);
    be16i(&mut hmtx, 0);
    be16(&mut hmtx, 3500);
    be16i(&mut hmtx, 0);

    let mut cmap = Vec::with_capacity(44);
    be16(&mut cmap, 0);
    be16(&mut cmap, 1);
    be16(&mut cmap, 3);
    be16(&mut cmap, 1);
    be32(&mut cmap, 12);
    be16(&mut cmap, 4);
    be16(&mut cmap, 32);
    be16(&mut cmap, 0);
    be16(&mut cmap, 4);
    be16(&mut cmap, 4);
    be16(&mut cmap, 1);
    be16(&mut cmap, 0);
    be16(&mut cmap, 0x0041);
    be16(&mut cmap, 0xFFFF);
    be16(&mut cmap, 0);
    be16(&mut cmap, 0x0041);
    be16(&mut cmap, 0xFFFF);
    be16i(&mut cmap, 1 - 0x0041);
    be16i(&mut cmap, 1);
    be16(&mut cmap, 0);
    be16(&mut cmap, 0);

    let mut glyf = Vec::with_capacity(34);
    be16i(&mut glyf, 1);
    be16i(&mut glyf, 0);
    be16i(&mut glyf, 0);
    be16i(&mut glyf, 3500);
    be16i(&mut glyf, 800);
    be16(&mut glyf, 3);
    be16(&mut glyf, 0);
    glyf.extend_from_slice(&[0x01, 0x01, 0x01, 0x01]);
    for dx in [0i16, 0, 3500, 0] {
        be16i(&mut glyf, dx);
    }
    for dy in [0i16, 800, 0, -800] {
        be16i(&mut glyf, dy);
    }

    let mut loca = Vec::with_capacity(6);
    be16(&mut loca, 0);
    be16(&mut loca, 0);
    be16(
        &mut loca,
        u16::try_from(glyf.len() / 2).expect("glyf length fits short loca"),
    );

    let mut name_strings = Vec::new();
    let entries = [(1u16, "Sans"), (2, "Regular"), (4, "Sans"), (6, "Sans")];
    let mut name = Vec::new();
    be16(&mut name, 0);
    be16(
        &mut name,
        u16::try_from(entries.len()).expect("name entries fit u16"),
    );
    be16(
        &mut name,
        u16::try_from(6 + entries.len() * 12).expect("name storage offset fits u16"),
    );
    for &(name_id, text) in &entries {
        let offset = u16::try_from(name_strings.len()).expect("name offset fits u16");
        for unit in text.encode_utf16() {
            be16(&mut name_strings, unit);
        }
        let len = u16::try_from(name_strings.len()).expect("name end fits u16") - offset;
        be16(&mut name, 3);
        be16(&mut name, 1);
        be16(&mut name, 0x0409);
        be16(&mut name, name_id);
        be16(&mut name, len);
        be16(&mut name, offset);
    }
    name.extend_from_slice(&name_strings);

    let mut post = vec![0u8; 32];
    post[1] = 3;

    let tables: [(&[u8; 4], Vec<u8>); 10] = [
        (b"OS/2", os2),
        (b"cmap", cmap),
        (b"glyf", glyf),
        (b"head", head),
        (b"hhea", hhea),
        (b"hmtx", hmtx),
        (b"loca", loca),
        (b"maxp", maxp),
        (b"name", name),
        (b"post", post),
    ];

    let table_count = u16::try_from(tables.len()).expect("table count fits u16");
    let header_len = 12 + tables.len() * 16;
    let mut out = vec![0u8; header_len];
    out[0..4].copy_from_slice(&0x0001_0000u32.to_be_bytes());
    out[4..6].copy_from_slice(&table_count.to_be_bytes());
    out[6..8].copy_from_slice(&128u16.to_be_bytes());
    out[8..10].copy_from_slice(&3u16.to_be_bytes());
    out[10..12].copy_from_slice(&(table_count * 16 - 128).to_be_bytes());

    let mut head_offset = 0usize;
    for (index, (tag, data)) in tables.iter().enumerate() {
        let offset = out.len();
        if *tag == b"head" {
            head_offset = offset;
        }
        out.extend_from_slice(data);
        while !out.len().is_multiple_of(4) {
            out.push(0);
        }
        let record = 12 + index * 16;
        out[record..record + 4].copy_from_slice(*tag);
        out[record + 4..record + 8].copy_from_slice(&table_checksum(data).to_be_bytes());
        out[record + 8..record + 12].copy_from_slice(
            &u32::try_from(offset)
                .expect("table offset fits u32")
                .to_be_bytes(),
        );
        out[record + 12..record + 16].copy_from_slice(
            &u32::try_from(data.len())
                .expect("table length fits u32")
                .to_be_bytes(),
        );
    }
    let adjustment = 0xB1B0_AFBAu32.wrapping_sub(table_checksum(&out));
    out[head_offset + 8..head_offset + 12].copy_from_slice(&adjustment.to_be_bytes());
    out
}

#[test]
fn wide_glyph_survives_horizontal_clip() {
    let size = PixelSize::new(100, 40);
    let marker = rect([58.0, 0.0, 1.0, 1.0], [255, 0, 0, 255]);
    for head_xmax in [3500, 1000] {
        let fonts = FontLibrary::new();
        let mut shaper = ParleyShaper::new(fonts.clone());
        assert!(shaper.register("Sans", &wide_glyph_ttf(head_xmax)));
        let key = metrics_key(
            Arc::from("A"),
            Arc::new(TextStyle::default()),
            &[],
            20.0,
            100.0,
        );
        let text = Command::Text {
            x: 0.0,
            y: 0.0,
            shaped: shaper.metrics(&key).shaped.clone(),
            color: [0, 0, 255, 255],
            span_paints: Arc::from([]),
        };
        let Some(mut raster) = headless(fonts) else {
            return;
        };
        let clipped = capture(
            &mut raster,
            1,
            vec![
                rounded([50.0, 0.0, 20.0, 40.0], 0.0),
                marker.clone(),
                text.clone(),
                Command::Pop,
            ],
            size,
        );
        let unclipped = capture(&mut raster, 2, vec![marker.clone(), text], size);
        assert_eq!(pixel(&unclipped, 100, 55, 12), [0, 0, 255, 255]);
        assert_eq!(
            pixel(&clipped, 100, 55, 12),
            [0, 0, 255, 255],
            "wide glyph ink inside clip must survive (head_xmax={head_xmax})"
        );
    }
}

#[test]
fn synthetic_bold_italic_survives_edge_clip() {
    let fonts = FontLibrary::new();
    let mut shaper = ParleyShaper::new(fonts.clone());
    assert!(shaper.register("Sans", ROBOTO));
    let style = TextStyle {
        weight: 700,
        slant: engine::scene::FontSlant::Italic,
        ..TextStyle::default()
    };
    let key = metrics_key(Arc::from("V"), Arc::new(style), &[], 120.0, 240.0);
    let text = Command::Text {
        x: 20.0,
        y: 20.0,
        shaped: shaper.metrics(&key).shaped.clone(),
        color: [0, 0, 255, 255],
        span_paints: Arc::from([]),
    };
    let Some(mut unclipped_raster) = headless(fonts.clone()) else {
        return;
    };
    let size = PixelSize::new(240, 180);
    let unclipped = capture(&mut unclipped_raster, 1, vec![text.clone()], size);
    let mut rightmost: Option<(usize, usize, [u8; 4])> = None;
    for y in 0..180usize {
        for x in 0..240usize {
            let px = pixel(&unclipped, 240, x, y);
            if px[3] > 0 && px[2] > 0 && rightmost.is_none_or(|(best_x, _, _)| x > best_x) {
                rightmost = Some((x, y, px));
            }
        }
    }
    let (max_x, row_y, expected_px) = rightmost.expect("rendered bold-italic glyph ink");
    let clip_x = f32::from(u16::try_from(max_x).expect("x fits u16")) - 1.0;

    let Some(mut cold_raster) = headless(fonts) else {
        return;
    };
    let clipped = capture(
        &mut cold_raster,
        1,
        vec![
            rounded([clip_x, 0.0, 20.0, 180.0], 0.0),
            rect([clip_x + 5.0, 179.0, 1.0, 1.0], [255, 0, 0, 255]),
            text,
            Command::Pop,
        ],
        size,
    );
    assert_eq!(
        pixel(&clipped, 240, max_x, row_y),
        expected_px,
        "rightmost synthetic bold-italic ink at ({max_x}, {row_y}) must survive clip"
    );
}
