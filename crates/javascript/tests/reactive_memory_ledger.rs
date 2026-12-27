mod reactive_common;
use reactive_common as common;

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::rc::Rc;
use std::sync::atomic::{AtomicU64, Ordering};

use common::{
    TestBackend, assert_idle, computed, func, get, graph, paint, render_effect, reset_graph, set,
    signal,
};
use impasto_javascript::reactive::{
    Equals, Kind, NONE, dispose_owner, flush, run_paints, with_root,
};

struct CountingAlloc;

static ALLOC_COUNT: AtomicU64 = AtomicU64::new(0);
static DEALLOC_COUNT: AtomicU64 = AtomicU64::new(0);
static LIVE_BYTES: AtomicU64 = AtomicU64::new(0);
static PEAK_LIVE_BYTES: AtomicU64 = AtomicU64::new(0);

#[inline]
fn record_live_growth(delta: u64) {
    let prev = LIVE_BYTES.fetch_add(delta, Ordering::Relaxed);
    PEAK_LIVE_BYTES.fetch_max(prev.saturating_add(delta), Ordering::Relaxed);
}

#[inline]
fn reset_peak_live_bytes() {
    let current = LIVE_BYTES.load(Ordering::Relaxed);
    PEAK_LIVE_BYTES.store(current, Ordering::Relaxed);
}

#[inline]
fn peak_live_bytes() -> u64 {
    PEAK_LIVE_BYTES.load(Ordering::Relaxed)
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
        ALLOC_COUNT.fetch_add(1, Ordering::Relaxed);
        record_live_growth(layout.size() as u64);
        // SAFETY: delegates directly to the system allocator.
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        DEALLOC_COUNT.fetch_add(1, Ordering::Relaxed);
        LIVE_BYTES.fetch_sub(layout.size() as u64, Ordering::Relaxed);
        // SAFETY: delegates directly to the system allocator.
        unsafe { System.dealloc(ptr, layout) }
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        ALLOC_COUNT.fetch_add(1, Ordering::Relaxed);
        DEALLOC_COUNT.fetch_add(1, Ordering::Relaxed);
        if new_size >= layout.size() {
            record_live_growth((new_size - layout.size()) as u64);
        } else {
            LIVE_BYTES.fetch_sub((layout.size() - new_size) as u64, Ordering::Relaxed);
        }
        // SAFETY: delegates directly to the system allocator.
        unsafe { System.realloc(ptr, layout, new_size) }
    }
}

#[derive(Clone, Copy, Debug)]
struct AllocSnap {
    allocs: u64,
    deallocs: u64,
    live_bytes: u64,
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

    fn live_delta(self, base: Self) -> i64 {
        let now = i64::try_from(self.live_bytes).unwrap_or(i64::MAX);
        let then = i64::try_from(base.live_bytes).unwrap_or(i64::MAX);
        now.saturating_sub(then)
    }
}

fn scheduler_kind() -> &'static str {
    "direct_fifo"
}

fn edge_storage_kind() -> &'static str {
    "edges_arena"
}

#[allow(
    clippy::cast_precision_loss,
    reason = "memory ledger converts byte counts to f64 for bytes-per-node reporting"
)]
fn measure_isolated_signals(count: u32) {
    reset_graph();
    let before = AllocSnap::now();
    let g = graph();
    for i in 0..count {
        let _ = g.signal(i64::from(i), Equals::Default);
    }
    let after = AllocSnap::now();
    let live = after.live_delta(before);
    let allocs = after.alloc_delta(before);
    let bpn = live as f64 / f64::from(count);
    println!(
        "LEDGER isolated_signals count={count} live_bytes={live} bytes_per_node={bpn:.2} allocs={allocs} deallocs={}",
        after.deallocs.saturating_sub(before.deallocs)
    );
    reset_graph();
}

#[allow(
    clippy::cast_precision_loss,
    reason = "memory ledger converts byte counts to f64 for bytes-per-node reporting"
)]
fn measure_isolated_memos(count: u32) {
    reset_graph();
    let shared_fn = func(|v| v);
    let before = AllocSnap::now();
    let g = graph();
    for _ in 0..count {
        let _ = g.computation(Kind::Memo, Rc::clone(&shared_fn), 0);
    }
    let after = AllocSnap::now();
    let live = after.live_delta(before);
    let allocs = after.alloc_delta(before);
    let bpn = live as f64 / f64::from(count);
    println!(
        "LEDGER isolated_memos count={count} live_bytes={live} bytes_per_node={bpn:.2} allocs={allocs} deallocs={}",
        after.deallocs.saturating_sub(before.deallocs)
    );
    reset_graph();
}

