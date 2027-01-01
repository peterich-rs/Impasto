#![allow(clippy::expect_used, reason = "benchmark test harness")]

use std::hint::black_box;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use impasto::session::{
    FrameOutput, FrameTime, ImmediateExec, IoEvent, Method, Metrics, Module, ModuleConfig,
    ModuleExports, ModuleRegistry, PluginResult, PluginValue, Session, Settle,
};
use impasto::ui::input::{Phase, PointerEvent};
use impasto::ui::scene::{Command, LayerId, LayerTree, ShapedParagraph};
use impasto::ui::text::MonoShaper;
use impasto_javascript::session::JsSession;

fn mono_text_of(shaped: &ShapedParagraph) -> Option<String> {
    if shaped.runs.iter().any(|run| run.face.0 != 0) {
        return None;
    }
    let units: Vec<u16> = shaped
        .runs
        .iter()
        .flat_map(|run| run.glyphs.iter().map(|glyph| glyph.id))
        .collect();
    String::from_utf16(&units).ok()
}

fn parse_f64(value: Option<&PluginValue>) -> f64 {
    match value {
        Some(PluginValue::F64(v)) => *v,
        _ => 0.0,
    }
}

fn bench_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/bench")
}

fn framework_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn silent_log() -> impasto_javascript::session::ConsoleLog {
    Box::new(|_level, _line| {})
}

fn bundle_bench(entry: &str) -> String {
    let root = bench_root();
    let framework = framework_root();
    let packages = framework.join("packages");
    let entries = [
        ("@impasto/glisse", "glisse/src/index.ts"),
        ("@impasto/linking", "linking/src/index.ts"),
        ("@impasto/linking/native", "linking/src/native.stub.ts"),
    ]
    .into_iter()
    .map(|(spec, rel)| (spec.to_owned(), packages.join(rel)))
    .collect();
    let plugins = impasto_javascript::bundler::PluginManifest::new(
        "macos".to_owned(),
        entries,
        Default::default(),
        Vec::new(),
    );
    impasto_javascript::bundler::bundle(impasto_javascript::bundler::BundleOptions {
        entry: root.join(entry),
        root,
        framework,
        plugins: Some(plugins),
        ..Default::default()
    })
    .expect("bundle benchmark entry")
    .code
}

fn compile_inline(source: &str) -> String {
    impasto_javascript::bundler::compile_module(Path::new("bench-inline.tsx"), source)
        .expect("compile inline TSX")
        .code
}

fn pump_first(session: &mut dyn Session) -> FrameOutput {
    let mut output = session.frame(FrameTime::at(0.0));
    for step in 1..=16 {
        if output.layers.is_some() {
            break;
        }
        output = session.frame(FrameTime::at(f64::from(step) * 16.0));
    }
    output
}

fn find_text_spot(frame: &FrameOutput, needle: &str) -> Option<(f32, f32)> {
    let tree: &LayerTree = frame.layers.as_deref()?;
    fn walk(tree: &LayerTree, id: LayerId, tx: f32, ty: f32, needle: &str) -> Option<(f32, f32)> {
        let layer = tree.layers.get(id.0 as usize)?;
        let (mut next_x, mut next_y) = (tx, ty);
        match layer.kind {
            impasto::ui::scene::LayerKind::Offset { x, y } => {
                next_x += x;
                next_y += y;
            }
            impasto::ui::scene::LayerKind::Transform {
                translate_x,
                translate_y,
                ..
            } => {
                next_x += translate_x;
                next_y += translate_y;
            }
            impasto::ui::scene::LayerKind::Picture { picture } => {
                if let Some(picture) = tree.picture(picture) {
                    let ox = next_x + picture.origin.0;
                    let oy = next_y + picture.origin.1;
                    for command in picture.commands().iter() {
                        if let Command::Text {
                            shaped: Some(shaped),
                            x,
                            y,
                            ..
                        } = command
                            && mono_text_of(shaped).as_deref() == Some(needle)
                        {
                            return Some((*x + ox + 2.0, *y + oy + 2.0));
                        }
                    }
                }
            }
            _ => {}
        }
        let mut child = layer.first_child;
        while let Some(child_id) = child {
            if let Some(spot) = walk(tree, child_id, next_x, next_y, needle) {
                return Some(spot);
            }
            child = tree
                .layers
                .get(child_id.0 as usize)
                .and_then(|node| node.next);
        }
        None
    }
    let mut id = Some(tree.root);
    while let Some(current) = id {
        if let Some(spot) = walk(tree, current, 0.0, 0.0, needle) {
            return Some(spot);
        }
        id = tree
            .layers
            .get(current.0 as usize)
            .and_then(|node| node.next);
    }
    None
}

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
    let min = samples[0];
    let median = samples[samples.len() / 2];
    (min, median)
}

