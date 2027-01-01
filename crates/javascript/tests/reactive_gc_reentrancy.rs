//! Re-entrancy and automatic-GC stress coverage for QuickJS selector and store borrows.

#![expect(clippy::expect_used, reason = "test assertions")]

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::rc::Rc;

use impasto_javascript::runtime::{Runtime, RuntimeLimits, extension::reactive as r};
use rquickjs::{Ctx, Function, qjs};

const DEFAULT_INITIAL_GC_THRESHOLD: usize = 2 << 20;
const ORGANIC_SMALL_THRESHOLD_HEADROOM: usize = 32 << 10;
const FORCED_AUTO_GC_THRESHOLD: usize = 1;

#[derive(Default)]
struct AutoGcTracker {
    armed: bool,
    counts: BTreeMap<String, u64>,
    last_threshold_after: usize,
}

impl AutoGcTracker {
    fn total(&self) -> u64 {
        self.counts.values().copied().sum()
    }

    fn count(&self, phase: &str) -> u64 {
        self.counts.get(phase).copied().unwrap_or(0)
    }
}

#[expect(
    unsafe_code,
    reason = "reads the active QuickJS runtime GC threshold via the public qjs API"
)]
fn gc_threshold(ctx: &Ctx<'_>) -> usize {
    // SAFETY: `ctx` is a live context on its owning thread.
    let raw = unsafe {
        let rt = qjs::JS_GetRuntime(ctx.as_raw().as_ptr());
        qjs::JS_GetGCThreshold(rt)
    };
    usize::try_from(raw).expect("GC threshold fits in usize")
}

#[expect(
    unsafe_code,
    reason = "configures a small GC threshold on the active QuickJS runtime for test verification"
)]
fn set_gc_threshold(ctx: &Ctx<'_>, threshold: usize) {
    let raw_threshold = qjs::size_t::try_from(threshold).expect("GC threshold fits in size_t");
    // SAFETY: `ctx` is a live context on its owning thread and `raw_threshold` is a valid byte count.
    unsafe {
        let rt = qjs::JS_GetRuntime(ctx.as_raw().as_ptr());
        qjs::JS_SetGCThreshold(rt, raw_threshold);
    }
    assert_eq!(
        gc_threshold(ctx),
        threshold,
        "QuickJS must apply the configured GC threshold"
    );
}

fn boot(limits: RuntimeLimits) -> Runtime {
    let runtime = Runtime::builder()
        .limits(limits)
        .build()
        .expect("reactive runtime");
    runtime
        .extension()
        .with(|ctx| {
            let api = r::install(&ctx)?;
            ctx.globals().set("N", api)
        })
        .expect("install reactive functions");
    runtime
}

fn install_auto_gc_probes(
    ctx: &Ctx<'_>,
    tracker: &Rc<RefCell<AutoGcTracker>>,
) -> rquickjs::Result<()> {
    let arm_tracker = Rc::clone(tracker);
    let arm_fn = Function::new(ctx.clone(), move |ctx: Ctx<'_>| {
        set_gc_threshold(&ctx, FORCED_AUTO_GC_THRESHOLD);
        arm_tracker.borrow_mut().armed = true;
        Ok::<_, rquickjs::Error>(())
    })?;
    ctx.globals().set("armAutoGc", arm_fn)?;

    let record_tracker = Rc::clone(tracker);
    let record_fn = Function::new(ctx.clone(), move |ctx: Ctx<'_>, phase: String| {
        let after = gc_threshold(&ctx);
        let mut state = record_tracker.borrow_mut();
        assert!(
            state.armed,
            "recordAutoGc({phase}) called without armAutoGc()"
        );
        state.armed = false;
        assert!(
            after > FORCED_AUTO_GC_THRESHOLD,
            "expected automatic js_trigger_gc -> JS_RunGC during {phase}, but GC threshold stayed {after}"
        );
        state.last_threshold_after = after;
        *state.counts.entry(phase).or_insert(0) += 1;
        Ok::<_, rquickjs::Error>(())
    })?;
    ctx.globals().set("recordAutoGc", record_fn)?;
    Ok(())
}

