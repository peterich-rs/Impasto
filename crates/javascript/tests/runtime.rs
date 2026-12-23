#![cfg(feature = "runtime")]

use std::sync::{Arc, Mutex};
use std::time::Duration;

use impasto_javascript::host::{
    HostEvent, IoEvent, Method, Module, ModuleRegistry, PluginValue, StreamSink,
};
use impasto_javascript::runtime::{ModuleCatalog, ModuleStatus, RuntimeBuilder, RuntimeCounts};

#[test]
fn headless_script_promise_and_timer_share_the_runtime() {
    let mut runtime = RuntimeBuilder::new().build().expect("runtime");
    runtime
        .eval_script(
            "globalThis.flag = 0; Promise.resolve().then(function () { globalThis.flag = 1; }); setTimeout(function () { globalThis.flag = 2; }, 0);",
            "entry.js",
        )
        .expect("eval");
    let first = runtime.drive(0).expect("drive");
    assert_eq!(first.timers_ran, 1);
    let second = runtime.drive(1).expect("drive");
    assert_eq!(second.timers_ran, 0);
    runtime.shutdown();
    let closed = runtime.eval_script("1", "again.js");
    assert!(closed.is_err());
}

#[test]
fn user_interaction_remains_pending_after_the_transport_deadline() {
    use impasto_javascript::host::{Method, Module, ModuleRegistry, PluginResult, PluginValue};
    use impasto_javascript::runtime::{ModuleCatalog, ModuleOutcome};

    let (send, receive) = std::sync::mpsc::channel();
    let module = Module {
        name: "Picker",
        specifier: "@impasto/test-picker",
        exports: Default::default(),
        methods: vec![
            Method::promise("pick", move |_, settle, _| {
                send.send(settle).expect("retain picker reply");
            })
            .awaits_user(),
        ],
    };
    let catalog = ModuleCatalog::new(ModuleRegistry::try_new(vec![module]).expect("registry"))
        .expect("catalog");
    let mut runtime = RuntimeBuilder::new().modules(catalog).module(
        "app:picker",
        "import {pick} from '@impasto/test-picker'; if (await pick() !== 'picked.txt') throw Error('wrong result');",
    ).build().expect("runtime");
    let ticket = runtime.start_module("app:picker").expect("start picker");
    runtime.drive(0).expect("initial clock");
    runtime
        .drive(120_000)
        .expect("leave the picker open for two minutes");
    assert!(
        runtime
            .take_module_result(ticket)
            .expect("pending picker")
            .is_none()
    );
    receive
        .try_recv()
        .expect("picker started")
        .send(PluginResult::Done(PluginValue::Str("picked.txt".into())));
    runtime.drive(120_001).expect("deliver picked document");
    assert_eq!(
        runtime.take_module_result(ticket).expect("picked result"),
        Some(ModuleOutcome::Fulfilled)
    );
}

#[test]
fn headless_refuses_scene_and_unknown_modules() {
    let mut runtime = RuntimeBuilder::new().build().expect("runtime");
    for name in ["scene", "reactive", "#reactive", "missing"] {
        match runtime.start_module(name) {
            Err(error) => assert!(
                error.message.contains("not registered"),
                "{name}: {}",
                error.message
            ),
            Ok(ticket) => panic!("{name} returned {ticket:?}"),
        }
    }
}

#[test]
fn memory_module_import_and_native_factory_share_one_loader() {
    let mut runtime = RuntimeBuilder::new()
        .module(
            "app.js",
            "import { answer } from 'answer'; import { extra } from './lib.js'; globalThis.value = answer + extra;",
        )
        .module("lib.js", "export const extra = 1;")
        .native("answer", Box::new(AnswerFactory))
        .build()
        .expect("runtime");
    let ticket = runtime.start_module("app.js").expect("start");
    assert_eq!(
        runtime.module_status(ticket).expect("status"),
        ModuleStatus::Fulfilled
    );
    runtime
        .eval_script(
            "if (globalThis.value !== 8) throw new Error(String(globalThis.value));",
            "check.js",
        )
        .expect("value");
}

#[test]
fn duplicate_module_name_fails_at_build() {
    match RuntimeBuilder::new()
        .module("app.js", "export const a = 1;")
        .module("app.js", "export const a = 2;")
        .build()
    {
        Err(error) => assert!(
            error.message.contains("already registered"),
            "{}",
            error.message
        ),
        Ok(_) => panic!("duplicate module was accepted"),
    }
}

