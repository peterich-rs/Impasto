use super::*;

#[test]
fn child_arrays_isolate_slots_through_component_props() {
    let mut app = launch(
        r#"
        import { Text, View, mount, signal } from "impasto";
        const other = signal(1);
        const states = new Map();

        function Stateful({ name }) {
            if (states.has(name)) throw Error(name + " remounted");
            const count = signal(0);
            const state = { count, ref: null, refCalls: 0 };
            states.set(name, state);
            return <Text ref={node => { state.ref = node; state.refCalls++; }}>
                {name + ":" + count()}
            </Text>;
        }

        function Pass(props) {
            return <View>{props.children}</View>;
        }

        const direct = [() => <Stateful name="direct"/>, () => other()];
        const throughProps = [() => <Stateful name="props"/>, () => other()];
        mount(() => <View><View>{direct}</View><Pass>{throughProps}</Pass></View>);

        globalThis.update = () => {
            const before = Array.from(states.values(), state => state.ref);
            for (const { count } of states.values()) count.set(7);
            other.set(2);
            if (states.size !== 2 || before.some(node => !node)) throw Error("missing slots");
            Array.from(states.values()).forEach((state, index) => {
                if (state.ref !== before[index] || state.refCalls !== 1 || state.count() !== 7)
                    throw Error("state or ref changed when a sibling reran");
            });
        };
    "#,
    );
    assert_eq!(
        texts(&pump_first(&mut app)),
        ["direct:0", "1", "props:0", "1"]
    );
    app.test_eval("update()")
        .expect("update both sibling slots");
    assert_eq!(
        texts(&app.frame(FrameTime::at(32.0))),
        ["direct:7", "2", "props:7", "2"]
    );
}

#[test]
fn dynamic_spread_updates_and_clears_removed_style_and_value() {
    let mut app = launch(
        r##"
        import { Text, View, mount, signal } from "impasto";
        const opts = signal({ value: "first", style: { color: "#ff0000" } });
        mount(() => <View>
            <Text {...opts()}/>
            <Text>default</Text>
        </View>);
        globalThis.update = () => opts.set({ value: "second", style: { color: "#0000ff" } });
        globalThis.clearStyle = () => opts.set({ value: "plain" });
        globalThis.clearValue = () => opts.set({});
    "##,
    );
    let text_color = |frame: &FrameOutput, label: &str| {
        let mut result = None;
        visit_commands(frame, &mut |command, _, _| {
            if let Command::Text {
                shaped: Some(shaped),
                color,
                ..
            } = command
                && mono_text(shaped) == label
            {
                result = Some(*color);
            }
        });
        result
    };
    let first = pump_first(&mut app);
    let default = text_color(&first, "default").expect("default text paint");
    assert_eq!(text_color(&first, "first"), Some([255, 0, 0, 255]));

    app.test_eval("update()").expect("replace spread props");
    let updated = app.frame(FrameTime::at(32.0));
    assert_eq!(texts(&updated), ["second", "default"]);
    assert_eq!(text_color(&updated, "second"), Some([0, 0, 255, 255]));

    app.test_eval("clearStyle()")
        .expect("drop spread style key");
    let plain = app.frame(FrameTime::at(48.0));
    assert_eq!(text_color(&plain, "plain"), Some(default));

    app.test_eval("clearValue()")
        .expect("drop spread value key");
    assert_eq!(texts(&app.frame(FrameTime::at(64.0))), ["default"]);
}

#[test]
fn unmount_detaches_subtree_when_cleanup_throws() {
    let mut app = launch(
        r#"
        import { Text, View, cleanup, mount } from "impasto";
        import { debug } from "impasto/debug";
        let cleanups = 0;
        function Child() {
            cleanup(() => { cleanups++; throw Error("boom"); });
            return <Text>removed</Text>;
        }
        const unmount = mount(() => <View testID="throwing-subtree"><Child/></View>);
        mount(() => <Text>retained</Text>);
        globalThis.remove = () => {
            let caught;
            try { unmount(); } catch (error) { caught = error; }
            if (caught?.message !== "boom") throw Error("missing original cleanup error");
            unmount();
            if (cleanups !== 1) throw Error("cleanup did not run exactly once");
            if (debug.snapshot(32).includes("throwing-subtree"))
                throw Error("subtree still attached after cleanup error");
        };
    "#,
    );
    assert_eq!(texts(&pump_first(&mut app)), ["removed", "retained"]);
    app.test_eval("remove()")
        .expect("propagate the error and detach once");
    assert_eq!(texts(&app.frame(FrameTime::at(32.0))), ["retained"]);
}

