mod reactive_common;
use reactive_common as common;

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::rc::Rc;
use std::sync::Mutex;
use std::sync::atomic::{AtomicI64, AtomicU64, AtomicUsize, Ordering};

use common::{
    TestBackend, assert_idle, computed, get, graph, paint, render_effect, reset_graph, set, signal,
    user_effect,
};
use impasto_javascript::reactive::{
    AsyncState, dispose_owner, flush, flush_with, probe_pending, resolve_async, run_paints,
    with_root,
};

struct CountingAlloc;

static ALLOC_COUNT: AtomicU64 = AtomicU64::new(0);
static DEALLOC_COUNT: AtomicU64 = AtomicU64::new(0);
static LIVE_BYTES: AtomicI64 = AtomicI64::new(0);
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
            LIVE_BYTES.fetch_add(
                i64::try_from(layout.size()).unwrap_or(i64::MAX),
                Ordering::Relaxed,
            );
        }
        // SAFETY: delegates directly to the system allocator.
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        if is_measured_thread() {
            DEALLOC_COUNT.fetch_add(1, Ordering::Relaxed);
            LIVE_BYTES.fetch_sub(
                i64::try_from(layout.size()).unwrap_or(i64::MAX),
                Ordering::Relaxed,
            );
        }
        // SAFETY: delegates directly to the system allocator.
        unsafe { System.dealloc(ptr, layout) }
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        if is_measured_thread() {
            ALLOC_COUNT.fetch_add(1, Ordering::Relaxed);
            DEALLOC_COUNT.fetch_add(1, Ordering::Relaxed);
            if new_size >= layout.size() {
                LIVE_BYTES.fetch_add(
                    i64::try_from(new_size - layout.size()).unwrap_or(i64::MAX),
                    Ordering::Relaxed,
                );
            } else {
                LIVE_BYTES.fetch_sub(
                    i64::try_from(layout.size() - new_size).unwrap_or(i64::MAX),
                    Ordering::Relaxed,
                );
            }
        }
        // SAFETY: delegates directly to the system allocator.
        unsafe { System.realloc(ptr, layout, new_size) }
    }
}

#[derive(Clone, Copy, Debug)]
struct AllocSnap {
    allocs: u64,
    deallocs: u64,
    live_bytes: i64,
}

impl AllocSnap {
    fn now() -> Self {
        Self {
            allocs: ALLOC_COUNT.load(Ordering::Relaxed),
            deallocs: DEALLOC_COUNT.load(Ordering::Relaxed),
            live_bytes: LIVE_BYTES.load(Ordering::Relaxed),
        }
    }

    fn alloc_delta(self, base: Self) -> u64 {
        self.allocs.saturating_sub(base.allocs)
    }

    fn dealloc_delta(self, base: Self) -> u64 {
        self.deallocs.saturating_sub(base.deallocs)
    }

    fn live_delta(self, base: Self) -> i64 {
        self.live_bytes.saturating_sub(base.live_bytes)
    }
}

fn measure_steady_state(label: &str, rounds: u64, mut step: impl FnMut(i64)) {
    // Warm up at least 2 full rounds before measuring.
    for i in 1..=3_i64 {
        step(i);
    }
    let (before, after) = {
        let _guard = MeasureGuard::enter();
        let before = AllocSnap::now();
        for i in 0..rounds {
            step(100 + i64::try_from(i).unwrap_or(0));
        }
        let after = AllocSnap::now();
        (before, after)
    };
    let alloc_delta = after.alloc_delta(before);
    let dealloc_delta = after.dealloc_delta(before);
    let live_delta = after.live_delta(before);
    println!(
        "{label}: rounds={rounds} alloc_delta={alloc_delta} dealloc_delta={dealloc_delta} live_bytes_delta={live_delta}"
    );
    assert_eq!(
        alloc_delta, 0,
        "{label}: expected zero steady-state allocations over {rounds} rounds, got {alloc_delta}"
    );
    assert_eq!(
        dealloc_delta, 0,
        "{label}: expected zero steady-state deallocations over {rounds} rounds, got {dealloc_delta}"
    );
    assert_eq!(
        live_delta, 0,
        "{label}: expected zero steady-state live byte delta over {rounds} rounds, got {live_delta}"
    );
}