#[test]
#[ignore]
fn bench_components() {
    let app_code = bundle_bench("src/main.tsx");
    let mut app_mount = Vec::with_capacity(9);
    let mut inbox_scroll = Vec::with_capacity(20);
    let mut inbox_driver = Vec::with_capacity(20);

    for round in 0..9 {
        let start = Instant::now();
        let mut session =
            JsSession::open(&app_code, "main.js", MonoShaper::default(), silent_log())
                .expect("open unified bench app");
        session.metrics(&Metrics::new(1220.0, 920.0, 1.0));
        let first = pump_first(&mut session);
        let took = start.elapsed();
        if round > 0 {
            app_mount.push(took);
        }

        if round == 0 {
            if let Some((lx, ly)) = find_text_spot(&first, "List") {
                session.pointer(PointerEvent::new(Phase::Down, lx, ly, 16.0));
                session.pointer(PointerEvent::new(Phase::Up, lx, ly, 16.0));
                let _ = session.frame(FrameTime::at(16.0));
                let _ = session.frame(FrameTime::at(32.0));
            }
            for step in 0..25u32 {
                let t = f64::from(step + 3) * 16.0;
                let s = Instant::now();
                session.pointer(PointerEvent::wheel(400.0, 520.0, t, 0.0, 128.0));
                let out = session.frame(FrameTime::at(t));
                black_box(&out);
                let elapsed = s.elapsed();
                if step >= 5 {
                    inbox_scroll.push(elapsed);
                    if let Some(phases) = out.phases {
                        inbox_driver.push(Duration::from_secs_f64(phases.driver_ms / 1000.0));
                    }
                }
            }
        }
    }
    let (am_min, am_med) = summarize(&mut app_mount);
    let (rs_min, rs_med) = summarize(&mut inbox_scroll);
    println!("BenchApp (src/main.tsx)");
    println!(
        "  mount: min {}, median {}",
        fmt_dur(am_min),
        fmt_dur(am_med)
    );
    println!(
        "  inbox_scroll_rebind: min {}, median {}",
        fmt_dur(rs_min),
        fmt_dur(rs_med)
    );
    if !inbox_driver.is_empty() {
        let (rd_min, rd_med) = summarize(&mut inbox_driver);
        println!(
            "  list_driver_phase: min {}, median {}",
            fmt_dur(rd_min),
            fmt_dur(rd_med)
        );
    }
}

#[test]
#[ignore]
fn bench_cold_start_bytecode() {
    let mut empty_vm = Vec::with_capacity(8);
    for round in 0..9 {
        let start = Instant::now();
        let session = JsSession::open("", "empty.js", MonoShaper::default(), silent_log())
            .expect("open empty session");
        let took = start.elapsed();
        black_box(&session);
        if round > 0 {
            empty_vm.push(took);
        }
    }
    let (ev_min, ev_med) = summarize(&mut empty_vm);
    println!(
        "empty_vm_boot: min {}, median {}",
        fmt_dur(ev_min),
        fmt_dur(ev_med)
    );

    for (label, entry, name) in [("BenchApp.tsx", "src/main.tsx", "main.js")] {
        let code = bundle_bench(entry);
        let compiled =
            impasto_javascript::session::compile(&code, name, true).expect("compile bytecode");
        let mut open_times = Vec::with_capacity(8);
        let mut first_frame_times = Vec::with_capacity(8);
        let mut total_times = Vec::with_capacity(8);

        for round in 0..9 {
            let start = Instant::now();
            let mut session = impasto_javascript::session::open_compiled(
                &compiled,
                name,
                MonoShaper::default(),
                silent_log(),
                ModuleConfig::disconnected(),
            )
            .expect("open compiled");
            let opened = start.elapsed();
            session.metrics(&Metrics::new(800.0, 600.0, 1.0));
            let frame = pump_first(session.as_mut());
            let total = start.elapsed();
            black_box(&frame);
            if round > 0 {
                open_times.push(opened);
                first_frame_times.push(total.saturating_sub(opened));
                total_times.push(total);
            }
        }
        let (o_min, o_med) = summarize(&mut open_times);
        let (f_min, f_med) = summarize(&mut first_frame_times);
        let (t_min, t_med) = summarize(&mut total_times);
        println!("{label} (bytecode):");
        println!(
            "  bytecode_open: min {}, median {}",
            fmt_dur(o_min),
            fmt_dur(o_med)
        );
        println!(
            "  bytecode_first_frame: min {}, median {}",
            fmt_dur(f_min),
            fmt_dur(f_med)
        );
        println!(
            "  bytecode_total: min {}, median {}",
            fmt_dur(t_min),
            fmt_dur(t_med)
        );
    }
}

#[test]
#[ignore]
fn bench_positional_mount() {
    let map_code = compile_inline(
        r#"
        import { View, mount } from "impasto";
        const items = Array.from({ length: 1000 }, (_, i) => i);
        mount(() => (
          <View class="flex-1 flex-row flex-wrap content-start">
            {items.map(() => <View class="w-2 h-2 bg-red-500 odd:bg-blue-500" />)}
          </View>
        ));
        "#,
    );
    let each_code = compile_inline(
        r#"
        import { View, mount } from "impasto";
        const items = Array.from({ length: 1000 }, (_, i) => i);
        mount(() => (
          <View class="flex-1 flex-row flex-wrap content-start">
            <Each of={items}>{() => <View class="w-2 h-2 bg-red-500 odd:bg-blue-500" />}</Each>
          </View>
        ));
        "#,
    );

    println!("PositionalClasses.tsx");
    for (label, code) in [("mount_map", &map_code), ("mount_each", &each_code)] {
        let mut samples = Vec::with_capacity(9);
        for round in 0..9 {
            let start = Instant::now();
            let mut session =
                JsSession::open(code, "positional.js", MonoShaper::default(), silent_log())
                    .expect("open positional");
            session.metrics(&Metrics::new(800.0, 600.0, 1.0));
            let first = pump_first(&mut session);
            black_box(&first);
            let elapsed = start.elapsed();
            if round > 0 {
                samples.push(elapsed);
            }
        }
        let (min, med) = summarize(&mut samples);
        println!("  {label}: min {}, median {}", fmt_dur(min), fmt_dur(med));
    }
}

