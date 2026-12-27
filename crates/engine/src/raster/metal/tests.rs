//! macOS GPU integration tests for the Metal backend.

use std::path::Path;
use std::ptr::NonNull;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Instant;

use objc2::rc::Retained;
use objc2::runtime::ProtocolObject;
use objc2_metal::{
    MTLBlitCommandEncoder, MTLCommandBuffer, MTLCommandBufferStatus, MTLCommandEncoder,
    MTLCommandQueue, MTLDevice, MTLOrigin, MTLPixelFormat, MTLRegion, MTLSize, MTLStorageMode,
    MTLTexture, MTLTextureDescriptor, MTLTextureUsage,
};
use skia_safe::{ClipOp, Color, Color4f, ColorType, Paint, Rect};

use super::timing::{
    SendCommandBuffer, TimingCaptureGuard, build_tracked_passes, collect_gpu_timing,
};
use super::{MetalContext, Texture, select_metal_architecture};
use crate::raster::pipeline_cache::PipelineCacheStats;
use crate::raster::playback;
use crate::raster::profiler::{GpuPassKind, GpuSample, GpuTimingStatus};
use crate::raster::{
    ActiveSkiaArchitecture, DamageRect, FontLibrary, PixelSize, RasterBackend, Rasterizer,
    RenderStats, SkiaArchitecture, Status,
};

#[expect(
    clippy::expect_used,
    reason = "test helper allocates small Metal texture"
)]
fn make_metal_texture(
    device: &ProtocolObject<dyn MTLDevice>,
    format: MTLPixelFormat,
    width: usize,
    height: usize,
    usage: MTLTextureUsage,
) -> Retained<Texture> {
    #[expect(
        unsafe_code,
        reason = "MTLTextureDescriptor constructor validates positive descriptor fields in test"
    )]
    // SAFETY: positive width, height, and valid MTLPixelFormat in test helper.
    let desc = unsafe {
        MTLTextureDescriptor::texture2DDescriptorWithPixelFormat_width_height_mipmapped(
            format, width, height, false,
        )
    };
    desc.setUsage(usage);
    device
        .newTextureWithDescriptor(&desc)
        .expect("create Metal test texture")
}

#[test]
fn skia_architecture_selection_prefers_graphite_when_capable_and_falls_back_to_ganesh() {
    assert_eq!(
        select_metal_architecture(SkiaArchitecture::Auto, true),
        Ok(ActiveSkiaArchitecture::Graphite)
    );
    assert_eq!(
        select_metal_architecture(SkiaArchitecture::Auto, false),
        Ok(ActiveSkiaArchitecture::Ganesh)
    );
    assert_eq!(
        select_metal_architecture(SkiaArchitecture::Graphite, true),
        Ok(ActiveSkiaArchitecture::Graphite)
    );
    assert_eq!(
        select_metal_architecture(SkiaArchitecture::Graphite, false),
        Err(Status::NoDevice(RasterBackend::Metal))
    );
    assert_eq!(
        select_metal_architecture(SkiaArchitecture::Ganesh, true),
        Ok(ActiveSkiaArchitecture::Ganesh)
    );
    assert_eq!(
        select_metal_architecture(SkiaArchitecture::Ganesh, false),
        Ok(ActiveSkiaArchitecture::Ganesh)
    );
    assert_eq!(
        SkiaArchitecture::parse("Graphite"),
        Some(SkiaArchitecture::Graphite)
    );
    assert_eq!(
        SkiaArchitecture::parse("GANESH"),
        Some(SkiaArchitecture::Ganesh)
    );
    assert_eq!(
        SkiaArchitecture::parse("auto"),
        Some(SkiaArchitecture::Auto)
    );
    assert_eq!(SkiaArchitecture::parse("invalid"), None);
}

