use super::*;

#[test]
fn list_defaults_to_ios_rubber_band_bounce_at_both_edges() {
    use impasto::ui::input::ScrollPhase as WheelPhase;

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
fn scroll_phase_lifecycle_controller_prop_and_compositor_eligibility() {
    let mut app = launch(
        r#"
        import { Scroll, View, createScrollController, mount } from "impasto";
        const unbound = createScrollController();
        const ctrl = createScrollController();
        const propPhases = [];
        const ctrlPhases = [];
        const ctrlInfos = [];

        if (unbound.phase() !== "idle") {
            throw Error("unbound controller phase must be idle, got " + unbound.phase());
        }

        ctrl.onPhaseChange((phase, info) => {
            ctrlPhases.push(phase);
            ctrlInfos.push({ phase, vx: info.vx, vy: info.vy });
        });

        mount(() => (
            <View style={{ width: 200, height: 150 }}>
                <Scroll
                    scrollController={ctrl}
                    physics={{ overscroll: "rubber", accept: "always" }}
                    onScrollPhaseChange={(phase, info) => {
                        propPhases.push({ phase, vx: info.vx, vy: info.vy });
                    }}
                    style={{ width: 200, height: 120 }}
                >
                    <View style={{ width: 200, height: 900 }} />
                </Scroll>
            </View>
        ));

        globalThis.phaseState = () => ({
            phase: ctrl.phase(),
            propPhases: propPhases.slice(),
            ctrlPhases: ctrlPhases.slice(),
            ctrlInfos: ctrlInfos.slice(),
        });
        "#,
    );
    pump_first(&mut app);

    // 1. Pull down past y=0 into rubber-band overscroll -> release into settling -> settle to idle.
    app.pointer(PointerEvent::new(Phase::Down, 50.0, 20.0, 20.0));
    app.pointer(PointerEvent::new(Phase::Move, 50.0, 40.0, 36.0));
    app.pointer(PointerEvent::new(Phase::Move, 50.0, 95.0, 52.0));
    app.frame(FrameTime::at(68.0));
    app.test_eval(
        r#"(() => {
        const s = phaseState();
        if (s.phase !== "dragging") throw Error("expected dragging, got " + JSON.stringify(s));
        })()"#,
    )
    .expect("phase is dragging during pull");

    app.pointer(PointerEvent::new(Phase::Up, 50.0, 95.0, 84.0));
    let out = app.frame(FrameTime::at(100.0));
    let layers = out.layers.expect("rebound frame layers");
    assert!(
        !layers.tracks.is_empty(),
        "rubber-band rebound must publish an active compositor track"
    );
    assert_eq!(
        app.compositor_eligibility(&layers.tracks),
        Ok(()),
        "onPhaseChange and onScrollPhaseChange must NEVER trigger CompositorBlockReason::ScrollCallback"
    );
    app.test_eval(
        r#"(() => {
        const s = phaseState();
        if (s.phase !== "settling") throw Error("expected settling on rebound, got " + JSON.stringify(s));
        if (!s.ctrlPhases.includes("dragging") || !s.ctrlPhases.includes("settling")) {
            throw Error("missing dragging/settling controller phases: " + JSON.stringify(s));
        }
        if (s.propPhases.length !== s.ctrlPhases.length) {
            throw Error("prop and controller phases diverged: " + JSON.stringify(s));
        }
        })()"#,
    )
    .expect("settling phase delivered to both prop and controller");

    let mut t = 100.0;
    for _ in 0..60 {
        t += 16.0;
        app.frame(FrameTime::at(t));
    }
    app.test_eval(
        r#"(() => {
        const s = phaseState();
        if (s.phase !== "idle") throw Error("expected idle after settle, got " + JSON.stringify(s));
        if (s.ctrlPhases[s.ctrlPhases.length - 1] !== "idle") {
            throw Error("expected final phase idle: " + JSON.stringify(s));
        }
        })()"#,
    )
    .expect("rebound settles back to idle");

    // 2. Fast upward fling -> coasting with velocity in pt/s, still compositor-eligible.
    t += 32.0;
    app.pointer(PointerEvent::new(Phase::Down, 50.0, 100.0, t));
    app.pointer(PointerEvent::new(Phase::Move, 50.0, 80.0, t + 16.0));
    app.pointer(PointerEvent::new(Phase::Move, 50.0, 40.0, t + 32.0));
    app.pointer(PointerEvent::new(Phase::Move, 50.0, 10.0, t + 48.0));
    app.pointer(PointerEvent::new(Phase::Up, 50.0, 10.0, t + 52.0));
    let out = app.frame(FrameTime::at(t + 68.0));
    let layers = out.layers.expect("coast frame layers");
    assert!(
        !layers.tracks.is_empty(),
        "fling coast must publish an active compositor track"
    );
    assert_eq!(
        app.compositor_eligibility(&layers.tracks),
        Ok(()),
        "coasting scroll with phase listeners must remain compositor-eligible"
    );
    app.test_eval(
        r#"(() => {
        const s = phaseState();
        const coast = s.ctrlInfos.find(x => x.phase === "coasting");
        if (!coast) throw Error("expected coasting transition: " + JSON.stringify(s));
        if (!(Math.abs(coast.vy) > 100)) {
            throw Error("expected vy in pt/s (>100): " + JSON.stringify(coast));
        }
        })()"#,
    )
    .expect("coasting phase reports velocity in pt/s");
    assert!(app.take_faults().is_empty());
}

