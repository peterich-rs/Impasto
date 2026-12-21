use std::sync::Arc;

use engine::scene::LayerTree;
use engine::text::{Shaper, metrics_key};

use crate::{FontLibrary, PixelSize, RasterOptions, Rasterizer, SkiaShaper};

mod golden;
mod harness;
mod phase1_cache;
mod phase2_partial;
mod shaper_tree;

use harness::{rect, tree};

#[test]
fn font_library_and_shaper_measure_default_sans() {
    let fonts = FontLibrary::new();
    let mut shaper = SkiaShaper::new(fonts);
    assert!(shaper.register("Sans", crate::DEFAULT_SANS_FONT));
    let key = metrics_key(
        Arc::from("Hello Skia"),
        Arc::new(engine::scene::TextStyle {
            family: Some("Sans".to_owned()),
            ..Default::default()
        }),
        &[],
        16.0,
        200.0,
    );
    let metrics = shaper.metrics(&key);
    assert!(metrics.size.width > 0.0);
    assert!(metrics.size.height > 0.0);
    assert!(!metrics.lines.is_empty());
}

#[test]
fn headless_rasterizer_produces_rgba_buffer() {
    let Ok(mut raster) = Rasterizer::headless(RasterOptions::default(), FontLibrary::new()) else {
        panic!("headless rasterizer creation failed");
    };
    let tree = Arc::new(LayerTree::empty());
    assert!(raster.submit_shared_layers(tree, 1.0, |_| None).is_ok());
    let Ok(rgba) = raster.render_rgba(PixelSize::new(32, 16)) else {
        panic!("render_rgba failed");
    };
    assert_eq!(rgba.len(), 32 * 16 * 4);
}

#[test]
fn a1_dashed_and_dotted_borders_render_with_gaps() {
    let mut raster = harness::headless(FontLibrary::new());
    let border_cmd = engine::scene::RectPaint {
        stroke_width: 4.0,
        stroke_color: [255, 0, 0, 255],
        stroke_style: engine::scene::StrokeLineStyle::Dashed,
        ..Default::default()
    }
    .command([4.0, 4.0, 56.0, 24.0], 0.0, None);
    let outline_cmd = engine::scene::RectPaint {
        stroke_width: 2.0,
        stroke_color: [0, 0, 255, 255],
        stroke_style: engine::scene::StrokeLineStyle::Dotted,
        ..Default::default()
    }
    .command([2.0, 36.0, 60.0, 16.0], 0.0, None);

    let pixels = harness::capture(
        &mut raster,
        1,
        vec![border_cmd, outline_cmd],
        PixelSize::new(64, 64),
    );
    // Count drawn vs transparent pixels along top dashed edge (y = 5, x in 6..58).
    let red_pixels = (6..58)
        .filter(|&x| harness::pixel(&pixels, 64, x, 5)[0] > 200)
        .count();
    let gap_pixels = (6..58)
        .filter(|&x| harness::pixel(&pixels, 64, x, 5)[3] == 0)
        .count();
    assert!(red_pixels > 5, "dashed stroke should draw dashes");
    assert!(gap_pixels > 5, "dashed stroke should leave gaps");

    let blue_pixels = (4..60)
        .filter(|&x| harness::pixel(&pixels, 64, x, 37)[2] > 200)
        .count();
    let blue_gaps = (4..60)
        .filter(|&x| harness::pixel(&pixels, 64, x, 37)[3] == 0)
        .count();
    assert!(blue_pixels > 2 && blue_gaps > 5, "dotted stroke should dot");
}

