use super::*;

#[test]
fn detaching_focused_subtree_commits_before_reentrant_blur() {
    let mut app = launch(
        r#"
        import { View, flush, focused, mount, signal } from "impasto";
        import { prop } from "impasto:rt";
        const children = signal([]);
        let count = 0;
        const sibling = View({ style: { width: 17, height: 15 } });
        const child = View({ focusable: true, onBlur: () => {
            count++;
            if (focused() !== null || sibling.rect().width !== 83)
                throw Error("blur saw stale interactive state or geometry");
            prop(sibling, "testID", "blur committed");
        } });
        children.set([child]);
        mount(() => <View>{sibling}{children()}</View>);
        globalThis.checkFence = () => {
            child.focus();
            prop(sibling, "style", { width: 83, height: 15 });
            flush(() => children.set([]));
            if (count !== 1) throw Error("blur did not run inside the detach");
            flush(() => children.set([child]));
        };
        "#,
    );
    pump_first(&mut app);
    app.test_eval("checkFence()")
        .expect("detach and reinsert during one script phase");
    app.test_collect_garbage()
        .expect("collect wrapper releases");
    app.test_verify_topology();
    assert!(app.take_faults().is_empty());
}

#[test]
fn animate_v2_retargets_committed_style_and_can_be_cancelled_in_the_same_phase() {
    let mut app = launch(
        r#"
        import { mount, View } from "impasto";
        import { animate } from "impasto/motion";
        import { prop } from "impasto:rt";
        const node = View({ style: { width: 80, height: 50 } });
        mount(() => node);
        globalThis.retarget = () => {
            prop(node, "style", { width: 80, height: 50, opacity: 0.4 });
            const first = animate(node, { opacity: [0.4, 0.9] }, { stiffness: 250, damping: 30 });
            const second = animate(node, { opacity: [0.1, 0.7] }, { stiffness: 250, damping: 30 });
            if (first.id === second.id) throw Error("animation track was reused");
            first.stop();
            globalThis.stop = () => second.stop();
        };
        "#,
    );
    pump_first(&mut app);
    app.test_eval("retarget()")
        .expect("retarget after buffered style");
    assert!(app.test_motion_active());
    app.test_eval("stop()").expect("cancel retargeted track");
    assert!(!app.test_motion_active());
    assert!(app.take_faults().is_empty());
}

#[test]
fn a_collected_parent_retires_a_retained_child_handle_without_affecting_reuse() {
    let mut app = launch(
        r#"
        import { mount, View } from "impasto";
        import { append, element, prop } from "impasto:rt";
        const root = View({});
        mount(() => root);
        globalThis.stage = () => {
            const parent = element("view");
            globalThis.retired = element("text");
            append(parent, retired);
        };
        globalThis.reuse = () => {
            const fresh = element("text");
            append(root, fresh);
            prop(fresh, "value", "live");
            try {
                prop(retired, "value", "stale");
                throw Error("accepted a setter from a retired handle");
            } catch (error) {
                if (!(error instanceof TypeError)) throw error;
            }
            if (retired.sceneRect() !== null || fresh.getText() !== "live")
                throw Error("stale handle addressed the live tree");
            globalThis.retired = null;
        };
        "#,
    );
    app.test_eval("stage()")
        .expect("create a pending detached subtree");
    app.test_collect_garbage()
        .expect("retire the detached subtree");
    app.test_eval("reuse()").expect("reuse scene slots");
    app.test_collect_garbage()
        .expect("ignore the stale wrapper release");
    app.test_verify_topology();
    assert_eq!(texts(&pump_first(&mut app)), ["live"]);
    assert!(app.take_faults().is_empty());
}

