//! Seeded deterministic property tests for engine numerical and layout invariants.
//!
//! Uses a zero-dependency deterministic PRNG so `Cargo.lock` stays untouched and
//! failures reproduce identically on every machine and CI run.

#![allow(
    clippy::cast_possible_truncation,
    clippy::cast_precision_loss,
    clippy::expect_used,
    clippy::unwrap_used,
    reason = "property test harness"
)]

use impasto_engine::motion::{DecaySimulation, RestThreshold, Simulation, Spring};
use impasto_engine::text::MonoShaper;
use impasto_engine::tree::Tree;
use impasto_engine::tree::list::PrefixHeights;

#[derive(Clone, Debug)]
struct SeededRng {
    state: u64,
}

impl SeededRng {
    const fn new(seed: u64) -> Self {
        Self {
            state: if seed == 0 {
                0x9E37_79B9_7F4A_7C15
            } else {
                seed
            },
        }
    }

    fn next_u64(&mut self) -> u64 {
        let mut x = self.state;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.state = x;
        x
    }

    fn gen_range(&mut self, upper: usize) -> usize {
        if upper == 0 {
            return 0;
        }
        usize::try_from(self.next_u64() % u64::try_from(upper).unwrap_or(1)).unwrap_or(0)
    }

    fn gen_bool(&mut self) -> bool {
        (self.next_u64() & 1) == 1
    }

    fn gen_unit_f32(&mut self) -> f32 {
        ((self.next_u64() >> 40) as f32) / ((1u64 << 24) as f32)
    }

    /// Generates finite, zero, negative, subnormal, extreme, NaN, and ±infinity values.
    fn gen_adversarial_f32(&mut self) -> f32 {
        match self.gen_range(16) {
            0 => f32::NAN,
            1 => f32::INFINITY,
            2 => f32::NEG_INFINITY,
            3 => 0.0,
            4 => -0.0,
            5 => -1.0 - self.gen_unit_f32() * 500.0,
            6 => 1e-6 * self.gen_unit_f32(),
            7 => 1e6 + self.gen_unit_f32() * 1e6,
            8 => f32::MAX * 0.5,
            9 => f32::MIN_POSITIVE,
            _ => (self.gen_unit_f32() * 2000.0) - 400.0,
        }
    }

    /// Generates non-negative finite heights mixed with invalid values.
    fn gen_height_f32(&mut self) -> f32 {
        match self.gen_range(12) {
            0 => f32::NAN,
            1 => f32::INFINITY,
            2 => f32::NEG_INFINITY,
            3 => -1.0 - self.gen_unit_f32() * 200.0,
            4 => 0.0,
            5 => 1e-3,
            6 => 1e5,
            _ => self.gen_unit_f32() * 300.0,
        }
    }
}

fn sanitize_model_height(v: f32) -> f32 {
    if v.is_finite() && v >= 0.0 { v } else { 0.0 }
}

fn assert_prefix_matches_model(prefix: &PrefixHeights, model: &[f32], case_id: usize) {
    assert_eq!(prefix.len(), model.len(), "case {case_id}: length mismatch");

    let mut running = 0.0_f64;
    let mut prev_start = 0.0_f32;
    for (idx, &expected_h) in model.iter().enumerate() {
        let actual_h = prefix.height_at(idx);
        assert!(
            actual_h.is_finite() && actual_h >= 0.0,
            "case {case_id} idx {idx}: non-finite or negative height {actual_h}"
        );
        assert!(
            (actual_h - expected_h).abs() <= 1e-3 * expected_h.abs().max(1.0),
            "case {case_id} idx {idx}: height_at={actual_h} != expected={expected_h}"
        );

        let start = prefix.item_start(idx);
        assert!(
            start.is_finite() && start >= prev_start,
            "case {case_id} idx {idx}: item_start={start} broke monotonicity (prev={prev_start})"
        );
        let expected_start = running as f32;
        assert!(
            (start - expected_start).abs() <= 1e-2 * expected_start.abs().max(1.0),
            "case {case_id} idx {idx}: item_start={start} != model={expected_start}"
        );
        prev_start = start;
        running += f64::from(expected_h);
    }

    let total = prefix.total();
    let expected_total = running as f32;
    assert!(
        total.is_finite() && total >= 0.0,
        "case {case_id}: total={total} must be finite and non-negative"
    );
    assert!(
        (total - expected_total).abs() <= 1e-2 * expected_total.abs().max(1.0),
        "case {case_id}: total={total} != model={expected_total}"
    );
    assert_eq!(
        prefix.item_start(model.len()),
        total,
        "case {case_id}: item_start(len) != total"
    );

    // Query monotonicity and safety on adversarial targets.
    let targets = [
        f32::NAN,
        f32::NEG_INFINITY,
        -50.0,
        0.0,
        total * 0.25,
        total * 0.5,
        total * 0.75,
        total,
        total + 100.0,
        f32::INFINITY,
    ];
    for target in targets {
        let idx = prefix.find_index(target);
        assert!(
            idx <= model.len(),
            "case {case_id}: find_index({target}) = {idx} > len {}",
            model.len()
        );
    }
    let finite_targets = [
        -10.0_f32,
        0.0,
        total * 0.2,
        total * 0.6,
        total,
        total + 10.0,
    ];
    let mut last_idx = 0;
    for target in finite_targets {
        let idx = prefix.find_index(target);
        assert!(
            idx >= last_idx,
            "case {case_id}: find_index non-monotonic at target={target}: {idx} < {last_idx}"
        );
        last_idx = idx;
    }
}