#[test]
fn top_level_await_stays_pending_until_drive() {
    let mut runtime = RuntimeBuilder::new()
        .module(
            "slow.js",
            "globalThis.seen = 0; await new Promise(function (resolve) { globalThis.release = resolve; }); globalThis.seen = 1; export const done = true;",
        )
        .build()
        .expect("runtime");
    let ticket = runtime.start_module("slow.js").expect("start");
    assert_eq!(
        runtime.module_status(ticket).expect("pending"),
        ModuleStatus::Pending
    );
    runtime
        .eval_script(
            "if (globalThis.seen !== 0) throw new Error('ran early'); globalThis.release();",
            "release.js",
        )
        .expect("release");
    assert_eq!(
        runtime.module_status(ticket).expect("still pending"),
        ModuleStatus::Pending
    );
    runtime.drive(0).expect("drive");
    assert_eq!(
        runtime.module_status(ticket).expect("fulfilled"),
        ModuleStatus::Fulfilled
    );
    runtime
        .eval_script(
            "if (globalThis.seen !== 1) throw new Error(String(globalThis.seen));",
            "seen.js",
        )
        .expect("seen");
    let other = RuntimeBuilder::new().build().expect("other");
    assert!(other.module_status(ticket).is_err());
}

#[test]
fn job_round_stops_at_32_and_timer_batch_stops_at_64() {
    let mut runtime = RuntimeBuilder::new().build().expect("runtime");
    let mut jobs = String::from("var n = 0;");
    for _ in 0..40 {
        jobs.push_str("Promise.resolve().then(function () { n += 1; });");
    }
    runtime.eval_script(&jobs, "jobs.js").expect("queue");
    let error = runtime.drive(0).expect_err("limit");
    assert!(
        error.message.contains("job round limit"),
        "{}",
        error.message
    );

    let mut runtime = RuntimeBuilder::new().build().expect("runtime");
    let mut timers = String::from("globalThis.ran = 0;");
    for _ in 0..65 {
        timers.push_str("setTimeout(function () { globalThis.ran += 1; }, 0);");
    }
    runtime.eval_script(&timers, "timers.js").expect("timers");
    assert_eq!(runtime.drive(0).expect("first").timers_ran, 64);
    assert_eq!(runtime.drive(1).expect("second").timers_ran, 1);
    runtime
        .eval_script(
            "if (globalThis.ran !== 65) throw new Error(String(globalThis.ran));",
            "check.js",
        )
        .expect("ran");
}

#[test]
fn weak_runtime_tracks_identity_and_shutdown_drops_roots() {
    let mut runtime = RuntimeBuilder::new().build().expect("runtime");
    let weak = runtime.downgrade();
    let other = RuntimeBuilder::new().build().expect("other");
    assert!(weak.same_runtime(&runtime));
    assert!(!weak.same_runtime(&other));
    let failed = runtime.eval_script("throw new Error('boom');", "bad.js");
    assert!(failed.is_err());
    runtime
        .eval_script("globalThis.after = 1;", "after.js")
        .expect("still open");
    runtime.shutdown();
    assert!(!weak.is_open());
    assert_eq!(runtime.counts(), RuntimeCounts::default());
    runtime.shutdown();
    assert!(
        runtime
            .enqueue(IoEvent::Host(HostEvent {
                module: "Echo".into(),
                event: "tick".into(),
                payload: PluginValue::Null,
            }))
            .is_err()
    );
}

struct AnswerFactory;

impl impasto_javascript::runtime::NativeFactory for AnswerFactory {
    fn load<'js>(
        &self,
        ctx: &rquickjs::Ctx<'js>,
        name: &str,
    ) -> rquickjs::Result<rquickjs::Module<'js, rquickjs::module::Declared>> {
        rquickjs::Module::declare_def::<Answer, _>(ctx.clone(), name)
    }
}

struct Answer;

impl rquickjs::module::ModuleDef for Answer {
    fn declare(decl: &rquickjs::module::Declarations) -> rquickjs::Result<()> {
        decl.declare("answer")?;
        Ok(())
    }

    fn evaluate<'js>(
        _ctx: &rquickjs::Ctx<'js>,
        exports: &rquickjs::module::Exports<'js>,
    ) -> rquickjs::Result<()> {
        exports.export("answer", 7)?;
        Ok(())
    }
}

#[test]
fn timer_extra_arguments_and_yielding_follow_turns() {
    let mut runtime = RuntimeBuilder::new()
        .drive_policy(impasto_javascript::runtime::DrivePolicy::Yielding)
        .limits(impasto_javascript::runtime::RuntimeLimits {
            job_batch: 2,
            ..impasto_javascript::runtime::RuntimeLimits::default()
        })
        .build()
        .expect("runtime");
    runtime
        .eval_script(
            r#"
        let observed = [];
        if (performance.now() !== 0) throw new Error('startup clock');
        for (let i = 0; i < 5; i++) Promise.resolve().then(() => observed.push(i));
        const id = setTimeout((...extra) => {
            observed.push(extra.join(','));
            setTimeout(() => observed.push('next'), 0);
        }, -4, 1, 2, 3, 4, 5, 6, 7, 8, 9);
        clearInterval(id);
    "#,
            "timer.js",
        )
        .expect("script");
    let first = runtime.drive(300).expect("first");
    assert_eq!((first.timers_ran, first.jobs_ran), (1, 2));
    assert!(first.schedule.jobs_pending && first.schedule.due_next_turn);
    let second = runtime.drive(305).expect("second");
    assert_eq!((second.timers_ran, second.jobs_ran), (1, 2));
    runtime.drive(310).expect("last");
    runtime
        .eval_script(
            r#"
        if (String(observed) !== '1,2,3,4,5,6,7,8,0,1,next,2,3,4' || performance.now() !== 10)
            throw new Error(String(observed));
    "#,
            "check.js",
        )
        .expect("trace");
}