#[test]
fn buffered_input_value_keeps_composition_and_updates_the_autofill_baseline() {
    let mut app = launch(
        r#"
        import { Input, mount, signal } from "impasto";
        const value = signal("seed");
        let input;
        const changes = [];
        mount(() => <Input ref={node => { input = node; }} value={value()}
            autofill="username" keyboardType="email" onChange={text => changes.push(text)}/>);
        globalThis.focusInput = () => input.focus();
        globalThis.control = () => value.set("seedXY");
        globalThis.checkInput = () => {
            if (input.getText() !== "filled" || changes.join("|") !== "seedX|filled")
                throw Error(JSON.stringify(changes));
        };
        "#,
    );
    app.set_autofill_enabled(true);
    app.set_semantics_enabled(true);
    pump_first(&mut app);
    let before = app.semantics().expect("initial semantics");
    let field = before
        .nodes
        .iter()
        .find(|node| node.autofill.is_some())
        .unwrap();
    assert_eq!(field.autofill.as_ref().unwrap().value, "seed");
    app.test_eval("focusInput()").expect("focus input");
    let frame = app.frame(FrameTime::at(16.0));
    assert!(
        matches!(frame.ime, Some(ImeUpdate::Show(ref state)) if state.text == "seed"
        && state.selection == (4..4) && state.keyboard == session::KeyboardType::Email)
    );
    app.input(InputEvent::SetComposing("X".to_owned()));
    app.test_eval("control()")
        .expect("replace the controlled value during composition");
    let frame = app.frame(FrameTime::at(32.0));
    assert!(matches!(frame.ime, Some(ImeUpdate::Update(ref state))
        if state.text == "seedXY" && state.composing == Some(4..5)));
    app.semantics_action(impasto::ui::semantics::SemanticsAction::Autofill {
        id: field.id,
        text: "filled".to_owned(),
    });
    app.test_eval("checkInput()")
        .expect("autofill crosses the committed editor baseline");
    assert!(app.take_faults().is_empty());
}

#[test]
fn reordered_keyed_rows_hit_topmost_in_logical_order() {
    let mut app = launch(
        r#"
        import { List, View, mount, signal } from "impasto";
        const items = signal([1, 2]);
        const hits = [];
        mount(() => <List items={items()} key={item => item} estimatedItemHeight={20}
            style={{ width: 60, height: 60, flexGrow: 0 }}
            renderItem={(item, index) => <View style={{
                width: 60, height: 20,
                transform: index() === 0 ? "translateY(10px)" : undefined
            }} onClick={() => hits.push(item())}/>}/>);
        globalThis.swap = () => items.set([2, 1]);
        globalThis.expectHit = expected => {
            const hit = hits.shift();
            if (hit !== expected) throw Error("expected row " + expected + ", hit " + hit);
        };
    "#,
    );
    pump_first(&mut app);
    let click = |app: &mut JsSession, time| {
        app.pointer(PointerEvent::new(Phase::Down, 5.0, 25.0, time));
        app.pointer(PointerEvent::new(Phase::Up, 5.0, 25.0, time + 4.0));
        app.frame(FrameTime::at(time + 8.0));
    };
    click(&mut app, 20.0);
    app.test_eval("expectHit(2)").expect("hit the second row");
    app.test_eval("swap()").expect("swap keyed rows");
    app.frame(FrameTime::at(32.0));
    click(&mut app, 40.0);
    app.test_eval("expectHit(1)")
        .expect("hit the new second row");
}

#[test]
fn keyed_list_updates_replaced_item_in_the_same_array() {
    let mut app = launch(
        r#"
        import { List, Text, mount, signal } from "impasto";
        const rows = [{ id: 1, title: "before" }];
        const tick = signal(0);
        let renders = 0;
        mount(() => List({
            get items() { tick(); return rows; },
            key: row => row.id,
            style: { width: 100, height: 60, flexGrow: 0 },
            renderItem: item => { renders++; return <Text>{item().title}</Text>; }
        }));
        globalThis.replaceItem = () => {
            rows[0] = { id: 1, title: "after" };
            tick.set(1);
        };
        globalThis.checkRenders = () => {
            if (renders !== 1) throw Error("replaced item remounted its row");
        };
    "#,
    );
    assert_eq!(texts(&pump_first(&mut app)), ["before"]);
    app.test_eval("replaceItem()")
        .expect("replace item in place");
    assert_eq!(texts(&app.frame(FrameTime::at(32.0))), ["after"]);
    app.test_eval("checkRenders()")
        .expect("reuse the keyed row");
}

