use super::*;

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
            controller={ctrl}
            renderItem={item => <Text ref={node => effect(() => { nodes.set(item(), node); })} style={{ height: 20 }}>{"C" + item()}</Text>}
        />);
        globalThis.checkInitial = () => {
            const r0 = nodes.get(0)?.sceneRect();
            const r1 = nodes.get(1)?.sceneRect();
            const r2 = nodes.get(2)?.sceneRect();
            if (!r0 || !r1 || !r2) throw Error("missing initial multi-column cells");
            if (Math.abs(r0.y - r1.y) > 0.1) throw Error("row 0 cells differ in y: " + r0.y + " vs " + r1.y);
            if (Math.abs(r1.x - (r0.x + r0.width + 10)) > 0.5)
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
            if (Math.abs(r11.x - (r10.x + r10.width + 10)) > 0.5)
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
            controller={ctrl}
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
            controller={ctrl}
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
            controller={ctrl}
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
        import { Canvas, ShaderEffect, View, flush, mount, signal } from "impasto";
        import { registerShaderProgram } from "impasto/canvas";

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
                const list = <List controller={controller} items={[1, 2, 3]}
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
