//! Integration coverage for native reactive classes.

#![allow(
    clippy::expect_used,
    unsafe_code,
    reason = "test assertions and an exclusive VM handoff"
)]

use javascript::runtime::{Runtime, RuntimeLimits, extension::reactive as r};
use rquickjs::{FromJs, Function, Object, Value};

fn boot(limits: RuntimeLimits) -> Runtime {
    let runtime = Runtime::builder()
        .limits(limits)
        .build()
        .expect("reactive runtime");
    runtime
        .extension()
        .with(|ctx| {
            ctx.globals().set("R", r::install_solid_1_9_shims(&ctx)?)?;
            ctx.globals().set("N", r::install(&ctx)?)
        })
        .expect("install reactive functions");
    runtime
}

fn eval<T: for<'js> FromJs<'js>>(runtime: &Runtime, code: &str) -> T {
    let extension = runtime.extension();
    let _budget = extension.budget("eval", 0);
    extension.with(|ctx| {
        ctx.eval(code)
            .unwrap_or_else(|error| panic!("{error}: {:?}", ctx.catch()))
    })
}

fn slots(runtime: &Runtime) -> (usize, usize) {
    runtime
        .extension()
        .with(|ctx| r::slots(&ctx))
        .expect("graph slots")
}

fn cycles(runtime: &mut Runtime, count: usize) {
    runtime
        .eval_script(
            &format!(
                r#"
        (() => {{
            let last;
            for (let i = 0; i < {count}; ++i) {{
                const s = N.signal(i);
                s.set({{ s }});
                last = s;
            }}
            if (last().s !== last) throw Error("signal lost its self reference");
        }})();
    "#
            ),
            "cycles.js",
        )
        .expect("construct signal cycles");
}

#[test]
fn unreachable_signals_are_collected() {
    let mut runtime = boot(RuntimeLimits::default());
    let (before, _) = slots(&runtime);
    cycles(&mut runtime, 20_000);
    runtime.run_gc().expect("first collection");
    let (after, peak) = slots(&runtime);
    assert_eq!(after, before, "every signal was collected");
    assert!(peak < 5_000, "20,000 signals used {peak} slots");

    runtime
        .eval_script(
            r#"
        (() => {
            for (let i = 0; i < 5000; ++i) {
                const [get, set] = R.createSignal(i);
                set([get, set]);
            }
        })();
    "#,
            "setter-cycles.js",
        )
        .expect("legacy setter cycles");
    runtime.run_gc().expect("second collection");
    let (after, reused) = slots(&runtime);
    assert_eq!(after, before, "every signal and setter was collected");
    assert_eq!(reused, peak, "the second round reused the free slots");
}

#[test]
fn a_live_memo_keeps_its_value_when_its_object_is_collected() {
    let mut runtime = boot(RuntimeLimits::default());
    runtime
        .eval_script(
            r#"
        R.createRoot(dispose => {
            globalThis.dispose = dispose;
            const m = R.createMemo(() => ({ n: 1 }));
            m().memo = m;
            globalThis.weak = new WeakRef(m());
        });
    "#,
            "memo.js",
        )
        .expect("cyclic memo");
    runtime.run_gc().expect("collect with a live root");
    assert!(eval::<bool>(&runtime, "weak.deref()?.n === 1"));
    runtime
        .eval_script("dispose()", "dispose.js")
        .expect("drop owner");
    runtime.run_gc().expect("collect disposed memo");
    assert!(eval::<bool>(&runtime, "weak.deref() === undefined"));
}

#[test]
fn interrupt_escapes_error_boundary_and_aborts_memo_and_effect_drains() {
    let mut runtime = boot(RuntimeLimits {
        eval_budget_ms: 40,
        ..RuntimeLimits::default()
    });
    for first in ["computed", "effect"] {
        runtime
            .eval_script(
                &format!(
                    r#"
            globalThis.trace = '';
            globalThis.spin = true;
            R.createRoot(dispose => {{
                globalThis.dispose = dispose;
                globalThis.trigger = N.signal(false);
                N.ErrorBoundary({{
                    children() {{
                        N.{first}(() => {{ if (trigger() && spin) for (;;) {{}} }});
                        N.{first}(() => {{ if (trigger()) trace += 'second'; }});
                        N.effect(() => {{ if (trigger()) trace += 'effect'; }});
                    }},
                    fallback() {{ trace += 'fallback'; }},
                }});
            }});
        "#
                ),
                "interrupt-setup.js",
            )
            .expect("setup buffered computations");
        let error = runtime
            .eval_script(
                "try { N.flush(() => trigger.set(true)); } catch (_) { trace += 'caught'; }",
                "interrupt.js",
            )
            .expect_err("uncatchable deadline");
        assert!(error.message.contains("interrupted"), "{error}");
        assert_eq!(eval::<String>(&runtime, "trace"), "");
        runtime
            .eval_script("globalThis.spin = false; N.flush();", "recover.js")
            .expect("recover stranded observers without re-writing trigger");
        assert_eq!(eval::<String>(&runtime, "trace"), "secondeffect");
        runtime
            .eval_script(
                "N.flush(() => trigger.set(false)); N.flush(() => trigger.set(true));",
                "rewatch.js",
            )
            .expect("subsequent writes continue notifying observers");
        assert_eq!(
            eval::<String>(&runtime, "trace"),
            "secondeffectsecondeffect"
        );
        runtime
            .eval_script("dispose()", "dispose.js")
            .expect("dispose after interrupted turn");
    }
}