#[test]
fn a2_blend_inset_shadow_and_drop_shadow_filter_render() {
    use engine::scene::{BlendMode, BoxShadow, Command, DropShadow, RectPaint};
    let mut raster = harness::headless(FontLibrary::new());

    // 1. Multiply blend: red base + blue overlapping rect in PushBlend(Multiply) -> near black (dark).
    let base = RectPaint {
        color: [255, 0, 0, 255],
        ..Default::default()
    }
    .command([0.0, 0.0, 32.0, 32.0], 0.0, None);
    let top = RectPaint {
        color: [0, 0, 255, 255],
        ..Default::default()
    }
    .command([0.0, 0.0, 32.0, 32.0], 0.0, None);

    // 2. Inset box-shadow: white box with dark inset shadow from (8, 8).
    let inset_box = RectPaint {
        color: [255, 255, 255, 255],
        box_shadows: Arc::from([BoxShadow {
            offset: [6.0, 6.0],
            blur_sigma: 0.0,
            spread: 0.0,
            color: [0, 0, 0, 255],
            inset: true,
        }]),
        ..Default::default()
    }
    .command([36.0, 4.0, 24.0, 24.0], 0.0, None);

    // 3. PushDropShadow: opaque green square with solid red drop shadow offset (6, 6).
    let shadowed = RectPaint {
        color: [0, 255, 0, 255],
        ..Default::default()
    }
    .command([4.0, 36.0, 20.0, 20.0], 0.0, None);

    let pixels = harness::capture(
        &mut raster,
        2,
        vec![
            base,
            Command::PushBlend {
                x: 0.0,
                y: 0.0,
                w: 32.0,
                h: 32.0,
                mode: BlendMode::Multiply,
            },
            top,
            Command::Pop,
            inset_box,
            Command::PushDropShadow {
                x: 4.0,
                y: 36.0,
                w: 20.0,
                h: 20.0,
                shadows: Arc::from([DropShadow {
                    offset: [6.0, 6.0],
                    blur_sigma: 0.0,
                    color: [255, 0, 0, 255],
                }]),
            },
            shadowed,
            Command::Pop,
        ],
        PixelSize::new(64, 64),
    );
    // Multiply of (255,0,0) and (0,0,255) == (0,0,0,255).
    assert_eq!(harness::pixel(&pixels, 64, 16, 16), [0, 0, 0, 255]);
    // Inset shadow darkens top-left interior (38, 6), leaves bottom-right interior (56, 24) white,
    // and does NOT leak outside (34, 6) == transparent.
    assert!(harness::pixel(&pixels, 64, 38, 6)[0] < 30);
    assert_eq!(harness::pixel(&pixels, 64, 56, 24), [255, 255, 255, 255]);
    assert_eq!(harness::pixel(&pixels, 64, 34, 6)[3], 0);
    // Drop shadow shows red at offset tail (26, 58).
    assert!(harness::pixel(&pixels, 64, 26, 58)[0] > 200);
    assert!(harness::pixel(&pixels, 64, 26, 58)[1] < 20);
}

#[test]
fn a3_typography_letter_spacing_transform_shadow_and_wavy_decoration() {
    use engine::scene::{Command, TextDecorationStyle, TextShadow, TextStyle, TextTransform};
    use engine::text::{Shaper, metrics_key};

    let fonts = FontLibrary::new();
    let mut shaper = SkiaShaper::new(fonts);
    assert!(shaper.register("Sans", crate::DEFAULT_SANS_FONT));
    let mut raster = harness::headless(shaper.library());

    let tight_key = metrics_key(
        Arc::from("ab"),
        Arc::new(TextStyle {
            family: Some("Sans".to_owned()),
            underline: true,
            decoration_style: TextDecorationStyle::Wavy,
            decoration_color: Some([255, 0, 0, 255]),
            underline_offset: Some(3.0),
            text_transform: TextTransform::Uppercase,
            ..Default::default()
        }),
        &[],
        18.0,
        120.0,
    );
    let spaced_key = metrics_key(
        Arc::from("ab"),
        Arc::new(TextStyle {
            family: Some("Sans".to_owned()),
            letter_spacing: 12.0,
            ..Default::default()
        }),
        &[],
        18.0,
        120.0,
    );
    let tight = shaper.metrics(&tight_key);
    let spaced = shaper.metrics(&spaced_key);
    assert!(spaced.size.width > tight.size.width + 8.0);
    let shaped = tight.shaped.clone().expect("shaped paragraph");

    let pixels = harness::capture(
        &mut raster,
        3,
        vec![Command::Text {
            x: 8.0,
            y: 8.0,
            shaped: Some(shaped),
            color: [0, 0, 0, 255],
            span_paints: Arc::from([]),
            shadow: Some(TextShadow {
                offset: [6.0, 6.0],
                blur_sigma: 0.0,
                color: [0, 0, 255, 255],
            }),
        }],
        PixelSize::new(64, 48),
    );
    // Verify text + shadow + red wavy decoration produced non-empty pixels.
    let has_red = pixels
        .as_chunks::<4>()
        .0
        .iter()
        .any(|p| p[0] > 200 && p[1] < 50 && p[2] < 50);
    let has_blue = pixels
        .as_chunks::<4>()
        .0
        .iter()
        .any(|p| p[2] > 200 && p[0] < 50);
    assert!(has_red, "wavy red underline should draw");
    assert!(has_blue, "text shadow should draw");
}

