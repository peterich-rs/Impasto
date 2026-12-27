use super::*;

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
    let mut app = crate::session::JsSession::open(
        &source,
        "t4_4.js",
        impasto::ui::text::MonoShaper::default(),
        no_log(),
    )
    .expect("mount");
    app.metrics(&metrics());
    pump_first(&mut app);
    app.test_verify_topology();

    // Fault-inject StagedInsert failure: impasto::ui::Tree must NOT diverge from mirror children.
    crate::session::player::test_set_fail_stage_edge(true);
    let insert_res = app.test_eval("tryInsert()");
    crate::session::player::test_set_fail_stage_edge(false);
    assert!(insert_res.is_err(), "injected StagedInsert fault must fail");
    app.test_verify_topology();

    // Fault-inject StagedRange failure during dynamic range update: topology must stay consistent.
    crate::session::player::test_set_fail_stage_edge(true);
    let _ = app.test_eval(r#"updateItems(["c", "a", "d"])"#);
    let _ = app.frame(session::FrameTime::at(16.0));
    crate::session::player::test_set_fail_stage_edge(false);
    app.test_verify_topology();

    // Subsequent normal update succeeds cleanly.
    app.test_eval(r#"updateItems(["d", "b", "a"])"#)
        .expect("recover");
    let frame = app.frame(session::FrameTime::at(32.0));
    app.test_verify_topology();
    assert_eq!(texts(&frame), vec!["d", "b", "a"]);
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
    let mut app = crate::session::JsSession::open(
        &source,
        "list-key-edge-fail.js",
        impasto::ui::text::MonoShaper::default(),
        no_log(),
    )
    .expect("mount");
    app.metrics(&metrics());
    let _ = pump_first(&mut app);
    assert!(app.take_faults().is_empty());

    crate::session::player::test_set_fail_key_edge_at(Some(3));
    app.test_eval("replaceObjects(10)").expect("trigger fail");
    app.frame(session::FrameTime::at(32.0));
    let reclaimed = crate::session::player::test_last_reclaimed_key_slots();
    crate::session::player::test_set_fail_key_edge_at(None);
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
    let mut app = crate::session::JsSession::open(
        &source,
        "list-stage3-recover.js",
        impasto::ui::text::MonoShaper::default(),
        no_log(),
    )
    .expect("mount");
    app.metrics(&metrics());
    let _ = pump_first(&mut app);
    assert!(app.take_faults().is_empty());

    let _ = crate::session::player::test_take_stage3_publish_log();
    crate::session::player::test_set_fail_stage3_diff(true);
    app.test_eval("reorder()").expect("trigger stage3 failure");
    app.frame(session::FrameTime::at(32.0));
    crate::session::player::test_set_fail_stage3_diff(false);
    let faults = app.take_faults();
    assert!(
        faults
            .iter()
            .any(|f| f.message.contains("injected stage3 diff failure")),
        "expected stage3 failure, got {faults:?}"
    );

    let _ = crate::session::player::test_take_stage3_publish_log();
    app.test_eval("reorder()").expect("retry identical config");
    app.frame(session::FrameTime::at(48.0));
    assert!(app.take_faults().is_empty(), "retry produced faults");
    let log = crate::session::player::test_take_stage3_publish_log();
    assert!(log.contains(&"layout"), "missing layout republish: {log:?}");
    assert!(log.contains(&"types"), "missing types republish: {log:?}");
    assert!(log.contains(&"spans"), "missing spans republish: {log:?}");
}