#[test]
fn scroll_phase_listener_dispose_owner_cleanup_reentrancy_and_rebind() {
    let mut app = launch(
        r#"
        import { Scroll, View, createScrollController, mount, signal } from "impasto";
        const ctrl = createScrollController();
        const showWatcher = signal(true);
        const useSecond = signal(false);
        const log = [];

        let disposeA = () => {};
        let disposeB = () => {};
        disposeA = ctrl.onPhaseChange((phase) => {
            log.push("A:" + phase);
            // Re-entrant self-dispose and sibling-dispose during dispatch; idempotent double call.
            disposeA();
            disposeA();
            disposeB();
        });
        disposeB = ctrl.onPhaseChange((phase) => {
            log.push("B:" + phase);
        });

        function OwnerWatcher() {
            ctrl.onPhaseChange((phase) => {
                log.push("OWNER:" + phase);
            });
            return <View style={{ width: 10, height: 10 }} />;
        }

        mount(() => (
            <View style={{ width: 200, height: 220 }}>
                <Scroll
                    scrollController={useSecond() ? undefined : ctrl}
                    style={{ width: 200, height: 100 }}
                >
                    <View style={{ width: 200, height: 400 }} />
                </Scroll>
                <Scroll
                    scrollController={useSecond() ? ctrl : undefined}
                    style={{ width: 200, height: 100 }}
                >
                    <View style={{ width: 200, height: 400 }} />
                </Scroll>
                <If when={showWatcher()}>{() => <OwnerWatcher />}</If>
            </View>
        ));

        globalThis.hideWatcher = () => showWatcher.set(false);
        globalThis.switchScroll = () => useSecond.set(true);
        globalThis.addPostRebind = () => {
            ctrl.onPhaseChange((phase) => log.push("REBOUND:" + phase));
        };
        globalThis.getLog = () => log.slice();
        "#,
    );
    pump_first(&mut app);

    // Trigger drag on first scroll: A runs and disposes A + B; B must NOT run; OWNER runs.
    app.pointer(PointerEvent::new(Phase::Down, 50.0, 20.0, 20.0));
    app.pointer(PointerEvent::new(Phase::Move, 50.0, 60.0, 36.0));
    app.frame(FrameTime::at(52.0));
    app.test_eval(
        r#"(() => {
        const l = getLog();
        if (!l.includes("A:dragging")) throw Error("A should have fired once: " + JSON.stringify(l));
        if (l.includes("B:dragging")) throw Error("B was disposed re-entrantly and must not run: " + JSON.stringify(l));
        if (!l.includes("OWNER:dragging")) throw Error("OWNER should have fired: " + JSON.stringify(l));
        })()"#,
    )
    .expect("re-entrant dispose prevented sibling and subsequent self calls");

    // Unmount OwnerWatcher -> flush reactive owner cleanup so OWNER listener is disposed before release.
    app.test_eval("hideWatcher()").expect("hide watcher");
    app.frame(FrameTime::at(60.0));
    app.pointer(PointerEvent::new(Phase::Up, 50.0, 60.0, 68.0));
    let mut t = 68.0;
    for _ in 0..45 {
        t += 16.0;
        app.frame(FrameTime::at(t));
    }
    app.test_eval(
        r#"(() => {
        const l = getLog();
        if (l.filter(x => x.startsWith("A:")).length !== 1) {
            throw Error("disposed A fired again: " + JSON.stringify(l));
        }
        if (l.some(x => x === "OWNER:idle" || x === "OWNER:settling")) {
            throw Error("unmounted OWNER listener fired after cleanup: " + JSON.stringify(l));
        }
        })()"#,
    )
    .expect("reactive owner cleanup disposed listener");

    // Rebind controller to second scroll: dragging first scroll must not fire REBOUND,
    // dragging second scroll must fire REBOUND.
    app.test_eval("switchScroll(); addPostRebind();")
        .expect("rebind controller");
    t += 32.0;
    app.frame(FrameTime::at(t));

    // Drag first scroll (y = 20..60).
    app.pointer(PointerEvent::new(Phase::Down, 50.0, 20.0, t + 16.0));
    app.pointer(PointerEvent::new(Phase::Move, 50.0, 60.0, t + 32.0));
    app.pointer(PointerEvent::new(Phase::Up, 50.0, 60.0, t + 48.0));
    app.frame(FrameTime::at(t + 64.0));
    app.test_eval(
        r#"(() => {
        const l = getLog();
        if (l.some(x => x.startsWith("REBOUND:"))) {
            throw Error("first scroll should no longer dispatch to rebound controller: " + JSON.stringify(l));
        }
        })()"#,
    )
    .expect("old scroll unlinked on rebind");

    // Drag second scroll (y = 120..160).
    t += 100.0;
    app.pointer(PointerEvent::new(Phase::Down, 50.0, 120.0, t));
    app.pointer(PointerEvent::new(Phase::Move, 50.0, 160.0, t + 16.0));
    app.frame(FrameTime::at(t + 32.0));
    app.test_eval(
        r#"(() => {
        const l = getLog();
        if (!l.includes("REBOUND:dragging")) {
            throw Error("second scroll must dispatch to rebound controller: " + JSON.stringify(l));
        }
        })()"#,
    )
    .expect("new scroll dispatches to rebound controller");
    assert!(app.take_faults().is_empty());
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