#[test]
fn canvas_in_a_spare_list_row_does_not_draw() {
    let mut app = launch(
        r#"
        import { Canvas, List, mount, signal } from "impasto";
        const items = signal([1]);
        const color = signal("red");
        let draws = 0;
        mount(() => <List items={items()} style={{ width: 100, height: 60, flexGrow: 0 }}
            renderItem={() => <Canvas style={{ width: 32, height: 32, transform: "scale(1.1)" }}
                draw={ctx => { draws++; ctx.fillStyle = color(); ctx.fillRect(0, 0, 32, 32); }}/>}/>);
        globalThis.remove = () => {
            if (!draws) throw Error("the mounted row did not draw");
            items.set([]);
        };
        globalThis.invalidate = () => { draws = 0; color.set("blue"); };
        globalThis.checkDraws = () => {
            if (draws) throw Error("spare row drew " + draws + " times");
        };
    "#,
    );
    pump_first(&mut app);
    app.test_eval("remove()").expect("park the Canvas row");
    app.frame(FrameTime::at(32.0));
    app.test_eval("invalidate()")
        .expect("invalidate the parked Canvas");
    app.frame(FrameTime::at(48.0));
    app.test_eval("checkDraws()")
        .expect("skip the parked Canvas");
}

#[test]
fn nested_scroll_controller_detaches_and_reattaches_with_list_row() {
    let mut app = launch(
        r#"
        import { List, Scroll, View, createScrollController, mount, signal } from "impasto";
        const items = signal([1]);
        const ctl = createScrollController();
        let original;
        mount(() => <List items={items()} style={{ width: 100, height: 60, flexGrow: 0 }}
            renderItem={() => <Scroll controller={ctl} style={{ width: 60, height: 20 }}>
                <View style={{ height: 40 }}/>
            </Scroll>}/>);
        globalThis.remove = () => {
            original = ctl.node();
            if (!original) throw Error("controller was not attached");
            items.set([]);
        };
        globalThis.restore = () => {
            if (ctl.node() !== null) throw Error("controller remained attached to a spare row");
            items.set([1]);
        };
        globalThis.checkReused = () => {
            if (ctl.node() !== original) throw Error("controller did not reattach to the reused row");
        };
    "#,
    );
    pump_first(&mut app);
    app.test_eval("remove()").expect("park the scroll row");
    app.frame(FrameTime::at(32.0));
    app.test_eval("restore()")
        .expect("detach the parked controller");
    app.frame(FrameTime::at(48.0));
    app.test_eval("checkReused()")
        .expect("reattach the controller");
}

#[test]
fn canvas_draw_can_query_scroll_controller_but_cannot_scroll() {
    let mut app = launch(
        r#"
        import { Canvas, Scroll, createScrollController, mount, signal } from "impasto";
        const ctl = createScrollController();
        const mutate = signal(false);
        let offset, node, error;
        mount(() => <Scroll controller={ctl} style={{ width: 32, height: 32 }}>
            <Canvas style={{ width: 32, height: 64 }} draw={ctx => {
                offset = ctl.offset().y;
                node = ctl.node();
                if (mutate()) {
                    try { ctl.scrollTo(0, 10); } catch (e) { error = e.code; }
                }
                ctx.fillRect(0, 0, 32, 32);
            }}/>
        </Scroll>);
        globalThis.tryMutation = () => {
            if (offset !== 0 || !node || error) throw Error("initial query failed: " + error);
            mutate.set(true);
        };
        globalThis.checkBlocked = () => {
            if (error !== "DrawSideEffect" || ctl.offset().y !== 0)
                throw Error("scroll mutation was not blocked: " + error);
        };
    "#,
    );
    pump_first(&mut app);
    app.test_eval("tryMutation()")
        .expect("allow scroll queries in draw");
    app.frame(FrameTime::at(32.0));
    app.test_eval("checkBlocked()")
        .expect("block scrolling from draw");
}

