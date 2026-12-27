mod reactive_common;
use reactive_common as common;

use std::cell::Cell;
use std::hint::black_box;
use std::rc::Rc;
use std::time::Instant;

use common::{
    TestBackend, assert_idle, computed, get, graph, render_effect, reset_graph, set, signal,
};
use impasto_javascript::reactive::{dispose_owner, flush, flush_with, with_root};

const WIDTHS: [usize; 3] = [1, 32, 512];
const WARMUP_ITERS: u64 = 128;
const BATCH_COUNT: usize = 7;
const BATCH_ITERS: usize = 256;
const RAW_SAMPLES_PER_BATCH: usize = 256;

const CYCLE_WARMUP_ITERS: u64 = 32;
const CYCLE_BATCH_ITERS: usize = 64;
const CYCLE_RAW_SAMPLES: usize = 64;

struct BenchStats {
    batch_min_ns: f64,
    batch_median_ns: f64,
    raw_p50_ns: f64,
    raw_p95_ns: f64,
    raw_p99_ns: f64,
}

fn scheduler_kind() -> &'static str {
    "direct_fifo"
}

fn edge_storage_kind() -> &'static str {
    "edges_arena"
}

fn print_candidate_header() {
    let exe = std::env::current_exe()
        .map(|p| p.display().to_string())
        .unwrap_or_else(|_| "<unknown>".to_owned());
    let (node, node_edges, edges_store, sched_state) =
        impasto_javascript::reactive::Graph::<TestBackend>::layout_sizes();
    println!(
        "CANDIDATE scheduler_kind={} edge_storage_kind={} node_bytes={node} node_edges_bytes={node_edges} edges_store_bytes={edges_store} sched_state_bytes={sched_state} exe={exe}",
        scheduler_kind(),
        edge_storage_kind(),
    );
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
fn run_bench_cfg(
    warmup_iters: u64,
    batch_iters: usize,
    raw_samples: usize,
    mut step: impl FnMut(i64),
) -> (BenchStats, i64, u64) {
    let mut seq = 1_i64;
    for _ in 0..warmup_iters {
        step(black_box(seq));
        seq += 1;
    }
    assert_idle();

    let mut batch_ns = Vec::with_capacity(BATCH_COUNT);
    let mut raw_p50s = Vec::with_capacity(BATCH_COUNT);
    let mut raw_p95s = Vec::with_capacity(BATCH_COUNT);
    let mut raw_p99s = Vec::with_capacity(BATCH_COUNT);
    let mut raw = Vec::with_capacity(raw_samples);

    for _ in 0..BATCH_COUNT {
        let start = Instant::now();
        for _ in 0..batch_iters {
            step(black_box(seq));
            seq += 1;
        }
        let elapsed_ns = start.elapsed().as_nanos() as f64 / batch_iters as f64;
        batch_ns.push(elapsed_ns);

        raw.clear();
        for _ in 0..raw_samples {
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

fn run_bench(step: impl FnMut(i64)) -> (BenchStats, i64, u64) {
    run_bench_cfg(WARMUP_ITERS, BATCH_ITERS, RAW_SAMPLES_PER_BATCH, step)
}

fn print_stats(scenario: &str, stats: &BenchStats) {
    println!(
        "METRIC scenario={scenario} batch_min_ns={:.1} batch_med_ns={:.1} raw_p50_ns={:.1} raw_p95_ns={:.1} raw_p99_ns={:.1}",
        stats.batch_min_ns,
        stats.batch_median_ns,
        stats.raw_p50_ns,
        stats.raw_p95_ns,
        stats.raw_p99_ns
    );
}

fn run_parity_gate(width: usize, toggle_parity: bool) {
    reset_graph();
    let gate_hits = Rc::new(Cell::new(0_u64));
    let effect_hits = Rc::new(Cell::new(0_u64));
    let checksum = Rc::new(Cell::new(0_i64));
    let (root, source) = with_root(TestBackend, || {
        let source = signal(0_i64);
        let gate_hits = Rc::clone(&gate_hits);
        let parity = computed(move || {
            gate_hits.set(gate_hits.get() + 1);
            get(source) & 1
        });
        for i in 0..width {
            let offset = i64::try_from(i).unwrap_or(0);
            let m = computed(move || get(parity) + offset);
            let effect_hits = Rc::clone(&effect_hits);
            let checksum = Rc::clone(&checksum);
            render_effect(move || {
                checksum.set(checksum.get().wrapping_add(get(m)));
                effect_hits.set(effect_hits.get() + 1);
            });
        }
        source
    });
    flush(TestBackend);
    assert_idle();
    let base_gate = gate_hits.get();
    let base_effects = effect_hits.get();
    assert_eq!(base_gate, 1);
    assert_eq!(base_effects, width as u64);

    let (stats, _last, total_steps) = run_bench(|v| {
        let next = if toggle_parity { v } else { v * 2 };
        flush_with(TestBackend, || set(source, next));
    });
    assert_eq!(gate_hits.get() - base_gate, total_steps);
    if toggle_parity {
        assert_eq!(effect_hits.get() - base_effects, total_steps * width as u64);
    } else {
        assert_eq!(effect_hits.get(), base_effects);
    }
    let _ = black_box(checksum.get());
    let name = if toggle_parity {
        format!("parity_gate_changed_w{width}")
    } else {
        format!("parity_gate_unchanged_w{width}")
    };
    print_stats(&name, &stats);
    dispose_owner(TestBackend, root);
}

fn run_diamond_256() {
    const WIDTH: usize = 256;
    reset_graph();
    let conv_hits = Rc::new(Cell::new(0_u64));
    let effect_hits = Rc::new(Cell::new(0_u64));
    let last = Rc::new(Cell::new(0_i64));
    let (root, source) = with_root(TestBackend, || {
        let source = signal(0_i64);
        let mut branches = Vec::with_capacity(WIDTH);
        for i in 0..WIDTH {
            let add = i64::try_from(i).unwrap_or(0);
            branches.push(computed(move || get(source) + add));
        }
        let conv_hits = Rc::clone(&conv_hits);
        let convergence = computed(move || {
            conv_hits.set(conv_hits.get() + 1);
            let mut sum = 0_i64;
            for &b in &branches {
                sum = sum.wrapping_add(get(b));
            }
            sum
        });
        let effect_hits = Rc::clone(&effect_hits);
        let last = Rc::clone(&last);
        render_effect(move || {
            last.set(get(convergence));
            effect_hits.set(effect_hits.get() + 1);
        });
        source
    });
    flush(TestBackend);
    assert_idle();
    let base_conv = conv_hits.get();
    let base_eff = effect_hits.get();
    assert_eq!(base_conv, 1);
    assert_eq!(base_eff, 1);

    let (stats, last_val, total_steps) = run_bench(|v| {
        flush_with(TestBackend, || set(source, v));
    });
    assert_eq!(conv_hits.get() - base_conv, total_steps);
    assert_eq!(effect_hits.get() - base_eff, total_steps);
    let expected = last_val * 256 + (255 * 256) / 2;
    assert_eq!(black_box(last.get()), expected);
    print_stats("diamond_256", &stats);
    dispose_owner(TestBackend, root);
}

fn run_deep_active_chain_512() {
    const DEPTH: usize = 512;
    reset_graph();
    let effect_hits = Rc::new(Cell::new(0_u64));
    let last = Rc::new(Cell::new(0_i64));
    let (root, source) = with_root(TestBackend, || {
        let source = signal(0_i64);
        let leaf = (0..DEPTH).fold(source, |prev, _| computed(move || get(prev) + 1));
        let effect_hits = Rc::clone(&effect_hits);
        let last = Rc::clone(&last);
        render_effect(move || {
            last.set(get(leaf));
            effect_hits.set(effect_hits.get() + 1);
        });
        source
    });
    flush(TestBackend);
    assert_idle();
    let base_eff = effect_hits.get();
    assert_eq!(base_eff, 1);

    let (stats, last_val, total_steps) = run_bench(|v| {
        flush_with(TestBackend, || set(source, v));
    });
    assert_eq!(effect_hits.get() - base_eff, total_steps);
    assert_eq!(black_box(last.get()), last_val + 512);
    print_stats("deep_active_chain_512", &stats);
    dispose_owner(TestBackend, root);
}

fn run_dynamic_branch_toggle() {
    const COUNT: usize = 64;
    reset_graph();
    let hits = Rc::new(Cell::new(0_u64));
    let sum = Rc::new(Cell::new(0_i64));
    let (root, cond) = with_root(TestBackend, || {
        let cond = signal(0_i64);
        let a = signal(10_i64);
        let b = signal(20_i64);
        for i in 0..COUNT {
            let offset = i64::try_from(i).unwrap_or(0);
            let hits = Rc::clone(&hits);
            let sum = Rc::clone(&sum);
            render_effect(move || {
                let v = if get(cond) & 1 != 0 {
                    get(a) + offset
                } else {
                    get(b) + offset
                };
                sum.set(sum.get().wrapping_add(v));
                hits.set(hits.get() + 1);
            });
        }
        cond
    });
    flush(TestBackend);
    assert_idle();
    let base_hits = hits.get();
    assert_eq!(base_hits, COUNT as u64);

    let (stats, _last, total_steps) = run_bench(|v| {
        flush_with(TestBackend, || set(cond, v & 1));
    });
    assert_eq!(hits.get() - base_hits, total_steps * COUNT as u64);
    let _ = black_box(sum.get());
    print_stats("dynamic_branch_toggle", &stats);
    dispose_owner(TestBackend, root);
}

fn run_single_write_100_memos() {
    const COUNT: usize = 100;
    reset_graph();
    let hits = Rc::new(Cell::new(0_u64));
    let last = Rc::new(Cell::new(0_i64));
    let (root, source) = with_root(TestBackend, || {
        let source = signal(0_i64);
        for i in 0..COUNT {
            let add = i64::try_from(i).unwrap_or(0);
            let m = computed(move || get(source) + add);
            let hits = Rc::clone(&hits);
            let last = Rc::clone(&last);
            render_effect(move || {
                last.set(get(m) - add);
                hits.set(hits.get() + 1);
            });
        }
        source
    });
    flush(TestBackend);
    assert_idle();
    let base_hits = hits.get();
    assert_eq!(base_hits, COUNT as u64);

    let (stats, last_val, total_steps) = run_bench(|v| {
        flush_with(TestBackend, || set(source, v));
    });
    assert_eq!(hits.get() - base_hits, total_steps * COUNT as u64);
    assert_eq!(black_box(last.get()), last_val);
    print_stats("single_write_100_memos", &stats);
    dispose_owner(TestBackend, root);
}

fn run_create_update_dispose_cycle() {
    const COUNT: usize = 64;
    reset_graph();
    let checksum = Rc::new(Cell::new(0_i64));
    let (stats, _last, _total_steps) = run_bench_cfg(
        CYCLE_WARMUP_ITERS,
        CYCLE_BATCH_ITERS,
        CYCLE_RAW_SAMPLES,
        |v| {
            let checksum = Rc::clone(&checksum);
            let (root, src) = with_root(TestBackend, || {
                let src = signal(v);
                for i in 0..COUNT {
                    let add = i64::try_from(i).unwrap_or(0);
                    let m = computed(move || get(src) + add);
                    let checksum = Rc::clone(&checksum);
                    render_effect(move || {
                        checksum.set(checksum.get().wrapping_add(get(m)));
                    });
                }
                src
            });
            flush(TestBackend);
            for step in 1..=4_i64 {
                flush_with(TestBackend, || set(src, v + step));
            }
            dispose_owner(TestBackend, root);
            if let Some(held) = graph().drop_handle(src) {
                held.free(TestBackend);
            }
            graph().compact();
        },
    );
    assert_eq!(
        graph().slots().0,
        0,
        "create_update_dispose_cycle must free all signals created inside each cycle"
    );
    let _ = black_box(checksum.get());
    print_stats("create_update_dispose_cycle", &stats);
}

fn run_auto_batch_writes(memo_count: usize, writes: usize) {
    reset_graph();
    let hits = Rc::new(Cell::new(0_u64));
    let last = Rc::new(Cell::new(0_i64));
    let (root, src) = with_root(TestBackend, || {
        let src = signal(0_i64);
        for i in 0..memo_count {
            let add = i64::try_from(i).unwrap_or(0);
            let m = computed(move || get(src) + add);
            let hits = Rc::clone(&hits);
            let last = Rc::clone(&last);
            render_effect(move || {
                last.set(get(m) - add);
                hits.set(hits.get() + 1);
            });
        }
        src
    });
    flush(TestBackend);
    assert_idle();
    let base_hits = hits.get();
    assert_eq!(base_hits, memo_count as u64);

    let writes_i64 = i64::try_from(writes).unwrap_or(0);
    let (warmup, batch_iters, raw_samples) = if writes >= 1_000 {
        (8_u64, 16_usize, 16_usize)
    } else {
        (WARMUP_ITERS, BATCH_ITERS, RAW_SAMPLES_PER_BATCH)
    };
    let (stats, last_val, total_steps) = run_bench_cfg(warmup, batch_iters, raw_samples, |step| {
        let base = step * writes_i64;
        for j in 1..=writes_i64 {
            set(src, base + j);
        }
        flush(TestBackend);
    });
    assert_eq!(hits.get() - base_hits, total_steps * memo_count as u64);
    assert_eq!(black_box(last.get()), last_val * writes_i64 + writes_i64);
    let name = format!("auto_batch_{memo_count}x{writes}");
    print_stats(&name, &stats);
    dispose_owner(TestBackend, root);
    if let Some(held) = graph().drop_handle(src) {
        held.free(TestBackend);
    }
}

fn run_multi_chain_matrix() {
    for &width in &[1_usize, 2, 8, 32] {
        for &depth in &[8_usize, 32, 128, 512] {
            reset_graph();
            let sum = Rc::new(Cell::new(0_i64));
            let hits = Rc::new(Cell::new(0_u64));
            let (root, src) = with_root(TestBackend, || {
                let s = signal(0);
                for _ in 0..width {
                    let leaf = (0..depth).fold(s, |prev, _| {
                        let m = computed(move || get(prev) + 1);
                        let _ = get(m);
                        m
                    });
                    let sum = Rc::clone(&sum);
                    let hits = Rc::clone(&hits);
                    render_effect(move || {
                        sum.set(sum.get().wrapping_add(get(leaf)));
                        hits.set(hits.get() + 1);
                    });
                }
                s
            });
            flush(TestBackend);
            assert_idle();
            let base_hits = hits.get();
            assert_eq!(base_hits, width as u64);
            sum.set(0);

            let (warmup, batch_iters, raw_samples) = if width * depth >= 2_048 {
                (8, 32, 32)
            } else {
                (32, 128, 128)
            };
            let (stats, _last, total_steps) =
                run_bench_cfg(warmup, batch_iters, raw_samples, |v| {
                    flush_with(TestBackend, || set(src, v));
                });
            assert_eq!(hits.get() - base_hits, total_steps * width as u64);
            let total_i64 = i64::try_from(total_steps).unwrap_or(0);
            let depth_i64 = i64::try_from(depth).unwrap_or(0);
            let width_i64 = i64::try_from(width).unwrap_or(0);
            let expected_sum = width_i64
                .wrapping_mul(total_i64.wrapping_mul(total_i64 + 1) / 2 + total_i64 * depth_i64);
            assert_eq!(
                black_box(sum.get()),
                expected_sum,
                "multi_chain w={width} d={depth} checksum mismatch"
            );
            let name = format!("multi_chain_w{width}_d{depth}");
            print_stats(&name, &stats);
            dispose_owner(TestBackend, root);
            if let Some(held) = graph().drop_handle(src) {
                held.free(TestBackend);
            }
        }
    }
}

fn run_reverse_batch_chain(depth: usize) {
    reset_graph();
    let out = Rc::new(Cell::new(0_i64));
    let hits = Rc::new(Cell::new(0_u64));
    let (root, signals) = with_root(TestBackend, || {
        let mut sigs = Vec::with_capacity(depth);
        let mut prev_memo: Option<u32> = None;
        for _ in 0..depth {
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
        let hits = Rc::clone(&hits);
        render_effect(move || {
            out.set(get(leaf));
            hits.set(hits.get() + 1);
        });
        sigs
    });
    flush(TestBackend);
    assert_idle();
    let base_hits = hits.get();

    let (warmup, batch_iters, raw_samples) = if depth >= 512 {
        (16, 64, 64)
    } else {
        (32, 128, 128)
    };
    let (stats, last_val, total_steps) = run_bench_cfg(warmup, batch_iters, raw_samples, |v| {
        flush_with(TestBackend, || {
            for &s in signals.iter().rev() {
                set(s, v);
            }
        });
    });
    assert_eq!(hits.get() - base_hits, total_steps);
    assert_eq!(
        black_box(out.get()),
        last_val * i64::try_from(depth).unwrap_or(0)
    );
    let name = format!("reverse_batch_d{depth}");
    print_stats(&name, &stats);
    dispose_owner(TestBackend, root);
    for s in signals {
        if let Some(held) = graph().drop_handle(s) {
            held.free(TestBackend);
        }
    }
}

fn run_stable_upstream_tail_change(depth: usize) {
    reset_graph();
    let out = Rc::new(Cell::new(0_i64));
    let hits = Rc::new(Cell::new(0_u64));
    let (root, (stable, tail)) = with_root(TestBackend, || {
        let stable = signal(10_i64);
        let tail = signal(0_i64);
        let prefix = (0..depth).fold(stable, |prev, _| {
            let m = computed(move || get(prev) + 1);
            let _ = get(m);
            m
        });
        let final_memo = computed(move || get(prefix) + get(tail));
        let out = Rc::clone(&out);
        let hits = Rc::clone(&hits);
        render_effect(move || {
            out.set(get(final_memo));
            hits.set(hits.get() + 1);
        });
        (stable, tail)
    });
    flush(TestBackend);
    assert_idle();
    let base_hits = hits.get();
    assert_eq!(base_hits, 1);

    let (stats, last_val, total_steps) = run_bench(|v| {
        flush_with(TestBackend, || set(tail, v));
    });
    assert_eq!(hits.get() - base_hits, total_steps);
    assert_eq!(
        black_box(out.get()),
        10 + i64::try_from(depth).unwrap_or(0) + last_val
    );
    let name = format!("stable_upstream_tail_d{depth}");
    print_stats(&name, &stats);
    dispose_owner(TestBackend, root);
    for s in [stable, tail] {
        if let Some(held) = graph().drop_handle(s) {
            held.free(TestBackend);
        }
    }
}

fn run_stable_upstream_multi_dirty(depth: usize) {
    reset_graph();
    let out_a = Rc::new(Cell::new(0_i64));
    let out_b = Rc::new(Cell::new(0_i64));
    let out_u = Rc::new(Cell::new(0_i64));
    let (root, (stable, tail, unrelated)) = with_root(TestBackend, || {
        let stable = signal(10_i64);
        let tail = signal(0_i64);
        let unrelated = signal(0_i64);
        let prefix = (0..depth).fold(stable, |prev, _| {
            let m = computed(move || get(prev) + 1);
            let _ = get(m);
            m
        });
        let final_a = computed(move || get(prefix) + get(tail));
        let final_b = computed(move || get(prefix) + get(tail) * 2);
        let u_memo = computed(move || get(unrelated) * 3);
        let oa = Rc::clone(&out_a);
        let ob = Rc::clone(&out_b);
        let ou = Rc::clone(&out_u);
        render_effect(move || oa.set(get(final_a)));
        render_effect(move || ob.set(get(final_b)));
        render_effect(move || ou.set(get(u_memo)));
        (stable, tail, unrelated)
    });
    flush(TestBackend);
    assert_idle();

    let (stats, last_val, _total_steps) = run_bench(|v| {
        flush_with(TestBackend, || {
            set(tail, v);
            set(unrelated, v);
        });
    });
    let depth_i64 = i64::try_from(depth).unwrap_or(0);
    assert_eq!(black_box(out_a.get()), 10 + depth_i64 + last_val);
    assert_eq!(black_box(out_b.get()), 10 + depth_i64 + last_val * 2);
    assert_eq!(black_box(out_u.get()), last_val * 3);
    let name = format!("stable_upstream_multi_dirty_d{depth}");
    print_stats(&name, &stats);
    dispose_owner(TestBackend, root);
    for s in [stable, tail, unrelated] {
        if let Some(held) = graph().drop_handle(s) {
            held.free(TestBackend);
        }
    }
}

fn run_market_ticker_tier(change_pct: usize) {
    const STOCKS: usize = 1_000;
    const UPDATES_PER_FRAME: usize = 200;
    const BAND_SIZE: i64 = 50;
    let change_count = (UPDATES_PER_FRAME * change_pct) / 100;
    reset_graph();
    let badge_hits = Rc::new(Cell::new(0_u64));
    let alert_hits = Rc::new(Cell::new(0_u64));
    let checksum = Rc::new(Cell::new(0_i64));
    let (root, prices) = with_root(TestBackend, || {
        let mut prices = Vec::with_capacity(STOCKS);
        for _ in 0..STOCKS {
            // Starts in band 0 (`price = 25`), so `color_bucket = 0`, `alert_flag = 0`, `direction = 0`.
            let price = signal(25_i64);
            prices.push(price);
            let color_bucket = computed(move || (get(price) / BAND_SIZE) % 4);
            let alert_flag = computed(move || (get(price) / BAND_SIZE) & 1);
            let direction = computed(move || {
                let band = get(price) / BAND_SIZE;
                if band == 0 { 0 } else { (band % 3) - 1 }
            });
            let formatted_row =
                computed(move || get(direction) + get(color_bucket) * 10 + get(alert_flag) * 100);
            let badge_hits = Rc::clone(&badge_hits);
            let checksum_badge = Rc::clone(&checksum);
            render_effect(move || {
                checksum_badge.set(checksum_badge.get().wrapping_add(get(formatted_row)));
                badge_hits.set(badge_hits.get() + 1);
            });
            let alert_hits = Rc::clone(&alert_hits);
            let checksum_alert = Rc::clone(&checksum);
            render_effect(move || {
                checksum_alert.set(checksum_alert.get().wrapping_add(get(alert_flag)));
                alert_hits.set(alert_hits.get() + 1);
            });
        }
        prices
    });
    flush(TestBackend);
    assert_idle();
    assert_eq!(badge_hits.get(), STOCKS as u64);
    assert_eq!(alert_hits.get(), STOCKS as u64);

    let mut current_band = vec![0_i64; STOCKS];
    let mut current_intra = vec![25_i64; STOCKS];
    let mut expected_badge_hits = STOCKS as u64;
    let mut expected_alert_hits = STOCKS as u64;
    let mut expected_checksum = checksum.get();

    let (stats, _last, _total_steps) = run_bench_cfg(16, 64, 64, |step| {
        let start = usize::try_from(step.unsigned_abs()).unwrap_or(0) * 37 % STOCKS;
        flush_with(TestBackend, || {
            for k in 0..UPDATES_PER_FRAME {
                let idx = (start + k) % STOCKS;
                let crossed = k < change_count;
                if crossed {
                    current_band[idx] += 1;
                    let band = current_band[idx];
                    let color = band % 4;
                    let alert = band & 1;
                    let dir = (band % 3) - 1;
                    let formatted = dir + color * 10 + alert * 100;
                    expected_badge_hits += 1;
                    expected_alert_hits += 1;
                    expected_checksum = expected_checksum
                        .wrapping_add(formatted)
                        .wrapping_add(alert);
                }
                current_intra[idx] = (current_intra[idx] % (BAND_SIZE - 2)) + 1;
                let next_price = current_band[idx] * BAND_SIZE + current_intra[idx];
                set(prices[idx], next_price);
            }
        });
    });
    assert_eq!(
        badge_hits.get(),
        expected_badge_hits,
        "market_ticker_pct{change_pct} badge_hits mismatch"
    );
    assert_eq!(
        alert_hits.get(),
        expected_alert_hits,
        "market_ticker_pct{change_pct} alert_hits mismatch"
    );
    assert_eq!(
        black_box(checksum.get()),
        expected_checksum,
        "market_ticker_pct{change_pct} checksum mismatch"
    );
    let name = format!("market_ticker_1000_pct{change_pct}");
    print_stats(&name, &stats);
    dispose_owner(TestBackend, root);
    for price in prices {
        if let Some(held) = graph().drop_handle(price) {
            held.free(TestBackend);
        }
    }
}

#[test]
#[ignore]
fn bench_matrix_2x2() {
    print_candidate_header();
    for width in WIDTHS {
        run_parity_gate(width, false);
    }
    for width in WIDTHS {
        run_parity_gate(width, true);
    }
    run_diamond_256();
    run_deep_active_chain_512();
    run_multi_chain_matrix();
    for &depth in &[32_usize, 128, 512] {
        run_reverse_batch_chain(depth);
    }
    for &depth in &[32_usize, 128, 512] {
        run_stable_upstream_tail_change(depth);
    }
    run_stable_upstream_multi_dirty(512);
    run_dynamic_branch_toggle();
    run_single_write_100_memos();
    run_auto_batch_writes(1, 64);
    run_auto_batch_writes(100, 64);
    run_auto_batch_writes(100, 4_000);
    for &pct in &[1_usize, 5, 20, 40, 100] {
        run_market_ticker_tier(pct);
    }
    run_create_update_dispose_cycle();
}
