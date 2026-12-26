//! Integration coverage for native reactive classes.

#![allow(
    clippy::expect_used,
    unsafe_code,
    reason = "test assertions and an exclusive VM handoff"
)]

use impasto_javascript::runtime::{Runtime, RuntimeLimits, extension::reactive as r};
use rquickjs::{FromJs, Function, Object, Value};

fn boot(limits: RuntimeLimits) -> Runtime {
    let runtime = Runtime::builder()
        .limits(limits)
        .build()
        .expect("reactive runtime");
    runtime
        .extension()
        .with(|ctx| {
            let api = r::install(&ctx)?;
            api.set(
                "renderEffect",
                Function::new(ctx.clone(), test_render_effect)?,
            )?;
            ctx.globals().set("N", api)
        })
        .expect("install reactive functions");
    runtime
}

fn test_render_effect<'js>(
    ctx: rquickjs::Ctx<'js>,
    callback: Function<'js>,
) -> rquickjs::Result<()> {
    r::render_effect(&ctx, &callback).map(drop)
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
                const get = N.signal(i);
                const set = get.set;
                set([get, set]);
            }
        })();
    "#,
            "setter-cycles.js",
        )
        .expect("bound setter cycles");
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
        N.root(dispose => {
            globalThis.dispose = dispose;
            const m = N.computed(() => ({ n: 1 }));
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
            N.root(dispose => {{
                globalThis.dispose = dispose;
                globalThis.trigger = N.signal(false);
                N.ErrorBoundary({{
                    children() {{
                        const a = N.{first}(() => {{ if (trigger() && spin) for (;;) {{}} }});
                        const b = N.{first}(() => {{ if (trigger()) trace += 'second'; }});
                        if (typeof a === 'function') N.renderEffect(() => a());
                        if (typeof b === 'function') N.renderEffect(() => b());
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
    for (module, factory) in [("N", "signal"), ("N", "computed"), ("N", "resource")] {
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
            N.root(dispose => {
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
            const a = N.signal(1);
            const b = N.computed(() => a() * 2);
            const c = N.computed(() => a() + 1);
            const log = [];
            N.root(() => N.renderEffect(() => log.push(`${b()}/${c()}`)));
            a.set(2);
            N.flush();
            // Read inside an explicit flush: memos are current before it ends.
            N.flush(() => { a.set(3); log.push(`read ${b()}`); });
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
            const a = N.signal(0);
            const m = N.computed(() => {
                if (a() === 1) throw new Error("failed once");
                return a() * 10;
            });
            const log = [];
            N.root(() => N.renderEffect(() => log.push(m())));
            for (const v of [1, 2, 3]) {
                try { N.flush(() => a.set(v)); } catch (e) { log.push(e.message); }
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
            const a = N.signal(0);
            const b = N.signal(0);
            const c = N.signal({}, { equals: false });
            const d = N.signal(1, { equals: (x, y) => x % 2 === y % 2 });
            const log = [];
            N.root(() => {
                N.renderEffect(() => log.push(`ab ${a()} ${N.untracked(b)}`));
                N.renderEffect(() => { c(); log.push("c"); });
                N.renderEffect(() => log.push(`d ${d()}`));
            });
            N.flush(() => { a.set(1); a.set(2); b.set(5); });
            N.flush(() => b.set(6));
            N.flush(() => c.set(c()));
            N.flush(() => d.set(3));
            N.flush(() => d.set(4));
            return log;
        "#),
        r#"["ab 0 0","c","d 1","ab 2 5","c","d 4"]"#
    );
}

#[test]
fn owners_clean_up_and_dispose_what_they_own() {
    assert_eq!(
        run(r#"
            const show = N.signal(true);
            const n = N.signal(0);
            const log = [];
            const dispose = N.root((dispose) => {
                N.renderEffect(() => {
                    if (!show()) return;
                    N.cleanup(() => log.push("outer cleanup"));
                    N.renderEffect(() => {
                        log.push(`inner ${n()}`);
                        N.cleanup(() => log.push(`inner cleanup ${n()}`));
                    });
                });
                return dispose;
            });
            N.flush(() => n.set(1));
            N.flush(() => show.set(false));
            N.flush(() => n.set(2));
            N.flush(() => show.set(true));
            dispose();
            N.flush(() => n.set(3));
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
            const context = N.context(undefined);
            const log = [];
            let owner;
            N.root(() => context.Provider({ value: "root", children() {
                log.push(`render ${context()}`);
                context.Provider({ value: "inner", children() { owner = N.owner(); } });
                N.effect(() => log.push("user after render"));
                N.renderEffect(() => log.push("render 2"));
            }}));
            N.withOwner(owner, () => log.push(`with owner ${context()}`));
            log.push(`outside ${context()}`);
            return log;
        "#),
        r#"["render root","render 2","user after render","with owner inner","outside undefined"]"#
    );
}

#[test]
fn a_throwing_effect_throws_from_the_write_and_the_graph_goes_on() {
    assert_eq!(
        run(r#"
            const a = N.signal(0);
            const log = [];
            N.root(() => {
                N.renderEffect(() => { if (a() === 1) throw new Error("boom"); log.push(`ok ${a()}`); });
                N.renderEffect(() => log.push(`other ${a()}`));
            });
            try { N.flush(() => a.set(1)); } catch (e) { log.push(`caught ${e.message}`); }
            N.flush(() => a.set(2));
            return log;
        "#),
        r#"["ok 0","other 0","other 1","caught boom","ok 2","other 2"]"#
    );
}

#[test]
fn a_throwing_memo_retries_on_read_and_recovers_on_write() {
    assert_eq!(
        run(r#"
            const a = N.signal(0);
            const log = [];
            let value;
            N.root(() => {
                value = N.computed(() => {
                    const n = a();
                    if (n === 1) throw new Error("memo boom");
                    return n * 2;
                });
                const derived = N.computed(() => value() + 1);
                N.renderEffect(() => log.push(`value ${derived()}`));
            });
            try { N.flush(() => a.set(1)); } catch (e) { log.push(`caught ${e.message}`); }
            // A lazy read of the unchanged failing memo still throws;
            // it must not silently return its last successful value.
            try { value(); } catch (e) { log.push(`read ${e.message}`); }
            N.flush(() => a.set(2));
            return log;
        "#),
        r#"["value 1","caught memo boom","read memo boom","value 5"]"#
    );
    // A transient error commits and caches its recovered value on direct read
    // without needing another signal write.
    assert_eq!(
        run(r#"
            const a = N.signal(0);
            let failOnce = true;
            let m;
            N.root(() => {
                m = N.computed(() => {
                    const n = a();
                    if (n === 1 && failOnce) {
                        failOnce = false;
                        throw new Error("transient");
                    }
                    return n;
                });
                m();
            });
            try { a.set(1); m(); } catch (_) {}
            return [m(), m()];
        "#),
        "[1,1]"
    );
    // A PENDING + failed memo whose upstream memo stayed equal still retries on direct read.
    assert_eq!(
        run(r#"
            const x = N.signal(0);
            let failOnce = true;
            let m;
            N.root(() => {
                const p = N.computed(() => x() % 2);
                m = N.computed(() => {
                    const v = p();
                    if (v === 1 && failOnce) {
                        failOnce = false;
                        throw new Error("pending boom");
                    }
                    return v;
                });
                m();
            });
            try { x.set(1); m(); } catch (_) {}
            const log = [];
            N.flush(() => {
                x.set(3);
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
            const s = N.signal(0);
            const log = [];
            let m;
            N.root(() => {
                m = N.computed(() => {
                    const n = s();
                    log.push("run");
                    if (n === 1) {
                        N.renderEffect(() => {
                            N.cleanup(() => {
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
            try { s.set(1); m(); } catch (e) { log.push(e.message); }
            return log;
        "#),
        r#"["run","run","cleanup","boom"]"#
    );
    // A single explicit read of a PENDING memo whose upstream changed and fails
    // must run once (not implicitly retry on the freshly set failed flag in the same read).
    assert_eq!(
        run(r#"
            const x = N.signal(0);
            let failOnce = true;
            const log = [];
            let m;
            N.root(() => {
                const p = N.computed(() => x());
                m = N.computed(() => {
                    const v = p();
                    log.push(`run ${v}`);
                    if (v === 1 && failOnce) {
                        failOnce = false;
                        throw new Error("once");
                    }
                    return v;
                });
                N.renderEffect(() => log.push(`effect ${m()}`));
            });
            try {
                N.flush(() => {
                    x.set(1);
                    log.push(`read ${m()}`);
                });
            } catch (e) {
                log.push(`flush ${e.message}`);
            }
            // A subsequent explicit read retries and recovers; downstream effects flush on the next round.
            log.push(`retry ${m()}`);
            N.flush();
            return log;
        "#),
        r#"["run 0","effect 0","run 1","read 0","flush once","run 1","retry 1","effect 1"]"#
    );
    // If a child cleanup during failure rollback writes a valid signal and
    // reads the memo to recover it, the outer failure must not mark it failed again.
    assert_eq!(
        run(r#"
            const s = N.signal(0);
            const log = [];
            let m;
            N.root(() => {
                m = N.computed((prev) => {
                    const n = s();
                    if (n === 1) {
                        N.renderEffect(() => {
                            N.cleanup(() => {
                                s.set(2);
                                log.push(m());
                            });
                        });
                        throw new Error("boom");
                    }
                    return (prev ?? 0) + n;
                });
                m();
            });
            try { N.flush(() => { s.set(1); m(); }); } catch (_) {}
            return [log, m(), m()];
        "#),
        "[[2],2,2]"
    );
    // Re-entrant runs within the same round: a superseded outer run must not
    // overwrite an inner failure (inner fails, outer succeeds) or tear down an
    // inner success's owned effects (inner succeeds, outer fails).
    assert_eq!(
        run(r#"
            const s = N.signal(0);
            let m;
            N.root(() => {
                m = N.computed(() => {
                    const v = s();
                    if (v === 1) {
                        s.set(2);
                        N.untracked(m);
                        return 1;
                    }
                    if (v === 2) throw new Error("inner");
                    return v;
                });
                m();
            });
            const log = [];
            try { N.flush(() => { s.set(1); m(); }); } catch (e) { log.push("set:" + e.message); }
            try { log.push("read:" + m()); } catch (e) { log.push("read:" + e.message); }
            return log;
        "#),
        r#"["set:inner","read:inner"]"#
    );
    assert_eq!(
        run(r#"
            const s = N.signal(0);
            const tick = N.signal(0);
            const log = [];
            let m;
            N.root(() => {
                m = N.computed(() => {
                    const v = s();
                    if (v === 1) {
                        s.set(2);
                        N.untracked(m);
                        // Superseded outer run creating an effect before throwing
                        // must run under DISPOSED so the obsolete effect does not
                        // stay attached to the inner run.
                        N.renderEffect(() => log.push("obsolete:" + tick()));
                        throw new Error("outer");
                    }
                    if (v === 2) {
                        N.renderEffect(() => log.push("live:" + tick()));
                    }
                    return v;
                });
                m();
            });
            try { N.flush(() => { s.set(1); m(); }); } catch (e) { log.push("set:" + e.message); }
            N.flush(() => tick.set(1));
            log.push("val:" + m());
            return log;
        "#),
        r#"["live:0","set:outer","live:1","val:2"]"#
    );
    // Writing an unrelated signal whose derived memo did not change must not
    // re-run or rethrow a previously failed memo.
    assert_eq!(
        run(r#"
            const b = N.signal(0);
            const c = N.signal(0);
            const log = [];
            N.root(() => {
                const failed = N.computed(() => {
                    const n = b();
                    if (n === 1) throw new Error("boom");
                    return n;
                });
                const parity = N.computed(() => c() % 2);
                N.renderEffect(() => {
                    log.push(`${failed()}:${parity()}`);
                });
            });
            try { N.flush(() => b.set(1)); } catch (e) { log.push(`caught ${e.message}`); }
            // c: 0 -> 2 keeps parity 0, so the effect does not re-run and setC must not throw.
            N.flush(() => c.set(2));
            N.flush(() => b.set(2));
            return log;
        "#),
        r#"["0:0","caught boom","2:0"]"#
    );
    // Failing inside a batch and writing a valid value in the same batch
    // must commit the recovered value.
    assert_eq!(
        run(r#"
            const s = N.signal(0);
            let m;
            N.root(() => {
                m = N.computed(() => {
                    const n = s();
                    if (n === 1) throw new Error("batch boom");
                    return n;
                });
                m();
            });
            try {
                N.flush(() => {
                    s.set(1);
                    try { m(); } catch (_) {}
                    s.set(2);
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
            const x = N.signal(0);
            let c;
            N.root(() => {
                const a = N.computed(() => x());
                const b = N.computed(() => {
                    const n = a();
                    if (n === 1) throw new Error("chain boom");
                    return n;
                });
                c = N.computed(() => b() + 10);
                c();
            });
            try { x.set(1); m(); } catch (_) {}
            let readInside;
            N.flush(() => {
                x.set(2);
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
        N.root(dispose => {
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
            N.root(dispose => {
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
            N.root(dispose => {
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
                if (memo() !== 3) throw Error("initial memo");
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
            if (memo() !== 0) throw Error("initial memo");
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
            N.root(dispose => {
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
            N.root(dispose => {
                globalThis.dispose = dispose;
                const resource = N.resource(() => new Promise(resolve => {
                    globalThis.resolve = resolve;
                }));
                globalThis.view = N.ErrorBoundary({
                    children() {
                        N.renderEffect(() => {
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
fn default_equality_matches_javascript_same_value() {
    assert_eq!(
        run(r#"
            const signal = N.signal(+0);
            const symbol = Symbol("same");
            const values = [];
            const dispose = N.root(dispose => {
                N.renderEffect(() => {
                    const value = signal();
                    values.push(Object.is(value, +0) ? "+0" : Object.is(value, -0) ? "-0" : String(value));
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
        r#"["+0","-0","NaN","9007199254740993","9007199254740994","Symbol(same)","Symbol(same)"]"#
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
    use impasto_javascript::runtime::kernel;
    use std::rc::Rc;
    let runtime = boot(RuntimeLimits::default());
    let state = Rc::new(17_u32);
    runtime
        .extension()
        .with(|ctx| -> rquickjs::Result<()> {
            assert!(kernel::try_host::<u32>(&ctx).is_none());
            kernel::install_host(&ctx, &state)?;
            assert_eq!(kernel::host::<u32>(&ctx)?.as_ref(), &17);
            assert!(kernel::try_host::<i32>(&ctx).is_none());
            kernel::clear_host(&ctx)?;
            assert!(kernel::try_host::<u32>(&ctx).is_none());
            Ok(())
        })
        .expect("typed host slot");
}

#[test]
fn root_owns_and_disposes_callbacks_regardless_of_arity() {
    assert_eq!(
        run(r#"
            const log = [];
            let owner;
            N.root(new Proxy((...args) => {
                owner = N.owner();
                N.cleanup(() => log.push("disposed"));
                args[0]();
            }, {
                get() { throw new Error("root must not read callback properties"); },
            }));
            N.withOwner(owner, () => log.push(N.owner() === undefined));
            return log;
        "#),
        r#"["disposed",true]"#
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
            N.root(() => {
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
            N.root(() => {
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
            N.root(() => {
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

#[test]
fn synchronous_error_boundary_resets_stop_and_report_an_error() {
    let mut runtime = boot(RuntimeLimits::default());
    let error = runtime
        .eval_script(
            r#"
            N.ErrorBoundary({
                children() { throw Error("child failed"); },
                fallback(_, reset) { reset(); },
            });
            "#,
            "reset.js",
        )
        .expect_err("a repeatedly failing boundary reaches the synchronous reset limit");
    assert!(
        error
            .message
            .contains("too many reactive error boundary resets"),
        "{error}"
    );
    runtime
        .eval_script("N.flush()", "recover.js")
        .expect("the boundary queue was drained");
}

#[test]
fn selector_notifies_only_previous_and_next_keys_and_collects_cleanly() {
    let mut runtime = boot(RuntimeLimits::default());
    let (before, _) = slots(&runtime);
    runtime
        .eval_script(
            r#"
            N.root(dispose => {
                globalThis.dispose = dispose;
                const selected = N.signal(0);
                const isSelected = N.selector(selected);
                globalThis.selected = selected;
                globalThis.isSelected = isSelected;
                globalThis.runs = 0;
                const states = [];
                for (let i = 0; i < 200; i++) {
                    const key = i;
                    N.renderEffect(() => {
                        runs++;
                        states[key] = isSelected(key);
                    });
                }
                globalThis.states = states;
                globalThis.weakSel = new WeakRef(isSelected);
            });
            "#,
            "selector-setup.js",
        )
        .expect("setup selector");
    assert_eq!(eval::<u32>(&runtime, "runs"), 200);
    assert!(eval::<bool>(
        &runtime,
        "states[0] === true && states[42] === false"
    ));

    // Changing 0 -> 42 must re-run ONLY keys 0 and 42 (2 runs, not 200!).
    runtime
        .eval_script("N.flush(() => selected.set(42));", "select-42.js")
        .expect("select 42");
    assert_eq!(eval::<u32>(&runtime, "runs"), 202);
    assert!(eval::<bool>(
        &runtime,
        "states[0] === false && states[42] === true"
    ));

    // Writing same key 42 again notifies 0 subscribers.
    runtime
        .eval_script("N.flush(() => selected.set(42));", "select-42-again.js")
        .expect("select 42 again");
    assert_eq!(eval::<u32>(&runtime, "runs"), 202);

    // Glitch-free pull before flush reflects new selection synchronously.
    assert!(eval::<bool>(
        &runtime,
        "(() => { selected.set(99); return !isSelected(42) && isSelected(99); })()"
    ));
    runtime
        .eval_script("N.flush();", "flush-99.js")
        .expect("flush 99");
    assert!(eval::<bool>(
        &runtime,
        "states[42] === false && states[99] === true"
    ));

    // String vs BigInt key distinction ("1" != 1n) and custom comparator.
    assert_eq!(
        run(r#"
            const cur = N.signal("1");
            const is = N.selector(cur);
            const log = [];
            const stop = N.root(stop => {
                N.renderEffect(() => log.push("str:" + is("1")));
                N.renderEffect(() => log.push("big:" + is(1n)));
                return stop;
            });
            N.flush(() => cur.set(1n));
            stop();
            return log;
        "#),
        r#"["str:true","big:false","str:false","big:true"]"#
    );

    // Disposing the root releases all per-key signals and allows GC of the selector.
    runtime
        .eval_script(
            "dispose(); globalThis.isSelected = null; globalThis.selected = null;",
            "selector-dispose.js",
        )
        .expect("dispose selector");
    runtime.run_gc().expect("collect selector");
    assert!(eval::<bool>(&runtime, "weakSel.deref() === undefined"));
    assert_eq!(slots(&runtime).0, before);
}

#[test]
fn store_tracks_leaf_fields_reconciles_keyed_arrays_produces_and_collects() {
    let mut runtime = boot(RuntimeLimits::default());
    let (before, _) = slots(&runtime);
    runtime
        .eval_script(
            r#"
            N.root(dispose => {
                globalThis.dispose = dispose;
                const [state, setState] = N.store({
                    user: { name: "Alice", age: 30 },
                    items: [
                        { id: 1, title: "One", unread: 0 },
                        { id: 2, title: "Two", unread: 1 },
                        { id: 3, title: "Three", unread: 2 },
                    ],
                });
                globalThis.state = state;
                globalThis.setState = setState;
                globalThis.counts = { name: 0, age: 0, item2Title: 0, item2Unread: 0, len: 0 };

                N.renderEffect(() => { state.user.name; counts.name++; });
                N.renderEffect(() => { state.user.age; counts.age++; });
                N.renderEffect(() => { state.items[1].title; counts.item2Title++; });
                N.renderEffect(() => { state.items[1].unread; counts.item2Unread++; });
                N.renderEffect(() => { state.items.length; counts.len++; });

                if (!Array.isArray(state.items)) throw Error("store array must pass Array.isArray");
                if (state.user !== state.user) throw Error("child proxy must be referentially stable");
                if (JSON.stringify(state.user) !== '{"name":"Alice","age":30}') {
                    throw Error("JSON.stringify failed: " + JSON.stringify(state.user));
                }
                if (N.unwrap(state).user.name !== "Alice") throw Error("unwrap failed");
                globalThis.weakStore = new WeakRef(state);
            });

            // Setting equal value must NOT trigger any effect.
            N.flush(() => setState("user", "name", "Alice"));
            if (counts.name !== 1) throw Error("equal store set notified");

            // Updating only `user.name` must NOT notify `user.age`.
            N.flush(() => setState("user", "name", "Bob"));
            if (counts.name !== 2 || counts.age !== 1) {
                throw Error("sibling field notified: " + JSON.stringify(counts));
            }

            // Reconcile array where ONLY item id=2 unread changes:
            // title & length must NOT re-run!
            N.flush(() => setState("items", N.reconcile([
                { id: 1, title: "One", unread: 0 },
                { id: 2, title: "Two", unread: 5 },
                { id: 3, title: "Three", unread: 2 },
            ])));
            if (counts.item2Unread !== 2 || counts.item2Title !== 1 || counts.len !== 1) {
                throw Error("reconcile over-notified: " + JSON.stringify(counts));
            }

            // Produce draft mutation (including array push & nested write) batches cleanly.
            N.flush(() => setState(N.produce(draft => {
                draft.user.age = 31;
                draft.items.push({ id: 4, title: "Four", unread: 0 });
            })));
            if (counts.age !== 2 || counts.len !== 2 || state.items.length !== 4) {
                throw Error("produce failed: " + JSON.stringify(counts));
            }

            // Predicate path update:
            N.flush(() => setState("items", item => item.id === 2, "title", "Two!"));
            if (counts.item2Title !== 2 || state.items[1].title !== "Two!") {
                throw Error("predicate setStore failed");
            }

            // Direct mutation on read-only proxy is rejected in strict mode.
            let threw = false;
            try { "use strict"; state.user.name = "Hack"; } catch (_) { threw = true; }
            if (!threw || state.user.name !== "Bob") throw Error("readonly guard failed");
            "#,
            "store-test.js",
        )
        .expect("store test script");

    runtime
        .eval_script(
            "dispose(); globalThis.state = null; globalThis.setState = null;",
            "store-dispose.js",
        )
        .expect("dispose store");
    runtime.run_gc().expect("collect store");
    assert!(eval::<bool>(&runtime, "weakStore.deref() === undefined"));
    assert_eq!(slots(&runtime).0, before);
}

#[test]
fn async_computed_loading_boundary_is_pending_and_error_boundary() {
    let mut runtime = boot(RuntimeLimits::default());
    runtime
        .eval_script(
            r#"
            globalThis.resolvers = [];
            globalThis.aborted = [];
            globalThis.pendingLog = [];
            globalThis.textLog = [];

            N.root(dispose => {
                globalThis.dispose = dispose;
                const userId = N.signal(1);
                globalThis.userId = userId;

                const user = N.computed(() => {
                    const id = userId();
                    let cancelled = false;
                    N.cleanup(() => { cancelled = true; aborted.push(id); });
                    return new Promise((resolve, reject) => {
                        resolvers.push({ id, resolve, reject, cancelled: () => cancelled });
                    });
                });

                const greeting = N.computed(() => "Hello " + user().name);
                globalThis.greeting = greeting;

                globalThis.view = N.ErrorBoundary({
                    fallback(err, reset) {
                        globalThis.resetBoundary = reset;
                        return "ERR:" + err.message;
                    },
                    children() {
                        const loaded = N.Loading({
                            fallback: "LOADING",
                            children() {
                                return greeting();
                            },
                        });
                        return loaded;
                    },
                });
                globalThis.readView = () => {
                    let v = view();
                    while (typeof v === "function") v = v();
                    return v;
                };

                N.renderEffect(() => {
                    pendingLog.push(N.isPending(() => greeting()));
                });
                N.renderEffect(() => {
                    textLog.push(readView());
                });
            });
            "#,
            "async-setup.js",
        )
        .expect("setup async memo + Loading + isPending");

    // 1. Initial load suspends into <Loading fallback="LOADING"> and isPending() is true.
    assert_eq!(eval::<String>(&runtime, "readView()"), "LOADING");
    assert_eq!(
        eval::<String>(&runtime, "JSON.stringify(pendingLog)"),
        "[true]"
    );

    // 2. Resolving first load atomically reveals children and flips isPending to false.
    runtime
        .eval_script("resolvers[0].resolve({ name: 'Alice' });", "resolve-1.js")
        .expect("resolve 1");
    runtime
        .checkpoint(|ctx| panic!("checkpoint 1: {:?}", ctx.catch()))
        .expect("flush 1");
    assert_eq!(eval::<String>(&runtime, "readView()"), "Hello Alice");
    assert_eq!(
        eval::<String>(&runtime, "JSON.stringify(pendingLog)"),
        "[true,false]"
    );

    // 3. Refreshing (userId 1 -> 2): keeps previous view ("Hello Alice", NO Loading flash!)
    //    while isPending flips to true, and cleanup aborts previous run.
    runtime
        .eval_script("N.flush(() => userId.set(2));", "refresh-2.js")
        .expect("refresh 2");
    assert_eq!(eval::<String>(&runtime, "readView()"), "Hello Alice");
    assert_eq!(
        eval::<String>(&runtime, "JSON.stringify(pendingLog)"),
        "[true,false,true]"
    );
    assert_eq!(eval::<String>(&runtime, "JSON.stringify(aborted)"), "[1]");

    // 4. Superseding with userId 3 before userId 2 settles:
    //    resolving stale request 2 must be ignored; resolving 3 updates view & flips isPending to false.
    runtime
        .eval_script("N.flush(() => userId.set(3));", "refresh-3.js")
        .expect("refresh 3");
    runtime
        .eval_script(
            "resolvers[1].resolve({ name: 'StaleBob' }); resolvers[2].resolve({ name: 'Carol' });",
            "resolve-stale-and-fresh.js",
        )
        .expect("resolve 2 and 3");
    runtime
        .checkpoint(|ctx| panic!("checkpoint 2: {:?}", ctx.catch()))
        .expect("flush 2");
    assert_eq!(eval::<String>(&runtime, "readView()"), "Hello Carol");
    assert_eq!(
        eval::<String>(&runtime, "JSON.stringify(pendingLog)"),
        "[true,false,true,false]"
    );

    // 5. Async rejection releases Loading and is caught by enclosing ErrorBoundary.
    runtime
        .eval_script("N.flush(() => userId.set(4));", "refresh-4.js")
        .expect("refresh 4");
    runtime
        .eval_script(
            "resolvers[3].reject(new Error('network boom'));",
            "reject-4.js",
        )
        .expect("reject 4");
    runtime
        .checkpoint(|ctx| panic!("checkpoint 3: {:?}", ctx.catch()))
        .expect("flush 3");
    assert_eq!(eval::<String>(&runtime, "readView()"), "ERR:network boom");

    // 6. Fast path: already-resolved Promise settles synchronously without suspending!
    assert_eq!(
        run(r#"
            const fast = N.computed(() => Promise.resolve(123));
            return [N.isPending(() => fast()), fast()];
        "#),
        "[false,123]"
    );

    runtime
        .eval_script("dispose();", "async-dispose.js")
        .expect("dispose async test");
}

#[test]
fn store_produce_unshift_unwraps_draft_elements_and_tears_down_cleanly() {
    let mut runtime = boot(RuntimeLimits::default());
    runtime
        .eval_script(
            r#"
            const [state, setState] = N.store({
                items: [{ id: 1, status: "pending" }],
            });
            N.flush(() => {
                setState(N.produce((draft) => {
                    draft.items.unshift({ id: 2, status: "pending" });
                }));
            });
            globalThis.readResult = state.items.map((item) => `${item.id}:${item.status}`).join(",");
            "#,
            "store-produce-unshift.js",
        )
        .expect("unshift inside produce should not store revoked draft proxies");
    assert_eq!(
        eval::<String>(&runtime, "readResult"),
        "2:pending,1:pending"
    );
    runtime.run_gc().expect("gc after produce unshift");
}

#[test]
fn store_reconcile_keyed_prepend_preserves_distinct_items_and_proxy_identity() {
    let mut runtime = boot(RuntimeLimits::default());
    runtime
        .eval_script(
            r#"
            const [s, setS] = N.store([{ id: 1, v: "A" }]);
            const firstProxy = s[0];
            N.flush(() => {
                setS(N.reconcile([{ id: 2, v: "B" }, { id: 1, v: "A" }], { key: "id" }));
            });
            globalThis.check = {
                len: s.length,
                id0: s[0].id,
                v0: s[0].v,
                id1: s[1].id,
                v1: s[1].v,
                distinct: s[0] !== s[1],
                keptProxy: s[1] === firstProxy,
            };
            "#,
            "store-reconcile-prepend.js",
        )
        .expect("keyed prepend reconcile");
    assert_eq!(
        eval::<String>(&runtime, "JSON.stringify(check)"),
        r#"{"len":2,"id0":2,"v0":"B","id1":1,"v1":"A","distinct":true,"keptProxy":true}"#
    );
}

#[test]
fn store_reconcile_breaks_cycles_without_stack_overflow() {
    let mut runtime = boot(RuntimeLimits::default());
    runtime
        .eval_script(
            r#"
            const [s, setS] = N.store({ name: "root", child: { name: "nested" } });
            const nextObj = { name: "next" };
            nextObj.child = nextObj;
            N.flush(() => {
                setS(N.reconcile(nextObj));
            });
            const [arr, setArr] = N.store([[]]);
            const cyclicArr = [];
            cyclicArr.push(cyclicArr);
            N.flush(() => {
                setArr(N.reconcile(cyclicArr, { key: null }));
            });
            globalThis.cycleResult = `${s.name}:${s.child.name}:${arr.length}`;
            "#,
            "store-reconcile-cycle.js",
        )
        .expect("cyclic reconcile must terminate cleanly");
    assert_eq!(eval::<String>(&runtime, "cycleResult"), "next:next:1");
}

#[test]
fn store_blocks_proto_pollution() {
    let mut runtime = boot(RuntimeLimits::default());
    runtime
        .eval_script(
            r#"
            const [s, setS] = N.store({ ok: true });
            const payload = JSON.parse('{"__proto__":{"isAdmin":true},"ok":false}');
            const origProto = Object.getPrototypeOf(N.unwrap(s));
            N.flush(() => {
                setS(payload);
            });
            globalThis.protoCheck = {
                sameProto: Object.getPrototypeOf(N.unwrap(s)) === origProto,
                isAdminOnStore: s.isAdmin === true,
                isAdminOnObjectProto: ({}).isAdmin === true,
                ok: s.ok,
            };
            "#,
            "store-proto-pollution.js",
        )
        .expect("proto pollution guard");
    assert_eq!(
        eval::<String>(&runtime, "JSON.stringify(protoCheck)"),
        r#"{"sameProto":true,"isAdminOnStore":false,"isAdminOnObjectProto":false,"ok":false}"#
    );
}

#[test]
fn store_handles_revoked_user_proxy_without_poisoning_context() {
    let mut runtime = boot(RuntimeLimits::default());
    runtime
        .eval_script(
            r#"
            const { proxy, revoke } = Proxy.revocable({ a: 1 }, {});
            revoke();
            const unwrapped = N.unwrap(proxy);
            const [s, setS] = N.store({ item: null });
            N.flush(() => {
                setS("item", proxy);
            });
            globalThis.revokedCheck = unwrapped === proxy && s.item === proxy;
            "#,
            "store-revoked-proxy.js",
        )
        .expect("revoked user proxy must not leak pending exception");
    assert!(eval::<bool>(&runtime, "revokedCheck"));
}

#[test]
fn store_draft_traps_enforce_revocation_notify_define_property_and_respect_freeze() {
    let mut runtime = boot(RuntimeLimits::default());
    runtime
        .eval_script(
            r#"
            const frozen = Object.freeze({ x: 42 });
            const rootObj = { a: 1 };
            Object.defineProperty(rootObj, "frozen", {
                value: frozen,
                writable: false,
                configurable: false,
                enumerable: true,
            });
            const [s, setS] = N.store(rootObj);
            let leakedDraft = null;
            let reads = 0;
            let keysReads = 0;
            let d1 = null;
            let d2 = null;
            const dispose = N.root((d) => {
                N.effect(() => { void s.defProp; reads++; });
                N.effect(() => { void Object.keys(s); keysReads++; });
                return d;
            });

            let frozenIsSame = false;
            N.flush(() => {
                setS(N.produce((draft) => {
                    leakedDraft = draft;
                    frozenIsSame = draft.frozen === frozen;
                    Object.defineProperty(draft, "defProp", {
                        value: 7,
                        writable: true,
                        enumerable: true,
                        configurable: true,
                    });
                }));
            });

            const throwsTypeError = (fn) => {
                try { fn(); return false; } catch (e) { return e instanceof TypeError; }
            };
            globalThis.draftCheck = {
                defProp: s.defProp,
                reads,
                keysReads,
                frozenIsSame,
                revokedHas: throwsTypeError(() => "a" in leakedDraft),
                revokedOwnKeys: throwsTypeError(() => Object.keys(leakedDraft)),
                revokedDesc: throwsTypeError(() => Object.getOwnPropertyDescriptor(leakedDraft, "a")),
                revokedDefine: throwsTypeError(() => Object.defineProperty(leakedDraft, "b", { value: 2 })),
            };
            dispose();
            "#,
            "store-draft-invariants.js",
        )
        .expect("draft traps & frozen invariants");
    assert_eq!(
        eval::<String>(&runtime, "JSON.stringify(draftCheck)"),
        r#"{"defProp":7,"reads":2,"keysReads":2,"frozenIsSame":true,"revokedHas":true,"revokedOwnKeys":true,"revokedDesc":true,"revokedDefine":true}"#
    );
    runtime.run_gc().expect("gc after draft tests");
}

#[test]
fn store_and_draft_get_own_property_descriptor_oom_propagates_and_tears_down_cleanly() {
    // Sweep memory limits tightly around OOM while inspecting getter+setter descriptors
    // on both StoreArray proxy and produce() draft proxy, ensuring desc.setter is never leaked.
    let mut observed_oom = false;
    for limit_kb in (256..=1536).step_by(32) {
        let limits = RuntimeLimits {
            heap_bytes: limit_kb * 1024,
            ..RuntimeLimits::default()
        };
        let Ok(mut runtime) = Runtime::builder().limits(limits).build() else {
            continue;
        };
        let installed = runtime.extension().with(|ctx| {
            let api = r::install(&ctx)?;
            ctx.globals().set("N", api)
        });
        if installed.is_err() {
            let _ = runtime.run_gc();
            drop(runtime);
            continue;
        }
        let res = runtime.eval_script(
            r#"
            const arr = [1, 2];
            Object.defineProperty(arr, "acc", {
                get() { return 1; },
                set(_v) {},
                enumerable: true,
                configurable: true,
            });
            const [s, setS] = N.store(arr);
            const stash = [];
            for (let i = 0; i < 400; i++) {
                stash.push(Object.getOwnPropertyDescriptor(s, "acc"));
            }
            N.flush(() => {
                setS(N.produce((draft) => {
                    for (let i = 0; i < 400; i++) {
                        stash.push(Object.getOwnPropertyDescriptor(draft, "acc"));
                    }
                }));
            });
            "#,
            "store-descriptor-oom.js",
        );
        if res.is_err() {
            observed_oom = true;
        }
        let _ = runtime.run_gc();
        drop(runtime);
    }
    assert!(
        observed_oom,
        "tight memory limit sweep should hit OOM while building property descriptors"
    );
}

#[test]
fn unrelated_dirty_memo_does_not_retry_rejected_async_memo() {
    let mut runtime = boot(RuntimeLimits::default());
    runtime
        .eval_script(
            r#"
            globalThis.fetches = 0;
            globalThis.resolvers = [];
            N.root((dispose) => {
                globalThis.dispose = dispose;
                const userId = N.signal(1);
                const price = N.signal(100);
                globalThis.userId = userId;
                globalThis.price = price;

                const requestKey = N.computed(() => "user:" + userId());
                const user = N.computed(() => {
                    const key = requestKey();
                    fetches++;
                    return new Promise((resolve, reject) => {
                        resolvers.push({ key, resolve, reject });
                    });
                });
                const priceTag = N.computed(() => "$" + price());
                globalThis.user = user;
                globalThis.priceTag = priceTag;
                globalThis.view = N.ErrorBoundary({
                    fallback(err) { return "ERR:" + err.message; },
                    children() {
                        return N.Loading({
                            fallback: "LOADING",
                            children() { return user(); },
                        });
                    },
                });
                globalThis.readView = () => {
                    let v = view();
                    while (typeof v === "function") v = v();
                    return v;
                };
                N.renderEffect(() => { readView(); });
            });
            "#,
            "unrelated-dirty-setup.js",
        )
        .expect("setup");
    assert_eq!(eval::<i32>(&runtime, "fetches"), 1);

    runtime
        .eval_script("resolvers[0].reject(new Error('offline'));", "reject.js")
        .expect("reject");
    runtime
        .checkpoint(|ctx| panic!("checkpoint: {:?}", ctx.catch()))
        .expect("checkpoint");
    assert_eq!(eval::<String>(&runtime, "readView()"), "ERR:offline");
    assert_eq!(eval::<i32>(&runtime, "fetches"), 1);

    // Dirty an unrelated memo and read `user()` directly: must re-throw cached error, 0 retries.
    runtime
        .eval_script(
            r#"
            price.set(101);
            let caught = null;
            try { user(); } catch (e) { caught = e.message; }
            globalThis.caughtMsg = caught;
            "#,
            "unrelated-dirty-read.js",
        )
        .expect("unrelated dirty read");
    assert_eq!(eval::<String>(&runtime, "caughtMsg"), "offline");
    assert_eq!(eval::<i32>(&runtime, "fetches"), 1);
    assert_eq!(eval::<String>(&runtime, "readView()"), "ERR:offline");

    runtime
        .eval_script("dispose();", "dispose.js")
        .expect("dispose");
}

#[test]
fn unchanged_upstream_preserves_cached_async_rejection() {
    let mut runtime = boot(RuntimeLimits::default());
    runtime
        .eval_script(
            r#"
            globalThis.fetches = 0;
            globalThis.resolvers = [];
            N.root((dispose) => {
                globalThis.dispose = dispose;
                const raw = N.signal(0);
                globalThis.raw = raw;

                const parity = N.computed(() => raw() % 2);
                const user = N.computed(() => {
                    const p = parity();
                    fetches++;
                    return new Promise((resolve, reject) => {
                        resolvers.push({ p, resolve, reject });
                    });
                });
                globalThis.user = user;
                globalThis.view = N.ErrorBoundary({
                    fallback(err) { return "ERR:" + err.message; },
                    children() {
                        return N.Loading({
                            fallback: "LOADING",
                            children() { return user(); },
                        });
                    },
                });
                globalThis.readView = () => {
                    let v = view();
                    while (typeof v === "function") v = v();
                    return v;
                };
                N.renderEffect(() => { readView(); });
            });
            "#,
            "unchanged-upstream-setup.js",
        )
        .expect("setup");
    assert_eq!(eval::<i32>(&runtime, "fetches"), 1);

    runtime
        .eval_script("resolvers[0].reject(new Error('gate-fail'));", "reject.js")
        .expect("reject");
    runtime
        .checkpoint(|ctx| panic!("checkpoint: {:?}", ctx.catch()))
        .expect("checkpoint");
    assert_eq!(eval::<String>(&runtime, "readView()"), "ERR:gate-fail");
    assert_eq!(eval::<i32>(&runtime, "fetches"), 1);

    // Same parity (0 -> 2): upstream memo re-runs and returns the same value, so user() keeps cached rejection.
    runtime
        .eval_script(
            r#"
            raw.set(2);
            let caught = null;
            try { user(); } catch (e) { caught = e.message; }
            globalThis.caughtMsg = caught;
            "#,
            "unchanged-upstream-read.js",
        )
        .expect("unchanged upstream read");
    assert_eq!(eval::<String>(&runtime, "caughtMsg"), "gate-fail");
    assert_eq!(eval::<i32>(&runtime, "fetches"), 1);
    assert_eq!(eval::<String>(&runtime, "readView()"), "ERR:gate-fail");

    runtime
        .eval_script("dispose();", "dispose.js")
        .expect("dispose");
}

#[test]
fn changed_upstream_retries_rejected_async_memo() {
    let mut runtime = boot(RuntimeLimits::default());
    runtime
        .eval_script(
            r#"
            globalThis.fetches = 0;
            globalThis.resolvers = [];
            N.root((dispose) => {
                globalThis.dispose = dispose;
                const userId = N.signal(1);
                globalThis.userId = userId;

                const requestKey = N.computed(() => "user:" + userId());
                const user = N.computed(() => {
                    const key = requestKey();
                    fetches++;
                    return new Promise((resolve, reject) => {
                        resolvers.push({ key, resolve, reject });
                    });
                });
                globalThis.user = user;
                globalThis.view = N.ErrorBoundary({
                    fallback(err) { return "ERR:" + err.message; },
                    children() {
                        return N.Loading({
                            fallback: "LOADING",
                            children() { return user(); },
                        });
                    },
                });
                globalThis.readView = () => {
                    let v = view();
                    while (typeof v === "function") v = v();
                    return v;
                };
                N.renderEffect(() => { readView(); });
            });
            "#,
            "changed-upstream-setup.js",
        )
        .expect("setup");
    assert_eq!(eval::<i32>(&runtime, "fetches"), 1);

    runtime
        .eval_script("resolvers[0].reject(new Error('first-fail'));", "reject.js")
        .expect("reject");
    runtime
        .checkpoint(|ctx| panic!("checkpoint: {:?}", ctx.catch()))
        .expect("checkpoint");
    assert_eq!(eval::<String>(&runtime, "readView()"), "ERR:first-fail");
    assert_eq!(eval::<i32>(&runtime, "fetches"), 1);

    // Changing upstream clears the cached rejection and retries the fetcher.
    runtime
        .eval_script(
            r#"
            N.flush(() => userId.set(2));
            try { user(); } catch (_) {}
            "#,
            "retry.js",
        )
        .expect("retry");
    assert_eq!(eval::<i32>(&runtime, "fetches"), 2);
    assert_eq!(eval::<String>(&runtime, "resolvers[1].key"), "user:2");

    runtime
        .eval_script("resolvers[1].resolve('recovered');", "resolve.js")
        .expect("resolve");
    runtime
        .checkpoint(|ctx| panic!("checkpoint 2: {:?}", ctx.catch()))
        .expect("checkpoint 2");
    assert_eq!(eval::<String>(&runtime, "user()"), "recovered");

    runtime
        .eval_script("dispose();", "dispose.js")
        .expect("dispose");
}

#[test]
fn store_cyclic_retained_draft_gc_and_vm_rebuild() {
    let mut runtime = boot(RuntimeLimits::default());
    runtime
        .eval_script(
            r#"
            (() => {
                const [s, setS] = N.store({
                    fn: null,
                    child: { x: 1, grand: { y: 2 } },
                });
                // Make the root store proxy part of an unreachable reference cycle
                // (return a closure from the updater so `raw.fn` stores `() => s`),
                // and populate `StoreNode.children` on both root (`child`) and child (`grand`).
                setS("fn", () => () => s);
                void s.child.grand;
                // Escape ONLY the child draft proxy while dropping all JS references to `s` and `setS`.
                setS(N.produce((d) => {
                    globalThis.leakedChildDraft = d.child;
                }));
            })();
            "#,
            "cyclic-retained-draft.js",
        )
        .expect("setup cyclic store with retained child draft");

    for _ in 0..3 {
        runtime.run_gc().expect("gc while child draft retained");
    }

    // Revoked draft still throws TypeError on read and must not UAF.
    assert!(eval::<bool>(
        &runtime,
        r#"
        (() => {
            try {
                void globalThis.leakedChildDraft.x;
                return false;
            } catch (e) {
                return e instanceof TypeError;
            }
        })()
        "#
    ));

    runtime
        .eval_script("globalThis.leakedChildDraft = null;", "drop-draft.js")
        .expect("drop retained child draft");

    for _ in 0..3 {
        runtime.run_gc().expect("gc after dropping child draft");
    }

    // Also cover:
    // 1. Unreachable cyclic array store with escaped nested array draft + multiple drafts.
    // 2. Unreachable self-cyclic draft referencing itself through the store.
    runtime
        .eval_script(
            r#"
            (() => {
                const [arr, setArr] = N.store([{ fn: null, nested: [{ z: 3 }] }]);
                setArr(0, "fn", () => () => arr);
                void arr[0].nested[0];
                setArr(N.produce((d) => {
                    globalThis.leakedArrA = d[0].nested;
                    globalThis.leakedArrB = d[0].nested;
                }));
            })();
            (() => {
                const [cy, setCy] = N.store({ fn: null, child: { v: 1 } });
                void cy.child;
                setCy(N.produce((d) => {
                    d.fn = () => d;
                }));
            })();
            "#,
            "cyclic-array-and-self-draft.js",
        )
        .expect("cyclic array and self-cyclic draft setup");

    for _ in 0..3 {
        runtime.run_gc().expect("gc with retained array drafts");
    }
    runtime
        .eval_script(
            "globalThis.leakedArrA = null; globalThis.leakedArrB = null;",
            "drop-array-drafts.js",
        )
        .expect("drop array drafts");
    for _ in 0..3 {
        runtime.run_gc().expect("gc after dropping array drafts");
    }

    runtime.shutdown();

    // Verify clean VM teardown and fresh VM recreation.
    let mut rebuilt = boot(RuntimeLimits::default());
    rebuilt
        .eval_script(
            r#"
            const [s, setS] = N.store({ a: { b: 1 } });
            setS(N.produce((d) => { d.a.b = 42; }));
            if (s.a.b !== 42) throw new Error("rebuilt store mismatch");
            "#,
            "rebuilt-vm.js",
        )
        .expect("rebuilt VM store works");
    rebuilt.run_gc().expect("gc on rebuilt VM");
    rebuilt.shutdown();
}

#[test]
fn bind_borrowed_survives_reentrant_owner_dispose_and_gc_and_propagates_errors() {
    use impasto_javascript::runtime::kernel::{self, BorrowedAtom, GcAtom};
    use rquickjs::{Ctx, Function, Object, Value};

    fn apply_with_reentrant_dispose<'call, 'js>(
        ctx: &Ctx<'js>,
        target: Value<'js>,
        name: BorrowedAtom<'call, 'js>,
        getter: Value<'js>,
    ) -> rquickjs::Result<()> {
        let val: Value<'js> = Function::from_value(getter)?.call(())?;
        // At this point the getter may have disposed this binding's owner AND run GC!
        // `BorrowedAtom` must still be valid because `FunctionGuard` owns its atom ref.
        let _id = name.id();
        let js_str = name.to_js_string(ctx)?;
        let owned = name.to_owned_atom(ctx)?;
        assert!(owned.id() == name.id());
        kernel::define_atom(ctx, &target, &name, &val)?;
        let read_back = kernel::get_atom(ctx, &target, &name)?;
        assert!(kernel::strict_eq(ctx, &read_back, &val));
        assert!(kernel::has_atom(ctx, &target, &name)?);
        // Also verify `to_js_string` produced the expected property name.
        let name_str = kernel::with_string(ctx, &js_str, str::to_owned)?;
        assert_eq!(name_str, "dynamicProp");
        Ok(())
    }

    let mut runtime = boot(RuntimeLimits::default());
    runtime
        .extension()
        .with(|ctx| -> rquickjs::Result<()> {
            ctx.eval::<(), _>(
                r#"
                globalThis.sig = N.signal(1);
                globalThis.targetObj = {};
                globalThis.disposeSelf = null;
                globalThis.gcNow = null;
                "#,
            )?;
            let gc_fn = Function::new(ctx.clone(), |ctx: Ctx<'_>| r::collect_and_compact(&ctx))?;
            ctx.globals().set("gcNow", gc_fn)?;

            let target: Value = ctx.globals().get("targetObj")?;
            let atom = GcAtom::new(&ctx, "dynamicProp")?;
            let getter: Value = ctx.eval(
                r#"
                (() => {
                    const v = globalThis.sig();
                    if (v === 2) {
                        globalThis.disposeSelf();
                        globalThis.gcNow();
                    }
                    return v * 10;
                })
                "#,
            )?;

            let (owner, res) = r::with_root(&ctx, || {
                r::bind_borrowed(&ctx, &target, &atom, &getter, apply_with_reentrant_dispose)
            })?;
            res?;
            let owner = owner.expect("live binding root");
            let dispose_fn = Function::new(ctx.clone(), move |ctx: Ctx<'_>| {
                r::dispose_owner(&ctx, owner)
            })?;
            ctx.globals().set("disposeSelf", dispose_fn)?;

            assert_eq!(ctx.eval::<i32, _>("globalThis.targetObj.dynamicProp")?, 10);

            // Trigger re-entrant dispose + GC inside getter while `BorrowedAtom` is active.
            ctx.eval::<(), _>("N.flush(() => globalThis.sig.set(2));")?;
            assert_eq!(ctx.eval::<i32, _>("globalThis.targetObj.dynamicProp")?, 20);

            // After self-disposal, further signal updates no longer re-run the binding.
            ctx.eval::<(), _>("N.flush(() => globalThis.sig.set(3));")?;
            assert_eq!(ctx.eval::<i32, _>("globalThis.targetObj.dynamicProp")?, 20);

            // Verify exception propagation from getter and apply callback.
            let throwing_getter: Value = ctx.eval("(() => { throw new Error('getter-boom'); })")?;
            let (err_root, err_res) = r::with_root(&ctx, || {
                r::bind_borrowed(
                    &ctx,
                    &target,
                    &atom,
                    &throwing_getter,
                    apply_with_reentrant_dispose,
                )
            })?;
            assert!(err_res.is_err());
            if ctx.has_exception() {
                drop(ctx.catch());
            }
            if let Some(root) = err_root {
                r::dispose_owner(&ctx, root)?;
            }

            // Also verify `delete_atom` with `&impl AtomKey` works cleanly.
            kernel::delete_atom(&ctx, &target, &atom)?;
            assert!(!kernel::has_atom(&ctx, &target, &atom)?);

            let obj = Object::from_value(target)?;
            let ro_getter = Function::new(ctx.clone(), || 42i32)?;
            kernel::define_readonly_getter(&ctx, &obj, &atom, ro_getter)?;
            assert_eq!(ctx.eval::<i32, _>("globalThis.targetObj.dynamicProp")?, 42);
            Ok(())
        })
        .expect("bind_borrowed re-entrant dispose + GC + error propagation");

    runtime.run_gc().expect("final gc");
    runtime.shutdown();
}

#[test]
fn borrowed_atom_rejects_foreign_runtime_and_survives_vm_rebuild() {
    use impasto_javascript::runtime::kernel::{self, BorrowedAtom, GcAtom};
    use rquickjs::{Ctx, Function, Value};

    thread_local! {
        static FOREIGN_CHECK_RESULT: std::cell::Cell<Option<bool>> = const { std::cell::Cell::new(None) };
    }

    fn apply_against_foreign<'call, 'js>(
        ctx: &Ctx<'js>,
        _target: Value<'js>,
        name: BorrowedAtom<'call, 'js>,
        getter: Value<'js>,
    ) -> rquickjs::Result<()> {
        let _: Value<'js> = Function::from_value(getter)?.call(())?;
        let foreign = boot(RuntimeLimits::default());
        let all_rejected = foreign.extension().with(|foreign_ctx| {
            let foreign_obj = Object::new(foreign_ctx.clone())
                .expect("foreign obj")
                .into_value();
            let val = Value::new_int(foreign_ctx.clone(), 7);
            let r1 = kernel::define_atom(&foreign_ctx, &foreign_obj, &name, &val).is_err();
            if foreign_ctx.has_exception() {
                drop(foreign_ctx.catch());
            }
            let r2 = kernel::get_atom(&foreign_ctx, &foreign_obj, &name).is_err();
            if foreign_ctx.has_exception() {
                drop(foreign_ctx.catch());
            }
            let r3 = kernel::has_atom(&foreign_ctx, &foreign_obj, &name).is_err();
            if foreign_ctx.has_exception() {
                drop(foreign_ctx.catch());
            }
            let r4 = kernel::delete_atom(&foreign_ctx, &foreign_obj, &name).is_err();
            if foreign_ctx.has_exception() {
                drop(foreign_ctx.catch());
            }
            let r5 = name.to_js_string(&foreign_ctx).is_err();
            if foreign_ctx.has_exception() {
                drop(foreign_ctx.catch());
            }
            let r6 = name.to_owned_atom(&foreign_ctx).is_err();
            if foreign_ctx.has_exception() {
                drop(foreign_ctx.catch());
            }
            r1 && r2 && r3 && r4 && r5 && r6
        });
        FOREIGN_CHECK_RESULT.with(|c| c.set(Some(all_rejected)));
        // Same-runtime access still succeeds after foreign rejection.
        let _ = name.to_js_string(ctx)?;
        Ok(())
    }

    let mut runtime = boot(RuntimeLimits::default());
    runtime
        .extension()
        .with(|ctx| -> rquickjs::Result<()> {
            let target = Object::new(ctx.clone())?.into_value();
            let atom = GcAtom::new(&ctx, "crossRtProp")?;
            let getter: Value = ctx.eval("(() => 1)")?;
            let (owner, res) = r::with_root(&ctx, || {
                r::bind_borrowed(&ctx, &target, &atom, &getter, apply_against_foreign)
            })?;
            res?;
            if let Some(owner) = owner {
                r::dispose_owner(&ctx, owner)?;
            }
            Ok(())
        })
        .expect("foreign runtime rejection");
    assert_eq!(FOREIGN_CHECK_RESULT.with(|c| c.get()), Some(true));
    runtime.shutdown();

    // Fresh VM recreation after teardown.
    let mut rebuilt = boot(RuntimeLimits::default());
    rebuilt
        .extension()
        .with(|ctx| -> rquickjs::Result<()> {
            let target = Object::new(ctx.clone())?.into_value();
            let atom = GcAtom::new(&ctx, "rebuiltProp")?;
            let getter: Value = ctx.eval("(() => 99)")?;
            fn apply_simple<'call, 'js>(
                ctx: &Ctx<'js>,
                target: Value<'js>,
                name: BorrowedAtom<'call, 'js>,
                getter: Value<'js>,
            ) -> rquickjs::Result<()> {
                let v: Value<'js> = Function::from_value(getter)?.call(())?;
                kernel::define_atom(ctx, &target, &name, &v)
            }
            let (owner, res) = r::with_root(&ctx, || {
                r::bind_borrowed(&ctx, &target, &atom, &getter, apply_simple)
            })?;
            res?;
            assert_eq!(kernel::get_atom(&ctx, &target, &atom)?.as_int(), Some(99));
            if let Some(owner) = owner {
                r::dispose_owner(&ctx, owner)?;
            }
            Ok(())
        })
        .expect("rebuilt VM bind_borrowed");
    rebuilt.shutdown();
}

#[cfg(feature = "ffi-counters")]
#[test]
fn bind_borrowed_eliminates_per_update_atom_dups_and_has_zero_leaks() {
    use impasto_javascript::ffi_counters;
    use impasto_javascript::runtime::kernel::{self, BorrowedAtom, GcAtom};
    use rquickjs::{Ctx, Function, Value};

    fn apply_owned<'js>(
        ctx: &Ctx<'js>,
        target: Value<'js>,
        name: GcAtom,
        getter: Value<'js>,
    ) -> rquickjs::Result<()> {
        let v: Value<'js> = Function::from_value(getter)?.call(())?;
        kernel::define_atom(ctx, &target, &name, &v)
    }

    fn apply_borrowed<'call, 'js>(
        ctx: &Ctx<'js>,
        target: Value<'js>,
        name: BorrowedAtom<'call, 'js>,
        getter: Value<'js>,
    ) -> rquickjs::Result<()> {
        let v: Value<'js> = Function::from_value(getter)?.call(())?;
        kernel::define_atom(ctx, &target, &name, &v)
    }

    let mut runtime = boot(RuntimeLimits::default());
    runtime
        .extension()
        .with(|ctx| -> rquickjs::Result<()> {
            ctx.eval::<(), _>(
                r#"
                globalThis.sOwned = N.signal(0);
                globalThis.sBorrowed = N.signal(0);
                globalThis.tOwned = {};
                globalThis.tBorrowed = {};
                "#,
            )?;
            let t_owned: Value = ctx.globals().get("tOwned")?;
            let t_borrowed: Value = ctx.globals().get("tBorrowed")?;
            let g_owned: Value = ctx.eval("(() => globalThis.sOwned())")?;
            let g_borrowed: Value = ctx.eval("(() => globalThis.sBorrowed())")?;
            let atom = GcAtom::new(&ctx, "value")?;

            let (o1, r1) = r::with_root(&ctx, || {
                r::bind(&ctx, &t_owned, &atom, &g_owned, apply_owned)
            })?;
            r1?;
            let (o2, r2) = r::with_root(&ctx, || {
                r::bind_borrowed(&ctx, &t_borrowed, &atom, &g_borrowed, apply_borrowed)
            })?;
            r2?;

            // Measure 100 updates on `bind` (baseline) vs `bind_borrowed`.
            ffi_counters::reset();
            ctx.eval::<(), _>(
                "for (let i = 1; i <= 100; i++) N.flush(() => globalThis.sOwned.set(i));",
            )?;
            let owned_counts = ffi_counters::snapshot();

            ffi_counters::reset();
            ctx.eval::<(), _>(
                "for (let i = 1; i <= 100; i++) N.flush(() => globalThis.sBorrowed.set(i));",
            )?;
            let borrowed_counts = ffi_counters::snapshot();

            assert_eq!(ctx.eval::<i32, _>("globalThis.tOwned.value")?, 100);
            assert_eq!(ctx.eval::<i32, _>("globalThis.tBorrowed.value")?, 100);
            // Each binding update holds `FunctionGuard` (`1 dup_atom + 1 free_atom`), plus
            // `bind` adds an extra `dup_atom + free_atom_rt` for `GcAtom`, whereas `bind_borrowed` does not!
            assert_eq!(
                owned_counts.dup_atom,
                borrowed_counts.dup_atom + 100,
                "owned={owned_counts:?} borrowed={borrowed_counts:?}"
            );
            assert_eq!(
                owned_counts.free_atom_rt,
                borrowed_counts.free_atom_rt + 100,
                "owned={owned_counts:?} borrowed={borrowed_counts:?}"
            );
            assert_eq!(borrowed_counts.free_atom_rt, 0);
            assert_eq!(
                borrowed_counts.dup_atom,
                borrowed_counts.free_atom + borrowed_counts.free_atom_rt,
                "zero atom leaks on bind_borrowed"
            );

            if let Some(o1) = o1 {
                r::dispose_owner(&ctx, o1)?;
            }
            if let Some(o2) = o2 {
                r::dispose_owner(&ctx, o2)?;
            }
            Ok(())
        })
        .expect("ffi counter comparison for bind vs bind_borrowed");
    runtime.run_gc().expect("gc");
    runtime.shutdown();
}