#[test]
fn list_reads_empty_getter_only_while_empty() {
    let mut app = launch(
        r#"
        import { List, Text, mount, signal } from "impasto";
        const items = signal([1]);
        let reads = 0;
        mount(() => List({
            get items() { return items(); },
            get empty() { reads++; return <Text>empty</Text>; },
            style: { width: 100, height: 60, flexGrow: 0 },
            renderItem: item => <Text>{"row " + item()}</Text>
        }));
        globalThis.setItems = next => items.set(next);
        globalThis.checkReads = expected => {
            if (reads !== expected) throw Error("expected " + expected + " empty reads, got " + reads);
        };
    "#,
    );
    assert_eq!(texts(&pump_first(&mut app)), ["row 1"]);
    app.test_eval("checkReads(0)")
        .expect("skip the empty getter on mount");
    app.test_eval("setItems([])").expect("empty the list");
    assert_eq!(texts(&app.frame(FrameTime::at(32.0))), ["empty"]);
    app.test_eval("checkReads(1)")
        .expect("evaluate the empty getter");
    app.test_eval("setItems([1])").expect("restore the row");
    assert_eq!(texts(&app.frame(FrameTime::at(48.0))), ["row 1"]);
    app.test_eval("checkReads(1)")
        .expect("skip the empty getter with a row");
}

#[test]
fn spread_ref_and_child_cleanup_can_queue_new_sources() {
    let mut app = launch(
        r#"
        import { Text, View, cleanup, flush, mount, signal } from "impasto";
        import { spread } from "impasto:rt";
        const source = signal({});
        const seen = [];
        const target = View({});
        const row = label => () => {
            cleanup(() => {
                seen.push(label);
                if (label === "first") flush(() => source.set({children: row("latest")}));
            });
            return <Text>{label}</Text>;
        };
        mount(() => target);
        globalThis.start = () => {
            source.set({
                ref: () => flush(() => source.set({children: row("first")})),
                children: row("stale ref")
            });
            spread(target, source);
        };
        globalThis.replace = () => flush(() => source.set({children: row("stale cleanup")}));
        globalThis.clear = () => flush(() => source.set({}));
        globalThis.checkCleanups = () => {
            if (seen.join(",") !== "first,stale cleanup,latest") throw Error(seen.join(","));
        };
        "#,
    );
    pump_first(&mut app);
    app.test_eval("start()")
        .expect("spread ref changed the source");
    assert_eq!(texts(&app.frame(FrameTime::at(16.))), ["first"]);
    app.test_eval("replace()")
        .expect("cleanup replaced the pending source");
    assert_eq!(texts(&app.frame(FrameTime::at(32.))), ["latest"]);
    app.test_eval("clear(); checkCleanups()")
        .expect("each child owner was cleaned up exactly once");
    app.test_collect_garbage()
        .expect("collect the old spread sources");
    app.test_verify_topology();
    assert!(app.take_faults().is_empty());
}

#[test]
fn each_superseded_during_render_yields_to_the_newer_rows() {
    let mut app = launch(
        r#"
        import { Text, cleanup, flush, mount, signal, untracked } from "impasto";
        import { each } from "impasto:rt";
        const items = signal([0]);
        const log = [];
        let rows;
        mount(() => {
            rows = each(items, item => {
                const value = item();
                cleanup(() => log.push(value));
                if (value === 1) {
                    items.set([2]);
                    untracked(rows);
                }
                return <Text>{value}</Text>;
            });
            return rows;
        });
        globalThis.replace = () => {
            flush(() => items.set([1]));
            if (log.filter(value => value === 1).length !== 1)
                throw Error("staged row did not clean up exactly once: " + log);
        };
        "#,
    );
    assert_eq!(texts(&pump_first(&mut app)), ["0"]);
    app.test_eval("replace()")
        .expect("superseded render yields cleanly");
    assert_eq!(texts(&app.frame(FrameTime::at(16.))), ["2"]);
    assert!(app.take_faults().is_empty());
}