const WARMUP_ROUNDS: u64 = 3;

#[test]
fn steady_state_zero_alloc_matrix() {
    render_effect_subscribers_zero_alloc();
    user_effect_subscribers_zero_alloc();
    memos_with_render_effects_zero_alloc();
    run_paints_consecutive_frames_zero_alloc();
    deep_memo_chain_512_zero_alloc();
    deep_active_chain_10000_steady_zero_alloc();
    dynamic_two_branch_toggle_zero_alloc();
    probe_pending_and_paint_depends_on_zero_alloc_steady_state();
    auto_batch_4000_writes_100_memos_zero_alloc();
    dual_chain_128_zero_alloc();
    reverse_batch_128_zero_alloc();
    stable_upstream_tail_change_512_zero_alloc();
}

fn render_effect_subscribers_zero_alloc() {
    for count in [1_usize, 32, 1024] {
        reset_graph();
        let hits = Rc::new(Cell::new(0_u64));
        let last = Rc::new(Cell::new(-1_i64));
        let (root, sig) = with_root(TestBackend, || {
            let s = signal(0);
            for _ in 0..count {
                let hits = Rc::clone(&hits);
                let last = Rc::clone(&last);
                render_effect(move || {
                    last.set(get(s));
                    hits.set(hits.get() + 1);
                });
            }
            s
        });
        flush(TestBackend);
        assert_idle();

        let rounds = 8_u64;
        let label_fw = format!("render_effect[{count}]_flush_with");
        measure_steady_state(&label_fw, rounds, |v| {
            flush_with(TestBackend, || set(sig, v));
        });
        assert_idle();

        let label_wf = format!("render_effect[{count}]_write_flush");
        measure_steady_state(&label_wf, rounds, |v| {
            set(sig, v + 10_000);
            flush(TestBackend);
        });
        assert_idle();

        // Initial mount (1) + flush_with (warmup + rounds) + write_flush (warmup + rounds).
        let expected_hits = (1 + (WARMUP_ROUNDS + rounds) * 2) * count as u64;
        assert_eq!(hits.get(), expected_hits);
        assert_eq!(last.get(), 10_107);
        dispose_owner(TestBackend, root);
    }
}

fn user_effect_subscribers_zero_alloc() {
    for count in [1_usize, 32, 1024] {
        reset_graph();
        let hits = Rc::new(Cell::new(0_u64));
        let last = Rc::new(Cell::new(-1_i64));
        let (root, sig) = with_root(TestBackend, || {
            let s = signal(0);
            for _ in 0..count {
                let hits = Rc::clone(&hits);
                let last = Rc::clone(&last);
                user_effect(move || {
                    last.set(get(s));
                    hits.set(hits.get() + 1);
                });
            }
            s
        });
        flush(TestBackend);
        assert_idle();

        let rounds = 8_u64;
        let label = format!("user_effect[{count}]_write_flush");
        measure_steady_state(&label, rounds, |v| {
            set(sig, v);
            flush(TestBackend);
        });
        assert_idle();

        let expected_hits = (1 + WARMUP_ROUNDS + rounds) * count as u64;
        assert_eq!(hits.get(), expected_hits);
        assert_eq!(last.get(), 107);
        dispose_owner(TestBackend, root);
    }
}