#[expect(
    clippy::unwrap_used,
    clippy::expect_used,
    reason = "test helper exercising Metal offscreen and external import roundtrip"
)]
fn run_metal_offscreen_and_external_import_roundtrip(
    requested: SkiaArchitecture,
    expected_arch: ActiveSkiaArchitecture,
) {
    let mut raster = Rasterizer::headless(
        crate::raster::RasterOptions {
            backend: Some(RasterBackend::Metal),
            architecture: requested,
            ..Default::default()
        },
        FontLibrary::default(),
    )
    .expect("create headless rasterizer");

    let metal = MetalContext::new(None, requested).expect("create MetalContext on macOS");
    assert_eq!(metal.architecture(), expected_arch);
    let generation = raster.ensure_device();
    {
        let device = raster.device.as_ref().expect("device state initialized");
        *device.gpu.borrow_mut() = Some(crate::raster::GpuBackend::Metal(metal));
    }
    assert_eq!(raster.active_skia_architecture(), Some(expected_arch));

    let target_tex = {
        let device = raster.device.as_ref().unwrap();
        let gpu = device.gpu.borrow();
        let Some(crate::raster::GpuBackend::Metal(m)) = gpu.as_ref() else {
            unreachable!();
        };
        let usage = MTLTextureUsage::RenderTarget.union(MTLTextureUsage::ShaderRead);
        let bgra_src = make_metal_texture(&m.device, MTLPixelFormat::BGRA8Unorm, 4, 4, usage);
        // Solid green BGRA8Unorm = [0, 255, 0, 255].
        let src_pixels = [0u8, 255, 0, 255].repeat(16);
        #[expect(unsafe_code, reason = "upload test pixels to Metal texture")]
        // SAFETY: `src_pixels` contains 4x4x4 bytes matching region and bytesPerRow=16.
        unsafe {
            bgra_src.replaceRegion_mipmapLevel_withBytes_bytesPerRow(
                MTLRegion {
                    origin: MTLOrigin { x: 0, y: 0, z: 0 },
                    size: MTLSize {
                        width: 4,
                        height: 4,
                        depth: 1,
                    },
                },
                0,
                NonNull::new(src_pixels.as_ptr().cast_mut().cast()).unwrap(),
                16,
            );
        }
        (
            make_metal_texture(&m.device, MTLPixelFormat::BGRA8Unorm, 8, 8, usage),
            bgra_src,
            make_metal_texture(
                &m.device,
                MTLPixelFormat::R8Unorm,
                4,
                4,
                MTLTextureUsage::ShaderRead,
            ),
            make_metal_texture(
                &m.device,
                MTLPixelFormat::RG8Unorm,
                2,
                2,
                MTLTextureUsage::ShaderRead,
            ),
        )
    };
    let (out_tex, src_tex, y_tex, uv_tex) = target_tex;

    let y_bytes = [76u8; 16];
    let uv_bytes = [84u8, 255, 84, 255, 84, 255, 84, 255];
    #[expect(unsafe_code, reason = "upload test NV12 luma and chroma bytes")]
    // SAFETY: `y_bytes` (16 bytes) and `uv_bytes` (8 bytes) match region dimensions and row strides.
    unsafe {
        y_tex.replaceRegion_mipmapLevel_withBytes_bytesPerRow(
            MTLRegion {
                origin: MTLOrigin { x: 0, y: 0, z: 0 },
                size: MTLSize {
                    width: 4,
                    height: 4,
                    depth: 1,
                },
            },
            0,
            NonNull::new(y_bytes.as_ptr().cast_mut().cast()).unwrap(),
            4,
        );
        uv_tex.replaceRegion_mipmapLevel_withBytes_bytesPerRow(
            MTLRegion {
                origin: MTLOrigin { x: 0, y: 0, z: 0 },
                size: MTLSize {
                    width: 2,
                    height: 2,
                    depth: 1,
                },
            },
            0,
            NonNull::new(uv_bytes.as_ptr().cast_mut().cast()).unwrap(),
            4,
        );
    }

    let released = Arc::new(AtomicBool::new(false));
    let released_flag = Arc::clone(&released);
    #[expect(unsafe_code, reason = "borrow test MTLTexture into Rasterizer")]
    // SAFETY: `src_tex` stays retained in test until after `discard_device`.
    let external = unsafe {
        raster.import_metal_texture(Retained::as_ptr(&src_tex).cast(), [4, 4], move || {
            released_flag.store(true, Ordering::Release);
        })
    }
    .expect("import BGRA Metal texture");
    assert_eq!(external.device, generation);
    assert_eq!(external.upload.external_direct_import, 1);

    #[expect(
        unsafe_code,
        reason = "construct embedder::plugin::MetalTexture from retained plane"
    )]
    // SAFETY: `y_tex` stays retained in test for the handle lifetime.
    let y_handle = unsafe {
        embedder::plugin::MetalTexture::from_raw(
            NonNull::new(Retained::as_ptr(&y_tex).cast_mut().cast()).unwrap(),
            || {},
        )
    };
    #[expect(
        unsafe_code,
        reason = "construct embedder::plugin::MetalTexture from retained plane"
    )]
    // SAFETY: `uv_tex` stays retained in test for the handle lifetime.
    let uv_handle = unsafe {
        embedder::plugin::MetalTexture::from_raw(
            NonNull::new(Retained::as_ptr(&uv_tex).cast_mut().cast()).unwrap(),
            || {},
        )
    };
    let nv12 = raster
        .import_metal_planes(
            &y_handle,
            &embedder::plugin::MetalNv12Chroma {
                texture: uv_handle,
                matrix: embedder::plugin::YuvMatrix::Bt601,
                full_range: false,
            },
            [4, 4],
        )
        .expect("import NV12 Metal planes");
    assert_eq!(nv12.upload.external_direct_import, 1);

    {
        let device = raster.device.as_ref().unwrap();
        let mut gpu = device.gpu.borrow_mut();
        let Some(crate::raster::GpuBackend::Metal(m)) = gpu.as_mut() else {
            unreachable!();
        };
        let mut surface = m
            .wrap_render_target(&out_tex, PixelSize::new(8, 8), ColorType::BGRA8888)
            .expect("wrap output Metal surface");
        let canvas = surface.canvas();
        canvas.clear(Color4f::new(0.0, 0.0, 1.0, 1.0));
        canvas.draw_image(external.image(), (0.0, 0.0), None);
        canvas.draw_image(nv12.image(), (4.0, 4.0), None);
        canvas.draw_rect(
            Rect::from_xywh(4.0, 0.0, 4.0, 4.0),
            &Paint::new(Color4f::new(1.0, 0.0, 0.0, 1.0), None),
        );
        drop(surface);
        assert!(m.try_sync_idle(), "flush and sync Metal surface");
    }

    let mut readback = [0u8; 8 * 8 * 4];
    #[expect(unsafe_code, reason = "read rendered Metal pixels back to CPU")]
    // SAFETY: `readback` holds 8x8x4 bytes matching the 8x8 BGRA8Unorm texture region.
    unsafe {
        out_tex.getBytes_bytesPerRow_fromRegion_mipmapLevel(
            NonNull::new(readback.as_mut_ptr().cast()).unwrap(),
            8 * 4,
            MTLRegion {
                origin: MTLOrigin { x: 0, y: 0, z: 0 },
                size: MTLSize {
                    width: 8,
                    height: 8,
                    depth: 1,
                },
            },
            0,
        );
    }
    let px = |x: usize, y: usize| {
        let off = (y * 8 + x) * 4;
        // BGRA8Unorm -> RGB order.
        [
            readback[off + 2],
            readback[off + 1],
            readback[off],
            readback[off + 3],
        ]
    };
    // Top-left (1,1): imported green BGRA texture.
    assert_eq!(px(1, 1), [0, 255, 0, 255]);
    // Top-right (6,1): red rect.
    assert_eq!(px(6, 1), [255, 0, 0, 255]);
    // Bottom-left (1,6): blue clear.
    assert_eq!(px(1, 6), [0, 0, 255, 255]);
    // Bottom-right (6,6): NV12 reddish-orange BT.601 chroma check (R >> G, R >> B).
    let yuv_px = px(6, 6);
    assert!(
        yuv_px[0] > 200 && yuv_px[1] < 80 && yuv_px[2] < 80,
        "{yuv_px:?}"
    );

    assert!(!released.load(Ordering::Acquire));
    drop(external);
    drop(nv12);
    raster.discard_device();
    assert!(released.load(Ordering::Acquire));
}

#[test]
fn metal_ganesh_offscreen_and_external_import_roundtrip() {
    run_metal_offscreen_and_external_import_roundtrip(
        SkiaArchitecture::Ganesh,
        ActiveSkiaArchitecture::Ganesh,
    );
}

#[test]
fn metal_graphite_offscreen_and_external_import_roundtrip() {
    run_metal_offscreen_and_external_import_roundtrip(
        SkiaArchitecture::Graphite,
        ActiveSkiaArchitecture::Graphite,
    );
}