#[test]
fn bigint_keys_keep_the_same_rows_distinct_from_strings() {
    let mut app = launch(
        r#"
        import { View, List, Text, mount, signal, untracked } from "impasto";
        const big = "100000000000000000000000000000000001";
        const items = signal([1n, "1", BigInt(big)].map(key => ({key})));
        const eachRows = new Map(), listRows = new Map();
        const render = (rows, name) => (item, index) => {
            rows.set(untracked(() => item().key), { item, index });
            return <Text style={{height: 20}}>{name + ":" + String(item().key)}</Text>;
        };
        mount(() => <View>
            <Each of={items()} key={item => item.key}>{render(eachRows, "each")}</Each>
            <List style={{width: 160, height: 80}} estimatedItemHeight={20}
                items={items()} key={item => item.key} renderItem={render(listRows, "list")}/>
        </View>);
        let original;
        globalThis.reorder = () => {
            const keys = [BigInt(big), "1", 1n];
            original = [eachRows, listRows].map(rows => keys.map(key => rows.get(key)));
            items.set(keys.map(key => ({key})));
        };
        globalThis.verify = () => {
            for (const [j, rows] of [eachRows, listRows].entries()) {
                items().forEach((item, i) => {
                    const row = original[j][i];
                    if (!row || rows.get(item.key) !== row || row.item() !== item || row.index() !== i)
                        throw Error("lost keyed row " + j + ":" + i);
                });
            }
        };
        "#,
    );
    assert_eq!(texts(&pump_first(&mut app)).len(), 6);
    app.test_eval("reorder()")
        .expect("replace and reorder keyed items");
    app.frame(FrameTime::at(16.));
    app.test_eval("verify()")
        .expect("both keyed lists preserved their row identity");
    assert!(app.take_faults().is_empty());
}

#[test]
fn sticky_list_indices_can_be_enabled_and_replaced_after_mount() {
    let mut app = launch(
        r#"
        import { List, Text, createScrollController, mount, signal } from "impasto";
        const sticky = signal(undefined);
        const controller = createScrollController();
        const props = new Proxy({
            items: Array.from({length: 20}, (_, i) => i),
            controller,
            overscan: 0,
            style: {height: 60, width: 120},
            estimatedItemHeight: 20,
            renderItem: item => <Text style={{height: 20}}>{"row:" + item()}</Text>
        }, {
            get(target, name) {
                return name === "stickyIndices" ? sticky() : Reflect.get(target, name);
            }
        });
        mount(() => List(props));
        globalThis.jump = () => controller.scrollTo(0, 100);
        globalThis.pin = index => sticky.set(index === null ? undefined : [index]);
        "#,
    );
    pump_first(&mut app);
    app.test_eval("jump()").expect("scroll past both headers");
    let before = texts(&app.frame(FrameTime::at(16.)));
    assert!(!before.iter().any(|text| text == "row:0" || text == "row:2"));
    app.test_eval("pin(0)").expect("enable sticky headers");
    assert!(
        texts(&app.frame(FrameTime::at(32.)))
            .iter()
            .any(|text| text == "row:0")
    );
    app.test_eval("pin(2)")
        .expect("replace sticky headers without scrolling");
    let after = texts(&app.frame(FrameTime::at(48.)));
    assert!(after.iter().any(|text| text == "row:2"));
    assert!(!after.iter().any(|text| text == "row:0"));
    app.test_eval("pin(null)").expect("remove sticky headers");
    assert!(
        !texts(&app.frame(FrameTime::at(64.)))
            .iter()
            .any(|text| text == "row:2")
    );
}

#[test]
fn list_updates_and_recycles_cells_while_js_collects() {
    let mut app = launch(
        r#"
        import { List, Scroll, Text, createScrollController, mount, signal } from "impasto";
        const items = signal(Array.from({length: 40}, (_, i) => ({id: i, text: "old:" + i})));
        const main = createScrollController();
        mount(() => <List items={items()} key={item => {
            if (item.id % 8 === 0) globalThis.collectGarbage?.();
            return item.id;
        }} controller={main} style={{height: 80, width: 120}}
            estimatedItemHeight={20} overscan={0} stickyIndices={[0]}
            renderItem={item => {
                globalThis.collectGarbage?.();
                const scroll = createScrollController();
                return <Scroll axis="horizontal" controller={scroll} style={{height: 20}}>
                    <Text>{() => {
                        globalThis.collectGarbage?.();
                        return item().text;
                    }}</Text>
                </Scroll>;
            }}/>);
        globalThis.update = () => {
            items.set(Array.from({length: 35}, (_, i) => ({id: i + 5, text: "new:" + (i + 5)})));
            main.scrollTo(0, 220);
        };
        "#,
    );
    app.test_install_gc_binding()
        .expect("install QuickJS collection hook");
    assert!(
        texts(&pump_first(&mut app))
            .iter()
            .any(|text| text == "old:0")
    );
    app.test_eval("update()")
        .expect("recycle rows after replacing the item array");
    let output = texts(&app.frame(FrameTime::at(16.)));
    assert!(output.iter().any(|text| text == "new:5"));
    assert!(output.iter().any(|text| text == "new:16"));
    assert!(!output.iter().any(|text| text.starts_with("old:")));
    app.test_collect_garbage().unwrap();
    app.test_verify_topology();
    assert!(app.take_faults().is_empty());
}