type PendingPlugins = Arc<Mutex<Vec<(u64, PluginResult)>>>;

fn echo_config() -> (ModuleConfig, PendingPlugins) {
    let pending: PendingPlugins = Arc::new(Mutex::new(Vec::new()));
    let settle_pending = Arc::clone(&pending);
    let settle = Arc::new(move |token: u64| {
        let settle_pending = Arc::clone(&settle_pending);
        Settle::new(move |result| {
            settle_pending
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .push((token, result));
        })
    }) as Arc<dyn Fn(u64) -> Settle + Send + Sync>;

    let config = ModuleConfig {
        asset_reader: None,
        platform_view_capabilities: None,
        registry: Arc::new(ModuleRegistry::new(vec![Module {
            name: "BenchEcho",
            exports: ModuleExports::default(),
            specifier: "@impasto/bench-echo",
            methods: vec![
                Method::sync("add", |args| {
                    let a = parse_f64(args.first());
                    let b = parse_f64(args.get(1));
                    Ok(PluginValue::F64(a + b))
                }),
                Method::promise("addAsync", |args, settle, exec| {
                    let a = parse_f64(args.first());
                    let b = parse_f64(args.get(1));
                    exec.now(settle, PluginResult::Done(PluginValue::F64(a + b)));
                }),
            ],
        }])),
        exec: Arc::new(ImmediateExec),
        settle,
        post_delivery: None,
        transport_clock: None,
        script_execution: Default::default(),
    };
    (config, pending)
}

#[test]
#[ignore]
fn bench_calls() {
    use std::cell::RefCell;
    use std::rc::Rc;

    fn run_click_bench(
        js_body: &str,
        rounds: usize,
        divisor: u32,
        config: ModuleConfig,
    ) -> (Duration, Duration) {
        let code = compile_inline(js_body);
        let mut session = JsSession::open_with(
            &code,
            "calls.js",
            MonoShaper::default(),
            silent_log(),
            config,
        )
        .expect("open calls");
        session.metrics(&Metrics::new(320.0, 240.0, 1.0));
        let _ = pump_first(&mut session);

        let mut samples = Vec::with_capacity(rounds);
        for round in 0..=rounds {
            let t = f64::from(u32::try_from(round).unwrap_or(1) + 1) * 16.0;
            session.pointer(PointerEvent::new(Phase::Down, 160.0, 120.0, t));
            let start = Instant::now();
            session.pointer(PointerEvent::new(Phase::Up, 160.0, 120.0, t + 1.0));
            let frame = session.frame(FrameTime::at(t + 2.0));
            black_box(&frame);
            let elapsed = start.elapsed() / divisor;
            if round > 0 {
                samples.push(elapsed);
            }
        }
        summarize(&mut samples)
    }

    let (js_config, _) = echo_config();
    let (js_min, js_med) = run_click_bench(
        r#"
        import { View, mount } from "impasto";
        const addJs = (a: number, b: number) => a + b;
        globalThis.__sink = 0;
        mount(() => <View style={{ width: 320, height: 240 }} onClick={() => {
          let sum = 0;
          for (let i = 0; i < 20000; i++) sum += addJs(i, 1);
          globalThis.__sink = sum;
        }} />);
        "#,
        8,
        20_000,
        js_config,
    );

    let (sync_config, _) = echo_config();
    let (sync_min, sync_med) = run_click_bench(
        r#"
        import { View, mount } from "impasto";
        import { add } from "@impasto/bench-echo";
        globalThis.__sink = 0;
        mount(() => <View style={{ width: 320, height: 240 }} onClick={() => {
          let sum = 0;
          for (let i = 0; i < 20000; i++) sum += add(i, 1);
          globalThis.__sink = sum;
        }} />);
        "#,
        8,
        20_000,
        sync_config,
    );

    let (sig_config, _) = echo_config();
    let (sig_min, sig_med) = run_click_bench(
        r#"
        import { Text, View, mount, signal } from "impasto";
        const value = signal(0);
        mount(() => (
          <View style={{ width: 320, height: 240 }} onClick={() => {
            for (let i = 0; i < 4000; i++) value.set(i);
          }}>
            <Text>{`v=${value()}`}</Text>
          </View>
        ));
        "#,
        8,
        4_000,
        sig_config,
    );

    let (floor_min, floor_med) = run_click_bench(
        r#"
        import { View, mount } from "impasto";
        mount(() => <View style={{ width: 320, height: 240 }} onClick={() => {}} />);
        "#,
        8,
        1,
        echo_config().0,
    );

    // Promise roundtrip through IoEvent::Plugin settlement.
    let async_code = compile_inline(
        r#"
        import { View, mount } from "impasto";
        import { addAsync } from "@impasto/bench-echo";
        mount(() => <View style={{ width: 320, height: 240 }} onClick={async () => {
          let sum = 0;
          for (let i = 0; i < 64; i++) sum += await addAsync(i, 1);
          console.log(`ASYNC_DONE:${sum}`);
        }} />);
        "#,
    );
    let (async_config, pending) = echo_config();
    let logged: Rc<RefCell<Option<String>>> = Rc::new(RefCell::new(None));
    let log_slot = Rc::clone(&logged);
    let mut async_session = JsSession::open_with(
        &async_code,
        "calls_async.js",
        MonoShaper::default(),
        Box::new(move |_, line| {
            if line.starts_with("ASYNC_DONE:") {
                *log_slot.borrow_mut() = Some(line.to_owned());
            }
        }),
        async_config,
    )
    .expect("open async calls");
    async_session.metrics(&Metrics::new(320.0, 240.0, 1.0));
    let _ = pump_first(&mut async_session);

    let mut async_samples = Vec::with_capacity(8);
    for round in 0..9u32 {
        *logged.borrow_mut() = None;
        let t = f64::from(round * 300 + 32);
        async_session.pointer(PointerEvent::new(Phase::Down, 160.0, 120.0, t));
        let start = Instant::now();
        async_session.pointer(PointerEvent::new(Phase::Up, 160.0, 120.0, t + 1.0));
        let mut step = 0u32;
        loop {
            let events: Vec<_> = pending
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .drain(..)
                .collect();
            if events.is_empty() {
                if logged.borrow().is_some() {
                    break;
                }
                step += 1;
                assert!(step < 256, "async batch did not settle within 256 frames");
                let _ = async_session.frame(FrameTime::at(t + 2.0 + f64::from(step) * 16.0));
                continue;
            }
            for (token, result) in events {
                async_session.io_event(IoEvent::Plugin { token, result });
            }
        }
        let elapsed = start.elapsed() / 64;
        if round > 0 {
            async_samples.push(elapsed);
        }
    }
    let (async_min, async_med) = summarize(&mut async_samples);

    println!(
        "  js_function: min {}, median {}",
        fmt_dur(js_min),
        fmt_dur(js_med)
    );
    println!(
        "  rust_sync_method: min {}, median {}",
        fmt_dur(sync_min),
        fmt_dur(sync_med)
    );
    println!(
        "  rust_promise_roundtrip: min {}, median {}",
        fmt_dur(async_min),
        fmt_dur(async_med)
    );
    println!(
        "  signal_set: min {}, median {}",
        fmt_dur(sig_min),
        fmt_dur(sig_med)
    );
    println!(
        "  click_frame_floor: min {}, median {}",
        fmt_dur(floor_min),
        fmt_dur(floor_med)
    );
}

