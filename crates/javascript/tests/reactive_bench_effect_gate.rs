mod reactive_common;
use reactive_common as common;

use std::cell::Cell;
use std::hint::black_box;
use std::rc::Rc;
use std::time::Instant;

use common::{TestBackend, assert_idle, computed, get, render_effect, reset_graph, set, signal};
use impasto_javascript::reactive::{dispose_owner, flush, flush_with, with_root};

const DEPTHS: [usize; 3] = [32, 128, 512];
const WARMUP_ITERS: u64 = 128;
const BATCH_COUNT: usize = 7;
const BATCH_ITERS: usize = 256;
const RAW_SAMPLES_PER_BATCH: usize = 256;

struct BenchStats {
    batch_min_ns: f64,
    batch_median_ns: f64,
    raw_p50_ns: f64,
    raw_p95_ns: f64,
    raw_p99_ns: f64,
}

fn percentile_f64(sorted: &[f64], num: usize, den: usize) -> f64 {
    if sorted.is_empty() {
        return 0.0;
    }
    let idx = sorted
        .len()
        .saturating_mul(num)
        .saturating_add(den - 1)
        .saturating_div(den)
        .saturating_sub(1)
        .min(sorted.len() - 1);
    sorted[idx]
}

fn median_f64(values: &mut [f64]) -> f64 {
    values.sort_by(f64::total_cmp);
    values.get(values.len() / 2).copied().unwrap_or(0.0)
}

#[allow(
    clippy::cast_precision_loss,
    reason = "nanosecond benchmark timings convert integer sample durations to f64 for display"
)]
fn run_bench(mut step: impl FnMut(i64)) -> (BenchStats, i64, u64) {
    let mut seq = 1_i64;
    for _ in 0..WARMUP_ITERS {
        step(black_box(seq));
        seq += 1;
    }
    assert_idle();

    let mut batch_ns = Vec::with_capacity(BATCH_COUNT);
    let mut raw_p50s = Vec::with_capacity(BATCH_COUNT);
    let mut raw_p95s = Vec::with_capacity(BATCH_COUNT);
    let mut raw_p99s = Vec::with_capacity(BATCH_COUNT);
    let mut raw = Vec::with_capacity(RAW_SAMPLES_PER_BATCH);

    for _ in 0..BATCH_COUNT {
        let start = Instant::now();
        for _ in 0..BATCH_ITERS {
            step(black_box(seq));
            seq += 1;
        }
        let elapsed_ns = start.elapsed().as_nanos() as f64 / BATCH_ITERS as f64;
        batch_ns.push(elapsed_ns);

        raw.clear();
        for _ in 0..RAW_SAMPLES_PER_BATCH {
            let t0 = Instant::now();
            step(black_box(seq));
            raw.push(t0.elapsed().as_nanos() as f64);
            seq += 1;
        }
        raw.sort_by(f64::total_cmp);
        raw_p50s.push(percentile_f64(&raw, 50, 100));
        raw_p95s.push(percentile_f64(&raw, 95, 100));
        raw_p99s.push(percentile_f64(&raw, 99, 100));
    }
    assert_idle();

    batch_ns.sort_by(f64::total_cmp);
    let batch_min_ns = batch_ns.first().copied().unwrap_or(0.0);
    let batch_median_ns = batch_ns.get(batch_ns.len() / 2).copied().unwrap_or(0.0);
    let last_val = seq - 1;
    let total_steps = u64::try_from(last_val).unwrap_or(0);
    (
        BenchStats {
            batch_min_ns,
            batch_median_ns,
            raw_p50_ns: median_f64(&mut raw_p50s),
            raw_p95_ns: median_f64(&mut raw_p95s),
            raw_p99_ns: median_f64(&mut raw_p99s),
        },
        last_val,
        total_steps,
    )
}

fn print_stats(scenario: &str, depth: usize, stats: &BenchStats) {
    println!(
        "{scenario} depth={depth}: batch_min={:.1}ns/write batch_med={:.1}ns/write raw_p50={:.1}ns raw_p95={:.1}ns raw_p99={:.1}ns",
        stats.batch_min_ns,
        stats.batch_median_ns,
        stats.raw_p50_ns,
        stats.raw_p95_ns,
        stats.raw_p99_ns
    );
}

