#![cfg(feature = "runtime")]
#![allow(clippy::expect_used, reason = "benchmark test harness")]

use std::hint::black_box;
use std::time::{Duration, Instant};

use javascript::runtime::{RuntimeBuilder, RuntimeLimits};
use rquickjs::CatchResultExt;

const WARMUP_ITERS: usize = 64;
const MEASURED_ROUNDS: usize = 9;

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

fn summarize(samples: &mut [Duration]) -> (u128, u128, u128) {
    samples.sort_unstable();
    let min = samples[0].as_nanos();
    let med = samples[samples.len() / 2].as_nanos();
    let max = samples[samples.len() - 1].as_nanos();
    (min, med, max)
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
            let (min_ns, med_ns, max_ns) = summarize(&mut samples);
            println!(
                "IMPASTO_BENCH_JSON {}",
                serde_json::json!({
                    "suite": "javascript",
                    "case": label,
                    "rounds": MEASURED_ROUNDS,
                    "warmup": WARMUP_ITERS,
                    "min_ns": min_ns,
                    "median_ns": med_ns,
                    "max_ns": max_ns,
                })
            );
        }
    }

    if let Some(entries) = runtime.extension().jit_entries() {
        println!(
            "JIT entries: {} native, {} tier 2",
            entries.native, entries.tier2
        );
    }
    runtime.shutdown();
}