fn summarize_percentiles(
    samples: &mut [Duration],
) -> (Duration, Duration, Duration, Duration, Duration) {
    samples.sort_unstable();
    let n = samples.len();
    let pct = |p: usize| samples[(p * (n - 1)) / 100];
    (samples[0], pct(50), pct(95), pct(99), samples[n - 1])
}

#[test]
#[ignore]
fn bench_list_scroll() {
    let app_code = bundle_bench("src/main.tsx");
    let mut hot = Vec::with_capacity(160);
    let mut evicted = Vec::with_capacity(160);
    let mut evict_buf = vec![1u8; 32 * 1024 * 1024];

    for (evict, out) in [(false, &mut hot), (true, &mut evicted)] {
        let mut session =
            JsSession::open(&app_code, "main.js", MonoShaper::default(), silent_log())
                .expect("open unified bench app");
        session.metrics(&Metrics::new(390.0, 844.0, 2.0));
        let first = pump_first(&mut session);
        if let Some((lx, ly)) = find_text_spot(&first, "List") {
            session.pointer(PointerEvent::new(Phase::Down, lx, ly, 16.0));
            session.pointer(PointerEvent::new(Phase::Up, lx, ly, 16.0));
            let _ = session.frame(FrameTime::at(16.0));
            let _ = session.frame(FrameTime::at(32.0));
        }

        for step in 0..164u32 {
            if evict {
                for chunk in evict_buf.chunks_mut(64) {
                    chunk[0] = chunk[0].wrapping_add(1);
                }
                black_box(&evict_buf[0]);
            }
            let t = f64::from(step + 3) * 16.0;
            let start = Instant::now();
            session.pointer(PointerEvent::wheel(195.0, 520.0, t, 0.0, 96.0));
            let frame = session.frame(FrameTime::at(t));
            black_box(&frame);
            let elapsed = start.elapsed();
            if step >= 4 {
                out.push(elapsed);
            }
        }
    }

    let (h_min, h_p50, h_p95, h_p99, h_max) = summarize_percentiles(&mut hot);
    let (e_min, e_p50, e_p95, e_p99, e_max) = summarize_percentiles(&mut evicted);
    println!("BenchApp Inbox List (160 samples)");
    println!(
        "  hot_scroll_frame: min {}, p50 {}, p95 {}, p99 {}, max {}",
        fmt_dur(h_min),
        fmt_dur(h_p50),
        fmt_dur(h_p95),
        fmt_dur(h_p99),
        fmt_dur(h_max),
    );
    println!(
        "  evict_32m_scroll_frame: min {}, p50 {}, p95 {}, p99 {}, max {}",
        fmt_dur(e_min),
        fmt_dur(e_p50),
        fmt_dur(e_p95),
        fmt_dur(e_p99),
        fmt_dur(e_max),
    );
}

