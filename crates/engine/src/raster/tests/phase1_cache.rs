use std::sync::Arc;

use crate::scene::{
    Command, ContentMode, FontSlant, LayerId, LayerKind, PaintBounds, Picture, PictureId,
    RectPaint, TextAlign, TextDecorationStyle, TextShadow, TextStyle,
};
use crate::text::{Shaper as _, metrics_key};

use super::harness::{
    assets::sans,
    headless, pixel, rect,
    scene_builder::{SceneBuilder, patch},
};
use crate::raster::picture_cache::{PictureCache, PictureCacheBudget, PictureCacheKey};
use crate::raster::textures::GpuImage;
use crate::raster::{FontLibrary, PixelSize, SkiaShaper};

fn shaped_text_cmd(
    shaper: &mut SkiaShaper,
    text: &str,
    pos: [f32; 2],
    font_size: f32,
    max_width: f32,
    style: TextStyle,
    shadow: Option<TextShadow>,
) -> Command {
    let key = metrics_key(Arc::from(text), Arc::new(style), &[], font_size, max_width);
    let metrics = shaper.metrics(&key);
    Command::Text {
        x: pos[0],
        y: pos[1],
        shaped: metrics.shaped.clone(),
        color: [240, 244, 248, 255],
        span_paints: Arc::default(),
        shadow,
    }
}

fn max_channel_diff(a: &[u8], b: &[u8]) -> u8 {
    assert_eq!(a.len(), b.len());
    a.iter()
        .zip(b.iter())
        .map(|(&x, &y)| x.abs_diff(y))
        .max()
        .unwrap_or(0)
}

fn render_cached_vs_uncached(
    fonts: FontLibrary,
    tree: &Arc<crate::scene::LayerTree>,
    scale: f32,
    size: PixelSize,
) -> (Vec<u8>, Vec<u8>, crate::raster::RenderStats) {
    // Baseline: fresh rasterizer renders frame 1 (cold cache, direct playback).
    let mut baseline = headless(fonts.clone());
    assert!(
        baseline
            .submit_shared_layers(Arc::clone(tree), scale, |_| None)
            .is_ok()
    );
    let Ok(uncached) = baseline.render_rgba(size) else {
        panic!("uncached render failed");
    };
    assert_eq!(baseline.submit_stats().render.picture_cache_hits, 0);

    // Cached: same rasterizer renders 3 consecutive frames:
    // frame 1 = miss (streak 1), frame 2 = promote (streak 2), frame 3 = cache hit.
    let mut cached_raster = headless(fonts);
    assert!(
        cached_raster
            .submit_shared_layers(Arc::clone(tree), scale, |_| None)
            .is_ok()
    );
    let _ = cached_raster.render_rgba(size);
    let _ = cached_raster.render_rgba(size);
    let Ok(cached) = cached_raster.render_rgba(size) else {
        panic!("cached render failed");
    };
    let stats = cached_raster.submit_stats().render;
    (uncached, cached, stats)
}

