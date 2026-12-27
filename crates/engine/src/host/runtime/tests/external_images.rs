//! Exercises SDK frame ownership, both host queues and real device-generation
//! transitions while two visible image-provider URIs refer to one producer.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use crate::raster::{FontLibrary, PixelSize, RasterOptions, Rasterizer, Status};
use crate::scene::{
    Command as Draw, ContentMode, Layer, LayerId, LayerKind, LayerTree, Picture, PictureId,
};
use embedder::plugin::{
    ExternalFrame, FrameGeometry, Rotation, SurfaceTransform, image::SharedExternalTexture,
};

use super::{
    Command, ImageReady, Metrics, NativePtr, Presented, Surface, SurfaceId, SurfaceTarget,
    TestHarness, now, on_frame,
};

const RED: [u8; 4] = [255, 0, 0, 255];
const BLUE: [u8; 4] = [0, 0, 255, 255];
const GREEN: [u8; 4] = [0, 255, 0, 255];
const WHITE: [u8; 4] = [255; 4];

fn two_images() -> LayerTree {
    let picture = PictureId(1);
    let draws: Vec<_> = [(0., "cache:a"), (32., "cache:b")]
        .into_iter()
        .map(|(x, uri)| Draw::Image {
            x,
            y: 0.,
            w: 32.,
            h: 32.,
            source: Arc::from(uri),
            mode: ContentMode::Fit,
            natural_size: None,
            tint: None,
            required: false,
        })
        .collect();
    LayerTree {
        layers: vec![Layer {
            kind: LayerKind::Picture { picture },
            parent: None,
            first_child: None,
            next: None,
        }],
        pictures: vec![Arc::new(Picture::new(picture, 1, (0., 0.), draws.into()))],
        root: LayerId(0),
        epoch: 1,
        ..LayerTree::empty()
    }
}

struct ReplaceDevice(Arc<AtomicBool>);

impl Surface for ReplaceDevice {
    fn present(
        &mut self,
        _: &mut dyn embedder::RasterBackendHost,
        _: PixelSize,
    ) -> Result<Presented, Status> {
        if self.0.swap(false, Ordering::AcqRel) {
            Err(Status::DeviceLost)
        } else {
            Ok(Presented::Continue)
        }
    }
    fn recover_device(
        &mut self,
        raster: &mut dyn embedder::RasterBackendHost,
        _: PixelSize,
    ) -> Result<(), Status> {
        if let Some(raster) = raster.as_any_mut().downcast_mut::<Rasterizer>() {
            *raster = Rasterizer::headless(RasterOptions::default(), FontLibrary::new())?;
        }
        Ok(())
    }
}

fn tick(harness: &mut TestHarness) {
    while let Some(command) = harness.runtime.inbox.pop() {
        harness.command(command);
    }
    on_frame(&mut harness.runtime, now(), false, None, &harness.acks).unwrap();
}

fn check_frame(harness: &mut TestHarness, upload_bytes: u64, samples: &[(usize, usize, [u8; 4])]) {
    tick(harness);
    let mut raster = harness.runtime.graphics.local().raster_borrow_mut();
    let stats = raster.submit_stats().image_upload;
    assert_eq!(
        stats.source_bytes, upload_bytes,
        "one charge per producer upload"
    );
    let pixels = raster.render_rgba(PixelSize::new(64, 32)).unwrap();
    for &(x, y, expected) in samples {
        let index = (y * 64 + x) * 4;
        assert_eq!(
            &pixels[index..index + 4],
            &expected,
            "alias output at ({x},{y})"
        );
    }
}

fn publish(texture: &SharedExternalTexture, left: [u8; 4], right: [u8; 4]) {
    let pixels = (0..32)
        .flat_map(|i| if i % 8 < 4 { left } else { right })
        .collect();
    texture
        .publish_rgba(ExternalFrame {
            width: 8,
            height: 4,
            pixels,
            geometry: FrameGeometry::default(),
        })
        .unwrap();
}

