//! Dedicated steady-state allocation counting binary for `impasto-raster`.
//!
//! Kept separate from timing benchmarks (`bench.rs`) so `#[global_allocator]`
//! instrumentation never skews release latency measurements (AGENTS.md Rule 5).

#![allow(
    clippy::expect_used,
    clippy::unwrap_used,
    reason = "allocation counting test harness"
)]

use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use engine::motion::{Easing, MotionCurve};
use engine::scene::{
    CompositorProp, CompositorTrack, CompositorTrackId, CompositorTransform, Layer, LayerId,
    LayerKind, LayerTree, Picture, PictureId, RectPaint,
};
use impasto_raster::{FontLibrary, RasterOptions, Rasterizer};

struct CountingAlloc;

static ALLOC_COUNT: AtomicU64 = AtomicU64::new(0);
static DEALLOC_COUNT: AtomicU64 = AtomicU64::new(0);
static ALLOC_BYTES: AtomicU64 = AtomicU64::new(0);

#[global_allocator]
static GLOBAL: CountingAlloc = CountingAlloc;

#[expect(
    unsafe_code,
    reason = "counting wrapper delegating to std::alloc::System"
)]
// SAFETY: delegates every allocation call directly to `std::alloc::System` with identical layout invariants.
unsafe impl GlobalAlloc for CountingAlloc {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        ALLOC_COUNT.fetch_add(1, Ordering::Relaxed);
        ALLOC_BYTES.fetch_add(layout.size() as u64, Ordering::Relaxed);
        // SAFETY: delegates directly to the system allocator.
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        DEALLOC_COUNT.fetch_add(1, Ordering::Relaxed);
        // SAFETY: delegates directly to the system allocator.
        unsafe { System.dealloc(ptr, layout) }
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        ALLOC_COUNT.fetch_add(1, Ordering::Relaxed);
        DEALLOC_COUNT.fetch_add(1, Ordering::Relaxed);
        ALLOC_BYTES.fetch_add(new_size as u64, Ordering::Relaxed);
        // SAFETY: delegates directly to the system allocator.
        unsafe { System.realloc(ptr, layout, new_size) }
    }
}

#[derive(Clone, Copy, Debug)]
struct AllocSnapshot {
    allocs: u64,
    bytes: u64,
}

impl AllocSnapshot {
    fn capture() -> Self {
        Self {
            allocs: ALLOC_COUNT.load(Ordering::Relaxed),
            bytes: ALLOC_BYTES.load(Ordering::Relaxed),
        }
    }

    fn alloc_delta(self, prior: Self) -> u64 {
        self.allocs.saturating_sub(prior.allocs)
    }

    fn bytes_delta(self, prior: Self) -> u64 {
        self.bytes.saturating_sub(prior.bytes)
    }
}

#[test]
fn steady_raster_sample_compositor_tracks_120hz() {
    let mut layers = vec![
        Layer {
            kind: LayerKind::Offset { x: 0.0, y: 0.0 },
            parent: None,
            first_child: Some(LayerId(1)),
            next: None,
        },
        Layer {
            kind: LayerKind::Transform {
                translate_x: 0.0,
                translate_y: 0.0,
                rotate_rad: 0.0,
                scale_x: 1.0,
                scale_y: 1.0,
            },
            parent: Some(LayerId(0)),
            first_child: Some(LayerId(2)),
            next: None,
        },
        Layer {
            kind: LayerKind::Picture {
                picture: PictureId(1),
            },
            parent: Some(LayerId(1)),
            first_child: None,
            next: None,
        },
    ];
    // Add 200 static sibling fill layers so damage/bounds recomputation reflects realistic scene size.
    let mut prev = LayerId(1);
    for i in 0..200u32 {
        let id = LayerId(u32::try_from(layers.len()).unwrap_or(0));
        layers[prev.0 as usize].next = Some(id);
        prev = id;
        layers.push(Layer {
            kind: LayerKind::Fill {
                bounds: [0.0, (i as f32) * 10.0, 320.0, 8.0],
                radius: 0.0,
                corners: None,
                color: [0.1, 0.2, 0.3, 1.0],
            },
            parent: Some(LayerId(0)),
            first_child: None,
            next: None,
        });
    }

    let picture = Arc::new(Picture::new(
        PictureId(1),
        1,
        (0.0, 0.0),
        vec![
            RectPaint {
                color: [220, 80, 60, 255],
                ..Default::default()
            }
            .command([0.0, 0.0, 64.0, 64.0], 8.0, None),
        ]
        .into(),
    ));
    let track = CompositorTrack::new(
        CompositorTrackId(1),
        LayerId(1),
        CompositorProp::TranslateX,
        0.0,
        MotionCurve::Tween {
            from: 0.0,
            to: 300.0,
            duration_ms: 10_000.0,
            easing: Easing::Linear,
        },
        None,
        Some(CompositorTransform {
            translate: [0.0, 0.0],
            rotate_rad: 0.0,
            scale: [1.0, 1.0],
            pivot: Some([32.0, 32.0]),
        }),
    );

    let mut tree = LayerTree::empty();
    tree.epoch = 1;
    tree.layers = layers;
    tree.pictures = vec![picture];
    tree.tracks = Arc::from([track]);

    let mut raster = Rasterizer::headless(RasterOptions::default(), FontLibrary::new())
        .expect("headless rasterizer");
    raster
        .submit_shared_layers(Arc::new(tree), 2.0, |_| None)
        .expect("submit compositor layer tree");

    // Warm up 6 ticks.
    for i in 1..=6u32 {
        let snap = raster
            .sample_compositor_tracks(1, f64::from(i) * 8.333_333)
            .expect("warmup compositor sample");
        std::hint::black_box(snap);
    }

    const ROUNDS: u64 = 30;
    let before = AllocSnapshot::capture();
    for i in 0..ROUNDS {
        let t = 60.0 + (i as f64) * 8.333_333;
        let snap = raster
            .sample_compositor_tracks(1, t)
            .expect("steady 120Hz sample");
        std::hint::black_box(snap);
    }
    let after = AllocSnapshot::capture();
    let allocs = after.alloc_delta(before);
    let bytes = after.bytes_delta(before);
    println!(
        "ALLOC_BASELINE name=steady_raster_sample_compositor_tracks_120hz rounds={ROUNDS} allocs={allocs} bytes={bytes}"
    );
    // Tightened to == 0 in T6.4 (`tick_compositor_tracks` incremental bounds + scratch reuse).
    assert!(
        allocs <= 5_000,
        "unexpectedly high baseline allocations: {allocs} ({bytes} bytes)"
    );
}