#[test]
fn each_rolls_back_key_and_render_failures() {
    let source = r#"
        import { Text, View, cleanup, flush, mount, signal } from "impasto";
        import { debug } from "impasto/debug";
        const rows = signal([{ id: "a", label: "Alpha" }, { id: "b", label: "Beta" }]);
        const existing = new Map();
        const disposed = [];
        const rendered = [];
        mount(() => <View>
            <Each of={rows()} key={item => {
                if (item.failKey) throw Error("key failed");
                return item.id;
            }}>{(item, index) => {
                const id = item().id;
                rendered.push(id);
                cleanup(() => disposed.push(id));
                if (item().failRender) throw Error("render failed");
                if (id === "a" || id === "b") existing.set(id, { item, index });
                return <Text testID={id}>{item().label + ":" + index()}</Text>;
            }}</Each>
        </View>);
        globalThis.fail = mode => {
            const before = debug.snapshot(32);
            let caught;
            try {
                flush(() => rows.set([
                    { id: "b", label: "changed Beta" },
                    { id: "temporary", label: "temporary" },
                    { id: "a", label: "changed Alpha" },
                    { id: "last", failKey: mode === "key", failRender: mode === "render" },
                ]));
            } catch (error) { caught = error; }
            if (caught?.message !== mode + " failed") throw Error("missing " + mode + " error");
            const a = existing.get("a");
            const b = existing.get("b");
            if (a.item().label !== "Alpha" || a.index() !== 0 ||
                b.item().label !== "Beta" || b.index() !== 1)
                throw Error("reused rows changed before the update committed");
            const staged = mode === "render" ? ["temporary", "last"] : ["temporary"];
            if (rendered.join() !== ["a", "b", ...staged].join() ||
                disposed.slice().sort().join() !== staged.slice().sort().join())
                throw Error("wrong staged row lifetimes: " + rendered + " / " + disposed);
            if (debug.snapshot(32) !== before) throw Error("failed update changed the tree");
        };
    "#;
    for attempt in ["fail('key')", "fail('render')"] {
        let mut app = launch(source);
        assert_eq!(texts(&pump_first(&mut app)), ["Alpha:0", "Beta:1"]);
        app.test_eval(attempt)
            .expect("roll back the failed keyed update");
    }
}

#[test]
fn sticky_list_forwards_scroll_props_and_unbinds_both_controller_names() {
    let source = r#"
        import { List, Text, cleanup, createScrollController, mount } from "impasto";
        const ctrl = createScrollController();
        let viewport;
        let offset = 0;
        let liveRows = 0;
        const renderItem = item => {
            liveRows++;
            cleanup(() => liveRows--);
            return <Text style={{ height: 20 }}>{item() === 0 ? "Sticky" : "Row:" + item()}</Text>;
        };
        const props = {
            items: Array.from({ length: 100 }, (_, i) => i),
            stickyIndices: [0], axis: "vertical", style: { width: 120, height: 80, flexGrow: 0 },
            estimatedItemHeight: 20, overscan: 1, renderItem,
            ref: node => { viewport = node; },
            onScroll: (_, y) => { offset = y; },
        };
        const unmount = mount(() => <List {...props} controller={ctrl}/>);
        globalThis.scroll = y => {
            const rect = viewport?.rect();
            if (!viewport || viewport !== ctrl.node() || rect?.width !== 120 || rect?.height !== 80)
                throw Error(
                    "Scroll props were not forwarded to the viewport: sameNode="
                        + (viewport === ctrl.node())
                        + " rect="
                        + JSON.stringify(rect),
                );
            ctrl.scrollTo(0, y);
        };
        globalThis.checkOffset = y => {
            if (ctrl.offset().y !== y || offset !== y) throw Error("offset not forwarded: " + offset);
        };
        globalThis.remove = () => {
            if (liveRows === 0) throw Error("no mounted rows");
            unmount();
            if (liveRows !== 0 || ctrl.node() !== null) throw Error("List leaked rows or controller");
        };
    "#;
    for controller in ["controller"] {
        let alias = true;
        let mut app = launch(&format!("globalThis.useAlias = {alias};\n{source}"));
        pump_first(&mut app);
        let mut time = 32.0;
        let mut header_y: Option<f32> = None;
        for scroll in ["scroll(200)", "scroll(400)"] {
            app.test_eval(scroll)
                .expect("scroll list using the supplied controller");
            let mut rendered_y = None;
            for _ in 0..4 {
                let frame = app.frame(FrameTime::at(time));
                time += 16.0;
                visit_commands(&frame, &mut |command, _, origin_y| {
                    if let Command::Text {
                        y,
                        shaped: Some(shaped),
                        ..
                    } = command
                        && mono_text(shaped) == "Sticky"
                    {
                        rendered_y = Some(origin_y + y);
                    }
                });
            }
            let y = rendered_y.expect("sticky header remains in the painted window");
            let expected = *header_y.get_or_insert(y);
            assert!(
                (y - expected).abs() < 0.01,
                "{controller} moved the sticky header: {y} vs {expected}"
            );
        }
        app.test_eval("checkOffset(400); remove();")
            .expect("forward scroll events and dispose the list");
        assert!(
            !texts(&app.frame(FrameTime::at(time)))
                .iter()
                .any(|text| text == "Sticky" || text.starts_with("Row:"))
        );
        assert!(
            app.take_faults().is_empty(),
            "{controller} raised script faults"
        );
    }
}