fn memos_with_render_effects_zero_alloc() {
    // Single write fanning into 100 memos each observed by 1 render effect.
    reset_graph();
    let hits = Rc::new(Cell::new(0_u64));
    let last = Rc::new(Cell::new(-1_i64));
    let (root, sig) = with_root(TestBackend, || {
        let s = signal(0);
        for i in 0..100_i64 {
            let m = computed(move || get(s) + i);
            let hits = Rc::clone(&hits);
            let last = Rc::clone(&last);
            render_effect(move || {
                last.set(get(m) - i);
                hits.set(hits.get() + 1);
            });
        }
        s
    });
    flush(TestBackend);
    assert_idle();
    let rounds = 8_u64;
    measure_steady_state("memos[100]_single_write_flush", rounds, |v| {
        set(sig, v);
        flush(TestBackend);
    });
    assert_idle();
    assert_eq!(hits.get(), (1 + WARMUP_ROUNDS + rounds) * 100);
    assert_eq!(last.get(), 107);
    dispose_owner(TestBackend, root);

    // 64 batched writes updating 64 of 100 memo+render-effect pairs.
    reset_graph();
    let hits = Rc::new(Cell::new(0_u64));
    let last_updated = Rc::new(Cell::new(-1_i64));
    let last_untouched = Rc::new(Cell::new(-1_i64));
    let (root, signals) = with_root(TestBackend, || {
        let mut sigs = Vec::with_capacity(100);
        for i in 0..100_i64 {
            let s = signal(i);
            sigs.push(s);
            let m = computed(move || get(s) * 2);
            let hits = Rc::clone(&hits);
            let last_updated = Rc::clone(&last_updated);
            let last_untouched = Rc::clone(&last_untouched);
            render_effect(move || {
                let val = get(m);
                if i == 0 {
                    last_updated.set(val);
                } else if i == 99 {
                    last_untouched.set(val);
                }
                hits.set(hits.get() + 1);
            });
        }
        sigs
    });
    flush(TestBackend);
    assert_idle();
    measure_steady_state("memos[100]_batched_64_writes", rounds, |v| {
        flush_with(TestBackend, || {
            for &s in &signals[..64] {
                set(s, v);
            }
        });
    });
    assert_idle();
    // Initial mount runs all 100 effects. Signals start at `i`, so warmup round
    // `v = 1` matches `signals[1]` (63 memos update) and sets `signals[0..64]` to 1;
    // subsequent warmup rounds `v = 2, 3` and measured rounds `v = 100..108` update
    // all 64 memos every round.
    assert_eq!(hits.get(), 100 + 63 + (WARMUP_ROUNDS - 1 + rounds) * 64);
    assert_eq!(last_updated.get(), 107 * 2);
    assert_eq!(last_untouched.get(), 99 * 2);
    dispose_owner(TestBackend, root);
}

fn run_paints_consecutive_frames_zero_alloc() {
    for count in [1_usize, 32] {
        reset_graph();
        let hits = Rc::new(Cell::new(0_u64));
        let last = Rc::new(Cell::new(-1_i64));
        let (root, sig) = with_root(TestBackend, || {
            let s = signal(0);
            for _ in 0..count {
                let hits = Rc::clone(&hits);
                let last = Rc::clone(&last);
                paint(move || {
                    last.set(get(s));
                    hits.set(hits.get() + 1);
                });
            }
            s
        });
        run_paints(TestBackend);
        assert_idle();

        let rounds = 8_u64;
        let label = format!("run_paints[{count}]_consecutive_frames");
        measure_steady_state(&label, rounds, |v| {
            set(sig, v);
            flush(TestBackend);
            run_paints(TestBackend);
        });
        assert_idle();

        assert_eq!(hits.get(), (1 + WARMUP_ROUNDS + rounds) * count as u64);
        assert_eq!(last.get(), 107);
        dispose_owner(TestBackend, root);
    }
}