#[test]
fn small_gc_threshold_triggers_auto_gc_and_reclaims_cycles_without_manual_gc() {
    let mut runtime = boot(RuntimeLimits::default());
    runtime
        .extension()
        .with(|ctx| -> rquickjs::Result<()> {
            assert_eq!(
                gc_threshold(&ctx),
                DEFAULT_INITIAL_GC_THRESHOLD,
                "default 16 MiB heap starts with a 2 MiB automatic GC threshold"
            );

            // 1. Cross a small organic threshold strictly via allocation pressure (no manual GC).
            let base = runtime
                .extension()
                .memory_detail(&ctx)
                .expect("base memory detail");
            let base_malloc = usize::try_from(base.malloc_size).expect("malloc_size fits in usize");
            let small_threshold = base_malloc.saturating_add(ORGANIC_SMALL_THRESHOLD_HEADROOM);
            set_gc_threshold(&ctx, small_threshold);

            let crossed: bool = ctx.eval(
                r#"
                (() => {
                    const [state, setState] = N.store({ count: 0 });
                    const sig = N.signal(0);
                    let sel;
                    N.root(() => {
                        sel = N.selector(() => sig());
                        N.effect(() => { void sel(1); void state.count; });
                    });
                    for (let i = 0; i < 600; i++) {
                        const a = { i, pad: "x".repeat(48) };
                        const b = { a };
                        a.b = b;
                        if (i % 50 === 0) {
                            sig.set(i % 2);
                            setState("count", i);
                            N.flush();
                        }
                    }
                    return sel(0) || sel(1) || true;
                })()
                "#,
            )?;
            assert!(crossed);
            let after_crossing_threshold = gc_threshold(&ctx);
            assert!(
                after_crossing_threshold > small_threshold,
                "organic allocations must cross small_threshold={small_threshold} and rewrite threshold via js_trigger_gc (got {after_crossing_threshold})"
            );

            // 2. Verify automatic GC (not refcounting and not manual run_gc) sweeps cyclic objects,
            //    including cyclic selectors and store subtrees.
            ctx.eval::<(), _>(
                r#"
                globalThis.__cycleRoots = [];
                for (let i = 0; i < 500; i++) {
                    const a = { i, tag: "c-" + i };
                    const b = { a };
                    a.b = b;
                    globalThis.__cycleRoots.push(a);
                }
                for (let i = 0; i < 20; i++) {
                    let stop;
                    N.root((dispose) => {
                        stop = dispose;
                        const s = N.selector(() => s);
                        s(null);
                        const [st, setSt] = N.store({ node: { i } });
                        const child = st.node;
                        setSt("node", "back", child);
                        globalThis.__cycleRoots.push({ s, st, stop });
                    });
                }
                "#,
            )?;
            let before_drop = runtime
                .extension()
                .memory_detail(&ctx)
                .expect("memory detail before dropping cycles");

            ctx.eval::<(), _>(
                r#"
                for (const entry of globalThis.__cycleRoots) {
                    if (entry && typeof entry.stop === "function") entry.stop();
                }
                globalThis.__cycleRoots = null;
                "#,
            )?;
            set_gc_threshold(&ctx, FORCED_AUTO_GC_THRESHOLD);
            ctx.eval::<(), _>("void ({ triggerAutoGc: 1 });")?;

            let threshold_after = gc_threshold(&ctx);
            let after_auto_gc = runtime
                .extension()
                .memory_detail(&ctx)
                .expect("memory detail after automatic GC");
            assert!(
                threshold_after > FORCED_AUTO_GC_THRESHOLD,
                "single allocation past threshold=1 must trigger js_trigger_gc (got {threshold_after})"
            );
            assert!(
                after_auto_gc.obj_count + 500 <= before_drop.obj_count,
                "automatic GC must reclaim cyclic JS/selector/store objects: before={} after={}",
                before_drop.obj_count,
                after_auto_gc.obj_count
            );
            assert!(
                after_auto_gc.memory_used_size < before_drop.memory_used_size,
                "automatic GC must lower memory_used_size: before={} after={}",
                before_drop.memory_used_size,
                after_auto_gc.memory_used_size
            );
            Ok(())
        })
        .expect("organic threshold crossing and automatic cycle reclamation");
    runtime.run_gc().expect("final teardown gc");
    runtime.shutdown();
}