#[test]
fn missing_plugin_terminal_times_out_from_the_first_clock_sample() {
    let held = Arc::new(Mutex::new(Vec::new()));
    let module = Module {
        name: "TimeoutProbe",
        specifier: "@impasto/timeout-probe",
        exports: Default::default(),
        methods: vec![Method::promise("hang", {
            let held = Arc::clone(&held);
            move |_, settle, _| held.lock().expect("lock").push(settle)
        })],
    };
    let catalog = ModuleCatalog::new(ModuleRegistry::try_new(vec![module]).expect("registry"))
        .expect("catalog");
    let mut runtime = RuntimeBuilder::new()
        .modules(catalog)
        .module(
            "app:timeout",
            "import { hang } from '@impasto/timeout-probe'; globalThis.error = undefined; hang().catch(value => { globalThis.error = String(value); });",
        )
        .limits(impasto_javascript::runtime::RuntimeLimits {
            request_timeout_ms: 50,
            ..impasto_javascript::runtime::RuntimeLimits::default()
        })
        .build()
        .expect("runtime");
    let ticket = runtime.start_module("app:timeout").expect("start");
    let first = runtime.drive(20_000).expect("clock origin");
    assert_eq!(first.schedule.in_flight, 1);
    assert_eq!(first.schedule.next_deadline_ms, Some(20_050));
    assert!(!first.schedule.runnable());
    runtime.drive(20_050).expect("time out");
    assert_eq!(runtime.counts().requests, 0);
    assert_eq!(runtime.counts().promises, 0);
    runtime
        .eval_script(
            "if (!error || !error.includes('expired')) throw new Error(error);",
            "check",
        )
        .expect("timeout");
    let _ = ticket;
    held.lock().expect("lock").clear();
}

#[test]
fn ticket_result_is_consumed_and_observation_can_be_abandoned() {
    let mut runtime = RuntimeBuilder::new()
        .module(
            "bad",
            "await Promise.resolve(); throw new Error('module failure')",
        )
        .module(
            "abandon",
            "await new Promise(resolve => { globalThis.finish = resolve }); globalThis.done = true",
        )
        .build()
        .expect("runtime");
    let rejected = runtime.start_module("bad").expect("start");
    let pending = runtime.start_module("abandon").expect("start pending");
    assert_eq!(runtime.take_module_result(pending).expect("poll"), None);
    runtime.abandon_module(pending).expect("abandon");
    runtime.eval_script("finish()", "release").expect("release");
    runtime.drive(20).expect("drive");
    let outcome = runtime.take_module_result(rejected).expect("consume");
    let Some(impasto_javascript::runtime::ModuleOutcome::Rejected(error)) = outcome else {
        panic!("{outcome:?}")
    };
    assert!(error.message.contains("module failure"));
    assert_eq!(error.module.as_deref(), Some("bad"));
    assert_eq!(
        runtime
            .take_module_result(rejected)
            .expect_err("taken")
            .kind,
        impasto_javascript::runtime::ErrorKind::UnknownTicket
    );
    assert_eq!(runtime.counts().module_loads, 0);
    runtime
        .eval_script(
            "if (!done) throw new Error('abandoned module stopped');",
            "check",
        )
        .expect("TLA still completes");
}

#[test]
fn a_full_data_queue_keeps_space_for_the_terminal() {
    let sinks: Arc<Mutex<Vec<StreamSink>>> = Arc::new(Mutex::new(Vec::new()));
    let module = Module {
        name: "StreamProbe",
        specifier: "@impasto/stream-probe",
        exports: Default::default(),
        methods: vec![Method::stream_with_exec("open", {
            let sinks = Arc::clone(&sinks);
            move |_, sink, _| sinks.lock().expect("lock").push(sink)
        })],
    };
    let catalog = ModuleCatalog::new(ModuleRegistry::try_new(vec![module]).expect("registry"))
        .expect("catalog");
    let mut runtime = RuntimeBuilder::new()
        .modules(catalog)
        .module(
            "app:queue",
            "import { open } from '@impasto/stream-probe'; globalThis.opened = open();",
        )
        .limits(impasto_javascript::runtime::RuntimeLimits {
            queue_events: 1,
            stream_events: 1,
            queue_bytes: 4,
            stream_bytes: 4,
            ..impasto_javascript::runtime::RuntimeLimits::default()
        })
        .build()
        .expect("runtime");
    let _ticket = runtime.start_module("app:queue").expect("start");
    let mut sink = sinks.lock().expect("lock").pop().expect("stream sink");
    sink.send(PluginValue::Bytes(b"full".to_vec()), Duration::ZERO)
        .expect("fill queue");
    let blocked = runtime
        .enqueue(IoEvent::Host(HostEvent {
            module: "probe".into(),
            event: "tick".into(),
            payload: PluginValue::Null,
        }))
        .expect_err("ordinary event needs admission");
    assert!(matches!(
        blocked,
        impasto_javascript::runtime::EnqueueError::QueueFull(_)
    ));
    sink.finish();
    runtime.drive(2).expect("finish");
    assert_eq!(runtime.counts().queued_bytes, 4);
    runtime
        .eval_script(
            r#"
        let body;
        (async () => {
            const reader = opened.getReader();
            const first = await reader.read();
            body = new TextDecoder().decode(first.value);
            await reader.read();
        })();
    "#,
            "consume",
        )
        .expect("read");
    runtime.drive(3).expect("settle");
    runtime
        .eval_script(
            "if (body !== 'full') throw new Error(String(body));",
            "check",
        )
        .expect("body");
    assert_eq!(runtime.counts().queued_bytes, 0);
}