fn deep_memo_chain_512_zero_alloc() {
    reset_graph();
    let hits = Rc::new(Cell::new(0_u64));
    let last = Rc::new(Cell::new(0_i64));
    let (root, sig) = with_root(TestBackend, || {
        let s = signal(0);
        let leaf = (0..512).fold(s, |prev, _| computed(move || get(prev) + 1));
        let hits = Rc::clone(&hits);
        let last = Rc::clone(&last);
        render_effect(move || {
            last.set(get(leaf));
            hits.set(hits.get() + 1);
        });
        s
    });
    flush(TestBackend);
    assert_idle();

    let rounds = 8_u64;
    measure_steady_state("deep_memo_chain[512]_flush_with", rounds, |v| {
        flush_with(TestBackend, || set(sig, v));
    });
    assert_idle();

    measure_steady_state("deep_memo_chain[512]_write_flush", rounds, |v| {
        set(sig, v + 10_000);
        flush(TestBackend);
    });
    assert_idle();

    assert_eq!(hits.get(), 1 + (WARMUP_ROUNDS + rounds) * 2);
    assert_eq!(last.get(), 10_107 + 512);
    dispose_owner(TestBackend, root);
}

fn deep_active_chain_10000_steady_zero_alloc() {
    const DEPTH: usize = 10_000;
    reset_graph();
    let hits = Rc::new(Cell::new(0_u64));
    let last = Rc::new(Cell::new(0_i64));
    let (root, sig) = with_root(TestBackend, || {
        let s = signal(0);
        let leaf = (0..DEPTH).fold(s, |prev, _| {
            let m = computed(move || get(prev) + 1);
            let _ = get(m);
            m
        });
        let hits = Rc::clone(&hits);
        let last = Rc::clone(&last);
        render_effect(move || {
            last.set(get(leaf));
            hits.set(hits.get() + 1);
        });
        s
    });
    flush(TestBackend);
    assert_idle();

    let rounds = 4_u64;
    measure_steady_state("deep_active_chain[10000]_flush_with", rounds, |v| {
        flush_with(TestBackend, || set(sig, v));
    });
    assert_idle();

    measure_steady_state("deep_active_chain[10000]_write_flush", rounds, |v| {
        set(sig, v + 10_000);
        flush(TestBackend);
    });
    assert_idle();

    let depth_i64 = i64::try_from(DEPTH).unwrap_or(0);
    assert_eq!(hits.get(), 1 + (WARMUP_ROUNDS + rounds) * 2);
    assert_eq!(last.get(), 10_103 + depth_i64);
    dispose_owner(TestBackend, root);
}

fn dynamic_two_branch_toggle_zero_alloc() {
    reset_graph();
    let branch_a_hits = Rc::new(Cell::new(0_u64));
    let branch_b_hits = Rc::new(Cell::new(0_u64));
    let last = Rc::new(Cell::new(0_i64));
    let (root, cond) = with_root(TestBackend, || {
        let cond = signal(0);
        let a = signal(10);
        let b = signal(20);
        let branch_a_hits = Rc::clone(&branch_a_hits);
        let branch_b_hits = Rc::clone(&branch_b_hits);
        let last = Rc::clone(&last);
        render_effect(move || {
            let v = if get(cond) != 0 {
                branch_a_hits.set(branch_a_hits.get() + 1);
                get(a)
            } else {
                branch_b_hits.set(branch_b_hits.get() + 1);
                get(b)
            };
            last.set(v);
        });
        cond
    });
    flush(TestBackend);
    assert_idle();

    // Warm both branches explicitly before measuring steady-state toggling.
    set(cond, 1);
    flush(TestBackend);
    set(cond, 0);
    flush(TestBackend);
    set(cond, 1);
    flush(TestBackend);
    set(cond, 0);
    flush(TestBackend);
    assert_idle();

    // Initial mount: B=1. Explicit warmup: A=2, B=2 (totals A=2, B=3, cond=0).
    let rounds = 16_u64;
    // flush_with warmup (1,2,3 -> 1,0,1): A+=2, B+=1, ends at cond=1.
    // flush_with measured (100..116 -> 0,1,...,0,1): A+=8, B+=8, ends at cond=1.
    measure_steady_state("dynamic_2_branch_toggle_flush_with", rounds, |v| {
        flush_with(TestBackend, || set(cond, v & 1));
    });
    assert_idle();

    // write_flush warmup (1,2,3 -> 1(no-op),0,1): A+=1, B+=1, ends at cond=1.
    // write_flush measured (100..116 -> 0,1,...,0,1): A+=8, B+=8, ends at cond=1.
    measure_steady_state("dynamic_2_branch_toggle_write_flush", rounds, |v| {
        set(cond, v & 1);
        flush(TestBackend);
    });
    assert_idle();

    assert_eq!(branch_a_hits.get(), 2 + 2 + 8 + 1 + 8);
    assert_eq!(branch_b_hits.get(), 3 + 1 + 8 + 1 + 8);
    assert_eq!(last.get(), 10);
    dispose_owner(TestBackend, root);
}