#[test]
fn list_key_extraction_stops_at_the_native_deadline() {
    let mut app = launch(
        r#"
        import { List, Text, mount, signal } from "impasto";
        const items = signal([0]);
        mount(() => <List items={items()} style={{height: 60, width: 120}}
            renderItem={item => <Text>{item()}</Text>}/>);
        globalThis.replace = () => {
            const next = Array.from({length: 80}, (_, i) => i);
            Object.defineProperty(next, 0, { get: globalThis.expireNativeDeadline });
            Object.defineProperty(next, 64, { get: globalThis.afterNativeDeadline });
            items.set(next);
        };
        "#,
    );
    let reached_probe = app.test_install_deadline_probes().unwrap();
    assert_eq!(texts(&pump_first(&mut app)), ["0"]);
    app.test_eval("replace()").expect("queue list update");
    app.frame(FrameTime::at(16.));
    assert!(!reached_probe.get(), "list read past the expired deadline");
    assert!(
        app.take_faults()
            .iter()
            .any(|fault| fault.message.contains("interrupted"))
    );
}

#[test]
fn list_render_failure_disposes_the_staged_cell_and_can_retry() {
    let mut app = launch(
        r#"
        import { List, Text, cleanup, mount } from "impasto";
        let failure = "render";
        let cleaned = 0;
        mount(() => <List items={[1]} style={{height: 60, width: 120}}
            renderItem={() => {
                cleanup(() => cleaned++);
                if (failure === "render") throw Error("renderItem failed");
                if (failure === "children") return () => { throw Error("list child failed"); };
                return <Text>recovered</Text>;
            }}/>);
        globalThis.retry = (count, next) => {
            if (cleaned !== count) throw Error("staged cell cleanup count " + cleaned);
            failure = next;
        };
        "#,
    );
    assert!(texts(&pump_first(&mut app)).is_empty());
    assert!(
        app.take_faults()
            .iter()
            .any(|fault| fault.message.contains("renderItem failed"))
    );
    app.test_eval("retry(1, 'children')")
        .expect("observe cleanup after renderItem threw");
    assert!(texts(&app.frame(FrameTime::at(16.))).is_empty());
    assert!(
        app.take_faults()
            .iter()
            .any(|fault| fault.message.contains("list child failed"))
    );
    app.test_eval("retry(2, null)")
        .expect("observe cleanup after inserting the lazy child");
    assert_eq!(texts(&app.frame(FrameTime::at(32.))), ["recovered"]);
    app.test_verify_topology();
    assert!(app.take_faults().is_empty());
}

#[test]
fn sync_geometry_applies_styles_written_by_a_style_triggered_blur() {
    let mut app = launch(
        r#"
        import { Input, View, focused, mount } from "impasto";
        import { prop } from "impasto:rt";
        const sibling = View({style: {width: 18, height: 15}});
        const input = Input({onBlur: () => prop(sibling, "style", {width: 91, height: 15})});
        mount(() => <View>{input}{sibling}</View>);
        globalThis.checkGeometry = () => {
            input.focus();
            if (focused() !== input) throw Error("input did not focus");
            prop(input, "style", {display: "none"});
            const width = sibling.rect().width;
            if (width !== 91 || focused() !== null) throw Error("stale geometry: " + width);
        };
        "#,
    );
    pump_first(&mut app);
    app.test_eval("checkGeometry()")
        .expect("read the layout after blur");
    assert!(app.take_faults().is_empty());
}