#[test]
fn point_getters_can_reenter_caret_and_local_geometry() {
    let mut app = launch(
        r#"
        import { Text, View, mount } from "impasto";
        let node;
        mount(() => <View style={{ padding: 4 }}>
            <Text ref={value => { node = value; }}>abc</Text>
        </View>);
        globalThis.checkPoint = () => {
            let reads = 0;
            const point = { get x() { node.rect(); reads++; return 10; }, y: 5 };
            const plain = { x: 10, y: 5 };
            if (node.caretAt(point) !== node.caretAt(plain)) throw Error("caret mismatch");
            const local = node.toLocal(point);
            const expected = node.toLocal(plain);
            if (!local || local.x !== expected.x || local.y !== expected.y || reads !== 2)
                throw Error("local geometry mismatch");
        };
    "#,
    );
    pump_first(&mut app);
    app.test_eval("checkPoint()")
        .expect("call Node.rect from both point getters");
}

#[test]
fn tab_from_input_to_view_hides_ime_and_does_not_reuse_text() {
    let mut app = launch(
        r#"
        import { Input, View, focused, mount } from "impasto";
        let view;
        mount(() => <View>
            <Input value="secret" style={{ height: 24 }}/>
            <View focusable ref={node => { view = node; }} style={{ height: 24 }}/>
            <Input value="" style={{ height: 24 }}/>
        </View>);
        globalThis.checkFocus = () => {
            if (focused() !== view || view.getText() != null) throw Error("expected the non-editor View");
        };
    "#,
    );
    pump_first(&mut app);
    key(&mut app, Key::Tab);
    let first = app.frame(FrameTime::at(32.0));
    assert!(
        matches!(first.ime, Some(ImeUpdate::Show(ref ime)) if ime.text == "secret"),
        "{:?}",
        first.ime
    );

    key(&mut app, Key::Tab);
    assert_eq!(app.take_ime(), Some(ImeUpdate::Hide));
    app.test_eval("checkFocus()")
        .expect("Tab advanced to the View");
    assert_eq!(app.frame(FrameTime::at(48.0)).ime, None);

    key(&mut app, Key::Tab);
    let next = app.frame(FrameTime::at(64.0));
    assert!(
        matches!(next.ime, Some(ImeUpdate::Show(ref ime)) if ime.text.is_empty()),
        "{:?}",
        next.ime
    );
}