#[test]
fn js_scroll_to_animated_uses_250_30_spring_even_with_custom_snap() {
    use impasto::ui::motion::{RestThreshold, Simulation, Spring};
    let mut app = launch(
        r#"
        import { Scroll, View, createScrollController, mount } from "impasto";
        const ctrl = createScrollController();
        mount(() => (
            <Scroll
                scrollController={ctrl}
                physics={{ snap: { stiffness: 20, damping: 100 } }}
                style={{ width: 100, height: 100 }}
            >
                <View style={{ width: 100, height: 800 }} />
            </Scroll>
        ));
        globalThis.animateCtrl = () => ctrl.scrollTo(0, 200, true);
        globalThis.animateNode = () => ctrl.node().scrollTo(0, 200, true);
        globalThis.jumpZero = () => ctrl.node().scrollTo(0, 0, false);
        globalThis.offsetY = () => ctrl.offset().y;
        "#,
    );
    pump_first(&mut app);

    let expected_96ms = Spring {
        x0: 0.0,
        v0: 0.0,
        target: 200.0,
        stiffness: 250.0,
        damping: 30.0,
        threshold: RestThreshold::SCROLL,
    }
    .x(96.0);
    let custom_snap_96ms = Spring {
        x0: 0.0,
        v0: 0.0,
        target: 200.0,
        stiffness: 20.0,
        damping: 100.0,
        threshold: RestThreshold::SCROLL,
    }
    .x(96.0);
    assert!(
        (expected_96ms - custom_snap_96ms).abs() > 50.0,
        "test springs must diverge clearly: expected={expected_96ms} snap={custom_snap_96ms}"
    );

    // 1. ScrollController.scrollTo(..., true)
    app.frame(FrameTime::at(100.0));
    app.test_eval("animateCtrl()").unwrap();
    app.frame(FrameTime::at(196.0));
    app.test_eval(&format!(
        "if (!(Math.abs(offsetY() - {expected_96ms}) < 2.0)) throw Error('ScrollController.scrollTo should use 250/30 spring: got ' + offsetY() + ', expected {expected_96ms} (snap would be {custom_snap_96ms})');"
    ))
    .unwrap();

    // 2. DomElement.scrollTo(..., false) jumps immediately
    app.test_eval("jumpZero()").unwrap();
    app.test_eval("if (offsetY() !== 0) throw Error('expected instant jump, got ' + offsetY());")
        .unwrap();

    // 3. DomElement.scrollTo(..., true)
    app.frame(FrameTime::at(200.0));
    app.test_eval("animateNode()").unwrap();
    app.frame(FrameTime::at(296.0));
    app.test_eval(&format!(
        "if (!(Math.abs(offsetY() - {expected_96ms}) < 2.0)) throw Error('DomElement.scrollTo should use 250/30 spring: got ' + offsetY() + ', expected {expected_96ms} (snap would be {custom_snap_96ms})');"
    ))
    .unwrap();
    assert!(app.take_faults().is_empty());
}