#[allow(
    clippy::cast_precision_loss,
    reason = "memory ledger converts byte counts to f64 for density and bytes-per-node reporting"
)]
fn measure_density(total_nodes: u32, edges_num: u32, edges_den: u32) {
    reset_graph();
    let target_edges = (u64::from(total_nodes) * u64::from(edges_num)) / u64::from(edges_den);
    let sources_count = total_nodes / 2;
    let observers_count = total_nodes - sources_count;
    let shared_fn = func(|v| v);

    let before = AllocSnap::now();
    let g = graph();
    for i in 0..sources_count {
        let id = g.signal(i64::from(i), Equals::Default);
        debug_assert_eq!(id, i);
    }
    for i in 0..observers_count {
        let id = g.computation(Kind::Memo, Rc::clone(&shared_fn), 0);
        debug_assert_eq!(id, sources_count + i);
    }

    // Add exactly `target_edges` distinct bipartite edges (observer -> source).
    let base_per_obs = target_edges / u64::from(observers_count);
    let rem = target_edges % u64::from(observers_count);
    let mut created_edges = 0_u64;
    for oi in 0..observers_count {
        let obs_id = sources_count + oi;
        let deg = base_per_obs + u64::from(u64::from(oi) < rem);
        if deg == 0 {
            continue;
        }
        let prev_listener = g.set_listener(obs_id);
        for d in 0..deg {
            let src_idx =
                (u64::from(oi).wrapping_mul(31) + d.wrapping_mul(17)) % u64::from(sources_count);
            let src_id = u32::try_from(src_idx).unwrap_or(0);
            g.track_node(src_id);
            created_edges += 1;
        }
        g.set_listener(prev_listener);
    }
    debug_assert_eq!(g.listener(), NONE);
    assert_eq!(created_edges, target_edges);

    let after = AllocSnap::now();
    let live = after.live_delta(before);
    let allocs = after.alloc_delta(before);
    let ratio = f64::from(edges_num) / f64::from(edges_den);
    let bpn = live as f64 / f64::from(total_nodes);
    println!(
        "LEDGER density n={total_nodes} e={created_edges} ratio={ratio:.1} live_bytes={live} bytes_per_node={bpn:.2} allocs={allocs} deallocs={}",
        after.deallocs.saturating_sub(before.deallocs)
    );
    reset_graph();
}

#[allow(
    clippy::cast_precision_loss,
    reason = "memory ledger converts byte counts to f64 for reporting"
)]
fn measure_mixed_ui_graph() {
    const ROWS: usize = 2_000;
    const PAINT_GROUP: usize = 20;

    reset_graph();
    let sink = Rc::new(Cell::new(0_i64));
    let before = AllocSnap::now();
    reset_peak_live_bytes();
    let (root, signals) = with_root(TestBackend, || {
        let mut signals = Vec::with_capacity(ROWS * 2);
        let mut group_memos = Vec::with_capacity(PAINT_GROUP);
        for row in 0..ROWS {
            let price = signal(i64::try_from(row).unwrap_or(0) + 100);
            let qty = signal(i64::try_from(row % 10).unwrap_or(0) + 1);
            signals.push(price);
            signals.push(qty);
            let total = computed(move || get(price) * get(qty));
            let sink_eff = Rc::clone(&sink);
            render_effect(move || {
                sink_eff.set(sink_eff.get().wrapping_add(get(total)));
            });
            group_memos.push(total);
            if group_memos.len() == PAINT_GROUP {
                let batch = std::mem::take(&mut group_memos);
                let sink_paint = Rc::clone(&sink);
                paint(move || {
                    let mut sum = 0_i64;
                    for m in &batch {
                        sum = sum.wrapping_add(get(*m));
                    }
                    sink_paint.set(sink_paint.get().wrapping_add(sum));
                });
            }
        }
        signals
    });
    flush(TestBackend);
    run_paints(TestBackend);
    assert_idle();
    set(signals[0], 999);
    flush(TestBackend);
    run_paints(TestBackend);
    assert_idle();

    let mounted = AllocSnap::now();
    let mounted_live = mounted.live_delta(before);
    let true_peak_live = i64::try_from(peak_live_bytes())
        .unwrap_or(i64::MAX)
        .saturating_sub(i64::try_from(before.live_bytes).unwrap_or(i64::MAX));
    let mounted_allocs = mounted.alloc_delta(before);
    let slots_mounted = graph().slots();

    dispose_owner(TestBackend, root);
    flush(TestBackend);
    run_paints(TestBackend);
    assert_idle();
    graph().compact();
    let unmounted = AllocSnap::now();
    let unmounted_live = unmounted.live_delta(before);
    let slots_unmounted = graph().slots();

    for sig in signals {
        if let Some(held) = graph().drop_handle(sig) {
            held.free(TestBackend);
        }
    }
    assert_eq!(
        graph().slots().0,
        0,
        "all live nodes must be freed after releasing all external signal handles"
    );
    graph().compact();
    assert_eq!(
        graph().slots(),
        (0, 0),
        "arena must be empty after compacting with zero live nodes"
    );
    let fully_disposed = AllocSnap::now();
    let fully_disposed_live = fully_disposed.live_delta(before);

    println!(
        "LEDGER mixed_ui_2000 stage=mounted live_bytes={mounted_live} peak_live_bytes={true_peak_live} allocs={mounted_allocs} slots={slots_mounted:?}"
    );
    println!(
        "LEDGER mixed_ui_2000 stage=unmounted_state_retained live_bytes={unmounted_live} slots={slots_unmounted:?}"
    );
    println!(
        "LEDGER mixed_ui_2000 stage=fully_disposed live_bytes={fully_disposed_live} slots={:?}",
        graph().slots()
    );
    reset_graph();
}

#[test]
#[ignore]
fn memory_ledger_suite() {
    let (node, node_edges, edges_store, sched_state) =
        impasto_javascript::reactive::Graph::<TestBackend>::layout_sizes();
    println!(
        "LEDGER_HEADER scheduler_kind={} edge_storage_kind={} test_host_node_bytes={node} node_edges_bytes={node_edges} edges_store_bytes={edges_store} sched_state_bytes={sched_state}",
        scheduler_kind(),
        edge_storage_kind(),
    );
    measure_isolated_signals(100_000);
    measure_isolated_memos(100_000);
    for (num, den) in [(1, 2), (1, 1), (2, 1), (4, 1), (8, 1), (16, 1)] {
        measure_density(20_000, num, den);
    }
    measure_mixed_ui_graph();
}
