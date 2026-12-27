use std::hint::black_box;
use std::rc::Rc;
use std::time::{Duration, Instant};

use impasto_engine::style::geometry::size_pt;
use impasto_engine::style::tailwind::{self, ClassEnvironment, Context, Theme, position, state};
use impasto_engine::style::{
    ResolveContext, ResolveInput, ResolvedStyleCache, Style, StylePatch, StyleValue,
};

fn fmt_dur(d: Duration) -> String {
    let ns = d.as_secs_f64() * 1e9;
    if ns >= 1e6 {
        format!("{:.2}ms", ns / 1e6)
    } else if ns >= 1e3 {
        format!("{:.2}µs", ns / 1e3)
    } else {
        format!("{ns:.1}ns")
    }
}

fn summarize(samples: &mut [Duration]) -> (Duration, Duration) {
    samples.sort_unstable();
    (samples[0], samples[samples.len() / 2])
}

#[test]
#[ignore]
fn bench_tailwind_class_mount() {
    let theme = Theme::default();
    let utility_sets = [
        "flex-row items-center justify-center rounded-xl px-4 py-3 bg-neutral-900 active:bg-neutral-950 text-neutral-50 dark:bg-neutral-50 dark:text-neutral-900 disabled:opacity-50",
        "w-2 h-2 bg-red-500 odd:bg-blue-500 first:rounded-tl-md last:rounded-br-md",
        "flex-1 p-4 gap-3 rounded-2xl border border-neutral-200 bg-white shadow-sm hover:bg-neutral-50",
        "text-sm font-semibold text-neutral-700 dark:text-neutral-200",
    ];
    let parsed: Vec<_> = utility_sets
        .iter()
        .map(|src| Rc::new(tailwind::parse(&theme, src)))
        .collect();
    let preset = Rc::new(Style::default().layout);
    let cx = ResolveContext {
        classes: Context {
            env: ClassEnvironment::default(),
            window: size_pt(1280.0, 800.0),
            rtl: false,
            states: state::HOVERED,
            position: position::ODD,
            group: &|_| 0,
            container_width: None,
        },
        data: &tailwind::no_data,
        inherited_color: None,
        ch: tailwind::DEFAULT_CH,
        safe_area: [0.0; 4],
        titlebar_area: [0.0; 4],
        keyboard_height: 0.0,
    };

    let mut parse_samples = Vec::with_capacity(9);
    let mut cold_samples = Vec::with_capacity(9);
    let mut warm_samples = Vec::with_capacity(9);

    for round in 0..9 {
        let p_start = Instant::now();
        for _ in 0..250 {
            for src in utility_sets {
                black_box(tailwind::parse(&theme, src));
            }
        }
        let p_per_item = p_start.elapsed() / 1000;

        let mut cold_cache = ResolvedStyleCache::default();
        let c_start = Instant::now();
        for list in &parsed {
            let input = ResolveInput {
                preset: &preset,
                preset_tag: 0,
                classes: Some(list),
                theme: &theme,
                theme_rev: 1,
                patches: &[],
                spacing: None,
                bypass_cache: false,
            };
            black_box(cold_cache.resolve(input, &cx));
        }
        let c_took = c_start.elapsed() / u32::try_from(parsed.len()).unwrap_or(1);

        let w_start = Instant::now();
        for _ in 0..250 {
            for list in &parsed {
                let input = ResolveInput {
                    preset: &preset,
                    preset_tag: 0,
                    classes: Some(list),
                    theme: &theme,
                    theme_rev: 1,
                    patches: &[],
                    spacing: None,
                    bypass_cache: false,
                };
                black_box(cold_cache.resolve(input, &cx));
            }
        }
        let w_per_item = w_start.elapsed() / 1000;

        if round > 0 {
            parse_samples.push(p_per_item);
            cold_samples.push(c_took);
            warm_samples.push(w_per_item);
        }
    }

    for (label, samples) in [
        ("tailwind_parse", &mut parse_samples),
        ("resolve_cold", &mut cold_samples),
        ("resolve_warm", &mut warm_samples),
    ] {
        let (min, med) = summarize(samples);
        println!("  {label}: min {}, median {}", fmt_dur(min), fmt_dur(med));
    }
}

#[test]
#[ignore]
fn bench_gradient_parse() {
    let inputs = [
        "linear-gradient(135deg, #2563eb 0%, #38bdf8 50%, #22c55e 100%)",
        "radial-gradient(closest-side at 35% 40%, #f59e0b 0%, rgba(245, 158, 11, 0) 100%)",
        "repeating-radial-gradient(circle at center, #ef4444 0px, #3b82f6 12px)",
        "conic-gradient(from 45deg at 50% 50%, #10b981, #06b6d4, #6366f1, #10b981)",
    ];
    let mut samples = Vec::with_capacity(9);
    for round in 0..9 {
        let start = Instant::now();
        for _ in 0..250 {
            for spec in inputs {
                let patch = StylePatch::parse([("backgroundImage", StyleValue::Str(spec))])
                    .expect("valid gradient");
                black_box(patch);
            }
        }
        let per_call = start.elapsed() / 1000;
        if round > 0 {
            samples.push(per_call);
        }
    }
    samples.sort_unstable();
    println!(
        "  gradient_parse: min {}, median {}",
        fmt_dur(samples[0]),
        fmt_dur(samples[samples.len() / 2])
    );
}