fn probe_pending_and_paint_depends_on_zero_alloc_steady_state() {
    // 1. probe_pending with NO active async pending nodes (`pending_async_nodes == 0` fast path).
    reset_graph();
    let seen_pending = Rc::new(Cell::new(false));
    let seen_val = Rc::new(Cell::new(0_i64));
    let (root, sig) = with_root(TestBackend, || {
        let s = signal(0);
        let m1 = computed(move || get(s) + 1);
        let m2 = computed(move || get(m1) + 1);
        let m3 = computed(move || get(m2) + 1);
        let sp = Rc::clone(&seen_pending);
        let sv = Rc::clone(&seen_val);
        render_effect(move || {
            let (v, p) = probe_pending(TestBackend, || get(m3));
            sv.set(v);
            sp.set(p);
        });
        s
    });
    flush(TestBackend);
    assert_idle();
    let rounds = 8_u64;
    measure_steady_state("probe_pending_no_active_async", rounds, |v| {
        set(sig, v);
        flush(TestBackend);
    });
    assert!(!seen_pending.get());
    assert_eq!(seen_val.get(), 110);
    dispose_owner(TestBackend, root);

    // 2. probe_pending WITH an active async pending node in the subgraph (`has_pending_in_subgraph` DFS).
    reset_graph();
    let seen_pending = Rc::new(Cell::new(false));
    let seen_val = Rc::new(Cell::new(0_i64));
    let (root, (sig, async_leaf)) = with_root(TestBackend, || {
        let s = signal(0);
        let async_leaf = computed(|| {
            graph().data.pending = true;
            0
        });
        let left = computed(move || get(s) + get(async_leaf));
        let right = computed(move || get(s) + 1);
        let join = computed(move || get(left) + get(right));
        let sp = Rc::clone(&seen_pending);
        let sv = Rc::clone(&seen_val);
        render_effect(move || {
            let (v, p) = probe_pending(TestBackend, || get(join));
            sv.set(v);
            sp.set(p);
        });
        (s, async_leaf)
    });
    flush(TestBackend);
    assert_eq!(graph().async_state(async_leaf), AsyncState::PendingInitial);
    assert_idle();
    measure_steady_state("probe_pending_with_active_async", rounds, |v| {
        set(sig, v);
        flush(TestBackend);
    });
    assert!(seen_pending.get());
    assert_eq!(seen_val.get(), 215);
    dispose_owner(TestBackend, root);

    // 3. notify_pending_observers on PendingRefresh -> Ready (two-phase visit_epoch traversal).
    reset_graph();
    let seen_pending = Rc::new(Cell::new(false));
    let wake_hits = Rc::new(Cell::new(0_u64));
    let (root, (tick, async_src)) = with_root(TestBackend, || {
        let tick = signal(0);
        let async_src = computed(move || {
            let t = get(tick);
            if t > 0 {
                graph().data.pending = true;
            }
            0
        });
        let left = computed(move || get(async_src));
        let right = computed(move || get(async_src));
        let join = computed(move || get(left) + get(right));
        // Evaluate the intermediate diamond memos outside `probe_pending` so only
        // the effect carries `TRACKS_PENDING`.
        let _ = get(join);
        let sp = Rc::clone(&seen_pending);
        let wh = Rc::clone(&wake_hits);
        render_effect(move || {
            let (_, p) = probe_pending(TestBackend, || get(join));
            sp.set(p);
            wh.set(wh.get() + 1);
        });
        (tick, async_src)
    });
    flush(TestBackend);
    assert_eq!(graph().async_state(async_src), AsyncState::Ready);
    assert_idle();
    measure_steady_state("notify_pending_observers_refresh_ready", rounds, |v| {
        set(tick, v);
        flush(TestBackend);
        let Some(token) = graph().data.last_token.take() else {
            panic!("missing async token");
        };
        resolve_async(TestBackend, token, 0);
        flush(TestBackend);
    });
    assert!(!seen_pending.get());
    assert_eq!(wake_hits.get(), 1 + (WARMUP_ROUNDS + rounds) * 2);
    dispose_owner(TestBackend, root);

    // 4. paint_depends_on during run_top with a Paint ancestor.
    // `m` is owned by `paint`, and `paint` reads `mid(m)`. Writing even values keeps
    // `m`'s parity gate unchanged so `run_top(m)` enters `paint_depends_on(paint, m)`
    // under eager invalidation and `run_paints` clears `paint` without recreating `m`.
    reset_graph();
    let paint_val = Rc::new(Cell::new(0_i64));
    let m_runs = Rc::new(Cell::new(0_u64));
    let (root, sig) = with_root(TestBackend, || {
        let s = signal(0);
        let pv = Rc::clone(&paint_val);
        let mr = Rc::clone(&m_runs);
        paint(move || {
            let mr = Rc::clone(&mr);
            let m = computed(move || {
                mr.set(mr.get() + 1);
                get(s) & 1
            });
            let mid = computed(move || get(m) + 1);
            pv.set(get(mid));
        });
        s
    });
    run_paints(TestBackend);
    assert_idle();
    measure_steady_state("paint_depends_on_run_top", rounds, |v| {
        set(sig, v * 2);
        flush(TestBackend);
        run_paints(TestBackend);
    });
    assert_eq!(paint_val.get(), 1);
    assert_eq!(m_runs.get(), 1 + WARMUP_ROUNDS + rounds);
    dispose_owner(TestBackend, root);
}

