#![cfg(feature = "runtime")]
#![allow(clippy::expect_used, reason = "benchmark test harness")]

use std::hint::black_box;
use std::time::{Duration, Instant};

use impasto_javascript::runtime::{RuntimeBuilder, RuntimeLimits};
use rquickjs::CatchResultExt;

const WARMUP_ITERS: usize = 64;
const MEASURED_ROUNDS: usize = 100;

const BENCH_JS: &str = r#"
function benchArith(iters) {
  let x = 0x12345678 >>> 0;
  let sum = 0;
  for (let i = 0; i < iters; i++) {
    x = (Math.imul(x, 1664525) + 1013904223) >>> 0;
    sum += ((x & 1023) - 512) + (i & 7) * 0.25;
  }
  return sum + (x & 0xffff);
}

const ARRAY_LEN = 4096;
const FAST_TYPED = new Float64Array(ARRAY_LEN);
const FAST_JS_ARR = new Array(ARRAY_LEN);
for (let i = 0; i < ARRAY_LEN; i++) {
  FAST_TYPED[i] = (i & 63) * 0.5;
  FAST_JS_ARR[i] = (i * 7 + 3) & 255;
}

function benchArray(passes) {
  let total = 0;
  for (let p = 0; p < passes; p++) {
    let acc = 0;
    for (let i = 0; i < ARRAY_LEN; i++) {
      acc += FAST_TYPED[i] * 1.5 - (FAST_JS_ARR[i] & 15);
    }
    total += acc;
  }
  return total;
}

const PROP_OBJS = new Array(256);
for (let i = 0; i < 256; i++) {
  if ((i & 1) === 0) {
    PROP_OBJS[i] = { x: i, y: i * 2, w: 80 + (i & 15), h: 32 + (i & 7), tag: i & 3 };
  } else {
    PROP_OBJS[i] = { x: i, y: i * 2, w: 96 + (i & 15), h: 40 + (i & 7), extra: i + 1, tag: i & 3 };
  }
}

function benchProps(passes) {
  let total = 0;
  for (let p = 0; p < passes; p++) {
    for (let i = 0; i < 256; i++) {
      const o = PROP_OBJS[i];
      total += o.w * o.h + ((o.x ^ o.y) & 31) + o.tag;
    }
  }
  return total;
}

function makeStepper(bias) {
  return function step(a, b, idx) {
    return ((a * 3 + b * 7 + idx + bias) | 0) & 0xffff;
  };
}
const STEP_A = makeStepper(11);
const STEP_B = makeStepper(29);

function benchCalls(iters) {
  let a = 1;
  let b = 2;
  let sum = 0;
  for (let i = 0; i < iters; i++) {
    const next = (i & 1) === 0 ? STEP_A(a, b, i) : STEP_B(a, b, i);
    a = b;
    b = next;
    sum = (sum + next) | 0;
  }
  return sum;
}

const JSON_PAYLOAD = Array.from({ length: 200 }, (_, i) => ({
  id: i,
  title: "Row #" + i,
  active: (i & 1) === 0,
  score: i * 1.5,
}));

function benchJson(passes) {
  let sum = 0;
  for (let p = 0; p < passes; p++) {
    const encoded = JSON.stringify(JSON_PAYLOAD);
    const decoded = JSON.parse(encoded);
    for (let i = 0; i < decoded.length; i++) {
      sum += decoded[i].id + decoded[i].score;
    }
  }
  return sum;
}
"#;

fn expected_arith(iters: u32) -> f64 {
    let mut x: u32 = 0x1234_5678;
    let mut sum = 0.0_f64;
    for i in 0..iters {
        x = x.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        let term = f64::from((x & 1023) as i32 - 512) + f64::from(i & 7) * 0.25;
        sum += term;
    }
    sum + f64::from(x & 0xffff)
}

fn expected_array(passes: u32) -> f64 {
    let mut pass_sum = 0.0_f64;
    for i in 0..4096_u32 {
        let typed = f64::from(i & 63) * 0.5;
        let js_val = ((i * 7 + 3) & 255) & 15;
        pass_sum += typed * 1.5 - f64::from(js_val);
    }
    pass_sum * f64::from(passes)
}

fn expected_props(passes: u32) -> f64 {
    let mut pass_sum = 0.0_f64;
    for i in 0..256_u32 {
        let w = if i & 1 == 0 { 80 } else { 96 } + (i & 15);
        let h = if i & 1 == 0 { 32 } else { 40 } + (i & 7);
        let x = i;
        let y = i * 2;
        let tag = i & 3;
        pass_sum += f64::from(w * h + ((x ^ y) & 31) + tag);
    }
    pass_sum * f64::from(passes)
}

fn expected_calls(iters: i32) -> f64 {
    let mut a: i32 = 1;
    let mut b: i32 = 2;
    let mut sum: i32 = 0;
    for i in 0..iters {
        let bias = if i & 1 == 0 { 11 } else { 29 };
        let next = (a
            .wrapping_mul(3)
            .wrapping_add(b.wrapping_mul(7))
            .wrapping_add(i)
            .wrapping_add(bias))
            & 0xffff;
        a = b;
        b = next;
        sum = sum.wrapping_add(next);
    }
    f64::from(sum)
}

