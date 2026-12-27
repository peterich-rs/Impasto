use std::sync::Arc;

use crate::raster::{FontLibrary, PixelSize};

mod harness;
mod phase1_cache;
mod phase2_partial;

use harness::tree;

#[test]
fn b4_b5_offscreen_canvas_pattern_and_path_cache() {
    use crate::scene::{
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
        fill: crate::scene::FillRule::NonZero,
        cache_key: 777,
    };
    let paint = CanvasPaint {
        brush: CanvasBrush::Pattern {
            source: Arc::clone(&tile_id),
            repeat: PatternRepeat::Repeat,
            transform: [1.0, 0.0, 0.0, 1.0, 0.0, 0.0],
        },
        alpha: 255,
        composite: crate::scene::CanvasComposite::SourceOver,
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