#[test]
fn aliases_render_replacements_and_rotated_recovery_then_clear_on_final_drop() {
    let device = match Rasterizer::headless(RasterOptions::default(), FontLibrary::new()) {
        Ok(device) => device,
        Err(Status::NoDevice(_)) if std::env::var_os("IMPASTO_TEST_GPU").is_none() => return,
        Err(error) => panic!("headless raster: {error}"),
    };
    let mut harness = TestHarness::new();
    *harness.runtime.graphics.local().raster_borrow_mut() = device;
    let lose_device = Arc::new(AtomicBool::new(false));
    let lose_on_present = Arc::clone(&lose_device);
    harness
        .runtime
        .graphics
        .local()
        .set_open_surface(Box::new(move |_, _| {
            Ok(Box::new(ReplaceDevice(Arc::clone(&lose_on_present))))
        }));
    harness.command(Command::SurfaceReady(SurfaceTarget::new(
        SurfaceId::fresh(),
        NativePtr(std::ptr::null_mut()),
        Metrics::new(64., 32., 1.),
    )));
    let scene = two_images();
    harness.runtime.host.images.requirements = scene.image_requirements().into();
    harness.runtime.host.latest = Some(Arc::new(scene));
    let registry = crate::host::plugins::external_textures(&harness.runtime.inbox);
    let producer = SharedExternalTexture::from(registry.allocate().unwrap());
    let target: Arc<str> = format!("external:{}", producer.name()).into();

    // A keeps the producer alive. B opts into a non-owning binding so it can
    // observe the final owner's Clear without removing its own alias.
    for name in ["cache:a", "cache:b"] {
        let request = harness
            .runtime
            .graphics
            .local()
            .request_image(name, 1)
            .unwrap();
        harness.command(Command::ImageReady(ImageReady::Aliased {
            source: request.source,
            generation: request.generation,
            target: Arc::clone(&target),
            keep_alive: (name == "cache:a").then(|| Arc::new(producer.clone()) as _),
        }));
    }
    publish(&producer, RED, BLUE);
    check_frame(
        &mut harness,
        128,
        &[(6, 16, RED), (26, 16, BLUE), (38, 16, RED), (58, 16, BLUE)],
    );
    publish(&producer, GREEN, WHITE);
    check_frame(
        &mut harness,
        128,
        &[
            (6, 16, GREEN),
            (26, 16, WHITE),
            (38, 16, GREEN),
            (58, 16, WHITE),
        ],
    );
    producer
        .set_geometry(FrameGeometry {
            transform: SurfaceTransform {
                rotation: Rotation::Deg90,
                ..Default::default()
            },
            pixel_aspect_ratio: 1.,
        })
        .unwrap();
    check_frame(
        &mut harness,
        0,
        &[
            (4, 16, [0; 4]),
            (16, 5, GREEN),
            (16, 27, WHITE),
            (48, 5, GREEN),
            (48, 27, WHITE),
        ],
    );

    harness.session.borrow_mut().reloads.push("cache:a".into());
    check_frame(
        &mut harness,
        0,
        &[(16, 5, [0; 4]), (48, 5, GREEN), (48, 27, WHITE)],
    );
    let old_device = harness
        .runtime
        .graphics
        .local()
        .raster_borrow()
        .texture_factory()
        .unwrap()
        .device_generation();
    lose_device.store(true, Ordering::Release);
    harness.runtime.graphics.local().set_needs_present(true);
    harness.runtime.loop_state.surface.raster_dirty = true;
    tick(&mut harness);
    let new_device = harness
        .runtime
        .graphics
        .local()
        .raster_borrow()
        .texture_factory()
        .unwrap()
        .device_generation();
    assert_ne!(
        old_device, new_device,
        "replacement must allocate a real GPU device generation"
    );
    check_frame(
        &mut harness,
        128,
        &[
            (16, 5, [0; 4]),
            (48, 5, GREEN),
            (48, 27, WHITE),
            (36, 16, [0; 4]),
        ],
    );
    drop(producer);
    check_frame(&mut harness, 0, &[(48, 5, [0; 4]), (48, 27, [0; 4])]);
    let graphics = harness.runtime.graphics.local();
    assert!(!graphics.has_external_gpu(target.as_ref()));
    assert_eq!(
        graphics.alias_target("cache:b").as_deref(),
        Some(target.as_ref())
    );
}