#[test]
fn prop_nan_inf_prefix_heights_and_layout_invariants() {
    let mut rng = SeededRng::new(0xE176_14E5_2026_0001);

    // Part A: 300 randomized PrefixHeights mutation sequences with NaN/±inf/negative injections.
    for case_id in 0..300 {
        let len = rng.gen_range(40);
        let mut prefix = PrefixHeights::default();
        let mut model: Vec<f32>;

        match rng.gen_range(3) {
            0 => {
                let raw: Vec<f32> = (0..len).map(|_| rng.gen_height_f32()).collect();
                prefix.rebuild(&raw);
                model = raw.into_iter().map(sanitize_model_height).collect();
            }
            1 => {
                let est = rng.gen_height_f32();
                let gap = rng.gen_height_f32();
                prefix.reset_estimate_with_gap(len, est, gap);
                let safe_est = sanitize_model_height(est);
                let safe_gap = sanitize_model_height(gap).min(safe_est);
                model = vec![safe_est; len];
                if let Some(last) = model.last_mut() {
                    *last = (*last - safe_gap).max(0.0);
                }
            }
            _ => {
                let est = rng.gen_height_f32();
                let safe_est = sanitize_model_height(est);
                let override_count = rng.gen_range(16);
                let overrides: Vec<(usize, f32)> = (0..override_count)
                    .map(|_| (rng.gen_range(len.saturating_add(4)), rng.gen_height_f32()))
                    .collect();
                prefix.rebuild_estimated(len, est, overrides.iter().copied());
                model = vec![safe_est; len];
                for (idx, h) in overrides {
                    if idx < len {
                        model[idx] = sanitize_model_height(h);
                    }
                }
            }
        }

        assert_prefix_matches_model(&prefix, &model, case_id);

        let ops = 10 + rng.gen_range(30);
        for _ in 0..ops {
            let idx = rng.gen_range(len.saturating_add(3));
            let val = rng.gen_height_f32();
            if rng.gen_bool() {
                let ok = prefix.set(idx, val);
                let valid = idx < len && val.is_finite() && val >= 0.0;
                assert_eq!(
                    ok, valid,
                    "case {case_id}: set({idx}, {val}) return mismatch"
                );
                if valid {
                    model[idx] = val;
                }
            } else {
                let ok = prefix.add(idx, val);
                if idx < len && val.is_finite() {
                    let next = (model[idx] + val).max(0.0);
                    let valid_next = next.is_finite();
                    assert_eq!(ok, valid_next, "case {case_id}: add({idx}, {val}) mismatch");
                    if valid_next {
                        model[idx] = next;
                    }
                } else {
                    assert!(!ok, "case {case_id}: add({idx}, {val}) must fail");
                }
            }
        }

        assert_prefix_matches_model(&prefix, &model, case_id);
    }

    // Part B: 80 randomized Tree layout + scroll + viewport invariants under adversarial floats.
    for case_id in 0..80 {
        let mut tree = Tree::new(MonoShaper::new());
        let vw = match rng.gen_range(5) {
            0 => f32::NAN,
            1 => f32::INFINITY,
            2 => -100.0,
            _ => 100.0 + rng.gen_unit_f32() * 900.0,
        };
        let vh = match rng.gen_range(5) {
            0 => f32::NAN,
            1 => f32::NEG_INFINITY,
            2 => 0.0,
            _ => 100.0 + rng.gen_unit_f32() * 900.0,
        };
        let _ = tree.set_viewport(0.0, 0.0, vw, vh);
        let gap = rng.gen_adversarial_f32();
        let root = match tree.column(gap) {
            Ok(id) => {
                assert!(
                    gap.is_finite() && gap >= 0.0,
                    "case {case_id}: column accepted invalid gap {gap}"
                );
                id
            }
            Err(_) => {
                assert!(
                    !gap.is_finite() || gap < 0.0,
                    "case {case_id}: column rejected valid gap {gap}"
                );
                tree.column(0.0).expect("valid fallback column")
            }
        };

        let child_count = 1 + rng.gen_range(10);
        let mut children = Vec::with_capacity(child_count);
        for _ in 0..child_count {
            let child = tree.sized(20.0, 20.0).expect("child");
            let w = rng.gen_adversarial_f32();
            let h = rng.gen_adversarial_f32();
            let _ = tree.set_size(child, w, h);
            tree.add_child(root, child).expect("add_child");
            children.push(child);
        }

        let _ = tree.layout();

        for &node in std::iter::once(&root).chain(children.iter()) {
            let Ok(rect) = tree.rect(node) else {
                continue;
            };
            assert!(
                rect.x.is_finite()
                    && rect.y.is_finite()
                    && rect.w.is_finite()
                    && rect.h.is_finite(),
                "case {case_id}: node {node:?} produced non-finite rect {rect:?}"
            );
            assert!(
                rect.w >= 0.0 && rect.h >= 0.0,
                "case {case_id}: node {node:?} produced negative dimensions {rect:?}"
            );
        }
    }
}

