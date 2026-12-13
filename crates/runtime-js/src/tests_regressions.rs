use engine::input::{Phase, PointerEvent};
use engine::scene::{CanvasComposite, CanvasOp, Gradient, LayerKind};
use engine::session::{
    Brightness, FrameOutput, FrameTime, ImeUpdate, InputEvent, Key, KeyPress, PlatformSettings,
};
use engine::text::MonoShaper;

use super::super::JsSession;
use super::*;

fn launch(source: &str) -> JsSession {
    let mut app = JsSession::open(
        &tsx(source),
        "regressions.js",
        MonoShaper::default(),
        no_log(),
    )
    .expect("open regression fixture");
    app.metrics(&metrics());
    app
}

fn key(app: &mut JsSession, key: Key) {
    app.input(InputEvent::Key(KeyPress::new(key)));
}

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
        import { Text, View, cleanup, debug, mount } from "impasto";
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
        import { Text, View, cleanup, debug, flush, mount, signal } from "impasto";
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
        const unmount = mount(() => globalThis.useAlias
            ? <List {...props} controller={ctrl}/>
            : <List {...props} scrollController={ctrl}/>);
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
    for controller in ["scrollController", "controller"] {
        let alias = controller == "controller";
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
fn hover_and_pointer_boundary_handlers_clear_independently() {
    let mut app = launch(
        r#"
        import { View, flush, mount, signal } from "impasto";
        const legacy = signal(true);
        const pointer = signal(true);
        const calls = [];
        mount(() => <View style={{ width: 40, height: 40 }}
            onHover={legacy() ? () => calls.push("hover") : undefined}
            onLeave={legacy() ? () => calls.push("leave") : undefined}
            onPointerEnter={pointer() ? () => calls.push("enter") : undefined}
            onPointerLeave={pointer() ? () => calls.push("pointer leave") : undefined}
        />);
        globalThis.pointerOnly = () => flush(() => legacy.set(false));
        globalThis.legacyOnly = () => flush(() => { legacy.set(true); pointer.set(false); });
        globalThis.checkCalls = expected => {
            if (calls.splice(0).sort().join("|") !== expected) throw Error("wrong boundary callbacks");
        };
    "#,
    );
    pump_first(&mut app);
    for (time, expected, update) in [
        (32.0, "enter|hover|leave|pointer leave", "pointerOnly()"),
        (40.0, "enter|pointer leave", "legacyOnly()"),
        (48.0, "hover|leave", ""),
    ] {
        app.pointer(PointerEvent::new(Phase::Move, 10.0, 10.0, time));
        app.pointer(PointerEvent::new(Phase::Move, 80.0, 10.0, time + 1.0));
        app.test_eval(&format!("checkCalls({expected:?}); {update}"))
            .expect("dispatch the remaining boundary listeners");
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
        import { Overlay, Text, View, cleanup, debug, flush, mount, signal } from "impasto";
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
        import { Canvas, Path2D, mount, signal } from "impasto";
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
fn sparse_arrays_reject_each_and_list_without_panicking() {
    let each_app = launch(
        r#"
        import { Text, View, flush, mount, signal } from "impasto";
        const rows = signal([]);
        mount(() => <View><Each of={rows()}>{item => <Text>{String(item())}</Text>}</Each></View>);
        globalThis.setSparse = () => {
            try {
                flush(() => rows.set(new Array(2 ** 31)));
                throw Error("expected sparse Each rejection");
            } catch (error) {
                if (!(error instanceof RangeError)) throw error;
            }
        };
    "#,
    );
    each_app
        .test_eval("setSparse()")
        .expect("sparse array in Each throws RangeError");

    let list_app = launch(
        r#"
        import { List, Text, flush, mount, signal } from "impasto";
        const rows = signal([]);
        mount(() => <List
            items={rows()}
            style={{ width: 120, height: 80, flexGrow: 0 }}
            renderItem={item => <Text style={{ height: 20 }}>{String(item())}</Text>}
        />);
        globalThis.setSparse = () => {
            try {
                flush(() => rows.set(new Array(2 ** 31)));
                throw Error("expected sparse List rejection");
            } catch (error) {
                if (!(error instanceof RangeError)) throw error;
            }
        };
    "#,
    );
    list_app
        .test_eval("setSparse()")
        .expect("sparse array in List throws RangeError");
}

#[test]
fn multi_column_list_lays_out_columns_and_gaps_across_scroll() {
    let mut app = launch(
        r#"
        import { List, Text, createScrollController, effect, mount } from "impasto";
        const ctrl = createScrollController();
        const nodes = new Map();
        mount(() => <List
            items={Array.from({ length: 40 }, (_, i) => i)}
            columns={2}
            gap={10}
            estimatedItemHeight={20}
            overscan={1}
            style={{ width: 210, height: 90, flexGrow: 0 }}
            scrollController={ctrl}
            renderItem={item => <Text ref={node => effect(() => { nodes.set(item(), node); })} style={{ height: 20 }}>{"C" + item()}</Text>}
        />);
        globalThis.checkInitial = () => {
            const r0 = nodes.get(0)?.sceneRect();
            const r1 = nodes.get(1)?.sceneRect();
            const r2 = nodes.get(2)?.sceneRect();
            if (!r0 || !r1 || !r2) throw Error("missing initial multi-column cells");
            if (Math.abs(r0.y - r1.y) > 0.1) throw Error("row 0 cells differ in y: " + r0.y + " vs " + r1.y);
            if (Math.abs(r1.x - (r0.x + r0.w + 10)) > 0.5)
                throw Error("missing column gap: " + JSON.stringify({ r0, r1 }));
            if (Math.abs(r2.y - (r0.y + 30)) > 0.5)
                throw Error("missing row gap: " + JSON.stringify({ r0, r2 }));
        };
        globalThis.scrollToRow5 = () => ctrl.scrollTo(0, 150);
        globalThis.checkScrolled = () => {
            const r10 = nodes.get(10)?.sceneRect();
            const r11 = nodes.get(11)?.sceneRect();
            const r12 = nodes.get(12)?.sceneRect();
            if (!r10 || !r11 || !r12) throw Error("missing scrolled multi-column cells");
            if (Math.abs(r10.y) > 0.5 || Math.abs(r11.y) > 0.5)
                throw Error("scrolled row 5 misaligned: " + JSON.stringify({ r10, r11 }));
            if (Math.abs(r11.x - (r10.x + r10.w + 10)) > 0.5)
                throw Error("missing scrolled column gap: " + JSON.stringify({ r10, r11 }));
            if (Math.abs(r12.y - 30) > 0.5)
                throw Error("missing scrolled row gap: " + JSON.stringify({ r10, r12 }));
        };
    "#,
    );
    pump_first(&mut app);
    app.frame(FrameTime::at(32.0));
    app.test_eval("checkInitial()")
        .expect("check initial 2-column grid layout");
    app.test_eval("scrollToRow5()").expect("scroll to row 5");
    for step in 3..8 {
        app.frame(FrameTime::at(f64::from(step) * 16.0));
    }
    app.test_eval("checkScrolled()")
        .expect("check scrolled 2-column alignment");
}

#[test]
fn sticky_list_with_header_does_not_cover_header_at_top() {
    let mut app = launch(
        r#"
        import { List, Text, createScrollController, mount } from "impasto";
        const ctrl = createScrollController();
        mount(() => <List
            items={Array.from({ length: 30 }, (_, i) => i)}
            stickyIndices={[0]}
            header={<Text style={{ height: 40 }}>Header</Text>}
            estimatedItemHeight={20}
            overscan={1}
            style={{ width: 140, height: 90, flexGrow: 0 }}
            scrollController={ctrl}
            renderItem={item => <Text style={{ height: 20 }}>{item() === 0 ? "Sticky" : "Row:" + item()}</Text>}
        />);
        globalThis.scrollPastHeader = () => ctrl.scrollTo(0, 60);
    "#,
    );
    let top_frame = pump_first(&mut app);
    let mut header_y = None;
    let mut sticky_ys = Vec::new();
    visit_commands(&top_frame, &mut |command, _, origin_y| {
        if let Command::Text {
            y,
            shaped: Some(shaped),
            ..
        } = command
        {
            let label = mono_text(shaped);
            if label == "Header" {
                header_y = Some(origin_y + y);
            } else if label == "Sticky" {
                sticky_ys.push(origin_y + y);
            }
        }
    });
    assert!(header_y.is_some(), "header should render at offset 0");
    assert_eq!(sticky_ys.len(), 1, "sticky item should not pin over header");
    assert!(
        sticky_ys[0] >= 40.0,
        "sticky item should sit below 40pt header at offset 0: {:?}",
        sticky_ys
    );

    app.test_eval("scrollPastHeader()")
        .expect("scroll past header");
    let mut pinned_ys = Vec::new();
    for step in 3..7 {
        let frame = app.frame(FrameTime::at(f64::from(step) * 16.0));
        if frame.layers.is_none() {
            continue;
        }
        pinned_ys.clear();
        visit_commands(&frame, &mut |command, _, origin_y| {
            if let Command::Text {
                y,
                shaped: Some(shaped),
                ..
            } = command
                && mono_text(shaped) == "Sticky"
            {
                pinned_ys.push(origin_y + y);
            }
        });
    }
    assert_eq!(pinned_ys.len(), 1, "pinned copy should replace row copy");
    assert!(
        pinned_ys[0] < 20.0,
        "sticky item should pin near top after scrolling past header: {:?}",
        pinned_ys
    );
}

#[test]
fn host_spread_preserves_jsx_attribute_precedence_on_updates_and_removal() {
    let mut app = launch(
        r#"
        import { View, mount, signal } from "impasto";
        const options = signal({ onClick: () => log.push("spread") });
        const trailingOpts = signal({ onClick: () => log.push("bad") });
        const spreadA = signal({ onClick: () => log.push("a") });
        const spreadB = signal({ onClick: () => log.push("b") });
        const log = [];
        const save = () => log.push("save");
        const fallback = () => log.push("fallback");

        mount(() => <View style={{ width: 240, height: 80, flexDirection: "row" }}>
            <View {...trailingOpts()} onClick={save} style={{ width: 60, height: 60 }} />
            <View onClick={fallback} {...options()} style={{ width: 60, height: 60 }} />
            <View {...spreadA()} {...spreadB()} style={{ width: 60, height: 60 }} />
        </View>);

        globalThis.setStep = step => {
            if (step === 1) {
                trailingOpts.set({});
                options.set({});
                spreadB.set({});
            } else if (step === 2) {
                trailingOpts.set({ onClick: () => log.push("stillBad") });
                options.set({ onClick: () => log.push("override2") });
                spreadB.set({ onClick: () => log.push("b2") });
            }
        };
        globalThis.expectLog = expected => {
            const actual = log.splice(0, log.length).join(",");
            if (actual !== expected) {
                throw Error("expected " + expected + ", got " + actual);
            }
        };
    "#,
    );
    pump_first(&mut app);
    fn click(app: &mut JsSession, x: f32, time: f64) {
        app.pointer(PointerEvent::new(Phase::Down, x, 20.0, time));
        app.pointer(PointerEvent::new(Phase::Up, x, 20.0, time + 4.0));
        app.frame(FrameTime::at(time + 8.0));
    }

    click(&mut app, 20.0, 20.0);
    click(&mut app, 80.0, 40.0);
    click(&mut app, 140.0, 60.0);
    app.test_eval("expectLog('save,spread,b')")
        .expect("initial spread precedence");

    app.test_eval("setStep(1)").expect("remove spread keys");
    app.frame(FrameTime::at(80.0));
    click(&mut app, 20.0, 90.0);
    click(&mut app, 80.0, 110.0);
    click(&mut app, 140.0, 130.0);
    app.test_eval("expectLog('save,fallback,a')")
        .expect("fallback after removal");

    app.test_eval("setStep(2)").expect("re-apply spread keys");
    app.frame(FrameTime::at(150.0));
    click(&mut app, 20.0, 160.0);
    click(&mut app, 80.0, 180.0);
    click(&mut app, 140.0, 200.0);
    app.test_eval("expectLog('save,override2,b2')")
        .expect("re-override in order");
}

#[test]
fn list_keeps_tall_footer_and_gap_offsets_across_idle_frames() {
    let mut footer_app = launch(
        r#"
        import { List, Text, View, createScrollController, mount } from "impasto";
        const ctrl = createScrollController();
        mount(() => <List
            items={Array.from({ length: 10 }, (_, i) => i)}
            estimatedItemHeight={20}
            overscan={1}
            footer={<View style={{ height: 200 }}><Text>Footer</Text></View>}
            style={{ width: 120, height: 100, flexGrow: 0 }}
            scrollController={ctrl}
            renderItem={item => <Text style={{ height: 20 }}>{"Item:" + item()}</Text>}
        />);
        globalThis.scrollFooter = () => ctrl.scrollTo(0, 300);
        globalThis.checkFooter = () => {
            if (Math.abs(ctrl.offset().y - 300) > 0.1) {
                throw Error("footer offset snapped to " + ctrl.offset().y);
            }
        };
    "#,
    );
    pump_first(&mut footer_app);
    footer_app
        .test_eval("scrollFooter()")
        .expect("scroll into tall footer");
    for step in 2..6 {
        footer_app.frame(FrameTime::at(f64::from(step) * 16.0));
    }
    footer_app
        .test_eval("checkFooter()")
        .expect("tall footer stays scrolled into view on idle ticks");

    let mut gap_app = launch(
        r#"
        import { List, Text, createScrollController, mount } from "impasto";
        const ctrl = createScrollController();
        mount(() => <List
            items={Array.from({ length: 20 }, (_, i) => i)}
            gap={10}
            estimatedItemHeight={20}
            overscan={1}
            style={{ width: 120, height: 100, flexGrow: 0 }}
            scrollController={ctrl}
            renderItem={item => <Text style={{ height: 20 }}>{"Gap:" + item()}</Text>}
        />);
        globalThis.scrollGap = () => ctrl.scrollTo(0, 25);
        globalThis.checkGap = () => {
            if (Math.abs(ctrl.offset().y - 25) > 0.1) {
                throw Error("gap offset snapped to " + ctrl.offset().y);
            }
        };
    "#,
    );
    pump_first(&mut gap_app);
    gap_app
        .test_eval("scrollGap()")
        .expect("scroll into inter-item gap");
    for step in 2..6 {
        gap_app.frame(FrameTime::at(f64::from(step) * 16.0));
    }
    gap_app
        .test_eval("checkGap()")
        .expect("idle list preserves scroll offset inside gap");
}

#[test]
fn host_spread_preserves_children_static_spread_callbacks_and_getter_receivers() {
    let mut app = launch(
        r##"
        import { Canvas, Text, View, cleanup, mount, signal } from "impasto";
        const attrs = signal({ style: { width: 100, height: 30, backgroundColor: "#111111" } });
        const canvasAttrs = signal({ style: { width: 60, height: 40, backgroundColor: "#222222" } });
        let editorMounts = 0;
        let editorRef = null;
        let firstRef = null;
        let drawCount = 0;

        function Editor() {
            editorMounts++;
            const count = signal(5);
            cleanup(() => { editorMounts--; });
            return <Text ref={el => { editorRef = el; firstRef ??= el; }} style={{ height: 20 }}>
                {"Ed:" + count()}
            </Text>;
        }

        const receiverProps = {};
        Object.defineProperty(receiverProps, "_secret", { value: "secret-ok", enumerable: false });
        Object.defineProperty(receiverProps, "value", {
            enumerable: true,
            get() { return this._secret; },
        });

        mount(() => <View style={{ width: 200, height: 120 }}>
            <View {...attrs()} children={<Editor />} />
            <Canvas
                {...{ draw: ctx => { drawCount++; ctx.fillStyle = "#ff0000"; ctx.fillRect(0, 0, 10, 10); } }}
                {...canvasAttrs()}
            />
            <Text class="p-1" {...receiverProps} />
        </View>);

        globalThis.updateSpreads = () => {
            attrs.set({ style: { width: 100, height: 30, backgroundColor: "#333333" } });
            canvasAttrs.set({ style: { width: 60, height: 40, backgroundColor: "#444444" } });
        };
        globalThis.checkPreserved = () => {
            if (editorMounts !== 1 || !editorRef || editorRef !== firstRef) {
                throw Error("Editor remounted on spread style update: mounts=" + editorMounts);
            }
            if (drawCount !== 1) {
                throw Error("Static Canvas spread callback reran on style update: " + drawCount);
            }
        };
    "##,
    );
    let initial = pump_first(&mut app);
    assert!(
        texts(&initial).iter().any(|text| text == "Ed:5")
            && texts(&initial).iter().any(|text| text == "secret-ok"),
        "missing initial rendered texts: {:?}",
        texts(&initial)
    );
    app.test_eval("updateSpreads()")
        .expect("update spread styles");
    let after = app.frame(FrameTime::at(32.0));
    app.test_eval("checkPreserved()")
        .expect("children and static spread callbacks survive unrelated updates");
    assert!(
        texts(&after).iter().any(|text| text == "Ed:5")
            && texts(&after).iter().any(|text| text == "secret-ok"),
        "missing preserved texts after update: {:?}",
        texts(&after)
    );
    let mut has_canvas = false;
    visit_commands(&after, &mut |command, _, _| {
        if matches!(command, Command::Canvas { .. }) {
            has_canvas = true;
        }
    });
    assert!(has_canvas, "Canvas command should remain painted");
}

#[test]
fn shader_uniforms_and_canvas_batch_follow_resized_typed_arrays() {
    let mut app = launch(
        r##"
        import { Canvas, ShaderEffect, View, flush, mount, registerShaderProgram, signal } from "impasto";

        const program = registerShaderProgram(
            "resizable-test",
            "uniform float2 iResolution; half4 main(float2 coord) { float2 uv = coord / max(iResolution, float2(1.0)); return half4(uv.x, uv.y, 0.0, 1.0); }",
        );
        const backing = new ArrayBuffer(64, { maxByteLength: 256 });
        const uniforms = new Uint8Array(backing);
        uniforms.fill(7);
        const rev = signal(0);

        const rectBacking = new ArrayBuffer(32, { maxByteLength: 128 });
        const rects = new Float64Array(rectBacking);
        rects.set([0, 0, 10, 10]);
        rectBacking.resize(64);
        rects.set([20, 0, 10, 10], 4);

        function currentUniforms() {
            rev();
            return uniforms;
        }

        mount(() => <View style={{ width: 120, height: 120 }}>
            <ShaderEffect
                shader={program}
                uniforms={currentUniforms()}
                style={{ width: 64, height: 64 }}
            />
            <Canvas
                style={{ width: 64, height: 64 }}
                draw={(ctx) => {
                    ctx.fillStyle = "#ff0000";
                    ctx.fillRects(rects);
                }}
            />
        </View>);

        globalThis.resizeUniforms = (bytes) => {
            backing.resize(bytes);
            if (bytes > 0) {
                uniforms.fill(9);
            }
            flush(() => rev.set(rev() + 1));
        };
        globalThis.tryOverflow = () => {
            let caught;
            try {
                resizeUniforms(160);
            } catch (error) {
                caught = error;
            }
            if (!(caught instanceof TypeError)) {
                throw Error("expected TypeError for grown shader uniform, got: " + caught);
            }
        };
    "##,
    );
    let initial = pump_first(&mut app);
    assert!(app.take_faults().is_empty());

    let mut shader_lens = Vec::new();
    let mut batch_rect_counts = Vec::new();
    visit_commands(&initial, &mut |command, _, _| match command {
        Command::ShaderEffect { uniforms, .. } => shader_lens.push(uniforms.len()),
        Command::Canvas { list, .. } => {
            for op in list.ops() {
                if let CanvasOp::RectBatch { bounds, .. } = op {
                    batch_rect_counts.push(bounds.len());
                }
            }
        }
        _ => {}
    });
    assert_eq!(shader_lens, [64], "expected initial 64-byte uniform buffer");
    assert_eq!(
        batch_rect_counts,
        [2],
        "expected grown length-tracking Float64Array to emit both fillRects"
    );

    // Shrink the length-tracking Uint8Array to 16 bytes, then 0 bytes.
    app.test_eval("resizeUniforms(16)")
        .expect("shrink shader uniform buffer to 16 bytes");
    let shrunk_16 = app.frame(FrameTime::at(32.0));
    assert!(
        app.take_faults().is_empty(),
        "shrunk uniform view must not be reported as detached"
    );
    let mut shrunk_lens = Vec::new();
    visit_commands(&shrunk_16, &mut |command, _, _| {
        if let Command::ShaderEffect { uniforms, .. } = command {
            shrunk_lens.push(uniforms.len());
        }
    });
    assert_eq!(shrunk_lens, [16]);

    app.test_eval("resizeUniforms(0)")
        .expect("shrink shader uniform buffer to 0 bytes");
    let shrunk_0 = app.frame(FrameTime::at(48.0));
    assert!(
        app.take_faults().is_empty(),
        "0-byte shrunk uniform view must remain valid"
    );
    let mut zero_lens = Vec::new();
    visit_commands(&shrunk_0, &mut |command, _, _| {
        if let Command::ShaderEffect { uniforms, .. } = command {
            zero_lens.push(uniforms.len());
        }
    });
    assert_eq!(zero_lens, [0]);

    // Grow past MAX_SHADER_UNIFORM_BYTES (128); the single bounded view check should
    // throw TypeError before allocating or writing >128 bytes to the scene.
    app.test_eval("tryOverflow()")
        .expect("grown length-tracking uniform buffer should fail validation cleanly");
    let grown = app.frame(FrameTime::at(64.0));
    assert!(app.take_faults().is_empty());
    visit_commands(&grown, &mut |command, _, _| {
        if let Command::ShaderEffect { uniforms, .. } = command {
            assert!(
                uniforms.len() <= 128,
                "scene accepted oversized uniform slice: {}",
                uniforms.len()
            );
        }
    });
}

#[test]
fn spread_children_replacement_error_detaches_previous_nodes() {
    let mut app = launch(
        r##"
        import { Text, View, flush, mount, signal } from "impasto";
        const props = signal({ style: { width: 120, height: 40 }, children: <Text>Before</Text> });
        mount(() => <View {...props()} />);
        globalThis.failChildren = () => {
            let caught;
            try {
                flush(() => props.set({
                    style: { width: 120, height: 40 },
                    get children() {
                        throw Error("broken children getter");
                    },
                }));
            } catch (error) {
                caught = error;
            }
            if (caught?.message !== "broken children getter") {
                throw Error("missing children getter error: " + caught);
            }
        };
        globalThis.clearChildren = () => {
            props.set({ style: { width: 120, height: 40 } });
        };
    "##,
    );
    let initial = pump_first(&mut app);
    assert_eq!(texts(&initial), ["Before"]);
    assert!(app.take_faults().is_empty());

    app.test_eval("failChildren()")
        .expect("throwing children getter propagates error and cleans up range");
    let failed = app.frame(FrameTime::at(32.0));
    assert!(app.take_faults().is_empty());
    assert!(
        texts(&failed).is_empty(),
        "previous spread children should detach on replacement failure: {:?}",
        texts(&failed)
    );

    app.test_eval("clearChildren()")
        .expect("clear spread props without children");
    let cleared = app.frame(FrameTime::at(48.0));
    assert!(app.take_faults().is_empty());
    assert!(
        texts(&cleared).is_empty(),
        "stale child nodes should remain detached after subsequent update without children: {:?}",
        texts(&cleared)
    );
}

#[test]
fn spread_children_cleanup_error_detaches_previous_nodes() {
    let mut app = launch(
        r##"
        import { Text, View, cleanup, flush, mount, signal } from "impasto";
        let cleanups = 0;
        let replacementCalls = 0;
        function ThrowingChild() {
            cleanup(() => {
                cleanups++;
                throw Error("cleanup boom");
            });
            return <Text>Stale</Text>;
        }
        const props = signal({
            style: { width: 120, height: 40 },
            get children() {
                return <ThrowingChild />;
            },
        });
        mount(() => <View {...props()} />);

        globalThis.replaceWithThrowingGetter = () => {
            let caught;
            try {
                flush(() => props.set({
                    style: { width: 120, height: 40 },
                    get children() {
                        replacementCalls++;
                        return <Text>ShouldNotMount</Text>;
                    },
                }));
            } catch (error) {
                caught = error;
            }
            if (caught?.message !== "cleanup boom" || cleanups !== 1 || replacementCalls !== 0) {
                throw Error(
                    "expected cleanup error before replacement getter, got: "
                        + caught
                        + " cleanups="
                        + cleanups
                        + " replacementCalls="
                        + replacementCalls
                );
            }
        };
        globalThis.restoreChildren = () => {
            props.set({ style: { width: 120, height: 40 }, children: <Text>Recovered</Text> });
        };
    "##,
    );
    let initial = pump_first(&mut app);
    assert_eq!(texts(&initial), ["Stale"]);
    assert!(app.take_faults().is_empty());

    app.test_eval("replaceWithThrowingGetter()").expect(
        "throwing child cleanup surfaces before replacement getter and detaches stale range",
    );
    let after_fail = app.frame(FrameTime::at(32.0));
    assert!(app.take_faults().is_empty());
    assert!(
        texts(&after_fail).is_empty(),
        "stale or unmounted child nodes remained visible after cleanup error: {:?}",
        texts(&after_fail)
    );

    app.test_eval("restoreChildren()")
        .expect("restore children after cleanup error");
    let recovered = app.frame(FrameTime::at(48.0));
    assert!(app.take_faults().is_empty());
    assert_eq!(texts(&recovered), ["Recovered"]);
}

#[test]
fn elliptical_and_circular_radial_gradients_project_distinct_radii() {
    let mut app = launch(
        r##"
        import { View, mount } from "impasto";
        mount(() => <View style={{ width: 200, height: 600 }}>
            <View style={{ width: 200, height: 80, backgroundImage: "radial-gradient(closest-side, #ff0000, #0000ff)" }} />
            <View style={{ width: 200, height: 80, backgroundImage: "radial-gradient(circle closest-side, #ff0000, #0000ff)" }} />
            <View style={{ width: 200, height: 80, backgroundImage: "repeating-radial-gradient(closest-side, #ff0000 0%, #0000ff 1%)" }} />
            <View style={{ width: 200, height: 80, backgroundImage: "radial-gradient(closest-side, #ff0000 0%, #0000ff 200%)" }} />
            <View style={{ width: 200, height: 80, backgroundColor: "#ffffff", backgroundImage: "radial-gradient(closest-side at 0% 50%, #ff0000, #0000ff80)" }} />
            <View style={{ width: 200, height: 80, backgroundColor: "#ffffff", backgroundImage: "radial-gradient(closest-side at 1% 50%, #ff0000, #0000ff80)" }} />
        </View>);
    "##,
    );
    let frame = pump_first(&mut app);
    assert!(app.take_faults().is_empty());

    let mut rects = Vec::new();
    visit_commands(&frame, &mut |command, _, _| {
        if let Command::Rect {
            w,
            h,
            color,
            gradient,
            ..
        } = command
            && (*w - 200.0).abs() < 0.01
            && (*h - 80.0).abs() < 0.01
        {
            rects.push((*color, gradient.clone()));
        }
    });
    assert_eq!(rects.len(), 6, "expected 6 gradient test views: {rects:?}");

    match &rects[0].1 {
        Some(Gradient::Radial {
            center,
            radii,
            repeat,
            ..
        }) => {
            assert!((center[0] - 0.5).abs() < 1e-4 && (center[1] - 0.5).abs() < 1e-4);
            assert!(
                (radii[0] - 0.5).abs() < 1e-4 && (radii[1] - 0.5).abs() < 1e-4,
                "expected elliptical closest-side normalized radii [0.5, 0.5], got {radii:?}"
            );
            assert_eq!(*repeat, None);
        }
        other => panic!("expected elliptical radial gradient, got {other:?}"),
    }

    match &rects[1].1 {
        Some(Gradient::Radial {
            center,
            radii,
            repeat,
            ..
        }) => {
            assert!((center[0] - 0.5).abs() < 1e-4 && (center[1] - 0.5).abs() < 1e-4);
            assert!(
                (radii[0] - 0.2).abs() < 1e-4 && (radii[1] - 0.5).abs() < 1e-4,
                "expected circle closest-side radii [0.2, 0.5], got {radii:?}"
            );
            assert_eq!(*repeat, None);
        }
        other => panic!("expected circular radial gradient, got {other:?}"),
    }

    match &rects[2].1 {
        Some(Gradient::Radial {
            radii,
            repeat,
            stops,
            ..
        }) => {
            assert!(
                (radii[0] - 0.5).abs() < 1e-4 && (radii[1] - 0.5).abs() < 1e-4,
                "expected dense repeating ending ellipse radii [0.5, 0.5], got {radii:?}"
            );
            let repeat = repeat.expect("dense repeating gradient should carry shader repeat");
            assert!(
                repeat[0].abs() < 1e-4 && (repeat[1] - 0.01).abs() < 1e-5,
                "expected repeat period [0.0, 0.01], got {repeat:?}"
            );
            assert_eq!(stops.len(), 2, "shader repeat must keep authored stops");
        }
        other => panic!("expected repeating radial gradient, got {other:?}"),
    }

    match &rects[3].1 {
        Some(Gradient::Radial {
            radii,
            repeat,
            stops,
            ..
        }) => {
            assert!(
                (radii[0] - 1.0).abs() < 1e-4 && (radii[1] - 1.0).abs() < 1e-4,
                "expected 200% stop reach to scale radii to [1.0, 1.0], got {radii:?}"
            );
            assert_eq!(*repeat, None);
            assert_eq!(stops.len(), 2);
            assert!((stops[0].offset - 0.0).abs() < 1e-4 && (stops[1].offset - 1.0).abs() < 1e-4);
        }
        other => panic!("expected scaled non-repeating radial gradient, got {other:?}"),
    }

    let (collapsed_color, collapsed_gradient) = &rects[4];
    assert_eq!(*collapsed_gradient, None);
    assert_eq!(
        collapsed_color[3], 255,
        "collapsed translucent stop over opaque white must stay opaque: {collapsed_color:?}"
    );
    assert!(
        collapsed_color[0] > 100
            && collapsed_color[0] == collapsed_color[1]
            && collapsed_color[2] == 255,
        "expected translucent blue composited over white, got {collapsed_color:?}"
    );

    assert_eq!(
        rects[5].0,
        [255, 255, 255, 255],
        "positive-radius translucent gradient must keep backgroundColor in scene Command::Rect"
    );
    match &rects[5].1 {
        Some(Gradient::Radial {
            center,
            radii,
            repeat,
            stops,
        }) => {
            assert!((center[0] - 0.01).abs() < 1e-4 && (center[1] - 0.5).abs() < 1e-4);
            assert!(
                (radii[0] - 0.01).abs() < 1e-4 && (radii[1] - 0.5).abs() < 1e-4,
                "expected positive closest-side radii at 1% 50%: {radii:?}"
            );
            assert_eq!(*repeat, None);
            assert_eq!(stops[1].color[3], 128);
        }
        other => panic!("expected positive-radius radial gradient, got {other:?}"),
    }
}

#[test]
fn raw_ranges_reparent_and_reorder_around_a_marker() {
    let mut app = launch(
        r#"
        import { flush, mount, signal } from "impasto";
        import { append, element, insert, text } from "impasto:rt";
        const first = element("text"), second = element("text");
        const a = text("a"), b = text("b"), marker = text("!");
        const values = signal([a, b, a]);
        mount(() => {
            const root = element("view");
            append(root, first);
            append(root, second);
            append(first, marker);
            insert(first, values, marker);
            return root;
        });
        globalThis.move = () => {
            append(second, a);
            if (first.getText() !== "b!" || second.getText() !== "a") {
                throw Error("reparenting left a stale child");
            }
        };
        globalThis.reorder = () => {
            flush(() => values.set([a, b]));
            if (first.getText() !== "ab!" || second.getText() !== "") {
                throw Error("range did not reconcile around its marker");
            }
        };
        "#,
    );
    pump_first(&mut app);
    app.test_eval("move(); reorder();")
        .expect("reparent and reorder");
    app.test_collect_garbage()
        .expect("collect displaced range edges");
    assert!(app.take_faults().is_empty());
    app.test_verify_topology();
}

#[test]
fn raw_each_reuses_duplicate_nan_and_signed_zero_keys_fifo() {
    let mut app = launch(
        r#"
        import { mount, signal } from "impasto";
        import { each, element, insert } from "impasto:rt";
        const items = signal([
            { key: NaN, label: "A" }, { key: NaN, label: "B" },
            { key: -0, label: "C" }, { key: 0, label: "D" },
        ]);
        let rendered = 0;
        mount(() => {
            const root = element("view");
            insert(root, each(items, (item, index) => {
                const id = ++rendered;
                const row = element("text");
                insert(row, () => id + ":" + item().label + "@" + index());
                return row;
            }, item => item.key));
            return root;
        });
        globalThis.reorder = () => {
            items.set([
                { key: 0, label: "one" }, { key: NaN, label: "two" },
                { key: -0, label: "three" }, { key: NaN, label: "four" },
            ]);
            if (rendered !== 4) throw Error("recreated rows with equivalent keys");
        };
        "#,
    );
    assert_eq!(
        texts(&pump_first(&mut app)),
        ["1:A@0", "2:B@1", "3:C@2", "4:D@3"]
    );
    app.test_eval("reorder()").expect("reuse four keyed rows");
    assert_eq!(
        texts(&app.frame(FrameTime::at(32.0))),
        ["3:one@0", "1:two@1", "4:three@2", "2:four@3"]
    );
}

#[test]
fn raw_spread_reads_winning_proxy_getters_and_recovers_after_a_throw() {
    let mut app = launch(
        r#"
        import { flush, mount, signal } from "impasto";
        import { element, spread } from "impasto:rt";
        const reads = [];
        const failure = Error("winning getter failed");
        const flag = signal(false);
        const losing = { get style() { throw Error("read a losing getter"); } };
        const winning = new Proxy({
            get style() {
                reads.push("style");
                if (flag()) throw failure;
                return { width: 70, height: 20 };
            },
            get testId() { reads.push("id"); return "winner"; },
        }, {
            ownKeys(target) { reads.push("keys"); return Reflect.ownKeys(target); },
        });
        mount(() => {
            const view = element("view");
            spread(view, [losing, winning], false, true);
            return view;
        });
        globalThis.check = () => {
            if (reads.join() !== "keys,style,id") throw Error(reads.join());
            try {
                flush(() => flag.set(true));
                throw Error("getter did not fail");
            } catch (error) {
                if (error !== failure) throw error;
            }
            flush(() => flag.set(false));
            if (reads.join() !== "keys,style,id,keys,style,keys,style,id") throw Error(reads.join());
        };
        "#,
    );
    pump_first(&mut app);
    app.test_eval("check()")
        .expect("respect getter order and preserve the original error");
}

#[test]
fn routed_handlers_can_replace_themselves_and_release_their_routes() {
    let mut app = launch(
        r#"
        import { mount } from "impasto";
        import { element, prop } from "impasto:rt";
        const delivered = [];
        globalThis.check = expected => {
            if (delivered.join() !== expected) throw Error(delivered.join());
        };
        globalThis.dispose = mount(() => {
            const button = element("view");
            prop(button, "style", { width: 80, height: 80 });
            prop(button, "onClick", () => {
                delivered.push("first");
                prop(button, "onClick", () => {
                    delivered.push("second");
                    prop(button, "onClick", undefined);
                });
            });
            return button;
        });
        "#,
    );
    pump_first(&mut app);
    for time in [20.0, 40.0, 60.0] {
        app.pointer(PointerEvent::new(Phase::Down, 20.0, 20.0, time));
        app.pointer(PointerEvent::new(Phase::Up, 20.0, 20.0, time + 4.0));
        app.test_collect_garbage()
            .expect("collect replaced handlers");
        app.frame(FrameTime::at(time + 8.0));
    }
    app.test_eval("check('first,second'); dispose(); dispose();")
        .expect("replace, remove, and dispose");
    app.test_collect_garbage()
        .expect("retire node and route metadata");
    assert_eq!(app.tap_count(), 0);
}

#[test]
fn native_list_each_and_range_cycles_collect_after_repeated_unmount() {
    let mut app = launch(
        r#"
        import { List, Text, View, createScrollController, mount, signal } from "impasto";
        import { append, each, element, insert, prop } from "impasto:rt";
        let references, dispose;
        globalThis.start = () => {
            references = [];
            dispose = mount(() => {
                const root = element("view");
                const data = signal([1, 2, 3]);
                const controller = createScrollController();
                const rows = element("view");
                append(root, rows);
                insert(rows, each(data, item => {
                    const child = element("text");
                    prop(child, "onClick", () => rows.rect());
                    insert(child, item);
                    references.push(new WeakRef(child));
                    return child;
                }));
                const list = <List scrollController={controller} items={[1, 2, 3]}
                    style={{ height: 120, width: 100 }}
                    renderItem={item => {
                        const viewport = controller.node();
                        return <Text ref={cell => references.push(new WeakRef(cell))}
                            onClick={() => viewport.rect()}>{item()}</Text>;
                    }} />;
                append(root, list);
                references.push(new WeakRef(controller.node()), new WeakRef(rows), new WeakRef(root));
                return root;
            });
        };
        globalThis.stop = () => {
            dispose();
            dispose = undefined;
        };
        globalThis.check = () => {
            if (references.length <= 6) throw Error("list cells were not mounted");
            for (const ref of references) {
                if (ref.deref() !== undefined) throw Error("native renderer edge survived disposal");
            }
        };
        "#,
    );
    for run in 0..3 {
        app.test_eval("start()")
            .expect("mount cyclic ranges and list cells");
        app.frame(FrameTime::at(16.0 + f64::from(run) * 32.0));
        app.frame(FrameTime::at(32.0 + f64::from(run) * 32.0));
        app.test_eval("stop()").expect("dispose the mount");
        app.test_collect_garbage()
            .expect("collect native class cycles");
        app.test_eval("check()")
            .expect("release the viewport, rows, and cells");
        assert_eq!(app.tap_count(), 0);
    }
}

#[test]
fn style_getter_oom_halts_the_session_and_preserves_the_allocator_fault() {
    let mut app = launch(
        r#"
        import { mount } from "impasto";
        import { element, prop } from "impasto:rt";
        mount(() => {
            const node = element("view");
            globalThis.exhaust = () => prop(node, "style", {
                get width() { return new ArrayBuffer(256 * 1024 * 1024); },
            });
            return node;
        });
        "#,
    );
    pump_first(&mut app);
    let result = app.test_eval("try { exhaust(); } catch {}");
    assert_eq!(result, Err("out of memory".to_owned()));
    assert_eq!(
        app.test_eval("throw Error('unexpected eval')"),
        Err("out of memory".to_owned())
    );
    assert_eq!(
        app.take_faults()
            .iter()
            .filter(|fault| fault.message.contains("out of memory"))
            .count(),
        1,
    );
}

#[test]
fn style_getter_interrupt_keeps_the_original_diagnostic() {
    let result = open(
        r#"
        import { element, prop } from "impasto:rt";
        const node = element("view");
        prop(node, "style", { get width() { while (true) {} } });
        "#,
        "style-getter.js",
        MonoShaper::default(),
        no_log(),
    );
    assert!(matches!(result, Err(Error::Script(message)) if message.contains("interrupted")));
}

#[test]
fn raw_style_updates_rebuild_the_enclosing_paragraph() {
    let mut app = launch(
        r##"
        import { Text, mount, signal } from "impasto";
        const tint = signal("#112233");
        mount(() => <Text><Text style={{ color: tint() }}>nested</Text> tail</Text>);
        globalThis.recolor = () => tint.set("#445566");
        "##,
    );
    pump_first(&mut app);
    assert_eq!(app.test_text_spans()[0].color, [0x11, 0x22, 0x33, 0xff]);
    app.test_eval("recolor()").expect("update raw inline style");
    app.frame(FrameTime::at(32.0));
    assert_eq!(app.test_text_spans()[0].color, [0x44, 0x55, 0x66, 0xff]);
}

#[test]
fn failed_range_fallback_resynchronizes_its_partially_moved_children() {
    let mut app = launch(
        r#"
        import { mount } from "impasto";
        import { append, element, insert, prop, text } from "impasto:rt";
        const left = element("text"), right = element("text");
        const moved = text("moved");
        append(left, moved);
        mount(() => {
            const root = element("view");
            append(root, left);
            append(root, right);
            return root;
        });
        globalThis.recover = () => {
            try {
                insert(right, [right, moved]);
                throw Error("reconciled a parent into itself");
            } catch (error) {
                if (!(error instanceof TypeError) || !error.message.includes("invalid scene mutation")) {
                    throw error;
                }
            }
            prop(right, "class", "font-bold");
            if (right.getText() !== "moved") throw Error("fallback did not exercise a partial edit");
            append(left, moved);
            if (left.getText() !== "moved" || right.getText() !== "") {
                throw Error("post-error reparenting kept stale links");
            }
        };
        "#,
    );
    pump_first(&mut app);
    app.test_eval("recover()")
        .expect("recover from a partial range edit");
    app.test_collect_garbage()
        .expect("collect failed range edges");
    app.test_verify_topology();
}

#[test]
fn oom_in_list_cell_creation_halts_the_driver_without_losing_the_fault() {
    let mut app = launch(
        r#"
        import { List, mount } from "impasto";
        mount(() => <List items={[1, 2, 3]} style={{ height: 120, width: 100 }}
            renderItem={() => new ArrayBuffer(256 * 1024 * 1024)} />);
        "#,
    );
    app.frame(FrameTime::at(16.0));
    assert_eq!(app.take_script_error().as_deref(), Some("out of memory"));
    assert_eq!(app.test_eval("1"), Err("out of memory".to_owned()));
}

#[test]
fn interrupt_in_each_row_creation_keeps_the_original_diagnostic() {
    let result = open(
        r#"
        import { mount } from "impasto";
        import { each } from "impasto:rt";
        mount(() => each(() => [1, 2], () => { while (true) {} }));
        "#,
        "each-row-interrupt.js",
        MonoShaper::default(),
        no_log(),
    );
    assert!(matches!(result, Err(Error::Script(message)) if message.contains("interrupted")));
}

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
fn animate_retargets_committed_style_and_can_be_cancelled_in_the_same_phase() {
    let mut app = launch(
        r#"
        import { animate, mount, stopAnimation, View } from "impasto";
        import { prop } from "impasto:rt";
        const node = View({ style: { width: 80, height: 50 } });
        mount(() => node);
        globalThis.retarget = () => {
            prop(node, "style", { width: 80, height: 50, opacity: 0.4 });
            const first = animate(node, "opacity", 0.4, 0.9, 250, 30, false);
            const second = animate(node, "opacity", 0.1, 0.7, 250, 30, true);
            if (first === second) throw Error("animation track was reused");
            stopAnimation(first);
            globalThis.stop = () => stopAnimation(second);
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
    app.input(InputEvent::Composing(Some("X".to_owned())));
    app.test_eval("control()")
        .expect("replace the controlled value during composition");
    let frame = app.frame(FrameTime::at(32.0));
    assert!(matches!(frame.ime, Some(ImeUpdate::Update(ref state))
        if state.text == "seedXY" && state.composing == Some(4..5)));
    app.semantics_action(engine::semantics::SemanticsAction::Autofill {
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
            renderItem={() => <Scroll scrollController={ctl} style={{ width: 60, height: 20 }}>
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
        mount(() => <Scroll scrollController={ctl} style={{ width: 32, height: 32 }}>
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
                return <Scroll axis="horizontal" scrollController={scroll} style={{height: 20}}>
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
fn list_defaults_to_ios_rubber_band_bounce_at_both_edges() {
    use engine::input::ScrollPhase as WheelPhase;

    let mut app = launch(
        r#"
        import { List, Text, createScrollController, mount } from "impasto";
        const ctrl = createScrollController();
        const items = Array.from({ length: 20 }, (_, i) => `row-${i}`);
        mount(() => <List
            items={items}
            key={item => item}
            estimatedItemHeight={30}
            controller={ctrl}
            style={{ width: 200, height: 120 }}
            renderItem={item => <Text style={{ height: 30 }}>{item()}</Text>}
        />);
        globalThis.state = () => ({ offset: ctrl.offset(), over: ctrl.overscroll() });
        globalThis.toBottom = () => ctrl.scrollTo(0, 10000);
        "#,
    );
    pump_first(&mut app);

    // Drag downward at the top edge: rubber-band stretches without shifting offset.
    app.pointer(PointerEvent::new(Phase::Down, 50.0, 20.0, 20.0));
    app.pointer(PointerEvent::new(Phase::Move, 50.0, 50.0, 36.0));
    app.pointer(PointerEvent::new(Phase::Move, 50.0, 100.0, 52.0));
    app.test_eval(
        r#"(() => {
        const s = state();
        if (s.offset.y !== 0 || !(s.over.y < -1.0)) {
            throw Error("expected top overscroll: " + JSON.stringify(s));
        }
        globalThis.pulledTop = s.over.y;
        })()"#,
    )
    .expect("top drag overscroll");

    app.pointer(PointerEvent::new(Phase::Up, 50.0, 100.0, 68.0));
    let mut t = 68.0;
    for _ in 0..40 {
        t += 16.0;
        app.frame(FrameTime::at(t));
    }
    app.test_eval(
        r#"(() => {
        const s = state();
        if (Math.abs(s.over.y) > 0.01) {
            throw Error("top overscroll did not settle: " + JSON.stringify(s));
        }
        })()"#,
    )
    .expect("top overscroll settles");

    // Trackpad phased wheel at the top edge also bounces and settles cleanly.
    t += 16.0;
    app.pointer(PointerEvent::wheel_with_phase(
        50.0,
        50.0,
        t,
        0.0,
        -30.0,
        WheelPhase::Began,
    ));
    t += 16.0;
    app.pointer(PointerEvent::wheel_with_phase(
        50.0,
        50.0,
        t,
        0.0,
        -30.0,
        WheelPhase::Changed,
    ));
    app.test_eval(
        r#"(() => {
        const s = state();
        if (!(s.over.y < -1.0)) {
            throw Error("expected wheel overscroll: " + JSON.stringify(s));
        }
        })()"#,
    )
    .expect("wheel overscroll");
    t += 16.0;
    app.pointer(PointerEvent::wheel_with_phase(
        50.0,
        50.0,
        t,
        0.0,
        0.0,
        WheelPhase::Ended,
    ));
    for _ in 0..40 {
        t += 16.0;
        app.frame(FrameTime::at(t));
    }
    app.test_eval(
        r#"
        if (Math.abs(state().over.y) > 0.01) {
            throw Error("wheel overscroll did not settle: " + JSON.stringify(state()));
        }
        "#,
    )
    .expect("wheel overscroll settles");

    // Scroll to bottom and drag upward: rubber-band stretches positively and rebounds.
    app.test_eval("toBottom()").unwrap();
    t += 16.0;
    app.frame(FrameTime::at(t));
    app.pointer(PointerEvent::new(Phase::Down, 50.0, 100.0, t + 4.0));
    app.pointer(PointerEvent::new(Phase::Move, 50.0, 70.0, t + 20.0));
    app.pointer(PointerEvent::new(Phase::Move, 50.0, 20.0, t + 36.0));
    app.test_eval(
        r#"(() => {
        const s = state();
        if (!(s.offset.y > 400) || !(s.over.y > 1.0)) {
            throw Error("expected bottom overscroll: " + JSON.stringify(s));
        }
        })()"#,
    )
    .expect("bottom drag overscroll");

    app.pointer(PointerEvent::new(Phase::Up, 50.0, 20.0, t + 52.0));
    t += 52.0;
    for _ in 0..40 {
        t += 16.0;
        app.frame(FrameTime::at(t));
    }
    app.test_eval(
        r#"
        if (Math.abs(state().over.y) > 0.01) {
            throw Error("bottom overscroll did not settle: " + JSON.stringify(state()));
        }
        "#,
    )
    .expect("bottom overscroll settles");
    assert!(app.take_faults().is_empty());
}

#[test]
fn scroll_physics_prop_controls_clamping_always_and_validation() {
    let mut app = launch(
        r#"
        import { List, Scroll, View, createScrollController, mount, signal } from "impasto";
        import { prop } from "impasto:rt";

        const dynamicMode = signal("bouncing");
        const shortAccept = signal("overflow");

        const overCtrl = createScrollController();
        const shortCtrl = createScrollController();
        const clampCtrl = createScrollController();
        const listClampCtrl = createScrollController();
        const customCtrl = createScrollController();
        let viewNode = null;

        mount(() => <View style={{ flexDirection: "row", flexWrap: "wrap", width: 320, height: 180 }}>
            <Scroll scrollController={overCtrl} physics={dynamicMode()} style={{ width: 80, height: 80 }}>
                <View style={{ width: 80, height: 240 }} />
            </Scroll>
            <Scroll scrollController={shortCtrl} physics={{ accept: shortAccept() }} style={{ width: 80, height: 80 }}>
                <View style={{ width: 80, height: 30 }} />
            </Scroll>
            <Scroll scrollController={clampCtrl} physics="clamping" style={{ width: 80, height: 80 }}>
                <View style={{ width: 80, height: 240 }} />
            </Scroll>
            <List
                controller={listClampCtrl}
                physics={{ overscroll: "clamp" }}
                items={[1, 2, 3, 4, 5, 6]}
                estimatedItemHeight={30}
                style={{ width: 80, height: 80 }}
                renderItem={item => <View style={{ width: 80, height: 30 }} />}
            />
            <Scroll
                scrollController={customCtrl}
                physics={{
                    decay: { rate: 0.998 },
                    band: { curve: 0.4, maxDimension: 200 },
                    overscroll: "rubber",
                    spring: { stiffness: 360, damping: 38 },
                    snap: { stiffness: 200, damping: 28 },
                    snapY: { interval: 50, align: "center" },
                    chain: false,
                    accept: "overflow",
                }}
                style={{ width: 80, height: 80 }}
            >
                <View style={{ width: 80, height: 240 }} />
            </Scroll>
            <View ref={n => { viewNode = n; }} style={{ width: 20, height: 20 }} />
        </View>);

        globalThis.overY = () => ({
            over: overCtrl.overscroll().y,
            short: shortCtrl.overscroll().y,
            clamp: clampCtrl.overscroll().y,
            listClamp: listClampCtrl.overscroll().y,
            custom: customCtrl.overscroll().y,
        });
        globalThis.setDynamicMode = v => dynamicMode.set(v);
        globalThis.setShortAccept = v => shortAccept.set(v);
        globalThis.checkValidation = () => {
            const scrollNode = overCtrl.node();
            const badCases = [
                [scrollNode, "bogus"],
                [scrollNode, 123],
                [scrollNode, { overscroll: "nope" }],
                [scrollNode, { accept: "invalid" }],
                [scrollNode, { chain: "yes" }],
                [scrollNode, { decay: { tau: -1 } }],
                [scrollNode, { decay: { rate: 1 } }],
                [scrollNode, { band: { curve: 0 } }],
                [scrollNode, { band: { linear: -0.1 } }],
                [scrollNode, { spring: { stiffness: 0, damping: 10 } }],
                [scrollNode, { snapY: { interval: 20, align: "middle" } }],
                [viewNode, "bouncing"],
            ];
            for (const [target, bad] of badCases) {
                let threw = false;
                try {
                    prop(target, "physics", bad);
                } catch (e) {
                    threw = e instanceof TypeError;
                }
                if (!threw) throw Error("expected TypeError for " + JSON.stringify(bad));
            }
            // Reset back to bouncing cleanly after validation checks.
            prop(scrollNode, "physics", dynamicMode());
        };
        "#,
    );
    pump_first(&mut app);

    let drag_down = |app: &mut JsSession, x: f32, y: f32, t: &mut f64| {
        app.pointer(PointerEvent::new(Phase::Down, x, y, *t));
        *t += 16.0;
        app.pointer(PointerEvent::new(Phase::Move, x, y + 30.0, *t));
        *t += 16.0;
        app.pointer(PointerEvent::new(Phase::Move, x, y + 70.0, *t));
    };

    let mut t = 20.0;
    // 1. Short Scroll defaults to accept="overflow": does not stretch.
    drag_down(&mut app, 110.0, 10.0, &mut t);
    app.pointer(PointerEvent::new(Phase::Up, 110.0, 80.0, t + 16.0));
    t += 32.0;
    app.test_eval("if (overY().short !== 0) throw Error('short scroll stretched');")
        .unwrap();

    // 2. Short Scroll with accept="always" stretches.
    app.test_eval("setShortAccept('always')").unwrap();
    app.frame(FrameTime::at(t));
    t += 16.0;
    drag_down(&mut app, 110.0, 10.0, &mut t);
    app.test_eval("if (!(overY().short < -1)) throw Error('accept=always failed');")
        .unwrap();
    app.pointer(PointerEvent::new(Phase::Up, 110.0, 80.0, t + 16.0));
    t += 32.0;

    // 3. Clamping Scroll and Clamping List keep overscroll at 0.
    drag_down(&mut app, 190.0, 10.0, &mut t);
    app.pointer(PointerEvent::new(Phase::Up, 190.0, 80.0, t + 16.0));
    t += 32.0;
    drag_down(&mut app, 270.0, 10.0, &mut t);
    app.pointer(PointerEvent::new(Phase::Up, 270.0, 80.0, t + 16.0));
    t += 32.0;
    app.test_eval(
        "const s = overY(); if (s.clamp !== 0 || s.listClamp !== 0) throw Error(JSON.stringify(s));",
    )
    .unwrap();

    // 4. Custom physics Scroll stretches.
    drag_down(&mut app, 30.0, 95.0, &mut t);
    app.test_eval("if (!(overY().custom < -1)) throw Error('custom physics failed');")
        .unwrap();
    app.pointer(PointerEvent::new(Phase::Up, 30.0, 165.0, t + 16.0));
    t += 32.0;

    // 5. Reactive switch from bouncing -> clamping mid-stretch clears overscroll immediately.
    drag_down(&mut app, 30.0, 10.0, &mut t);
    app.test_eval("if (!(overY().over < -1)) throw Error('default scroll did not stretch');")
        .unwrap();
    app.test_eval("setDynamicMode('clamping')").unwrap();
    app.frame(FrameTime::at(t));
    app.test_eval(
        "if (overY().over !== 0) throw Error('clamping switch did not clear overscroll');",
    )
    .unwrap();
    app.pointer(PointerEvent::new(Phase::Up, 30.0, 80.0, t + 16.0));

    // 6. Validation errors.
    app.test_eval("checkValidation()").unwrap();
    assert!(app.take_faults().is_empty());
}

#[test]
fn list_on_refresh_enables_pull_to_refresh_on_short_lists() {
    let mut app = launch(
        r#"
        import { List, Text, createScrollController, mount, signal } from "impasto";
        const ctrl = createScrollController();
        const refreshable = signal(true);
        let refreshed = 0;
        mount(() => <List
            controller={ctrl}
            items={[1, 2]}
            key={item => item}
            estimatedItemHeight={30}
            onRefresh={refreshable() ? () => { refreshed++; } : undefined}
            style={{ width: 200, height: 180 }}
            renderItem={item => <Text style={{ height: 30 }}>{item()}</Text>}
        />);
        globalThis.overY = () => ctrl.overscroll().y;
        globalThis.refreshCount = () => refreshed;
        globalThis.disableRefresh = () => refreshable.set(false);
        "#,
    );
    pump_first(&mut app);

    // Pull past the 64pt refresh threshold on a short list.
    app.pointer(PointerEvent::new(Phase::Down, 50.0, 10.0, 20.0));
    app.pointer(PointerEvent::new(Phase::Move, 50.0, 40.0, 36.0));
    app.pointer(PointerEvent::new(Phase::Move, 50.0, 350.0, 52.0));
    app.test_eval(
        r#"
        const oy = overY();
        if (!(oy < -64.0)) throw Error("expected pull past refresh threshold, got " + oy);
        if (refreshCount() !== 0) throw Error("refresh fired before release");
        "#,
    )
    .expect("pull past refresh threshold");

    app.pointer(PointerEvent::new(Phase::Up, 50.0, 350.0, 68.0));
    let mut t = 68.0;
    for _ in 0..45 {
        t += 16.0;
        app.frame(FrameTime::at(t));
    }
    app.test_eval(
        r#"
        if (Math.abs(overY()) > 0.01) throw Error("overscroll did not settle: " + overY());
        if (refreshCount() !== 1) throw Error("expected 1 refresh, got " + refreshCount());
        "#,
    )
    .expect("refresh callback fired after settling");

    // Removing onRefresh restores default accept="overflow" so short list no longer stretches.
    app.test_eval("disableRefresh()").unwrap();
    t += 16.0;
    app.frame(FrameTime::at(t));
    app.pointer(PointerEvent::new(Phase::Down, 50.0, 10.0, t + 16.0));
    app.pointer(PointerEvent::new(Phase::Move, 50.0, 40.0, t + 32.0));
    app.pointer(PointerEvent::new(Phase::Move, 50.0, 140.0, t + 48.0));
    app.test_eval(
        "if (overY() !== 0) throw Error('short list stretched after removing onRefresh: ' + overY());",
    )
    .unwrap();
    app.pointer(PointerEvent::new(Phase::Up, 50.0, 140.0, t + 64.0));
    assert!(app.take_faults().is_empty());
}

#[test]
fn scroll_controller_overscroll_threshold_and_stop_scroll() {
    let mut app = launch(
        r#"
        import { Canvas, Scroll, View, createScrollController, mount, onLayout } from "impasto";
        const ctrl = createScrollController();
        const events = [];
        let drawOverscroll = null;
        let stopBlocked = false;
        let dispose = null;

        mount(() => <View style={{ width: 200, height: 150 }}>
            <Scroll scrollController={ctrl} style={{ width: 200, height: 120 }}>
                <View style={{ width: 200, height: 300 }} />
            </Scroll>
            <Canvas
                style={{ width: 40, height: 20 }}
                draw={() => {
                    drawOverscroll = ctrl.overscroll().y;
                    try {
                        ctrl.stopScroll();
                    } catch (e) {
                        stopBlocked = e && e.code === "DrawSideEffect";
                    }
                }}
            />
        </View>);

        onLayout(() => {
            if (!dispose && ctrl.node()) {
                dispose = ctrl.onThreshold({ axis: "overscrollY", value: -15 }, passed => {
                    events.push(passed);
                });
            }
        });

        globalThis.inspectState = () => ({
            overY: ctrl.overscroll().y,
            events: events.slice(),
            drawOverscroll,
            stopBlocked,
        });
        globalThis.stopNow = () => ctrl.stopScroll();
        "#,
    );
    pump_first(&mut app);

    // Pull down past -15 overscrollY threshold.
    app.pointer(PointerEvent::new(Phase::Down, 50.0, 10.0, 20.0));
    app.pointer(PointerEvent::new(Phase::Move, 50.0, 30.0, 36.0));
    app.pointer(PointerEvent::new(Phase::Move, 50.0, 90.0, 52.0));
    app.frame(FrameTime::at(68.0));
    app.test_eval(
        r#"(() => {
        const s = inspectState();
        if (!(s.overY < -15)) throw Error("expected overscroll < -15: " + JSON.stringify(s));
        if (!s.events.includes(true)) throw Error("expected overscrollY threshold true: " + JSON.stringify(s));
        if (s.drawOverscroll === null || !s.stopBlocked) throw Error("canvas draw query/guard failed: " + JSON.stringify(s));
        })()"#,
    )
    .expect("overscrollY threshold fires true and draw reads overscroll safely");

    // Release and let it return past -15 to 0, verifying false fires.
    app.pointer(PointerEvent::new(Phase::Up, 50.0, 90.0, 84.0));
    let mut t = 84.0;
    for _ in 0..40 {
        t += 16.0;
        app.frame(FrameTime::at(t));
    }
    app.test_eval(
        r#"(() => {
        const s = inspectState();
        if (Math.abs(s.overY) > 0.01 || s.events.join(",") !== "false,true,false") {
            throw Error("expected threshold false->true->false: " + JSON.stringify(s));
        }
        })()"#,
    )
    .expect("overscrollY threshold resets to false on return");

    // Pull again, release, then call stopScroll() mid-return and confirm spring stops.
    app.pointer(PointerEvent::new(Phase::Down, 50.0, 10.0, t + 16.0));
    app.pointer(PointerEvent::new(Phase::Move, 50.0, 30.0, t + 32.0));
    app.pointer(PointerEvent::new(Phase::Move, 50.0, 90.0, t + 48.0));
    app.pointer(PointerEvent::new(Phase::Up, 50.0, 90.0, t + 64.0));
    t += 80.0;
    app.frame(FrameTime::at(t));
    app.test_eval(
        r#"
        globalThis.stoppedAt = inspectState().overY;
        if (!(stoppedAt < -10)) throw Error("expected active overscroll before stop: " + stoppedAt);
        stopNow();
        "#,
    )
    .expect("stopScroll mid-return");
    for _ in 0..10 {
        t += 16.0;
        app.frame(FrameTime::at(t));
    }
    app.test_eval(
        r#"
        const after = inspectState().overY;
        if (Math.abs(after - stoppedAt) > 0.01) {
            throw Error(`stopScroll did not freeze spring: ${stoppedAt} -> ${after}`);
        }
        "#,
    )
    .expect("stopScroll froze overscroll return");
    let faults = app.take_faults();
    assert_eq!(faults.len(), 1, "{faults:?}");
    assert!(faults[0].message.contains("DrawSideEffect"), "{faults:?}");
}