#[test]
#[ignore]
fn bench_list_scroll_8px() {
    let app_code = bundle_bench("src/main.tsx");
    let compiled =
        impasto_javascript::session::compile(&app_code, "main.js", true).expect("compile app");
    let mut session = impasto_javascript::session::open_compiled(
        &compiled,
        "main.js",
        MonoShaper::default(),
        silent_log(),
        ModuleConfig::disconnected(),
    )
    .expect("open app");
    session.metrics(&Metrics::new(390.0, 844.0, 2.0));
    let first = pump_first(session.as_mut());
    if let Some((lx, ly)) = find_text_spot(&first, "List") {
        session.pointer(PointerEvent::new(Phase::Down, lx, ly, 16.0));
        session.pointer(PointerEvent::new(Phase::Up, lx, ly, 16.0));
        let _ = session.frame(FrameTime::at(16.0));
        let _ = session.frame(FrameTime::at(32.0));
    }

    let mut all_frames = Vec::with_capacity(400);
    for step in 0..420u32 {
        let t = f64::from(step + 3) * 16.0;
        let start = Instant::now();
        session.pointer(PointerEvent::wheel(195.0, 520.0, t, 0.0, 8.0));
        let frame = session.frame(FrameTime::at(t));
        black_box(&frame);
        let elapsed = start.elapsed();
        if step >= 20 {
            all_frames.push(elapsed);
        }
    }
    all_frames.sort_unstable();
    let n = all_frames.len();
    println!(
        "BenchApp Inbox List (8px step, 390x844@2x, wheel+frame): min {}, p50 {}, p90 {}, max {}",
        fmt_dur(all_frames[0]),
        fmt_dur(all_frames[n / 2]),
        fmt_dur(all_frames[(n * 90) / 100]),
        fmt_dur(all_frames[n - 1]),
    );
}

fn env_u64(name: &str, default: u64) -> u64 {
    std::env::var(name)
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(default)
}

#[test]
#[ignore]
fn bench_gc_animation() {
    let rows = env_u64("IMPASTO_GC_BENCH_ROWS", 50_000);
    let frames = env_u64("IMPASTO_GC_BENCH_FRAMES", 240).max(10);
    let source = format!(
        r#"
        import {{ Text, mount, onFrame, requestFrame, signal }} from "impasto";

        const heap = [];
        for (let i = 0; i < {rows}; i++) {{
          heap.push({{ id: i, name: "row-" + i, price: i * 0.25, tags: [i % 7, i % 11] }});
        }}
        globalThis.__gcBenchHeap = heap;

        const tick = signal(0);
        const stop = onFrame(() => {{
          tick.set(tick() + 1);
          requestFrame();
        }});
        requestFrame();
        globalThis.__stopGcBench = stop;
        mount(() => <Text>{{`frame ${{tick()}}`}}</Text>);
        "#
    );
    let code = compile_inline(&source);
    let mut session = JsSession::open(&code, "gc_bench.js", MonoShaper::default(), silent_log())
        .expect("open gc bench");
    session.metrics(&Metrics::new(390.0, 844.0, 2.0));
    let _ = pump_first(&mut session);

    let mut frame_times = Vec::with_capacity(usize::try_from(frames).unwrap_or(240));
    let mut over_120hz = 0u64;
    let mut over_60hz = 0u64;

    for idx in 1..=frames {
        let t_ms = (idx as f64) * 16.67;
        let start = Instant::now();
        let output = session.frame(FrameTime::at(t_ms));
        black_box(&output);
        let took = start.elapsed();
        let took_ms = took.as_secs_f64() * 1000.0;
        if took_ms > 8.33 {
            over_120hz += 1;
        }
        if took_ms > 16.67 {
            over_60hz += 1;
        }
        frame_times.push(took);
    }

    frame_times.sort_unstable();
    let p50 = frame_times[frame_times.len() / 2];
    let p95 = frame_times[(frame_times.len() * 95) / 100];
    let max = frame_times[frame_times.len() - 1];
    println!(
        "gc_animation ({rows} rows, {frames} frames): p50 {}, p95 {}, max {}, >8.33ms={over_120hz}, >16.67ms={over_60hz}",
        fmt_dur(p50),
        fmt_dur(p95),
        fmt_dur(max),
    );
}

/// Rewrites the fixture's runtime import for a separate count-only run.
fn instrument_dom_helpers(code: &str) -> String {
    let mut instrumented = String::from(
        r#"
        import { effect as __benchEffect } from "impasto";
        globalThis.__domCounts = { key: 0, newCell: 0, rebind: 0 };
        const __count = name => { __domCounts[name] = (__domCounts[name] ?? 0) + 1; };
        const __counted = (name, native) => (...args) => {
            __count(name);
            if (name !== "list") return native(...args);
            const props = args[0];
            // Preserve lazy prop descriptors and instrument only the two List hooks.
            const observed = Object.create(Object.getPrototypeOf(props), Object.getOwnPropertyDescriptors(props));
            Object.defineProperties(observed, {
                key: {
                    enumerable: true,
                    value: (...args) => { __count("key"); return props.key(...args); }
                },
                renderItem: {
                    enumerable: true,
                    value: (item, index) => {
                        __count("newCell");
                        let initial = true;
                        __benchEffect(() => {
                            item();
                            index();
                            if (!initial) __count("rebind");
                            initial = false;
                        });
                        return props.renderItem(item, index);
                    }
                }
            });
            return native(observed);
        };
        "#,
    );
    for line in code.lines() {
        if let Some(imports) = line
            .strip_prefix("import { ")
            .and_then(|line| line.strip_suffix(" } from \"impasto:rt\";"))
        {
            let mut native = Vec::new();
            let mut wrappers = Vec::new();
            for (index, import) in imports.split(", ").enumerate() {
                let (name, local) = import.split_once(" as ").unwrap_or((import, import));
                native.push(format!("{name} as __dom{index}"));
                wrappers.push(format!(
                    "const {local} = __counted(\"{name}\", __dom{index});"
                ));
            }
            instrumented.push_str(&format!(
                "import {{ {} }} from \"impasto:rt\";\n{}\n",
                native.join(", "),
                wrappers.join("\n")
            ));
        } else {
            instrumented.push_str(line);
            instrumented.push('\n');
        }
    }
    instrumented
}