#[test]
fn on_size_change_lifecycle_scroll_eligibility_coexistence_and_reentrancy() {
    let mut app = launch(
        r#"
        import { Scroll, View, createScrollController, mount, signal } from "impasto";
        const ctrl = createScrollController();
        const boxWidth = signal(120);
        const boxTx = signal(0);
        const withLayout = signal(false);
        const withSize = signal(true);
        const sizeEvents = [];
        const layoutEvents = [];
        let reentrantRemoved = false;
        const sizeHandler = (s) => {
            sizeEvents.push({ width: s.width, height: s.height, node: s.node });
            if (globalThis.triggerReentrantRemove && !reentrantRemoved) {
                reentrantRemoved = true;
                withSize.set(false);
            }
            if (globalThis.triggerThrow) {
                globalThis.triggerThrow = false;
                throw new Error("boom in onSizeChange");
            }
        };
        const layoutHandler = (r) => {
            layoutEvents.push({
                width: r.width,
                height: r.height,
                sceneY: r.sceneY,
                node: r.node,
            });
        };
        mount(() => (
            <Scroll scrollController={ctrl} style={{ width: 200, height: 120 }}>
                <View style={{ width: 200, height: 600 }}>
                    <View
                        onSizeChange={withSize() ? sizeHandler : undefined}
                        onLayout={withLayout() ? layoutHandler : undefined}
                        style={{
                            width: boxWidth(),
                            height: 40,
                            transform: `translateX(${boxTx()}px)`,
                        }}
                    />
                </View>
            </Scroll>
        ));
        globalThis.setBoxWidth = (w) => boxWidth.set(w);
        globalThis.setBoxTx = (tx) => boxTx.set(tx);
        globalThis.setWithLayout = (v) => withLayout.set(v);
        globalThis.setWithSize = (v) => withSize.set(v);
        globalThis.scrollTo = (y) => ctrl.scrollTo(0, y, false);
        globalThis.fling = () => ctrl.node().fling(0, -1.2);
        globalThis.sizeCount = () => sizeEvents.length;
        globalThis.lastSize = () => sizeEvents[sizeEvents.length - 1];
        globalThis.layoutCount = () => layoutEvents.length;
        globalThis.lastLayout = () => layoutEvents[layoutEvents.length - 1];
        globalThis.triggerReentrantRemove = false;
        globalThis.triggerThrow = false;
        "#,
    );
    pump_first(&mut app);

    // 1. Initial layout fires onSizeChange once with { width, height, node }.
    app.test_eval(
        r#"(() => {
            if (sizeCount() !== 1) throw Error("expected 1 size event, got " + sizeCount());
            const s = lastSize();
            if (s.width !== 120 || s.height !== 40 || typeof s.node !== "number") {
                throw Error("unexpected initial size: " + JSON.stringify(s));
            }
            if (layoutCount() !== 0) throw Error("onLayout should not fire when unset");
        })()"#,
    )
    .expect("initial onSizeChange");

    // 2. Pure scroll & pure transform do NOT fire onSizeChange, and scroll fling stays compositor-eligible!
    app.test_eval("scrollTo(60); setBoxTx(20);").unwrap();
    app.frame(FrameTime::at(32.0));
    app.test_eval(
        "if (sizeCount() !== 1) throw Error('scroll/translate must not fire onSizeChange: ' + sizeCount());",
    )
    .expect("no fire on scroll or translate");

    app.test_eval("fling()").unwrap();
    let fling_out = app.frame(FrameTime::at(48.0));
    let layers = fling_out.layers.expect("scroll fling layers");
    assert_eq!(
        app.compositor_eligibility(&layers.tracks),
        Ok(()),
        "descendant onSizeChange must keep scroll compositor-eligible"
    );

    // 3. Resize fires onSizeChange with updated width.
    app.test_eval("setBoxWidth(160)").unwrap();
    app.frame(FrameTime::at(64.0));
    app.test_eval(
        r#"(() => {
            if (sizeCount() !== 2) throw Error("expected 2 size events after resize, got " + sizeCount());
            if (lastSize().width !== 160 || lastSize().height !== 40) {
                throw Error("wrong resized dims: " + JSON.stringify(lastSize()));
            }
        })()"#,
    )
    .expect("resize fires onSizeChange");

    // 4. Coexistence with onLayout: enabling onLayout fires onLayout without spuriously re-firing
    //    onSizeChange, blocks scroll compositing while attached, and removing onLayout restores eligibility.
    app.test_eval("setWithLayout(true)").unwrap();
    app.frame(FrameTime::at(80.0));
    app.test_eval(
        r#"(() => {
            if (sizeCount() !== 2) throw Error("enabling onLayout must not spuriously re-fire onSizeChange: " + sizeCount());
            if (layoutCount() !== 1) throw Error("expected 1 onLayout event, got " + layoutCount());
            if (lastLayout().width !== 160) throw Error("wrong onLayout width");
        })()"#,
    )
    .expect("onLayout coexistence");

    app.test_eval("fling()").unwrap();
    let blocked_out = app.frame(FrameTime::at(96.0));
    let blocked_layers = blocked_out.layers.expect("blocked layers");
    assert!(
        matches!(
            app.compositor_eligibility(&blocked_layers.tracks),
            Err(impasto::ui::scene::CompositorBlockReason::GeometryObserver { .. })
        ),
        "descendant onLayout must block scroll compositing"
    );

    app.test_eval("setWithLayout(false)").unwrap();
    app.frame(FrameTime::at(112.0));
    app.test_eval("fling()").unwrap();
    let restored_out = app.frame(FrameTime::at(128.0));
    let restored_layers = restored_out.layers.expect("restored layers");
    assert_eq!(
        app.compositor_eligibility(&restored_layers.tracks),
        Ok(()),
        "removing onLayout while keeping onSizeChange must restore compositor eligibility"
    );

    // 5. Exception thrown inside onSizeChange is cleanly reported without breaking subsequent frames.
    app.test_eval("globalThis.triggerThrow = true; setBoxWidth(180);")
        .unwrap();
    app.frame(FrameTime::at(144.0));
    let faults = app.take_faults();
    assert!(
        faults
            .iter()
            .any(|f| f.message.contains("boom in onSizeChange")),
        "expected reported onSizeChange exception, got {faults:?}"
    );

    // 6. Re-entrant removal of onSizeChange inside callback works cleanly and stops future callbacks.
    app.test_eval("globalThis.triggerReentrantRemove = true; setBoxWidth(140);")
        .unwrap();
    app.frame(FrameTime::at(160.0));
    app.test_eval("setBoxWidth(100)").unwrap();
    app.frame(FrameTime::at(176.0));
    app.test_eval(
        "if (sizeCount() !== 4) throw Error('expected callback to stop after re-entrant removal, got ' + sizeCount());",
    )
    .expect("re-entrant removal");
    assert!(app.take_faults().is_empty());

    // 7. VM teardown and fresh session recreation with onSizeChange succeeds cleanly.
    drop(app);
    let mut second = launch(
        r#"
        import { View, mount } from "impasto";
        globalThis.measured = null;
        mount(() => (
            <View
                onSizeChange={(s) => { globalThis.measured = s; }}
                style={{ width: 88, height: 44 }}
            />
        ));
        "#,
    );
    pump_first(&mut second);
    second
        .test_eval(
            "if (!measured || measured.width !== 88 || measured.height !== 44) throw Error('recreated VM failed: ' + JSON.stringify(measured));",
        )
        .expect("recreated VM onSizeChange");
    assert!(second.take_faults().is_empty());
}