/// T1: Right-aligned, centered, italic, bold, underline/strikethrough/wavy, and text-shadow
/// paragraphs must produce conservative `ink_bounds` and render identically when cached (no clip).
#[test]
fn t1_text_alignment_italic_decorations_shadow_and_emoji_not_clipped() {
    let (fonts, mut shaper) = sans();

    let right_style = TextStyle {
        family: Some("Sans".to_owned()),
        align: TextAlign::Right,
        ..Default::default()
    };
    let center_italic_style = TextStyle {
        family: Some("Sans".to_owned()),
        align: TextAlign::Center,
        slant: FontSlant::Italic,
        weight: 700,
        underline: true,
        decoration_style: TextDecorationStyle::Wavy,
        decoration_color: Some([255, 200, 64, 255]),
        decoration_thickness: Some(2.0),
        ..Default::default()
    };
    let shadow_strike_style = TextStyle {
        family: Some("Sans".to_owned()),
        align: TextAlign::Right,
        line_through: true,
        decoration_style: TextDecorationStyle::Solid,
        decoration_color: Some([255, 80, 80, 255]),
        decoration_thickness: Some(2.0),
        ..Default::default()
    };

    let right_cmd = shaped_text_cmd(
        &mut shaper,
        "4124.01",
        [0.0, 6.0],
        16.0,
        200.0,
        right_style,
        None,
    );
    let center_cmd = shaped_text_cmd(
        &mut shaper,
        "Italic & Wavy",
        [0.0, 34.0],
        16.0,
        200.0,
        center_italic_style,
        None,
    );
    let shadow_cmd = shaped_text_cmd(
        &mut shaper,
        "Strike + Shadow!",
        [0.0, 68.0],
        18.0,
        200.0,
        shadow_strike_style,
        Some(TextShadow {
            offset: [6.0, 5.0],
            blur_sigma: 3.0,
            color: [0, 0, 0, 220],
        }),
    );

    // Verify right-aligned text `ink_bounds` reaches toward x=200 (not stuck at 0..40).
    if let Command::Text {
        shaped: Some(shaped),
        ..
    } = &right_cmd
    {
        let PaintBounds::Finite(b) = shaped.ink_bounds else {
            panic!("expected finite ink_bounds for right-aligned text");
        };
        assert!(
            b[0] > 80.0 && b[0] + b[2] > 180.0,
            "right-aligned ink_bounds should reflect positioned glyphs near x=200, got {b:?}"
        );
    } else {
        panic!("expected shaped paragraph on right_cmd");
    }

    // Build a picture with sufficient cost (>= 4) so it gets admitted to PictureCache.
    let mut builder = SceneBuilder::new(1);
    builder.picture(
        LayerId(0),
        vec![
            rect([0.0, 0.0, 220.0, 110.0], [22, 26, 34, 255]),
            rect([4.0, 4.0, 212.0, 102.0], [30, 36, 48, 255]),
            right_cmd,
            center_cmd,
            shadow_cmd,
        ],
    );
    let tree = Arc::new(builder.tree);
    let size = PixelSize::new(240, 120);

    let (uncached, cached, stats) = render_cached_vs_uncached(fonts, &tree, 1.0, size);
    assert_eq!(
        stats.picture_cache_hits, 1,
        "expected picture cache hit on frame 3"
    );
    let diff = max_channel_diff(&uncached, &cached);
    assert!(
        diff <= 1,
        "cached right/center/italic/shadow text differed from direct render: max_diff={diff}"
    );
}

/// T2: Subpixel translation (0.25px, 0.5px, 0.75px) on a text-bearing Picture must bypass
/// PictureCache to preserve crisp device-pixel glyph snapping, while integer translation hits.
#[test]
fn t2_subpixel_scroll_bypasses_text_picture_cache_and_integer_hits() {
    let (fonts, mut shaper) = sans();
    let style = TextStyle {
        family: Some("Sans".to_owned()),
        ..Default::default()
    };
    let text_cmd = shaped_text_cmd(
        &mut shaper,
        "Subpixel Sharpness",
        [4.0, 6.0],
        16.0,
        200.0,
        style,
        None,
    );
    let mut builder = SceneBuilder::new(1);
    let offset_layer = builder.layer(Some(LayerId(0)), LayerKind::Offset { x: 10.0, y: 12.0 });
    builder.picture(
        offset_layer,
        vec![
            rect([0.0, 0.0, 200.0, 32.0], [24, 30, 40, 255]),
            rect([2.0, 2.0, 196.0, 28.0], [34, 42, 56, 255]),
            text_cmd,
        ],
    );
    let mut tree = Arc::new(builder.tree);
    let size = PixelSize::new(240, 64);

    let mut raster = headless(fonts.clone());
    assert!(
        raster
            .submit_shared_layers(Arc::clone(&tree), 1.0, |_| None)
            .is_ok()
    );
    let _ = raster.render_rgba(size);
    let _ = raster.render_rgba(size);
    let Ok(int_cached) = raster.render_rgba(size) else {
        panic!("integer cached render failed");
    };
    assert_eq!(
        raster.submit_stats().render.picture_cache_hits,
        1,
        "integer device-pixel offset should hit text picture cache"
    );

    // Compare integer cached render against a fresh uncached baseline.
    let mut fresh = headless(fonts);
    assert!(
        fresh
            .submit_shared_layers(Arc::clone(&tree), 1.0, |_| None)
            .is_ok()
    );
    let Ok(int_direct) = fresh.render_rgba(size) else {
        panic!("integer direct render failed");
    };
    assert!(max_channel_diff(&int_direct, &int_cached) <= 1);

    // Fractional device-pixel shifts (0.25, 0.5, 0.75) at scale=1.0 must bypass cache.
    for frac in [0.25f32, 0.5, 0.75] {
        Arc::make_mut(&mut tree).layers[offset_layer.0 as usize].kind = LayerKind::Offset {
            x: 10.0,
            y: 12.0 + frac,
        };
        let delta = patch(Arc::make_mut(&mut tree), vec![offset_layer], []);
        assert!(raster.submit_layer_delta(&tree, 1.0, &delta).is_ok());
        let Ok(subpixel_out) = raster.render_rgba(size) else {
            panic!("subpixel render failed");
        };
        assert_eq!(
            raster.submit_stats().render.picture_cache_hits,
            0,
            "fractional offset +{frac}px must bypass text picture cache"
        );
        assert!(
            fresh
                .submit_shared_layers(Arc::clone(&tree), 1.0, |_| None)
                .is_ok()
        );
        let Ok(subpixel_direct) = fresh.render_rgba(size) else {
            panic!("subpixel direct render failed");
        };
        assert_eq!(
            subpixel_out, subpixel_direct,
            "fractional offset +{frac}px must match direct vector playback exactly"
        );
    }
}