#[test]
fn inline_align_error_leaves_tree_and_js_children_unchanged() {
    let mut app = launch(
        r#"
        import { Text, View, mount } from "impasto";
        import { append, prop } from "impasto:rt";
        let parentText, badge;
        mount(() => <View>
            <Text ref={n => { parentText = n; }}>stable</Text>
        </View>);
        globalThis.attempt = () => {
            badge = <View style={{ width: 10, height: 10 }} />;
            prop(badge, "inlineAlign", 42);
            let caught = null;
            try {
                append(parentText, badge);
            } catch (e) {
                caught = e;
            }
            if (!(caught instanceof TypeError)) {
                throw Error("expected TypeError on invalid inlineAlign, got: " + caught);
            }
        };
        globalThis.recover = () => {
            prop(badge, "inlineAlign", "middle");
            append(parentText, badge);
        };
    "#,
    );
    pump_first(&mut app);
    app.test_eval("attempt()")
        .expect("invalid inlineAlign rejects cleanly before mutating Tree");
    app.test_verify_topology();
    assert_eq!(texts(&app.frame(FrameTime::at(32.0))), ["stable"]);
    app.test_eval("recover()")
        .expect("valid inlineAlign succeeds after rollback");
    app.test_verify_topology();
    assert!(app.take_faults().is_empty());
}