#[test]
#[ignore]
fn bench_dom_counts() {
    for (label, path) in [("BenchApp", "src/main.tsx")] {
        let mut source = instrument_dom_helpers(&bundle_bench(path));
        source.push_str(
            r#"
            setTimeout(() => {
                console.log("mount " + JSON.stringify(__domCounts));
            }, 1);
            setTimeout(() => {
                console.log("after update " + JSON.stringify(__domCounts));
            }, 420);
            "#,
        );

        let observations = Arc::new(Mutex::new(Vec::new()));
        let log = Arc::clone(&observations);
        let mut session = JsSession::open(
            &source,
            path,
            MonoShaper::default(),
            Box::new(move |_, line| log.lock().expect("counter log lock").push(line.to_owned())),
        )
        .expect("open instrumented JSX fixture");
        session.metrics(&Metrics::new(1220.0, 920.0, 1.0));
        let first = pump_first(&mut session);
        assert!(first.layers.is_some(), "{label} rendered no frame");
        black_box(session.frame(FrameTime::at(1.0)));
        if let Some((lx, ly)) = find_text_spot(&first, "List") {
            session.pointer(PointerEvent::new(Phase::Down, lx, ly, 16.0));
            session.pointer(PointerEvent::new(Phase::Up, lx, ly, 16.0));
            black_box(session.frame(FrameTime::at(16.0)));
            for frame in 2..=26 {
                let time = f64::from(frame) * 16.0;
                session.pointer(PointerEvent::wheel(400.0, 520.0, time, 0.0, 128.0));
                black_box(session.frame(FrameTime::at(time)));
            }
        }
        black_box(session.frame(FrameTime::at(420.0)));
        assert!(session.take_script_error().is_none());
        let observations = observations.lock().expect("read counter log");
        assert_eq!(observations.len(), 2, "{label}: {observations:?}");
        for observation in observations.iter() {
            println!("{label} {observation}");
        }
    }
}

