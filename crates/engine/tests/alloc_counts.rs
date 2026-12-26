//! Dedicated steady-state allocation counting binary for `impasto-engine`.
//!
//! Kept separate from timing benchmarks (`bench.rs`) so `#[global_allocator]`
//! instrumentation never skews release latency measurements (AGENTS.md Rule 5).

#![allow(
    clippy::expect_used,
    clippy::unwrap_used,
    reason = "allocation counting test harness"
)]

use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};

use impasto_engine::input::{Phase, PointerEvent};
use impasto_engine::motion::{
    ActiveTimeline, DerivedOp, Easing, MotionGraph, StartPolicy, TimelineId, TimelineSpec,
};
use impasto_engine::scene::{
    CompositorProgram, CompositorProgramRunner, CompositorProp, CompositorSample,
    CompositorScrollProgram, CompositorScrollProgramRunner, CompositorTrackId, LayerId,
    ProgramBinding, ScrollProgramInput, ScrollValueSource,
};
use impasto_engine::text::{Edit, MonoShaper, TextEditor};
use impasto_engine::tree::Tree;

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
pub struct AllocSnapshot {
    pub allocs: u64,
    pub deallocs: u64,
    pub bytes: u64,
}

impl AllocSnapshot {
    pub fn capture() -> Self {
        Self {
            allocs: ALLOC_COUNT.load(Ordering::Relaxed),
            deallocs: DEALLOC_COUNT.load(Ordering::Relaxed),
            bytes: ALLOC_BYTES.load(Ordering::Relaxed),
        }
    }

    pub fn alloc_delta(self, prior: Self) -> u64 {
        self.allocs.saturating_sub(prior.allocs)
    }

    pub fn bytes_delta(self, prior: Self) -> u64 {
        self.bytes.saturating_sub(prior.bytes)
    }
}

#[test]
fn steady_compositor_program_runner_sample_and_loop_wrap() {
    let _guard = MeasureGuard::enter();
    let mut graph = MotionGraph::new();
    let src = graph.create_value(0.0);
    let derived = graph
        .create_derived(DerivedOp::MulConst(src, 100.0))
        .expect("derived node");
    let spec = TimelineSpec::Loop {
        body: Box::new(TimelineSpec::Timing {
            target: src,
            from: Some(0.0),
            to: 1.0,
            duration_ms: 80.0,
            easing: Easing::Linear,
        }),
        iterations: None,
    };
    let mut timeline = ActiveTimeline::new(
        TimelineId(1),
        &spec,
        0.0,
        StartPolicy::AbsoluteTime,
        Some(120.0),
    );
    let (subgraph, remap) = graph.compile_dense_subgraph(&[src]);
    timeline.remap_value_ids(|id| remap.get(&id).copied().unwrap_or(id));
    let program = CompositorProgram {
        id: TimelineId(1),
        timeline,
        graph: subgraph,
        bindings: vec![ProgramBinding {
            value: remap[&derived],
            layer: LayerId(1),
            prop: CompositorProp::TranslateX,
            transform: None,
        }]
        .into(),
        started_ms: 0.0,
        expected_end_ms: None,
    };
    let mut runner = CompositorProgramRunner::new(&program);

    // Warm up through one full loop period (80ms).
    for i in 0..12 {
        let values = runner.step(f64::from(i) * 8.0).expect("infinite loop step");
        assert!(values[0].is_finite());
    }

    // Measure 30 steady 120Hz steps (250ms, crossing 3 loop wraps).
    const ROUNDS: u64 = 30;
    let before = AllocSnapshot::capture();
    for i in 0..ROUNDS {
        let t = 96.0 + (i as f64) * 8.333_333;
        let values = runner.step(t).expect("steady loop step");
        std::hint::black_box(values);
    }
    let after = AllocSnapshot::capture();
    let allocs = after.alloc_delta(before);
    let bytes = after.bytes_delta(before);
    println!(
        "ALLOC_BASELINE name=steady_compositor_program_runner_sample_and_loop_wrap rounds={ROUNDS} allocs={allocs} bytes={bytes}"
    );
    assert_eq!(
        allocs, 0,
        "steady CompositorProgramRunner::step + Loop wrap must allocate 0 times (got {allocs}, {bytes} bytes)"
    );
}

