use std::sync::Arc;

use engine::scene::LayerTree;
use engine::text::{Shaper, metrics_key};

use crate::{FontLibrary, PixelSize, RasterOptions, Rasterizer, SkiaShaper};

mod golden;
mod harness;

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