#[test]
fn inline_pointer_style_takes_over_when_the_last_extra_is_cleared() {
    let mut app = launch(
        r#"
        import { View, mount } from "impasto";
        import { prop } from "impasto:rt";
        let taps = 0;
        const target = <View style={{width: 80, height: 40}}
            pointerEvents="none" onClick={() => taps++}/>;
        mount(() => target);
        globalThis.clear = () => {
            prop(target, "pointerEvents", undefined);
            prop(target, "style", {width: 33, height: 20, pointerEvents: "auto"});
            if (target.rect().width !== 33) throw Error("style did not apply");
        };
        globalThis.verifyTaps = expected => {
            if (taps !== expected) throw Error("taps: " + taps);
        };
        "#,
    );
    pump_first(&mut app);
    let tap = |app: &mut JsSession, time| {
        app.pointer(PointerEvent::new(Phase::Down, 10., 10., time));
        app.pointer(PointerEvent::new(Phase::Up, 10., 10., time + 4.));
    };
    tap(&mut app, 10.);
    app.test_eval("verifyTaps(0); clear()").unwrap();
    tap(&mut app, 30.);
    app.test_eval("verifyTaps(1)").unwrap();
    assert!(app.take_faults().is_empty());
}

#[test]
fn nested_pointer_prop_survives_style_getter() {
    let mut app = launch(
        r#"
        import { View, mount } from "impasto";
        import { prop } from "impasto:rt";
        let taps = 0;
        const target = <View pointerEvents="auto" style={{width: 80, height: 40}} onClick={() => taps++}/>;
        mount(() => target);
        globalThis.update = () => {
            let once = true;
            prop(target, "style", {
                get width() {
                    if (once) { once = false; prop(target, "pointerEvents", "none"); }
                    return 80;
                },
                height: 40,
            });
        };
        globalThis.check = () => {
            if (taps) throw Error("received " + taps + " click after pointerEvents=none");
        };
        "#,
    );
    pump_first(&mut app);
    app.test_eval("update()").unwrap();
    app.frame(FrameTime::at(16.0));
    app.pointer(PointerEvent::new(Phase::Down, 5.0, 5.0, 20.0));
    app.pointer(PointerEvent::new(Phase::Up, 5.0, 5.0, 24.0));
    app.frame(FrameTime::at(32.0));
    app.test_eval("check()").unwrap();
    assert!(app.take_faults().is_empty());
}

#[test]
fn nested_pointer_prop_from_fast_path_survives_style_getter() {
    let mut app = launch(
        r#"
        import { View, mount } from "impasto";
        import { prop } from "impasto:rt";
        let taps = 0;
        const target = <View style={{width: 80, height: 40}} onClick={() => taps++}/>;
        mount(() => target);
        globalThis.update = () => {
            let once = true;
            prop(target, "style", {
                get width() {
                    if (once) { once = false; prop(target, "pointerEvents", "none"); }
                    return 80;
                },
                height: 40,
            });
        };
        globalThis.check = () => {
            if (taps) throw Error("received " + taps + " click after pointerEvents=none");
        };
        "#,
    );
    pump_first(&mut app);
    app.test_eval("update()").unwrap();
    app.frame(FrameTime::at(16.0));
    app.pointer(PointerEvent::new(Phase::Down, 5.0, 5.0, 20.0));
    app.pointer(PointerEvent::new(Phase::Up, 5.0, 5.0, 24.0));
    app.frame(FrameTime::at(32.0));
    app.test_eval("check()").unwrap();
    assert!(app.take_faults().is_empty());
}