#[test]
fn steady_compositor_scroll_program_runner_sample() {
    let _guard = MeasureGuard::enter();
    let mut graph = MotionGraph::new();
    let src = graph.create_value(0.0);
    let derived = graph
        .create_derived(DerivedOp::MulConst(src, 0.5))
        .expect("derived scroll node");
    let track_id = CompositorTrackId(7);
    let (subgraph, remap) = graph.compile_dense_subgraph(&[src]);
    let program = CompositorScrollProgram {
        id: 1,
        topology_version: 1,
        inputs: vec![ScrollProgramInput {
            track_id,
            target_value: remap[&src],
            source: ScrollValueSource::OffsetY,
            paint_base: 0.0,
        }]
        .into(),
        graph: subgraph,
        bindings: vec![ProgramBinding {
            value: remap[&derived],
            layer: LayerId(2),
            prop: CompositorProp::TranslateY,
            transform: None,
        }]
        .into(),
    };
    let mut runner = CompositorScrollProgramRunner::new(&program);

    // Warm up.
    for i in 0..4u16 {
        let samples = [CompositorSample {
            id: track_id,
            value: f32::from(i) * 10.0,
        }];
        let out = runner.step(&samples).expect("warmup scroll step");
        assert!(out[0].is_finite());
    }

    const ROUNDS: u64 = 30;
    let before = AllocSnapshot::capture();
    for i in 0..ROUNDS {
        let samples = [CompositorSample {
            id: track_id,
            value: 40.0 + (i as f32) * 4.0,
        }];
        let out = runner.step(&samples).expect("steady scroll step");
        std::hint::black_box(out);
    }
    let after = AllocSnapshot::capture();
    let allocs = after.alloc_delta(before);
    let bytes = after.bytes_delta(before);
    println!(
        "ALLOC_BASELINE name=steady_compositor_scroll_program_runner_sample rounds={ROUNDS} allocs={allocs} bytes={bytes}"
    );
    assert_eq!(
        allocs, 0,
        "steady CompositorScrollProgramRunner::step must allocate 0 times (got {allocs}, {bytes} bytes)"
    );
}

#[test]
fn steady_engine_pointer_move_dispatch() {
    let _guard = MeasureGuard::enter();
    let mut tree = Tree::new(MonoShaper::new());
    tree.set_viewport(0.0, 0.0, 400.0, 600.0).expect("viewport");
    let root = tree.column(4.0).expect("root");
    for _ in 0..20 {
        let row = tree.sized(380.0, 24.0).expect("row");
        tree.add_child(root, row).expect("add row");
    }
    tree.layout().expect("layout");

    // Warm up hit-test & pointer routing state.
    for i in 0..4u16 {
        let event = PointerEvent::new(
            Phase::Move,
            50.0 + f32::from(i) * 5.0,
            60.0,
            f64::from(i) * 8.0,
        );
        let gestures = tree.pointer(event);
        std::hint::black_box(gestures);
    }

    const ROUNDS: u64 = 30;
    let before = AllocSnapshot::capture();
    for i in 0..ROUNDS {
        let event = PointerEvent::new(
            Phase::Move,
            80.0 + (i as f32) * 3.0,
            60.0 + ((i % 5) as f32) * 20.0,
            32.0 + (i as f64) * 8.0,
        );
        let gestures = tree.pointer(event);
        std::hint::black_box(gestures);
    }
    let after = AllocSnapshot::capture();
    let allocs = after.alloc_delta(before);
    let bytes = after.bytes_delta(before);
    println!(
        "ALLOC_BASELINE name=steady_engine_pointer_move_dispatch rounds={ROUNDS} allocs={allocs} bytes={bytes}"
    );
    assert_eq!(
        allocs, 0,
        "steady Tree::pointer(Phase::Move) should allocate 0 times (got {allocs}, {bytes} bytes)"
    );
}

#[test]
fn steady_text_editor_ascii_insert_with_max_length() {
    let _guard = MeasureGuard::enter();
    let mut editor = TextEditor::new("hello world");
    editor.set_max_length(Some(1024));
    // Populate a realistic undo stack (32 snapshots) before measuring steady typing.
    for i in 0..32 {
        editor.apply(Edit::Insert(format!(" word{i}")));
    }

    // Warm up.
    for _ in 0..3 {
        editor.apply(Edit::Insert("a".to_owned()));
        editor.apply(Edit::Backspace);
    }

    const ROUNDS: u64 = 20;
    let before = AllocSnapshot::capture();
    for _ in 0..ROUNDS {
        editor.apply(Edit::Insert("a".to_owned()));
        editor.apply(Edit::Backspace);
    }
    let after = AllocSnapshot::capture();
    let allocs = after.alloc_delta(before);
    let bytes = after.bytes_delta(before);
    println!(
        "ALLOC_BASELINE name=steady_text_editor_ascii_insert_with_max_length rounds={ROUNDS} allocs={allocs} bytes={bytes}"
    );
    // Tightened in T4.19 after eliminating `self.clone()` of the entire undo/redo stack on every edit.
    // Measured after T4.19: 261 allocs / 64,944 bytes across 20 Insert+Backspace rounds.
    assert!(
        allocs <= 350 && bytes <= 96_000,
        "unexpectedly high TextEditor allocations after T4.19: {allocs} allocs ({bytes} bytes)"
    );
}
