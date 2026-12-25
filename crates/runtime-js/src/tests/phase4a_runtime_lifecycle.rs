use super::*;

#[test]
fn t4_1_list_cell_cleanup_reentry_and_exception_propagation() {
    let source = tsx(r#"
        import { List, View, Text, createListPool, signal, cleanup, mount } from "impasto";
        const visible = signal(true);
        let pool = null;
        let listNode = null;
        let cleanupEvents = [];
        let shouldThrow = false;

        mount(() => {
            pool = createListPool({ maxPerType: 4 });
            return (
                <View style={{ width: 200, height: 100 }}>
                    {() => visible() ? (
                        <List
                            ref={(n) => { listNode = n; }}
                            pool={pool}
                            style={{ width: 200, height: 100 }}
                            items={[0, 1, 2]}
                            estimatedItemHeight={30}
                            renderItem={(item) => {
                                cleanup(() => {
                                    // Re-entrantly access viewport and pool.clear() inside cell cleanup.
                                    if (listNode) {
                                        const sr = listNode.sceneRect();
                                        cleanupEvents.push("sceneRect:" + (sr ? Math.round(sr.width) : "detached"));
                                    }
                                    pool.clear();
                                    if (shouldThrow) {
                                        throw new Error("cleanup-boom");
                                    }
                                });
                                return <View style={{ height: 30 }}><Text>{"row-" + item()}</Text></View>;
                            }}
                        />
                    ) : null}
                </View>
            );
        });

        globalThis.unmountList = () => {
            visible.set(false);
        };
        globalThis.clearPool = () => {
            pool.clear();
        };
        globalThis.remountWithThrow = () => {
            shouldThrow = true;
            visible.set(true);
        };
        globalThis.assertEvents = () => {
            const joined = cleanupEvents.join(",");
            if (!joined.includes("sceneRect:")) {
                throw new Error("expected sceneRect entry in cleanupEvents, got: " + joined);
            }
        };
    "#);
    let mut app = crate::JsSession::open(
        &source,
        "t4_1.js",
        engine::text::MonoShaper::default(),
        no_log(),
    )
    .expect("mount");
    app.metrics(&metrics());
    pump_first(&mut app);

    // Unmount pushes cells into pool, then pool.clear() runs cleanup without borrow TypeError.
    app.test_eval("unmountList()").expect("unmount");
    app.frame(session::FrameTime::at(16.0));
    app.test_eval("clearPool()")
        .expect("clear pool without reentry error");
    app.test_eval("assertEvents()").expect("events");
    let faults = app.take_faults();
    assert!(faults.is_empty(), "unexpected faults: {faults:?}");

    // Pool remains reusable after clear(), and throwing inside pool.clear() propagates!
    app.test_eval("remountWithThrow()").expect("remount");
    app.frame(session::FrameTime::at(32.0));
    app.frame(session::FrameTime::at(48.0));
    app.frame(session::FrameTime::at(64.0));
    app.test_eval("unmountList()").expect("unmount2");
    app.frame(session::FrameTime::at(80.0));
    let err = app
        .test_eval("clearPool()")
        .expect_err("cleanup exception must propagate out of pool.clear()");
    assert!(
        err.contains("cleanup-boom"),
        "expected cleanup-boom, got: {err}"
    );
}

#[test]
fn t4_2_play_timeline_invalid_options_and_throwing_getter_leak_zero_motion_slots() {
    let source = tsx(r#"
        import { View, mount, play, timing } from "impasto";
        let target;
        mount(() => <View ref={n => { target = n; }} style={{ width: 50, height: 50 }} />);

        globalThis.tryInvalid = () => {
            const errors = [];
            for (const opts of [
                { startPolicy: "bogus" },
                { frameRate: Number.NaN },
                { frameRate: -60 },
                { frameRate: 0 },
                {
                    get startPolicy() {
                        throw new Error("getter-boom");
                    }
                },
            ]) {
                try {
                    play(timing(target, { opacity: [1, 0.5] }, { duration: 100 }), opts);
                    errors.push("UNEXPECTED_OK");
                } catch (e) {
                    errors.push(String(e.message || e));
                }
            }
            const joined = errors.join("|");
            if (joined.includes("UNEXPECTED_OK")) {
                throw new Error("invalid options must all throw: " + joined);
            }
            if (!joined.includes("getter-boom")) {
                throw new Error("expected getter-boom: " + joined);
            }
        };
    "#);
    let mut app = crate::JsSession::open(
        &source,
        "t4_2.js",
        engine::text::MonoShaper::default(),
        no_log(),
    )
    .expect("mount");
    app.metrics(&metrics());
    pump_first(&mut app);

    app.test_eval("tryInvalid()").expect("run invalid options");
    assert_eq!(
        app.test_motion_counts(),
        (0, 0, 0),
        "failed play() calls must leak zero motion values/timelines/resolvers"
    );
}

#[test]
fn t4_3_bind_canvas_early_error_and_unowned_dispose_return_reactive_slots_to_baseline() {
    let source = tsx(r#"
        import { Canvas, View, signal, mount } from "impasto";
        import { prop } from "impasto:rt";
        const show = signal(false);
        let canvasNode = null;
        mount(() => (
            <View style={{ width: 60, height: 60 }}>
                <Canvas ref={(n) => { canvasNode = n; }} style={{ width: 40, height: 40 }} />
                {() => show() ? (
                    <Canvas
                        style={{ width: 40, height: 40 }}
                        draw={() => {}}
                    />
                ) : null}
            </View>
        ));
        globalThis.toggleAndError = () => {
            // Mount & unmount Canvas inside a reactive scope.
            show.set(true);
            show.set(false);
            // Unowned bind_canvas error path (invalid deferWhenOffscreen) must not leak reactive slots.
            let threw = false;
            try {
                prop(canvasNode, "deferWhenOffscreen", "bad");
                prop(canvasNode, "draw", () => {});
            } catch (_) {
                threw = true;
            }
            prop(canvasNode, "deferWhenOffscreen", true);
            prop(canvasNode, "draw", undefined);
            if (!threw) throw new Error("expected invalid deferWhenOffscreen to throw");
        };
    "#);
    let mut app = crate::JsSession::open(
        &source,
        "t4_3.js",
        engine::text::MonoShaper::default(),
        no_log(),
    )
    .expect("mount");
    app.metrics(&metrics());
    pump_first(&mut app);

    let baseline = app.test_reactive_slots();
    app.test_eval("toggleAndError()").expect("run guards");
    app.frame(session::FrameTime::at(32.0));
    assert_eq!(
        app.test_reactive_slots().0,
        baseline.0,
        "reactive live slots must return to baseline after mount/unmount & failed Canvas"
    );
}

#[test]
fn t4_4_staged_insert_and_range_fault_injection_preserve_topology() {
    let source = tsx(r#"
        import { View, Text, signal, mount } from "impasto";
        import { append } from "impasto:rt";
        const items = signal(["a", "b", "c"]);
        let root;
        mount(() => (
            <View ref={n => { root = n; }} style={{ width: 120, height: 120 }}>
                {() => items().map((x) => <Text>{x}</Text>)}
            </View>
        ));
        globalThis.tryInsert = () => {
            const extra = View({ style: { width: 10, height: 10 } });
            append(root, extra);
        };
        globalThis.updateItems = (next) => {
            items.set(next);
        };
    "#);
    let mut app = crate::JsSession::open(
        &source,
        "t4_4.js",
        engine::text::MonoShaper::default(),
        no_log(),
    )
    .expect("mount");
    app.metrics(&metrics());
    pump_first(&mut app);
    app.test_verify_topology();

    // Fault-inject StagedInsert failure: engine::Tree must NOT diverge from mirror children.
    crate::player::test_set_fail_stage_edge(true);
    let insert_res = app.test_eval("tryInsert()");
    crate::player::test_set_fail_stage_edge(false);
    assert!(insert_res.is_err(), "injected StagedInsert fault must fail");
    app.test_verify_topology();

    // Fault-inject StagedRange failure during dynamic range update: topology must stay consistent.
    crate::player::test_set_fail_stage_edge(true);
    let _ = app.test_eval(r#"updateItems(["c", "a", "d"])"#);
    let _ = app.frame(session::FrameTime::at(16.0));
    crate::player::test_set_fail_stage_edge(false);
    app.test_verify_topology();

    // Subsequent normal update succeeds cleanly.
    app.test_eval(r#"updateItems(["d", "b", "a"])"#)
        .expect("recover");
    let frame = app.frame(session::FrameTime::at(32.0));
    app.test_verify_topology();
    assert_eq!(texts(&frame), vec!["d", "b", "a"]);
}

#[test]
fn t4_5_list_store_update_many_throw_and_reentrant_updater_keep_filtered_and_unfiltered_consistent()
{
    let source = tsx(r#"
        import { List, View, Text, createListStore, mount } from "impasto";
        const store = createListStore([
            { id: 0, label: "a0", keep: true },
            { id: 1, label: "b1", keep: true },
            { id: 2, label: "c2", keep: false },
        ]);
        mount(() => (
            <View style={{ width: 200, height: 300 }}>
                <List
                    style={{ width: 200, height: 120 }}
                    store={store}
                    estimatedItemHeight={30}
                    renderItem={(item) => <View style={{ height: 30 }}><Text>{() => "U:" + item().label}</Text></View>}
                />
                <List
                    style={{ width: 200, height: 120 }}
                    store={store}
                    filter={(item) => item.keep}
                    estimatedItemHeight={30}
                    renderItem={(item) => <View style={{ height: 30 }}><Text>{() => "F:" + item().label}</Text></View>}
                />
            </View>
        ));
        globalThis.runThrowUpdateMany = () => {
            let caught = "";
            try {
                store.updateMany([
                    [0, (cur) => {
                        // Re-entrant reads and push inside updater must not throw borrow TypeError!
                        const len = store.length;
                        const peek = store.at(0).label;
                        store.push({ id: 3, label: "d3-" + len + "-" + peek, keep: true });
                        return { ...cur, label: "a0-updated" };
                    }],
                    [1, () => {
                        throw new Error("updater-boom");
                    }],
                ]);
            } catch (e) {
                caught = String(e.message || e);
            }
            if (!caught.includes("updater-boom")) {
                throw new Error("expected updater-boom exception, got: " + caught);
            }
        };
    "#);
    let mut app = crate::JsSession::open(
        &source,
        "t4_5.js",
        engine::text::MonoShaper::default(),
        no_log(),
    )
    .expect("mount");
    app.metrics(&metrics());
    pump_first(&mut app);

    app.test_eval("runThrowUpdateMany()").expect("updateMany");
    let frame = app.frame(session::FrameTime::at(32.0));
    let rendered = texts(&frame);
    assert!(
        rendered.iter().any(|t| t == "U:a0-updated"),
        "unfiltered list must flush committed item 0 despite later throw: {rendered:?}"
    );
    assert!(
        rendered.iter().any(|t| t == "F:a0-updated"),
        "filtered list (store_projection) must flush committed item 0 despite later throw: {rendered:?}"
    );
    assert!(
        rendered.iter().any(|t| t == "F:d3-3-a0"),
        "re-entrant store.append inside updater must be flushed to filtered view: {rendered:?}"
    );
}

#[test]
fn t4_6_list_b_on_end_reached_throw_leaves_list_a_intact() {
    let source = tsx(r#"
        import { List, View, Text, mount } from "impasto";
        let endReachedCalls = 0;
        mount(() => (
            <View style={{ width: 200, height: 240 }}>
                <List
                    style={{ width: 200, height: 100 }}
                    items={["A0", "A1", "A2"]}
                    estimatedItemHeight={30}
                    renderItem={(item) => <View style={{ height: 30 }}><Text>{() => item()}</Text></View>}
                />
                <List
                    style={{ width: 200, height: 100 }}
                    items={["B0", "B1"]}
                    estimatedItemHeight={30}
                    onEndReached={() => {
                        endReachedCalls += 1;
                        if (endReachedCalls === 1) {
                            throw new Error("end-reached-boom");
                        }
                    }}
                    renderItem={(item) => <View style={{ height: 30 }}><Text>{() => item()}</Text></View>}
                />
            </View>
        ));
    "#);
    let mut app = crate::JsSession::open(
        &source,
        "t4_6.js",
        engine::text::MonoShaper::default(),
        no_log(),
    )
    .expect("mount");
    app.metrics(&metrics());
    let mut frame = app.frame(session::FrameTime::at(0.0));
    for step in 1..=6 {
        let next = app.frame(session::FrameTime::at(f64::from(step) * 16.0));
        if next.layers.is_some() {
            frame = next;
        }
    }
    let rendered = texts(&frame);
    assert!(
        rendered.iter().any(|t| t == "A0") && rendered.iter().any(|t| t == "A1"),
        "List A cells must remain committed & rendered even when List B's onEndReached throws: {rendered:?}"
    );
    let faults = app.take_faults();
    assert!(
        faults
            .iter()
            .any(|f| f.message.contains("end-reached-boom")),
        "expected end-reached-boom fault, got: {faults:?}"
    );
}

#[test]
fn t4_7_gesture_reads_current_frame_clock_and_timeline_finished_updates_same_frame() {
    let source = tsx(r#"
        import { View, Text, signal, mount, play, timing } from "impasto";
        const status = signal("idle");
        let box;
        let pressNow = -1;
        mount(() => (
            <View
                ref={(n) => { box = n; }}
                style={{ width: 100, height: 100 }}
                onPress={() => {
                    pressNow = performance.now();
                }}
            >
                <Text>{() => status()}</Text>
            </View>
        ));
        globalThis.startShortAnim = () => {
            const handle = play(timing(box, { opacity: [1, 0.2] }, { duration: 50 }), {
                startPolicy: "absoluteTime",
            });
            handle.finished.then(() => {
                status.set("settled-same-frame");
            });
        };
        globalThis.assertPressNow = () => {
            if (pressNow !== 124) {
                throw new Error("expected pressNow === 124, got " + pressNow);
            }
        };
    "#);
    let mut app = crate::JsSession::open(
        &source,
        "t4_7.js",
        engine::text::MonoShaper::default(),
        no_log(),
    )
    .expect("mount");
    app.metrics(&metrics());
    pump_first(&mut app);

    // 1. Gesture callback reads current frame's rounded mono_ms (123.6 -> 124).
    let t = session::FrameTime {
        vsync_ms: 123.6,
        target_ms: 123.6,
        mono_ms: 123.6,
        interval_ms: 16.0,
    };
    app.prepare_frame_input(t);
    app.pointer(engine::input::PointerEvent::new(
        engine::input::Phase::Down,
        20.0,
        20.0,
        123.6,
    ));
    app.pointer(engine::input::PointerEvent::new(
        engine::input::Phase::Up,
        20.0,
        20.0,
        123.6,
    ));
    app.frame(t);
    app.test_eval("assertPressNow()").expect("press now");

    // 2. Same-frame `.finished.then(...)` updates reactive signal before layout/record!
    // Anim started at motion_clock = 123.6 with duration 50ms -> finishes on frame(200.0) itself!
    app.test_eval("startShortAnim()").expect("start anim");
    let settled_frame = app.frame(session::FrameTime::at(200.0));
    assert_eq!(
        texts(&settled_frame),
        vec!["settled-same-frame"],
        "anim.finished.then() must flush before layout/record in the same frame"
    );
}

#[test]
fn t4_21_js_motion_spec_admission_rejects_zero_stiffness_or_damping_and_invalid_decay() {
    let source = tsx(r#"
        import { View, mount, play, spring, decay } from "impasto";
        let target;
        mount(() => <View ref={n => { target = n; }} style={{ width: 50, height: 50 }} />);
        globalThis.testInvalidSpecs = () => {
            const cases = [
                () => play(spring(target, { opacity: [0, 1] }, { stiffness: 0, damping: 10 })),
                () => play(spring(target, { opacity: [0, 1] }, { stiffness: 100, damping: 0 })),
                () => play(spring(target, { opacity: [0, 1] }, { stiffness: 100, damping: 10, mass: 0 })),
                () => play(decay(target, { translateX: 0 }, { velocity: 500, deceleration: 1 })),
                () => play(decay(target, { translateX: 0 }, { velocity: 500, deceleration: 0 })),
            ];
            for (let i = 0; i < cases.length; i++) {
                let threw = false;
                try {
                    cases[i]();
                } catch (e) {
                    threw = true;
                }
                if (!threw) throw new Error("case " + i + " should have been rejected");
            }
        };
    "#);
    let mut app = crate::JsSession::open(
        &source,
        "t4_21.js",
        engine::text::MonoShaper::default(),
        no_log(),
    )
    .expect("mount");
    app.metrics(&metrics());
    pump_first(&mut app);

    app.test_eval("testInvalidSpecs()")
        .expect("invalid spring/decay specs must be rejected");
    assert_eq!(
        app.test_motion_counts(),
        (0, 0, 0),
        "rejected motion specs must leak zero motion values/timelines/resolvers"
    );
}