#[test]
fn metal_graphite_raster_image_provider_draws_rgba_textures() {
    let Ok(mut metal) = MetalContext::new(None, SkiaArchitecture::Graphite) else {
        panic!("Graphite MetalContext should initialize on macOS");
    };
    assert_eq!(metal.architecture(), ActiveSkiaArchitecture::Graphite);

    let pixels = PixelSize::new(8, 8);
    let desc = {
        #[expect(unsafe_code, reason = "create shared BGRA readback texture in test")]
        // SAFETY: 8x8 is a valid positive texture size.
        let desc = unsafe {
            MTLTextureDescriptor::texture2DDescriptorWithPixelFormat_width_height_mipmapped(
                MTLPixelFormat::BGRA8Unorm,
                8,
                8,
                false,
            )
        };
        desc.setUsage(MTLTextureUsage::RenderTarget | MTLTextureUsage::ShaderRead);
        desc.setStorageMode(MTLStorageMode::Shared);
        desc
    };
    let out_tex = metal
        .device
        .newTextureWithDescriptor(&desc)
        .expect("allocate shared readback texture");

    // Create a raster-backed RGBA SkImage (same path as GpuImage::from_rgba).
    let rgba = [255u8, 128, 0, 255].repeat(16);
    let info = skia_safe::ImageInfo::new(
        (4, 4),
        ColorType::RGBA8888,
        skia_safe::AlphaType::Unpremul,
        Some(skia_safe::ColorSpace::new_srgb()),
    );
    let raster_img =
        skia_safe::images::raster_from_data(&info, skia_safe::Data::new_copy(&rgba), 4 * 4)
            .expect("create raster SkImage");

    {
        let mut surf = metal
            .wrap_render_target(&out_tex, pixels, ColorType::BGRA8888)
            .expect("wrap Graphite Metal surface");
        surf.canvas().clear(Color::from_argb(255, 0, 0, 0));
        surf.canvas().draw_image(&raster_img, (2.0, 2.0), None);
        drop(surf);
        assert!(metal.try_sync_idle());
    }

    let mut readback = [0u8; 8 * 8 * 4];
    #[expect(
        unsafe_code,
        reason = "read back shared Graphite Metal texture in test"
    )]
    // SAFETY: `readback` holds 8x8x4 bytes for the 8x8 BGRA8Unorm texture.
    unsafe {
        out_tex.getBytes_bytesPerRow_fromRegion_mipmapLevel(
            NonNull::new(readback.as_mut_ptr().cast()).expect("non-null readback ptr"),
            8 * 4,
            MTLRegion {
                origin: MTLOrigin { x: 0, y: 0, z: 0 },
                size: MTLSize {
                    width: 8,
                    height: 8,
                    depth: 1,
                },
            },
            0,
        );
    }
    let off = (3 * 8 + 3) * 4;
    // BGRA -> RGBA: orange [255, 128, 0, 255].
    let rgba_px = [
        readback[off + 2],
        readback[off + 1],
        readback[off],
        readback[off + 3],
    ];
    assert_eq!(rgba_px, [255, 128, 0, 255]);
}

fn run_metal_backing_partial_redraw_and_blit_match_full(requested: SkiaArchitecture) {
    let Ok(mut metal) = MetalContext::new(None, requested) else {
        return;
    };
    let pixels = PixelSize::new(64, 64);
    let Ok(backing) = metal.create_backing_texture(pixels) else {
        panic!("failed to allocate private Metal backing texture");
    };

    let make_shared_tex = |metal: &MetalContext| {
        #[expect(unsafe_code, reason = "create shared BGRA readback texture in test")]
        // SAFETY: 64x64 is valid positive texture size.
        let desc = unsafe {
            MTLTextureDescriptor::texture2DDescriptorWithPixelFormat_width_height_mipmapped(
                MTLPixelFormat::BGRA8Unorm,
                64,
                64,
                false,
            )
        };
        desc.setUsage(MTLTextureUsage::RenderTarget | MTLTextureUsage::ShaderRead);
        desc.setStorageMode(MTLStorageMode::Shared);
        metal
            .device
            .newTextureWithDescriptor(&desc)
            .unwrap_or_else(|| panic!("failed to allocate shared readback texture"))
    };
    let blit_dst = make_shared_tex(&metal);

    // Frame 1: Full draw into private backing (blue background + green bottom bar + red top bar).
    {
        let Ok(mut surf) = metal.wrap_render_target(&backing, pixels, ColorType::BGRA8888) else {
            panic!("wrap backing failed");
        };
        let c = surf.canvas();
        c.clear(Color::from_argb(255, 16, 24, 40));
        let mut red = Paint::default();
        red.set_color(Color::from_argb(255, 220, 60, 60));
        c.draw_rect(Rect::from_xywh(4.0, 4.0, 56.0, 12.0), &red);
        let mut green = Paint::default();
        green.set_color(Color::from_argb(255, 50, 210, 120));
        c.draw_rect(Rect::from_xywh(4.0, 44.0, 56.0, 14.0), &green);
        drop(surf);
        assert!(metal.flush_and_submit().is_ok());
    }

    // Frame 2: Partial clipped redraw of ONLY the top bar [0..64, 0..20] into yellow!
    {
        let Ok(mut surf) = metal.wrap_render_target(&backing, pixels, ColorType::BGRA8888) else {
            panic!("wrap backing frame 2 failed");
        };
        let c = surf.canvas();
        let saved = c.save();
        c.clip_rect(
            Rect::from_xywh(0.0, 0.0, 64.0, 20.0),
            ClipOp::Intersect,
            false,
        );
        c.clear(Color::from_argb(255, 16, 24, 40));
        let mut yellow = Paint::default();
        yellow.set_color(Color::from_argb(255, 240, 200, 40));
        c.draw_rect(Rect::from_xywh(4.0, 4.0, 56.0, 12.0), &yellow);
        c.restore_to_count(saved);
        drop(surf);
        assert!(metal.flush_and_submit().is_ok());
    }

    // Blit private backing -> shared readback texture on the same Metal queue and wait.
    let Some(cmd) = metal.queue.commandBuffer() else {
        panic!("failed to allocate command buffer");
    };
    let Some(blit) = cmd.blitCommandEncoder() else {
        panic!("failed to allocate blit encoder");
    };
    let origin = MTLOrigin { x: 0, y: 0, z: 0 };
    let size = MTLSize {
        width: 64,
        height: 64,
        depth: 1,
    };
    #[expect(unsafe_code, reason = "test blit between matched 64x64 BGRA8 textures")]
    // SAFETY: both textures are live 64x64 BGRA8Unorm textures on `metal.device`.
    unsafe {
        blit.copyFromTexture_sourceSlice_sourceLevel_sourceOrigin_sourceSize_toTexture_destinationSlice_destinationLevel_destinationOrigin(
            &backing, 0, 0, origin, size, &blit_dst, 0, 0, origin,
        );
    }
    blit.endEncoding();
    cmd.commit();
    cmd.waitUntilCompleted();
    assert_eq!(cmd.status(), MTLCommandBufferStatus::Completed);

    let mut readback = vec![0u8; 64 * 64 * 4];
    #[expect(unsafe_code, reason = "read back blitted shared Metal texture in test")]
    // SAFETY: `readback` holds 64x64x4 bytes for the 64x64 BGRA8Unorm region.
    unsafe {
        blit_dst.getBytes_bytesPerRow_fromRegion_mipmapLevel(
            NonNull::new(readback.as_mut_ptr().cast()).unwrap_or_else(|| panic!("null ptr")),
            64 * 4,
            MTLRegion { origin, size },
            0,
        );
    }
    let px = |x: usize, y: usize| {
        let off = (y * 64 + x) * 4;
        [
            readback[off + 2],
            readback[off + 1],
            readback[off],
            readback[off + 3],
        ]
    };
    // Top bar updated to yellow via partial redraw:
    assert_eq!(px(32, 10), [240, 200, 40, 255]);
    // Middle untouched background preserved:
    assert_eq!(px(32, 30), [16, 24, 40, 255]);
    // Bottom untouched green bar preserved across partial redraw + blit:
    assert_eq!(px(32, 50), [50, 210, 120, 255]);
}