fn auto_batch_4000_writes_100_memos_zero_alloc() {
    reset_graph();
    let hits = Rc::new(Cell::new(0_u64));
    let last = Rc::new(Cell::new(-1_i64));
    let (root, sig) = with_root(TestBackend, || {
        let s = signal(0);
        for i in 0..100_i64 {
            let m = computed(move || get(s) + i);
            let hits = Rc::clone(&hits);
            let last = Rc::clone(&last);
            render_effect(move || {
                last.set(get(m) - i);
                hits.set(hits.get() + 1);
            });
        }
        s
    });
    flush(TestBackend);
    assert_idle();

    // Warm up capacity with the same 4,000-write batch shape before measuring.
    for v in 1..=4_000_i64 {
        set(sig, v);
    }
    flush(TestBackend);
    assert_idle();

    let (before, after) = {
        let _guard = MeasureGuard::enter();
        let before = AllocSnap::now();
        for v in 4_001..=8_000_i64 {
            set(sig, v);
        }
        flush(TestBackend);
        let after = AllocSnap::now();
        (before, after)
    };
    let alloc_delta = after.alloc_delta(before);
    let dealloc_delta = after.dealloc_delta(before);
    let live_delta = after.live_delta(before);
    println!(
        "auto_batch_4000_writes_100_memos_zero_alloc: writes=4000 memos=100 alloc_delta={alloc_delta} dealloc_delta={dealloc_delta} live_bytes_delta={live_delta}"
    );
    assert_eq!(alloc_delta, 0, "expected zero allocs, got {alloc_delta}");
    assert_eq!(
        dealloc_delta, 0,
        "expected zero deallocs, got {dealloc_delta}"
    );
    assert_eq!(
        live_delta, 0,
        "expected zero live byte delta, got {live_delta}"
    );
    assert_idle();
    assert_eq!(hits.get(), 300);
    assert_eq!(last.get(), 8_000);
    dispose_owner(TestBackend, root);
}