#[test]
fn back_and_keymap_listeners_follow_their_reactive_owner() {
    let mut app = launch(
        r#"
        import { Text, View, bindKeymap, flush, focused, mount, onBack, signal } from "impasto";
        const show = signal(true);
        const calls = [];
        let target;
        function Listeners() {
            onBack(() => { calls.push("branch back"); return true; });
            bindKeymap(target, [{ key: "x", action: "branch key" }], action => {
                calls.push(action);
                return true;
            });
            return <Text>listeners</Text>;
        }
        mount(() => {
            onBack(() => { calls.push("base back"); return true; });
            return <View>
                <View focusable ref={node => { target = node; }} style={{ height: 24 }}/>
                <If when={show()}><Listeners/></If>
            </View>;
        });
        globalThis.focusTarget = () => target.focus();
        globalThis.hide = () => flush(() => show.set(false));
        globalThis.checkCalls = expected => {
            if (calls.join("|") !== expected) throw Error("listeners: " + calls);
            if (focused() !== target) throw Error("persistent keymap target lost focus");
        };
    "#,
    );
    pump_first(&mut app);
    app.test_eval("focusTarget()")
        .expect("focus persistent keymap target");
    app.input(InputEvent::Back);
    key(&mut app, Key::Char('x'));
    app.test_eval("checkCalls('branch back|branch key'); hide();")
        .expect("dispatch both listeners and dispose their owner");
    app.input(InputEvent::Back);
    key(&mut app, Key::Char('x'));
    app.test_eval("checkCalls('branch back|branch key|base back')")
        .expect("only the base listener survives");
}

#[test]
fn pointer_boundary_handlers_clear_cleanly_and_legacy_hover_aliases_are_ignored() {
    let mut app = launch(
        r#"
        import { View, flush, mount, signal } from "impasto";
        const pointer = signal(true);
        const calls = [];
        mount(() => <View style={{ width: 40, height: 40 }}
            onHover={() => calls.push("legacy-hover")}
            onLeave={() => calls.push("legacy-leave")}
            onPointerEnter={pointer() ? () => calls.push("enter") : undefined}
            onPointerLeave={pointer() ? () => calls.push("pointer leave") : undefined}
        />);
        globalThis.disablePointer = () => flush(() => pointer.set(false));
        globalThis.checkCalls = expected => {
            const actual = calls.splice(0).sort().join("|");
            if (actual !== expected) throw Error("wrong boundary callbacks: " + actual);
        };
    "#,
    );
    pump_first(&mut app);
    for (time, expected, update) in [
        (32.0, "enter|pointer leave", "disablePointer()"),
        (40.0, "", ""),
    ] {
        app.pointer(PointerEvent::new(Phase::Move, 10.0, 10.0, time));
        app.pointer(PointerEvent::new(Phase::Move, 80.0, 10.0, time + 1.0));
        app.test_eval(&format!("checkCalls({expected:?}); {update}"))
            .expect("dispatch only onPointerEnter/onPointerLeave");
    }
}

#[test]
fn input_selection_and_text_handlers_do_not_share_change_notifications() {
    let mut app = launch(
        r#"
        import { Input, mount } from "impasto";
        let input;
        const changes = [];
        const texts = [];
        const selections = [];
        mount(() => <Input value="abc" style={{ height: 24 }}
            ref={node => { input = node; }}
            onChange={value => changes.push(value)}
            onText={text => texts.push(text)}
            onSelectionChange={(start, end) => selections.push([start, end])}
        />);
        globalThis.prepare = () => { input.focus(); input.setSelection(3, 3); };
        globalThis.checkNavigation = () => {
            if (changes.length || texts.length || !selections.some(([a, b]) => a === 2 && b === 2))
                throw Error(JSON.stringify({ changes, texts, selections }));
        };
        globalThis.checkEdit = () => {
            if (changes.join() !== "abcd" || texts.join() !== "d")
                throw Error(JSON.stringify({ changes, texts }));
        };
    "#,
    );
    pump_first(&mut app);
    app.test_eval("prepare()")
        .expect("focus the input at the end");
    key(&mut app, Key::Left);
    key(&mut app, Key::Right);
    app.test_eval("checkNavigation()")
        .expect("caret motion only reports selection");
    app.input(InputEvent::Text("d".into()));
    app.test_eval("checkEdit()")
        .expect("commit reports both input handlers");
}

#[test]
fn blurring_an_unfocused_node_leaves_the_focused_node_alone() {
    let mut app = launch(
        r#"
        import { View, focused, mount } from "impasto";
        let first, second;
        let blurs = 0;
        mount(() => <View>
            <View focusable ref={node => { first = node; }} onBlur={() => blurs++}/>
            <View focusable ref={node => { second = node; }}/>
        </View>);
        globalThis.checkBlur = () => {
            first.focus();
            second.blur();
            if (focused() !== first || blurs !== 0) throw Error("blur stole focus");
            first.blur();
            if (focused() !== null || blurs !== 1) throw Error("focused node did not blur");
        };
    "#,
    );
    pump_first(&mut app);
    app.test_eval("checkBlur()")
        .expect("blur is scoped to its receiver");
}