#[test]
fn reentrant_structure_mutation_during_child_evaluation_revalidates_without_desync() {
    let mut app = launch(
        r#"
        import { Text, View, mount, signal } from "impasto";
        import { append } from "impasto:rt";
        const flip = signal(false);
        let boxA, boxB, rover;
        mount(() => <View>
            <View ref={n => { boxA = n; }}>
                <View ref={n => { rover = n; }}><Text>rover</Text></View>
            </View>
            <View ref={n => { boxB = n; }}>
                {() => flip() ? (() => {
                    append(boxB, rover);
                    return <Text>after-move</Text>;
                })() : null}
            </View>
        </View>);
        globalThis.trigger = () => flip.set(true);
    "#,
    );
    pump_first(&mut app);
    app.test_verify_topology();
    app.test_eval("trigger()")
        .expect("reentrant append during Show child evaluation");
    app.test_verify_topology();
    let frame = app.frame(FrameTime::at(32.0));
    assert_eq!(texts(&frame), ["rover", "after-move"]);
    assert!(app.take_faults().is_empty());
}

#[test]
fn cross_parent_move_keeps_old_new_parents_and_js_edges_consistent() {
    let mut app = launch(
        r#"
        import { Text, View, mount } from "impasto";
        import { append } from "impasto:rt";
        let left, right, item;
        mount(() => <View style={{ width: 200, height: 100, flexDirection: "row" }}>
            <View ref={n => { left = n; }} style={{ width: 100, height: 100 }}>
                <View ref={n => { item = n; }} style={{ width: 40, height: 40 }}>
                    <Text>moved</Text>
                </View>
            </View>
            <View ref={n => { right = n; }} style={{ width: 100, height: 100 }} />
        </View>);
        globalThis.moveItem = () => append(right, item);
        globalThis.check = () => {
            const leftRect = left.sceneRect();
            const rightRect = right.sceneRect();
            const itemRect = item.sceneRect();
            if (itemRect.x < rightRect.x || itemRect.x < leftRect.x + leftRect.w) {
                throw Error("item did not move into right parent: " + JSON.stringify({ leftRect, rightRect, itemRect }));
            }
        };
    "#,
    );
    pump_first(&mut app);
    app.test_eval("moveItem()")
        .expect("move child across parents");
    app.test_verify_topology();
    app.frame(FrameTime::at(32.0));
    app.test_eval("check()")
        .expect("item lays out inside new parent");
    assert!(app.take_faults().is_empty());
}