#[test]
fn repeated_completion_and_cancellation_release_requests() {
    let sinks: Arc<Mutex<Vec<StreamSink>>> = Arc::new(Mutex::new(Vec::new()));
    let module = Module {
        name: "StreamLoop",
        specifier: "@impasto/stream-loop",
        exports: Default::default(),
        methods: vec![Method::stream_with_exec("open", {
            let sinks = Arc::clone(&sinks);
            move |_, sink, _| sinks.lock().expect("lock").push(sink)
        })],
    };
    let catalog = ModuleCatalog::new(ModuleRegistry::try_new(vec![module]).expect("registry"))
        .expect("catalog");
    let mut runtime = RuntimeBuilder::new()
        .modules(catalog)
        .module(
            "app:loop",
            "import { open } from '@impasto/stream-loop'; globalThis.openStream = open;",
        )
        .build()
        .expect("runtime");
    let loop_ticket = runtime.start_module("app:loop").expect("start");
    runtime.drive(0).expect("init");
    let _ = runtime.take_module_result(loop_ticket);
    for step in 0..64 {
        runtime
            .eval_script(
                r#"
            globalThis.controller = new AbortController();
            globalThis.stream = globalThis.openStream(controller.signal);
        "#,
                "request",
            )
            .expect("request");
        let mut sink = sinks.lock().expect("lock").pop().expect("stream sink");
        if step % 2 == 0 {
            runtime
                .eval_script("controller.abort()", "cancel")
                .expect("cancel");
            assert!(sink.cancellation().is_cancelled());
            drop(sink);
        } else {
            sink.send(PluginValue::Bytes(b"ok".to_vec()), Duration::ZERO)
                .expect("send chunk");
            sink.finish();
            runtime
                .eval_script("stream.getReader().read();", "read")
                .expect("read");
        }
        runtime.drive(step).expect("drive");
        runtime
            .eval_script("globalThis.stream = null;", "drop")
            .expect("drop");
        let counts = runtime.counts();
        assert_eq!((counts.requests, counts.queued_bytes), (0, 0));
        assert_eq!(counts.peak_requests, 1);
    }
    let weak = runtime.downgrade();
    runtime.shutdown();
    assert!(!weak.is_open());
    assert_eq!(runtime.counts(), RuntimeCounts::default());
}