#[test]
fn conditional_overlay_detaches_from_overlay_root_and_runs_cleanup() {
    let mut app = launch(
        r#"
        import { Overlay, Text, View, cleanup, flush, mount, signal } from "impasto";
        import { debug } from "impasto/debug";
        const show = signal(true);
        let ref = null;
        let cleanups = 0;
        function Popup() {
            cleanup(() => { ref = null; cleanups++; });
            return <Overlay testID="popup" ref={node => { ref = node; }}>
                <Text>overlay contents</Text>
            </Overlay>;
        }
        mount(() => <View testID="main">
            <Text>main contents</Text>
            <If when={show()}><Popup/></If>
        </View>);
        const root = () => JSON.parse(debug.snapshot(32)).root;
        globalThis.exit = () => {
            const children = root().children;
            const main = children.find(node => node.testID === "main");
            const host = children.find(node => node.children.some(child => child.testID === "popup"));
            if (!ref || !main || !host || main === host || host.kind !== "stack")
                throw Error("overlay not mounted under a separate host");
            flush(() => show.set(false));
            const after = root().children.find(node => node.id === host.id);
            if (ref !== null || cleanups !== 1 || after?.children.length !== 0)
                throw Error("overlay exit did not release its subtree");
        };
    "#,
    );
    let first = texts(&pump_first(&mut app));
    assert!(
        first.iter().any(|text| text == "overlay contents"),
        "{first:?}"
    );
    app.test_eval("exit()")
        .expect("clean up and detach the overlay");
    assert_eq!(texts(&app.frame(FrameTime::at(32.0))), ["main contents"]);
}

#[test]
fn window_focus_loss_cancels_the_pressed_pointer_once() {
    let mut app = launch(
        r#"
        import { View, mount } from "impasto";
        const calls = [];
        mount(() => <View style={{ width: 40, height: 40 }}
            onPointerDown={() => calls.push("down")}
            onPointerCancel={event => calls.push(event.cancelled ? "cancel" : "invalid cancel")}
            onPointerUp={() => calls.push("up")}
        />);
        globalThis.checkCalls = expected => {
            if (calls.join() !== expected) throw Error("pointer events: " + calls);
        };
    "#,
    );
    pump_first(&mut app);
    app.pointer(PointerEvent::new(Phase::Down, 12.0, 12.0, 32.0));
    app.test_eval("checkCalls('down')")
        .expect("the pointer is pressed");
    app.window_focus(false);
    app.window_focus(false);
    app.test_eval("checkCalls('down,cancel')")
        .expect("cancel the active press once");
}

#[test]
fn top_layer_dismissal_runs_modal_focus_restoration() {
    let mut app = launch(
        r#"
        import { Overlay, Text, View, cleanup, focused, mount, registerTopLayer } from "impasto";
        let trigger, modal;
        let stop;
        let restorations = 0;
        mount(() => <View focusable ref={node => { trigger = node; }} style={{ height: 24 }}>
            <Text>trigger</Text>
        </View>);
        globalThis.openModal = () => {
            trigger.focus();
            const previous = focused();
            stop = registerTopLayer(() => {
                cleanup(() => { previous.focus(); restorations++; });
                return <Overlay onCancel={() => stop()}>
                    <View focusable ref={node => { modal = node; }} style={{ height: 24 }}>
                        <Text>modal</Text>
                    </View>
                </Overlay>;
            });
            modal.focus();
            if (focused() !== modal) throw Error("focus did not enter the modal");
        };
        globalThis.checkRestored = () => {
            if (focused() !== trigger || restorations !== 1) throw Error("focus was not restored");
        };
    "#,
    );
    assert_eq!(texts(&pump_first(&mut app)), ["trigger"]);
    app.test_eval("openModal()")
        .expect("register the modal and focus its content");
    let open = texts(&app.frame(FrameTime::at(32.0)));
    assert!(open.iter().any(|text| text == "modal"), "{open:?}");
    key(&mut app, Key::Escape);
    app.test_eval("checkRestored()")
        .expect("dismissal runs focus restoration");
    assert_eq!(texts(&app.frame(FrameTime::at(48.0))), ["trigger"]);
}