#[test]
fn sync_blur_on_detach_dispatches_after_commit_without_borrow_panic() {
    let mut app = launch(
        r#"
        import { Input, Text, View, flush, focused, mount, signal } from "impasto";
        const visible = signal(true);
        const status = signal("focused");
        let field, sibling, rectDuringBlur, focusedDuringBlur;
        mount(() => <View>
            {() => visible() ? (
                <Input
                    ref={n => { field = n; }}
                    value="hello"
                    style={{ width: 120, height: 32 }}
                    onBlur={() => {
                        focusedDuringBlur = focused();
                        rectDuringBlur = sibling.sceneRect();
                        status.set("blurred");
                    }}
                />
            ) : null}
            <View ref={n => { sibling = n; }} style={{ width: 80, height: 24 }}>
                <Text>{status()}</Text>
            </View>
        </View>);
        globalThis.focusField = () => field.focus();
        globalThis.detachFocused = () => flush(() => visible.set(false));
        globalThis.verifyBlur = () => {
            if (focusedDuringBlur !== null || !rectDuringBlur || rectDuringBlur.width !== 80) {
                throw Error("onBlur did not run or read sceneRect: " + JSON.stringify({ focusedDuringBlur, rectDuringBlur }));
            }
        };
    "#,
    );
    pump_first(&mut app);
    app.test_eval("focusField()").expect("focus input");
    app.frame(FrameTime::at(24.0));
    app.test_eval("detachFocused()")
        .expect("detach focused input dispatches synchronous blur");
    app.test_verify_topology();
    app.test_eval("verifyBlur()")
        .expect("synchronous onBlur ran without borrow panic");
    let frame = app.frame(FrameTime::at(48.0));
    assert_eq!(texts(&frame), ["blurred"]);
    assert!(app.take_faults().is_empty());
}