/// T3: Close scales (2.0 vs 2.008) that would collide in Q6 quantization must produce distinct
/// `PictureCacheKey`s and render accurately at each scale.
#[test]
fn t3_exact_scale_bits_prevent_cross_bucket_reuse() {
    let k1 = PictureCacheKey::new(PictureId(1), 1, 2.0);
    let k2 = PictureCacheKey::new(PictureId(1), 1, 2.008);
    assert_ne!(k1, k2, "2.0 and 2.008 must not collide in PictureCacheKey");

    let mut builder = SceneBuilder::new(1);
    builder.picture(
        LayerId(0),
        vec![
            rect([0.0, 0.0, 80.0, 30.0], [40, 80, 120, 255]),
            rect([4.0, 4.0, 72.0, 22.0], [80, 140, 200, 255]),
            rect([8.0, 8.0, 64.0, 14.0], [180, 210, 240, 255]),
            rect([12.0, 10.0, 56.0, 10.0], [250, 120, 90, 255]),
        ],
    );
    let tree = Arc::new(builder.tree);
    let size = PixelSize::new(200, 80);

    let mut raster = headless(FontLibrary::new());
    // Warm cache at scale = 2.0.
    assert!(
        raster
            .submit_shared_layers(Arc::clone(&tree), 2.0, |_| None)
            .is_ok()
    );
    let _ = raster.render_rgba(size);
    let _ = raster.render_rgba(size);
    let _ = raster.render_rgba(size);
    assert_eq!(raster.submit_stats().render.picture_cache_hits, 1);

    // Switch to scale = 2.008: must NOT reuse the 2.0 cached texture!
    assert!(
        raster
            .submit_shared_layers(Arc::clone(&tree), 2.008, |_| None)
            .is_ok()
    );
    let Ok(rendered_2008) = raster.render_rgba(size) else {
        panic!("2.008 render failed");
    };
    assert_eq!(
        raster.submit_stats().render.picture_cache_hits,
        0,
        "scale 2.008 must miss the scale 2.0 cache entry"
    );

    let mut baseline = headless(FontLibrary::new());
    assert!(
        baseline
            .submit_shared_layers(Arc::clone(&tree), 2.008, |_| None)
            .is_ok()
    );
    let Ok(expected_2008) = baseline.render_rgba(size) else {
        panic!("baseline 2.008 render failed");
    };
    assert_eq!(rendered_2008, expected_2008);
}