#[test]
fn prop_nan_inf_spring_and_decay_always_settle() {
    let mut rng = SeededRng::new(0x5A11_7E00_2026_0002);

    let sample_times = [
        f64::NAN,
        f64::NEG_INFINITY,
        -1_000.0,
        -0.0,
        0.0,
        1.0,
        16.666_7,
        250.0,
        5_000.0,
        Spring::MAX_DURATION_MS,
        Spring::MAX_DURATION_MS + 1.0,
        1e9,
        f64::INFINITY,
    ];

    // Part A: 500 randomized Spring instances (both `from_params` and `try_from_params`).
    for case_id in 0..500 {
        let x0 = rng.gen_adversarial_f32();
        let v0 = rng.gen_adversarial_f32();
        let target = rng.gen_adversarial_f32();
        let stiffness = rng.gen_adversarial_f32();
        let damping = rng.gen_adversarial_f32();
        let mass = rng.gen_adversarial_f32();
        let threshold = match rng.gen_range(5) {
            0 => RestThreshold::POINTS,
            1 => RestThreshold::UNIT,
            2 => RestThreshold::SCROLL,
            3 => RestThreshold {
                displacement: rng.gen_adversarial_f32(),
                velocity: rng.gen_adversarial_f32(),
            },
            _ => RestThreshold::ANGLE,
        };

        let spring = Spring::from_params(x0, v0, target, stiffness, damping, mass, threshold);
        for &t_ms in &sample_times {
            let x = spring.x(t_ms);
            let dx = spring.dx(t_ms);
            assert!(
                x.is_finite() && dx.is_finite(),
                "spring case {case_id} t={t_ms}: non-finite sample ({x}, {dx}) for {spring:?}"
            );
        }
        assert!(
            spring.done(Spring::MAX_DURATION_MS),
            "spring case {case_id}: must settle at MAX_DURATION_MS: {spring:?}"
        );
        assert!(
            spring.done(f64::NAN) && spring.done(f64::INFINITY),
            "spring case {case_id}: non-finite time must report done"
        );

        if let Ok(strict_spring) =
            Spring::try_from_params(x0, v0, target, stiffness, damping, mass, threshold)
        {
            for &t_ms in &sample_times {
                let x = strict_spring.x(t_ms);
                let dx = strict_spring.dx(t_ms);
                assert!(
                    x.is_finite() && dx.is_finite(),
                    "strict spring case {case_id} t={t_ms}: non-finite sample ({x}, {dx})"
                );
            }
            assert!(
                strict_spring.done(Spring::MAX_DURATION_MS),
                "strict spring case {case_id}: must settle at MAX_DURATION_MS"
            );
        }
    }

    // Part B: 500 randomized DecaySimulation instances (clamped, unclamped, bouncing, adversarial).
    for case_id in 0..500 {
        let x0 = rng.gen_adversarial_f32();
        let v0 = rng.gen_adversarial_f32();
        let deceleration = match rng.gen_range(10) {
            0 => f64::NAN,
            1 => f64::INFINITY,
            2 => f64::NEG_INFINITY,
            3 => 0.0,
            4 => -0.5,
            5 => 1.0,
            6 => 1.5,
            7 => 0.99,
            8 => 0.998,
            _ => 0.5 + f64::from(rng.gen_unit_f32()) * 0.499,
        };
        let clamp = if rng.gen_bool() {
            let a = rng.gen_adversarial_f32();
            let b = rng.gen_adversarial_f32();
            Some([a, b])
        } else {
            None
        };
        let bounce = rng.gen_bool();
        let threshold = match rng.gen_range(4) {
            0 => RestThreshold::SCROLL,
            1 => RestThreshold::POINTS,
            2 => RestThreshold::UNIT,
            _ => RestThreshold {
                displacement: rng.gen_adversarial_f32(),
                velocity: rng.gen_adversarial_f32(),
            },
        };

        let decay = DecaySimulation::from_params(x0, v0, deceleration, clamp, bounce, threshold);
        for &t_ms in &sample_times {
            let (x, dx, _done) = decay.sample_all(t_ms);
            assert!(
                x.is_finite() && dx.is_finite(),
                "decay case {case_id} t={t_ms}: non-finite sample ({x}, {dx}) for {decay:?}"
            );
        }
        assert!(
            decay.done(f64::NAN) && decay.done(f64::INFINITY),
            "decay case {case_id}: non-finite time must report done"
        );
        // Any valid decay with deceleration in [0.5, 0.999] (tau <= ~1000 ms) plus optional
        // bounce spring (capped at Spring::MAX_DURATION_MS) must settle within 1e8 ms.
        assert!(
            decay.done(1e8),
            "decay case {case_id}: failed to settle by t=1e8 ms: {decay:?}, sample={:?}",
            decay.sample_all(1e8)
        );
    }
}
