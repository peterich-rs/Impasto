use super::*;

#[test]
fn compiled_tsx_updates_and_disposes_an_owner() {
    let source = tsx(r#"
        import { View, Text, signal, mount, cleanup } from "impasto";
        const show = signal(true);
        const label = signal("first");
        function Label() {
            cleanup(() => console.log("disposed"));
            return <Text class={label() === "first" ? "font-bold" : "font-normal"} style={{ color: label() === "first" ? "red" : "blue" }}>{label()}</Text>;
        }
        mount(() => <View><If when={show()} else={<Text>hidden</Text>}><Label/></If></View>);
        globalThis.change = () => label.set("next");
        globalThis.hide = () => show.set(false);
    "#);
    let logs = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
    let output = std::rc::Rc::clone(&logs);
    let mut app = impasto_javascript::session::JsSession::open(
        &source,
        "main.js",
        impasto::ui::text::MonoShaper::default(),
        Box::new(move |_, message| output.borrow_mut().push(message.to_owned())),
    )
    .expect("mount");
    app.metrics(&metrics());
    let first = pump_first(&mut app);
    assert_eq!(texts(&first), ["first"]);
    let color = |frame: &session::FrameOutput| {
        let mut color = None;
        visit_commands(frame, &mut |command, _, _| {
            if let Command::Text { color: paint, .. } = command {
                color = Some(*paint);
            }
        });
        color
    };
    assert_eq!(color(&first), Some([255, 0, 0, 255]));
    app.test_eval("change()").expect("write the signal");
    let next = app.frame(session::FrameTime::at(16.0));
    assert_eq!(texts(&next), ["next"]);
    assert_eq!(color(&next), Some([0, 0, 255, 255]));
    app.test_eval("hide()").expect("hide the branch");
    assert_eq!(texts(&app.frame(session::FrameTime::at(32.0))), ["hidden"]);
    assert_eq!(logs.borrow().as_slice(), ["disposed"]);
}

#[test]
fn static_child_arrays_do_not_register_render_effects() {
    let mut app = impasto_javascript::session::JsSession::open(
        r#"
        import { View, mount } from "impasto";
        import { insert } from "impasto:rt";
        const view = View();
        mount(() => view);
        globalThis.addStatic = () => insert(view, ["static", [42]], undefined);
        "#,
        "static-children.js",
        impasto::ui::text::MonoShaper::default(),
        no_log(),
    )
    .expect("mount");
    app.metrics(&metrics());
    let slots = app.test_reactive_slots();
    app.test_eval("addStatic()").expect("insert static values");
    assert_eq!(app.test_reactive_slots(), slots);
    assert_eq!(texts(&pump_first(&mut app)), ["static", "42"]);
}

#[test]
fn dynamic_child_slots_keep_sibling_nodes_and_component_state() {
    let source = tsx(r#"
        import { mount, signal, Text, View } from "impasto";
        const other = signal(1);
        const label = signal("hello");
        let renders = 0;
        let current;
        function Counter() {
            renders++;
            const count = signal(0);
            globalThis.increment = () => count.update(n => n + 1);
            return <Text ref={node => { current = node; }}>{'count ' + count()}</Text>;
        }
        const slots = [() => <Counter/>, [() => () => label(), () => {
            const value = other();
            return <Text>{value}</Text>;
        }]];
        mount(() => <View>{slots}</View>);
        const first = current;
        globalThis.changeOther = () => other.set(2);
        globalThis.changeLabel = () => label.set("updated");
        globalThis.checkCounter = () => {
            if (renders !== 1 || first !== current) throw Error("the sibling remounted");
        };
    "#);
    let mut app = impasto_javascript::session::JsSession::open(
        &source,
        "child-slots.js",
        impasto::ui::text::MonoShaper::default(),
        no_log(),
    )
    .expect("mount");
    app.metrics(&metrics());
    assert_eq!(texts(&pump_first(&mut app)), ["count 0", "hello", "1"]);
    app.test_eval("increment(); changeOther(); checkCounter();")
        .expect("changing a sibling keeps Counter and its state");
    assert_eq!(
        texts(&app.frame(session::FrameTime::at(16.0))),
        ["count 1", "hello", "2"],
    );
    app.test_eval("changeLabel(); checkCounter();")
        .expect("changing a text slot keeps Counter");
    assert_eq!(
        texts(&app.frame(session::FrameTime::at(32.0))),
        ["count 1", "updated", "2"],
    );
}

#[test]
fn a_function_returned_by_a_component_has_its_own_render_effect() {
    let source = tsx(r#"
        import { mount, signal, Text, View } from "impasto";
        const selected = signal(false);
        let renders = 0;
        function Switch() {
            renders++;
            return () => {
                const label = selected() ? "on" : "off";
                return <Text>{label}</Text>;
            };
        }
        mount(() => <View><Switch/></View>);
        globalThis.toggle = () => {
            selected.set(true);
            if (renders !== 1) throw Error("the parent component reran");
        };
    "#);
    let mut app = impasto_javascript::session::JsSession::open(
        &source,
        "nested-child.js",
        impasto::ui::text::MonoShaper::default(),
        no_log(),
    )
    .expect("mount");
    app.metrics(&metrics());
    assert_eq!(texts(&pump_first(&mut app)), ["off"]);
    app.test_eval("toggle()")
        .expect("the nested effect updates independently");
    assert_eq!(texts(&app.frame(session::FrameTime::at(16.0))), ["on"]);
}

#[test]
fn scene_rect_returns_null_for_a_retired_node() {
    let source = tsx(r#"
        import { mount, Text, View } from "impasto";
        import { debug } from "impasto/debug";
        globalThis.unmount = mount(() => <View>
            <Text ref={node => { globalThis.savedChild = node; }}>child</Text>
        </View>);
        if (debug.sceneRect(0) !== null) throw Error("missing debug rect");
    "#);
    let mut app = impasto_javascript::session::JsSession::open(
        &source,
        "scene-rect.js",
        impasto::ui::text::MonoShaper::default(),
        no_log(),
    )
    .expect("mount");
    app.metrics(&metrics());
    pump_first(&mut app);
    app.test_eval(
        "if (savedChild.sceneRect() === null) throw Error('missing live node'); unmount();",
    )
    .expect("unmount the live parent");
    app.test_collect_garbage().expect("retire the subtree");
    app.test_eval(
        "if (savedChild.sceneRect() !== null) throw Error('expected null for retired node');",
    )
    .expect("retired Node has no scene rect");
}

#[test]
fn tab_focus_ime_lookup_is_bounded() {
    let source = tsx(r#"
        import { Input, View, mount } from "impasto";
        mount(() => <View><Input style={{ width: 120, height: 32 }} /></View>);
        globalThis.stallLookup = () => { WeakRef.prototype.deref = function () { for (;;) {} }; };
    "#);
    let mut app = impasto_javascript::session::JsSession::open(
        &source,
        "focus-budget.js",
        impasto::ui::text::MonoShaper::default(),
        no_log(),
    )
    .expect("mount");
    app.metrics(&metrics());
    pump_first(&mut app);
    app.test_eval("stallLookup()")
        .expect("replace WeakRef.deref");
    app.input(session::InputEvent::Key(session::KeyPress::new(
        session::Key::Tab,
    )));
    assert_eq!(app.take_script_error(), None);
    assert!(matches!(app.take_ime(), Some(session::ImeUpdate::Show(_))));

    let bounded_source = tsx(r#"
        import { Input, View, mount } from "impasto";
        mount(() => <View><Input style={{ width: 120, height: 32 }} onFocus={() => { for (;;) {} }} /></View>);
    "#);
    let mut bounded_app = impasto_javascript::session::JsSession::open(
        &bounded_source,
        "focus-listener-budget.js",
        impasto::ui::text::MonoShaper::default(),
        no_log(),
    )
    .expect("mount");
    bounded_app.metrics(&metrics());
    pump_first(&mut bounded_app);
    bounded_app.input(session::InputEvent::Key(session::KeyPress::new(
        session::Key::Tab,
    )));
    let faults = bounded_app.take_faults();
    assert!(
        faults
            .iter()
            .any(|fault| fault.source == "listener" && fault.message.contains("interrupted")),
        "{faults:?}"
    );
}

#[test]
fn a_caught_oom_halts_the_ui_session() {
    let mut app = impasto_javascript::session::JsSession::open(
        r#"
        setTimeout(() => { try { new ArrayBuffer(256 * 1024 * 1024); } catch {} }, 0);
        setInterval(() => console.log("unexpected timer"), 1000);
        requestAnimationFrame(() => console.log("unexpected frame"));
        "#,
        "oom.js",
        impasto::ui::text::MonoShaper::default(),
        Box::new(|_, line| assert!(!line.starts_with("unexpected"), "{line}")),
    )
    .expect("schedule callbacks");
    assert!(!app.frame(session::FrameTime::at(0.0)).again);
    assert_eq!(app.take_script_error().as_deref(), Some("out of memory"));
    assert!(!app.wants_frame());
    assert_eq!(app.next_wake_ms(), None);
    assert!(!app.frame(session::FrameTime::at(1000.0)).again);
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
fn collecting_gives_back_the_graph_slots_of_a_tree_that_is_gone() {
    let source = tsx(r#"
        import { computed, View, Text, flush, signal, mount } from "impasto";
        const show = signal(false);
        function Many() {
            const memos = [];
            for (let i = 0; i < 20_000; ++i) memos.push(computed(() => i));
            return <Text>{memos[0]()}</Text>;
        }
        mount(() => <View><If when={show()}><Many/></If></View>);
        globalThis.show = () => flush(() => show.set(true));
        globalThis.hide = () => flush(() => show.set(false));
    "#);
    let mut app = impasto_javascript::session::JsSession::open(
        &source,
        "main.js",
        impasto::ui::text::MonoShaper::default(),
        no_log(),
    )
    .expect("mount");
    app.test_eval("show()").expect("show");
    assert!(app.test_reactive_slots().1 >= 20_000);
    app.test_eval("hide()").expect("hide");
    app.test_collect_garbage().expect("collect");
    assert!(
        app.test_reactive_slots().1 < 100,
        "{:?}",
        app.test_reactive_slots()
    );
}

#[test]
fn lazy_iqjs_archive_loads_another_compiled_view() {
    let entry = tsx(r#"
        import { mount, Text, signal } from "impasto";
        const label = signal("entry");
        mount(() => <Text>{label()}</Text>);
        import("./lazy.js").then(module => label.set(module.label));
    "#);
    let bytecode = impasto_javascript::session::compile_archive(
        "app.js",
        std::collections::BTreeMap::from([
            ("app.js".to_owned(), entry),
            (
                "lazy.js".to_owned(),
                "export const label = 'lazy';".to_owned(),
            ),
        ]),
        ModuleRegistry::default(),
        &[],
    )
    .expect("compile lazy archive");
    let mut app = impasto_javascript::session::open_compiled(
        &bytecode,
        "app.js",
        impasto::ui::text::MonoShaper::default(),
        no_log(),
        ModuleConfig::disconnected(),
    )
    .expect("load archive");
    app.metrics(&metrics());
    assert_eq!(texts(&pump_first(&mut *app)), ["lazy"]);
}

#[test]
fn native_canvas_blocks_mutation_and_records_path() {
    let source = tsx(r#"
        import { Canvas, View, mount, signal } from "impasto";
        import { Path2D } from "impasto/canvas";
        const count = signal(0);
        const path = new Path2D("M0 0H16V16H0Z");
        mount(() => <View><Canvas style={{width: 32, height: 32}} draw={(ctx) => {
            ctx.fill(path);
            try { count.set(1); } catch {}
        }} onError={(e) => console.log(e.code)} /></View>);
    "#);
    let logs = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
    let output = std::rc::Rc::clone(&logs);
    let mut app = open(
        &source,
        "canvas.js",
        impasto::ui::text::MonoShaper::default(),
        Box::new(move |_, m| output.borrow_mut().push(m.to_owned())),
    )
    .expect("Canvas mount");
    app.metrics(&metrics());
    app.frame(session::FrameTime::at(0.0));
    app.frame(session::FrameTime::at(16.0));
    assert!(
        logs.borrow()
            .iter()
            .any(|line| line.contains("DrawSideEffect")),
        "{:?}",
        logs.borrow()
    );
}

#[test]
fn hot_replay_replaces_a_live_component_and_preserves_its_module_signal() {
    struct Temp(std::path::PathBuf);
    impl Drop for Temp {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
    let root =
        Temp(std::env::temp_dir().join(format!("impasto-hmr-runtime-{}", std::process::id())));
    std::fs::create_dir_all(root.0.join("src")).expect("create app");
    std::fs::write(
        root.0.join("src/main.tsx"),
        r#"
        import { mount } from "impasto";
        import { Counter, change } from "./counter";
        mount(() => <Counter/>);
        globalThis.change = change;
    "#,
    )
    .expect("write entry");
    let component = |label: &str| {
        format!(
            r#"
        import {{ Text, signal }} from "impasto";
        const count = signal(0);
        export function change() {{ count.set(42); }}
        export function Counter() {{ return <Text>{label}{{count()}}</Text>; }}
    "#
        )
    };
    let file = root.0.join("src/counter.tsx");
    let link = || {
        impasto_javascript::bundler::bundle(impasto_javascript::bundler::BundleOptions {
            root: root.0.clone(),
            entry: root.0.join("src/main.tsx"),
            framework: std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../.."),
            hot: true,
            ..impasto_javascript::bundler::BundleOptions::default()
        })
        .expect("hot link")
    };
    std::fs::write(&file, component("old")).expect("write component");
    let before = link();
    let mut app = impasto_javascript::session::JsSession::open(
        &before.code,
        "main.js",
        impasto::ui::text::MonoShaper::default(),
        no_log(),
    )
    .expect("open hot session");
    app.metrics(&metrics());
    app.test_eval("change()").expect("persist a signal");
    assert!(
        texts(&pump_first(&mut app))
            .iter()
            .any(|text| text.contains("old42"))
    );
    std::fs::write(&file, component("new")).expect("rewrite component");
    let after = link();
    let delta = impasto_javascript::bundler::delta(&before.code, &after.code);
    let impasto_javascript::bundler::DeltaOutcome::Patch { code, .. } = delta else {
        panic!("{delta:?}")
    };
    assert!(app.apply_source_patch(&code).expect("patch live module"));
    let frame = app.frame(session::FrameTime::at(16.0));
    assert!(
        texts(&frame).iter().any(|text| text.contains("new42")),
        "{:?}",
        texts(&frame)
    );
}

#[test]
fn list_recycles_visible_cells_when_scrolling() {
    let source = tsx(r#"
        import { List, Text, mount, createScrollController } from "impasto";
        const ctrl = createScrollController();
        let created = 0;
        mount(() => <List style={{ height: 80, width: 160 }} items={Array.from({length: 1000}, (_, i) => i)}
            estimatedItemHeight={20} overscan={1} controller={ctrl} renderItem={item => {
                created++;
                return <Text style={{ height: 20 }}>Row {item()}</Text>;
            }}/>);
        globalThis.scroll = (y) => ctrl.scrollTo(0, y);
        globalThis.created = () => created;
    "#);
    let mut app = impasto_javascript::session::JsSession::open(
        &source,
        "list.js",
        impasto::ui::text::MonoShaper::default(),
        no_log(),
    )
    .expect("mount list");
    app.metrics(&metrics());
    let mut rows = Vec::new();
    for step in 0..6 {
        let frame = app.frame(session::FrameTime::at(f64::from(step) * 16.0));
        rows.extend(texts(&frame));
    }
    assert!(rows.iter().any(|row| row.starts_with("Row 0")), "{rows:?}");
    app.test_eval("globalThis.before = created(); scroll(5000);")
        .expect("scroll");
    rows.clear();
    for step in 6..14 {
        rows.extend(texts(
            &app.frame(session::FrameTime::at(f64::from(step) * 16.0)),
        ));
    }
    assert!(rows.iter().any(|row| row.starts_with("Row 25")), "{rows:?}");
    app.test_eval("if (created() > 32) throw Error('unbounded cell count: ' + created()); globalThis.afterJump = created(); scroll(0);")
        .expect("scroll back through the existing cell pool");
    for step in 14..22 {
        app.frame(session::FrameTime::at(f64::from(step) * 16.0));
    }
    app.test_eval(
        "if (created() !== afterJump) throw Error('cells were recreated when scrolling back');",
    )
    .expect("recycle cell instances");
    assert!(app.take_faults().is_empty());
}

#[test]
fn input_edits_publish_value_selection_and_ime() {
    let source = tsx(r#"
        import { Input, Text, View, mount, signal } from "impasto";
        const value = signal("hello");
        const input = signal(null);
        mount(() => <View><Input ref={input} value={value()} keyboardType="email" onChange={value.set}/>
            <Text>{value()}</Text></View>);
        globalThis.focusInput = () => input().focus();
        globalThis.copy = () => { input().setSelection(0, 5); input().copySelection(); };
    "#);
    let mut app = impasto_javascript::session::JsSession::open(
        &source,
        "input.js",
        impasto::ui::text::MonoShaper::default(),
        no_log(),
    )
    .expect("mount Input");
    app.metrics(&metrics());
    app.set_semantics_enabled(true);
    pump_first(&mut app);
    app.test_eval("focusInput()").expect("focus Input");
    let frame = app.frame(session::FrameTime::at(16.0));
    assert!(
        matches!(frame.ime, Some(session::ImeUpdate::Show(ref ime)) if ime.keyboard == session::KeyboardType::Email),
        "{:?}",
        frame.ime
    );
    app.input(session::InputEvent::Text("!".to_owned()));
    let frame = app.frame(session::FrameTime::at(32.0));
    assert!(
        texts(&frame).iter().any(|text| text == "hello!"),
        "{:?}, {:?}",
        texts(&frame),
        app.take_faults()
    );
    app.test_eval("copy()").expect("select and copy");
    assert_eq!(app.take_clipboard().as_deref(), Some("hello"));

    let field = app
        .semantics()
        .expect("Input semantics")
        .nodes
        .into_iter()
        .find(|node| node.role == impasto::ui::semantics::SemanticsRole::TextField)
        .expect("Input is exposed as a text field");
    assert_eq!(field.value.as_deref(), Some("hello!"));
    assert_eq!(field.selection, Some((0, 5)));
    app.semantics_action(impasto::ui::semantics::SemanticsAction::SetText {
        id: field.id,
        text: "中😀e".to_owned(),
    });
    app.frame(session::FrameTime::at(48.0));
    app.semantics_action(impasto::ui::semantics::SemanticsAction::SetSelection {
        id: field.id,
        start: 1,
        end: 3,
    });
    let frame = app.frame(session::FrameTime::at(64.0));
    let patch = frame
        .semantics
        .expect("selection change publishes semantics");
    assert!(patch.ops.iter().any(|operation| matches!(
        operation,
        impasto::ui::semantics::SemanticsOp::Upsert(node)
            if node.id == field.id && node.selection == Some((1, 3))
                && node.value.as_deref() == Some("中😀e")
    )));
}

#[test]
fn rich_paragraph_overlay_native_slot_and_external_image_share_a_frame() {
    let source = tsx(r#"
        import { View, Text, Overlay, PlatformView, Image, signal, mount } from "impasto";
        import { debug } from "impasto/debug";
        const anchor = signal(null);
        const overlay = signal(null);
        mount(() => <View>
            <Text>First <Text style={{ color: "red" }}>second</Text>
              <View style={{ width: 12, height: 10 }}/>
            </Text>
            <View ref={anchor} style={{ width: 30, height: 18 }} />
            <Overlay ref={overlay} anchor={anchor()} placement="bottom-start" style={{ width: 30, height: 18 }} />
            <PlatformView kind="webview" clipPath="M0 0H20V20H0Z" style={{ width: 20, height: 20 }} />
            <Image source="external:camera" style={{ width: 20, height: 20 }} />
        </View>);
        globalThis.check = () => {
            if (overlay().sceneRect().height !== 18) throw Error("overlay geometry");
            if (JSON.parse(debug.snapshot(40)).length === 0) throw Error("empty snapshot");
            debug.probe(1, 1);
            debug.setDebugOwned(anchor(), true);
        };
    "#);
    let mut app = impasto_javascript::session::JsSession::open(
        &source,
        "graphics.js",
        impasto::ui::text::MonoShaper::default(),
        no_log(),
    )
    .expect("mount graphics");
    app.metrics(&metrics());
    let frame = pump_first(&mut app);
    assert!(
        texts(&frame)
            .iter()
            .any(|text| text.contains("First second")),
        "{:?}",
        texts(&frame)
    );
    assert!(
        frame
            .platform_views
            .as_deref()
            .is_some_and(|views| views.iter().any(|view| view.kind.as_ref() == "webview"))
    );
    assert!(
        frame
            .images
            .as_ref()
            .is_some_and(|images| images.counts.contains_key("external:camera"))
    );
    app.test_eval("check()")
        .expect("inspect geometry and debug");
}

#[test]
fn native_error_boundary_handles_render_failures_but_interrupts_escape() {
    let source = tsx(r#"
        import { ErrorBoundary, Text, mount } from "impasto";
        function Broken() { throw Error("broken"); }
        mount(() => <ErrorBoundary fallback={(error) => <Text>{error.message}</Text>}><Broken/></ErrorBoundary>);
    "#);
    let mut app = open(
        &source,
        "boundary.js",
        impasto::ui::text::MonoShaper::default(),
        no_log(),
    )
    .expect("catch component error");
    app.metrics(&metrics());
    assert_eq!(texts(&pump_first(&mut *app)), ["broken"]);
    let runaway = tsx(r#"
        import { ErrorBoundary, Text, mount } from "impasto";
        function Runaway() { for (;;) {} }
        mount(() => <ErrorBoundary fallback={() => <Text>caught</Text>}><Runaway/></ErrorBoundary>);
    "#);
    let result = open(
        &runaway,
        "interrupt.js",
        impasto::ui::text::MonoShaper::default(),
        no_log(),
    );
    assert!(matches!(result, Err(Error::Script(message)) if message.contains("interrupted")));
}

#[test]
fn store_reconcile_selector_and_async_loading_work_in_tsx() {
    let source = tsx(r#"
        import {
            View, Text, Loading, ErrorBoundary,
            signal, computed, selector, store, reconcile, isPending, flush, mount,
        } from "impasto";

        const [state, setState] = store({
            items: [
                { id: 1, label: "One", count: 0 },
                { id: 2, label: "Two", count: 1 },
            ],
        });
        const selectedId = signal(1);
        const isSelected = selector(selectedId);

        let resolveUser;
        const userId = signal(1);
        const user = computed(() => {
            const id = userId();
            return new Promise((resolve) => {
                resolveUser = (name) => resolve({ id, name });
            });
        });

        mount(() => (
            <View>
                <ErrorBoundary fallback={(err) => <Text>{err.message}</Text>}>
                    <Loading fallback={<Text>loading-user</Text>}>
                        <Text>{`user:${user().name}:${isPending(() => user())}`}</Text>
                    </Loading>
                </ErrorBoundary>
                <Each of={state.items} key={(item) => item.id}>
                    {(item) => (
                        <Text>{`${item().label}:${item().count}:${isSelected(item().id) ? "*" : "-"}`}</Text>
                    )}
                </Each>
            </View>
        ));

        globalThis.resolveUser = (name) => resolveUser(name);
        globalThis.nextUser = () => flush(() => userId.set(2));
        globalThis.selectTwo = () => flush(() => selectedId.set(2));
        globalThis.bumpTwo = () => flush(() => setState("items", reconcile([
            { id: 1, label: "One", count: 0 },
            { id: 2, label: "Two", count: 9 },
        ])));
    "#);
    let mut app = impasto_javascript::session::JsSession::open(
        &source,
        "solid2-e2e.js",
        impasto::ui::text::MonoShaper::default(),
        no_log(),
    )
    .expect("open solid2 e2e app");
    app.metrics(&metrics());
    assert_eq!(
        texts(&pump_first(&mut app)),
        ["loading-user", "One:0:*", "Two:1:-"]
    );

    app.test_eval("resolveUser('Alice')")
        .expect("resolve user 1");
    assert_eq!(
        texts(&pump_first(&mut app)),
        ["user:Alice:false", "One:0:*", "Two:1:-"]
    );

    app.test_eval("selectTwo(); bumpTwo(); nextUser();")
        .expect("update selection, reconcile store, refresh async");
    assert_eq!(
        texts(&pump_first(&mut app)),
        ["user:Alice:true", "One:0:-", "Two:9:*"]
    );

    app.test_eval("resolveUser('Bob')").expect("resolve user 2");
    assert_eq!(
        texts(&pump_first(&mut app)),
        ["user:Bob:false", "One:0:-", "Two:9:*"]
    );
}

#[test]
fn collection_retires_a_detached_node_with_a_self_referencing_handler() {
    let source = tsx(r#"
        import { View, Text, flush, signal, mount } from "impasto";
        import { debug } from "impasto/debug";
        const show = signal(true);
        function Cycle() {
            let self;
            return <View ref={self} onClick={() => self.focus()}>
                <Text>cycle-row</Text>
            </View>;
        }
        mount(() => <View><If when={show()}><Cycle /></If></View>);
        globalThis.hide = () => flush(() => show.set(false));
        globalThis.cycleVisible = () => debug.snapshot().includes("cycle-row");
    "#);
    let mut app = impasto_javascript::session::JsSession::open(
        &source,
        "node-gc.js",
        impasto::ui::text::MonoShaper::default(),
        no_log(),
    )
    .expect("mount node");
    app.metrics(&metrics());
    assert_eq!(texts(&pump_first(&mut app)), ["cycle-row"]);
    app.test_eval("hide()").expect("detach");
    app.test_collect_garbage()
        .expect("collect the node and handler");
    app.test_eval("if(cycleVisible()) throw Error('retained node')")
        .expect("retire detached nodes");
}

#[test]
fn descriptor_merge_only_reads_getters_when_used() {
    let source = r#"
        import { merge } from "impasto:rt";
        let reads = 0;
        const source = { get value() { ++reads; return 42; } };
        const props = merge({ other: true }, source);
        if (reads !== 0 || props.value !== 42 || reads !== 1) throw Error("spread reads getters eagerly");
    "#;
    let app = open(
        source,
        "merge.js",
        impasto::ui::text::MonoShaper::default(),
        no_log(),
    );
    assert!(app.is_ok(), "{:?}", app.err());
}

#[test]
fn canvas_reads_signals_during_post_layout_paint() {
    let source = tsx(r#"
        import { Canvas, mount, signal } from "impasto";
        import { Path2D } from "impasto/canvas";
        const offset = signal(0);
        const path = new Path2D("M0 0H5V5H0Z");
        let draws = 0;
        mount(() => <Canvas style={{ width: 64, height: 40 }} draw={(ctx, size) => {
            if (size.width !== 64) throw Error("paint occurred before layout");
            ctx.translate(offset(), 0);
            ctx.fill(path);
            draws++;
        }}/>);
        globalThis.redraw = () => offset.set(12);
        globalThis.draws = () => draws;
    "#);
    let mut app = impasto_javascript::session::JsSession::open(
        &source,
        "paint.js",
        impasto::ui::text::MonoShaper::default(),
        no_log(),
    )
    .expect("mount Canvas");
    app.metrics(&metrics());
    let first = pump_first(&mut app);
    let mut saw_canvas = false;
    visit_commands(&first, &mut |command, _, _| {
        saw_canvas |= matches!(command, Command::Canvas { .. })
    });
    assert!(saw_canvas);
    app.test_eval("if (draws() !== 1) throw Error('first paint'); redraw()")
        .expect("invalidate paint");
    app.frame(session::FrameTime::at(16.0));
    app.test_eval("if (draws() !== 2) throw Error('signal did not repaint')")
        .expect("paint after update");
}

#[test]
fn canvas_reads_color_scheme_and_token_signals_during_paint() {
    let source = tsx(r##"
        import { Canvas, colorScheme, mount, setColorScheme, setTheme, token } from "impasto";
        import { Path2D } from "impasto/canvas";
        setTheme({ accent: { light: "#112233", dark: "#445566" } });
        const accent = token("accent");
        const path = new Path2D("M0 0H5V5H0Z");
        const seen = [];
        let blockedWrite = false;
        mount(() => <Canvas style={{ width: 64, height: 40 }} draw={(ctx) => {
            seen.push(`${colorScheme()}:${accent()}`);
            try {
                setColorScheme("light");
            } catch (_) {
                blockedWrite = true;
            }
            ctx.fill(path);
        }}/>);
        globalThis.setDark = () => setColorScheme("dark");
        globalThis.inspectState = () => ({ seen, blockedWrite });
    "##);
    let mut app = impasto_javascript::session::JsSession::open(
        &source,
        "canvas-theme.js",
        impasto::ui::text::MonoShaper::default(),
        no_log(),
    )
    .expect("mount Canvas");
    app.metrics(&metrics());
    let _ = pump_first(&mut app);
    app.test_eval(
        "(() => { const st = inspectState(); if (st.seen.length !== 1 || !st.seen[0].startsWith('light:#112233') || !st.blockedWrite) throw Error(JSON.stringify(st)); setDark(); })()",
    )
    .expect("initial canvas scheme + blocked mutation check");
    let _ = app.frame(session::FrameTime::at(16.0));
    app.test_eval(
        "(() => { const st = inspectState(); if (st.seen.length !== 2 || !st.seen[1].startsWith('dark:#445566')) throw Error(JSON.stringify(st)); })()",
    )
    .expect("canvas repainted after setColorScheme");
}

#[test]
fn path2d_pattern_and_offscreen_canvas_apis_work_in_js() {
    let source = tsx(r##"
        import { Canvas, mount } from "impasto";
        import { Path2D, createOffscreenCanvas } from "impasto/canvas";
        const p = new Path2D();
        p.moveTo(0, 0);
        p.lineTo(100, 0);
        p.lineTo(100, 100);
        const total = p.totalLength;
        const pt = p.pointAt(50);
        const trimmed = p.trim(0.25, 0.75);
        const trimmedLen = trimmed.totalLength;

        const off = createOffscreenCanvas(16, 16);
        const octx = off.getContext("2d");
        octx.fillStyle = "#00ff00";
        octx.fillRect(0, 0, 16, 16);
        off.commit();

        mount(() => <Canvas style={{ width: 64, height: 64 }} draw={(ctx) => {
            const pat = ctx.createPattern(off, "repeat");
            pat.setTransform(1, 0, 0, 1, 2, 2);
            ctx.fillStyle = pat;
            ctx.fillRect(0, 0, 64, 64);
            ctx.drawImage(off, 0, 0);
        }}/>);

        globalThis.checkMetrics = () => ({ total, pt, trimmedLen, offId: off.id, offW: off.width, offH: off.height });
        globalThis.disposeOff = () => off.dispose();
    "##);
    let mut app = impasto_javascript::session::JsSession::open(
        &source,
        "b4-b5.js",
        impasto::ui::text::MonoShaper::default(),
        no_log(),
    )
    .expect("mount B4/B5 JS test");
    app.metrics(&metrics());
    let tree = pump_first(&mut app);

    app.test_eval(
        "(() => { const m = checkMetrics(); if (Math.abs(m.total - 200) > 0.1 || Math.abs(m.pt.x - 50) > 0.1 || Math.abs(m.trimmedLen - 100) > 0.5 || !m.offId.startsWith('impasto-offscreen://') || m.offW !== 16 || m.offH !== 16) throw Error(JSON.stringify(m)); })()",
    )
    .expect("Path2D & OffscreenCanvas getters");

    assert_eq!(
        tree.layers
            .as_ref()
            .expect("layers")
            .offscreen_canvases
            .len(),
        1
    );
    let mut saw_pattern = false;
    let mut saw_draw_image = false;
    visit_commands(&tree, &mut |command, _, _| {
        if let Command::Canvas { list, .. } = command {
            for op in list.ops() {
                if let impasto::ui::scene::CanvasOp::Fill { paint, .. } = op
                    && matches!(paint.brush, impasto::ui::scene::CanvasBrush::Pattern { .. })
                {
                    saw_pattern = true;
                }
                if let impasto::ui::scene::CanvasOp::Image(img) = op
                    && img
                        .source
                        .starts_with(impasto::ui::scene::image::OFFSCREEN_TEXTURE_PREFIX)
                {
                    saw_draw_image = true;
                }
            }
        }
    });
    assert!(saw_pattern, "CanvasBrush::Pattern should be recorded");
    assert!(
        saw_draw_image,
        "OffscreenCanvas drawImage should be recorded"
    );

    app.test_eval("disposeOff()").expect("disposeOff");
    let after = app.frame(session::FrameTime::at(16.0));
    assert!(
        after
            .layers
            .as_ref()
            .expect("layers")
            .offscreen_canvases
            .is_empty()
    );
}

#[test]
fn offscreen_commit_during_canvas_draw_does_not_request_extra_frame() {
    let source = tsx(r##"
        import { Canvas, signal, mount } from "impasto";
        import { createOffscreenCanvas } from "impasto/canvas";
        const tick = signal(0);
        let off = null;
        mount(() => <Canvas style={{ width: 64, height: 64 }} draw={(ctx) => {
            const n = tick();
            if (!off) off = createOffscreenCanvas(16, 16);
            const octx = off.getContext("2d");
            octx.fillStyle = n % 2 === 0 ? "#00ff00" : "#ff0000";
            octx.fillRect(0, 0, 16, 16);
            off.commit();
            ctx.drawImage(off, 0, 0, 64, 64);
        }}/>);
        globalThis.bump = () => tick.set(tick() + 1);
        globalThis.commitOutside = () => {
            const octx = off.getContext("2d");
            octx.fillStyle = "#0000ff";
            octx.fillRect(0, 0, 16, 16);
            off.commit();
        };
    "##);
    let mut app = impasto_javascript::session::JsSession::open(
        &source,
        "offscreen-no-extra-frame.js",
        impasto::ui::text::MonoShaper::default(),
        no_log(),
    )
    .expect("mount offscreen test");
    app.metrics(&metrics());
    let first = pump_first(&mut app);
    assert_eq!(
        first
            .layers
            .as_ref()
            .expect("layers")
            .offscreen_canvases
            .len(),
        1
    );
    assert!(
        !first.again,
        "offscreen.commit() inside Canvas.draw should be consumed by the same frame"
    );

    app.test_eval("bump()").expect("bump");
    let second = app.frame(session::FrameTime::at(16.0));
    assert!(second.layers.is_some());
    assert!(
        !second.again,
        "subsequent offscreen.commit() inside Canvas.draw must not schedule a redundant empty frame"
    );

    app.test_eval("commitOutside()").expect("commitOutside");
    assert!(
        app.wants_frame(),
        "offscreen.commit() outside Canvas.draw must still request a frame"
    );
}

#[test]
fn one_selection_scope_copies_text_from_multiple_nodes() {
    let source = tsx(r#"
        import { View, Text, signal, mount } from "impasto";
        const selection = signal(null);
        mount(() => <View selectionArea ref={selection}><Text selectable>first</Text><Text selectable>second</Text></View>);
        globalThis.copy = () => { selection().selectAll(); selection().copySelection(); };
        globalThis.clear = () => { selection().clearSelection(); selection().copySelection(); };
    "#);
    let mut app = impasto_javascript::session::JsSession::open(
        &source,
        "selection.js",
        impasto::ui::text::MonoShaper::default(),
        no_log(),
    )
    .expect("mount selection");
    app.metrics(&metrics());
    pump_first(&mut app);
    app.test_eval("copy()").expect("copy group selection");
    assert_eq!(app.take_clipboard().as_deref(), Some("first\nsecond"));
    app.test_eval("clear()").expect("clear group selection");
    assert_eq!(app.take_clipboard(), None);
}

#[test]
fn each_shrink_compact_and_regrow_stays_stable() {
    let source = tsx(r#"
        import { Text, View, mount, signal } from "impasto";
        const rows = signal(Array.from({ length: 20 }, (_, i) => i));
        mount(() => <View><Each of={rows()}>{item => <Text>{item()}</Text>}</Each></View>);
        globalThis.setRows = next => rows.set(next);
    "#);
    let mut app = impasto_javascript::session::JsSession::open(
        &source,
        "each-compact.js",
        impasto::ui::text::MonoShaper::default(),
        no_log(),
    )
    .expect("mount Each");
    app.metrics(&metrics());
    let first = pump_first(&mut app);
    assert!(texts(&first).iter().any(|text| text == "19"));
    app.test_eval("setRows([100, 101])").expect("shrink rows");
    let shrunk = app.frame(session::FrameTime::at(32.0));
    assert_eq!(texts(&shrunk), vec!["100", "101"]);
    app.memory_pressure();
    app.test_collect_garbage().expect("compact arenas");
    app.test_eval("setRows([200, 201, 202, 203, 204, 205, 206, 207, 208, 209])")
        .expect("regrow rows");
    let grown = app.frame(session::FrameTime::at(48.0));
    let rendered = texts(&grown);
    assert!(rendered.iter().any(|text| text == "200"), "{rendered:?}");
    assert!(rendered.iter().any(|text| text == "209"), "{rendered:?}");
    assert!(app.take_faults().is_empty());
}

#[test]
fn list_updates_same_key_payloads_and_toggles_empty_reactively() {
    let source = tsx(r#"
        import { List, Text, mount, signal } from "impasto";
        const items = signal([{ id: "a", label: "Alpha" }]);
        mount(() => <List
            style={{ width: 200, height: 120 }}
            items={items()}
            key={item => item.id}
            estimatedItemHeight={24}
            empty={<Text>Empty list</Text>}
            renderItem={item => <Text style={{ height: 24 }}>{item().label}</Text>}
        />);
        globalThis.setItems = next => items.set(next);
    "#);
    let mut app = impasto_javascript::session::JsSession::open(
        &source,
        "list-reactive.js",
        impasto::ui::text::MonoShaper::default(),
        no_log(),
    )
    .expect("mount List");
    app.metrics(&metrics());
    let mut time = 0.0;
    fn pump(
        app: &mut impasto_javascript::session::JsSession,
        time: &mut f64,
        steps: usize,
    ) -> session::FrameOutput {
        let mut last = None;
        for _ in 0..steps {
            let frame = app.frame(session::FrameTime::at(*time));
            *time += 16.0;
            if frame.layers.is_some() {
                last = Some(frame);
            }
        }
        last.expect("rendered frame")
    }
    let rendered = texts(&pump(&mut app, &mut time, 8));
    assert!(rendered.iter().any(|t| t == "Alpha"), "{rendered:?}");
    assert!(!rendered.iter().any(|t| t == "Empty list"), "{rendered:?}");

    app.test_eval("setItems([{ id: 'a', label: 'Omega' }])")
        .expect("replace same-key item");
    let rendered = texts(&pump(&mut app, &mut time, 6));
    assert!(rendered.iter().any(|t| t == "Omega"), "{rendered:?}");
    assert!(!rendered.iter().any(|t| t == "Alpha"), "{rendered:?}");

    app.test_eval("setItems([])").expect("clear list items");
    let rendered = texts(&pump(&mut app, &mut time, 6));
    assert!(rendered.iter().any(|t| t == "Empty list"), "{rendered:?}");
    assert!(!rendered.iter().any(|t| t == "Omega"), "{rendered:?}");

    app.test_eval("setItems([{ id: 'b', label: 'Beta' }])")
        .expect("repopulate list items");
    let rendered = texts(&pump(&mut app, &mut time, 6));
    assert!(rendered.iter().any(|t| t == "Beta"), "{rendered:?}");
    assert!(!rendered.iter().any(|t| t == "Empty list"), "{rendered:?}");
    assert!(app.take_faults().is_empty());
}

#[test]
fn input_keeps_text_handler_when_clearing_one_shared_listener() {
    let source = tsx(r#"
        import { Input, Text, View, mount, signal } from "impasto";
        const val = signal("");
        const onChangeOn = signal(true);
        const onSel = signal(() => {});
        const input = signal(null);
        mount(() => <View>
            <Input
                ref={input}
                value={val()}
                onChange={onChangeOn() ? v => val.set(v) : undefined}
                onSelectionChange={onSel()}
            />
            <Text>out:{val()}</Text>
        </View>);
        globalThis.focusInput = () => input().focus();
        globalThis.clearSel = () => onSel.set(undefined);
        globalThis.clearChange = () => onChangeOn.set(false);
    "#);
    let mut app = impasto_javascript::session::JsSession::open(
        &source,
        "input-shared.js",
        impasto::ui::text::MonoShaper::default(),
        no_log(),
    )
    .expect("mount Input");
    app.metrics(&metrics());
    pump_first(&mut app);
    app.test_eval("focusInput()").expect("focus input");
    app.frame(session::FrameTime::at(16.0));
    app.test_eval("clearSel()")
        .expect("clear onSelectionChange");
    app.frame(session::FrameTime::at(32.0));
    app.input(session::InputEvent::Text("a".to_owned()));
    let frame = app.frame(session::FrameTime::at(48.0));
    assert!(
        texts(&frame).iter().any(|t| t == "out:a"),
        "{:?}",
        texts(&frame)
    );
    app.test_eval("clearChange()").expect("clear onChange");
    app.frame(session::FrameTime::at(64.0));
    app.input(session::InputEvent::Text("b".to_owned()));
    let frame = app.frame(session::FrameTime::at(80.0));
    assert!(
        texts(&frame).iter().any(|t| t == "out:a"),
        "{:?}",
        texts(&frame)
    );
}

#[test]
fn cleanup_runs_sync_native_module_before_runtime_shutdown() {
    let pings = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let module = Module {
        name: "ShutdownProbe",
        specifier: "@impasto/shutdown-probe",
        exports: Default::default(),
        methods: vec![Method::sync("ping", {
            let pings = std::sync::Arc::clone(&pings);
            move |_| {
                pings.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                Ok(PluginValue::Bool(true))
            }
        })],
    };
    let config = ModuleConfig {
        registry: std::sync::Arc::new(ModuleRegistry::new(vec![module])),
        ..ModuleConfig::disconnected()
    };
    let source = tsx(r#"
        import { Text, cleanup, mount } from "impasto";
        import { ping } from "@impasto/shutdown-probe";
        mount(() => {
            cleanup(() => { ping(); });
            return <Text>alive</Text>;
        });
    "#);
    let mut app = impasto_javascript::session::JsSession::open_with(
        &source,
        "shutdown-cleanup.js",
        impasto::ui::text::MonoShaper::default(),
        no_log(),
        config,
    )
    .expect("mount session");
    app.metrics(&metrics());
    pump_first(&mut app);
    assert_eq!(pings.load(std::sync::atomic::Ordering::SeqCst), 0);
    drop(app);
    assert_eq!(pings.load(std::sync::atomic::Ordering::SeqCst), 1);
}

#[test]
fn register_top_layer_function_disposer_stops_reactive_work() {
    let source = tsx(r#"
        import { Text, cleanup, mount, registerTopLayer, signal } from "impasto";
        let ticks = 0;
        let cleanups = 0;
        let stopTop = () => {};
        mount(() => {
            stopTop = registerTopLayer(() => {
                const count = signal(0);
                const id = setInterval(() => {
                    ticks++;
                    count.update(n => n + 1);
                }, 10);
                cleanup(() => {
                    cleanups++;
                    clearInterval(id);
                });
                return <Text>layer:{count()}</Text>;
            });
            return <Text>base</Text>;
        });
        globalThis.state = () => ({ ticks, cleanups });
        globalThis.disposeTop = () => stopTop();
    "#);
    let mut app = impasto_javascript::session::JsSession::open(
        &source,
        "top-layer.js",
        impasto::ui::text::MonoShaper::default(),
        no_log(),
    )
    .expect("mount top layer");
    app.metrics(&metrics());
    let first = pump_first(&mut app);
    let rendered = texts(&first);
    assert!(rendered.iter().any(|t| t == "base"), "{rendered:?}");
    assert!(
        rendered.iter().any(|t| t.starts_with("layer:")),
        "{rendered:?}"
    );
    app.frame(session::FrameTime::at(25.0));
    app.test_eval("if (state().ticks < 1 || state().cleanups !== 0) throw Error(JSON.stringify(state())); disposeTop(); disposeTop();")
        .expect("dispose top layer idempotently");
    let after = app.frame(session::FrameTime::at(40.0));
    let rendered = texts(&after);
    assert!(rendered.iter().any(|t| t == "base"), "{rendered:?}");
    assert!(
        !rendered.iter().any(|t| t.starts_with("layer:")),
        "{rendered:?}"
    );
    app.frame(session::FrameTime::at(80.0));
    app.test_eval("const s = state(); globalThis.ticksAtStop ??= s.ticks; if (s.cleanups !== 1) throw Error('cleanup count: ' + s.cleanups);")
        .expect("cleanup ran once");
    app.frame(session::FrameTime::at(120.0));
    app.test_eval(
        "if (state().ticks !== ticksAtStop) throw Error('timer kept firing after dispose');",
    )
    .expect("timer stopped on dispose");
    assert!(app.take_faults().is_empty());
}

#[test]
fn nested_text_inherits_and_overrides_tailwind_classes() {
    let source = tsx(r#"
        import { Text, View, mount, signal } from "impasto";
        const under = signal(true);
        const word = signal("inh");
        mount(() => <View>
            <Text class="text-[#112233]">
                <Text class="font-bold">{word()}</Text>
                <Text class="font-bold text-[#445566]" classList={{ underline: under() }}>bold</Text>
            </Text>
        </View>);
        globalThis.setUnder = value => { under.set(value); word.set("changed"); };
    "#);
    let mut app = impasto_javascript::session::JsSession::open(
        &source,
        "nested-text-class.js",
        impasto::ui::text::MonoShaper::default(),
        no_log(),
    )
    .expect("mount nested Text");
    app.metrics(&metrics());
    pump_first(&mut app);
    let spans = app.test_text_spans();
    assert_eq!(spans.len(), 2, "{spans:?}");
    assert_eq!(spans[0].utf8, "inh");
    assert_eq!(spans[0].weight, 700);
    assert_eq!(spans[0].color, [0x11, 0x22, 0x33, 0xff]);
    assert!(!spans[0].underline);
    assert_eq!(spans[1].utf8, "bold");
    assert_eq!(spans[1].weight, 700);
    assert_eq!(spans[1].color, [0x44, 0x55, 0x66, 0xff]);
    assert!(spans[1].underline);

    app.test_eval("setUnder(false)").expect("toggle classList");
    app.frame(session::FrameTime::at(32.0));
    let spans = app.test_text_spans();
    assert_eq!(spans.len(), 2, "{spans:?}");
    assert!(!spans[1].underline, "{spans:?}");
    assert_eq!(spans[0].utf8, "changed");
    assert_eq!(spans[0].color, [0x11, 0x22, 0x33, 0xff]);
    assert!(app.take_faults().is_empty());
}

#[test]
fn mount_root_fills_viewport_for_percentage_children() {
    let source = tsx(r##"
        import { View, mount } from "impasto";
        let boxEl;
        mount(() => (
            <View
                ref={el => { boxEl = el; }}
                style={{ width: "100%", height: "100%", backgroundColor: "#ffffff" }}
            >
                <View style={{ position: "absolute", left: 10, top: 10, width: 20, height: 20 }} />
            </View>
        ));
        globalThis.checkRect = () => {
            const r = boxEl.rect();
            if (!r || r.width !== 400 || r.height !== 800 || "w" in r || "h" in r) {
                throw Error("unexpected rect: " + JSON.stringify(r));
            }
        };
    "##);
    let mut app = impasto_javascript::session::JsSession::open(
        &source,
        "mount-root-fill.js",
        impasto::ui::text::MonoShaper::default(),
        no_log(),
    )
    .expect("mount root fill");
    app.metrics(&Metrics::new(400.0, 800.0, 1.0));
    pump_first(&mut app);
    app.test_eval("checkRect()")
        .expect("root child fills viewport");
    assert!(app.take_faults().is_empty());
}

#[test]
fn canvas_spread_keeps_picture_across_unrelated_style_updates() {
    let source = tsx(r##"
        import { Canvas, mount, signal } from "impasto";
        const pad = signal(4);
        const draw = (ctx, { width, height }) => {
            ctx.fillStyle = "#336699";
            ctx.fillRect(0, 0, width, height);
        };
        const props = () => ({
            draw,
            style: { width: 120, height: 80, marginLeft: pad() },
        });
        mount(() => <Canvas {...props()} />);
        globalThis.setPad = v => pad.set(v);
    "##);
    let mut app = impasto_javascript::session::JsSession::open(
        &source,
        "canvas-spread.js",
        impasto::ui::text::MonoShaper::default(),
        no_log(),
    )
    .expect("mount canvas spread");
    app.metrics(&metrics());
    let first = pump_first(&mut app);
    let count_canvas = |frame: &session::FrameOutput| {
        let mut count = 0usize;
        visit_commands(frame, &mut |command, _, _| {
            if matches!(command, Command::Canvas { .. }) {
                count += 1;
            }
        });
        count
    };
    let initial_cmds = count_canvas(&first);
    assert!(initial_cmds > 0, "expected initial canvas draw commands");

    app.test_eval("setPad(12)").expect("update style in spread");
    let next = app.frame(session::FrameTime::at(32.0));
    let next_cmds = count_canvas(&next);
    assert!(
        next_cmds > 0,
        "canvas picture must survive unrelated spread update"
    );
    assert!(app.take_faults().is_empty());
}

#[test]
fn idle_gc_needed_tracks_structural_mutations_not_text_updates() {
    let source = tsx(r##"
        import { Text, View, mount, signal } from "impasto";
        const count = signal(0);
        const show = signal(false);
        mount(() => (
            <View>
                <Text>{`count ${count()}`}</Text>
                <If when={show()}>
                    <View />
                </If>
            </View>
        ));
        globalThis.inc = () => count.set(count() + 1);
        globalThis.setShow = value => show.set(value);
    "##);
    let mut app = impasto_javascript::session::JsSession::open(
        &source,
        "idle-gc-dirty.js",
        impasto::ui::text::MonoShaper::default(),
        no_log(),
    )
    .expect("mount idle gc test");
    app.metrics(&metrics());
    pump_first(&mut app);
    assert!(
        app.idle_gc_needed(),
        "initial mount should mark structural change"
    );

    app.run_idle_gc();
    assert!(!app.idle_gc_needed(), "run_idle_gc should clear dirty flag");

    app.test_eval("inc()").expect("update text signal");
    app.frame(session::FrameTime::at(32.0));
    assert!(
        !app.idle_gc_needed(),
        "plain text signal update must not re-arm idle GC"
    );

    app.test_eval("setShow(true)").expect("mount dynamic child");
    app.frame(session::FrameTime::at(48.0));
    assert!(
        app.idle_gc_needed(),
        "mounting a dynamic child must mark idle GC needed"
    );
    app.run_idle_gc();
    assert!(!app.idle_gc_needed());

    app.test_eval("setShow(false)")
        .expect("unmount dynamic child");
    app.frame(session::FrameTime::at(64.0));
    assert!(
        app.idle_gc_needed(),
        "unmounting a dynamic child must mark idle GC needed"
    );
    app.run_idle_gc();
    assert!(!app.idle_gc_needed());
    assert!(app.take_faults().is_empty());
}

#[test]
fn motion_clamp_and_diff_clamp_reject_invalid_bounds_in_js() {
    let source = tsx(r#"
        import { mount, View } from "impasto";
        import { motionValue, diffClamp } from "impasto/motion";
        const mv = motionValue(10);
        const checkRangeError = (fn) => {
            try { fn(); return false; } catch (e) { return e instanceof RangeError; }
        };
        globalThis.boundsResults = {
            clampReversed: checkRangeError(() => mv.clamp(100, 0)),
            clampNaN: checkRangeError(() => mv.clamp(NaN, 10)),
            diffReversed: checkRangeError(() => diffClamp(mv, 100, 0)),
            diffNaN: checkRangeError(() => diffClamp(mv, 0, NaN)),
        };
        mount(() => <View />);
    "#);
    let mut app = impasto_javascript::session::JsSession::open(
        &source,
        "motion-bounds.js",
        impasto::ui::text::MonoShaper::default(),
        no_log(),
    )
    .expect("open session");
    app.metrics(&metrics());
    pump_first(&mut app);
    assert_eq!(app.take_script_error(), None);
    app.test_eval(
        r#"if (JSON.stringify(boundsResults) !== '{"clampReversed":true,"clampNaN":true,"diffReversed":true,"diffNaN":true}') throw new Error(JSON.stringify(boundsResults));"#,
    )
    .expect("boundsResults must all throw RangeError");
}

#[test]
fn each_publishes_new_children_even_when_removed_row_cleanup_throws() {
    let source = tsx(r#"
        import { Text, View, signal, cleanup, mount } from "impasto";
        const items = signal([{ id: 1, label: "first" }]);
        globalThis.replaceItems = () => items.set([{ id: 2, label: "second" }]);
        mount(() => (
            <View>
                <Each of={items()} key={(item) => item.id}>
                    {(item) => {
                        cleanup(() => {
                            if (item().id === 1) throw new Error("cleanup boom");
                        });
                        return <Text>{item().label}</Text>;
                    }}
                </Each>
            </View>
        ));
    "#);
    let mut app = impasto_javascript::session::JsSession::open(
        &source,
        "each-cleanup-throw.js",
        impasto::ui::text::MonoShaper::default(),
        no_log(),
    )
    .expect("open session");
    app.metrics(&metrics());
    pump_first(&mut app);
    app.test_eval("replaceItems()").expect("replace items");
    app.frame(session::FrameTime::at(16.0));
    let texts = app
        .semantics()
        .expect("semantics update")
        .nodes
        .into_iter()
        .map(|node| node.label)
        .collect::<Vec<_>>();
    assert!(
        texts.contains(&"second".to_owned()),
        "expected new item to be published: {texts:?}"
    );
    assert!(
        !texts.contains(&"first".to_owned()),
        "removed item must not remain as a zombie node: {texts:?}"
    );
    let faults = app.take_faults();
    assert!(
        faults.iter().any(|f| f.message.contains("cleanup boom")),
        "expected cleanup error to be recorded as a fault: {faults:?}"
    );
}

#[test]
fn vector_draws_in_canvas_without_importing_canvas_module() {
    let source = tsx(r##"
        import { Canvas, mount } from "impasto";
        import { vector } from "impasto:rt";
        const icon = vector(24, 24, [
            ["M0 0L12 0L12 12Z", [["#0197e3"], 1, 0], null, [1, 0, 0, 1, 2, 3], false],
        ]);
        const stroke = vector(24, 24, ["M2 2L9 9", "M18 6L21 9"], [["currentColor"], 1, 1.5, 1, 0, 4, null, 0], true);
        let draws = 0;
        mount(() => <Canvas style={{ width: 24, height: 24 }} draw={(ctx) => {
            icon.draw(ctx, { color: [255, 0, 0, 255] });
            stroke.draw(ctx, { color: "red", opacity: 0.5 });
            draws++;
        }}/>);
        globalThis.drawCount = () => draws;
    "##);
    let mut app = impasto_javascript::session::JsSession::open(
        &source,
        "vector-no-canvas-import.js",
        impasto::ui::text::MonoShaper::default(),
        no_log(),
    )
    .expect("mount vector canvas");
    app.metrics(&metrics());
    let first = pump_first(&mut app);
    let faults = app.take_faults();
    assert!(faults.is_empty(), "unexpected faults: {faults:?}");
    let mut saw_icon_fill = false;
    let mut saw_stroke_op = false;
    visit_commands(&first, &mut |command, _, _| {
        if let Command::Canvas { list, .. } = command {
            for op in list.ops() {
                if let impasto::ui::scene::CanvasOp::Fill { paint, .. }
                | impasto::ui::scene::CanvasOp::Vector { paint, .. } = op
                    && paint.brush == impasto::ui::scene::CanvasBrush::Color([255, 0, 0, 255])
                {
                    if paint.alpha == 255 {
                        saw_icon_fill = true;
                    } else if paint.alpha > 0 {
                        saw_stroke_op = true;
                    }
                }
            }
        }
    });
    assert!(
        saw_icon_fill && saw_stroke_op,
        "expected fill and translucent stroke ops from VectorAsset.draw (fill={saw_icon_fill}, stroke={saw_stroke_op})"
    );
    app.test_eval("if (drawCount() <= 0) throw new Error('expected drawCount > 0');")
        .expect("verify drawCount > 0");
}

#[test]
fn vector_created_before_canvas_import_shares_path_and_offscreen_interop() {
    let source = tsx(r##"
        import { Canvas, mount } from "impasto";
        import { vector } from "impasto:rt";
        const icon = vector(24, 24, [
            ["M0 0L12 0L12 12Z", [["#0197e3"], 1, 0], null, null, false],
        ]);
        const stroke = vector(24, 24, ["M2 2L9 9"], [["currentColor"], 1, 1, 0, 0, 4, null, 0], true);
        let canvasNode = null;
        let draws = 0;
        let canvasApi = null;
        let off = null;
        mount(() => <Canvas ref={(node) => { canvasNode = node; }} style={{ width: 24, height: 24 }} draw={(ctx) => {
            icon.draw(ctx, { color: [0, 128, 255, 255] });
            stroke.draw(ctx, { color: "#ff0000" });
            if (canvasApi) {
                const { Path2D, createOffscreenCanvas } = canvasApi;
                const extra = new Path2D("M1 1L5 1L5 5Z");
                if (!(extra instanceof Path2D)) throw new Error("Path2D identity mismatch");
                ctx.fill(extra);
                off = createOffscreenCanvas(16, 16);
                const octx = off.getContext("2d");
                icon.draw(octx, { color: [0, 255, 0, 255] });
                octx.stroke(extra);
                off.commit();
                ctx.drawImage(off, 0, 0, 24, 24);
            }
            draws++;
        }}/>);
        globalThis.drawCount = () => draws;
        globalThis.loadAndRedraw = async () => {
            canvasApi = await import("impasto/canvas");
            canvasApi.invalidateCanvas(canvasNode);
        };
    "##);
    let mut app = impasto_javascript::session::JsSession::open(
        &source,
        "vector-canvas-interop.js",
        impasto::ui::text::MonoShaper::default(),
        no_log(),
    )
    .expect("mount vector interop");
    app.metrics(&metrics());
    pump_first(&mut app);
    assert!(app.take_faults().is_empty());

    // Keep a second independent session alive simultaneously to verify per-context isolation.
    let mut peer = impasto_javascript::session::JsSession::open(
        &source,
        "vector-canvas-interop-peer.js",
        impasto::ui::text::MonoShaper::default(),
        no_log(),
    )
    .expect("mount peer vector interop");
    peer.metrics(&metrics());
    pump_first(&mut peer);
    assert!(peer.take_faults().is_empty());
    drop(peer);

    app.test_eval("loadAndRedraw()")
        .expect("load impasto/canvas and invalidate");
    let after = app.frame(session::FrameTime::at(16.0));
    let faults = app.take_faults();
    assert!(
        faults.is_empty(),
        "unexpected faults after dynamic import: {faults:?}"
    );
    let mut saw_icon = false;
    let mut saw_stroke = false;
    let mut saw_extra = false;
    let mut saw_image = false;
    visit_commands(&after, &mut |command, _, _| {
        if let Command::Canvas { list, .. } = command {
            for op in list.ops() {
                match op {
                    impasto::ui::scene::CanvasOp::Fill { paint, .. }
                    | impasto::ui::scene::CanvasOp::Vector { paint, .. } => match paint.brush {
                        impasto::ui::scene::CanvasBrush::Color([0, 128, 255, 255]) => {
                            saw_icon = true;
                        }
                        impasto::ui::scene::CanvasBrush::Color([255, 0, 0, 255]) => {
                            saw_stroke = true;
                        }
                        impasto::ui::scene::CanvasBrush::Color([0, 0, 0, 255]) => {
                            saw_extra = true;
                        }
                        _ => {}
                    },
                    impasto::ui::scene::CanvasOp::Image(img)
                        if img
                            .source
                            .starts_with(impasto::ui::scene::image::OFFSCREEN_TEXTURE_PREFIX) =>
                    {
                        saw_image = true;
                    }
                    _ => {}
                }
            }
        }
    });
    assert!(
        saw_icon,
        "expected icon fill/vector op after dynamic import"
    );
    assert!(saw_stroke, "expected vector stroke op after dynamic import");
    assert!(saw_extra, "expected Path2D fill op after dynamic import");
    assert!(
        saw_image,
        "expected offscreen CanvasOp::Image after dynamic import"
    );
    let offscreens = &after.layers.as_ref().expect("layers").offscreen_canvases;
    assert_eq!(offscreens.len(), 1);
    let mut off_icon = false;
    let mut off_stroke = false;
    for op in &offscreens[0].body.ops {
        if let impasto::ui::scene::CanvasOp::Fill { paint, .. }
        | impasto::ui::scene::CanvasOp::Vector { paint, .. } = op
        {
            match paint.brush {
                impasto::ui::scene::CanvasBrush::Color([0, 255, 0, 255]) => off_icon = true,
                impasto::ui::scene::CanvasBrush::Color([0, 0, 0, 255]) => off_stroke = true,
                _ => {}
            }
        }
    }
    assert!(
        off_icon && off_stroke,
        "expected icon and Path2D ops on offscreen context (icon={off_icon}, stroke={off_stroke})"
    );
    app.test_eval(
        "if (drawCount() !== 2) throw new Error('expected drawCount === 2, got ' + drawCount());",
    )
    .expect("verify drawCount === 2");
}