#[test]
fn focus_scope_traps_tab_respects_tab_order_and_restores_on_unmount() {
    let mut app = launch(
        r#"
        import { If, Overlay, View, flush, focused, mount, signal } from "impasto";
        const showModal = signal(false);
        const showNested = signal(false);
        const viewTrap = signal(false);
        const nodes = {};

        const btn = (name, order) => (
            <View
                ref={el => { nodes[name] = el; }}
                focusable={true}
                tabOrder={order}
                style={{ width: 60, height: 24 }}
            />
        );

        mount(() => (
            <View style={{ width: 200, height: 200 }}>
                {btn("outerA", 1)}
                {btn("outerB", 2)}
                <View focusScope={viewTrap()} style={{ width: 120, height: 60 }}>
                    {btn("vSecond", 20)}
                    {btn("vFirst", 10)}
                </View>
                <If when={showModal()}>
                    <Overlay focusScope={true} style={{ width: 140, height: 100 }}>
                        {btn("mMid", 20)}
                        {btn("mLast", 30)}
                        {btn("mFirst", 10)}
                        <If when={showNested()}>
                            <Overlay focusScope={true} style={{ width: 100, height: 80 }}>
                                {btn("nOnly", 1)}
                            </Overlay>
                        </If>
                    </Overlay>
                </If>
            </View>
        ));
        // Detached node with focusScope={true} created after mount must never trap focus.
        const detached = View({ focusScope: true, style: { width: 40, height: 40 } });
        void detached;

        globalThis.focusedName = () => {
            const cur = focused();
            for (const [name, el] of Object.entries(nodes)) {
                if (el === cur) return name;
            }
            return cur === null ? "null" : "other";
        };
        globalThis.setModal = v => flush(() => showModal.set(v));
        globalThis.setNested = v => flush(() => showNested.set(v));
        globalThis.setViewTrap = v => flush(() => viewTrap.set(v));
        globalThis.focusOuter = () => nodes.outerA.focus();
    "#,
    );
    pump_first(&mut app);

    let tab = |app: &mut JsSession, shift: bool| {
        app.input(InputEvent::Key(KeyPress {
            key: Key::Tab,
            shift,
            modifiers: if shift {
                impasto::ui::input::Modifiers::from_bits(impasto::ui::input::Modifiers::SHIFT)
            } else {
                impasto::ui::input::Modifiers::empty()
            },
        }));
        app.frame(FrameTime::at(32.0));
    };
    let assert_focused = |app: &mut JsSession, expected: &str| {
        app.test_eval(&format!(
            "(() => {{ const actual = focusedName(); if (actual !== {expected:?}) throw Error('expected focus {expected}, got ' + actual); }})()"
        ))
        .unwrap_or_else(|e| panic!("{e}"));
    };

    // 1. Detached focusScope did not trap outer nodes; focus cycles normally.
    tab(&mut app, false);
    assert_focused(&mut app, "outerA");
    tab(&mut app, false);
    assert_focused(&mut app, "outerB");

    // 2. Mounting Overlay focusScope blurs outer, traps Tab in tabOrder (10 -> 20 -> 30 -> 10).
    app.test_eval("setModal(true)").unwrap();
    app.frame(FrameTime::at(48.0));
    assert_focused(&mut app, "null");
    tab(&mut app, false);
    assert_focused(&mut app, "mFirst");
    tab(&mut app, false);
    assert_focused(&mut app, "mMid");
    tab(&mut app, false);
    assert_focused(&mut app, "mLast");
    tab(&mut app, false);
    assert_focused(&mut app, "mFirst");
    tab(&mut app, true);
    assert_focused(&mut app, "mLast");
    // Attempting to focus outer node directly while trapped is ignored.
    app.test_eval("focusOuter()").unwrap();
    assert_focused(&mut app, "mLast");

    // 3. Nested focusScope pushes on top; unmounting inner restores outer modal scope.
    app.test_eval("setNested(true)").unwrap();
    app.frame(FrameTime::at(64.0));
    tab(&mut app, false);
    assert_focused(&mut app, "nOnly");
    tab(&mut app, false);
    assert_focused(&mut app, "nOnly");
    app.test_eval("setNested(false)").unwrap();
    app.frame(FrameTime::at(80.0));
    tab(&mut app, false);
    assert_focused(&mut app, "mFirst");

    // 4. Unmounting modal Overlay removes its focusScope so Tab returns to outer tree.
    app.test_eval("setModal(false)").unwrap();
    app.frame(FrameTime::at(96.0));
    tab(&mut app, false);
    assert_focused(&mut app, "outerA");

    // 5. Toggling View focusScope on/off traps and releases properly in tabOrder.
    app.test_eval("setViewTrap(true)").unwrap();
    app.frame(FrameTime::at(112.0));
    tab(&mut app, false);
    assert_focused(&mut app, "vFirst");
    tab(&mut app, false);
    assert_focused(&mut app, "vSecond");
    tab(&mut app, false);
    assert_focused(&mut app, "vFirst");
    app.test_eval("setViewTrap(false)").unwrap();
    app.frame(FrameTime::at(128.0));
    app.test_eval("focusOuter()").unwrap();
    assert_focused(&mut app, "outerA");
    assert!(app.take_faults().is_empty());
}