#[test]
fn metal_backing_partial_redraw_and_blit_match_full() {
    run_metal_backing_partial_redraw_and_blit_match_full(SkiaArchitecture::Auto);
    run_metal_backing_partial_redraw_and_blit_match_full(SkiaArchitecture::Ganesh);
}

#[test]
fn metal_watchlist_direct_vs_backing_partial_blit_benchmark() {
    use crate::scene::{BackdropMaterial, LayerId, LayerKind, RectPaint};

    let Ok(mut metal) = MetalContext::new(None, SkiaArchitecture::Auto) else {
        return;
    };
    // 420x860 @ 2x Retina (840x1720) Watchlist with 12 rows + bottom BackdropMaterial(sigma=20).
    let pixels = PixelSize::new(840, 1720);
    let scale = 2.0_f32;
    let Ok(backing) = metal.create_backing_texture(pixels) else {
        panic!("backing alloc failed");
    };
    let Ok(drawable_sim) = metal.create_backing_texture(pixels) else {
        panic!("drawable sim alloc failed");
    };

    let build_scene = |epoch: u64, header_color: [u8; 4]| {
        let mut layers = vec![crate::scene::Layer {
            kind: LayerKind::Offset { x: 0.0, y: 0.0 },
            parent: None,
            first_child: None,
            next: None,
        }];
        let mut pictures = Vec::new();
        let mut last_child: Option<LayerId> = None;
        let mut push_child = |kind: LayerKind| {
            let id = LayerId(u32::try_from(layers.len()).unwrap_or(0));
            if let Some(prev) = last_child {
                layers[prev.0 as usize].next = Some(id);
            } else {
                layers[0].first_child = Some(id);
            }
            last_child = Some(id);
            layers.push(crate::scene::Layer {
                kind,
                parent: Some(LayerId(0)),
                first_child: None,
                next: None,
            });
        };
        push_child(LayerKind::Fill {
            bounds: [0.0, 0.0, 420.0, 860.0],
            radius: 0.0,
            corners: None,
            color: [0.05, 0.06, 0.09, 1.0],
        });
        let mut push_pic = |commands: Vec<crate::scene::Command>| {
            let pid = crate::scene::PictureId(pictures.len() as u64 + 1);
            pictures.push(Arc::new(crate::scene::Picture::new(
                pid,
                epoch,
                (0.0, 0.0),
                commands.into(),
            )));
            push_child(LayerKind::Picture { picture: pid });
        };
        // Top BoardHeader (y=0..56).
        push_pic(vec![
            RectPaint {
                color: [18, 22, 30, 255],
                ..Default::default()
            }
            .command([0.0, 0.0, 420.0, 56.0], 0.0, None),
            RectPaint {
                color: header_color,
                ..Default::default()
            }
            .command([16.0, 14.0, 160.0, 28.0], 6.0, None),
        ]);
        // 12 StockRows (y=64..784).
        for i in 0..12u16 {
            let y = 64.0 + f32::from(i) * 60.0;
            push_pic(vec![
                RectPaint {
                    color: [22, 26, 36, 255],
                    stroke_width: 1.0,
                    stroke_color: [38, 46, 62, 255],
                    ..Default::default()
                }
                .command([12.0, y, 396.0, 52.0], 10.0, None),
                RectPaint {
                    color: if i % 2 == 0 {
                        [28, 196, 130, 255]
                    } else {
                        [230, 72, 92, 255]
                    },
                    ..Default::default()
                }
                .command([310.0, y + 12.0, 84.0, 28.0], 6.0, None),
                RectPaint {
                    color: [190, 200, 215, 255],
                    ..Default::default()
                }
                .command([24.0, y + 12.0, 96.0, 12.0], 3.0, None),
                RectPaint {
                    color: [120, 132, 150, 255],
                    ..Default::default()
                }
                .command([24.0, y + 30.0, 68.0, 10.0], 3.0, None),
            ]);
        }
        // Bottom floating glass TabPill (y=792..844, BackdropMaterial sigma=20).
        push_child(LayerKind::BackdropMaterial {
            bounds: [60.0, 792.0, 300.0, 52.0],
            corners: None,
            material: Arc::new(BackdropMaterial {
                sigma: 20.0,
                saturation: 1.4,
                brightness: 1.05,
                tint: [1.0, 1.0, 1.0, 0.14],
                taper: 0.0,
            }),
        });
        Arc::new(crate::scene::LayerTree {
            layers,
            pictures,
            root: LayerId(0),
            epoch,
            ..crate::scene::LayerTree::empty()
        })
    };

    let fonts = FontLibrary::new();
    let textures = rustc_hash::FxHashMap::default();
    let mut effects = crate::raster::runtime_effect::RuntimeEffectCache::default();
    let mut path_cache = crate::raster::canvas2d::SkPathCache::default();
    let mut text_cache = playback::TextPlaybackCache::default();
    let mut shadows = playback::ShadowCache::default();
    let mut pic_cache = crate::raster::picture_cache::PictureCache::default();
    let empty_overrides = rustc_hash::FxHashMap::default();
    let empty_uniforms = rustc_hash::FxHashMap::default();

    let tree_a = build_scene(1, [40, 210, 130, 255]);
    let idx_a = crate::raster::build_picture_index(&tree_a);
    let bounds_a = crate::raster::damage::compute_layer_bounds(&tree_a, &idx_a, &empty_overrides);

    let blit_sync = |metal: &MetalContext, src: &Texture, dst: &Texture| {
        let Ok(cmd) = metal.encode_full_blit(src, dst, pixels) else {
            panic!("blit encode failed");
        };
        cmd.commit();
        cmd.waitUntilCompleted();
    };

    let header_damage = DamageRect::Rect([0, 0, 840, 114]);
    let header_sk = header_damage
        .to_physical_sk_rect()
        .unwrap_or_else(|| panic!("bad damage rect"));
    let header_logical = header_damage.to_logical_rect(scale);

    // Warm up GPU shaders and PictureCache (5 frames).
    for _ in 0..5 {
        let Ok(mut surf) = metal.wrap_render_target(&backing, pixels, ColorType::BGRA8888) else {
            panic!("wrap failed");
        };
        pic_cache.begin_frame();
        surf.canvas().clear(Color::TRANSPARENT);
        let _ = playback::render_tree_slice(
            &mut surf,
            &tree_a,
            Some(&idx_a),
            &fonts,
            &textures,
            &mut effects,
            &mut path_cache,
            &mut text_cache,
            &mut shadows,
            Some(&mut pic_cache),
            &empty_overrides,
            &empty_uniforms,
            None,
            None,
            None,
            scale,
            pixels,
            0.0,
        );
        drop(surf);
        assert!(metal.try_sync_idle());
    }

    const N: usize = 20;
    // 1. Direct Full Render (no PictureCache, no partial redraw — baseline before optimization).
    let mut direct_ms = Vec::with_capacity(N);
    for _ in 0..N {
        let t0 = Instant::now();
        let Ok(mut surf) = metal.wrap_render_target(&drawable_sim, pixels, ColorType::BGRA8888)
        else {
            panic!("wrap failed");
        };
        surf.canvas().clear(Color::TRANSPARENT);
        let _ = playback::render_tree_slice(
            &mut surf,
            &tree_a,
            Some(&idx_a),
            &fonts,
            &textures,
            &mut effects,
            &mut path_cache,
            &mut text_cache,
            &mut shadows,
            None,
            &empty_overrides,
            &empty_uniforms,
            None,
            None,
            None,
            scale,
            pixels,
            0.0,
        );
        drop(surf);
        assert!(metal.try_sync_idle());
        direct_ms.push(t0.elapsed().as_secs_f64() * 1000.0);
    }

    // 2. Backing Full + PictureCache + Blit.
    let mut full_blit_ms = Vec::with_capacity(N);
    for _ in 0..N {
        let t0 = Instant::now();
        let Ok(mut surf) = metal.wrap_render_target(&backing, pixels, ColorType::BGRA8888) else {
            panic!("wrap failed");
        };
        pic_cache.begin_frame();
        surf.canvas().clear(Color::TRANSPARENT);
        let _ = playback::render_tree_slice(
            &mut surf,
            &tree_a,
            Some(&idx_a),
            &fonts,
            &textures,
            &mut effects,
            &mut path_cache,
            &mut text_cache,
            &mut shadows,
            Some(&mut pic_cache),
            &empty_overrides,
            &empty_uniforms,
            None,
            None,
            None,
            scale,
            pixels,
            0.0,
        );
        drop(surf);
        assert!(metal.flush_and_submit().is_ok());
        blit_sync(&metal, &backing, &drawable_sim);
        full_blit_ms.push(t0.elapsed().as_secs_f64() * 1000.0);
    }

    // 3. Backing Partial (top BoardHeader only, culling 12 rows + bottom BackdropMaterial) + Blit.
    let mut partial_blit_ms = Vec::with_capacity(N);
    let mut last_partial_stats = RenderStats::default();
    for i in 0..N {
        let color = if i % 2 == 0 {
            [235, 80, 95, 255]
        } else {
            [40, 210, 130, 255]
        };
        let tree = build_scene(2 + i as u64, color);
        let idx = crate::raster::build_picture_index(&tree);
        let t0 = Instant::now();
        let Ok(mut surf) = metal.wrap_render_target(&backing, pixels, ColorType::BGRA8888) else {
            panic!("wrap failed");
        };
        pic_cache.begin_frame();
        let saved = surf.canvas().save();
        surf.canvas().clip_rect(header_sk, ClipOp::Intersect, false);
        surf.canvas().clear(Color::TRANSPARENT);
        let out = playback::render_tree_slice(
            &mut surf,
            &tree,
            Some(&idx),
            &fonts,
            &textures,
            &mut effects,
            &mut path_cache,
            &mut text_cache,
            &mut shadows,
            Some(&mut pic_cache),
            &empty_overrides,
            &empty_uniforms,
            None,
            header_logical,
            Some(&bounds_a),
            scale,
            pixels,
            0.0,
        );
        surf.canvas().restore_to_count(saved);
        last_partial_stats = out.stats;
        drop(surf);
        assert!(metal.flush_and_submit().is_ok());
        blit_sync(&metal, &backing, &drawable_sim);
        partial_blit_ms.push(t0.elapsed().as_secs_f64() * 1000.0);
    }

    let mut blit_only_ms = Vec::with_capacity(N);
    for _ in 0..N {
        let t0 = Instant::now();
        blit_sync(&metal, &backing, &drawable_sim);
        blit_only_ms.push(t0.elapsed().as_secs_f64() * 1000.0);
    }

    let p50 = |v: &mut Vec<f64>| {
        v.sort_by(f64::total_cmp);
        v[v.len() / 2]
    };
    let p95 = |v: &mut Vec<f64>| {
        v.sort_by(f64::total_cmp);
        v[(v.len() * 95) / 100]
    };

    assert_eq!(last_partial_stats.backdrop_passes, 0);
    assert!(last_partial_stats.layers_culled >= 13);
    let _ = (
        p50(&mut direct_ms),
        p95(&mut direct_ms),
        p50(&mut full_blit_ms),
        p95(&mut full_blit_ms),
        p50(&mut partial_blit_ms),
        p95(&mut partial_blit_ms),
        p50(&mut blit_only_ms),
        p95(&mut blit_only_ms),
    );
}