#[test]
fn heap_exhaustion_during_class_construction_rolls_back_and_halts_the_runtime() {
    const LIMIT: usize = 768 << 10;
    for (module, factory) in [
        ("N", "signal"),
        ("N", "computed"),
        ("N", "resource"),
        ("R", "createSignal"),
    ] {
        let mut runtime = boot(RuntimeLimits {
            heap_bytes: LIMIT,
            ..RuntimeLimits::default()
        });
        runtime.extension().with(|ctx| {
            let api: Object = ctx.globals().get(module).expect("reactive functions");
            let factory_fn: Function = api.get(factory).expect("native factory");
            let callback: Function = ctx.eval("() => 1").expect("precompiled callback");
            let mut kept = Vec::<Value>::new();
            // Holding each result consumes QuickJS arena space. No JS allocation
            // besides factory_fn is needed during the loop.
            for _ in 0..100_000 {
                let before = r::slots(&ctx).expect("pre-call slots").0;
                let result = match factory {
                    "resource" => factory_fn.call((false, callback.clone())),
                    "computed" => factory_fn.call((callback.clone(),)),
                    _ => factory_fn.call((1,)),
                };
                match result {
                    Ok(value) => kept.push(value),
                    Err(error) => {
                        assert!(error.is_exception(), "{factory}: {error}");
                        drop(ctx.catch());
                        assert_eq!(
                            r::slots(&ctx).expect("rollback slots").0,
                            before,
                            "{factory}"
                        );
                        assert!(
                            !kept.is_empty(),
                            "{factory} must succeed before exhausting the heap"
                        );
                        return;
                    }
                }
            }
            panic!("{factory} did not exhaust the {LIMIT}-byte heap");
        });
        let error = runtime
            .eval_script("globalThis.resumed = true", "after-oom.js")
            .expect_err("the allocator refusal is permanent");
        assert!(
            error.message.contains("out of memory"),
            "{factory}: {error}"
        );
        runtime.shutdown();
    }
}

#[test]
fn cyclic_signals_are_collected_after_thread_migration() {
    struct Handoff(Runtime);
    // SAFETY: the VM is disarmed before transfer. This test retains no Ctx,
    // values, extensions, or thread-bound host callbacks on the source thread.
    unsafe impl Send for Handoff {}
    impl Handoff {
        fn resume(self, limits: RuntimeLimits) {
            let mut runtime = self.0;
            runtime.finish_migration(&limits);
            cycles(&mut runtime, 5_000);
            runtime.run_gc().expect("collect on destination thread");
            runtime
                .extension()
                .with(|ctx| r::collect_and_compact(&ctx))
                .expect("compact on destination thread");
            assert_eq!(slots(&runtime), (0, 0));
            runtime.shutdown();
        }
    }

    let limits = RuntimeLimits::default();
    let mut runtime = boot(limits);
    cycles(&mut runtime, 60);
    runtime.prepare_migration();
    let handoff = Handoff(runtime);
    std::thread::spawn(move || handoff.resume(limits))
        .join()
        .expect("migrated runtime");
}

#[test]
fn effect_return_registers_a_cleanup_and_context_reaches_children() {
    let runtime = boot(RuntimeLimits::default());
    let result: String = eval(
        &runtime,
        r#"
        (() => {
            const log = [];
            const state = N.signal(1);
            const context = N.context(0);
            let stop;
            R.createRoot(dispose => {
                stop = dispose;
                N.effect(() => {
                    const n = state();
                    log.push(n);
                    return () => log.push(-n);
                });
                context.Provider({ value: 3, children: () => log.push(context()) });
            });
            state.set(2);
            N.flush();
            stop();
            return JSON.stringify(log);
        })()
    "#,
    );
    assert_eq!(result, "[3,1,-1,2,-2]");
}

fn run(code: &str) -> String {
    let runtime = boot(RuntimeLimits::default());
    eval(
        &runtime,
        &format!("(() => {{ const out = (() => {{ {code} }})(); return JSON.stringify(out); }})()"),
    )
}