#[test]
fn canvas_reports_only_faults_rejected_by_on_error() {
    let mut app = launch(
        r#"
        import { Canvas, View, mount } from "impasto";
        const failures = [];
        const fail = name => () => { throw Error(name); };
        const handle = result => error => { failures.push(error.message); return result; };
        mount(() => <View>
            <Canvas style={{ width: 24, height: 24 }} draw={fail("reject paint")} onError={handle(false)}/>
            <Canvas style={{ width: 24, height: 24 }} draw={fail("handle paint")} onError={handle(true)}/>
            <Canvas style={{ width: 24, height: 24 }} draw={fail("default handle")} onError={handle(undefined)}/>
        </View>);
        globalThis.checkErrors = () => {
            for (const name of ["reject paint", "handle paint", "default handle"]) {
                if (!failures.some(message => message.includes(name))) throw Error("missing " + name);
            }
        };
    "#,
    );
    pump_first(&mut app);
    app.frame(FrameTime::at(32.0));
    app.test_eval("checkErrors()")
        .expect("all draw errors reach their handlers");
    let faults = app.take_faults();
    assert_eq!(faults.len(), 1, "{faults:?}");
    assert_eq!(faults[0].source, "canvas");
    assert!(faults[0].message.contains("reject paint"), "{faults:?}");
}

#[test]
fn canvas_records_path_and_image_with_transform_and_composite() {
    let mut app = launch(
        r#"
        import { Canvas, mount, signal } from "impasto";
        import { Path2D } from "impasto/canvas";
        const path = new Path2D("M0 0H8V8H0Z");
        const draw = signal(true);
        globalThis.clearCanvas = () => draw.set(false);
        mount(() => <Canvas style={{ width: 32, height: 32 }} draw={draw() ? ctx => {
            ctx.translate(3, 5);
            const matrix = ctx.getTransform();
            if (matrix.a !== 1 || matrix.b !== 0 || matrix.c !== 0 ||
                matrix.d !== 1 || matrix.e !== 3 || matrix.f !== 5)
                throw Error("wrong canvas transform");
            ctx.globalCompositeOperation = "multiply";
            if (ctx.globalCompositeOperation !== "multiply") throw Error("wrong blend mode");
            ctx.fill(path);
            ctx.drawImage("external:regression-image", 1, 2, 8, 9);
        } : undefined}/>);
    "#,
    );
    let frame = pump_first(&mut app);
    let mut path_recorded = false;
    let mut image_recorded = false;
    visit_commands(&frame, &mut |command, _, _| {
        if let Command::Canvas { list, .. } = command {
            for op in list.ops() {
                match op {
                    CanvasOp::Fill { path, paint } => {
                        path_recorded |=
                            !path.verbs.is_empty() && paint.composite == CanvasComposite::Multiply;
                    }
                    CanvasOp::Image(image) => {
                        image_recorded |= image.source.as_ref() == "external:regression-image"
                            && image.composite == CanvasComposite::Multiply
                            && image.ctm == [1.0, 0.0, 0.0, 1.0, 3.0, 5.0];
                    }
                    _ => {}
                }
            }
        }
    });
    assert!(path_recorded, "Path2D fill must be in the canvas picture");
    assert!(
        image_recorded,
        "drawImage must record source, transform and composite"
    );
    let census = frame
        .images
        .expect("canvas install updates the same frame's image census");
    assert_eq!(census.counts.get("external:regression-image"), Some(&1));
    app.test_eval("clearCanvas()")
        .expect("clear canvas binding");
    let clear = app.frame(FrameTime::at(32.0));
    assert!(
        !clear
            .images
            .expect("canvas clear updates the image census")
            .counts
            .contains_key("external:regression-image")
    );
    assert!(app.take_faults().is_empty());
}