fn expected_json(passes: u32) -> f64 {
    let mut one_pass = 0.0_f64;
    for i in 0..200_u32 {
        one_pass += f64::from(i) + f64::from(i) * 1.5;
    }
    one_pass * f64::from(passes)
}

fn percentile_ns(sorted: &[Duration], p_num: usize) -> u128 {
    let last = sorted.len().saturating_sub(1);
    let idx = (last * p_num + 50) / 100;
    sorted[idx.min(last)].as_nanos()
}

fn summarize(samples: &mut [Duration]) -> (u128, u128, u128, u128, u128, u128) {
    samples.sort_unstable();
    let min = samples[0].as_nanos();
    let p50 = percentile_ns(samples, 50);
    let med = samples[samples.len() / 2].as_nanos();
    let p95 = percentile_ns(samples, 95);
    let p99 = percentile_ns(samples, 99);
    let max = samples[samples.len() - 1].as_nanos();
    (min, p50, med, p95, p99, max)
}

#[test]
#[ignore]
fn bench_js_compute() {
    let mut runtime = RuntimeBuilder::new()
        .limits(RuntimeLimits {
            eval_budget_ms: 30_000,
            callback_budget_ms: 30_000,
            ..RuntimeLimits::default()
        })
        .build()
        .expect("runtime");
    runtime.eval_script(BENCH_JS, "bench.js").expect("eval");

    let cases: [(&str, &str, i32, f64); 5] = [
        ("arith_loop", "benchArith", 100_000, expected_arith(100_000)),
        ("array_transform", "benchArray", 20, expected_array(20)),
        ("prop_dispatch", "benchProps", 400, expected_props(400)),
        (
            "closure_calls",
            "benchCalls",
            50_000,
            expected_calls(50_000),
        ),
        ("json_roundtrip", "benchJson", 20, expected_json(20)),
    ];

    {
        let extension = runtime.extension();
        let _budget = extension.budget("bench_js_compute", 0);

        for (label, fn_name, arg, expected) in cases {
            let mut samples = Vec::with_capacity(MEASURED_ROUNDS);
            extension.with(|ctx| {
                let func: rquickjs::Function<'_> = ctx
                    .globals()
                    .get(fn_name)
                    .catch(&ctx)
                    .expect("lookup bench fn");

                for _ in 0..WARMUP_ITERS {
                    let res: f64 = func.call((arg,)).catch(&ctx).expect("warmup call");
                    assert!(
                        (res - expected).abs() < 1e-6,
                        "{label}: checksum mismatch {res} != {expected}"
                    );
                    black_box(res);
                }

                for _ in 0..MEASURED_ROUNDS {
                    let started = Instant::now();
                    let res: f64 = func.call((arg,)).catch(&ctx).expect("timed call");
                    let elapsed = started.elapsed();
                    assert!(
                        (res - expected).abs() < 1e-6,
                        "{label}: checksum mismatch {res} != {expected}"
                    );
                    black_box(res);
                    samples.push(elapsed);
                }
            });
            let (min_ns, p50_ns, med_ns, p95_ns, p99_ns, max_ns) = summarize(&mut samples);
            println!(
                "IMPASTO_BENCH_JSON {}",
                serde_json::json!({
                    "suite": "javascript",
                    "case": label,
                    "rounds": MEASURED_ROUNDS,
                    "warmup": WARMUP_ITERS,
                    "min_ns": min_ns,
                    "p50_ns": p50_ns,
                    "median_ns": med_ns,
                    "p95_ns": p95_ns,
                    "p99_ns": p99_ns,
                    "max_ns": max_ns,
                })
            );
        }
    }

    runtime.shutdown();
}

