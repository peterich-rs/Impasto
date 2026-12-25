use super::*;

#[test]
fn scene_writes_are_visible_at_sync_reads_and_after_turn_exit() {
    let source = tsx(r#"
        import { View, Text, mount } from "impasto";
        import { append, prop } from "impasto:rt";
        let root;
        mount(() => <View ref={node => { root = node; }}>
            <Text>mounted</Text><View style={{ width: 15, height: 20 }}/>
        </View>);
        globalThis.writes = () => {
            const child = View({ style: { width: 20, height: 10 } });
            append(root, child);
            prop(child, "style", { width: 51, height: 13 });
            if (child.rect().width !== 51) throw Error("geometry read missed the buffered style");
            prop(child, "style", { width: 71, height: 19 });
            if (child.rect().width !== 71) throw Error("second geometry read missed the buffered style");
            prop(child, "testID", "committed at exit");
        };
        globalThis.fail = () => {
            prop(root, "style", { width: 47 });
            throw Error("recoverable");
        };
        globalThis.afterError = () => {
            if (root.rect().width !== 47) throw Error("accepted write was lost with the exception");
        };
        "#);
    let mut app = crate::JsSession::open(
        &source,
        "batch.js",
        engine::text::MonoShaper::default(),
        no_log(),
    )
    .expect("mount plain scene");
    app.metrics(&metrics());
    app.test_eval("writes()").expect("read buffered geometry");
    let inspector = app.inspector_snapshot().expect("published scene");
    assert!(inspector.contains(r#""testID":"committed at exit""#));
    assert!(app.test_eval("fail()").unwrap_err().contains("recoverable"));
    app.test_eval("afterError()").expect("read accepted prefix");
    app.test_verify_topology();
}

#[test]
fn list_synchronous_geometry_reads_relayout_only_the_mutated_cell() {
    let source = tsx(r#"
        import { List, Text, View, mount } from "impasto";
        import { prop } from "impasto:rt";
        let first;
        let second;
        mount(() => <List
            style={{ width: 140, height: 90 }}
            items={[0, 1]}
            estimatedItemHeight={20}
            renderItem={item => <View ref={node => {
                if (item() === 0) first = node;
                else second = node;
            }} style={{ height: 20 }}><Text>{item()}</Text></View>}
        />);
        globalThis.resize = () => {
            const before = second.sceneRect().y;
            prop(first, "style", { height: 47 });
            if (first.rect().height !== 47 || first.sceneRect().height !== 47)
                throw Error("cell rect was stale");
            if (second.sceneRect().y !== before + 27)
                throw Error("second cell did not move with the changed height");
        };
    "#);
    let mut app = crate::JsSession::open(
        &source,
        "list-geometry.js",
        engine::text::MonoShaper::default(),
        no_log(),
    )
    .expect("mount list");
    app.metrics(&metrics());
    pump_first(&mut app);
    app.test_eval("resize()")
        .expect("synchronous cell geometry");
    assert!(app.take_faults().is_empty());
}

#[test]
fn list_item_memos_preserve_identity_across_prepend_insert_and_reorder() {
    let source = tsx(r#"
        import { List, Text, effect, mount, signal } from "impasto";
        const a = { id: "a" }, b = { id: "b" }, c = { id: "c" };
        const items = signal([a, b, c]);
        const cells = new Map();
        mount(() => <List style={{ width: 150, height: 140 }}
            items={items()} key={value => value.id} estimatedItemHeight={20}
            renderItem={(item, index) => {
                const current = { item, index, runs: 0 };
                effect(() => { current.runs++; cells.set(item(), current); });
                return <Text style={{ height: 20 }}>{item().id}</Text>;
            }}
        />);
        globalThis.change = step => {
            if (step === 0) {
                globalThis.original = [a, b, c].map(value => [cells.get(value), cells.get(value).runs]);
                items.set([{ id: "first" }, a, b, c]);
            } else if (step === 1) {
                items.set([items()[0], a, { id: "middle" }, b, c]);
            } else {
                items.set([c, a, items()[0], b, items()[2]]);
            }
        };
        globalThis.verify = (x, y, z) => {
            [a, b, c].forEach((value, i) => {
                const [cell, runs] = original[i];
                if (cells.get(value) !== cell || cell.runs !== runs || cell.item() !== value ||
                    cell.index() !== [x, y, z][i])
                    throw Error("slot or item identity changed for " + value.id);
            });
        };
    "#);
    let mut app = crate::JsSession::open(
        &source,
        "list-identity.js",
        engine::text::MonoShaper::default(),
        no_log(),
    )
    .expect("mount list");
    app.metrics(&metrics());
    pump_first(&mut app);
    for (step, expected) in ["1, 2, 3", "1, 3, 4", "1, 3, 0"].into_iter().enumerate() {
        app.test_eval(&format!("change({step})"))
            .expect("update items");
        app.frame(session::FrameTime::at(
            f64::from(engine::cast::u32_from_usize(step + 2)) * 16.0,
        ));
        app.test_eval(&format!("verify({expected})"))
            .expect("preserve cell and item identity");
    }
    assert!(app.take_faults().is_empty());
}

#[test]
fn list_prefetch_publishes_the_recycled_window_in_one_turn() {
    let source = tsx(r#"
        import { List, Text, createScrollController, mount } from "impasto";
        const controller = createScrollController();
        mount(() => <List style={{ height: 80, width: 160 }}
            items={Array.from({length: 1000}, (_, i) => i)}
            estimatedItemHeight={20} overscan={2} controller={controller}
            renderItem={item => <Text style={{ height: 20 }}>Row {item()}</Text>}
        />);
        globalThis.animate = () => controller.scrollTo(0, 1000, true);
    "#);
    let mut app = crate::JsSession::open(
        &source,
        "list-prefetch.js",
        engine::text::MonoShaper::default(),
        no_log(),
    )
    .expect("mount list");
    app.metrics(&metrics());
    pump_first(&mut app);
    app.test_eval("animate()").expect("animate scroll");
    let started = app.frame(session::FrameTime::at(16.0));
    let started = started.layers.expect("initial scroll window");
    let track = started
        .tracks
        .iter()
        .find(|track| track.scroll_window.is_some())
        .expect("list scroll track");
    let old_window = track.scroll_window.expect("covered range");
    let mut crossed = None;
    for ms in 17..250 {
        if track.needs_list_prefetch(f64::from(ms), 16.0) {
            crossed = Some(f64::from(ms) + 16.0);
            break;
        }
    }
    let output =
        app.prefetch_compositor_window(session::FrameTime::at(crossed.expect("prefetch edge")));
    let layers = output.layers.expect("new scene in the first prefetch turn");
    let next = layers
        .tracks
        .iter()
        .find(|candidate| candidate.id == track.id)
        .expect("same compositor track");
    assert_ne!(next.scroll_window, Some(old_window));
    assert_eq!(app.compositor_eligibility(&layers.tracks), Ok(()));
}

#[test]
fn list_end_reached_without_overscan_fires_once_after_refreshing_clears() {
    let source = tsx(r#"
        import { List, Text, createScrollController, mount, signal } from "impasto";
        const controller = createScrollController();
        const refreshing = signal(true);
        let reached = 0;
        mount(() => <List style={{ height: 80, width: 160 }}
            items={Array.from({length: 60}, (_, i) => i)}
            estimatedItemHeight={20} overscan={0} controller={controller}
            refreshing={refreshing()} onEndReached={() => reached++}
            renderItem={item => <Text style={{ height: 20 }}>Row {item()}</Text>}
        />);
        globalThis.bottom = () => controller.scrollTo(0, 1e5);
        globalThis.ready = () => refreshing.set(false);
        globalThis.verify = expected => {
            if (reached !== expected) throw Error("endReached calls: " + reached);
        };
    "#);
    let mut app = crate::JsSession::open(
        &source,
        "list-end.js",
        engine::text::MonoShaper::default(),
        no_log(),
    )
    .expect("mount list");
    app.metrics(&metrics());
    pump_first(&mut app);
    app.test_eval("verify(0); bottom()")
        .expect("scroll to the end");
    app.frame(session::FrameTime::at(16.0));
    app.test_eval("verify(0); ready()")
        .expect("blocked during refresh");
    app.frame(session::FrameTime::at(32.0));
    app.frame(session::FrameTime::at(48.0));
    app.test_eval("verify(1)").expect("one settled end event");
    assert!(app.take_faults().is_empty());
}

#[test]
fn auto_batched_signal_writes_flush_in_reactive_phase_not_dispatch_jobs() {
    let source = tsx(r#"
        import { Text, effect, mount, signal } from "impasto";
        const a = signal(0);
        const b = signal(0);
        const log = [];
        mount(() => {
            effect(() => {
                log.push(`effect:${a()},${b()}`);
            });
            return <Text>{`${a()},${b()}`}</Text>;
        });
        globalThis.scheduleMicrotaskWrites = () => {
            Promise.resolve().then(() => {
                log.push("microtask:start");
                a.set(1);
                a.set(2);
                b.set(3);
                log.push("microtask:end");
            });
        };
        globalThis.verifyOrder = expected => {
            if (log.join("|") !== expected) {
                throw Error("unexpected order: " + log.join("|"));
            }
        };
    "#);
    let mut app = crate::JsSession::open(
        &source,
        "reactive-phase.js",
        engine::text::MonoShaper::default(),
        no_log(),
    )
    .expect("mount");
    app.metrics(&metrics());
    assert_eq!(texts(&pump_first(&mut app)), ["0,0"]);

    app.test_eval("scheduleMicrotaskWrites()")
        .expect("enqueue microtask writes");
    let frame = app.frame(session::FrameTime::at(16.0));
    let phases = frame.phases.as_ref().expect("frame phases");
    assert!(phases.trace.updates >= 1, "expected reactive flush count");
    assert_eq!(texts(&frame), ["2,3"]);
    app.test_eval("verifyOrder('effect:0,0|microtask:start|microtask:end|effect:2,3')")
        .expect("effects flush once in reactive phase after dispatch jobs");
}

#[test]
fn pending_reactive_writes_request_frame_and_block_compositor_only() {
    let source = tsx(r#"
        import { Text, effect, mount, signal } from "impasto";
        const count = signal(0);
        const seen = [];
        mount(() => {
            effect(() => seen.push(count()));
            return <Text>{String(count())}</Text>;
        });
        globalThis.bump = () => count.set(count() + 1);
        globalThis.verify = expected => {
            if (seen.join(",") !== expected) {
                throw Error("unexpected effect runs: " + seen.join(","));
            }
        };
    "#);
    let mut app = crate::JsSession::open(
        &source,
        "pending-reactive.js",
        engine::text::MonoShaper::default(),
        no_log(),
    )
    .expect("mount");
    app.metrics(&metrics());
    assert_eq!(texts(&pump_first(&mut app)), ["0"]);
    for step in 1..8 {
        if !app.wants_frame() {
            break;
        }
        app.frame(session::FrameTime::at(f64::from(step) * 16.0));
    }
    assert!(!app.wants_frame());
    assert_eq!(app.compositor_eligibility(&[]), Ok(()));

    app.test_eval("bump(); verify('0');")
        .expect("write signal without flushing effects");
    assert_eq!(
        app.compositor_eligibility(&[]),
        Err(engine::scene::CompositorBlockReason::PendingUiWork)
    );
    assert!(app.wants_frame());

    let frame = app.frame(session::FrameTime::at(128.0));
    let phases = frame.phases.as_ref().expect("frame phases");
    assert_eq!(phases.trace.updates, 1);
    assert_eq!(texts(&frame), ["1"]);
    app.test_eval("verify('0,1')")
        .expect("effect ran on host frame");
}

#[test]
fn explicit_flush_runs_synchronously_and_returns_callback_value() {
    let source = tsx(r#"
        import { Text, computed, effect, flush, mount, signal } from "impasto";
        const s = signal(1);
        const doubled = computed(() => s() * 2);
        const runs = [];
        mount(() => {
            effect(() => runs.push(s()));
            return <Text>{String(s())}</Text>;
        });
        globalThis.check = () => {
            s.set(4);
            if (s() !== 4 || doubled() !== 8) {
                throw Error(`stale lazy read: s=${s()} doubled=${doubled()}`);
            }
            if (runs.join(",") !== "1") {
                throw Error(`effect ran before flush: ${runs.join(",")}`);
            }
            const empty = flush();
            if (empty !== undefined || runs.join(",") !== "1,4") {
                throw Error(`flush() mismatch: ${String(empty)} ${runs.join(",")}`);
            }
            const returned = flush(() => {
                s.set(9);
                return "ok";
            });
            if (returned !== "ok" || runs.join(",") !== "1,4,9") {
                throw Error(`flush(fn) mismatch: ${String(returned)} ${runs.join(",")}`);
            }
        };
    "#);
    let app = crate::JsSession::open(
        &source,
        "explicit-flush.js",
        engine::text::MonoShaper::default(),
        no_log(),
    )
    .expect("mount");
    app.test_eval("check()")
        .expect("explicit flush runs synchronously");
}

#[test]
fn frame_rate_policy_supports_global_and_scoped_priority_with_auto_cleanup() {
    use engine::session::Session;

    let source = tsx(r#"
        import {
            Text,
            View,
            mount,
            requestFrameRate,
            setFrameRatePolicy,
            signal,
        } from "impasto";
        const showLow = signal(false);
        const showHigh = signal(false);
        mount(() => (
            <View>
                <If when={showLow()}>
                    {() => {
                        requestFrameRate("24");
                        return <Text>low</Text>;
                    }}
                </If>
                <If when={showHigh()}>
                    {() => {
                        requestFrameRate("high");
                        return <Text>high</Text>;
                    }}
                </If>
            </View>
        ));
        globalThis.setPolicy = policy => setFrameRatePolicy(policy);
        globalThis.request = policy => requestFrameRate(policy);
        globalThis.setLow = value => showLow.set(value);
        globalThis.setHigh = value => showHigh.set(value);
        globalThis.checkInvalid = () => {
            for (const bad of ["120", 60, null, undefined]) {
                let threw = false;
                try {
                    setFrameRatePolicy(bad);
                } catch (err) {
                    threw = err instanceof TypeError;
                }
                if (!threw) throw Error("expected TypeError for setFrameRatePolicy(" + String(bad) + ")");
                threw = false;
                try {
                    requestFrameRate(bad);
                } catch (err) {
                    threw = err instanceof TypeError;
                }
                if (!threw) throw Error("expected TypeError for requestFrameRate(" + String(bad) + ")");
            }
        };
    "#);
    let mut app = crate::JsSession::open(
        &source,
        "frame-rate-policy.js",
        engine::text::MonoShaper::default(),
        no_log(),
    )
    .expect("mount");
    assert_eq!(app.frame_rate_policy(), session::FrameRatePolicy::High);
    assert_eq!(app.explicit_frame_rate_policy(), None);

    // Scoped request without an explicit global policy returns to `None` once disposed.
    app.test_eval("globalThis.temp60 = request('60');")
        .expect("temp request 60");
    assert_eq!(
        app.explicit_frame_rate_policy(),
        Some(session::FrameRatePolicy::Hz60)
    );
    app.test_eval("globalThis.temp60();")
        .expect("dispose temp request 60");
    assert_eq!(app.explicit_frame_rate_policy(), None);

    app.test_eval("checkInvalid()")
        .expect("invalid FrameRatePolicy throws TypeError");

    for (js, expected) in [
        ("adaptive", session::FrameRatePolicy::Adaptive),
        ("60", session::FrameRatePolicy::Hz60),
        ("30", session::FrameRatePolicy::Hz30),
        ("24", session::FrameRatePolicy::Hz24),
        ("high", session::FrameRatePolicy::High),
    ] {
        app.test_eval(&format!("setPolicy({js:?})"))
            .expect("setFrameRatePolicy");
        assert_eq!(app.frame_rate_policy(), expected);
        assert_eq!(app.explicit_frame_rate_policy(), Some(expected));
    }

    // Scoped request overrides global policy and merges by highest priority.
    app.test_eval("globalThis.dispose30 = request('30');")
        .expect("request 30");
    assert_eq!(app.frame_rate_policy(), session::FrameRatePolicy::Hz30);

    app.test_eval("globalThis.dispose60 = request('60');")
        .expect("request 60");
    assert_eq!(app.frame_rate_policy(), session::FrameRatePolicy::Hz60);

    app.test_eval("globalThis.dispose60(); globalThis.dispose60();")
        .expect("idempotent dispose 60");
    assert_eq!(app.frame_rate_policy(), session::FrameRatePolicy::Hz30);

    app.test_eval("globalThis.dispose30();")
        .expect("dispose 30");
    assert_eq!(app.frame_rate_policy(), session::FrameRatePolicy::High);

    // Reactive owner cleanup disposes scoped requests automatically on unmount.
    app.test_eval("setPolicy('60'); setLow(true);")
        .expect("mount low scope");
    app.frame(session::FrameTime::at(16.0));
    assert_eq!(app.frame_rate_policy(), session::FrameRatePolicy::Hz24);

    app.test_eval("setHigh(true);").expect("mount high scope");
    app.frame(session::FrameTime::at(32.0));
    assert_eq!(app.frame_rate_policy(), session::FrameRatePolicy::High);

    app.test_eval("setHigh(false);")
        .expect("unmount high scope");
    app.frame(session::FrameTime::at(48.0));
    assert_eq!(app.frame_rate_policy(), session::FrameRatePolicy::Hz24);

    app.test_eval("setLow(false);").expect("unmount low scope");
    app.frame(session::FrameTime::at(64.0));
    assert_eq!(app.frame_rate_policy(), session::FrameRatePolicy::Hz60);
}

#[test]
fn scroll_controller_scroll_to_index_and_visible_range() {
    let source = tsx(r#"
        import { List, Text, View, createScrollController, mount } from "impasto";
        const controller = createScrollController();
        mount(() => <View style={{ height: 80, width: 160 }}>
            <List style={{ flex: 1 }}
                items={Array.from({ length: 40 }, (_, i) => ({ id: i, h: i === 15 ? 40 : 20 }))}
                key={item => item.id}
                estimatedItemHeight={20}
                overscan={2}
                controller={controller}
                renderItem={item => <Text style={{ height: item().h }}>Row {item().id}</Text>}
            />
        </View>);
        globalThis.jumpStart = () => controller.scrollToIndex(15, { align: "start", animated: false });
        globalThis.jumpCenter = () => controller.scrollToIndex(15, { align: "center", animated: false });
        globalThis.jumpEnd = () => controller.scrollToIndex(15, { align: "end", animated: false });
        globalThis.checkVisible = (minStart, maxEnd) => {
            const r = controller.visibleRange();
            if (!r || r.start < minStart || r.end > maxEnd) {
                throw Error("unexpected visibleRange: " + JSON.stringify(r));
            }
        };
        globalThis.checkOffset = (expected) => {
            const y = controller.offset().y;
            if (Math.abs(y - expected) > 1.5) {
                throw Error("expected offset " + expected + ", got " + y);
            }
        };
    "#);
    let mut app = crate::JsSession::open(
        &source,
        "list-scroll-to-index.js",
        engine::text::MonoShaper::default(),
        no_log(),
    )
    .expect("mount list");
    app.metrics(&metrics());
    pump_first(&mut app);
    app.test_eval("checkVisible(0, 4)")
        .expect("initial visibleRange");

    app.test_eval("jumpStart()").expect("scrollToIndex start");
    app.frame(session::FrameTime::at(16.0));
    app.frame(session::FrameTime::at(32.0));
    app.test_eval("checkOffset(300)").expect("start offset");
    app.test_eval("checkVisible(15, 19)")
        .expect("visible after start jump");

    app.test_eval("jumpCenter()").expect("scrollToIndex center");
    app.frame(session::FrameTime::at(48.0));
    app.test_eval("checkOffset(280)").expect("center offset");

    app.test_eval("jumpEnd()").expect("scrollToIndex end");
    app.frame(session::FrameTime::at(64.0));
    app.test_eval("checkOffset(260)").expect("end offset");
    assert!(app.take_faults().is_empty());
}

#[test]
fn list_item_type_reuses_same_type_without_remounting_other_type() {
    let source = tsx(r#"
        import { List, Text, View, createScrollController, mount } from "impasto";
        const controller = createScrollController();
        const mounts = { header: 0, row: 0 };
        const items = Array.from({ length: 40 }, (_, i) => ({
            id: i,
            kind: i % 5 === 0 ? "header" : "row",
        }));
        mount(() => <View style={{ height: 80, width: 160 }}>
            <List style={{ flex: 1 }}
                items={items}
                key={item => item.id}
                itemType={item => item.kind}
                maxPoolSizePerType={2}
                estimatedItemHeight={20}
                overscan={0}
                controller={controller}
                renderItem={(item, _idx, kind) => {
                    mounts[kind]++;
                    return <Text style={{ height: 20 }}>{kind}:{item().id}</Text>;
                }}
            />
        </View>);
        globalThis.scrollTo = y => controller.scrollTo(0, y, false);
        globalThis.stats = () => ({ ...mounts });
    "#);
    let mut app = crate::JsSession::open(
        &source,
        "list-item-type.js",
        engine::text::MonoShaper::default(),
        no_log(),
    )
    .expect("mount");
    app.metrics(&metrics());
    pump_first(&mut app);
    app.frame(session::FrameTime::at(16.0));
    // Initial visible 0..4: 1 header (0) + 3 rows (1,2,3)
    app.test_eval(
        "(() => { const s = stats(); if (s.header !== 1 || s.row !== 3) throw Error('init ' + JSON.stringify(s)); })()",
    )
    .expect("initial mounts");

    // Scroll to 100 (rows 5..9: 1 header (5) + 3 rows (6,7,8)) -> all 4 slots should be reused!
    app.test_eval("scrollTo(100);").expect("scroll");
    app.frame(session::FrameTime::at(32.0));
    app.frame(session::FrameTime::at(48.0));
    app.test_eval(
        "(() => { const s = stats(); if (s.header !== 1 || s.row !== 3) throw Error('reused ' + JSON.stringify(s)); })()",
    )
    .expect("same-type reuse without cross-type remount");
    let faults = app.take_faults();
    assert!(faults.is_empty(), "{faults:?}");
}

#[test]
fn list_viewability_and_prefetch_callbacks_without_blocking_compositor() {
    let source = tsx(r#"
        import { List, Text, View, createScrollController, mount } from "impasto";
        const controller = createScrollController();
        const ranges = [];
        const viewableLog = [];
        mount(() => <View style={{ height: 80, width: 160 }}>
            <List style={{ flex: 1 }}
                items={Array.from({ length: 60 }, (_, i) => i)}
                key={i => i}
                estimatedItemHeight={20}
                overscan={2}
                controller={controller}
                onPrefetch={info => ranges.push(info)}
                viewability={{ itemVisiblePercentThreshold: 50, minimumViewTimeMs: 100 }}
                onViewableItemsChanged={info => viewableLog.push(info)}
                renderItem={item => <Text style={{ height: 20 }}>Row {item()}</Text>}
            />
        </View>);
        globalThis.animate = () => controller.scrollTo(0, 400, true);
        globalThis.check = () => ({ ranges: ranges.length, viewable: viewableLog });
        globalThis.verify = () => {
            if (ranges.length === 0) throw Error("expected onPrefetch");
            if (viewableLog.length === 0) throw Error("expected onViewableItemsChanged after dwell");
            const last = viewableLog[viewableLog.length - 1];
            if (!last.viewable.includes(0)) throw Error("expected item 0 viewable: " + JSON.stringify(last));
        };
    "#);
    let mut app = crate::JsSession::open(
        &source,
        "list-viewability.js",
        engine::text::MonoShaper::default(),
        no_log(),
    )
    .expect("mount");
    app.metrics(&metrics());
    pump_first(&mut app);
    app.frame(session::FrameTime::at(16.0));
    // Before 100ms dwell, no viewability confirmation yet, and next_wake_ms is scheduled!
    assert!(app.next_wake_ms().is_some());
    app.frame(session::FrameTime::at(120.0));
    app.test_eval("verify()").expect("viewability + prefetch");

    // Start animated scroll and verify compositor eligibility remains Ok!
    app.test_eval("animate()").expect("animate");
    let _ = app.frame(session::FrameTime::at(136.0));
    let frame = app.frame(session::FrameTime::at(152.0));
    let layers = frame.layers.expect("layers");
    assert_eq!(app.compositor_eligibility(&layers.tracks), Ok(()));
    let faults = app.take_faults();
    assert!(faults.is_empty(), "{faults:?}");
}

#[test]
fn list_pool_shares_config_and_clears_cleanly() {
    let source = tsx(r#"
        import { List, Text, View, createListPool, mount, signal } from "impasto";
        const pool = createListPool({ maxPerType: 4 });
        if (pool.maxPerType() !== 4) throw Error("unexpected maxPerType");
        const tab = signal("a");
        let mounts = 0;
        mount(() => <View style={{ height: 80, width: 160 }}>
            {() => tab() === "a" ? (
                <List style={{ flex: 1 }}
                    items={Array.from({ length: 10 }, (_, i) => i)}
                    key={i => i}
                    itemType={() => "row"}
                    pool={pool}
                    estimatedItemHeight={20}
                    overscan={0}
                    renderItem={item => {
                        mounts++;
                        return <Text style={{ height: 20 }}>A {item()}</Text>;
                    }}
                />
            ) : (
                <List style={{ flex: 1 }}
                    items={Array.from({ length: 10 }, (_, i) => i + 100)}
                    key={i => i}
                    itemType={() => "row"}
                    pool={pool}
                    estimatedItemHeight={20}
                    overscan={0}
                    renderItem={item => {
                        mounts++;
                        return <Text style={{ height: 20 }}>B {item()}</Text>;
                    }}
                />
            )}
        </View>);
        globalThis.switchTab = t => tab.set(t);
        globalThis.clearPool = () => pool.clear();
        globalThis.checkMounts = (expected) => {
            if (mounts !== expected) throw Error("mounts " + mounts + " !== " + expected);
        };
    "#);
    let mut app = crate::JsSession::open(
        &source,
        "list-pool.js",
        engine::text::MonoShaper::default(),
        no_log(),
    )
    .expect("mount");
    app.metrics(&metrics());
    pump_first(&mut app);
    app.frame(session::FrameTime::at(16.0));
    app.test_eval("checkMounts(4); switchTab('b');")
        .expect("switch to tab b");
    app.frame(session::FrameTime::at(32.0));
    app.frame(session::FrameTime::at(48.0));
    // All 4 cells donated from tab a and adopted by tab b -> zero new mounts!
    app.test_eval("checkMounts(4); clearPool();")
        .expect("tab b adopted pooled cells");
    let faults = app.take_faults();
    assert!(faults.is_empty(), "{faults:?}");
}

#[test]
fn list_store_insert_remove_move_and_o1_single_item_update() {
    let source = tsx(r#"
        import { List, Text, View, createListStore, mount } from "impasto";
        const store = createListStore([
            { id: 0, label: "A" },
            { id: 1, label: "B" },
            { id: 2, label: "C" },
        ]);
        const evalCounts = new Map();
        const mountCounts = new Map();
        mount(() => <View style={{ height: 100, width: 160 }}>
            <List style={{ flex: 1 }}
                store={store}
                estimatedItemHeight={20}
                overscan={0}
                renderItem={(item, idx) => {
                    const slotId = mountCounts.size;
                    mountCounts.set(slotId, (mountCounts.get(slotId) || 0) + 1);
                    return <Text style={{ height: 20 }}>{() => {
                        const val = item();
                        evalCounts.set(val.id, (evalCounts.get(val.id) || 0) + 1);
                        return `${idx()}:${val.label}`;
                    }}</Text>;
                }}
            />
        </View>);
        globalThis.doUpdate = () => store.update(1, prev => ({ ...prev, label: "B*" }));
        globalThis.checkO1 = () => {
            // Item 0 and 2 must NOT re-evaluate on store.update(1, ...)
            if (evalCounts.get(0) !== 1 || evalCounts.get(2) !== 1) {
                throw Error("untouched items re-evaluated: " + JSON.stringify([...evalCounts]));
            }
            if (evalCounts.get(1) !== 2) {
                throw Error("target item did not update: " + JSON.stringify([...evalCounts]));
            }
        };
        globalThis.doInsertRemoveMove = () => {
            store.insert(1, { id: 10, label: "X" });
            store.move(0, 3);
            store.remove(2, 1);
            if (store.length !== 3) throw Error("len: " + store.length);
            const snap = store.snapshot().map(x => x.label).join(",");
            if (snap !== "X,B*,A") throw Error("snap: " + snap);
        };
    "#);
    let mut app = crate::JsSession::open(
        &source,
        "list-store.js",
        engine::text::MonoShaper::default(),
        no_log(),
    )
    .expect("mount");
    app.metrics(&metrics());
    pump_first(&mut app);
    app.frame(session::FrameTime::at(16.0));
    app.test_eval("doUpdate()").expect("update 1");
    let frame = app.frame(session::FrameTime::at(32.0));
    assert!(
        texts(&frame).iter().any(|t| t == "1:B*"),
        "{:?}",
        texts(&frame)
    );
    app.test_eval("checkO1()").expect("O(1) single item update");

    app.test_eval("doInsertRemoveMove()")
        .expect("insert/move/remove");
    let frame = app.frame(session::FrameTime::at(48.0));
    let out = texts(&frame);
    assert!(
        out.contains(&"0:X".to_string())
            && out.contains(&"1:B*".to_string())
            && out.contains(&"2:A".to_string()),
        "{out:?}"
    );
    let faults = app.take_faults();
    assert!(faults.is_empty(), "{faults:?}");
}

#[test]
fn list_store_batch_and_item_animation() {
    let source = tsx(r#"
        import { List, Text, View, createListStore, mount } from "impasto";
        const store = createListStore(["a", "b", "c", "d"]);
        mount(() => <View style={{ height: 100, width: 160 }}>
            <List style={{ flex: 1 }}
                store={store}
                itemAnimation={{ stiffness: 400, damping: 30 }}
                estimatedItemHeight={20}
                overscan={0}
                renderItem={item => <Text style={{ height: 20 }}>{item()}</Text>}
            />
        </View>);
        globalThis.runBatch = () => {
            store.batch(() => {
                store.push("e", "f");
                store.remove(1, 1);
                store.update(0, "a!");
            });
            if (store.length !== 5) throw Error("batch len " + store.length);
            if (store.at(0) !== "a!") throw Error("at(0) " + store.at(0));
        };
    "#);
    let mut app = crate::JsSession::open(
        &source,
        "list-store-anim.js",
        engine::text::MonoShaper::default(),
        no_log(),
    )
    .expect("mount");
    app.metrics(&metrics());
    pump_first(&mut app);
    app.frame(session::FrameTime::at(16.0));
    app.test_eval("runBatch()").expect("batch");
    for step in 2..12 {
        app.frame(session::FrameTime::at(f64::from(step) * 16.0));
    }
    let frame = app.frame(session::FrameTime::at(250.0));
    let out = texts(&frame);
    assert!(
        out.contains(&"a!".to_string()) && out.contains(&"e".to_string()),
        "{out:?}"
    );
    let faults = app.take_faults();
    assert!(faults.is_empty(), "{faults:?}");
}

#[test]
fn list_query_range_with_key_preserves_window_heights() {
    let source = tsx(r#"
        import { List, Text, View, createScrollController, mount, signal } from "impasto";
        const controller = createScrollController();
        const rows = signal([
            { id: "k0", h: 20 },
            { id: "k1", h: 50 },
            { id: "k2", h: 20 },
            { id: "k3", h: 20 },
            { id: "k4", h: 20 },
        ]);
        mount(() => <View style={{ height: 80, width: 160 }}>
            <List style={{ flex: 1 }}
                key={r => r.id}
                queryRange={(offset, limit) => {
                    const all = rows();
                    return { total: all.length, rows: all.slice(offset, offset + limit) };
                }}
                estimatedItemHeight={20}
                overscan={1}
                controller={controller}
                renderItem={item => <Text style={{ height: item().h }}>{item().id}</Text>}
            />
        </View>);
        globalThis.removeFirst = () => {
            rows.set(rows().slice(1));
        };
    "#);
    let mut app = crate::JsSession::open(
        &source,
        "list-range-key.js",
        engine::text::MonoShaper::default(),
        no_log(),
    )
    .expect("mount");
    app.metrics(&metrics());
    pump_first(&mut app);
    app.frame(session::FrameTime::at(16.0));
    app.test_eval("removeFirst()").expect("remove k0");
    let frame = app.frame(session::FrameTime::at(32.0));
    let out = texts(&frame);
    assert!(
        out.contains(&"k1".to_string()) && !out.contains(&"k0".to_string()),
        "{out:?}"
    );
    let faults = app.take_faults();
    assert!(faults.is_empty(), "{faults:?}");
}

#[test]
fn list_span_grid_and_masonry_layout() {
    let source = tsx(r#"
        import { List, Text, View, createListStore, mount } from "impasto";
        const gridStore = createListStore([
            { id: "g0", span: 2 },
            { id: "g1", span: 1 },
            { id: "g2", span: 1 },
        ]);
        const masonryItems = [
            { id: "m0", h: 40, span: 1 },
            { id: "m1", h: 20, span: 1 },
            { id: "m2", h: 25, span: 1 },
            { id: "m3", h: 30, span: 2 },
        ];
        mount(() => <View style={{ flexDirection: "row", width: 220, height: 140 }}>
            <View style={{ width: 100, height: 140 }}>
                <List style={{ flex: 1 }}
                    store={gridStore}
                    columns={2}
                    gap={10}
                    span={item => item.span}
                    estimatedItemHeight={20}
                    renderItem={item => <Text style={{ height: 20 }}>{item().id}</Text>}
                />
            </View>
            <View style={{ width: 100, height: 140 }}>
                <List style={{ flex: 1 }}
                    layoutMode="masonry"
                    items={masonryItems}
                    key={item => item.id}
                    columns={2}
                    gap={10}
                    span={item => item.span}
                    estimatedItemHeight={20}
                    renderItem={item => <Text style={{ height: item().h }}>{item().id}</Text>}
                />
            </View>
        </View>);
        globalThis.swapGrid = () => {
            gridStore.move(0, 2);
        };
    "#);
    let mut app = crate::JsSession::open(
        &source,
        "list-span-masonry.js",
        engine::text::MonoShaper::default(),
        no_log(),
    )
    .expect("mount");
    app.metrics(&metrics());
    let mut frame = pump_first(&mut app);
    for step in 1..5 {
        let next = app.frame(session::FrameTime::at(f64::from(step) * 16.0));
        if next.layers.is_some() {
            frame = next;
        }
    }
    let faults = app.take_faults();
    assert!(faults.is_empty(), "mount faults: {faults:?}");
    let mut positions = std::collections::BTreeMap::new();
    visit_commands(&frame, &mut |cmd, ox, oy| {
        if let Command::Text {
            x,
            y,
            shaped: Some(shaped),
            ..
        } = cmd
        {
            positions.insert(mono_text(shaped), (ox + x, oy + y));
        }
    });
    assert!(
        positions.contains_key("g0"),
        "missing g0 in positions={positions:?}, texts={:?}",
        texts(&frame)
    );
    assert_eq!(positions.get("g0").copied(), Some((0.0, 0.0)));
    assert_eq!(positions.get("g1").copied(), Some((0.0, 30.0)));
    assert_eq!(positions.get("g2").copied(), Some((55.0, 30.0)));

    assert_eq!(positions.get("m0").copied(), Some((100.0, 0.0)));
    assert_eq!(positions.get("m1").copied(), Some((155.0, 0.0)));
    assert_eq!(positions.get("m2").copied(), Some((155.0, 30.0)));
    assert_eq!(positions.get("m3").copied(), Some((100.0, 65.0)));

    app.test_eval("swapGrid()").expect("move full-span item");
    for step in 5..8 {
        let next = app.frame(session::FrameTime::at(f64::from(step) * 16.0));
        if next.layers.is_some() {
            frame = next;
        }
    }
    positions.clear();
    visit_commands(&frame, &mut |cmd, ox, oy| {
        if let Command::Text {
            x,
            y,
            shaped: Some(shaped),
            ..
        } = cmd
        {
            positions.insert(mono_text(shaped), (ox + x, oy + y));
        }
    });
    assert_eq!(positions.get("g1").copied(), Some((0.0, 0.0)));
    assert_eq!(positions.get("g2").copied(), Some((55.0, 0.0)));
    assert_eq!(positions.get("g0").copied(), Some((0.0, 30.0)));
    let faults = app.take_faults();
    assert!(faults.is_empty(), "{faults:?}");
}

#[test]
fn list_inverted_and_snap_to_item() {
    let source = tsx(r#"
        import { List, Text, View, createScrollController, mount, signal } from "impasto";
        const invCtrl = createScrollController();
        const snapCtrl = createScrollController();
        const invItems = signal(Array.from({ length: 20 }, (_, i) => i));
        const snapItems = Array.from({ length: 15 }, (_, i) => i);
        mount(() => <View style={{ flexDirection: "row", width: 260, height: 100 }}>
            <View style={{ width: 100, height: 80 }}>
                <List style={{ flex: 1 }}
                    inverted
                    controller={invCtrl}
                    items={invItems()}
                    key={i => i}
                    estimatedItemHeight={20}
                    overscan={1}
                    renderItem={i => <Text style={{ height: 20 }}>I{i()}</Text>}
                />
            </View>
            <View style={{ width: 140, height: 100 }}>
                <List style={{ flex: 1 }}
                    snapToItem={{ align: "start" }}
                    controller={snapCtrl}
                    items={snapItems}
                    key={i => i}
                    estimatedItemHeight={40}
                    overscan={1}
                    renderItem={i => <Text style={{ height: 40 }}>S{i()}</Text>}
                />
            </View>
        </View>);
        globalThis.appendOlder = () => invItems.set([...invItems(), 20, 21, 22, 23, 24]);
        globalThis.invOffset = () => invCtrl.offset().y;
        globalThis.invVisible = () => invCtrl.visibleRange();
        globalThis.snapOffset = () => snapCtrl.offset().y;
    "#);
    let mut app = crate::JsSession::open(
        &source,
        "list-inverted-snap.js",
        engine::text::MonoShaper::default(),
        no_log(),
    )
    .expect("mount");
    app.metrics(&metrics());
    pump_first(&mut app);
    app.frame(session::FrameTime::at(16.0));
    app.test_eval(
        "const r = invVisible(); if (Math.abs(invOffset() - 320) > 1.5 || !r || r.start !== 0) throw Error('inv: ' + invOffset() + ' ' + JSON.stringify(r));",
    )
    .expect("inverted starts at bottom showing index 0");

    app.test_eval("appendOlder()").expect("append older items");
    app.frame(session::FrameTime::at(32.0));
    app.frame(session::FrameTime::at(48.0));
    app.test_eval(
        "if (Math.abs(invOffset() - 420) > 1.5) throw Error('inv anchor: ' + invOffset());",
    )
    .expect("inverted keeps anchored offset after older prepend");

    let pointer = |phase, y, time_ms, buttons| engine::input::PointerEvent {
        pointer: engine::input::PointerId(1),
        kind: engine::input::PointerKind::Touch,
        phase,
        x: 150.0,
        y,
        time_ms,
        button: if phase == engine::input::Phase::Down || phase == engine::input::Phase::Up {
            engine::input::Button::Primary
        } else {
            engine::input::Button::None
        },
        buttons,
        modifiers: engine::input::Modifiers::default(),
        dx: 0.0,
        dy: 0.0,
        scroll_phase: engine::input::ScrollPhase::default(),
        zoom: 0.0,
        pen: None,
    };
    let held = engine::input::Buttons::from_button(engine::input::Button::Primary);
    app.pointer(pointer(engine::input::Phase::Down, 90.0, 56.0, held));
    app.pointer(pointer(engine::input::Phase::Move, 80.0, 72.0, held));
    app.pointer(pointer(engine::input::Phase::Move, 70.0, 88.0, held));
    app.pointer(pointer(
        engine::input::Phase::Up,
        62.0,
        104.0,
        engine::input::Buttons::empty(),
    ));
    for step in 8..160 {
        app.frame(session::FrameTime::at(f64::from(step) * 16.0));
    }
    app.test_eval(
        "const y = snapOffset(); if (!(y > 40)) throw Error('expected fling > 40, got ' + y); const nearest = Math.round(y / 40) * 40; if (Math.abs(y - nearest) > 0.75) throw Error('expected snapped multiple of 40, got ' + y);",
    )
    .expect("snapToItem settles on item boundary");
    let faults = app.take_faults();
    assert!(faults.is_empty(), "{faults:?}");
}

#[test]
fn list_separator_emits_rects_without_extra_nodes() {
    let source = tsx(r##"
        import { List, Text, View, mount } from "impasto";
        mount(() => <View style={{ width: 100, height: 80 }}>
            <List style={{ flex: 1 }}
                gap={2}
                separator={{ color: "#0a141eff", thickness: 2, insetStart: 8, insetEnd: 4 }}
                items={[0, 1, 2, 3, 4]}
                key={i => i}
                estimatedItemHeight={20}
                renderItem={i => <Text style={{ height: 20 }}>Row {i()}</Text>}
            />
        </View>);
    "##);
    let mut app = crate::JsSession::open(
        &source,
        "list-separator.js",
        engine::text::MonoShaper::default(),
        no_log(),
    )
    .expect("mount");
    app.metrics(&metrics());
    let mut frame = pump_first(&mut app);
    for step in 1..5 {
        let next = app.frame(session::FrameTime::at(f64::from(step) * 16.0));
        if next.layers.is_some() {
            frame = next;
        }
    }
    let faults = app.take_faults();
    assert!(faults.is_empty(), "mount faults: {faults:?}");
    let mut sep_rects = Vec::new();
    visit_commands(&frame, &mut |cmd, ox, oy| {
        if let Command::Rect {
            x, y, w, h, color, ..
        } = cmd
            && *color == [10, 20, 30, 255]
        {
            sep_rects.push((ox + x, oy + y, *w, *h));
        }
    });
    assert_eq!(
        sep_rects,
        vec![
            (8.0, 20.0, 88.0, 2.0),
            (8.0, 42.0, 88.0, 2.0),
            (8.0, 64.0, 88.0, 2.0),
        ],
        "texts={:?}",
        texts(&frame)
    );
    let faults = app.take_faults();
    assert!(faults.is_empty(), "{faults:?}");
}

#[test]
fn item_type_failure_at_k_does_not_poison_same_layout_recovery() {
    let source = tsx(r#"
        import { List, Text, mount, signal } from "impasto";
        const rows = signal([
            { id: "a", kind: "h", span: 2 },
            { id: "b", kind: "c", span: 1 },
            { id: "c", kind: "c", span: 1 },
        ]);
        let failAt = -1;
        mount(() => <List
            style={{ width: 200, height: 120 }}
            columns={2}
            gap={4}
            items={rows()}
            key={r => r.id}
            itemType={(r, i) => {
                if (i === failAt) throw new Error("itemType boom");
                return r.kind;
            }}
            span={r => r.span}
            estimatedItemHeight={24}
            renderItem={r => <Text style={{ height: 24 }}>{r().id}</Text>}
        />);
        globalThis.triggerFail = () => {
            failAt = 1;
            rows.set([
                { id: "a", kind: "h", span: 2 },
                { id: "b", kind: "x", span: 1 },
                { id: "c", kind: "c", span: 1 },
            ]);
        };
        globalThis.recover = () => {
            failAt = -1;
            rows.set([
                { id: "a", kind: "h", span: 2 },
                { id: "b", kind: "c", span: 1 },
                { id: "c", kind: "c", span: 1 },
            ]);
        };
        globalThis.verifyNext = () => {
            rows.set([
                { id: "d", kind: "h", span: 2 },
                { id: "b", kind: "c", span: 1 },
                { id: "c", kind: "c", span: 1 },
            ]);
        };
    "#);
    let mut app = crate::JsSession::open(
        &source,
        "list-itemtype-fail.js",
        engine::text::MonoShaper::default(),
        no_log(),
    )
    .expect("mount");
    app.metrics(&metrics());
    let initial = pump_first(&mut app);
    assert!(app.take_faults().is_empty());
    assert_eq!(texts(&initial), vec!["a", "b", "c"]);

    app.test_eval("triggerFail()")
        .expect("queue failing update");
    app.frame(session::FrameTime::at(32.0));
    let faults = app.take_faults();
    assert!(
        faults.iter().any(|f| f.message.contains("itemType boom")),
        "expected itemType boom, got {faults:?}"
    );

    app.test_eval("recover()").expect("queue recovery update");
    let _ = app.frame(session::FrameTime::at(48.0));
    assert!(app.take_faults().is_empty(), "recovery produced faults");
    let inspector = app.inspector_snapshot().expect("inspector snapshot");
    assert!(inspector.contains(r#""text":"a""#), "{inspector}");
    assert!(inspector.contains(r#""text":"b""#), "{inspector}");
    assert!(inspector.contains(r#""text":"c""#), "{inspector}");

    app.test_eval("verifyNext()")
        .expect("queue post-recovery update");
    let mut frame = app.frame(session::FrameTime::at(64.0));
    for step in 5..8 {
        if frame.layers.is_some() {
            break;
        }
        frame = app.frame(session::FrameTime::at(f64::from(step) * 16.0));
    }
    assert!(
        app.take_faults().is_empty(),
        "post-recovery produced faults"
    );
    let rendered = texts(&frame);
    assert!(
        rendered.contains(&"d".to_owned()),
        "missing d: {rendered:?}"
    );
    assert!(
        rendered.contains(&"b".to_owned()),
        "missing b: {rendered:?}"
    );
    assert!(
        rendered.contains(&"c".to_owned()),
        "missing c: {rendered:?}"
    );
}

#[test]
fn key_conversion_failure_at_k_reclaims_staged_edge_slots() {
    let source = tsx(r#"
        import { List, Text, View, mount, signal } from "impasto";
        const show = signal(true);
        const rows = signal([{ n: 0 }, { n: 1 }]);
        mount(() => <View>{() => show() ? <List
            style={{ width: 200, height: 120 }}
            items={rows()}
            estimatedItemHeight={24}
            renderItem={r => <Text style={{ height: 24 }}>item-{r().n}</Text>}
        /> : <Text>unmounted</Text>}</View>);
        globalThis.replaceObjects = base => {
            rows.set(Array.from({ length: 5 }, (_, i) => ({ n: base + i })));
        };
        globalThis.unmountList = () => show.set(false);
    "#);
    let mut app = crate::JsSession::open(
        &source,
        "list-key-edge-fail.js",
        engine::text::MonoShaper::default(),
        no_log(),
    )
    .expect("mount");
    app.metrics(&metrics());
    let _ = pump_first(&mut app);
    assert!(app.take_faults().is_empty());

    crate::player::test_set_fail_key_edge_at(Some(3));
    app.test_eval("replaceObjects(10)").expect("trigger fail");
    app.frame(session::FrameTime::at(32.0));
    let reclaimed = crate::player::test_last_reclaimed_key_slots();
    crate::player::test_set_fail_key_edge_at(None);
    let faults = app.take_faults();
    assert!(
        faults
            .iter()
            .any(|f| f.message.contains("injected key edge allocation failure")),
        "expected injected failure, got {faults:?}"
    );
    assert_eq!(reclaimed, 3, "expected 3 staged EdgeSlots reclaimed");

    app.test_eval("replaceObjects(20)").expect("recover");
    let frame = app.frame(session::FrameTime::at(48.0));
    assert!(app.take_faults().is_empty());
    let rendered = texts(&frame);
    assert!(
        rendered.iter().any(|t| t.contains("item-20")),
        "recovery failed: {rendered:?}"
    );

    app.test_eval("unmountList()").expect("unmount");
    app.frame(session::FrameTime::at(64.0));
    app.test_collect_garbage().expect("gc");
    assert!(app.take_faults().is_empty());
}

#[test]
fn bigint_item_type_global_string_reentrancy_does_not_borrow_panic() {
    let source = tsx(r#"
        import { List, Text, mount, signal } from "impasto";
        const origString = globalThis.String;
        let listNode = null;
        let reentered = 0;
        const rows = signal([
            { id: "0", kind: 0n },
            { id: "1", kind: 1n },
        ]);
        globalThis.String = function(v) {
            if (typeof v === "bigint") {
                reentered++;
                if (listNode) {
                    void listNode.rect();
                }
            }
            return origString(v);
        };
        mount(() => <List
            ref={n => { listNode = n; }}
            style={{ width: 200, height: 120 }}
            items={rows()}
            key={r => r.id}
            itemType={r => r.kind}
            estimatedItemHeight={24}
            renderItem={(r, _i, t) => <Text style={{ height: 24 }}>{r().id}:{origString(t)}</Text>}
        />);
        globalThis.update = () => {
            rows.set([
                { id: "0", kind: 0n },
                { id: "1", kind: 1n },
                { id: "2", kind: 2n },
            ]);
        };
        globalThis.check = () => {
            if (reentered === 0) throw new Error("globalThis.String was not invoked");
        };
    "#);
    let mut app = crate::JsSession::open(
        &source,
        "list-bigint-reentry.js",
        engine::text::MonoShaper::default(),
        no_log(),
    )
    .expect("mount");
    app.metrics(&metrics());
    let _ = pump_first(&mut app);
    app.test_eval("update()").expect("update with bigint types");
    let frame = app.frame(session::FrameTime::at(32.0));
    app.test_eval("check()").expect("verify String called");
    let faults = app.take_faults();
    assert!(
        faults.is_empty(),
        "unexpected reentrancy faults: {faults:?}"
    );
    let rendered = texts(&frame);
    assert!(rendered.iter().any(|t| t == "2:2"), "rendered={rendered:?}");
}

#[test]
fn partial_failure_recovery_resubmits_identical_types_spans_and_layout() {
    let source = tsx(r#"
        import { List, Text, mount, signal } from "impasto";
        const rows = signal([
            { id: "a", kind: "h", span: 2 },
            { id: "b", kind: "c", span: 1 },
            { id: "c", kind: "c", span: 1 },
        ]);
        mount(() => <List
            style={{ width: 200, height: 120 }}
            columns={2}
            gap={6}
            items={rows()}
            key={r => r.id}
            itemType={r => r.kind}
            span={r => r.span}
            estimatedItemHeight={24}
            renderItem={r => <Text style={{ height: 24 }}>{r().id}</Text>}
        />);
        globalThis.reorder = () => {
            rows.set([
                { id: "a", kind: "h", span: 2 },
                { id: "c", kind: "c", span: 1 },
                { id: "b", kind: "c", span: 1 },
            ]);
        };
    "#);
    let mut app = crate::JsSession::open(
        &source,
        "list-stage3-recover.js",
        engine::text::MonoShaper::default(),
        no_log(),
    )
    .expect("mount");
    app.metrics(&metrics());
    let _ = pump_first(&mut app);
    assert!(app.take_faults().is_empty());

    let _ = crate::player::test_take_stage3_publish_log();
    crate::player::test_set_fail_stage3_diff(true);
    app.test_eval("reorder()").expect("trigger stage3 failure");
    app.frame(session::FrameTime::at(32.0));
    crate::player::test_set_fail_stage3_diff(false);
    let faults = app.take_faults();
    assert!(
        faults
            .iter()
            .any(|f| f.message.contains("injected stage3 diff failure")),
        "expected stage3 failure, got {faults:?}"
    );

    let _ = crate::player::test_take_stage3_publish_log();
    app.test_eval("reorder()").expect("retry identical config");
    app.frame(session::FrameTime::at(48.0));
    assert!(app.take_faults().is_empty(), "retry produced faults");
    let log = crate::player::test_take_stage3_publish_log();
    assert!(log.contains(&"layout"), "missing layout republish: {log:?}");
    assert!(log.contains(&"types"), "missing types republish: {log:?}");
    assert!(log.contains(&"spans"), "missing spans republish: {log:?}");
}

#[test]
fn list_store_filter_preserves_viewport_and_recycles_rows() {
    let source = tsx(r#"
        import { List, Text, View, createListStore, mount, signal } from "impasto";
        const store = createListStore(
            Array.from({ length: 10 }, (_, i) => ({ id: i, label: "R" + i }))
        );
        const mode = signal("all");
        const filterPred = () => {
            const m = mode();
            if (m === "all") return null;
            if (m === "even") return (item) => item.id % 2 === 0;
            if (m === "odd") return (item) => item.id % 2 === 1;
            if (m === "none") return () => false;
            return null;
        };
        let refCalls = 0;
        let firstViewport = null;
        let renderMounts = 0;
        mount(() => <View style={{ height: 100, width: 160 }}>
            <List
                ref={(n) => {
                    refCalls += 1;
                    if (!firstViewport) firstViewport = n;
                    if (n !== firstViewport) throw new Error("viewport node replaced");
                }}
                style={{ flex: 1 }}
                store={store}
                filter={filterPred()}
                estimatedItemHeight={20}
                overscan={0}
                empty={<Text style={{ height: 20 }}>EMPTY</Text>}
                renderItem={(item, idx) => {
                    renderMounts += 1;
                    return <Text style={{ height: 20 }}>{() => `${idx()}:${item().label}`}</Text>;
                }}
            />
        </View>);
        globalThis.setMode = (m) => mode.set(m);
        globalThis.stats = () => ({ refCalls, renderMounts });
        globalThis.assertStats = (expectedRefCalls, maxMounts) => {
            if (refCalls !== expectedRefCalls) {
                throw new Error(`refCalls=${refCalls}, expected ${expectedRefCalls}`);
            }
            if (renderMounts > maxMounts) {
                throw new Error(`renderMounts=${renderMounts}, expected <= ${maxMounts}`);
            }
        };
    "#);
    let mut app = crate::JsSession::open(
        &source,
        "list-store-filter-recycle.js",
        engine::text::MonoShaper::default(),
        no_log(),
    )
    .expect("mount");
    app.metrics(&metrics());
    let frame = pump_first(&mut app);
    let out = texts(&frame);
    assert!(
        out.contains(&"0:R0".to_string()) && out.contains(&"4:R4".to_string()),
        "initial unfiltered rows: {out:?}"
    );
    app.test_eval("assertStats(1, 5)").expect("initial mounts");

    // Toggle to evens: 0, 2, 4 survive in place; 6, 8 reuse pooled slots -> zero new mounts!
    app.test_eval("setMode('even')").expect("filter even");
    let frame = app.frame(session::FrameTime::at(32.0));
    let out = texts(&frame);
    assert_eq!(
        out,
        vec!["0:R0", "1:R2", "2:R4", "3:R6", "4:R8"],
        "even rows: {out:?}"
    );
    app.test_eval("assertStats(1, 5)")
        .expect("even filter must reuse cells with zero new mounts");

    // Toggle to disjoint odds: recycles all 5 pooled slots -> still zero new mounts!
    app.test_eval("setMode('odd')").expect("filter odd");
    let frame = app.frame(session::FrameTime::at(48.0));
    let out = texts(&frame);
    assert_eq!(
        out,
        vec!["0:R1", "1:R3", "2:R5", "3:R7", "4:R9"],
        "odd rows: {out:?}"
    );
    app.test_eval("assertStats(1, 5)")
        .expect("odd filter must recycle pooled cells with zero new mounts");

    // Toggle to empty match: shows empty placeholder, does not tear down viewport.
    app.test_eval("setMode('none')").expect("filter none");
    let frame = app.frame(session::FrameTime::at(64.0));
    let out = texts(&frame);
    assert_eq!(out, vec!["EMPTY"], "empty placeholder: {out:?}");
    app.test_eval("assertStats(1, 5)").expect("empty filter");

    // Clear filter back to null: restores unfiltered rows using existing pooled cells!
    app.test_eval("setMode('all')").expect("clear filter");
    let frame = app.frame(session::FrameTime::at(80.0));
    let out = texts(&frame);
    assert_eq!(
        out,
        vec!["0:R0", "1:R1", "2:R2", "3:R3", "4:R4"],
        "restored unfiltered rows: {out:?}"
    );
    app.test_eval("assertStats(1, 5)")
        .expect("clearing filter must recycle cells with zero new mounts");
    let faults = app.take_faults();
    assert!(faults.is_empty(), "{faults:?}");
}

#[test]
fn list_store_dual_views_filtered_and_unfiltered_across_all_ops() {
    let source = tsx(r#"
        import { List, Text, View, createListStore, mount } from "impasto";
        const store = createListStore([
            { id: "a", active: true, kind: "a", span: 1 },
            { id: "b", active: false, kind: "b", span: 1 },
            { id: "c", active: true, kind: "a", span: 2 },
            { id: "d", active: false, kind: "b", span: 1 },
        ]);
        const filteredEvalCounts = new Map();
        mount(() => <View style={{ flexDirection: "row", height: 180, width: 320 }}>
            <List
                style={{ width: 160, height: 180 }}
                store={store}
                estimatedItemHeight={20}
                overscan={2}
                renderItem={(item, idx) => <Text style={{ height: 20 }}>{() => `U:${idx()}:${item().id}`}</Text>}
            />
            <List
                style={{ width: 160, height: 180 }}
                store={store}
                filter={(item) => item.active}
                columns={2}
                itemType={(item) => item.kind}
                span={(item) => item.span}
                estimatedItemHeight={20}
                overscan={2}
                empty={<Text style={{ height: 20 }}>F:EMPTY</Text>}
                renderItem={(item, idx) => <Text style={{ height: 20 }}>{() => {
                    const v = item();
                    filteredEvalCounts.set(v.id, (filteredEvalCounts.get(v.id) || 0) + 1);
                    return `F:${idx()}:${v.id}`;
                }}</Text>}
            />
        </View>);
        globalThis.doInsert = () => {
            store.insert(0, { id: "x", active: true, kind: "a", span: 1 });
            store.insert(2, { id: "y", active: false, kind: "b", span: 1 });
        };
        globalThis.doPush = () => {
            store.push(
                { id: "z1", active: false, kind: "b", span: 1 },
                { id: "z2", active: true, kind: "a", span: 1 },
            );
        };
        globalThis.doRemove = () => {
            // Current store: [x(T), a(T), y(F), b(F), c(T), d(F), z1(F), z2(T)]
            store.remove(2, 1); // remove y(F) -> filtered view unaffected
            store.remove(3, 1); // remove c(T) -> removed from filtered view
        };
        globalThis.doUpdateStay = () => {
            // Current store: [x(T), a(T), b(F), d(F), z1(F), z2(T)]
            // Filtered: [x, a, z2]
            filteredEvalCounts.clear();
            store.update(1, { id: "a*", active: true, kind: "a", span: 2 });
            store.update(2, { id: "b*", active: false, kind: "b", span: 1 });
        };
        globalThis.assertUpdateO1 = () => {
            if (filteredEvalCounts.get("x") || filteredEvalCounts.get("z2")) {
                throw new Error("untouched filtered rows re-evaluated: " + JSON.stringify([...filteredEvalCounts]));
            }
            if (filteredEvalCounts.get("a*") !== 1) {
                throw new Error("updated active row eval count != 1: " + JSON.stringify([...filteredEvalCounts]));
            }
        };
        globalThis.doUpdateEnterLeave = () => {
            // Make x leave filter, b* enter filter with type change
            store.update(0, { id: "x", active: false, kind: "a", span: 1 });
            store.update(2, { id: "b*", active: true, kind: "b", span: 2 });
        };
        globalThis.doUpdateMany = () => {
            // Current store: [x(F), a*(T), b*(T), d(F), z1(F), z2(T)]
            store.updateMany([
                [0, { id: "x+", active: true, kind: "a", span: 1 }],
                [5, { id: "z2-", active: false, kind: "b", span: 1 }],
            ]);
        };
        globalThis.doMove = () => {
            // Current store: [x+(T), a*(T), b*(T), d(F), z1(F), z2-(F)]
            store.move(0, 4); // [a*(T), b*(T), d(F), z1(F), x+(T), z2-(F)]
        };
        globalThis.doBatch = () => {
            store.batch(() => {
                store.push({ id: "p1", active: true, kind: "a", span: 1 });
                store.remove(1, 2); // removes b*(T), d(F)
                store.update(0, { id: "a!", active: true, kind: "a", span: 1 });
            });
            // Expected store: [a!(T), z1(F), x+(T), z2-(F), p1(T)]
        };
        globalThis.doResetEmptyMatch = () => {
            store.reset([
                { id: "n1", active: false, kind: "b", span: 1 },
                { id: "n2", active: false, kind: "b", span: 1 },
            ]);
        };
        globalThis.doResetNonEmpty = () => {
            store.reset([
                { id: "m1", active: true, kind: "a", span: 1 },
            ]);
        };
    "#);
    let mut app = crate::JsSession::open(
        &source,
        "list-store-dual-views.js",
        engine::text::MonoShaper::default(),
        no_log(),
    )
    .expect("mount");
    app.metrics(&metrics());
    let frame = pump_first(&mut app);

    let split_views = |frame: &session::FrameOutput| -> (Vec<String>, Vec<String>) {
        let all = texts(frame);
        let u = all
            .iter()
            .filter(|t| t.starts_with("U:"))
            .cloned()
            .collect();
        let f = all
            .iter()
            .filter(|t| t.starts_with("F:"))
            .cloned()
            .collect();
        (u, f)
    };

    let (u, f) = split_views(&frame);
    assert_eq!(u, vec!["U:0:a", "U:1:b", "U:2:c", "U:3:d"]);
    assert_eq!(f, vec!["F:0:a", "F:1:c"]);

    app.test_eval("doInsert()").expect("insert");
    let frame = app.frame(session::FrameTime::at(32.0));
    let (u, f) = split_views(&frame);
    assert_eq!(
        u,
        vec!["U:0:x", "U:1:a", "U:2:y", "U:3:b", "U:4:c", "U:5:d"]
    );
    assert_eq!(f, vec!["F:0:x", "F:1:a", "F:2:c"]);

    app.test_eval("doPush()").expect("push");
    let frame = app.frame(session::FrameTime::at(48.0));
    let (u, f) = split_views(&frame);
    assert_eq!(
        u,
        vec![
            "U:0:x", "U:1:a", "U:2:y", "U:3:b", "U:4:c", "U:5:d", "U:6:z1", "U:7:z2"
        ]
    );
    assert_eq!(f, vec!["F:0:x", "F:1:a", "F:2:c", "F:3:z2"]);

    app.test_eval("doRemove()").expect("remove");
    let frame = app.frame(session::FrameTime::at(64.0));
    let (u, f) = split_views(&frame);
    assert_eq!(
        u,
        vec!["U:0:x", "U:1:a", "U:2:b", "U:3:d", "U:4:z1", "U:5:z2"]
    );
    assert_eq!(f, vec!["F:0:x", "F:1:a", "F:2:z2"]);

    app.test_eval("doUpdateStay()").expect("update stay");
    let frame = app.frame(session::FrameTime::at(80.0));
    let (u, f) = split_views(&frame);
    assert_eq!(
        u,
        vec!["U:0:x", "U:1:a*", "U:2:b*", "U:3:d", "U:4:z1", "U:5:z2"]
    );
    assert_eq!(f, vec!["F:0:x", "F:1:a*", "F:2:z2"]);
    app.test_eval("assertUpdateO1()")
        .expect("O(1) filtered update");

    app.test_eval("doUpdateEnterLeave()").expect("enter/leave");
    let frame = app.frame(session::FrameTime::at(96.0));
    let (u, f) = split_views(&frame);
    assert_eq!(
        u,
        vec!["U:0:x", "U:1:a*", "U:2:b*", "U:3:d", "U:4:z1", "U:5:z2"]
    );
    assert_eq!(f, vec!["F:0:a*", "F:1:b*", "F:2:z2"]);

    app.test_eval("doUpdateMany()").expect("updateMany");
    let frame = app.frame(session::FrameTime::at(112.0));
    let (u, f) = split_views(&frame);
    assert_eq!(
        u,
        vec!["U:0:x+", "U:1:a*", "U:2:b*", "U:3:d", "U:4:z1", "U:5:z2-"]
    );
    assert_eq!(f, vec!["F:0:x+", "F:1:a*", "F:2:b*"]);

    app.test_eval("doMove()").expect("move");
    let frame = app.frame(session::FrameTime::at(128.0));
    let (u, f) = split_views(&frame);
    assert_eq!(
        u,
        vec!["U:0:a*", "U:1:b*", "U:2:d", "U:3:z1", "U:4:x+", "U:5:z2-"]
    );
    assert_eq!(f, vec!["F:0:a*", "F:1:b*", "F:2:x+"]);

    app.test_eval("doBatch()").expect("batch");
    let frame = app.frame(session::FrameTime::at(144.0));
    let (u, f) = split_views(&frame);
    assert_eq!(u, vec!["U:0:a!", "U:1:z1", "U:2:x+", "U:3:z2-", "U:4:p1"]);
    assert_eq!(f, vec!["F:0:a!", "F:1:x+", "F:2:p1"]);

    app.test_eval("doResetEmptyMatch()")
        .expect("reset empty match");
    let frame = app.frame(session::FrameTime::at(160.0));
    let (u, f) = split_views(&frame);
    assert_eq!(u, vec!["U:0:n1", "U:1:n2"]);
    assert_eq!(f, vec!["F:EMPTY"]);

    app.test_eval("doResetNonEmpty()").expect("reset non-empty");
    let frame = app.frame(session::FrameTime::at(176.0));
    let (u, f) = split_views(&frame);
    assert_eq!(u, vec!["U:0:m1"]);
    assert_eq!(f, vec!["F:0:m1"]);

    let faults = app.take_faults();
    assert!(faults.is_empty(), "{faults:?}");
}

#[test]
fn list_store_filter_exception_leaves_previous_projection_consistent() {
    let source = tsx(r#"
        import { List, Text, View, createListStore, mount, signal } from "impasto";
        const store = createListStore([
            { id: 0, ok: true },
            { id: 1, ok: false },
            { id: 2, ok: true },
            { id: 3, ok: true },
        ]);
        const mode = signal("ok");
        const pred = () => {
            const m = mode();
            if (m === "ok") return (item) => item.ok;
            if (m === "boom") {
                return (item, idx) => {
                    if (idx === 2) throw new Error("filter-boom");
                    return true;
                };
            }
            if (m === "even") return (item) => item.id % 2 === 0;
            return null;
        };
        mount(() => <View style={{ height: 120, width: 160 }}>
            <List
                style={{ flex: 1 }}
                store={store}
                filter={pred()}
                estimatedItemHeight={20}
                overscan={1}
                renderItem={(item, idx) => <Text style={{ height: 20 }}>{() => `${idx()}:${item().id}`}</Text>}
            />
        </View>);
        globalThis.setMode = (m) => mode.set(m);
        globalThis.pushRow = () => store.push({ id: 4, ok: true });
    "#);
    let mut app = crate::JsSession::open(
        &source,
        "list-store-filter-exc.js",
        engine::text::MonoShaper::default(),
        no_log(),
    )
    .expect("mount");
    app.metrics(&metrics());
    let frame = pump_first(&mut app);
    assert_eq!(texts(&frame), vec!["0:0", "1:2", "2:3"]);

    // Switching to a throwing predicate must report error without corrupting the previous projection.
    app.test_eval("setMode('boom')")
        .expect("trigger throwing filter");
    let _ = app.frame(session::FrameTime::at(32.0));
    let faults = app.take_faults();
    assert!(
        faults.iter().any(|f| f.message.contains("filter-boom")),
        "expected filter-boom fault, got {faults:?}"
    );

    // Existing store mutations still use the intact previous predicate cleanly!
    app.test_eval("pushRow()")
        .expect("push after failed filter");
    let frame = app.frame(session::FrameTime::at(48.0));
    assert_eq!(texts(&frame), vec!["0:0", "1:2", "2:3", "3:4"]);

    // Subsequent valid filter transition works cleanly.
    app.test_eval("setMode('even')").expect("recover to even");
    let frame = app.frame(session::FrameTime::at(64.0));
    assert_eq!(texts(&frame), vec!["0:0", "1:2", "2:4"]);
    let faults = app.take_faults();
    assert!(faults.is_empty(), "{faults:?}");
}

#[test]
fn list_store_filter_reentrant_read_and_mutation_is_borrow_safe() {
    let source = tsx(r#"
        import { List, Text, View, createListStore, mount, signal } from "impasto";
        const store = createListStore([
            { id: 0, keep: true },
            { id: 1, keep: false },
            { id: 2, keep: true },
        ]);
        let injectedOnScan = false;
        let injectedOnPush = false;
        let readsObserved = 0;
        const mode = signal("initial");
        const pred = () => {
            if (mode() === "initial") {
                return (item, rawIdx) => {
                    if (store.length > 0 && store.at(rawIdx) === item) {
                        readsObserved += 1;
                    }
                    if (!injectedOnPush && item.id === 10) {
                        injectedOnPush = true;
                        store.push({ id: 11, keep: true });
                    }
                    return item.keep;
                };
            }
            return (item, rawIdx) => {
                if (store.length > 0 && store.at(rawIdx) === item) {
                    readsObserved += 1;
                }
                if (!injectedOnScan && rawIdx === 1) {
                    injectedOnScan = true;
                    store.push({ id: 99, keep: true });
                }
                return item.keep && item.id > 0;
            };
        };
        mount(() => <View style={{ height: 160, width: 160 }}>
            <List
                style={{ flex: 1 }}
                store={store}
                filter={pred()}
                estimatedItemHeight={20}
                overscan={2}
                renderItem={(item, idx) => <Text style={{ height: 20 }}>{() => `${idx()}:${item().id}`}</Text>}
            />
        </View>);
        globalThis.triggerReentrantPush = () => store.push({ id: 10, keep: true });
        globalThis.triggerReentrantScan = () => mode.set("rescan");
        globalThis.assertReads = () => {
            if (readsObserved === 0) throw new Error("expected reentrant reads");
        };
    "#);
    let mut app = crate::JsSession::open(
        &source,
        "list-store-filter-reentrant.js",
        engine::text::MonoShaper::default(),
        no_log(),
    )
    .expect("mount");
    app.metrics(&metrics());
    let frame = pump_first(&mut app);
    assert_eq!(texts(&frame), vec!["0:0", "1:2"]);

    app.test_eval("triggerReentrantPush()")
        .expect("reentrant push inside filter");
    let frame = app.frame(session::FrameTime::at(32.0));
    let out = texts(&frame);
    assert!(
        out.contains(&"0:0".to_string())
            && out.contains(&"1:2".to_string())
            && out.contains(&"2:10".to_string())
            && out.contains(&"3:11".to_string()),
        "reentrant push result: {out:?}"
    );

    app.test_eval("triggerReentrantScan()")
        .expect("reentrant push during filter rescan");
    let frame = app.frame(session::FrameTime::at(48.0));
    app.test_eval("assertReads()").expect("verify reads");
    let out = texts(&frame);
    assert_eq!(out, vec!["0:2", "1:10", "2:11"], "after rescan: {out:?}");
    let faults = app.take_faults();
    assert!(faults.is_empty(), "{faults:?}");
}

#[test]
fn list_store_filter_validation_and_unmount_cleanup() {
    // 1. Non-function filter must throw TypeError.
    let bad_type_src = tsx(r#"
        import { List, Text, createListStore, mount } from "impasto";
        const store = createListStore([1, 2, 3]);
        mount(() => <List
            style={{ width: 160, height: 100 }}
            store={store}
            filter={123}
            renderItem={x => <Text>{x()}</Text>}
        />);
    "#);
    let bad_err = crate::JsSession::open(
        &bad_type_src,
        "list-filter-bad-type.js",
        engine::text::MonoShaper::default(),
        no_log(),
    )
    .err()
    .expect("non-function filter should fail");
    assert!(
        bad_err.to_string().contains("filter must be a function"),
        "expected filter TypeError, got {bad_err}"
    );

    // 1b. filter without store must throw TypeError.
    let no_store_src = tsx(r#"
        import { List, Text, mount } from "impasto";
        mount(() => <List
            style={{ width: 160, height: 100 }}
            items={[1, 2, 3]}
            filter={x => x > 1}
            renderItem={x => <Text>{x()}</Text>}
        />);
    "#);
    let no_store_err = crate::JsSession::open(
        &no_store_src,
        "list-filter-no-store.js",
        engine::text::MonoShaper::default(),
        no_log(),
    )
    .err()
    .expect("filter without store should fail");
    assert!(
        no_store_err.to_string().contains("filter requires store"),
        "expected filter requires store TypeError, got {no_store_err}"
    );

    // 2. Unmount releases store_filter and unsubscribes from store cleanly.
    let unmount_src = tsx(r#"
        import { List, Text, View, createListStore, mount, signal } from "impasto";
        const store = createListStore([1, 2, 3, 4]);
        const show = signal(true);
        const mod = signal(2);
        let predCallsAfterUnmount = 0;
        let unmounted = false;
        mount(() => <View style={{ width: 160, height: 100 }}>
            {() => show() ? <List
                style={{ flex: 1 }}
                store={store}
                filter={(item) => {
                    if (unmounted) predCallsAfterUnmount += 1;
                    return item % mod() === 0;
                }}
                estimatedItemHeight={20}
                renderItem={x => <Text style={{ height: 20 }}>{x()}</Text>}
            /> : <Text>gone</Text>}
        </View>);
        globalThis.switchPred = () => mod.set(3);
        globalThis.doUnmount = () => {
            unmounted = true;
            show.set(false);
        };
        globalThis.mutateAfterUnmount = () => {
            store.push(5, 6);
            store.update(0, 9);
            if (predCallsAfterUnmount !== 0) {
                throw new Error("filter called after unmount: " + predCallsAfterUnmount);
            }
        };
    "#);
    let mut app = crate::JsSession::open(
        &unmount_src,
        "list-filter-unmount.js",
        engine::text::MonoShaper::default(),
        no_log(),
    )
    .expect("mount");
    app.metrics(&metrics());
    pump_first(&mut app);
    app.test_eval("switchPred()").expect("switch predicate");
    app.frame(session::FrameTime::at(32.0));
    app.test_eval("doUnmount()").expect("unmount");
    let frame = app.frame(session::FrameTime::at(48.0));
    assert_eq!(texts(&frame), vec!["gone"]);
    app.test_eval("mutateAfterUnmount()")
        .expect("mutate store after unmount");
    let _ = app.run_js_gc();
    let faults = app.take_faults();
    assert!(faults.is_empty(), "{faults:?}");
}