#[test]
fn memos_are_glitch_free_and_lazy_reads_are_current() {
    // A diamond: the effect sees each change once, consistent.
    assert_eq!(
        run(r#"
            const [a, setA] = R.createSignal(1);
            const b = R.createMemo(() => a() * 2);
            const c = R.createMemo(() => a() + 1);
            const log = [];
            R.createRoot(() => R.createRenderEffect(() => log.push(`${b()}/${c()}`)));
            setA(2);
            R.flush();
            // Read inside an explicit flush: memos are current before it ends.
            R.flush(() => { setA(3); log.push(`read ${b()}`); });
            return log;
        "#),
        r#"["2/2","4/3","read 6","6/4"]"#
    );
}

#[test]
fn a_memo_that_threw_once_still_tells_its_readers_of_changes() {
    // The round's error is thrown from the write that started it.
    assert_eq!(
        run(r#"
            const [a, setA] = R.createSignal(0);
            const m = R.createMemo(() => {
                if (a() === 1) throw new Error("failed once");
                return a() * 10;
            });
            const log = [];
            R.createRoot(() => R.createRenderEffect(() => log.push(m())));
            for (const v of [1, 2, 3]) {
                try { R.flush(() => setA(v)); } catch (e) { log.push(e.message); }
            }
            return log;
        "#),
        r#"[0,"failed once",20,30]"#
    );
}

#[test]
fn flush_untrack_and_equality() {
    assert_eq!(
        run(r#"
            const [a, setA] = R.createSignal(0);
            const [b, setB] = R.createSignal(0);
            const [c, setC] = R.createSignal({}, { equals: false });
            const [d, setD] = R.createSignal(1, { equals: (x, y) => x % 2 === y % 2 });
            const log = [];
            R.createRoot(() => {
                R.createRenderEffect(() => log.push(`ab ${a()} ${R.untrack(b)}`));
                R.createRenderEffect(() => { c(); log.push("c"); });
                R.createRenderEffect(() => log.push(`d ${d()}`));
            });
            R.flush(() => { setA(1); setA(2); setB(5); });
            R.flush(() => setB(6));          // untracked: nothing
            R.flush(() => setC(c()));        // equals: false: runs again
            R.flush(() => setD(3));          // same parity: nothing
            R.flush(() => setD(4));
            return log;
        "#),
        r#"["ab 0 0","c","d 1","ab 2 5","c","d 4"]"#
    );
}

#[test]
fn owners_clean_up_and_dispose_what_they_own() {
    assert_eq!(
        run(r#"
            const [show, setShow] = R.createSignal(true);
            const [n, setN] = R.createSignal(0);
            const log = [];
            const dispose = R.createRoot((dispose) => {
                R.createRenderEffect(() => {
                    if (!show()) return;
                    R.onCleanup(() => log.push("outer cleanup"));
                    R.createRenderEffect(() => {
                        log.push(`inner ${n()}`);
                        R.onCleanup(() => log.push(`inner cleanup ${n()}`));
                    });
                });
                return dispose;
            });
            R.flush(() => setN(1));
            R.flush(() => setShow(false));   // disposes the inner effect
            R.flush(() => setN(2));          // nothing runs
            R.flush(() => setShow(true));
            dispose();
            R.flush(() => setN(3));          // disposed: nothing
            return log;
        "#),
        // Cleanups read the signal when they run.
        r#"["inner 0","inner cleanup 1","inner 1","inner cleanup 1","outer cleanup","inner 2","inner cleanup 2","outer cleanup"]"#
    );
}

#[test]
fn context_owners_and_user_effects() {
    assert_eq!(
        run(r#"
            const key = Symbol("k");
            const log = [];
            let owner;
            // A root with `dispose` (one without is unowned: no context).
            R.createRoot((dispose) => {
                R.setContext(key, "root");
                R.createRenderEffect(() => {
                    log.push(`render ${R.useContext(key)}`);
                    R.setContext(key, "inner");
                    owner = R.getOwner();
                });
                R.createEffect(() => log.push("user after render"));
                R.createRenderEffect(() => log.push("render 2"));
            });
            R.runWithOwner(owner, () => log.push(`with owner ${R.useContext(key)}`));
            log.push(`outside ${R.useContext(key)}`);
            return log;
        "#),
        r#"["render root","render 2","user after render","with owner inner","outside undefined"]"#
    );
}

#[test]
fn a_throwing_effect_throws_from_the_write_and_the_graph_goes_on() {
    assert_eq!(
        run(r#"
            const [a, setA] = R.createSignal(0);
            const log = [];
            R.createRoot(() => {
                R.createRenderEffect(() => { if (a() === 1) throw new Error("boom"); log.push(`ok ${a()}`); });
                R.createRenderEffect(() => log.push(`other ${a()}`));
            });
            try { R.flush(() => setA(1)); } catch (e) { log.push(`caught ${e.message}`); }
            R.flush(() => setA(2));
            return log;
        "#),
        r#"["ok 0","other 0","other 1","caught boom","ok 2","other 2"]"#
    );
}

#[test]
fn a_throwing_memo_retries_on_read_and_recovers_on_write() {
    assert_eq!(
        run(r#"
            const [a, setA] = R.createSignal(0);
            const log = [];
            let value;
            R.createRoot(() => {
                value = R.createMemo(() => {
                    const n = a();
                    if (n === 1) throw new Error("memo boom");
                    return n * 2;
                });
                const derived = R.createMemo(() => value() + 1);
                R.createRenderEffect(() => log.push(`value ${derived()}`));
            });
            try { R.flush(() => setA(1)); } catch (e) { log.push(`caught ${e.message}`); }
            // A lazy read of the unchanged failing memo still throws;
            // it must not silently return its last successful value.
            try { value(); } catch (e) { log.push(`read ${e.message}`); }
            R.flush(() => setA(2));
            return log;
        "#),
        r#"["value 1","caught memo boom","read memo boom","value 5"]"#
    );
    // A transient error commits and caches its recovered value on direct read
    // without needing another signal write.
    assert_eq!(
        run(r#"
            const [a, setA] = R.createSignal(0);
            let failOnce = true;
            let m;
            R.createRoot(() => {
                m = R.createMemo(() => {
                    const n = a();
                    if (n === 1 && failOnce) {
                        failOnce = false;
                        throw new Error("transient");
                    }
                    return n;
                });
                m();
            });
            try { R.flush(() => setA(1)); } catch (_) {}
            return [m(), m()];
        "#),
        "[1,1]"
    );
    // A PENDING + failed memo whose upstream memo stayed equal still retries on direct read.
    assert_eq!(
        run(r#"
            const [x, setX] = R.createSignal(0);
            let failOnce = true;
            let m;
            R.createRoot(() => {
                const p = R.createMemo(() => x() % 2);
                m = R.createMemo(() => {
                    const v = p();
                    if (v === 1 && failOnce) {
                        failOnce = false;
                        throw new Error("pending boom");
                    }
                    return v;
                });
                m();
            });
            try { R.flush(() => setX(1)); } catch (_) {}
            const log = [];
            R.flush(() => {
                setX(3);
                log.push(m(), m());
            });
            return log;
        "#),
        "[1,1]"
    );
    // A child cleanup reading its failing parent memo during rollback must not
    // re-enter the memo before rollback finishes.
    assert_eq!(
        run(r#"
            const [s, setS] = R.createSignal(0);
            const log = [];
            R.createRoot(() => {
                const m = R.createMemo(() => {
                    const n = s();
                    log.push("run");
                    if (n === 1) {
                        R.createRenderEffect(() => {
                            R.onCleanup(() => {
                                log.push("cleanup");
                                m();
                            });
                        });
                        throw new Error("boom");
                    }
                    return n;
                });
                m();
            });
            try { R.flush(() => setS(1)); } catch (e) { log.push(e.message); }
            return log;
        "#),
        r#"["run","run","cleanup","boom"]"#
    );
    // A single explicit read of a PENDING memo whose upstream changed and fails
    // must run once (not implicitly retry on the freshly set failed flag in the same read).
    assert_eq!(
        run(r#"
            const [x, setX] = R.createSignal(0);
            let failOnce = true;
            const log = [];
            let m;
            R.createRoot(() => {
                const p = R.createMemo(() => x());
                m = R.createMemo(() => {
                    const v = p();
                    log.push(`run ${v}`);
                    if (v === 1 && failOnce) {
                        failOnce = false;
                        throw new Error("once");
                    }
                    return v;
                });
                R.createRenderEffect(() => log.push(`effect ${m()}`));
            });
            try {
                R.flush(() => {
                    setX(1);
                    log.push(`read ${m()}`);
                });
            } catch (e) {
                log.push(`flush ${e.message}`);
            }
            // A subsequent explicit read retries and recovers; downstream effects flush on the next round.
            log.push(`retry ${m()}`);
            R.flush();
            return log;
        "#),
        r#"["run 0","effect 0","run 1","read 0","flush once","run 1","retry 1","effect 1"]"#
    );
    // If a child cleanup during failure rollback writes a valid signal and
    // reads the memo to recover it, the outer failure must not mark it failed again.
    assert_eq!(
        run(r#"
            const [s, setS] = R.createSignal(0);
            const log = [];
            let m;
            R.createRoot(() => {
                m = R.createMemo((prev) => {
                    const n = s();
                    if (n === 1) {
                        R.createRenderEffect(() => {
                            R.onCleanup(() => {
                                setS(2);
                                log.push(m());
                            });
                        });
                        throw new Error("boom");
                    }
                    return (prev ?? 0) + n;
                });
                m();
            });
            try { R.flush(() => setS(1)); } catch (_) {}
            return [log, m(), m()];
        "#),
        "[[2],2,2]"
    );
    // Re-entrant runs within the same round: a superseded outer run must not
    // overwrite an inner failure (inner fails, outer succeeds) or tear down an
    // inner success's owned effects (inner succeeds, outer fails).
    assert_eq!(
        run(r#"
            const [s, setS] = R.createSignal(0);
            let m;
            R.createRoot(() => {
                m = R.createMemo(() => {
                    const v = s();
                    if (v === 1) {
                        setS(2);
                        R.untrack(m);
                        return 1;
                    }
                    if (v === 2) throw new Error("inner");
                    return v;
                });
                m();
            });
            const log = [];
            try { R.flush(() => setS(1)); } catch (e) { log.push("set:" + e.message); }
            try { log.push("read:" + m()); } catch (e) { log.push("read:" + e.message); }
            return log;
        "#),
        r#"["set:inner","read:inner"]"#
    );
    assert_eq!(
        run(r#"
            const [s, setS] = R.createSignal(0);
            const [tick, setTick] = R.createSignal(0);
            const log = [];
            let m;
            R.createRoot(() => {
                m = R.createMemo(() => {
                    const v = s();
                    if (v === 1) {
                        setS(2);
                        R.untrack(m);
                        // Superseded outer run creating an effect before throwing
                        // must run under DISPOSED so the obsolete effect does not
                        // stay attached to the inner run.
                        R.createRenderEffect(() => log.push("obsolete:" + tick()));
                        throw new Error("outer");
                    }
                    if (v === 2) {
                        R.createRenderEffect(() => log.push("live:" + tick()));
                    }
                    return v;
                });
                m();
            });
            try { R.flush(() => setS(1)); } catch (e) { log.push("set:" + e.message); }
            R.flush(() => setTick(1));
            log.push("val:" + m());
            return log;
        "#),
        r#"["live:0","set:outer","live:1","val:2"]"#
    );
    // Writing an unrelated signal whose derived memo did not change must not
    // re-run or rethrow a previously failed memo.
    assert_eq!(
        run(r#"
            const [b, setB] = R.createSignal(0);
            const [c, setC] = R.createSignal(0);
            const log = [];
            R.createRoot(() => {
                const failed = R.createMemo(() => {
                    const n = b();
                    if (n === 1) throw new Error("boom");
                    return n;
                });
                const parity = R.createMemo(() => c() % 2);
                R.createRenderEffect(() => {
                    log.push(`${failed()}:${parity()}`);
                });
            });
            try { R.flush(() => setB(1)); } catch (e) { log.push(`caught ${e.message}`); }
            // c: 0 -> 2 keeps parity 0, so the effect does not re-run and setC must not throw.
            R.flush(() => setC(2));
            R.flush(() => setB(2));
            return log;
        "#),
        r#"["0:0","caught boom","2:0"]"#
    );
    // Failing inside a batch and writing a valid value in the same batch
    // must commit the recovered value.
    assert_eq!(
        run(r#"
            const [s, setS] = R.createSignal(0);
            let m;
            R.createRoot(() => {
                m = R.createMemo(() => {
                    const n = s();
                    if (n === 1) throw new Error("batch boom");
                    return n;
                });
                m();
            });
            try {
                R.flush(() => {
                    setS(1);
                    try { m(); } catch (_) {}
                    setS(2);
                });
            } catch (_) {}
            return [s(), m()];
        "#),
        "[2,2]"
    );
    // A previously failed memo must not block indirect upstream invalidation
    // from propagating to downstream memos inside a batch.
    assert_eq!(
        run(r#"
            const [x, setX] = R.createSignal(0);
            let c;
            R.createRoot(() => {
                const a = R.createMemo(() => x());
                const b = R.createMemo(() => {
                    const n = a();
                    if (n === 1) throw new Error("chain boom");
                    return n;
                });
                c = R.createMemo(() => b() + 10);
                c();
            });
            try { R.flush(() => setX(1)); } catch (_) {}
            let readInside;
            R.flush(() => {
                setX(2);
                readInside = c();
            });
            return [readInside, c()];
        "#),
        "[12,12]"
    );
}

#[test]
fn caught_heap_exhaustion_still_fails_the_execution_entry() {
    let mut runtime = boot(RuntimeLimits {
        heap_bytes: 2 << 20,
        ..RuntimeLimits::default()
    });
    let error = runtime
        .eval_script(
            "try { new ArrayBuffer(64 * 1024 * 1024); } catch (_) {}",
            "caught-oom.js",
        )
        .expect_err("an allocator denial survives JavaScript catch");
    assert!(error.message.contains("out of memory"), "{error}");
    assert_eq!(
        runtime
            .memory_detail()
            .expect("heap telemetry")
            .malloc_limit,
        2 << 20
    );
    assert!(runtime.eval_script("1 + 1", "after-oom.js").is_err());
}

#[test]
fn error_boundary_renders_the_fallback_and_can_reset() {
    let runtime = boot(RuntimeLimits::default());
    let result: String = eval(
        &runtime,
        r#"
        (() => {
            let failed = true, reset;
            const view = N.ErrorBoundary({
                children() {
                    if (failed) throw new Error("broken");
                    return "children";
                },
                fallback(error, retry) {
                    reset = retry;
                    return error.message;
                },
            });
            const first = view();
            failed = false;
            reset();
            return first + "/" + view();
        })()
    "#,
    );
    assert_eq!(result, "broken/children");
}

#[test]
fn resource_settles_a_promise_and_aborts_superseded_loads() {
    let mut runtime = boot(RuntimeLimits::default());
    runtime
        .eval_script(
            r#"
        R.createRoot(dispose => {
            globalThis.dispose = dispose;
            globalThis.source = N.signal(1);
            globalThis.loads = [];
            globalThis.result = N.resource(source, (value, { signal }) => {
                let resolve;
                const promise = new Promise(done => { resolve = done; });
                loads.push({ signal, resolve, value });
                return promise;
            });
        });
        source.set(2);
        if (loads.length !== 1 || loads[0].signal.aborted) throw Error("deferred load state");
        N.flush();
        if (loads.length !== 2 || !loads[0].signal.aborted || !result.loading()) throw Error("load state");
        loads[0].resolve(10);
        loads[1].resolve(20);
    "#,
            "resource.js",
        )
        .expect("start and supersede a resource load");
    runtime
        .checkpoint(|ctx| panic!("resource job: {:?}", ctx.catch()))
        .expect("settle resource loads");
    assert!(eval::<bool>(
        &runtime,
        "result() === 20 && result.state() === 'ready' && !result.loading()"
    ));
    runtime
        .eval_script("dispose()", "dispose.js")
        .expect("dispose the resource root");
}

#[test]
fn host_paint_phase_tracks_reads_and_rejects_writes() {
    let runtime = boot(RuntimeLimits::default());
    runtime.extension().with(|ctx| -> rquickjs::Result<()> {
        ctx.eval::<(), _>("globalThis.signal = N.signal(1); globalThis.paint = () => { signal(); signal.set(99); };")?;
        let paint: Function = ctx.globals().get("paint")?;
        let (root, registered) = r::with_root(&ctx, || r::paint_effect(&ctx, &paint))?;
        registered?;
        assert!(r::has_paints(&ctx)?);
        assert!(!r::take_paint_blocked(&ctx)?);
        r::run_paints(&ctx)?;
        assert!(r::take_paint_blocked(&ctx)?);
        assert!(!r::is_painting(&ctx)?);
        assert_eq!(ctx.eval::<i32, _>("signal()")?, 1);
        let signal: Function = ctx.globals().get("signal")?;
        r::write(&ctx, signal.as_value(), &Value::new_int(ctx.clone(), 2))?;
        assert!(r::has_paints(&ctx)?);
        r::dispose_owner(&ctx, root.expect("live paint root"))?;
        r::collect_and_compact(&ctx)?;
        r::run_paints(&ctx)?;
        assert!(!r::take_paint_blocked(&ctx)?);
        Ok(())
    }).expect("host paint lifecycle");
}

#[test]
fn a_disposed_memo_keeps_its_value_while_its_cyclic_handle_survives() {
    let mut runtime = boot(RuntimeLimits::default());
    let (before, _) = slots(&runtime);
    runtime
        .eval_script(
            r#"
            R.createRoot(dispose => {
                const memo = N.computed(() => ({}));
                memo().memo = memo;
                globalThis.memo = memo;
                globalThis.weakMemo = new WeakRef(memo);
                dispose();
            });
            "#,
            "held-memo.js",
        )
        .expect("dispose memo owner but keep its handle");
    runtime.run_gc().expect("collect with a surviving handle");
    assert_eq!(slots(&runtime).0, before + 1);
    assert!(eval::<bool>(&runtime, "memo().memo === memo"));
    runtime
        .eval_script("globalThis.memo = undefined", "release-memo.js")
        .expect("release the memo handle");
    runtime.run_gc().expect("collect the memo cycle");
    assert_eq!(slots(&runtime).0, before);
    assert!(eval::<bool>(&runtime, "weakMemo.deref() === undefined"));
}

#[test]
fn cyclic_custom_equality_reenters_the_graph_and_is_collected() {
    let mut runtime = boot(RuntimeLimits::default());
    let (before, _) = slots(&runtime);
    runtime
        .eval_script(
            r#"
            R.createRoot(dispose => {
                let signalCalls = 0, memoCalls = 0;
                const signal = N.signal(0, {
                    equals(previous, next) {
                        if (signal() !== previous) throw Error("signal re-entry");
                        ++signalCalls;
                        if (next === 1) signal.set(2);
                        return previous === next;
                    },
                });
                const source = N.signal(3);
                const memo = N.computed(() => source(), {
                    equals(previous, next) {
                        if (memo() !== previous) throw Error("memo re-entry");
                        ++memoCalls;
                        signal.set(next);
                        return previous === next;
                    },
                });
                signal.set(1);
                if (signal() !== 1 || signalCalls !== 2) throw Error("nested signal write");
                source.set(4);
                if (memo() !== 4 || memoCalls !== 1 || signal() !== 4) {
                    throw Error("memo comparison");
                }
                globalThis.weakSignal = new WeakRef(signal);
                globalThis.weakMemo = new WeakRef(memo);
                dispose();
            });
            "#,
            "equals-cycles.js",
        )
        .expect("run comparisons and release their owner");
    runtime.run_gc().expect("collect the comparison cycles");
    assert_eq!(slots(&runtime).0, before);
    assert!(eval::<bool>(
        &runtime,
        "weakSignal.deref() === undefined && weakMemo.deref() === undefined"
    ));
}

#[test]
fn reentrant_memo_equality_keeps_the_value_from_the_newer_computation() {
    assert_eq!(
        run(r#"
            const source = N.signal(0);
            const memo = N.computed(() => source(), {
                equals(previous, next) {
                    if (next === 1) {
                        source.set(2);
                        if (memo() !== 2) throw Error("reentrant memo value");
                    }
                    return previous === next;
                },
            });
            source.set(1);
            return memo();
        "#),
        "2"
    );
}

#[test]
fn cyclic_resources_are_collected_after_their_owner_is_disposed() {
    let mut runtime = boot(RuntimeLimits::default());
    let (before, _) = slots(&runtime);
    runtime
        .eval_script(
            r#"
            R.createRoot(dispose => {
                const resource = N.resource(() => ({ resource: () => resource }));
                if (resource().resource() !== resource) throw Error("missing cycle");
                globalThis.weakResource = new WeakRef(resource);
                dispose();
            });
            "#,
            "resource-cycle.js",
        )
        .expect("make and dispose a cyclic resource");
    runtime.run_gc().expect("collect the resource cycle");
    assert_eq!(slots(&runtime).0, before);
    assert!(eval::<bool>(&runtime, "weakResource.deref() === undefined"));
}

#[test]
fn resource_settlement_flushes_error_boundary_before_the_next_js_entry() {
    let mut runtime = boot(RuntimeLimits::default());
    runtime
        .eval_script(
            r#"
            globalThis.fallbacks = [];
            R.createRoot(dispose => {
                globalThis.dispose = dispose;
                const resource = N.resource(() => new Promise(resolve => {
                    globalThis.resolve = resolve;
                }));
                globalThis.view = N.ErrorBoundary({
                    children() {
                        R.createRenderEffect(() => {
                            if (resource() === 42) throw Error("async load failed");
                        });
                        return "loading";
                    },
                    fallback(error) {
                        fallbacks.push(error.message);
                        return "recovered";
                    },
                });
            });
            if (view() !== "loading") throw Error("unexpected initial view");
            resolve(42);
            "#,
            "resource-boundary.js",
        )
        .expect("queue resource settlement");
    runtime
        .checkpoint(|ctx| panic!("resource job: {:?}", ctx.catch()))
        .expect("deliver the async rejection to the boundary");
    assert_eq!(
        eval::<String>(&runtime, "JSON.stringify(fallbacks)"),
        r#"["async load failed"]"#
    );
    assert_eq!(eval::<String>(&runtime, "view()"), "recovered");
    runtime
        .eval_script("dispose()", "dispose.js")
        .expect("dispose the boundary root");
}

#[test]
fn default_equality_matches_javascript_strict_equality() {
    assert_eq!(
        run(r#"
            const signal = N.signal(+0);
            const symbol = Symbol("same");
            const values = [];
            const dispose = R.createRoot(dispose => {
                R.createRenderEffect(() => {
                    const value = signal();
                    values.push(Object.is(value, +0) ? "+0" : String(value));
                });
                return dispose;
            });
            for (const value of [-0, NaN, NaN, 9007199254740993n, 9007199254740993n,
                                 9007199254740994n, symbol, symbol, Symbol("same")]) {
                N.flush(() => signal.set(value));
            }
            dispose();
            return values;
        "#),
        r#"["+0","NaN","NaN","9007199254740993","9007199254740994","Symbol(same)","Symbol(same)"]"#
    );
}

#[test]
fn bound_methods_of_a_collected_signal_ignore_reused_slots() {
    let mut runtime = boot(RuntimeLimits::default());
    let (before, _) = slots(&runtime);
    runtime
        .eval_script(
            r#"
            (() => {
                const signal = N.signal(1);
                signal.set({ signal });
                globalThis.deadSet = signal.set;
                globalThis.deadUpdate = signal.update;
            })();
            "#,
            "dead-signal.js",
        )
        .expect("keep methods of a cyclic signal");
    runtime.run_gc().expect("collect the dead signal");
    assert_eq!(slots(&runtime).0, before);
    assert!(eval::<bool>(
        &runtime,
        r#"
        (() => {
            const replacement = N.signal(2);
            const result = deadSet(3);
            const updated = deadUpdate(() => { throw Error("dead updater was called"); });
            return result === undefined && updated === undefined && replacement() === 2;
        })()
        "#
    ));
}

#[test]
fn host_slot_checks_the_pointee_type_and_clears() {
    let runtime = boot(RuntimeLimits::default());
    let mut state = 17_u32;
    let pointer = std::ptr::from_mut(&mut state);
    runtime
        .extension()
        .with(|ctx| -> rquickjs::Result<()> {
            assert!(r::host_slot::<u32>(&ctx).is_null());
            // SAFETY: state lives until after this context clears the slot.
            unsafe { r::set_host_slot(&ctx, pointer)? };
            assert_eq!(r::host_slot::<u32>(&ctx), pointer);
            assert!(r::host_slot::<i32>(&ctx).is_null());
            r::clear_host_slot(&ctx)?;
            assert!(r::host_slot::<u32>(&ctx).is_null());
            Ok(())
        })
        .expect("typed host slot");
}

#[test]
fn create_root_propagates_errors_reading_or_converting_callback_length() {
    assert_eq!(
        run(r#"
            const log = [];
            const callback = () => log.push("callback ran");
            const getFails = new Proxy(callback, {
                get() { throw new Error("length getter"); },
            });
            const convertFails = new Proxy(callback, {
                get() {
                    return { valueOf() { throw new Error("length conversion"); } };
                },
            });
            for (const fn of [getFails, convertFails]) {
                try { R.createRoot(fn); } catch (error) { log.push(error.message); }
            }
            return log;
        "#),
        r#"["length getter","length conversion"]"#
    );
}

#[test]
fn microtask_mode_auto_batches_writes_into_one_checkpoint_job() {
    let mut runtime = boot(RuntimeLimits::default());
    runtime
        .eval_script(
            r#"
            globalThis.log = [];
            globalThis.a = N.signal(0);
            globalThis.b = N.signal(0);
            globalThis.doubled = N.computed(() => a() * 2);
            R.createRoot(() => {
                N.effect(() => {
                    log.push(`run ${a()} ${b()} ${doubled()}`);
                });
            });
            a.set(1);
            a.set(2);
            b.set(3);
            if (doubled() !== 4) throw Error(`lazy memo read: ${doubled()}`);
            "#,
            "auto-batch.js",
        )
        .expect("enqueue microtask flush");
    assert_eq!(
        eval::<String>(&runtime, "JSON.stringify(log)"),
        r#"["run 0 0 0"]"#
    );
    assert!(runtime.jobs_pending());
    assert!(
        runtime
            .extension()
            .with(|ctx| r::has_pending(&ctx))
            .expect("has pending")
    );
    assert_eq!(
        runtime
            .extension()
            .with(|ctx| r::take_flush_count(&ctx))
            .expect("flush count before checkpoint"),
        0
    );

    runtime
        .checkpoint(|ctx| panic!("unexpected flush error: {:?}", ctx.catch()))
        .expect("drain microtask flush");
    assert_eq!(
        eval::<String>(&runtime, "JSON.stringify(log)"),
        r#"["run 0 0 0","run 2 3 4"]"#
    );
    assert!(!runtime.jobs_pending());
    assert!(
        !runtime
            .extension()
            .with(|ctx| r::has_pending(&ctx))
            .expect("pending cleared")
    );
    assert_eq!(
        runtime
            .extension()
            .with(|ctx| r::take_flush_count(&ctx))
            .expect("flush count after checkpoint"),
        1
    );
}

#[test]
fn host_scheduled_mode_defers_without_enqueueing_jobs() {
    let mut runtime = boot(RuntimeLimits::default());
    runtime
        .extension()
        .with(|ctx| r::set_flush_mode(&ctx, r::FlushMode::HostScheduled))
        .expect("enable host-scheduled mode");
    runtime
        .eval_script(
            r#"
            globalThis.log = [];
            globalThis.s = N.signal(0);
            R.createRoot(() => {
                N.effect(() => {
                    log.push(s());
                });
            });
            s.set(1);
            s.set(2);
            "#,
            "host-scheduled.js",
        )
        .expect("write signals in host-scheduled mode");
    assert!(!runtime.jobs_pending());
    assert!(
        runtime
            .extension()
            .with(|ctx| r::has_pending(&ctx))
            .expect("has pending")
    );
    assert_eq!(eval::<String>(&runtime, "JSON.stringify(log)"), "[0]");

    runtime
        .checkpoint(|ctx| panic!("unexpected job error: {:?}", ctx.catch()))
        .expect("checkpoint should not flush host-scheduled writes");
    assert!(
        runtime
            .extension()
            .with(|ctx| r::has_pending(&ctx))
            .expect("still pending after checkpoint")
    );
    assert_eq!(eval::<String>(&runtime, "JSON.stringify(log)"), "[0]");

    runtime
        .extension()
        .with(|ctx| r::flush(&ctx))
        .expect("host flush");
    assert_eq!(eval::<String>(&runtime, "JSON.stringify(log)"), "[0,2]");
    assert!(
        !runtime
            .extension()
            .with(|ctx| r::has_pending(&ctx))
            .expect("pending cleared")
    );
    assert_eq!(
        runtime
            .extension()
            .with(|ctx| r::take_flush_count(&ctx))
            .expect("flush count"),
        1
    );
}

#[test]
fn flush_js_accepts_no_args_or_callback_and_rejects_invalid_args() {
    assert_eq!(
        run(r#"
            const log = [];
            const s = N.signal(1);
            R.createRoot(() => {
                N.effect(() => log.push(s()));
            });
            s.set(2);
            const emptyResult = N.flush();
            const callbackResult = N.flush(() => {
                s.set(3);
                return 42;
            });
            let errorName = "";
            try {
                N.flush(123);
            } catch (error) {
                errorName = error.name;
            }
            return { log, emptyResult: String(emptyResult), callbackResult, errorName };
        "#),
        r#"{"log":[1,2,3],"emptyResult":"undefined","callbackResult":42,"errorName":"TypeError"}"#
    );
}