#[test]
fn a4_b3_clip_path_inset_and_path_clip_render() {
    use engine::scene::{CanvasPath, Command, CornerShape, FillRule, PathVerb, RectPaint};
    let mut raster = harness::headless(FontLibrary::new());
    let full = RectPaint {
        color: [0, 255, 0, 255],
        ..Default::default()
    }
    .command([0.0, 0.0, 64.0, 64.0], 0.0, None);
    let diamond = CanvasPath {
        verbs: Arc::from([
            PathVerb::Move(16.0, 0.0),
            PathVerb::Line(32.0, 16.0),
            PathVerb::Line(16.0, 32.0),
            PathVerb::Line(0.0, 16.0),
            PathVerb::Close,
        ]),
        fill: FillRule::NonZero,
        cache_key: 42,
    };

    let pixels = harness::capture(
        &mut raster,
        4,
        vec![
            Command::PushClipPath {
                bounds: [8.0, 8.0, 48.0, 48.0],
                corners: CornerShape {
                    radii: [0.0; 4],
                    curve: 2.0,
                },
            },
            Command::PushPathClip {
                origin: [16.0, 16.0],
                path: diamond,
            },
            full,
            Command::Pop,
            Command::Pop,
        ],
        PixelSize::new(64, 64),
    );
    // Center of diamond (32, 32) is green; outside diamond corners (18, 18) and outside inset (4, 4) are transparent.
    assert_eq!(harness::pixel(&pixels, 64, 32, 32), [0, 255, 0, 255]);
    assert_eq!(harness::pixel(&pixels, 64, 18, 18)[3], 0);
    assert_eq!(harness::pixel(&pixels, 64, 4, 4)[3], 0);
}

#[test]
fn b1_b2_transform_matrix_backface_and_gradient_mask() {
    use engine::scene::{ColorStop, Command, Gradient, RectPaint};
    let mut raster = harness::headless(FontLibrary::new());

    // Backface-culled flipped card on left half (should draw nothing).
    let culled_rect = RectPaint {
        color: [255, 0, 0, 255],
        ..Default::default()
    }
    .command([4.0, 4.0, 24.0, 24.0], 0.0, None);
    let flip_matrix: [f32; 16] = [
        -1.0, 0.0, 0.0, 0.0, //
        0.0, 1.0, 0.0, 0.0, //
        0.0, 0.0, -1.0, 0.0, //
        32.0, 0.0, 0.0, 1.0,
    ];

    // Gradient-masked solid white box on right half: left side (x=34) opaque, right side (x=60) transparent.
    let masked_rect = RectPaint {
        color: [255, 255, 255, 255],
        ..Default::default()
    }
    .command([32.0, 4.0, 30.0, 24.0], 0.0, None);
    let mask = Gradient::Linear {
        start: [0.0, 0.5],
        end: [1.0, 0.5],
        stops: vec![
            ColorStop::srgb(0.0, [255, 255, 255, 255]),
            ColorStop::srgb(1.0, [255, 255, 255, 0]),
        ],
    };

    let pixels = harness::capture(
        &mut raster,
        5,
        vec![
            Command::PushTransformMatrix {
                matrix: flip_matrix,
                backface_hidden: true,
            },
            culled_rect,
            Command::Pop,
            Command::PushMask {
                bounds: [32.0, 4.0, 30.0, 24.0],
                gradients: Arc::from([mask]),
            },
            masked_rect,
            Command::Pop,
        ],
        PixelSize::new(64, 32),
    );
    assert_eq!(harness::pixel(&pixels, 64, 16, 16)[3], 0);
    assert!(harness::pixel(&pixels, 64, 33, 16)[3] > 230);
    assert!(harness::pixel(&pixels, 64, 60, 16)[3] < 30);
}