#[test]
#[ignore]
fn bench_layout_core() {
    use impasto::ui::text::SINGLE_LINE_MAX;
    use impasto::ui::tree::Tree;

    fn build_flex_1000(
        tick: usize,
    ) -> (
        Tree,
        impasto::ui::NodeId,
        impasto::ui::NodeId,
        impasto::ui::NodeId,
        Vec<impasto::ui::NodeId>,
    ) {
        let mut tree = Tree::new(MonoShaper::default());
        tree.set_viewport(0.0, 0.0, 1280.0, 800.0)
            .expect("viewport");
        let root = tree.column(6.0).expect("root");
        let mut sample_leaf = root;
        let mut sample_badge = root;
        let mut row_nodes = Vec::with_capacity(200);
        for index in 0..200 {
            let row = tree.row(8.0).expect("row");
            tree.set_class_str(row, "px-3 py-2 bg-[#1e293b]")
                .expect("row class");
            let icon = tree.sized(24.0, 24.0).expect("icon");
            let body = tree.column(2.0).expect("body");
            tree.set_grow(body, 1.0).expect("grow");
            let title = tree
                .text(
                    format!("Card Item #{index} · {tick}"),
                    14.0,
                    [255, 255, 255, 255],
                )
                .expect("title");
            let subtitle = tree
                .text(
                    format!("Metrics payload status={}", index % 7),
                    12.0,
                    [160, 174, 192, 255],
                )
                .expect("subtitle");
            let badge = tree.sized(56.0, 22.0).expect("badge");
            tree.add_child(body, title).expect("title child");
            tree.add_child(body, subtitle).expect("subtitle child");
            tree.add_child(row, icon).expect("icon child");
            tree.add_child(row, body).expect("body child");
            tree.add_child(row, badge).expect("badge child");
            tree.add_child(root, row).expect("row child");
            row_nodes.push(row);
            if index == 100 {
                sample_leaf = title;
                sample_badge = badge;
            }
        }
        black_box(SINGLE_LINE_MAX);
        (tree, root, sample_leaf, sample_badge, row_nodes)
    }

    let rounds = 101_usize;
    let mut build_samples = Vec::with_capacity(rounds);
    let mut cold_layout_samples = Vec::with_capacity(rounds);
    for round in 0..rounds {
        let build_started = Instant::now();
        let (mut tree, _root, sample_leaf, _, _) = build_flex_1000(round);
        let build_elapsed = build_started.elapsed();

        let layout_started = Instant::now();
        tree.flush_styles().expect("flush");
        tree.layout().expect("layout");
        let layout_elapsed = layout_started.elapsed();

        let rect = tree.rect(sample_leaf).expect("sample rect");
        assert!(rect.w > 0.0 && rect.h > 0.0 && rect.y > 0.0);
        if round > 0 {
            build_samples.push(build_elapsed);
            cold_layout_samples.push(layout_elapsed);
        }
    }

    let (mut tree, _root, sample_leaf, sample_badge, rows) = build_flex_1000(0);
    tree.flush_styles().expect("flush");
    tree.layout().expect("layout");

    let mut incr_1node_samples = Vec::with_capacity(rounds);
    for round in 0..rounds {
        tree.set_text(
            sample_leaf,
            format!("Updated Item #100 · value={}", 1000 + round),
        )
        .expect("set_text");
        let started = Instant::now();
        tree.flush_styles().expect("flush");
        tree.layout().expect("layout");
        let elapsed = started.elapsed();
        let rect = tree.rect(sample_leaf).expect("sample rect");
        assert!(rect.w > 0.0 && rect.h > 0.0);
        if round > 0 {
            incr_1node_samples.push(elapsed);
        }
    }

    let mut incr_resize_1node_samples = Vec::with_capacity(rounds);
    for round in 0..rounds {
        let h = if round % 2 == 0 { 22.0 } else { 34.0 };
        tree.set_size(sample_badge, 56.0, h).expect("set_size");
        let started = Instant::now();
        tree.flush_styles().expect("flush");
        tree.layout().expect("layout");
        let elapsed = started.elapsed();
        let rect = tree.rect(rows[199]).expect("last row rect");
        assert!(rect.w > 0.0 && rect.y > 0.0);
        if round > 0 {
            incr_resize_1node_samples.push(elapsed);
        }
    }

    let mut incr_200_styles_samples = Vec::with_capacity(rounds);
    for round in 0..rounds {
        let cls = if round % 2 == 0 {
            "px-4 py-3 bg-[#0f172a]"
        } else {
            "px-3 py-2 bg-[#1e293b]"
        };
        let started = Instant::now();
        for &row in &rows {
            tree.set_class_str(row, cls).expect("set_class_str");
        }
        tree.flush_styles().expect("flush");
        tree.layout().expect("layout");
        let elapsed = started.elapsed();
        let rect = tree.rect(rows[199]).expect("last row rect");
        assert!(rect.w > 0.0 && rect.y > 0.0);
        if round > 0 {
            incr_200_styles_samples.push(elapsed);
        }
    }

    let mut wrap_overflow_samples = Vec::with_capacity(rounds);
    for round in 0..rounds {
        let mut tree = Tree::new(MonoShaper::default());
        tree.set_viewport(0.0, 0.0, 1280.0, 800.0)
            .expect("viewport");
        let grid = tree.row(8.0).expect("grid");
        tree.set_class_str(grid, "flex-row flex-wrap gap-2 p-2")
            .expect("grid class");
        let mut last_card = grid;
        for index in 0..200 {
            let card = tree.column(4.0).expect("card");
            tree.set_class_str(card, "w-[240px] px-3 py-2 overflow-hidden bg-[#1e293b]")
                .expect("card class");
            let title = tree
                .text(
                    format!("Card #{index} · r{round}"),
                    14.0,
                    [255, 255, 255, 255],
                )
                .expect("title");
            let sub = tree
                .text(
                    format!("Fallback taffy grid overflow metrics item={}", index % 11),
                    12.0,
                    [160, 174, 192, 255],
                )
                .expect("sub");
            tree.add_child(card, title).expect("title child");
            tree.add_child(card, sub).expect("sub child");
            tree.add_child(grid, card).expect("card child");
            last_card = card;
        }
        let started = Instant::now();
        tree.flush_styles().expect("flush");
        tree.layout().expect("layout");
        let elapsed = started.elapsed();
        let rect = tree.rect(last_card).expect("last card rect");
        assert!(rect.w > 0.0 && rect.y > 0.0);
        if round > 0 {
            wrap_overflow_samples.push(elapsed);
        }
    }

    for (label, mut samples) in [
        ("build_1000_flex", build_samples),
        ("layout_cold_1000_flex", cold_layout_samples),
        ("layout_incr_1node_1000", incr_1node_samples),
        ("layout_incr_resize_1node_1000", incr_resize_1node_samples),
        ("layout_incr_200_styles", incr_200_styles_samples),
        ("layout_wrap_overflow_hidden_200", wrap_overflow_samples),
    ] {
        samples.sort_unstable();
        let last = samples.len().saturating_sub(1);
        let pct_ns = |p_num: usize| -> u128 {
            let idx = (last * p_num + 50) / 100;
            samples[idx.min(last)].as_nanos()
        };
        let min_ns = samples[0].as_nanos();
        let p50_ns = pct_ns(50);
        let med_ns = samples[samples.len() / 2].as_nanos();
        let p95_ns = pct_ns(95);
        let p99_ns = pct_ns(99);
        let max_ns = samples[last].as_nanos();
        println!(
            "IMPASTO_BENCH_JSON {{\"suite\":\"layout\",\"case\":\"{label}\",\"rounds\":{},\"min_ns\":{min_ns},\"p50_ns\":{p50_ns},\"median_ns\":{med_ns},\"p95_ns\":{p95_ns},\"p99_ns\":{p99_ns},\"max_ns\":{max_ns}}}",
            samples.len()
        );
    }
}

