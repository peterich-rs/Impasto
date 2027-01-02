use super::*;

#[test]
fn raf_callbacks_share_performance_now_timestamp_and_defer_reentrant_schedules() {
    let logs = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
    let record = std::rc::Rc::clone(&logs);
    let mut session = open(
        r#"
        let cancelledId = 0;
        let firstTime = -1;
        requestAnimationFrame((time) => {
            firstTime = time;
            console.log("a:" + time + ":" + (time === performance.now()));
            cancelAnimationFrame(cancelledId);
            requestAnimationFrame((nextTime) => {
                console.log("next:" + nextTime + ":" + (nextTime === performance.now()));
            });
        });
        cancelledId = requestAnimationFrame(() => {
            console.log("cancelled");
        });
        requestAnimationFrame((time) => {
            console.log("b:" + time + ":" + (time === firstTime) + ":" + (time === performance.now()));
        });
        "#,
        "raf-timestamp.js",
        impasto::ui::text::MonoShaper::default(),
        Box::new(move |_level, text| record.borrow_mut().push(text.to_owned())),
    )
    .expect("open");

    let f1 = session.frame(session::FrameTime::at(100.0));
    assert!(f1.again, "nested rAF should request the next frame");
    assert_eq!(logs.borrow().as_slice(), ["a:0:true", "b:0:true:true"]);

    let f2 = session.frame(session::FrameTime::at(116.0));
    assert!(
        !f2.again,
        "once all rAF callbacks drain, host must sleep at 0 FPS"
    );
    assert_eq!(
        logs.borrow().as_slice(),
        ["a:0:true", "b:0:true:true", "next:16:true"]
    );
}