#[test]
fn init_gpu_warms_metal_context_while_headless_stays_cpu_only() {
    let Ok(headless) =
        Rasterizer::headless(crate::raster::RasterOptions::default(), FontLibrary::new())
    else {
        panic!("headless rasterizer failed");
    };
    assert!(
        headless
            .device
            .as_ref()
            .is_some_and(|dev| dev.gpu.borrow().is_none())
    );

    let Ok(mut raster) =
        Rasterizer::create(crate::raster::RasterOptions::default(), FontLibrary::new())
    else {
        panic!("create rasterizer failed");
    };
    assert!(raster.device.is_none());
    if let Err(status) = raster.init_gpu() {
        panic!("init_gpu failed: {status:?}");
    }
    assert!(
        raster
            .device
            .as_ref()
            .is_some_and(|dev| dev.gpu.borrow().is_some())
    );
    // Calling init_gpu a second time is idempotent.
    assert!(raster.init_gpu().is_ok());
}

fn render_pipeline_cache_probe_scene(cache_dir: &Path) -> PipelineCacheStats {
    let Ok(mut metal) = MetalContext::new(Some(cache_dir), SkiaArchitecture::Ganesh) else {
        panic!("failed to create Ganesh MetalContext with persistent cache");
    };
    assert_eq!(metal.architecture(), ActiveSkiaArchitecture::Ganesh);
    let pixels = PixelSize::new(128, 128);
    let Ok(backing) = metal.create_backing_texture(pixels) else {
        panic!("failed to allocate Metal backing texture");
    };
    let Ok(mut surface) = metal.wrap_render_target(&backing, pixels, ColorType::BGRA8888) else {
        panic!("failed to wrap Ganesh Metal render target");
    };
    let canvas = surface.canvas();
    canvas.clear(Color::from_argb(255, 24, 28, 36));

    let mut rrect_paint = Paint::default();
    rrect_paint.set_anti_alias(true);
    rrect_paint.set_color(Color::from_argb(255, 59, 130, 246));
    let rrect =
        skia_safe::RRect::new_rect_xy(Rect::from_xywh(12.0, 12.0, 104.0, 104.0), 18.0, 18.0);
    canvas.draw_rrect(rrect, &rrect_paint);

    let mut blur_paint = Paint::default();
    blur_paint.set_anti_alias(true);
    blur_paint.set_color(Color::from_argb(180, 255, 255, 255));
    if let Some(filter) = skia_safe::image_filters::blur((4.0, 4.0), None, None, None) {
        blur_paint.set_image_filter(filter);
    }
    canvas.draw_circle((64.0, 64.0), 28.0, &blur_paint);

    let sksl = r#"
        half4 main(float2 p) {
            float2 uv = p / 128.0;
            return half4(uv.x, uv.y, 0.5, 1.0);
        }
    "#;
    if let Ok(effect) = skia_safe::RuntimeEffect::make_for_shader(sksl, None)
        && let Some(shader) = effect.make_shader(skia_safe::Data::new_empty(), &[], None)
    {
        let mut fx_paint = Paint::default();
        fx_paint.set_shader(shader);
        canvas.draw_rect(Rect::from_xywh(20.0, 72.0, 88.0, 36.0), &fx_paint);
    }

    drop(surface);
    metal.sync_idle();
    metal.flush_pipeline_cache_writes();
    let Some(stats) = metal.pipeline_cache_stats() else {
        panic!("expected MetalContext persistent cache stats");
    };
    drop(metal);
    stats
}