#[test]
fn platform_settings_restyle_dark_and_reduced_motion_variants_live() {
    let mut app = launch(
        r##"
        import { Text, View, mount } from "impasto";
        mount(() => <View class="w-20 h-10 bg-[#ff0000] dark:bg-[#0000ff] motion-reduce:opacity-50">
            <Text>content</Text>
        </View>);
    "##,
    );
    let presentation = |frame: &FrameOutput| {
        let layers = &frame.layers.as_ref().expect("layer tree").layers;
        let normalize = |color: [u8; 4]| color.map(|channel| f32::from(channel) / 255.0);
        let mut fill = layers.iter().find_map(|layer| match &layer.kind {
            LayerKind::Fill { color, .. } => Some(*color),
            LayerKind::Paint(slot) => Some(normalize(slot.color)),
            _ => None,
        });
        if fill.is_none() {
            visit_commands(frame, &mut |command, _, _| {
                if let Command::Rect { color, .. } = command {
                    fill = Some(normalize(*color));
                }
            });
        }
        let alpha = layers.iter().find_map(|layer| match &layer.kind {
            LayerKind::Opacity { alpha, .. } => Some(*alpha),
            _ => None,
        });
        (fill, alpha)
    };
    let light = (Some([1.0, 0.0, 0.0, 1.0]), None);
    assert_eq!(presentation(&pump_first(&mut app)), light);
    app.settings(&PlatformSettings {
        brightness: Brightness::Dark,
        ..PlatformSettings::default()
    });
    let blue = Some([0.0, 0.0, 1.0, 1.0]);
    assert_eq!(presentation(&app.frame(FrameTime::at(32.0))), (blue, None));

    app.settings(&PlatformSettings {
        brightness: Brightness::Dark,
        reduce_motion: true,
        ..PlatformSettings::default()
    });
    assert_eq!(
        presentation(&app.frame(FrameTime::at(48.0))),
        (blue, Some(128))
    );

    app.settings(&PlatformSettings::default());
    assert_eq!(presentation(&app.frame(FrameTime::at(64.0))), light);
}

#[test]
fn theme_token_defaults_survive_a_partial_theme() {
    let app = launch(
        r##"
        import { setTheme, token } from "impasto";
        const primary = token("primary");
        const brand = token("brand");
        const before = primary();
        if (typeof before !== "string" || !before.startsWith("#")) throw Error("missing default primary");
        globalThis.checkTheme = () => {
            setTheme({ brand: "#123456" });
            if (primary() !== before || token("primary")() !== before) throw Error("lost default primary");
            if (brand() !== "#123456ff") throw Error("custom color missing: " + brand());
        };
    "##,
    );
    app.test_eval("checkTheme()")
        .expect("merge custom color with built-in tokens");
}

#[test]
fn set_theme_merges_incrementally_and_preserves_prior_overrides() {
    let app = launch(
        r##"
        import { setTheme, token } from "impasto";
        const primary = token("primary");
        const brand = token("brand");
        const accent = token("accent");
        const defaultPrimary = primary();
        globalThis.checkIncremental = () => {
            setTheme({ brand: "#112233" });
            setTheme({ accent: "#445566" });
            if (primary() !== defaultPrimary) throw Error("lost default primary");
            if (brand() !== "#112233ff") throw Error("second setTheme wiped first override: " + brand());
            if (accent() !== "#445566ff") throw Error("missing second override: " + accent());
        };
    "##,
    );
    app.test_eval("checkIncremental()")
        .expect("incremental setTheme merge");
}

#[test]
fn on_back_gesture_short_circuits_on_true_and_preserves_false() {
    // Case 1: first returns true, second returns false -> true wins and second is skipped.
    let mut app1 = launch(
        r#"
        import { onBackGesture } from "impasto";
        const log = [];
        onBackGesture(() => { log.push("first"); return true; });
        onBackGesture(() => { log.push("second"); return false; });
        globalThis.checkLog = () => {
            if (log.join(",") !== "first") throw Error("expected short-circuit, got " + log.join(","));
        };
    "#,
    );
    assert!(app1.back_gesture(session::BackGesture::Committed));
    app1.test_eval("checkLog()").unwrap();

    // Case 2: first returns false, second returns undefined -> false must not be overwritten.
    let mut app2 = launch(
        r#"
        import { onBackGesture } from "impasto";
        onBackGesture(() => false);
        onBackGesture(() => undefined);
    "#,
    );
    assert!(!app2.back_gesture(session::BackGesture::Committed));

    // Case 3: first returns false, second returns true -> true wins.
    let mut app3 = launch(
        r#"
        import { onBackGesture } from "impasto";
        onBackGesture(() => false);
        onBackGesture(() => true);
    "#,
    );
    assert!(app3.back_gesture(session::BackGesture::Committed));
}