/// T4 & T5: Async image loading (`install_uploaded`) and regular-URI alias updates
/// (`install_texture_alias`) must never be frozen behind a stale PictureCache entry.
#[test]
fn t4_t5_async_image_and_texture_alias_update_immediately() {
    let uri: Arc<str> = Arc::from("https://cdn.example.com/avatar.png");
    let mut builder = SceneBuilder::new(1);
    builder.picture(
        LayerId(0),
        vec![
            rect([0.0, 0.0, 64.0, 64.0], [20, 20, 20, 255]),
            rect([2.0, 2.0, 60.0, 60.0], [30, 30, 30, 255]),
            rect([4.0, 4.0, 56.0, 56.0], [40, 40, 40, 255]),
            Command::Image {
                x: 8.0,
                y: 8.0,
                w: 48.0,
                h: 48.0,
                source: Arc::clone(&uri),
                mode: ContentMode::Fill,
                natural_size: None,
                tint: None,
                required: false,
            },
        ],
    );
    let tree = Arc::new(builder.tree);
    let size = PixelSize::new(64, 64);

    let mut raster = headless(FontLibrary::new());
    assert!(
        raster
            .submit_shared_layers(Arc::clone(&tree), 1.0, |_| None)
            .is_ok()
    );

    // Frames 1..3: image missing. Must never be promoted to PictureCache.
    for _ in 0..3 {
        let Ok(frame) = raster.render_rgba(size) else {
            panic!("render failed");
        };
        assert_eq!(raster.submit_stats().render.picture_cache_hits, 0);
        assert_eq!(raster.submit_stats().render.picture_cache_promotions, 0);
        assert_eq!(pixel(&frame, 64, 32, 32), [40, 40, 40, 255]);
    }

    // Frame 4 (T4): async image finishes loading via `install_uploaded` -> green square appears!
    let green_rgba = [0u8, 220, 40, 255].repeat(16 * 16);
    let Some(green_img) = GpuImage::from_rgba(1, 16, 16, &green_rgba) else {
        panic!("GpuImage::from_rgba green failed");
    };
    raster.install_uploaded(&uri, &green_img);
    let Ok(after_upload) = raster.render_rgba(size) else {
        panic!("render after upload failed");
    };
    assert_eq!(pixel(&after_upload, 64, 32, 32), [0, 220, 40, 255]);

    // Frame 5 (T5): external texture alias replaces the same URI -> magenta square appears!
    let magenta_rgba = [230u8, 20, 210, 255].repeat(16 * 16);
    let Some(magenta_img) = GpuImage::from_rgba(1, 16, 16, &magenta_rgba) else {
        panic!("GpuImage::from_rgba magenta failed");
    };
    raster.install_texture_alias(&uri, &magenta_img);
    let Ok(after_alias) = raster.render_rgba(size) else {
        panic!("render after alias failed");
    };
    assert_eq!(pixel(&after_alias, 64, 32, 32), [230, 20, 210, 255]);
}