fn dual_chain_128_zero_alloc() {
    reset_graph();
    let out_a = Rc::new(Cell::new(0_i64));
    let out_b = Rc::new(Cell::new(0_i64));
    let (root, sig) = with_root(TestBackend, || {
        let s = signal(0);
        let leaf_a = (0..128).fold(s, |prev, _| computed(move || get(prev) + 1));
        let leaf_b = (0..128).fold(s, |prev, _| computed(move || get(prev) + 1));
        let oa = Rc::clone(&out_a);
        let ob = Rc::clone(&out_b);
        render_effect(move || oa.set(get(leaf_a)));
        render_effect(move || ob.set(get(leaf_b)));
        s
    });
    flush(TestBackend);
    assert_idle();
    measure_steady_state("dual_chain[128]_flush_with", 8, |v| {
        flush_with(TestBackend, || set(sig, v));
    });
    assert_eq!((out_a.get(), out_b.get()), (107 + 128, 107 + 128));
    assert_idle();
    dispose_owner(TestBackend, root);
}

fn reverse_batch_128_zero_alloc() {
    reset_graph();
    let out = Rc::new(Cell::new(0_i64));
    let (root, sigs) = with_root(TestBackend, || {
        let mut sigs = Vec::with_capacity(128);
        let mut prev_memo: Option<u32> = None;
        for _ in 0..128 {
            let s = signal(0);
            sigs.push(s);
            let m = match prev_memo {
                None => computed(move || get(s)),
                Some(prev) => computed(move || get(s) + get(prev)),
            };
            let _ = get(m);
            prev_memo = Some(m);
        }
        let Some(leaf) = prev_memo else {
            panic!("non-empty chain");
        };
        let out = Rc::clone(&out);
        render_effect(move || out.set(get(leaf)));
        sigs
    });
    flush(TestBackend);
    assert_idle();
    measure_steady_state("reverse_batch[128]_flush_with", 8, |v| {
        flush_with(TestBackend, || {
            for &s in sigs.iter().rev() {
                set(s, v);
            }
        });
    });
    assert_eq!(out.get(), 107 * 128);
    assert_idle();
    dispose_owner(TestBackend, root);
}

fn stable_upstream_tail_change_512_zero_alloc() {
    reset_graph();
    let out = Rc::new(Cell::new(0_i64));
    let (root, (stable, tail)) = with_root(TestBackend, || {
        let stable = signal(10_i64);
        let tail = signal(0_i64);
        let prefix = (0..512).fold(stable, |prev, _| {
            let m = computed(move || get(prev) + 1);
            let _ = get(m);
            m
        });
        let final_memo = computed(move || get(prefix) + get(tail));
        let out = Rc::clone(&out);
        render_effect(move || out.set(get(final_memo)));
        (stable, tail)
    });
    flush(TestBackend);
    assert_idle();
    measure_steady_state("stable_upstream_tail[512]_flush_with", 8, |v| {
        flush_with(TestBackend, || set(tail, v));
    });
    assert_eq!(out.get(), 10 + 512 + 107);
    assert_idle();
    dispose_owner(TestBackend, root);
    for s in [stable, tail] {
        if let Some(held) = graph().drop_handle(s) {
            held.free(TestBackend);
        }
    }
}