#[test]
#[ignore = "child process helper invoked by metal_persistent_cache_survives_process_restart"]
fn metal_persistent_cache_child_process_helper() {
    let Some(dir) = std::env::var_os("TEST_METAL_PCACHE_DIR") else {
        panic!("TEST_METAL_PCACHE_DIR must be set");
    };
    let stats = render_pipeline_cache_probe_scene(Path::new(&dir));
    assert!(
        stats.loads > 0 && stats.hits > 0 && stats.disk_hits > 0,
        "expected cross-process Metal PersistentCache disk hits, got {stats:?}"
    );
}

#[test]
fn metal_persistent_cache_survives_process_restart() {
    let dir =
        std::env::temp_dir().join(format!("impasto-metal-pcache-test-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let first = render_pipeline_cache_probe_scene(&dir);
    assert!(
        first.stores > 0,
        "expected first Ganesh Metal render to store shader entries, got {first:?}"
    );

    let Ok(exe) = std::env::current_exe() else {
        panic!("current_exe failed");
    };
    let Ok(output) = std::process::Command::new(exe)
        .arg("--exact")
        .arg("metal::tests::metal_persistent_cache_child_process_helper")
        .arg("--ignored")
        .arg("--nocapture")
        .env("TEST_METAL_PCACHE_DIR", &dir)
        .output()
    else {
        panic!("failed to spawn child process");
    };
    let _ = std::fs::remove_dir_all(&dir);
    assert!(
        output.status.success(),
        "child process failed: status={:?}\nstdout={}\nstderr={}",
        output.status,
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr),
    );
}

fn run_metal_gpu_timing_captures_skia_render_and_blit_passes(requested: SkiaArchitecture) {
    let Ok(mut metal) = MetalContext::new(None, requested) else {
        return;
    };
    let pixels = PixelSize::new(256, 256);
    let Ok(backing) = metal.create_backing_texture(pixels) else {
        panic!("backing alloc failed");
    };
    let Ok(dst) = metal.create_backing_texture(pixels) else {
        panic!("dst alloc failed");
    };

    let guard = TimingCaptureGuard::start(&metal.command_tracker);
    let Ok(mut surf) = metal.wrap_render_target(&backing, pixels, ColorType::BGRA8888) else {
        panic!("wrap failed");
    };
    surf.canvas().clear(Color::from_argb(255, 24, 32, 48));
    let mut paint = Paint::default();
    paint.set_color(Color::from_argb(255, 220, 80, 90));
    surf.canvas()
        .draw_rect(Rect::from_xywh(16.0, 16.0, 180.0, 140.0), &paint);
    drop(surf);
    assert!(metal.flush_and_submit().is_ok());
    let skia_cmds = guard.finish();
    assert!(
        !skia_cmds.is_empty(),
        "ObservedCommandQueue must capture Skia command buffer(s) for {:?}",
        metal.architecture()
    );

    let Ok(blit_cmd) = metal.encode_full_blit(&backing, &dst, pixels) else {
        panic!("blit encode failed");
    };
    blit_cmd.commit();

    let passes = build_tracked_passes(
        skia_cmds,
        Some((GpuPassKind::Copy, SendCommandBuffer(blit_cmd))),
        1,
    );
    let update = collect_gpu_timing(
        GpuSample {
            frame_id: 42,
            device_generation: 7,
            status: GpuTimingStatus::Pending,
        },
        passes,
    );
    assert_eq!(update.sample.frame_id, 42);
    assert_eq!(update.sample.device_generation, 7);
    assert_eq!(update.sample.status, GpuTimingStatus::Ready);
    let Some(timing) = update.timing else {
        panic!("expected Some(GpuFrameTiming)");
    };
    assert!(
        timing.frame_span_us > 0.0,
        "expected non-zero GPU frame span: {timing:?}"
    );
    assert!(
        timing.passes_sum_us > 0.0,
        "expected non-zero GPU pass sum: {timing:?}"
    );
    assert!(
        timing
            .passes
            .iter()
            .any(|p| p.kind == GpuPassKind::Main && p.duration_us > 0.0),
        "expected timed Main pass from Skia CB: {timing:?}"
    );
    assert!(
        timing
            .passes
            .iter()
            .any(|p| p.kind == GpuPassKind::Copy && p.duration_us > 0.0),
        "expected timed Copy pass from blit CB: {timing:?}"
    );
}

#[test]
fn metal_gpu_timing_captures_skia_render_and_blit_passes() {
    run_metal_gpu_timing_captures_skia_render_and_blit_passes(SkiaArchitecture::Auto);
    run_metal_gpu_timing_captures_skia_render_and_blit_passes(SkiaArchitecture::Ganesh);
}

#[test]
fn metal_present_retries_cleanly_after_acquire_miss_and_guards_external_leases() {
    use crate::scene::{Command, ContentMode, Layer, LayerId, LayerTree, Picture, PictureId};
    use objc2_core_foundation::CGSize;
    use objc2_quartz_core::CAMetalLayer;

    let Ok(mut raster) = Rasterizer::create(
        crate::raster::RasterOptions {
            backend: Some(RasterBackend::Metal),
            ..Default::default()
        },
        FontLibrary::default(),
    ) else {
        panic!("create rasterizer");
    };
    raster.enable_gpu_timing();

    let layer = CAMetalLayer::new();
    let pixels = PixelSize::new(64, 64);
    let raw_layer = NonNull::from(&*layer).cast::<std::ffi::c_void>();
    #[expect(unsafe_code, reason = "attaching live local CAMetalLayer in unit test")]
    // SAFETY: `layer` is retained on this stack frame and outlives `surface`.
    let Ok(mut surface) = (unsafe {
        raster.create_surface(
            crate::raster::RawSurfaceHandle::CoreAnimationLayer(raw_layer),
            pixels,
        )
    }) else {
        return;
    };

    let build_scene = |epoch: u64, color: [u8; 4], ext_src: Option<&str>| {
        let pid = PictureId(1);
        let mut cmds = vec![Command::Fill { color }];
        if let Some(src) = ext_src {
            cmds.push(Command::Image {
                x: 4.0,
                y: 4.0,
                w: 16.0,
                h: 16.0,
                source: Arc::from(src),
                mode: ContentMode::Fill,
                natural_size: None,
                tint: None,
                required: true,
            });
        }
        Arc::new(LayerTree {
            layers: vec![Layer {
                kind: crate::scene::LayerKind::Picture { picture: pid },
                parent: None,
                first_child: None,
                next: None,
            }],
            pictures: vec![Arc::new(Picture::new(
                pid,
                epoch,
                (0.0, 0.0),
                Arc::from(cmds),
            ))],
            root: LayerId(0),
            epoch,
            ..LayerTree::empty()
        })
    };

    // Frame 1: initial full render and presentation succeeds.
    assert!(
        raster
            .submit_shared_layers(build_scene(1, [20, 40, 80, 255], None), 1.0, |_| None)
            .is_ok()
    );
    assert_eq!(raster.present_metal(&mut surface, pixels), Ok(()));
    assert_eq!(raster.submit_stats().damage, DamageRect::Full);
    assert!(raster.submit_stats().submit_done.is_some());

    // Install an external Metal texture for Frame 2.
    let src_tex = {
        let device = raster.device.as_ref().expect("device");
        let gpu = device.gpu.borrow();
        let Some(crate::raster::GpuBackend::Metal(m)) = gpu.as_ref() else {
            panic!("expected Metal backend");
        };
        make_metal_texture(
            &m.device,
            MTLPixelFormat::BGRA8Unorm,
            8,
            8,
            MTLTextureUsage::ShaderRead,
        )
    };
    let released = Arc::new(AtomicBool::new(false));
    let released_flag = Arc::clone(&released);
    #[expect(unsafe_code, reason = "importing live local MTLTexture in unit test")]
    // SAFETY: `src_tex` stays alive across test and `released_flag` tracks retirement.
    let imported = unsafe {
        raster.import_metal_texture(Retained::as_ptr(&src_tex).cast(), [8, 8], move || {
            released_flag.store(true, Ordering::Release);
        })
    }
    .expect("import metal texture");
    raster.install_uploaded("ext://cam-retry", &imported);
    drop(imported);

    // Submit Frame 2 sampling the external texture.
    assert!(
        raster
            .submit_shared_layers(
                build_scene(2, [200, 60, 40, 255], Some("ext://cam-retry")),
                1.0,
                |_| None
            )
            .is_ok()
    );

    // Force an `AcquireMiss` by mutating `CAMetalLayer.drawableSize` out-of-band so
    // `nextDrawable()` yields a mismatched 32x32 texture while `configured_size` is 64x64.
    layer.setDrawableSize(CGSize::new(32.0, 32.0));
    raster.begin_gpu_frame(Some(2));
    assert_eq!(
        raster.present_metal(&mut surface, pixels),
        Err(Status::AcquireMiss)
    );
    // External lease is still installed and no uncompleted GPU work references it.
    assert!(!released.load(Ordering::Acquire));

    // Restore matching drawable size and retry `present_metal` WITHOUT submitting a new scene:
    // the retry MUST NOT skip as empty damage; it must render, blit, and present Frame 2.
    layer.setDrawableSize(CGSize::new(64.0, 64.0));
    raster.begin_gpu_frame(Some(3));
    assert_eq!(raster.present_metal(&mut surface, pixels), Ok(()));
    assert_eq!(raster.submit_stats().damage, DamageRect::Full);
    assert!(
        raster.submit_stats().submit_done.is_some(),
        "retry after AcquireMiss must actually present the updated backing"
    );

    // Also verify `needs_present` forces presentation even when backing revision already matches.
    if let Some(crate::raster::surface::SurfaceBackend::Metal(ms)) = &mut surface.backend
        && let Some(b) = ms.backing.as_mut()
    {
        b.needs_present = true;
    }
    assert_eq!(raster.present_metal(&mut surface, pixels), Ok(()));
    assert!(
        raster.submit_stats().submit_done.is_some(),
        "unpresented valid backing must still blit and present on retry"
    );

    // Once presented, an unchanged subsequent retry takes the empty-damage skip.
    assert_eq!(raster.present_metal(&mut surface, pixels), Ok(()));
    assert_eq!(raster.submit_stats().damage, DamageRect::Empty);
    assert!(raster.submit_stats().submit_done.is_none());

    // Evict external texture and wait for async Metal completion to retire the lease cleanly.
    raster.forget_texture("ext://cam-retry");
    let deadline = Instant::now() + std::time::Duration::from_secs(2);
    while raster.poll_retired_leases() && Instant::now() < deadline {
        std::thread::yield_now();
    }
    assert!(released.load(Ordering::Acquire));
}

#[test]
fn metal_graphite_and_ganesh_gpu_views_and_offscreen_canvases_teardown_cleanly() {
    use crate::raster::{GpuContext, GpuViewError, GpuViewFrame, GpuViewId, GpuViewProducer};
    use crate::scene::{
        CanvasBody, CanvasIsolation, CanvasOp, Command, ContentMode, Layer, LayerId, LayerTree,
        OffscreenCanvasSpec, Picture, PictureId,
    };

    struct SolidProducer;
    impl GpuViewProducer for SolidProducer {
        fn prepare_or_render(
            &mut self,
            ctx: &mut GpuContext<'_>,
            _size: PixelSize,
            _time_ms: f64,
        ) -> Result<GpuViewFrame, GpuViewError> {
            ctx.canvas().clear(Color::from_argb(255, 10, 200, 120));
            Ok(GpuViewFrame::Rendered)
        }
    }

    for (requested, expected) in [
        (SkiaArchitecture::Graphite, ActiveSkiaArchitecture::Graphite),
        (SkiaArchitecture::Ganesh, ActiveSkiaArchitecture::Ganesh),
    ] {
        let mut raster = Rasterizer::create(
            crate::raster::RasterOptions {
                backend: Some(RasterBackend::Metal),
                architecture: requested,
                ..Default::default()
            },
            FontLibrary::default(),
        )
        .expect("create Metal rasterizer");
        raster.init_gpu().expect("init Metal GPU");
        assert_eq!(raster.active_skia_architecture(), Some(expected));

        let view_id = GpuViewId::new("probe").expect("valid GpuViewId");
        let view_source: Arc<str> = Arc::from(view_id.source());
        raster
            .register_gpu_view(view_id, SolidProducer)
            .expect("register GpuViewProducer");

        let offscreen_id: Arc<str> = Arc::from("impasto-offscreen://probe");
        let pid = PictureId(1);
        let tree = Arc::new(LayerTree {
            layers: vec![Layer {
                kind: crate::scene::LayerKind::Picture { picture: pid },
                parent: None,
                first_child: None,
                next: None,
            }],
            pictures: vec![Arc::new(Picture::new(
                pid,
                1,
                (0.0, 0.0),
                Arc::from(vec![
                    Command::Fill {
                        color: [16, 24, 36, 255],
                    },
                    Command::Image {
                        x: 0.0,
                        y: 0.0,
                        w: 32.0,
                        h: 32.0,
                        source: Arc::clone(&view_source),
                        mode: ContentMode::Fill,
                        natural_size: None,
                        tint: None,
                        required: true,
                    },
                    Command::Image {
                        x: 32.0,
                        y: 0.0,
                        w: 32.0,
                        h: 32.0,
                        source: Arc::clone(&offscreen_id),
                        mode: ContentMode::Fill,
                        natural_size: None,
                        tint: None,
                        required: true,
                    },
                ]),
            ))],
            offscreen_canvases: Arc::from(vec![OffscreenCanvasSpec {
                id: Arc::clone(&offscreen_id),
                width: 32,
                height: 32,
                generation: 1,
                body: Arc::new(CanvasBody {
                    ops: Box::new([CanvasOp::SolidRect {
                        bounds: [0.0, 0.0, 32.0, 32.0],
                        radius: 0.0,
                        color: [220, 80, 40, 255],
                        alpha: 255,
                    }]),
                    images: Box::new([]),
                    isolation: CanvasIsolation::Shared,
                    bytes: 64,
                }),
            }]),
            root: LayerId(0),
            epoch: 1,
            ..LayerTree::empty()
        });

        assert!(raster.submit_shared_layers(tree, 1.0, |_| None).is_ok());
        let mut target = None;
        raster
            .render_offscreen_metal(&mut target, PixelSize::new(64, 32))
            .expect("render_offscreen_metal succeeds");

        // Exercise trim + device discard + Drop to guarantee Graphite Recorder drops
        // after all GpuViews/offscreen surfaces have been released.
        raster.trim();
        raster.discard_device();
        drop(target);
        drop(raster);
    }
}