#[test]
fn user_timing_uses_the_runtime_clock_and_notifies_the_owner() {
    use impasto_javascript::runtime::UserTimingKind;
    use std::cell::RefCell;
    use std::rc::Rc;

    let entries = Rc::new(RefCell::new(Vec::new()));
    let observed = Rc::clone(&entries);
    let mut runtime = impasto_javascript::runtime::Runtime::builder()
        .user_timing(move |entry| {
            observed
                .borrow_mut()
                .push((entry.name.to_owned(), entry.kind, entry.start, entry.end));
        })
        .build()
        .unwrap();
    runtime.eval_script(r#"
        const details = { count: 2 };
        const mark = performance.mark("first", {detail: details});
        details.count = 99;
        if (mark.detail.count !== 2 || mark.entryType !== "mark" || mark.startTime !== performance.now())
            throw Error("mark contents");
        const measure = performance.measure("work", "first");
        if (measure.entryType !== "measure" || performance.getEntriesByName("work").length !== 1)
            throw Error("measure contents");
        const explicit = performance.measure("explicit", {start: 2, duration: 3});
        if (explicit.startTime !== 2 || explicit.duration !== 3) throw Error("duration");
        let rejected = false;
        try { performance.measure("unknown", "missing"); } catch (error) {
            rejected = error.name === "SyntaxError";
        }
        if (!rejected) throw Error("missing mark must fail");
        performance.clearMarks();
        if (performance.getEntriesByType("mark").length !== 0) throw Error("clear marks");
    "#, "user-timing.js").unwrap();
    let entries = entries.borrow();
    assert_eq!(entries[0].1, UserTimingKind::Mark);
    assert_eq!(entries[1].1, UserTimingKind::Measure);
    assert_eq!(entries[1].2, entries[0].2);
    assert!(entries[1].3 >= entries[1].2);
}

#[test]
fn quickjs_interrupt_checkpoints_capture_bounded_source_stacks() {
    let mut runtime = impasto_javascript::runtime::Runtime::builder()
        .stack_sampling(|| true)
        .build()
        .unwrap();
    runtime
        .eval_script(
            r#"
        Error.stackTraceLimit = 0;
        Error.prepareStackTrace = () => { throw new Error("profiler called app code"); };
        Object.defineProperty(Error.prototype, "stack", {get() { throw new Error("app getter"); }});
        function outer() { inner(); }
        function inner() {
            const limit = Date.now() + 15;
            while (Date.now() < limit) {}
        }
        outer();
    "#,
            "stack-sample.js",
        )
        .unwrap();
    let samples = runtime.take_stack_samples();
    assert!(samples.len() <= 32);
    assert!(
        samples
            .iter()
            .any(|sample| sample.stack.contains("outer (stack-sample.js:5:")
                && sample
                    .stack
                    .lines()
                    .any(|frame| frame.contains("inner (stack-sample.js:8:"))),
        "{samples:?}"
    );
    assert!(runtime.take_stack_samples().is_empty());
}

#[test]
fn handoff_preserves_jobs_and_refreshes_quickjs_stack() {
    use impasto_javascript::runtime::{Runtime, RuntimeLimits};

    struct IdleRuntime(Runtime);

    #[expect(
        unsafe_code,
        reason = "test exercises the owning host's thread handoff"
    )]
    // SAFETY: the test owns the complete idle runtime. It registers no
    // native extensions or callbacks that share thread-local state.
    unsafe impl Send for IdleRuntime {}

    impl IdleRuntime {
        fn resume(mut self) {
            self.0.finish_migration(&RuntimeLimits::default());
            self.0.drive(10).unwrap();
            self.0.eval_script(
                "if (jobs !== 11) throw Error('handoff lost a timer or promise');\n                 function descend(n) { return n === 0 ? 0 : 1 + descend(n - 1); }\n                 if (descend(96) !== 96) throw Error('invalid native stack limit');",
                "destination.js",
            ).unwrap();
        }
    }

    let mut runtime = Runtime::builder().build().unwrap();
    runtime.eval_script(
        "globalThis.jobs = 0; Promise.resolve().then(() => jobs += 1); setTimeout(() => jobs += 10, 5);",
        "source.js",
    ).unwrap();
    runtime.prepare_migration();
    let transfer = IdleRuntime(runtime);
    std::thread::spawn(move || transfer.resume())
        .join()
        .unwrap();
}

#[test]
fn runtime_diagnostics_report_heap_timers_and_gc() -> Result<(), Box<dyn std::error::Error>> {
    use impasto_javascript::runtime::TimerKind;

    let mut runtime = RuntimeBuilder::new().build()?;
    let before = runtime.memory_detail().expect("open runtime");
    runtime.drive(1000)?;
    runtime.eval_script(
        "globalThis.kept = Array.from({length: 300}, (_, i) => ({ label: 'value ' + i }));
         setTimeout(() => {}, 50); setInterval(() => {}, 10);",
        "diagnostics.js",
    )?;
    let grown = runtime.memory_detail().expect("open runtime");
    assert!(grown.obj_count > before.obj_count);
    assert!(grown.str_size > before.str_size);
    let snapshot = runtime.resources_snapshot([]);
    assert_eq!(snapshot.active_timers.len(), 2);
    assert_eq!(snapshot.active_timers[0].kind, TimerKind::Interval);
    assert_eq!(snapshot.active_timers[0].due_in_ms, 10);
    assert_eq!(snapshot.active_timers[1].kind, TimerKind::Timeout);
    runtime.eval_script("globalThis.kept = null;", "release.js")?;
    let gc = runtime.run_gc().expect("open runtime");
    assert_eq!(
        gc.freed_bytes,
        gc.before
            .memory_used_size
            .saturating_sub(gc.after.memory_used_size)
    );
    assert!(gc.after.obj_count < grown.obj_count);
    Ok(())
}

#[test]
fn sampler_configuration_caps_entries_and_labels_script_turn()
-> Result<(), Box<dyn std::error::Error>> {
    use impasto_javascript::runtime::SamplerConfig;

    let mut runtime = RuntimeBuilder::new().stack_sampling(|| false).build()?;
    assert!(runtime.set_sampler_config(SamplerConfig {
        enabled: true,
        interval_us: 100,
        max_depth: 1,
        max_samples: 2
    }));
    runtime.eval_script(
        "const end = Date.now() + 15; while (Date.now() < end) {}",
        "sample.js",
    )?;
    let samples = runtime.take_stack_samples();
    assert!(!samples.is_empty());
    assert!(samples.len() <= 2);
    assert!(
        samples
            .iter()
            .all(|sample| sample.entry == "eval" && sample.stack.lines().count() <= 1)
    );
    Ok(())
}