fn percentile_us(sorted: &[f64], p: f64) -> f64 {
    if sorted.is_empty() {
        return 0.0;
    }
    let last = sorted.len() - 1;
    let max_idx = f64::from(u32::try_from(last).unwrap_or(u32::MAX));
    let scaled = (p.clamp(0.0, 1.0) * max_idx).round().clamp(0.0, max_idx);
    #[expect(
        clippy::cast_possible_truncation,
        reason = "scaled index is finite and clamped within sorted.len()"
    )]
    let idx = (scaled as usize).min(last);
    sorted[idx]
}

#[test]
#[ignore]
fn bench_list_scroll_with_semantics() {
    let code = compile_inline(
        r#"
        import { List, View, Text, mount } from "impasto";
        const items = Array.from({ length: 2000 }, (_, i) => ({
            id: "row-" + i,
            title: "Message #" + i,
            sub: "Preview line for accessibility tree row " + i,
        }));
        mount(() => (
            <List
                style={{ width: 390, height: 844 }}
                items={items}
                key={(x) => x.id}
                estimatedItemHeight={56}
                renderItem={(item) => (
                    <View
                        role="button"
                        accessibilityLabel={item().title}
                        style={{ height: 56, padding: 8 }}
                    >
                        <Text>{item().title}</Text>
                        <Text>{item().sub}</Text>
                    </View>
                )}
            />
        ));
        "#,
    );
    let mut session = JsSession::open(
        &code,
        "bench-list-semantics.js",
        MonoShaper::default(),
        silent_log(),
    )
    .expect("open semantics list session");
    session.metrics(&Metrics::new(390.0, 844.0, 2.0));
    session.set_semantics_enabled(true);
    let _ = pump_first(&mut session);

    const WARMUP: usize = 5;
    const SAMPLES: usize = 30;
    let mut samples_us = Vec::with_capacity(SAMPLES);
    for step in 0..(WARMUP + SAMPLES) {
        let t = 400.0 + (step as f64) * 16.0;
        let t0 = Instant::now();
        session.pointer(PointerEvent::wheel(195.0, 420.0, t, 0.0, 96.0));
        let out = session.frame(FrameTime::at(t));
        let elapsed_us = t0.elapsed().as_secs_f64() * 1e6;
        black_box(out.semantics);
        if step >= WARMUP {
            samples_us.push(elapsed_us);
        }
    }
    assert!(session.take_faults().is_empty());
    samples_us.sort_by(f64::total_cmp);
    println!(
        "IMPASTO_BENCH_JSON {{\"suite\":\"runtime-js\",\"case\":\"bench_list_scroll_with_semantics\",\"samples\":{},\"p50_us\":{:.3},\"p95_us\":{:.3},\"p99_us\":{:.3}}}",
        samples_us.len(),
        percentile_us(&samples_us, 0.50),
        percentile_us(&samples_us, 0.95),
        percentile_us(&samples_us, 0.99),
    );
}

#[test]
#[ignore]
fn bench_canvas_500_ops_redraw() {
    let code = compile_inline(
        r##"
        import { Canvas, View, mount, signal } from "impasto";
        const frame = signal(0);
        mount(() => (
            <View
                style={{ width: 390, height: 844 }}
                onPointerMove={() => frame.set(frame() + 1)}
            >
                <Canvas
                    style={{ width: 360, height: 360 }}
                    draw={(ctx) => {
                        const f = frame();
                        for (let i = 0; i < 50; i++) {
                            const x = ((i * 7 + f) % 300);
                            const y = ((i * 5) % 300);
                            ctx.save();
                            ctx.fillStyle = "#3b82f6";
                            ctx.strokeStyle = "#1d4ed8";
                            ctx.fillRect(x, y, 24, 16);
                            ctx.strokeRect(x + 2, y + 2, 20, 12);
                            ctx.beginPath();
                            ctx.moveTo(x, y);
                            ctx.lineTo(x + 24, y + 16);
                            ctx.stroke();
                            ctx.restore();
                        }
                    }}
                />
            </View>
        ));
        "##,
    );
    let mut session = JsSession::open(
        &code,
        "bench-canvas-500.js",
        MonoShaper::default(),
        silent_log(),
    )
    .expect("open canvas bench session");
    session.metrics(&Metrics::new(390.0, 844.0, 2.0));
    let _ = pump_first(&mut session);

    const WARMUP: usize = 5;
    const SAMPLES: usize = 30;
    let mut samples_us = Vec::with_capacity(SAMPLES);
    for step in 0..(WARMUP + SAMPLES) {
        let t = 400.0 + (step as f64) * 16.0;
        let t0 = Instant::now();
        session.pointer(PointerEvent::new(
            Phase::Move,
            100.0 + ((step % 50) as f32),
            100.0,
            t,
        ));
        let out = session.frame(FrameTime::at(t));
        let elapsed_us = t0.elapsed().as_secs_f64() * 1e6;
        black_box(out.layers);
        if step >= WARMUP {
            samples_us.push(elapsed_us);
        }
    }
    assert!(session.take_faults().is_empty());
    samples_us.sort_by(f64::total_cmp);
    println!(
        "IMPASTO_BENCH_JSON {{\"suite\":\"runtime-js\",\"case\":\"bench_canvas_500_ops_redraw\",\"samples\":{},\"p50_us\":{:.3},\"p95_us\":{:.3},\"p99_us\":{:.3}}}",
        samples_us.len(),
        percentile_us(&samples_us, 0.50),
        percentile_us(&samples_us, 0.95),
        percentile_us(&samples_us, 0.99),
    );
}