#[test]
#[ignore]
fn bench_reactive_bind_ab() {
    use impasto_javascript::runtime::extension::reactive as r;
    use impasto_javascript::runtime::kernel::{self, BorrowedAtom, GcAtom};
    use rquickjs::{Ctx, Function, Value};

    fn apply_owned<'js>(
        ctx: &Ctx<'js>,
        target: Value<'js>,
        name: GcAtom,
        getter: Value<'js>,
    ) -> rquickjs::Result<()> {
        let v: Value<'js> = Function::from_value(getter)?.call(())?;
        let _id = name.id();
        kernel::define_atom(ctx, &target, &name, &v)
    }

    fn apply_borrowed<'call, 'js>(
        ctx: &Ctx<'js>,
        target: Value<'js>,
        name: BorrowedAtom<'call, 'js>,
        getter: Value<'js>,
    ) -> rquickjs::Result<()> {
        let v: Value<'js> = Function::from_value(getter)?.call(())?;
        let _id = name.id();
        kernel::define_atom(ctx, &target, &name, &v)
    }

    const ROUNDS: usize = 15;
    const UPDATES: i32 = 10_000;

    let mut runtime = RuntimeBuilder::new()
        .limits(RuntimeLimits {
            eval_budget_ms: 30_000,
            callback_budget_ms: 30_000,
            ..RuntimeLimits::default()
        })
        .build()
        .expect("runtime");

    let mut owned_us = Vec::with_capacity(ROUNDS);
    let mut borrowed_us = Vec::with_capacity(ROUNDS);

    {
        let extension = runtime.extension();
        let _budget = extension.budget("bench_reactive_bind_ab", 0);
        extension.with(|ctx| {
            let api = r::install(&ctx).expect("install reactive api");
            ctx.globals().set("N", api).expect("set N");
            r::set_flush_mode(&ctx, r::FlushMode::HostScheduled).expect("host scheduled");
            ctx.eval::<(), _>(
                r#"
                globalThis.sOwned = N.signal(0);
                globalThis.sBorrowed = N.signal(0);
                globalThis.tOwned = {};
                globalThis.tBorrowed = {};
                globalThis.runOwned = (n) => {
                    for (let i = 1; i <= n; i++) N.flush(() => globalThis.sOwned.set(i));
                    return globalThis.tOwned.prop;
                };
                globalThis.runBorrowed = (n) => {
                    for (let i = 1; i <= n; i++) N.flush(() => globalThis.sBorrowed.set(i));
                    return globalThis.tBorrowed.prop;
                };
                "#,
            )
            .expect("setup signals");

            let t_owned: Value = ctx.globals().get("tOwned").expect("tOwned");
            let t_borrowed: Value = ctx.globals().get("tBorrowed").expect("tBorrowed");
            let g_owned: Value = ctx.eval("(() => globalThis.sOwned())").expect("g_owned");
            let g_borrowed: Value = ctx
                .eval("(() => globalThis.sBorrowed())")
                .expect("g_borrowed");
            let atom = GcAtom::new(&ctx, "prop").expect("atom");

            let (o1, r1) = r::with_root(&ctx, || {
                r::bind(&ctx, &t_owned, &atom, &g_owned, apply_owned)
            })
            .expect("root owned");
            r1.expect("bind owned");
            let (o2, r2) = r::with_root(&ctx, || {
                r::bind_borrowed(&ctx, &t_borrowed, &atom, &g_borrowed, apply_borrowed)
            })
            .expect("root borrowed");
            r2.expect("bind borrowed");

            let run_owned: Function = ctx.globals().get("runOwned").expect("runOwned");
            let run_borrowed: Function = ctx.globals().get("runBorrowed").expect("runBorrowed");

            // Warmup both paths.
            for _ in 0..3 {
                black_box(run_owned.call::<_, i32>((1000,)).expect("warm owned"));
                black_box(run_borrowed.call::<_, i32>((1000,)).expect("warm borrowed"));
            }

            // Interleaved AB / BA rounds.
            for round in 0..ROUNDS {
                if round % 2 == 0 {
                    let t0 = Instant::now();
                    black_box(run_owned.call::<_, i32>((UPDATES,)).expect("owned"));
                    owned_us.push(t0.elapsed().as_secs_f64() * 1e6);

                    let t1 = Instant::now();
                    black_box(run_borrowed.call::<_, i32>((UPDATES,)).expect("borrowed"));
                    borrowed_us.push(t1.elapsed().as_secs_f64() * 1e6);
                } else {
                    let t1 = Instant::now();
                    black_box(run_borrowed.call::<_, i32>((UPDATES,)).expect("borrowed"));
                    borrowed_us.push(t1.elapsed().as_secs_f64() * 1e6);

                    let t0 = Instant::now();
                    black_box(run_owned.call::<_, i32>((UPDATES,)).expect("owned"));
                    owned_us.push(t0.elapsed().as_secs_f64() * 1e6);
                }
            }

            if let Some(o1) = o1 {
                r::dispose_owner(&ctx, o1).expect("dispose o1");
            }
            if let Some(o2) = o2 {
                r::dispose_owner(&ctx, o2).expect("dispose o2");
            }
        });
    }
    runtime.shutdown();

    owned_us.sort_by(f64::total_cmp);
    borrowed_us.sort_by(f64::total_cmp);
    let pct = |xs: &[f64], p_num: usize| -> f64 {
        let idx = (xs.len().saturating_sub(1) * p_num) / 100;
        xs[idx.min(xs.len() - 1)]
    };
    let o_p50 = pct(&owned_us, 50);
    let o_p99 = pct(&owned_us, 99);
    let b_p50 = pct(&borrowed_us, 50);
    let b_p99 = pct(&borrowed_us, 99);
    let p50_delta_pct = (b_p50 - o_p50) / o_p50 * 100.0;
    let p99_delta_pct = (b_p99 - o_p99) / o_p99 * 100.0;
    println!(
        "REACTIVE_BIND_AB rounds={ROUNDS} updates={UPDATES} owned_p50_us={o_p50:.2} owned_p99_us={o_p99:.2} borrowed_p50_us={b_p50:.2} borrowed_p99_us={b_p99:.2} p50_delta_pct={p50_delta_pct:+.2}% p99_delta_pct={p99_delta_pct:+.2}%"
    );
}
