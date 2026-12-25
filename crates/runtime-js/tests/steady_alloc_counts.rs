//! Dedicated steady-state allocation & FFI counting binary for `impasto-runtime-js`.
//!
//! Kept separate from timing benchmarks (`bench.rs`) so `#[global_allocator]`
//! and `ffi-counters` instrumentation never skew release latency measurements (AGENTS.md Rule 5).

#![cfg(feature = "ffi-counters")]
#![allow(
    clippy::expect_used,
    clippy::unwrap_used,
    reason = "steady allocation and FFI counter test harness"
)]

use std::alloc::{GlobalAlloc, Layout, System};
use std::path::Path;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};

use engine::input::{Phase, PointerEvent};
use engine::session::{FrameTime, Metrics, Session};
use engine::text::MonoShaper;
use impasto_runtime_js::{JsSession, ffi_counters};

struct CountingAlloc;

static ALLOC_COUNT: AtomicU64 = AtomicU64::new(0);
static DEALLOC_COUNT: AtomicU64 = AtomicU64::new(0);
static ALLOC_BYTES: AtomicU64 = AtomicU64::new(0);
static MEASURE_LOCK: Mutex<()> = Mutex::new(());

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

fn compile_tsx(source: &str) -> String {
    bundler::compile_module(Path::new("steady-alloc.tsx"), source)
        .expect("compile TSX")
        .code
}

fn open_session(source: &str, name: &str) -> JsSession {
    let mut s = JsSession::open(
        &compile_tsx(source),
        name,
        MonoShaper::default(),
        Box::new(|_, _| {}),
    )
    .expect("open session");
    s.metrics(&Metrics::new(390.0, 844.0, 2.0));
    s
}

#[test]
fn steady_runtime_pointer_move_routed_event() {
    let _guard = MEASURE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let mut session = open_session(
        r#"
        import { View, mount } from "impasto";
        globalThis.moves = 0;
        mount(() => (
            <View
                style={{ width: 390, height: 844 }}
                onPointerMove={() => { globalThis.moves += 1; }}
            />
        ));
        "#,
        "steady-pointer-move.js",
    );
    for i in 0..3 {
        let _ = session.frame(FrameTime::at(f64::from(i) * 16.0));
    }
    // Warm up pointer move routing.
    for i in 0..5u16 {
        let t = 64.0 + f64::from(i) * 16.0;
        session.pointer(PointerEvent::new(
            Phase::Move,
            100.0 + f32::from(i) * 4.0,
            200.0,
            t,
        ));
        let _ = session.frame(FrameTime::at(t));
    }

    const ROUNDS: u64 = 20;
    ffi_counters::reset();
    let before = AllocSnapshot::capture();
    for i in 0..ROUNDS {
        let t = 160.0 + (i as f64) * 16.0;
        session.pointer(PointerEvent::new(
            Phase::Move,
            120.0 + (i as f32) * 3.0,
            200.0 + ((i % 4) as f32) * 5.0,
            t,
        ));
        let _ = session.frame(FrameTime::at(t));
    }
    let after = AllocSnapshot::capture();
    let ffi = ffi_counters::snapshot();
    let allocs = after.alloc_delta(before);
    let bytes = after.bytes_delta(before);
    println!(
        "ALLOC_BASELINE name=steady_runtime_pointer_move_routed_event rounds={ROUNDS} allocs={allocs} bytes={bytes} dup_value={} free_value={}",
        ffi.dup_value, ffi.free_value
    );
    assert!(session.take_faults().is_empty());
    // Tightened in T6.10 (`RoutedEventData` native class + empty overlay fast path).
    assert!(
        allocs <= 50_000,
        "unexpectedly high baseline allocations: {allocs} ({bytes} bytes)"
    );
}

#[test]
fn steady_canvas_same_fill_style_assignment() {
    let _guard = MEASURE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let mut session = open_session(
        r##"
        import { Canvas, mount, signal } from "impasto";
        const tick = signal(0);
        globalThis.bump = () => tick.set(tick() + 1);
        mount(() => (
            <Canvas
                style={{ width: 200, height: 200 }}
                draw={(ctx) => {
                    const n = tick();
                    for (let i = 0; i < 50; i++) {
                        ctx.fillStyle = "#ff3366";
                        ctx.fillRect((i + n) % 150, 10, 8, 8);
                    }
                }}
            />
        ));
        "##,
        "steady-canvas-fill-style.js",
    );
    for i in 0..3 {
        let _ = session.frame(FrameTime::at(f64::from(i) * 16.0));
    }
    // Warm up redraw path.
    for i in 0..4 {
        session.ffi_eval("globalThis.bump()").expect("warmup bump");
        let _ = session.frame(FrameTime::at(64.0 + f64::from(i) * 16.0));
    }

    const ROUNDS: u64 = 10;
    ffi_counters::reset();
    let before = AllocSnapshot::capture();
    for i in 0..ROUNDS {
        session.ffi_eval("globalThis.bump()").expect("steady bump");
        let _ = session.frame(FrameTime::at(160.0 + (i as f64) * 16.0));
    }
    let after = AllocSnapshot::capture();
    let ffi = ffi_counters::snapshot();
    let allocs = after.alloc_delta(before);
    let bytes = after.bytes_delta(before);
    println!(
        "ALLOC_BASELINE name=steady_canvas_same_fill_style_assignment rounds={ROUNDS} allocs={allocs} bytes={bytes} dup_value={} free_value={}",
        ffi.dup_value, ffi.free_value
    );
    assert!(session.take_faults().is_empty());
    // Tightened in T6.10 (`with_js_str` + lazy `GcRoot` on unchanged `fillStyle`).
    assert!(
        allocs <= 50_000,
        "unexpectedly high baseline allocations: {allocs} ({bytes} bytes)"
    );
}
