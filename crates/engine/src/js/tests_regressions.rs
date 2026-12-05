use crate::input::{Phase, PointerEvent};
use crate::scene::{CanvasComposite, CanvasOp, Gradient, LayerKind};
use crate::session::{
    Brightness, FrameOutput, FrameTime, ImeUpdate, InputEvent, Key, KeyPress, PlatformSettings,
};
use crate::text::MonoShaper;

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
        import { Text, View, cleanup, debug, mount, signal } from "impasto";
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
                rows.set([
                    { id: "b", label: "changed Beta" },
                    { id: "temporary", label: "temporary" },
                    { id: "a", label: "changed Alpha" },
                    { id: "last", failKey: mode === "key", failRender: mode === "render" },
                ]);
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
        import { Text, View, bindKeymap, focused, mount, onBack, signal } from "impasto";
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
        globalThis.hide = () => show.set(false);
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
        import { View, mount, signal } from "impasto";
        const legacy = signal(true);
        const pointer = signal(true);
        const calls = [];
        mount(() => <View style={{ width: 40, height: 40 }}
            onHover={legacy() ? () => calls.push("hover") : undefined}
            onLeave={legacy() ? () => calls.push("leave") : undefined}
            onPointerEnter={pointer() ? () => calls.push("enter") : undefined}
            onPointerLeave={pointer() ? () => calls.push("pointer leave") : undefined}
        />);
        globalThis.pointerOnly = () => legacy.set(false);
        globalThis.legacyOnly = () => { legacy.set(true); pointer.set(false); };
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
        import { Overlay, Text, View, cleanup, debug, mount, signal } from "impasto";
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
            show.set(false);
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
        import { Canvas, Path2D, mount } from "impasto";
        const path = new Path2D("M0 0H8V8H0Z");
        mount(() => <Canvas style={{ width: 32, height: 32 }} draw={ctx => {
            ctx.translate(3, 5);
            const matrix = ctx.getTransform();
            if (matrix.a !== 1 || matrix.b !== 0 || matrix.c !== 0 ||
                matrix.d !== 1 || matrix.e !== 3 || matrix.f !== 5)
                throw Error("wrong canvas transform");
            ctx.globalCompositeOperation = "multiply";
            if (ctx.globalCompositeOperation !== "multiply") throw Error("wrong blend mode");
            ctx.fill(path);
            ctx.drawImage("external:regression-image", 1, 2, 8, 9);
        }}/>);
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
        import { Text, View, mount, signal } from "impasto";
        const rows = signal([]);
        mount(() => <View><Each of={rows()}>{item => <Text>{String(item())}</Text>}</Each></View>);
        globalThis.setSparse = () => {
            try {
                rows.set(new Array(2 ** 31));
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
        import { List, Text, mount, signal } from "impasto";
        const rows = signal([]);
        mount(() => <List
            items={rows()}
            style={{ width: 120, height: 80, flexGrow: 0 }}
            renderItem={item => <Text style={{ height: 20 }}>{String(item())}</Text>}
        />);
        globalThis.setSparse = () => {
            try {
                rows.set(new Array(2 ** 31));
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
    pump_first(&mut app);
    let top_frame = app.frame(FrameTime::at(32.0));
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
        import { Canvas, ShaderEffect, View, mount, registerShaderProgram, signal } from "impasto";

        const program = registerShaderProgram(
            "resizable-test",
            "fn effect_main(uv: vec2<f32>, size: vec2<f32>) -> vec4<f32> { return vec4<f32>(uv.x, uv.y, 0.0, 1.0); }",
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
            rev.set(rev() + 1);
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
        import { Text, View, mount, signal } from "impasto";
        const props = signal({ style: { width: 120, height: 40 }, children: <Text>Before</Text> });
        mount(() => <View {...props()} />);
        globalThis.failChildren = () => {
            let caught;
            try {
                props.set({
                    style: { width: 120, height: 40 },
                    get children() {
                        throw Error("broken children getter");
                    },
                });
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
        import { Text, View, cleanup, mount, signal } from "impasto";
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
                props.set({
                    style: { width: 120, height: 40 },
                    get children() {
                        replacementCalls++;
                        return <Text>ShouldNotMount</Text>;
                    },
                });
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