#[test]
fn on_frame_reports_truthful_elapsed_dt_and_resets_after_lifecycle_pause() {
    let logs = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
    let record = std::rc::Rc::clone(&logs);
    let source = tsx(r#"
        import { View, mount, onFrame } from "impasto";
        mount(() => {
            onFrame((dtMs) => {
                console.log("dt:" + dtMs.toFixed(2));
            });
            return <View />;
        });
    "#);
    let mut session = impasto_javascript::session::JsSession::open(
        &source,
        "on-frame-dt.js",
        impasto::ui::text::MonoShaper::default(),
        Box::new(move |_level, text| record.borrow_mut().push(text.to_owned())),
    )
    .expect("open");
    session.metrics(&metrics());

    let frame_at = |mono_ms: f64, interval_ms: f64| session::FrameTime {
        mono_ms,
        vsync_ms: mono_ms,
        target_ms: mono_ms + interval_ms,
        interval_ms,
    };

    // Frame 1: no previous active frame -> falls back to nominal interval_ms.
    session.frame(frame_at(100.0, 16.5));
    // Frame 2: normal 16ms delta.
    session.frame(frame_at(116.0, 16.5));
    // Frame 3: real 150ms stall -> reported truthfully without clamping.
    session.frame(frame_at(266.0, 16.5));
    // Lifecycle pause resets baseline so resuming 5s later reports interval_ms, not 5000ms.
    session.lifecycle(session::Lifecycle::Paused);
    session.lifecycle(session::Lifecycle::Resumed);
    session.frame(frame_at(5266.0, 8.25));
    // Subsequent active frame reports true 8.5ms elapsed delta.
    session.frame(frame_at(5274.5, 8.25));

    assert_eq!(
        logs.borrow().as_slice(),
        ["dt:16.50", "dt:16.00", "dt:150.00", "dt:8.25", "dt:8.50"]
    );
}

#[test]
fn shared_frame_clock_multiplexes_raf_supports_manual_step_and_sleeps_when_empty() {
    let logs = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
    let record = std::rc::Rc::clone(&logs);
    let source = tsx(r#"
        import { View, createFrameClock, mount } from "impasto";
        mount(() => <View />);
        const clock = createFrameClock({ maxDtMs: 40, frameRate: "60" });
        globalThis.clock = clock;
        let aCount = 0;
        clock.subscribe((dt, now) => {
            aCount += 1;
            console.log("a:" + dt + ":" + now);
            return aCount < 2;
        });
        clock.subscribe((dt, now) => {
            console.log("b:" + dt + ":" + now);
            return false;
        });
        globalThis.addPersistent = () => clock.subscribe((dt, now) => {
            console.log("p:" + dt + ":" + now);
        });
    "#);
    let mut session = impasto_javascript::session::JsSession::open(
        &source,
        "frame-clock.js",
        impasto::ui::text::MonoShaper::default(),
        Box::new(move |_level, text| record.borrow_mut().push(text.to_owned())),
    )
    .expect("open");
    session.metrics(&metrics());

    // Two subscribers share a single AnimationFrame timer and acquire Hz60.
    let snap = session.js_resources_snapshot().expect("snapshot");
    let raf_count = snap
        .active_timers
        .iter()
        .filter(|t| t.kind == impasto_javascript::runtime::TimerKind::AnimationFrame)
        .count();
    assert_eq!(
        raf_count, 1,
        "expected 1 shared rAF, got {:?}",
        snap.active_timers
    );
    assert_eq!(
        session.explicit_frame_rate_policy(),
        Some(session::FrameRatePolicy::Hz60)
    );

    // First frame anchors performance.now() origin at 100 -> now=0; b auto-unsubscribes.
    let f1 = session.frame(session::FrameTime::at(100.0));
    assert!(f1.again, "a is still subscribed");
    assert_eq!(logs.borrow().as_slice(), ["a:0:0", "b:0:0"]);

    // Second frame at +16ms: a receives dt=16, now=16 and returns false -> clock sleeps!
    let f2 = session.frame(session::FrameTime::at(116.0));
    assert!(!f2.again, "empty FrameClock must sleep at 0 FPS");
    assert_eq!(session.explicit_frame_rate_policy(), None);
    assert_eq!(logs.borrow().as_slice(), ["a:0:0", "b:0:0", "a:16:16"]);

    // Manual stepping while paused clamps to maxDtMs without arming live rAF or frame rate.
    session
        .test_eval(
            r#"
            clock.pause();
            globalThis.off = addPersistent();
            clock.step(16);
            clock.step(120);
            if (clock.running) throw Error("paused clock must report running=false");
            if (clock.size !== 1) throw Error("expected size=1");
            "#,
        )
        .expect("manual step");
    assert_eq!(session.explicit_frame_rate_policy(), None);
    let paused_frame = session.frame(session::FrameTime::at(132.0));
    assert!(!paused_frame.again, "paused clock must not schedule rAF");

    // Resume re-arms live rAF and re-acquires Hz60; dispose tears everything down.
    session.test_eval("clock.resume();").expect("resume");
    assert_eq!(
        session.explicit_frame_rate_policy(),
        Some(session::FrameRatePolicy::Hz60)
    );
    session.test_eval("clock.dispose();").expect("dispose");
    assert_eq!(session.explicit_frame_rate_policy(), None);
    let disposed_frame = session.frame(session::FrameTime::at(148.0));
    assert!(!disposed_frame.again);
    assert_eq!(
        logs.borrow().as_slice(),
        ["a:0:0", "b:0:0", "a:16:16", "p:16:32", "p:40:152"]
    );
}

#[test]
fn create_animation_loop_multiplexes_on_shared_clock_honors_reduce_motion_and_cleans_up_on_unmount()
{
    let logs = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
    let record = std::rc::Rc::clone(&logs);
    let source = tsx(r#"
        import { View, createAnimationLoop, mount, signal } from "impasto";
        const show = signal(true);
        let loopA;
        let loopB;
        let loopAlways;
        mount(() => (
            <View>
                <If when={show()}>
                    {() => {
                        loopA = createAnimationLoop((dt, now) => {
                            console.log("A:" + dt + ":" + now);
                        });
                        loopB = createAnimationLoop((dt, now) => {
                            console.log("B:" + dt + ":" + now);
                        }, { maxDtMs: 20 });
                        loopAlways = createAnimationLoop((dt) => {
                            console.log("ALWAYS:" + dt);
                            return false;
                        }, { respectReduceMotion: false, frameRate: false });
                        return <View />;
                    }}
                </If>
            </View>
        ));
        globalThis.setShow = v => show.set(v);
        globalThis.startBoth = () => { loopA.start(); loopB.start(); };
        globalThis.startAlways = () => loopAlways.start();
        globalThis.isRunning = () => [loopA.running, loopB.running];
    "#);
    let mut session = impasto_javascript::session::JsSession::open(
        &source,
        "animation-loop.js",
        impasto::ui::text::MonoShaper::default(),
        Box::new(move |_level, text| record.borrow_mut().push(text.to_owned())),
    )
    .expect("open");
    session.metrics(&metrics());

    // Idle before start(): zero rAF timers, no explicit frame rate, and no onFrame hook.
    let f0 = session.frame(session::FrameTime::at(100.0));
    assert!(!f0.again);
    assert_eq!(session.explicit_frame_rate_policy(), None);

    // Starting both loops multiplexes onto ONE shared rAF timer and acquires High.
    session.test_eval("startBoth();").expect("startBoth");
    let snap = session.js_resources_snapshot().expect("snapshot");
    let raf_count = snap
        .active_timers
        .iter()
        .filter(|t| t.kind == impasto_javascript::runtime::TimerKind::AnimationFrame)
        .count();
    assert_eq!(raf_count, 1, "both loops should share one rAF timer");
    assert_eq!(
        session.explicit_frame_rate_policy(),
        Some(session::FrameRatePolicy::High)
    );

    // 80ms frame jump: loopA clamps to default 50ms, loopB clamps to its own 20ms.
    let f1 = session.frame(session::FrameTime::at(180.0));
    assert!(f1.again);
    assert_eq!(logs.borrow().as_slice(), ["A:50:80", "B:20:80"]);

    // Toggling reduceMotion mid-flight stops both loops on the next tick and releases High.
    session.settings(&session::PlatformSettings {
        reduce_motion: true,
        ..session::PlatformSettings::default()
    });
    let f2 = session.frame(session::FrameTime::at(196.0));
    assert!(!f2.again, "reduceMotion should stop active loops cleanly");
    assert_eq!(session.explicit_frame_rate_policy(), None);
    session
        .test_eval(
            r#"
            startBoth();
            const [a, b] = isRunning();
            if (a || b) throw Error("start() should be no-op under reduceMotion");
            startAlways();
            "#,
        )
        .expect("reduceMotion check");
    let f3 = session.frame(session::FrameTime::at(212.0));
    assert!(!f3.again, "loopAlways returned false and stopped");
    assert_eq!(
        logs.borrow().as_slice(),
        ["A:50:80", "B:20:80", "ALWAYS:16"]
    );

    // Turn reduceMotion back off, start loops, then unmount component -> owner cleanup stops them!
    session.settings(&session::PlatformSettings {
        reduce_motion: false,
        ..session::PlatformSettings::default()
    });
    session.test_eval("startBoth();").expect("restart");
    assert_eq!(
        session.explicit_frame_rate_policy(),
        Some(session::FrameRatePolicy::High)
    );
    session.test_eval("setShow(false);").expect("unmount");
    let f4 = session.frame(session::FrameTime::at(228.0));
    assert!(!f4.again, "unmounting component must stop animation loops");
    assert_eq!(session.explicit_frame_rate_policy(), None);
    let faults = session.take_faults();
    assert!(faults.is_empty(), "faults: {faults:?}");
}

#[test]
fn motion_graph_squashy_derived_expression_shader_uniform_and_zero_opacity_tracks() {
    let logs = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
    let record = std::rc::Rc::clone(&logs);
    let source = tsx(r#"
        import { ShaderEffect, View, mount } from "impasto";
        import { registerShaderProgram } from "impasto/canvas";
        import {
            add,
            animate,
            bindMotion,
            motionValue,
            mul,
            play,
            spring,
            sub,
        } from "impasto/motion";
        const shaderId = registerShaderProgram(
            "ripple",
            "uniform float progress; half4 main(float2 p) { return half4(progress, 0.0, 0.0, 1.0); }"
        );
        let boxNode;
        let fadeNode;
        let shaderNode;
        const squash = motionValue(1);
        const pop = motionValue(1);
        const sx = mul(add(1, mul(sub(1, squash), 0.55)), pop);
        const sy = mul(squash, pop);
        mount(() => (
            <View style={{ width: 200, height: 200 }}>
                <View ref={(n) => { boxNode = n; }} style={{ width: 60, height: 60 }} />
                <View ref={(n) => { fadeNode = n; }} style={{ width: 60, height: 60 }} />
                <ShaderEffect
                    ref={(n) => { shaderNode = n; }}
                    shader={shaderId}
                    uniforms={new Uint8Array(new Float32Array([0]).buffer)}
                    style={{ width: 60, height: 60 }}
                />
            </View>
        ));
        globalThis.startAll = () => {
            bindMotion(boxNode, { scaleX: sx, scaleY: sy });
            play(spring(squash, 0.8, { stiffness: 320, damping: 24 }));
            // Initial opacity === 0 and identity transform must still emit compositable layers!
            const op = motionValue(0);
            bindMotion(fadeNode, { opacity: op });
            play(spring(op, 1, { stiffness: 260, damping: 26 }));
            // ShaderEffect uniform:0 off-thread animation via new animate() overload.
            animate(shaderNode, { "uniform:0": [0, 1] }, { type: "timing", duration: 200, easing: "linear" });
        };
        globalThis.readSquashy = () => console.log(
            "sq:" + squash.get().toFixed(3) + ":" + sx.get().toFixed(3) + ":" + sy.get().toFixed(3)
        );
    "#);
    let mut session = impasto_javascript::session::JsSession::open(
        &source,
        "motion-graph-v2.js",
        impasto::ui::text::MonoShaper::default(),
        Box::new(move |_level, text| record.borrow_mut().push(text.to_owned())),
    )
    .expect("open");
    session.metrics(&metrics());
    session.frame(session::FrameTime::at(0.0));

    session.test_eval("startAll();").expect("startAll");
    // Frame 1 at 100ms: all 3 animations (derived squashy, 0->1 opacity spring, shader uniform:0)
    // compile cleanly into CompositorPrograms and pass compositor eligibility!
    let f1 = session.frame(session::FrameTime::at(100.0));
    assert!(f1.again);
    let layers = f1.layers.as_ref().expect("layers");
    assert_eq!(
        layers.programs.len(),
        3,
        "expected 3 off-thread CompositorPrograms (derived squashy, opacity 0->1, shader uniform)"
    );
    assert_eq!(session.compositor_eligibility(&layers.tracks), Ok(()));

    // After 100ms (t = 100ms) -> 150ms: shader uniform moved, squashy derived sx/sy updated!
    session.frame(session::FrameTime::at(150.0));
    session.test_eval("readSquashy();").expect("read");
    assert!(!logs.borrow().is_empty());
    let line = logs.borrow()[0].clone();
    assert!(
        !line.ends_with(":1.000:1.000"),
        "derived squashy spring must move off initial 1.0, got {line}"
    );

    // At t = 2000ms all finite springs & shader timing finish cleanly.
    let f_end = session.frame(session::FrameTime::at(2000.0));
    assert!(!f_end.again);
    let faults = session.take_faults();
    assert!(faults.is_empty(), "faults: {faults:?}");
}

#[test]
fn motion_timeline_single_fire_promises_all_reasons_reduce_motion_deadline_and_zero_leaks() {
    let logs = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
    let record = std::rc::Rc::clone(&logs);
    let source = tsx(r#"
        import { Canvas, View, mount, signal } from "impasto";
        import { invalidateCanvas } from "impasto/canvas";
        import {
            createMotion,
            delay,
            loop,
            motionValue,
            parallel,
            play,
            sequence,
            stagger,
            timing,
        } from "impasto/motion";
        const show = signal(true);
        let drawCount = 0;
        let toastNode;
        let removeNode;
        let canvasNode;
        const motion = createMotion();
        mount(() => (
            <View style={{ width: 200, height: 200 }}>
                <View ref={(n) => { toastNode = n; }} style={{ width: 40, height: 40 }} />
                <If when={show()}>
                    {() => <View ref={(n) => { removeNode = n; }} style={{ width: 40, height: 40 }} />}
                </If>
                <Canvas
                    ref={(n) => { canvasNode = n; }}
                    style={{ width: 40, height: 40 }}
                    draw={(ctx) => {
                        drawCount += 1;
                        ctx.fillRect(0, 0, 10, 10);
                    }}
                />
            </View>
        ));
        globalThis.runToastSequence = () => {
            const spec = sequence(
                parallel(
                    motion.fadeIn(toastNode, { duration: 40 }),
                    timing(toastNode, { translateY: [20, 0] }, { duration: 40, easing: "linear" }),
                ),
                delay(20),
                motion.fadeOut(toastNode, { duration: 40 }),
            );
            const h = play(spec, { startPolicy: "absoluteTime", frameRate: 30 });
            h.finished.then((r) => console.log("toast:" + r.finished + ":" + r.reason));
            return h;
        };
        globalThis.runCancelAndInterrupt = () => {
            const v = motionValue(0);
            const h1 = play(timing(v, 10, { duration: 100 }), { startPolicy: "absoluteTime" });
            h1.finished.then((r) => console.log("h1:" + r.finished + ":" + r.reason));
            // Interrupt h1 by starting h2 on the same MotionValue.
            const h2 = play(timing(v, 20, { duration: 100 }), { startPolicy: "absoluteTime" });
            h2.finished.then((r) => console.log("h2:" + r.finished + ":" + r.reason));
            h2.stop();
            // Repeat stop() must be idempotent (single-fire Promise).
            h2.stop();
            v.dispose();
        };
        globalThis.runTargetRemoved = () => {
            const h = play(timing(removeNode, { opacity: [0, 1] }, { duration: 200 }), {
                startPolicy: "absoluteTime",
            });
            h.finished.then((r) => console.log("removed:" + r.finished + ":" + r.reason));
        };
        globalThis.unmountTarget = () => {
            removeNode = null;
            show.set(false);
        };
        globalThis.runReduceMotionPair = () => {
            const finite = play(
                stagger(10, [
                    timing(toastNode, { translateX: [0, 50] }, { duration: 200 }),
                    timing(toastNode, { scale: [0.5, 1] }, { duration: 200 }),
                ]),
                { startPolicy: "absoluteTime" },
            );
            finite.finished.then((r) => console.log("rm_finite:" + r.finished + ":" + r.reason));
            const infVal = motionValue(0);
            const infinite = play(
                loop(timing(infVal, [0, 1], { duration: 100 })),
                { startPolicy: "absoluteTime" },
            );
            infinite.finished.then((r) => {
                console.log("rm_inf:" + r.finished + ":" + r.reason);
                infVal.dispose();
            });
        };
        globalThis.runDeadlineTest = () => {
            const h = play(timing(toastNode, { translateX: [0, 100] }, { duration: 50 }), {
                startPolicy: "absoluteTime",
            });
            h.finished.then((r) => console.log("deadline:" + r.finished + ":" + r.reason));
        };
        globalThis.pingCanvas = () => invalidateCanvas(canvasNode);
        globalThis.getDraws = () => drawCount;
    "#);
    let mut session = impasto_javascript::session::JsSession::open(
        &source,
        "motion-lifecycle.js",
        impasto::ui::text::MonoShaper::default(),
        Box::new(move |_level, text| record.borrow_mut().push(text.to_owned())),
    )
    .expect("open");
    session.metrics(&metrics());
    session.frame(session::FrameTime::at(0.0));

    // 1. Toast sequence: respects frameRate: 30, completes once with finished=true, reason=completed.
    session.test_eval("runToastSequence();").expect("toast");
    assert_eq!(
        session.explicit_frame_rate_policy(),
        Some(session::FrameRatePolicy::Hz30)
    );
    let _ = session.frame(session::FrameTime::at(50.0));
    let f_done = session.frame(session::FrameTime::at(120.0));
    assert!(!f_done.again);
    assert_eq!(session.explicit_frame_rate_policy(), None);

    // 2. Interruption & cancellation settle exactly once with finished=false.
    session
        .test_eval("runCancelAndInterrupt();")
        .expect("cancel/interrupt");
    session.frame(session::FrameTime::at(136.0));

    // 3. Target node unmount + sweep settles with targetRemoved.
    session
        .test_eval("runTargetRemoved();")
        .expect("target removed start");
    session.test_eval("unmountTarget();").expect("unmount");
    session.frame(session::FrameTime::at(152.0));
    let _ = session.run_js_gc();

    // 4. Mid-flight reduceMotion snaps finite (finished=true) and stops infinite (finished=false).
    session
        .test_eval("runReduceMotionPair();")
        .expect("reduceMotion pair");
    session.settings(&session::PlatformSettings {
        reduce_motion: true,
        ..session::PlatformSettings::default()
    });
    session.frame(session::FrameTime::at(168.0));
    session.settings(&session::PlatformSettings {
        reduce_motion: false,
        ..session::PlatformSettings::default()
    });

    // 5. Occluded advance_motion_deadline settles finite timeline without running a UI frame!
    session.test_eval("runDeadlineTest();").expect("deadline");
    assert!(session.next_motion_deadline_ms().is_some());
    let inv = session.advance_motion_deadline(session::FrameTime::at(500.0));
    assert_eq!(inv, session::MotionInvalidation::Settled);
    assert!(session.next_motion_deadline_ms().is_none());

    // 6. invalidateCanvas triggers a single redraw on the next frame!
    session
        .test_eval("globalThis.drawsBefore = getDraws(); pingCanvas();")
        .expect("invalidateCanvas");
    session.frame(session::FrameTime::at(516.0));
    session
        .test_eval(
            "if (getDraws() !== drawsBefore + 1) throw Error('expected exactly 1 canvas redraw');",
        )
        .expect("verify canvas redraw");

    assert_eq!(
        logs.borrow().as_slice(),
        [
            "toast:true:completed",
            "h1:false:interrupted",
            "h2:false:cancelled",
            "removed:false:targetRemoved",
            "rm_finite:true:reducedMotion",
            "rm_inf:false:reducedMotion",
            "deadline:true:completed",
        ]
    );

    // 7. Post-animation leak check: zero live MotionValues, zero active timelines, zero pending resolvers!
    let (live_values, active_timelines, pending_resolvers) = session.test_motion_counts();
    assert_eq!(live_values, 0, "native MotionValue slots leaked");
    assert_eq!(active_timelines, 0, "active timelines leaked");
    assert_eq!(pending_resolvers, 0, "Promise GC roots leaked");
    let faults = session.take_faults();
    assert!(faults.is_empty(), "faults: {faults:?}");
}

#[test]
fn lifecycle_pause_and_resume_between_frames_controls_timers_raf_and_canvas() {
    let source = tsx(r#"
        import { Canvas, mount } from "impasto";
        import { Path2D, invalidateCanvas } from "impasto/canvas";
        const path = new Path2D("M0 0H8V8H0Z");
        let canvasNode = null;
        let draws = 0;
        let rafs = 0;
        let timers = 0;
        mount(() => (
            <Canvas
                ref={(n) => { canvasNode = n; }}
                style={{ width: 64, height: 40 }}
                draw={(ctx) => {
                    ctx.fill(path);
                    draws += 1;
                }}
            />
        ));
        globalThis.armCallbacks = (delayMs) => {
            requestAnimationFrame(() => { rafs += 1; });
            setTimeout(() => { timers += 1; }, delayMs);
        };
        globalThis.armTimerOnly = (delayMs) => {
            setTimeout(() => { timers += 1; }, delayMs);
        };
        globalThis.pingCanvas = () => invalidateCanvas(canvasNode);
        globalThis.counts = () => `${draws}:${rafs}:${timers}`;
    "#);
    let mut session = impasto_javascript::session::JsSession::open(
        &source,
        "paused-lifecycle.js",
        impasto::ui::text::MonoShaper::default(),
        no_log(),
    )
    .expect("open");
    session.metrics(&metrics());
    let first = session.frame(session::FrameTime::at(100.0));
    assert!(!first.again);
    session
        .test_eval("if (counts() !== '1:0:0') throw Error(counts()); armCallbacks(80);")
        .expect("arm callbacks");
    assert!(session.wants_frame(), "active rAF must demand a frame");
    assert_eq!(session.next_wake_ms(), Some(180.0));

    // Pause between frames: pending rAF/timers and canvas invalidation must immediately stop demanding work.
    session.lifecycle(session::Lifecycle::Paused);
    assert!(
        !session.wants_frame(),
        "pausing between frames must suppress frame demand immediately"
    );
    assert_eq!(session.next_wake_ms(), None);
    session.test_eval("pingCanvas();").expect("ping paused");
    assert!(
        !session.wants_frame(),
        "canvas invalidation while paused must not request a frame"
    );

    // Paused frame advances clock to 150 without running timers, rAF, or canvas draw callbacks.
    let paused = session.frame(session::FrameTime::at(150.0));
    assert!(!paused.again);
    session
        .test_eval("if (counts() !== '1:0:0') throw Error('ran while paused: ' + counts());")
        .expect("paused counts");

    // Resume between frames (after a paused frame): both rAF demand and future timer deadline must be visible.
    session.lifecycle(session::Lifecycle::Resumed);
    assert!(
        session.wants_frame(),
        "resuming between frames must restore frame demand immediately"
    );
    assert_eq!(
        session.next_wake_ms(),
        Some(180.0),
        "resuming between frames must expose pending timer deadline immediately"
    );

    // Next active frame at 200 delivers timer, rAF, and queued canvas redraw.
    let resumed = session.frame(session::FrameTime::at(200.0));
    assert!(!resumed.again);
    session
        .test_eval("if (counts() !== '2:1:1') throw Error('after resume: ' + counts());")
        .expect("resumed counts");

    // Overdue timer while paused must immediately demand a frame on resume even without rAF.
    session.test_eval("armTimerOnly(10);").expect("arm timer");
    session.lifecycle(session::Lifecycle::Paused);
    let _ = session.frame(session::FrameTime::at(220.0));
    session.lifecycle(session::Lifecycle::Resumed);
    assert!(
        session.wants_frame(),
        "overdue timer after resume must immediately request a frame"
    );
    let _ = session.frame(session::FrameTime::at(225.0));
    session
        .test_eval("if (counts() !== '2:1:2') throw Error('overdue timer: ' + counts());")
        .expect("overdue timer counts");

    // Canvas invalidation immediately after resume (before next frame) must arm wants_frame.
    session.lifecycle(session::Lifecycle::Paused);
    let _ = session.frame(session::FrameTime::at(240.0));
    session.lifecycle(session::Lifecycle::Resumed);
    assert!(!session.wants_frame());
    session.test_eval("pingCanvas();").expect("ping resumed");
    assert!(
        session.wants_frame(),
        "canvas invalidation immediately after resume must request a frame"
    );
    let _ = session.frame(session::FrameTime::at(256.0));
    session
        .test_eval("if (counts() !== '3:1:2') throw Error('after canvas ping: ' + counts());")
        .expect("canvas ping counts");
}

#[test]
fn reload_while_paused_keeps_timers_raf_and_canvas_paused_until_resume() {
    let initial = tsx(r#"
        import { View, mount } from "impasto";
        mount(() => <View style={{ width: 64, height: 40 }} />);
    "#);
    let reloaded = tsx(r#"
        import { Canvas, mount } from "impasto";
        import { Path2D, invalidateCanvas } from "impasto/canvas";
        const path = new Path2D("M0 0H8V8H0Z");
        let canvasNode = null;
        let draws = 0;
        let rafs = 0;
        let timers = 0;
        mount(() => (
            <Canvas
                ref={(n) => { canvasNode = n; }}
                style={{ width: 64, height: 40 }}
                draw={(ctx) => {
                    ctx.fill(path);
                    draws += 1;
                }}
            />
        ));
        requestAnimationFrame(() => {
            rafs += 1;
            requestAnimationFrame(() => { rafs += 1; });
            setTimeout(() => { timers += 1; }, 25);
        });
        globalThis.pingCanvas = () => invalidateCanvas(canvasNode);
        globalThis.counts = () => `${draws}:${rafs}:${timers}`;
    "#);
    let mut session = impasto_javascript::session::JsSession::open(
        &initial,
        "reload-paused.js",
        impasto::ui::text::MonoShaper::default(),
        no_log(),
    )
    .expect("open");
    session.metrics(&metrics());
    let _ = session.frame(session::FrameTime::at(50.0));
    session.lifecycle(session::Lifecycle::Paused);

    session
        .update_source(
            &reloaded,
            Box::new(impasto::ui::text::MonoShaper::default()),
            session::FrameTime::at(100.0),
        )
        .expect("reload while paused");
    assert!(
        !session.wants_frame(),
        "reloaded paused session must not demand extra frames"
    );
    assert_eq!(session.next_wake_ms(), None);

    // First frame returns the cached reload scene without re-arming animation loops.
    let delivered = session.frame(session::FrameTime::at(110.0));
    assert!(delivered.layers.is_some());
    assert!(
        !delivered.again,
        "reload frame delivered while paused must not request another frame"
    );

    // Subsequent paused frame and canvas invalidation stay idle.
    session.test_eval("pingCanvas();").expect("ping paused");
    assert!(!session.wants_frame());
    let still_paused = session.frame(session::FrameTime::at(115.0));
    assert!(!still_paused.again);
    session
        .test_eval("if (counts() !== '1:1:0') throw Error('ran while paused: ' + counts());")
        .expect("reloaded paused counts");

    // Resuming immediately exposes the pending follow-up rAF, timer, and canvas invalidation.
    session.lifecycle(session::Lifecycle::Resumed);
    assert!(session.wants_frame());
    assert_eq!(session.next_wake_ms(), Some(125.0));
    let _ = session.frame(session::FrameTime::at(130.0));
    session
        .test_eval("if (counts() !== '2:2:1') throw Error('after resume: ' + counts());")
        .expect("reloaded resumed counts");
}

#[test]
fn hiding_pressed_inline_child_dispatches_cancel_once_without_next_input() {
    let logs = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
    let record = std::rc::Rc::clone(&logs);
    let source = tsx(r#"
        import { Text, View, mount, signal } from "impasto";
        const clamped = signal(false);
        let chip = null;
        let presses = 0;
        let releases = 0;
        mount(() => (
            <View style={{ width: 240, height: 120 }}>
                <Text
                    class={clamped() ? "line-clamp-1" : ""}
                    style={{ width: clamped() ? 48 : 220 }}
                >
                    alpha beta{" "}
                    <View
                        ref={(n) => { chip = n; }}
                        style={{ width: 24, height: 16 }}
                        onPress={() => { presses += 1; }}
                        onRelease={() => { releases += 1; }}
                    />
                </Text>
            </View>
        ));
        globalThis.logChipCenter = () => {
            const r = chip.sceneRect();
            console.log(`${r.x + r.width / 2},${r.y + r.height / 2}`);
        };
        globalThis.clampText = () => clamped.set(true);
        globalThis.counts = () => `${presses}:${releases}`;
    "#);
    let mut session = impasto_javascript::session::JsSession::open(
        &source,
        "inline-hide-cancel.js",
        impasto::ui::text::MonoShaper::default(),
        Box::new(move |_level, text| record.borrow_mut().push(text.to_owned())),
    )
    .expect("open");
    session.metrics(&metrics());
    let _ = session.frame(session::FrameTime::at(0.0));

    session.test_eval("logChipCenter()").expect("chip center");
    let center = logs.borrow().last().cloned().expect("logged center");
    let (x, y) = center.split_once(',').expect("coords");
    let x: f32 = x.parse().expect("x");
    let y: f32 = y.parse().expect("y");

    let mut down =
        impasto::ui::input::PointerEvent::new(impasto::ui::input::Phase::Down, x, y, 10.0);
    down.kind = impasto::ui::input::PointerKind::Touch;
    session.pointer(down);
    let _ = session.frame(session::FrameTime::at(16.0));
    session
        .test_eval("if (counts() !== '1:0') throw Error('after down: ' + counts()); clampText();")
        .expect("clamp text");

    // Layout hides the pressed inline child; release/cancel must dispatch this frame with no further input.
    let _ = session.frame(session::FrameTime::at(32.0));
    session
        .test_eval("if (counts() !== '1:1') throw Error('after inline hide: ' + counts());")
        .expect("cancel dispatched immediately");

    // Subsequent frame and unrelated pointer move must not emit a duplicate cancel.
    let mut move_away =
        impasto::ui::input::PointerEvent::new(impasto::ui::input::Phase::Move, 200.0, 100.0, 48.0);
    move_away.kind = impasto::ui::input::PointerKind::Mouse;
    session.pointer(move_away);
    let _ = session.frame(session::FrameTime::at(48.0));
    session
        .test_eval("if (counts() !== '1:1') throw Error('duplicate cancel: ' + counts());")
        .expect("single cancel only");
}

#[test]
fn settle_pass_cap_preserves_pending_interaction_gestures() {
    let source = tsx(r#"
        import { View, mount, signal } from "impasto";
        const step = signal(0);
        const shifted = signal(false);
        let leaves = 0;
        let blurs = 0;
        const nodes = [];
        mount(() => (
            <View style={{ width: 300, height: 200 }}>
                <View style={{ flexDirection: "row" }}>
                    {shifted() ? <View style={{ width: 100, height: 24 }} /> : null}
                    <View
                        style={{ width: 50, height: 24 }}
                        onPointerLeave={() => { leaves += 1; }}
                    />
                </View>
                {[0, 1, 2, 3, 4].map((index) => (
                    <View
                        ref={(n) => { nodes[index] = n; }}
                        focusable={true}
                        class={step() > index ? "hidden" : ""}
                        style={{ width: 40, height: 16 }}
                        onBlur={() => {
                            blurs += 1;
                            if (index + 1 < nodes.length) {
                                nodes[index + 1].focus();
                                step.set(index + 2);
                            }
                        }}
                    />
                ))}
            </View>
        ));
        globalThis.startChain = () => {
            nodes[0].focus();
        };
        globalThis.shiftHoverTarget = () => shifted.set(true);
        globalThis.triggerCap = () => step.set(1);
        globalThis.counts = () => `${blurs}:${leaves}`;
    "#);
    let mut session = impasto_javascript::session::JsSession::open(
        &source,
        "settle-cap-pending.js",
        impasto::ui::text::MonoShaper::default(),
        no_log(),
    )
    .expect("open");
    session.metrics(&metrics());
    let _ = session.frame(session::FrameTime::at(0.0));

    // Hover the target at (15, 10) and focus node 0.
    let mut hover =
        impasto::ui::input::PointerEvent::new(impasto::ui::input::Phase::Move, 15.0, 10.0, 10.0);
    hover.kind = impasto::ui::input::PointerKind::Mouse;
    session.pointer(hover);
    session.test_eval("startChain();").expect("focus node 0");
    let _ = session.frame(session::FrameTime::at(16.0));

    // Shift hover target away and queue its Leave in interaction.pending via take_cursor().
    session
        .test_eval("shiftHoverTarget();")
        .expect("shift hover target");
    let _ = session.frame(session::FrameTime::at(32.0));
    let _ = session.take_cursor();

    // Trigger a 5-step blur-hide cascade exceeding MAX_SETTLE_PASSES (= 4).
    session.test_eval("triggerCap();").expect("trigger cap");
    let _ = session.frame(session::FrameTime::at(48.0));

    // Pending hover Leave from take_cursor() must survive the post-cap style queue discard.
    let mut probe =
        impasto::ui::input::PointerEvent::new(impasto::ui::input::Phase::Move, 15.0, 10.0, 64.0);
    probe.kind = impasto::ui::input::PointerKind::Mouse;
    session.pointer(probe);
    let _ = session.frame(session::FrameTime::at(64.0));
    session
        .test_eval(
            "const [b, l] = counts().split(':').map(Number); if (b < 4 || l !== 1) throw Error('unexpected counts: ' + counts());",
        )
        .expect("pending hover leave preserved across settle cap");
}

#[test]
fn motion_derived_chain_disposal_and_bind_motion_auto_cleanup() {
    let source = tsx(r#"
        import {
            View, createFrameClock, mount, signal,
        } from "impasto";
        import { bindMotion, motionValue } from "impasto/motion";

        const show = signal(true);
        let targetNode;
        const autoX = motionValue(0);
        mount(() => (
            <View style={{ width: 100, height: 100 }}>
                <If when={show()}>
                    {() => {
                        let inner;
                        return (
                            <View
                                ref={(n) => {
                                    inner = n;
                                    targetNode = n;
                                    if (n) bindMotion(n, { translateX: autoX });
                                }}
                            />
                        );
                    }}
                </If>
            </View>
        ));

        globalThis.testMotionLeaks = () => {
            const x = motionValue(2);
            const derived = x.add(10).mul(2).clamp(0, 100);
            if (derived.get() !== 24) throw Error("bad derived: " + derived.get());
            derived.dispose();
            // Source remains alive; intermediate add(10) and mul(2) were cascaded cleanly.
            if (x.get() !== 2) throw Error("source disposed prematurely");
            x.dispose();
            return true;
        };

        globalThis.testPartialBindRollback = () => {
            const a = motionValue(10);
            let threw = false;
            try {
                bindMotion(targetNode, { translateX: a, opacity: "invalid" });
            } catch {
                threw = true;
            }
            if (!threw) throw Error("expected TypeError");
            // Updating `a` must not throw or leak.
            a.set(99);
            a.dispose();
            return true;
        };

        globalThis.testBindMotionAutoCleanup = () => {
            autoX.set(50);
            show.set(false);
            autoX.set(100);
            autoX.dispose();
            return true;
        };

        globalThis.testFrameClockMonotonicity = () => {
            const clock = createFrameClock({ maxDtMs: 50 });
            const seen = [];
            const off = clock.subscribe((dt, now) => {
                seen.push([dt, now]);
            });
            clock.step(16);
            clock.step(20);
            clock.pause();
            clock.resume();
            clock.step(10);
            off();
            clock.dispose();
            if (seen.length !== 3) throw Error("expected 3 ticks, got " + seen.length);
            if (seen[0][0] !== 16 || seen[1][0] !== 20 || seen[2][0] !== 10) {
                throw Error("bad dts: " + JSON.stringify(seen));
            }
            return true;
        };
    "#);
    let mut session = impasto_javascript::session::JsSession::open(
        &source,
        "motion-leaks.js",
        impasto::ui::text::MonoShaper::default(),
        Box::new(|_, _| {}),
    )
    .expect("open");
    session.metrics(&metrics());
    session.frame(session::FrameTime::at(0.0));

    session
        .test_eval("if (!testMotionLeaks()) throw Error('leaks');")
        .expect("derived chain cascade disposal");
    session
        .test_eval("if (!testPartialBindRollback()) throw Error('rollback');")
        .expect("partial bind rollback");
    session
        .test_eval("if (!testBindMotionAutoCleanup()) throw Error('autocleanup');")
        .expect("bindMotion auto-cleanup");
    session
        .test_eval("if (!testFrameClockMonotonicity()) throw Error('clock');")
        .expect("frame clock monotonicity");

    // Verify native MotionGraph is completely empty after all disposals!
    let (live_values, active_timelines, pending_resolvers) = session.test_motion_counts();
    assert_eq!(live_values, 0, "native MotionValue slots leaked");
    assert_eq!(active_timelines, 0, "active timelines leaked");
    assert_eq!(pending_resolvers, 0, "Promise GC roots leaked");
}

#[test]
fn motion_bind_scroll_six_channels_validation_and_painted_canvas_compositor_eligibility() {
    let source = tsx(r##"
        import { Canvas, mount, Scroll, View } from "impasto";
        import { bindMotion, bindScroll, interpolate, motionValue } from "impasto/motion";
        const paintY = motionValue(0);
        const heroScale = interpolate(paintY, { inputRange: [-120, 0], outputRange: [1.6, 1], extrapolate: "clamp" });
        let scrollNode;
        let heroNode;
        let unbindScroll = null;

        mount(() => (
            <View style={{ width: 200, height: 200 }}>
                <View ref={(n) => { heroNode = n; if (n) bindMotion(n, { scale: heroScale }); }} style={{ width: 200, height: 80 }}>
                    <Canvas style={{ width: 200, height: 80 }} draw={(ctx) => { ctx.fillStyle = "#0a84ff"; ctx.fillRect(0, 0, 200, 80); }} />
                </View>
                <Scroll
                    ref={(n) => {
                        scrollNode = n;
                        if (n) unbindScroll = bindScroll(n, paintY, { axis: "y", includeOverscroll: true });
                    }}
                    style={{ width: 200, height: 120 }}
                >
                    <View style={{ width: 200, height: 600 }} />
                </Scroll>
            </View>
        ));

        globalThis.verifyBindScrollValidation = () => {
            const mv = motionValue(0);
            let threwBadAxis = false;
            try { bindScroll(scrollNode, mv, { axis: "bogus" }); } catch { threwBadAxis = true; }
            let threwCombo = false;
            try { bindScroll(scrollNode, mv, { axis: "overscrollY", includeOverscroll: true }); } catch { threwCombo = true; }
            let threwNonScroll = false;
            try { bindScroll(heroNode, mv, { axis: "y" }); } catch { threwNonScroll = true; }
            const u1 = bindScroll(scrollNode, mv, { axis: "overscrollY" });
            u1();
            u1(); // idempotent
            mv.dispose();
            if (!threwBadAxis || !threwCombo || !threwNonScroll) {
                throw Error("missing validation error");
            }
            return paintY.get();
        };

        globalThis.cleanupAll = () => {
            if (unbindScroll) unbindScroll();
            heroScale.dispose();
            paintY.dispose();
        };
    "##);
    let mut session = impasto_javascript::session::JsSession::open(
        &source,
        "bind-scroll-6ch.js",
        impasto::ui::text::MonoShaper::default(),
        Box::new(|_, _| {}),
    )
    .expect("open");
    session.metrics(&metrics());
    session.frame(session::FrameTime::at(0.0));
    session.frame(session::FrameTime::at(16.0));

    session
        .test_eval("verifyBindScrollValidation();")
        .expect("bindScroll validation");

    // Trigger a phased scroll fling inside the Scroll container; the already-painted onscreen Canvas
    // inside heroNode MUST NOT block off-thread compositor eligibility.
    session.pointer(impasto::ui::input::PointerEvent::wheel_with_phase(
        100.0,
        140.0,
        24.0,
        0.0,
        60.0,
        impasto::ui::input::ScrollPhase::Began,
    ));
    session.frame(session::FrameTime::at(24.0));
    session.pointer(impasto::ui::input::PointerEvent::wheel_with_phase(
        100.0,
        140.0,
        40.0,
        0.0,
        80.0,
        impasto::ui::input::ScrollPhase::Changed,
    ));
    session.frame(session::FrameTime::at(40.0));
    session.pointer(impasto::ui::input::PointerEvent::wheel_with_phase(
        100.0,
        140.0,
        56.0,
        0.0,
        0.0,
        impasto::ui::input::ScrollPhase::Ended,
    ));
    let out = session.frame(session::FrameTime::at(56.0));
    if let Some(layers) = out.layers.as_deref() {
        assert_eq!(
            session.compositor_eligibility(&layers.tracks),
            Ok(()),
            "already-painted onscreen Canvas should not block scroll compositor eligibility"
        );
    }

    session.test_eval("cleanupAll();").expect("cleanup");
    let (live_values, active_timelines, pending_resolvers) = session.test_motion_counts();
    assert_eq!(live_values, 0);
    assert_eq!(active_timelines, 0);
    assert_eq!(pending_resolvers, 0);
}