#[test]
fn bounded_heap_clamps_automatic_gc_threshold_across_cycles()
-> Result<(), Box<dyn std::error::Error>> {
    use impasto_javascript::runtime::{Runtime, RuntimeLimits};

    let mut runtime = Runtime::builder()
        .limits(RuntimeLimits {
            heap_bytes: 8 << 20,
            eval_budget_ms: 5_000,
            callback_budget_ms: 5_000,
            ..RuntimeLimits::default()
        })
        .build()?;
    // 1300 buffers of 4032 B (staying <= 4 KiB after QuickJS's block header so
    // platform allocators such as macOS xzone_malloc do not jump to a 5 KiB size
    // class) stay near 5.9 MiB of live malloc without a JIT attached, so an
    // unclamped 1.5x automatic GC threshold would exceed the 8 MiB limit.
    runtime.eval_script(
        "globalThis.held = Array.from({ length: 1300 }, () => new Uint8Array(4032));",
        "hold.js",
    )?;
    let retained = runtime.memory_detail().expect("open runtime").malloc_size;
    assert!(
        (5_400_000..7_000_000).contains(&retained),
        "unexpected retained malloc_size: {retained}"
    );
    for round in 0..24 {
        runtime.eval_script(
            &format!(
                "(() => {{
                    let prev = null;
                    for (let i = 0; i < 400; i++) {{
                        const a = {{ buf: new Uint8Array(2048), peer: null }};
                        const b = {{ ref: a }};
                        a.peer = b;
                        prev = a;
                    }}
                    globalThis.lastRound = {round};
                }})();"
            ),
            "cycles.js",
        )?;
    }
    Ok(())
}

#[test]
fn checkpoint_reports_out_of_memory_when_a_job_catches_the_allocator_error() {
    use impasto_javascript::runtime::{RuntimeLimits, extension};

    let mut runtime = RuntimeBuilder::new()
        .limits(RuntimeLimits {
            heap_bytes: 2 << 20,
            ..RuntimeLimits::default()
        })
        .build()
        .expect("runtime");
    runtime
        .eval_script(
            "Promise.resolve().then(() => { try { new ArrayBuffer(64 << 20); } catch (_) {} });",
            "job.js",
        )
        .expect("queue job");
    // Check both the job that exhausts the heap and entry while already exhausted.
    for _ in 0..2 {
        let mut failures = Vec::new();
        assert_eq!(
            runtime.checkpoint(|ctx| failures.push(extension::exception_text(ctx, ctx.catch()).0)),
            Err(extension::JobStop::Failed)
        );
        assert_eq!(failures.len(), 1);
        assert!(failures[0].contains("out of memory"), "{:?}", failures);
        let diagnostic = runtime.extension().diagnostic();
        assert_eq!(diagnostic.message, "out of memory");
        assert!(diagnostic.stack.is_empty());
    }
}

#[test]
fn per_event_microtasks_may_exceed_one_job_batch_across_a_drive() {
    let mut runtime = RuntimeBuilder::new().build().expect("runtime");
    runtime
        .eval_script("globalThis.seen = 0;", "init.js")
        .expect("init");
    runtime
        .listen(
            "probe",
            "tick",
            "(function () { for (var i = 0; i < 5; i++) Promise.resolve().then(function () { globalThis.seen += 1; }); })",
        )
        .expect("listen");
    for _ in 0..8 {
        runtime
            .enqueue(IoEvent::Host(HostEvent {
                module: "probe".into(),
                event: "tick".into(),
                payload: PluginValue::Null,
            }))
            .expect("enqueue");
    }
    runtime.drive(0).expect("drive");
    runtime
        .eval_script(
            "if (globalThis.seen !== 40) throw new Error(String(globalThis.seen));",
            "check.js",
        )
        .expect("seen");
}

#[test]
fn one_event_still_hits_the_job_round_limit() {
    let mut runtime = RuntimeBuilder::new().build().expect("runtime");
    runtime
        .listen(
            "probe",
            "tick",
            "(function () { for (var i = 0; i < 40; i++) Promise.resolve().then(function () {}); })",
        )
        .expect("listen");
    runtime
        .enqueue(IoEvent::Host(HostEvent {
            module: "probe".into(),
            event: "tick".into(),
            payload: PluginValue::Null,
        }))
        .expect("enqueue");
    let error = runtime.drive(0).expect_err("limit");
    assert!(
        error.message.contains("job round limit"),
        "{}",
        error.message
    );
}

#[test]
fn per_timer_microtasks_may_exceed_one_job_batch_across_a_drive() {
    let mut runtime = RuntimeBuilder::new().build().expect("runtime");
    runtime
        .eval_script(
            r#"
        globalThis.seen = 0;
        for (var t = 0; t < 8; t++) {
            setTimeout(function () {
                for (var i = 0; i < 5; i++) {
                    Promise.resolve().then(function () { globalThis.seen += 1; });
                }
            }, 0);
        }
        "#,
            "timers.js",
        )
        .expect("timers");
    runtime.drive(0).expect("drive");
    runtime
        .eval_script(
            "if (globalThis.seen !== 40) throw new Error(String(globalThis.seen));",
            "check.js",
        )
        .expect("seen");
}