#[test]
#[ignore]
fn effect_write_deep_memo_chain() {
    for depth in DEPTHS {
        reset_graph();
        let writer_hits = Rc::new(Cell::new(0_u64));
        let leaf_hits = Rc::new(Cell::new(0_u64));
        let last = Rc::new(Cell::new(0_i64));
        let (root, trigger) = with_root(TestBackend, || {
            let trigger = signal(0);
            let source = signal(0);
            let writer_hits = Rc::clone(&writer_hits);
            render_effect(move || {
                let t = get(trigger);
                writer_hits.set(writer_hits.get() + 1);
                set(source, t + 1);
            });
            let leaf = (0..depth).fold(source, |prev, _| computed(move || get(prev) + 1));
            let leaf_hits = Rc::clone(&leaf_hits);
            let last = Rc::clone(&last);
            render_effect(move || {
                last.set(get(leaf));
                leaf_hits.set(leaf_hits.get() + 1);
            });
            trigger
        });
        flush(TestBackend);
        assert_idle();

        let base_writer = writer_hits.get();
        let base_leaf = leaf_hits.get();
        assert!(base_writer >= 1);
        assert!(base_leaf >= 1);

        let (stats, last_val, total_steps) = run_bench(|v| {
            flush_with(TestBackend, || set(trigger, v));
        });
        let expected_last = last_val + 1 + i64::try_from(depth).unwrap_or(0);
        assert_eq!(black_box(last.get()), expected_last);
        assert_eq!(writer_hits.get() - base_writer, total_steps);
        assert_eq!(leaf_hits.get() - base_leaf, total_steps);
        print_stats("effect_write_deep_memo_chain", depth, &stats);
        dispose_owner(TestBackend, root);
    }
}

fn run_unchanged_gate(depth: usize, speculative_memo_tail: bool) {
    reset_graph();
    let writer_hits = Rc::new(Cell::new(0_u64));
    let leaf_hits = Rc::new(Cell::new(0_u64));
    let last = Rc::new(Cell::new(-1_i64));
    let sink = Rc::new(Cell::new(-1_i64));
    let (root, trigger) = with_root(TestBackend, || {
        let trigger = signal(0);
        let source = signal(0);
        let aux = signal(0);
        let unused_memo = speculative_memo_tail.then(|| computed(move || get(aux) + 1));
        let writer_hits = Rc::clone(&writer_hits);
        let sink = Rc::clone(&sink);
        render_effect(move || {
            let t = get(trigger);
            writer_hits.set(writer_hits.get() + 1);
            set(source, t * 2);
            if let Some(m) = unused_memo {
                // Read `unused_memo` AFTER `set(source, ...)` so it stays in the
                // unconfirmed speculative tail during every steady-state write.
                sink.set(get(m));
            }
        });
        let parity = computed(move || get(source) % 2);
        let leaf = (0..(depth - 1)).fold(parity, |prev, _| computed(move || get(prev) + 1));
        let leaf_hits = Rc::clone(&leaf_hits);
        let last = Rc::clone(&last);
        render_effect(move || {
            last.set(get(leaf));
            leaf_hits.set(leaf_hits.get() + 1);
        });
        trigger
    });
    flush(TestBackend);
    assert_idle();

    let base_writer = writer_hits.get();
    assert_eq!(base_writer, 1);
    assert_eq!(leaf_hits.get(), 1);
    let expected_last = i64::try_from(depth - 1).unwrap_or(0);
    assert_eq!(last.get(), expected_last);
    if speculative_memo_tail {
        assert_eq!(sink.get(), 1);
    }

    let (stats, _last_val, total_steps) = run_bench(|v| {
        flush_with(TestBackend, || set(trigger, v));
    });
    assert_eq!(writer_hits.get() - base_writer, total_steps);
    assert_eq!(leaf_hits.get(), 1);
    assert_eq!(black_box(last.get()), expected_last);
    if speculative_memo_tail {
        assert_eq!(black_box(sink.get()), 1);
    }
    let label = if speculative_memo_tail {
        "effect_write_unchanged_gate[speculative_memo_tail]"
    } else {
        "effect_write_unchanged_gate[clean_tail]"
    };
    print_stats(label, depth, &stats);
    dispose_owner(TestBackend, root);
}

#[test]
#[ignore]
fn effect_write_unchanged_gate_deep_chain() {
    for depth in DEPTHS {
        run_unchanged_gate(depth, false);
        run_unchanged_gate(depth, true);
    }
}