#[test]
fn selector_and_store_survive_reentrant_mutations_and_auto_gc_stress() {
    // No manual `run_gc()` / `collect_and_compact()` is called during any phase below.
    // Every phase arms QuickJS `malloc_gc_threshold = 1` and asserts that `js_trigger_gc`
    // executed `JS_RunGC` and rewrote the threshold back above 1 inside that exact path.
    let mut runtime = boot(RuntimeLimits::default());
    let tracker = Rc::new(RefCell::new(AutoGcTracker::default()));
    runtime
        .extension()
        .with(|ctx| -> rquickjs::Result<()> {
            assert_eq!(gc_threshold(&ctx), DEFAULT_INITIAL_GC_THRESHOLD);
            install_auto_gc_probes(&ctx, &tracker)?;

            let summary: String = ctx.eval(
                r#"
                (() => {
                    // 1. Selector with rope-string & BigInt keys plus re-entrant source/comparator.
                    const makeRope = (n) => ("prefix-" + "x".repeat(24)) + String(n);
                    const src = N.signal(makeRope(0));
                    const bigSrc = N.signal(1n << 80n);
                    let selHits = 0;
                    let bigHits = 0;
                    let stopSel;
                    let activeSel;
                    N.root((stop) => {
                        stopSel = stop;
                        activeSel = N.selector(() => {
                            const v = src();
                            armAutoGc();
                            const churn = [];
                            for (let k = 0; k < 24; k++) churn.push({ v, k });
                            if (v === makeRope(7)) {
                                activeSel(makeRope(7));
                            }
                            recordAutoGc("selector_driver");
                            return v;
                        });
                        const bigSel = N.selector(bigSrc, (a, b) => {
                            armAutoGc();
                            const junk = { a: String(a), b: String(b) };
                            recordAutoGc("selector_comparator");
                            return junk.a === junk.b;
                        });
                        N.effect(() => {
                            if (activeSel(makeRope(7))) selHits += 1;
                        });
                        N.effect(() => {
                            if (bigSel((1n << 80n) + 1n)) bigHits += 1;
                        });
                    });
                    for (let i = 1; i <= 40; i++) {
                        src.set(makeRope(i));
                        bigSrc.set((1n << 80n) + BigInt(i % 3));
                        N.flush();
                    }
                    stopSel();

                    // 2. Store with wrap_child, getter re-entrancy, produce, keyed reconcile, and disposal.
                    const [state, setState] = N.store({
                        items: [
                            { id: 1, meta: { count: 0 } },
                            { id: 2, meta: { count: 1 } },
                        ],
                        nested: { value: 10 },
                    });
                    let storeReads = 0;
                    let stopStore;
                    N.root((stop) => {
                        stopStore = stop;
                        N.cleanup(() => {
                            const done = { disposed: true };
                            void done;
                            recordAutoGc("dispose_store_cleanup");
                        });
                        N.effect(() => {
                            storeReads += state.items.length + state.nested.value;
                            if (state.items.length > 0) void state.items[0].meta.count;
                        });
                    });
                    for (let i = 0; i < 40; i++) {
                        const holder = {};
                        Object.defineProperty(holder, "reenter", {
                            enumerable: true,
                            configurable: true,
                            get() {
                                recordAutoGc("store_wrap_child");
                                armAutoGc();
                                const tmp = { n: i, seen: state.nested.value };
                                recordAutoGc("store_getter");
                                return tmp.seen + i;
                            },
                        });
                        setState("nested", { value: 10 + i, holder });
                        armAutoGc();
                        void state.nested.holder.reenter;

                        const produceMod = N.produce((draft) => {
                            recordAutoGc("store_produce_enter");
                            armAutoGc();
                            draft.nested.tmp = { i, back: () => state.nested };
                            if (i % 3 === 0) {
                                draft.items.unshift({ id: 100 + i, meta: { count: i } });
                            } else {
                                draft.items[0].meta.count = i;
                            }
                            Object.defineProperty(draft.nested, "dyn", {
                                value: { step: i },
                                writable: true,
                                enumerable: true,
                                configurable: true,
                            });
                            recordAutoGc("store_produce_body");
                        });
                        armAutoGc();
                        setState(produceMod);

                        setState("items", (it) => it.id === 2, "box", null);
                        setState("items", (it) => it.id === 2, "box", { step: -1 });
                        const reconcileWrapMod = N.reconcile(
                            [
                                {
                                    id: 2,
                                    meta: { count: i + 1 },
                                    box: { step: i },
                                },
                                { id: 1, meta: { count: i } },
                            ],
                            { key: "id" }
                        );
                        armAutoGc();
                        setState("items", reconcileWrapMod);
                        recordAutoGc("store_reconcile_call");

                        const reconcileGetterMod = N.reconcile(
                            [
                                {
                                    id: 2,
                                    meta: { count: i + 1 },
                                    box: { step: i },
                                    get probe() {
                                        armAutoGc();
                                        const info = { i, len: state.items.length };
                                        recordAutoGc("store_reconcile_getter");
                                        return info.len;
                                    },
                                },
                                { id: 1, meta: { count: i } },
                            ],
                            { key: "id" }
                        );
                        setState("items", reconcileGetterMod);
                        N.flush();
                    }

                    // 3. Disposal during selector source re-entry triggers auto-GC during cleanup and body.
                    let disposeNow;
                    const trigger = N.signal(0);
                    N.root((stop) => {
                        disposeNow = stop;
                        N.cleanup(() => {
                            const cleaned = { ok: true };
                            void cleaned;
                            recordAutoGc("dispose_selector_cleanup");
                        });
                        const s = N.selector(() => {
                            const v = trigger();
                            if (v === 1) {
                                armAutoGc();
                                disposeNow();
                                armAutoGc();
                                const tail = { v, self: () => s };
                                recordAutoGc("dispose_selector_in_source");
                                return tail;
                            }
                            return { v, self: () => s };
                        });
                        N.effect(() => s(null));
                    });
                    trigger.set(1);
                    N.flush();

                    armAutoGc();
                    stopStore();
                    return [selHits, bigHits, storeReads > 0, state.items.length].join("|");
                })()
                "#,
            )?;
            assert_eq!(summary, "1|14|true|2");

            let state = tracker.borrow();
            assert!(!state.armed, "no auto-GC probe may remain unrecorded");
            for (phase, expected_min) in [
                ("selector_driver", 40),
                ("selector_comparator", 40),
                ("store_wrap_child", 40),
                ("store_getter", 40),
                ("store_produce_enter", 40),
                ("store_produce_body", 40),
                ("store_reconcile_getter", 40),
                ("store_reconcile_call", 40),
                ("dispose_selector_cleanup", 1),
                ("dispose_selector_in_source", 1),
                ("dispose_store_cleanup", 1),
            ] {
                let got = state.count(phase);
                assert!(
                    got >= expected_min,
                    "phase {phase} triggered auto-GC {got} times, expected >= {expected_min}"
                );
            }
            assert!(
                state.total() >= 323,
                "expected >= 323 automatic GC runs across all phases, got {}",
                state.total()
            );
            Ok(())
        })
        .expect("selector/store re-entrancy and automatic GC stress");
    runtime.run_gc().expect("final teardown gc");
    runtime.shutdown();
}