#[test]
fn microtasks_queued_by_timer_run_before_next_timer() -> Result<(), Box<dyn std::error::Error>> {
    let mut runtime = RuntimeBuilder::new().build()?;
    runtime.eval_script(
        r#"
        globalThis.order = [];
        setTimeout(() => {
            globalThis.order.push("t1");
            Promise.resolve().then(() => globalThis.order.push("m1"));
        }, 0);
        setTimeout(() => {
            globalThis.order.push("t2");
            Promise.resolve().then(() => globalThis.order.push("m2"));
        }, 0);
        "#,
        "timer-microtask.js",
    )?;
    runtime.drive(0)?;
    runtime.eval_script(
        r#"
        if (globalThis.order.join(',') !== 't1,m1,t2,m2') {
            throw Error('unexpected order: ' + globalThis.order.join(','));
        }
        "#,
        "assert.js",
    )?;
    Ok(())
}

#[test]
fn single_callback_collects_cycles_under_tight_heap_limit() -> Result<(), Box<dyn std::error::Error>>
{
    use impasto_javascript::runtime::{Runtime, RuntimeLimits};

    let mut runtime = Runtime::builder()
        .limits(RuntimeLimits {
            heap_bytes: 8 << 20,
            eval_budget_ms: 5_000,
            callback_budget_ms: 5_000,
            ..RuntimeLimits::default()
        })
        .build()?;
    runtime.eval_script(
        "globalThis.held = Array.from({ length: 1020 }, () => new Uint8Array(4096));",
        "hold.js",
    )?;
    // Allocate >12 MiB of transient cycles in a single turn under an 8 MiB heap limit.
    runtime.eval_script(
        "(() => {
            for (let round = 0; round < 24; round++) {
                for (let i = 0; i < 300; i++) {
                    const a = { buf: new Uint8Array(2048), peer: null };
                    const b = { ref: a };
                    a.peer = b;
                }
            }
        })();",
        "single-turn-cycles.js",
    )?;
    Ok(())
}

struct RecordingEntropy(Arc<Mutex<Vec<usize>>>);

impl impasto_javascript::standard::EntropySource for RecordingEntropy {
    fn fill(&self, bytes: &mut [u8]) -> std::io::Result<()> {
        self.0
            .lock()
            .map_err(|_| std::io::Error::other("recording entropy lock poisoned"))?
            .push(bytes.len());
        bytes.fill(0x5a);
        Ok(())
    }
}

#[test]
fn crypto_random_and_sparse_array_handling_do_not_panic_or_overread()
-> Result<(), Box<dyn std::error::Error>> {
    let entropy_lens = Arc::new(Mutex::new(Vec::new()));
    let module = Module {
        name: "Echo",
        specifier: "@impasto/test-echo",
        exports: Default::default(),
        methods: vec![Method::sync("take", |_| Ok(PluginValue::Null))],
    };
    let catalog = ModuleCatalog::new(ModuleRegistry::try_new(vec![module])?)?;
    let mut runtime = RuntimeBuilder::new()
        .entropy(Arc::new(RecordingEntropy(Arc::clone(&entropy_lens))))
        .modules(catalog)
        .module(
            "app:safety",
            r#"
            import { take } from "@impasto/test-echo";
            const bytes = new Uint8Array(4);
            const originalProtoDesc = Object.getOwnPropertyDescriptor(Uint8Array.prototype, "length");
            Object.defineProperty(bytes, "length", { get() { return 65536; } });
            Object.defineProperty(Uint8Array.prototype, "length", {
                configurable: true,
                get() { return 65536; },
            });
            try {
                const out = crypto.getRandomValues(bytes);
                if (out !== bytes || out.byteLength !== 4) {
                    throw Error("getRandomValues used tampered JS length");
                }
                for (let i = 0; i < 4; i++) {
                    if (out[i] !== 0x5a) {
                        throw Error("getRandomValues did not populate expected byte " + i);
                    }
                }
            } finally {
                if (originalProtoDesc) {
                    Object.defineProperty(Uint8Array.prototype, "length", originalProtoDesc);
                } else {
                    delete Uint8Array.prototype.length;
                }
            }
            const sparse = new Array(2 ** 31);
            sparse[0] = "ok";
            const cloned = structuredClone(sparse);
            if (!Array.isArray(cloned) || cloned.length !== 2 ** 31 || cloned[0] !== "ok") {
                throw Error("structuredClone lost sparse array length: " + cloned.length);
            }
            let rejected = false;
            try {
                take(sparse);
            } catch (error) {
                rejected = error instanceof RangeError;
            }
            if (!rejected) {
                throw Error("native module accepted oversized sparse array");
            }
        "#,
        )
        .build()?;
    let ticket = runtime.start_module("app:safety")?;
    runtime.drive(0)?;
    match runtime.take_module_result(ticket)? {
        Some(impasto_javascript::runtime::ModuleOutcome::Fulfilled) => {
            let lens = entropy_lens
                .lock()
                .map_err(|_| "recording entropy lock poisoned")?;
            assert_eq!(&*lens, &[4]);
            Ok(())
        }
        other => Err(format!("unexpected module outcome: {other:?}").into()),
    }
}