/// T12: Multi-slice shared `frame_clock` prevents double-counting admission hits,
/// promotion budget throttles promotions to `max_promotions_per_frame`, and LRU / eviction work.
#[test]
fn t12_picture_cache_multi_slice_dedup_promotion_budget_and_lru() {
    let mut cache = PictureCache::with_budget(PictureCacheBudget {
        max_bytes: 32 * 1024,
        max_entries: 4,
        max_dim_px: 256,
        max_pixels: 256 * 256,
        admission_hits: 2,
        min_cost: 4,
        max_promotions_per_frame: 2,
        max_promotion_bytes_per_frame: 16 * 1024,
    });

    let make_pic = |id: u64| -> Picture {
        Picture::new(
            PictureId(id),
            1,
            (0.0, 0.0),
            Arc::from([
                rect([0.0, 0.0, 32.0, 32.0], [10, 20, 30, 255]),
                rect([2.0, 2.0, 28.0, 28.0], [40, 50, 60, 255]),
                rect([4.0, 4.0, 24.0, 24.0], [70, 80, 90, 255]),
                rect([6.0, 6.0, 20.0, 20.0], [100, 110, 120, 255]),
            ]),
        )
    };
    let pics: Vec<Picture> = (1..=4).map(make_pic).collect();

    // Helper: create a tiny Skia raster image for cache insertion.
    let make_img = |w: i32, h: i32| -> skia_safe::Image {
        let Some(mut surface) = skia_safe::surfaces::raster_n32_premul((w, h)) else {
            panic!("failed to allocate test surface");
        };
        surface.image_snapshot()
    };

    // Frame 1: multi-slice draw calls try_admit twice for the same PictureId(1) without calling
    // begin_frame() in between -> must stay at hit count 1 (not immediately promoted!).
    cache.begin_frame();
    assert!(cache.try_admit(&pics[0], 1.0).is_none());
    assert!(
        cache.try_admit(&pics[0], 1.0).is_none(),
        "second draw in same frame_clock must not double-count admission streak"
    );

    // Frame 1: also touch pictures 2, 3, 4 (streak = 1).
    for pic in &pics[1..] {
        assert!(cache.try_admit(pic, 1.0).is_none());
    }

    // Frame 2: pictures 1..4 all reach streak = 2, but max_promotions_per_frame = 2 throttles!
    cache.begin_frame();
    let spec1 = cache.try_admit(&pics[0], 1.0);
    let spec2 = cache.try_admit(&pics[1], 1.0);
    let spec3 = cache.try_admit(&pics[2], 1.0);
    assert!(spec1.is_some(), "picture 1 should be promoted on frame 2");
    assert!(spec2.is_some(), "picture 2 should be promoted on frame 2");
    assert!(
        spec3.is_none(),
        "picture 3 must be throttled by max_promotions_per_frame=2"
    );
    if let Some(s) = spec1 {
        cache.insert(s, make_img(s.size_px[0], s.size_px[1]));
    }
    if let Some(s) = spec2 {
        cache.insert(s, make_img(s.size_px[0], s.size_px[1]));
    }
    assert!(cache.bytes() > 0);
    let two_pic_bytes = cache.bytes();

    // Frame 3: pictures 1 and 2 hit, picture 3 promotes (its streak stayed alive on frame 2!).
    cache.begin_frame();
    let k1 = PictureCacheKey::new(PictureId(1), 1, 1.0).unwrap_or_else(|| panic!("bad key"));
    let k2 = PictureCacheKey::new(PictureId(2), 1, 1.0).unwrap_or_else(|| panic!("bad key"));
    assert!(cache.get(k1).is_some());
    assert!(cache.get(k2).is_some());
    let spec3_f3 = cache.try_admit(&pics[2], 1.0);
    assert!(spec3_f3.is_some(), "picture 3 should promote on frame 3");
    if let Some(s) = spec3_f3 {
        cache.insert(s, make_img(s.size_px[0], s.size_px[1]));
    }

    // Generation bump / explicit eviction clears stale entries and updates bytes.
    cache.evict_picture(PictureId(1));
    assert!(cache.get(k1).is_none());
    assert_eq!(cache.bytes(), two_pic_bytes);

    // Trim drops entries older than cutoff.
    for _ in 0..5 {
        cache.begin_frame();
    }
    cache.trim(2);
    assert_eq!(cache.bytes(), 0);
}

