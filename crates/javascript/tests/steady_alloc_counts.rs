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
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};

use impasto::session::{FrameTime, Metrics, Session};
use impasto::ui::input::{Phase, PointerEvent};
use impasto::ui::text::MonoShaper;
use impasto_javascript::session::{JsSession, ffi_counters};

struct CountingAlloc;

static ALLOC_COUNT: AtomicU64 = AtomicU64::new(0);
static DEALLOC_COUNT: AtomicU64 = AtomicU64::new(0);
static ALLOC_BYTES: AtomicU64 = AtomicU64::new(0);
static ACTIVE_THREAD: AtomicUsize = AtomicUsize::new(0);
static MEASURE_LOCK: Mutex<()> = Mutex::new(());

#[expect(
    unsafe_code,
    reason = "reads OS thread token without allocating inside GlobalAlloc"
)]
#[inline]
fn current_thread_token() -> usize {
    #[cfg(unix)]
    {
        unsafe extern "C" {
            fn pthread_self() -> usize;
        }
        // SAFETY: `pthread_self` is async-signal-safe, allocation-free, and always non-zero.
        unsafe { pthread_self() }
    }
    #[cfg(windows)]
    {
        unsafe extern "system" {
            fn GetCurrentThreadId() -> u32;
        }
        // SAFETY: `GetCurrentThreadId` is allocation-free and always non-zero.
        unsafe { GetCurrentThreadId() as usize }
    }
    #[cfg(not(any(unix, windows)))]
    {
        1
    }
}

#[inline]
fn is_measured_thread() -> bool {
    let target = ACTIVE_THREAD.load(Ordering::Relaxed);
    target != 0 && target == current_thread_token()
}

struct MeasureGuard<'a> {
    _lock: std::sync::MutexGuard<'a, ()>,
}

impl<'a> MeasureGuard<'a> {
    fn enter() -> Self {
        let lock = MEASURE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        ACTIVE_THREAD.store(current_thread_token(), Ordering::Release);
        Self { _lock: lock }
    }
}

impl Drop for MeasureGuard<'_> {
    fn drop(&mut self) {
        ACTIVE_THREAD.store(0, Ordering::Release);
    }
}

#[global_allocator]
static GLOBAL: CountingAlloc = CountingAlloc;

#[expect(
    unsafe_code,
    reason = "counting wrapper delegating to std::alloc::System"
)]
// SAFETY: delegates every allocation call directly to `std::alloc::System` with identical layout invariants.
unsafe impl GlobalAlloc for CountingAlloc {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        if is_measured_thread() {
            ALLOC_COUNT.fetch_add(1, Ordering::Relaxed);
            ALLOC_BYTES.fetch_add(layout.size() as u64, Ordering::Relaxed);
        }
        // SAFETY: delegates directly to the system allocator.
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        if is_measured_thread() {
            DEALLOC_COUNT.fetch_add(1, Ordering::Relaxed);
        }
        // SAFETY: delegates directly to the system allocator.
        unsafe { System.dealloc(ptr, layout) }
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        if is_measured_thread() {
            ALLOC_COUNT.fetch_add(1, Ordering::Relaxed);
            DEALLOC_COUNT.fetch_add(1, Ordering::Relaxed);
            ALLOC_BYTES.fetch_add(new_size as u64, Ordering::Relaxed);
        }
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
    impasto_javascript::bundler::compile_module(Path::new("steady-alloc.tsx"), source)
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
    let _guard = MeasureGuard::enter();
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
    // Baseline (Phase 5): allocs=240, dup_value=40, free_value=0.
    assert!(
        allocs <= 120 && ffi.dup_value <= 25 && ffi.free_value == 0,
        "routed pointer move exceeded T6.10 budget: allocs={allocs} ({bytes} bytes), dup_value={}, free_value={}",
        ffi.dup_value,
        ffi.free_value
    );
}

#[test]
fn steady_canvas_same_fill_style_assignment() {
    let _guard = MeasureGuard::enter();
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
    // Baseline (Phase 5): allocs=2430, dup_value=600, free_value=40.
    assert!(
        allocs <= 1_100 && ffi.dup_value <= 130,
        "same fillStyle assignment exceeded T6.10 budget: allocs={allocs} ({bytes} bytes), dup_value={}",
        ffi.dup_value
    );

    // Differential zero-allocation assertion for repeated identical `fillStyle` assignments:
    // comparing 1 vs 50 identical `ctx.fillStyle = "#ff3366"` assignments per draw must add
    // literally 0 heap allocations and 0 `dup_value` calls.
    let measure_repeats = |repeats: usize| -> (u64, u64) {
        let mut s = open_session(
            &format!(
                r##"
                import {{ Canvas, mount, signal }} from "impasto";
                const tick = signal(0);
                globalThis.bump = () => tick.set(tick() + 1);
                mount(() => (
                    <Canvas
                        style={{{{ width: 200, height: 200 }}}}
                        draw={{(ctx) => {{
                            const n = tick();
                            for (let i = 0; i < {repeats}; i++) {{
                                ctx.fillStyle = "#ff3366";
                            }}
                            ctx.fillRect(n % 150, 10, 8, 8);
                        }}}}
                    />
                ));
                "##
            ),
            "steady-canvas-diff.js",
        );
        for i in 0..3 {
            let _ = s.frame(FrameTime::at(f64::from(i) * 16.0));
        }
        for i in 0..4 {
            s.ffi_eval("globalThis.bump()").expect("warmup bump");
            let _ = s.frame(FrameTime::at(64.0 + f64::from(i) * 16.0));
        }
        ffi_counters::reset();
        let start = AllocSnapshot::capture();
        for i in 0..ROUNDS {
            s.ffi_eval("globalThis.bump()").expect("steady bump");
            let _ = s.frame(FrameTime::at(160.0 + (i as f64) * 16.0));
        }
        let end = AllocSnapshot::capture();
        let counters = ffi_counters::snapshot();
        (end.alloc_delta(start), counters.dup_value)
    };
    let (allocs_1, dups_1) = measure_repeats(1);
    let (allocs_50, dups_50) = measure_repeats(50);
    let alloc_delta = allocs_50.saturating_sub(allocs_1);
    let dup_delta = dups_50.saturating_sub(dups_1);
    println!(
        "ALLOC_DIFF name=steady_canvas_same_fill_style_assignment_50_vs_1 alloc_delta={alloc_delta} dup_value_delta={dup_delta}"
    );
    assert_eq!(
        alloc_delta, 0,
        "49 extra identical fillStyle assignments allocated: {allocs_1} vs {allocs_50}"
    );
    assert_eq!(
        dup_delta, 0,
        "49 extra identical fillStyle assignments duped values: {dups_1} vs {dups_50}"
    );
}