#[test]
fn platform_settings_rtl_prefixes_and_removed_aliases() {
    let mut app = launch(
        r#"
        import { View, mount, platformSettings, windowMetrics } from "impasto";
        let root;
        mount(() => <View ref={el => { root = el; }} style={{ width: 80, height: 40 }} />);
        globalThis.checkEnv = (expectedDir) => {
            const settings = platformSettings();
            if (settings.direction !== expectedDir) {
                throw Error(`expected direction=${expectedDir} for ${settings.locale}, got ${settings.direction}`);
            }
            if ("brightness" in settings) throw Error("legacy brightness alias survived");
            const metrics = windowMetrics();
            if ("scale" in metrics || "padding" in metrics) throw Error("legacy WindowMetrics aliases survived");
            const rect = root.rect();
            if ("w" in rect || "h" in rect) throw Error("legacy Rect w/h aliases survived");
            if (rect.width !== 80 || rect.height !== 40) throw Error("missing Rect width/height");
        };
    "#,
    );
    pump_first(&mut app);
    for (locale, expected) in [
        ("ar", "rtl"),
        ("ar-EG", "rtl"),
        ("fa-IR", "rtl"),
        ("he", "rtl"),
        ("ur_PK", "rtl"),
        ("yi", "rtl"),
        ("ps-AF", "rtl"),
        ("sd", "rtl"),
        ("dv-MV", "rtl"),
        ("UG-Arab", "rtl"),
        ("ckb_IQ", "rtl"),
        ("en-US", "ltr"),
        ("zh-CN", "ltr"),
    ] {
        app.settings(&PlatformSettings {
            locale: locale.to_owned(),
            ..PlatformSettings::default()
        });
        app.frame(FrameTime::at(32.0));
        app.test_eval(&format!("checkEnv({expected:?})"))
            .unwrap_or_else(|e| panic!("{locale}: {e}"));
    }
}

#[test]
fn new_semantics_roles_map_to_embedder_variants() {
    use impasto::ui::semantics::SemanticsRole;
    let mut app = launch(
        r#"
        import { View, mount } from "impasto";
        const roles = [
            "dialog", "alertdialog", "alert", "status", "progressbar",
            "list", "listitem", "group", "spinbutton", "complementary",
            "toolbar", "heading", "link",
        ];
        mount(() => (
            <View style={{ width: 200, height: 200 }}>
                {roles.map(role => <View role={role} accessibilityLabel={role} style={{ width: 10, height: 10 }} />)}
            </View>
        ));
    "#,
    );
    pump_first(&mut app);
    let nodes = app.semantics().expect("semantics update").nodes;
    for (label, expected) in [
        ("dialog", SemanticsRole::Dialog),
        ("alertdialog", SemanticsRole::AlertDialog),
        ("alert", SemanticsRole::Alert),
        ("status", SemanticsRole::Status),
        ("progressbar", SemanticsRole::ProgressBar),
        ("list", SemanticsRole::List),
        ("listitem", SemanticsRole::ListItem),
        ("group", SemanticsRole::Group),
        ("spinbutton", SemanticsRole::SpinButton),
        ("complementary", SemanticsRole::Complementary),
        ("toolbar", SemanticsRole::Toolbar),
        ("heading", SemanticsRole::Heading),
        ("link", SemanticsRole::Link),
    ] {
        let found = nodes
            .iter()
            .find(|node| node.label == label)
            .unwrap_or_else(|| panic!("missing semantics node for {label}"));
        assert_eq!(found.role, expected, "wrong role for {label}");
    }
}

#[test]
fn explicit_if_and_each_runtime_calls_work_from_impasto() {
    let mut app = launch(
        r#"
        import { Each, If, Text, View, flush, mount, signal } from "impasto";
        const user = signal("Ada");
        const items = signal(["x", "y"]);
        mount(() => View({
            children: [
                If({
                    get when() { return user(); },
                    else: Text({ value: "none" }),
                    children: (name) => Text({ children: () => "hi:" + name() }),
                }),
                Each({
                    get of() { return items(); },
                    children: (item) => Text({ children: () => item() }),
                }),
            ],
        }));
        globalThis.updateFlow = () => flush(() => { user.set(""); items.set(["z"]); });
    "#,
    );
    assert_eq!(texts(&pump_first(&mut app)), ["hi:Ada", "x", "y"]);
    app.test_eval("updateFlow()").unwrap();
    assert_eq!(texts(&app.frame(FrameTime::at(32.0))), ["none", "z"]);
}