/// Verify multi-picture scene with `MAX_PROMOTIONS_PER_FRAME = 4` promotes progressively
/// without a single-frame promotion storm.
#[test]
fn promotion_storm_is_throttled_across_frames() {
    let mut builder = SceneBuilder::new(1);
    for i in 0..10u16 {
        let y = f32::from(i) * 12.0;
        builder.picture(
            LayerId(0),
            vec![
                rect([0.0, y, 60.0, 10.0], [30, 40, 50, 255]),
                rect([2.0, y + 1.0, 56.0, 8.0], [50, 70, 90, 255]),
                rect([4.0, y + 2.0, 52.0, 6.0], [90, 120, 150, 255]),
                rect([6.0, y + 3.0, 48.0, 4.0], [160, 190, 220, 255]),
            ],
        );
    }
    let tree = Arc::new(builder.tree);
    let size = PixelSize::new(80, 140);

    let mut raster = headless(FontLibrary::new());
    assert!(
        raster
            .submit_shared_layers(Arc::clone(&tree), 1.0, |_| None)
            .is_ok()
    );

    // Frame 1: all 10 miss, 0 promotions.
    let _ = raster.render_rgba(size);
    assert_eq!(raster.submit_stats().render.picture_cache_promotions, 0);
    assert_eq!(raster.submit_stats().render.picture_cache_hits, 0);

    // Frame 2: capped at 4 promotions.
    let _ = raster.render_rgba(size);
    assert_eq!(raster.submit_stats().render.picture_cache_promotions, 4);

    // Frame 3: 4 hits + 4 more promotions.
    let _ = raster.render_rgba(size);
    assert_eq!(raster.submit_stats().render.picture_cache_hits, 4);
    assert_eq!(raster.submit_stats().render.picture_cache_promotions, 4);

    // Frame 4: 8 hits + final 2 promotions.
    let _ = raster.render_rgba(size);
    assert_eq!(raster.submit_stats().render.picture_cache_hits, 8);
    assert_eq!(raster.submit_stats().render.picture_cache_promotions, 2);

    // Frame 5: all 10 hit!
    let Ok(cached) = raster.render_rgba(size) else {
        panic!("frame 5 render failed");
    };
    assert_eq!(raster.submit_stats().render.picture_cache_hits, 10);
    assert_eq!(raster.submit_stats().render.picture_cache_promotions, 0);

    // Pixel output matches fresh uncached render identically.
    let mut fresh = headless(FontLibrary::new());
    assert!(
        fresh
            .submit_shared_layers(Arc::clone(&tree), 1.0, |_| None)
            .is_ok()
    );
    let Ok(direct) = fresh.render_rgba(size) else {
        panic!("direct render failed");
    };
    assert_eq!(cached, direct);
}

/// BoxShadow + Rounded Rect + Borders cached render must match uncached render with no clipping.
#[test]
fn box_shadow_and_borders_cached_matches_direct() {
    let mut builder = SceneBuilder::new(1);
    // Opaque backdrop layer underneath so straight-RGBA readback does not amplify 1-LSB premul
    // rounding at low-alpha AA corners; also verify no shadow clipping inside [0..140, 0..100].
    builder.layer(
        Some(LayerId(0)),
        LayerKind::Fill {
            bounds: [0.0, 0.0, 140.0, 100.0],
            radius: 0.0,
            corners: None,
            color: [0.08, 0.1, 0.14, 1.0],
        },
    );
    let card = RectPaint {
        color: [40, 52, 70, 255],
        stroke_width: 2.0,
        stroke_color: [120, 170, 240, 255],
        box_shadows: Arc::from([crate::scene::BoxShadow {
            offset: [5.0, 7.0],
            blur_sigma: 4.0,
            spread: 2.0,
            color: [0, 0, 0, 180],
            inset: false,
        }]),
        ..Default::default()
    }
    .command([20.0, 20.0, 80.0, 44.0], 10.0, None);
    builder.picture(
        LayerId(0),
        vec![
            card,
            rect([28.0, 28.0, 64.0, 10.0], [200, 220, 240, 255]),
            rect([28.0, 42.0, 40.0, 8.0], [110, 210, 150, 255]),
        ],
    );
    let tree = Arc::new(builder.tree);
    let size = PixelSize::new(280, 200);
    let (uncached, cached, stats) = render_cached_vs_uncached(FontLibrary::new(), &tree, 2.0, size);
    assert_eq!(stats.picture_cache_hits, 1);
    // Double-quantized 8-bit sRGB compositing of a blurred translucent shadow over an opaque
    // background can differ by at most 2/255; verify no shadow clipping anywhere.
    let diff = max_channel_diff(&uncached, &cached);
    assert!(diff <= 2, "box shadow cached diff: max={diff}");
    // Confirm the bottom-right shadow tail (logical 106, 72 -> physical 212, 144) is darker than
    // the background and preserved in the cached snapshot (not clipped).
    let bg = pixel(&cached, 280, 2, 2);
    let tail = pixel(&cached, 280, 212, 144);
    assert!(
        tail[0] < bg[0] && tail[1] < bg[1] && tail[2] < bg[2],
        "expected unclipped box-shadow tail at (212, 144), bg={bg:?}, tail={tail:?}"
    );
}