#[test]
fn b4_b5_offscreen_canvas_pattern_and_path_cache() {
    use engine::scene::{
        CanvasBody, CanvasBrush, CanvasIsolation, CanvasList, CanvasOp, CanvasPaint, CanvasPath,
        Command, OffscreenCanvasSpec, PathVerb, PatternRepeat,
    };
    let mut raster = harness::headless(FontLibrary::new());

    // B5 OffscreenCanvas 2x2 solid magenta texture.
    let tile_id: Arc<str> = Arc::from("impasto-offscreen://tile");
    let tile_body = Arc::new(CanvasBody {
        ops: Box::from([CanvasOp::SolidRect {
            bounds: [0.0, 0.0, 4.0, 4.0],
            radius: 0.0,
            color: [255, 0, 255, 255],
            alpha: 255,
        }]),
        images: Box::from([]),
        isolation: CanvasIsolation::Shared,
        bytes: 64,
    });

    // B4 Repeated Fill using cached Path2D + CanvasPattern sourced from the OffscreenCanvas!
    let cached_path = CanvasPath {
        verbs: Arc::from([
            PathVerb::Move(0.0, 0.0),
            PathVerb::Line(32.0, 0.0),
            PathVerb::Line(32.0, 32.0),
            PathVerb::Line(0.0, 32.0),
            PathVerb::Close,
        ]),
        fill: engine::scene::FillRule::NonZero,
        cache_key: 777,
    };
    let paint = CanvasPaint {
        brush: CanvasBrush::Pattern {
            source: Arc::clone(&tile_id),
            repeat: PatternRepeat::Repeat,
            transform: [1.0, 0.0, 0.0, 1.0, 0.0, 0.0],
        },
        alpha: 255,
        composite: engine::scene::CanvasComposite::SourceOver,
    };
    let main_list = CanvasList {
        body: Arc::new(CanvasBody {
            ops: Box::from([
                CanvasOp::Fill {
                    path: cached_path.clone(),
                    paint: paint.clone(),
                },
                CanvasOp::Fill {
                    path: cached_path,
                    paint,
                },
            ]),
            images: Box::from([]),
            isolation: CanvasIsolation::Shared,
            bytes: 128,
        }),
    };

    let mut scene = tree(
        6,
        vec![Command::Canvas {
            x: 0.0,
            y: 0.0,
            width: 32.0,
            height: 32.0,
            list: main_list,
        }],
    );
    scene.offscreen_canvases = Arc::from([OffscreenCanvasSpec {
        id: tile_id,
        width: 4,
        height: 4,
        generation: 1,
        body: tile_body,
    }]);

    raster.submit_layers(&scene, 1.0, |_| None).unwrap();
    let pixels = raster.render_rgba(PixelSize::new(32, 32)).unwrap();
    // Both tiled corner and far tiled corner are magenta!
    assert_eq!(harness::pixel(&pixels, 32, 2, 2), [255, 0, 255, 255]);
    assert_eq!(harness::pixel(&pixels, 32, 28, 28), [255, 0, 255, 255]);
    let (hits, misses) = raster.path_cache.stats();
    assert_eq!((hits, misses), (1, 1));
}