#[test]
fn resizable_clone_transfer_cap_and_url_search_params_do_not_panic()
-> Result<(), Box<dyn std::error::Error>> {
    let mut runtime = RuntimeBuilder::new()
        .module(
            "app:bounds",
            r#"
            const resizable = new ArrayBuffer(16, { maxByteLength: 64 });
            new Uint8Array(resizable)[0] = 42;
            let setterRan = 0;
            Object.defineProperty(Object.prototype, "maxByteLength", {
                configurable: true,
                set() {
                    setterRan++;
                    try {
                        structuredClone(resizable, { transfer: [resizable] });
                    } catch {}
                },
            });
            let clonedBuf;
            try {
                clonedBuf = structuredClone(resizable);
            } finally {
                delete Object.prototype.maxByteLength;
            }
            if (
                setterRan !== 0
                || !clonedBuf.resizable
                || clonedBuf.byteLength !== 16
                || clonedBuf.maxByteLength !== 64
                || resizable.byteLength !== 16
                || new Uint8Array(clonedBuf)[0] !== 42
            ) {
                throw Error(
                    "resizable clone regression: setterRan="
                        + setterRan
                        + " len="
                        + clonedBuf.byteLength
                        + " srcLen="
                        + resizable.byteLength
                );
            }

            let yielded = 0;
            let closed = false;
            const infiniteTransfer = {
                [Symbol.iterator]() {
                    return {
                        next() {
                            yielded++;
                            return { value: resizable, done: false };
                        },
                        return() {
                            closed = true;
                            return { done: true };
                        },
                    };
                },
            };
            let transferRejected = false;
            try {
                structuredClone(null, { transfer: infiniteTransfer });
            } catch (error) {
                transferRejected = error instanceof DOMException && error.name === "DataCloneError";
            }
            if (!transferRejected || yielded !== 100_001 || !closed) {
                throw Error(
                    "transfer cap did not abort during iteration: rejected="
                        + transferRejected
                        + " yielded="
                        + yielded
                        + " closed="
                        + closed
                );
            }

            const savedArrayFrom = Array.from;
            try {
                Array.from = () => { throw Error("replaced Array.from"); };
                if (String(new URLSearchParams([["k", "v"]])) !== "k=v") {
                    throw Error("URLSearchParams did not use the captured Array.from");
                }
            } finally {
                Array.from = savedArrayFrom;
            }
        "#,
        )
        .build()?;
    let ticket = runtime.start_module("app:bounds")?;
    runtime.drive(0)?;
    match runtime.take_module_result(ticket)? {
        Some(impasto_javascript::runtime::ModuleOutcome::Fulfilled) => Ok(()),
        other => Err(format!("unexpected module outcome: {other:?}").into()),
    }
}

#[test]
fn timers_coerce_numeric_strings_and_use_zero_for_nonfinite_delays() {
    let mut runtime = RuntimeBuilder::new().build().expect("runtime");
    runtime
        .eval_script(
            r#"
        globalThis.fired = [];
        setTimeout(() => fired.push("string"), "0x10");
        setTimeout(() => fired.push("infinite"), Infinity);
        setTimeout(() => fired.push("nan"), NaN);
        const canceled = setTimeout(() => fired.push("canceled"), 0);
        clearTimeout(String(canceled));
    "#,
            "timers.js",
        )
        .expect("schedule timers");
    assert_eq!(runtime.drive(0).expect("immediate turn").timers_ran, 2);
    assert_eq!(runtime.drive(15).expect("early turn").timers_ran, 0);
    assert_eq!(
        runtime
            .drive(16)
            .expect("clock reached the delay")
            .timers_ran,
        1
    );
    runtime
        .eval_script(
            r#"
        if (String(fired) !== "infinite,nan,string") throw Error(String(fired));
    "#,
            "timers.js",
        )
        .expect("timer order and clearing");
}

#[test]
fn standalone_user_timing_installs_without_dom_exception() {
    let runtime = rquickjs::Runtime::new().expect("runtime");
    let context =
        rquickjs::Context::custom::<rquickjs::context::intrinsic::Eval>(&runtime).expect("context");
    context.with(|ctx| {
        impasto_javascript::standard::install_performance(&ctx, || 42.0).expect("install performance");
        ctx.eval::<(), _>(
            "globalThis.DOMException = function() { throw new Error('tampered DOMException called'); };",
        )
        .expect("trap globalThis.DOMException");
        let start: f64 = ctx
            .eval("performance.mark('start').startTime")
            .expect("mark");
        assert!((start - 42.0).abs() < f64::EPSILON);
        let error_name: String = ctx
            .eval("try { performance.measure('m', 'missing'); '' } catch (e) { String(e.name) }")
            .expect("measure throws TypeError");
        assert_eq!(error_name, "TypeError");
    });
}