#[test]
fn range_list_reads_only_the_window_and_follows_until_scrolled_away() {
    let mut app = launch(
        r#"
        import { List, Text, mount, signal, createScrollController } from "impasto";
        const count = signal(100000);
        const revision = signal("A");
        const ctrl = createScrollController();
        let calls = 0;
        const query = (offset, limit) => {
            if (limit > 64 || ++calls > 30) throw Error("unbounded list query " + [offset, limit, calls]);
            const total = count();
            const prefix = revision();
            return { total, rows: Array.from({length: Math.max(0, Math.min(total - offset, limit))},
                (_, i) => prefix + (offset + i)) };
        };
        mount(() => <List style={{height: 80, width: 160}} controller={ctrl}
            estimatedItemHeight={20} overscan={1} followEnd queryRange={query}
            empty={<Text>empty list</Text>}
            renderItem={item => <Text style={{height:20}}>{item()}</Text>}/>);
        Object.assign(globalThis, { count, revision, ctrl });
    "#,
    );
    let mut tick = 0;
    for (change, expected) in [
        ("", "A99999"),
        ("count.set(100001)", "A100000"),
        ("revision.set('B')", "B100000"),
        ("ctrl.scrollTo(0, 5000)", "B250"),
        ("count.set(100100); revision.set('C')", "C250"),
        ("ctrl.scrollTo(0, 9999999)", "C100099"),
        ("count.set(100101)", "C100100"),
        ("count.set(0)", "empty list"),
        ("count.set(5)", "C4"),
    ] {
        app.test_eval(change).expect("update range");
        let mut rows = Vec::new();
        for _ in 0..4 {
            let frame = app.frame(FrameTime::at(f64::from(tick) * 16.0));
            tick += 1;
            rows.extend(texts(&frame));
        }
        assert!(
            rows.iter().any(|row| row == expected),
            "{expected} after {change}: {rows:?}"
        );
        assert!(app.take_faults().is_empty());
    }
}

#[test]
fn range_list_accepts_explicit_count_and_measures_variable_rows() {
    let mut app = launch(
        r#"
        import { List, Text, mount, createScrollController } from "impasto";
        const ctrl = createScrollController();
        globalThis.measuredBottom = () => ctrl.offset().y + ctrl.node().rect().height;
        mount(() => <List style={{height: 80, width: 160}} controller={ctrl}
            itemCount={10} queryRange={(start, n) => Array.from({length:n}, (_, i) => start + i)}
            followEnd estimatedItemHeight={20} overscan={10}
            renderItem={item => <Text style={{height:item() % 2 ? 40 : 20}}>Row {item()}</Text>}/>);
    "#,
    );
    for step in 0..6 {
        app.frame(FrameTime::at(f64::from(step) * 16.0));
    }
    app.test_eval(
        "if (measuredBottom() !== 300) throw Error('wrong measured end ' + measuredBottom())",
    )
    .expect("follow the measured content edge");
    assert!(app.take_faults().is_empty());
}
