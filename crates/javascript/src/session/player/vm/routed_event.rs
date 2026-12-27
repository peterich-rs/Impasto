//! Native QuickJS classes for base, keyboard, and pointer routed UI events.

use std::cell::Cell;

use super::js::{self, Ctx, IntoJs, Value};
use super::kernel::{ClassBuilder, ClassToken, InstanceHandle};

fn number<'js>(ctx: &Ctx<'js>, number: impl Into<f64>) -> Value<'js> {
    Value::new_float(ctx.clone(), number.into())
}

pub(super) struct RoutedEventBase {
    pub(super) target: u64,
    pub(super) current_target: Cell<u64>,
    pub(super) local_x: Cell<f32>,
    pub(super) local_y: Cell<f32>,
    pub(super) stopped: Cell<bool>,
    pub(super) prevented: Cell<bool>,
}

struct RoutedEventData {
    base: RoutedEventBase,
}

struct KeyRoutedEventData {
    base: RoutedEventBase,
    key: Box<str>,
}

struct PointerRoutedEventData {
    base: RoutedEventBase,
    pointer: impasto::ui::input::PointerEvent,
}

fn add_base_routed_event_members<S: 'static>(
    builder: ClassBuilder<S>,
    base_of: fn(&S) -> &RoutedEventBase,
) -> ClassBuilder<S> {
    builder
        .method("stopPropagation", move |ctx, inst, _| {
            inst.borrow(ctx, |data, _| {
                base_of(data).stopped.set(true);
                Ok(Value::new_undefined(ctx.clone()))
            })
        })
        .method("preventDefault", move |ctx, inst, _| {
            inst.borrow(ctx, |data, _| {
                base_of(data).prevented.set(true);
                Ok(Value::new_undefined(ctx.clone()))
            })
        })
        .getter("defaultPrevented", move |ctx, inst| {
            inst.borrow(ctx, |data, _| {
                Ok(Value::new_bool(ctx.clone(), base_of(data).prevented.get()))
            })
        })
        .getter("target", move |ctx, inst| {
            inst.borrow(ctx, |data, _| Ok(number(ctx, base_of(data).target as f64)))
        })
        .getter("currentTarget", move |ctx, inst| {
            inst.borrow(ctx, |data, _| {
                Ok(number(ctx, base_of(data).current_target.get() as f64))
            })
        })
        .getter("localX", move |ctx, inst| {
            inst.borrow(ctx, |data, _| Ok(number(ctx, base_of(data).local_x.get())))
        })
        .getter("localY", move |ctx, inst| {
            inst.borrow(ctx, |data, _| Ok(number(ctx, base_of(data).local_y.get())))
        })
}

enum LiveRoutedEventInner {
    Base(InstanceHandle<RoutedEventData>),
    Key(InstanceHandle<KeyRoutedEventData>),
    Pointer(InstanceHandle<PointerRoutedEventData>),
}

pub(super) struct LiveRoutedEvent(LiveRoutedEventInner);

impl LiveRoutedEvent {
    pub(super) fn instantiate<'js>(
        ctx: &Ctx<'js>,
        target: u64,
        pointer: Option<impasto::ui::input::PointerEvent>,
        key: Option<&str>,
    ) -> js::Result<(Value<'js>, Self)> {
        let base = RoutedEventBase {
            target,
            current_target: Cell::new(target),
            local_x: Cell::new(0.0),
            local_y: Cell::new(0.0),
            stopped: Cell::new(false),
            prevented: Cell::new(false),
        };
        match (pointer, key) {
            (Some(pointer), maybe_key) => {
                let token = ClassToken::<PointerRoutedEventData>::of(ctx)?;
                let (val, weak) =
                    token.instantiate_with_ref(ctx, PointerRoutedEventData { base, pointer })?;
                if let Some(key_str) = maybe_key
                    && let Some(obj) = val.as_object()
                {
                    obj.set("key", key_str)?;
                }
                let handle = weak.upgrade().ok_or(js::Error::Unknown)?;
                Ok((val, Self(LiveRoutedEventInner::Pointer(handle))))
            }
            (None, Some(key_str)) => {
                let token = ClassToken::<KeyRoutedEventData>::of(ctx)?;
                let (val, weak) = token.instantiate_with_ref(
                    ctx,
                    KeyRoutedEventData {
                        base,
                        key: Box::from(key_str),
                    },
                )?;
                let handle = weak.upgrade().ok_or(js::Error::Unknown)?;
                Ok((val, Self(LiveRoutedEventInner::Key(handle))))
            }
            (None, None) => {
                let token = ClassToken::<RoutedEventData>::of(ctx)?;
                let (val, weak) = token.instantiate_with_ref(ctx, RoutedEventData { base })?;
                let handle = weak.upgrade().ok_or(js::Error::Unknown)?;
                Ok((val, Self(LiveRoutedEventInner::Base(handle))))
            }
        }
    }

    pub(super) fn set_current(&self, ctx: &Ctx<'_>, id: u64, x: f32, y: f32) -> js::Result<()> {
        let apply = |base: &RoutedEventBase| {
            base.current_target.set(id);
            base.local_x.set(x);
            base.local_y.set(y);
            Ok(())
        };
        match &self.0 {
            LiveRoutedEventInner::Base(h) => h.borrow(ctx, |d, _| apply(&d.base)),
            LiveRoutedEventInner::Key(h) => h.borrow(ctx, |d, _| apply(&d.base)),
            LiveRoutedEventInner::Pointer(h) => h.borrow(ctx, |d, _| apply(&d.base)),
        }
    }

    pub(super) fn is_stopped(&self, ctx: &Ctx<'_>) -> js::Result<bool> {
        match &self.0 {
            LiveRoutedEventInner::Base(h) => h.borrow(ctx, |d, _| Ok(d.base.stopped.get())),
            LiveRoutedEventInner::Key(h) => h.borrow(ctx, |d, _| Ok(d.base.stopped.get())),
            LiveRoutedEventInner::Pointer(h) => h.borrow(ctx, |d, _| Ok(d.base.stopped.get())),
        }
    }

    pub(super) fn is_prevented(&self, ctx: &Ctx<'_>) -> js::Result<bool> {
        match &self.0 {
            LiveRoutedEventInner::Base(h) => h.borrow(ctx, |d, _| Ok(d.base.prevented.get())),
            LiveRoutedEventInner::Key(h) => h.borrow(ctx, |d, _| Ok(d.base.prevented.get())),
            LiveRoutedEventInner::Pointer(h) => h.borrow(ctx, |d, _| Ok(d.base.prevented.get())),
        }
    }
}

pub(super) fn install_routed_event_class(ctx: &Ctx<'_>) -> js::Result<()> {
    use impasto::ui::input::{Button, Modifiers, Phase, PointerKind};

    add_base_routed_event_members(ClassBuilder::<RoutedEventData>::new("RoutedEvent"), |d| {
        &d.base
    })
    .build(ctx)?;

    add_base_routed_event_members(ClassBuilder::<KeyRoutedEventData>::new("KeyEvent"), |d| {
        &d.base
    })
    .getter("key", |ctx, inst| {
        inst.borrow(ctx, |data, _| (&*data.key).into_js(ctx))
    })
    .build(ctx)?;

    add_base_routed_event_members(
        ClassBuilder::<PointerRoutedEventData>::new("PointerEvent"),
        |d| &d.base,
    )
    .getter("pointerId", |ctx, inst| {
        inst.borrow(ctx, |data, _| {
            Ok(number(ctx, data.pointer.pointer.0 as f64))
        })
    })
    .getter("pointerType", |ctx, inst| {
        inst.borrow(ctx, |data, _| {
            match data.pointer.kind {
                PointerKind::Mouse => "mouse",
                PointerKind::Touch => "touch",
                PointerKind::Pen => "pen",
                PointerKind::Trackpad => "trackpad",
            }
            .into_js(ctx)
        })
    })
    .getter("button", |ctx, inst| {
        inst.borrow(ctx, |data, _| {
            let button = match data.pointer.button {
                Button::None => -1,
                Button::Primary => 0,
                Button::Auxiliary => 1,
                Button::Secondary => 2,
            };
            Ok(Value::new_int(ctx.clone(), button))
        })
    })
    .getter("buttons", |ctx, inst| {
        inst.borrow(ctx, |data, _| {
            Ok(Value::new_int(
                ctx.clone(),
                i32::from(data.pointer.buttons.bits()),
            ))
        })
    })
    .getter("sceneX", |ctx, inst| {
        inst.borrow(ctx, |data, _| Ok(number(ctx, data.pointer.x)))
    })
    .getter("sceneY", |ctx, inst| {
        inst.borrow(ctx, |data, _| Ok(number(ctx, data.pointer.y)))
    })
    .getter("cancelled", |ctx, inst| {
        inst.borrow(ctx, |data, _| {
            Ok(Value::new_bool(
                ctx.clone(),
                data.pointer.phase == Phase::Cancel,
            ))
        })
    })
    .getter("shiftKey", |ctx, inst| {
        inst.borrow(ctx, |data, _| {
            Ok(Value::new_bool(
                ctx.clone(),
                data.pointer.modifiers.contains(Modifiers::SHIFT),
            ))
        })
    })
    .getter("ctrlKey", |ctx, inst| {
        inst.borrow(ctx, |data, _| {
            Ok(Value::new_bool(
                ctx.clone(),
                data.pointer.modifiers.contains(Modifiers::CONTROL),
            ))
        })
    })
    .getter("altKey", |ctx, inst| {
        inst.borrow(ctx, |data, _| {
            Ok(Value::new_bool(
                ctx.clone(),
                data.pointer.modifiers.contains(Modifiers::ALT),
            ))
        })
    })
    .getter("metaKey", |ctx, inst| {
        inst.borrow(ctx, |data, _| {
            Ok(Value::new_bool(
                ctx.clone(),
                data.pointer.modifiers.contains(Modifiers::META),
            ))
        })
    })
    .build(ctx)?;
    Ok(())
}

#[cfg(test)]
#[allow(
    clippy::expect_used,
    clippy::unwrap_used,
    reason = "unit tests assert routed event invariants"
)]
mod tests {
    use std::cell::RefCell;
    use std::rc::Rc;

    use impasto::session::{FrameTime, InputEvent, Key, KeyPress, Metrics, Session};
    use impasto::ui::input::{Phase, PointerEvent};
    use impasto::ui::semantics::SemanticsAction;
    use impasto::ui::text::MonoShaper;

    use crate::session::JsSession;

    #[test]
    fn non_pointer_events_omit_pointer_properties_while_pointer_events_expose_them() {
        let log: Rc<RefCell<Vec<String>>> = Rc::new(RefCell::new(Vec::new()));
        let log_sink = Rc::clone(&log);
        let code = r#"
            import { View, mount } from "impasto";
            globalThis.retained = [];
            mount(() =>
                View({
                    role: "button",
                    accessibilityLabel: "probe",
                    focusable: true,
                    autoFocus: true,
                    style: { width: 200, height: 200 },
                    onKeyDown: (e) => {
                        globalThis.retained.push(e);
                        console.log(
                            `keydown:key=${"key" in e}:${e.key}:sceneX=${"sceneX" in e}:pid=${"pointerId" in e}`
                        );
                    },
                    onKeyUp: (k, e) => {
                        globalThis.retained.push(e);
                        console.log(
                            `keyup:arg=${k}:key=${"key" in e}:sceneX=${"sceneX" in e}:pid=${"pointerId" in e}`
                        );
                    },
                    onClick: (e) => {
                        globalThis.retained.push(e);
                        if ("sceneX" in e) {
                            console.log(`click:pointer:${e.sceneX},${e.sceneY}:key=${"key" in e}`);
                        } else {
                            console.log(
                                `click:nonpointer:sceneX=${"sceneX" in e}:pid=${"pointerId" in e}:key=${"key" in e}`
                            );
                        }
                    },
                    onPointerDown: (e) => {
                        globalThis.retained.push(e);
                        if (e.sceneX > 100) {
                            e.preventDefault();
                        }
                        console.log(
                            `pdown:sceneX=${"sceneX" in e}:${e.sceneX},${e.sceneY}:prevented=${e.defaultPrevented}:key=${"key" in e}`
                        );
                    },
                })
            );
        "#;

        let mut session = JsSession::open(
            code,
            "event-narrowing.js",
            MonoShaper::default(),
            Box::new(move |_, line| log_sink.borrow_mut().push(line.to_owned())),
        )
        .expect("open session");
        session.metrics(&Metrics::new(200.0, 200.0, 1.0));
        let _ = session.frame(FrameTime::at(16.0));
        let sem_node = session
            .semantics()
            .expect("initial semantics")
            .nodes
            .into_iter()
            .find(|n| n.label == "probe")
            .expect("semantic button node")
            .id;

        // 1. Programmatic accessibility Click BEFORE any pointer sample exists (`last_pointer == None`).
        session.semantics_action(SemanticsAction::Activate(sem_node));
        // 2. Keyboard KeyDown + KeyUp (still no pointer sample).
        session.input(InputEvent::Key(KeyPress::new(Key::Char('k'))));
        session.input(InputEvent::KeyUp(KeyPress::new(Key::Char('k'))));
        // 3. Real pointer down + up (triggers `onPointerDown` and pointer-backed `onClick`),
        //    followed by a second pointer down at x=120 to verify `preventDefault()`.
        session.pointer(PointerEvent::new(Phase::Down, 42.0, 84.0, 32.0));
        session.pointer(PointerEvent::new(Phase::Up, 42.0, 84.0, 48.0));
        session.pointer(PointerEvent::new(Phase::Down, 120.0, 84.0, 64.0));
        session.pointer(PointerEvent::new(Phase::Up, 120.0, 84.0, 80.0));
        let _ = session.frame(FrameTime::at(80.0));

        assert!(
            session.take_faults().is_empty(),
            "unexpected runtime faults"
        );
        assert_eq!(
            *log.borrow(),
            vec![
                "click:nonpointer:sceneX=false:pid=false:key=false",
                "keydown:key=true:k:sceneX=false:pid=false",
                "keyup:arg=k:key=true:sceneX=false:pid=false",
                "pdown:sceneX=true:42,84:prevented=false:key=false",
                "click:pointer:42,84:key=false",
                "pdown:sceneX=true:120,84:prevented=true:key=false",
            ]
        );

        // Exercise GC while retaining instances of all 3 native classes and verify getters remain valid.
        session.test_collect_garbage().expect("gc with retained");
        session
            .test_eval(
                r#"
                if (globalThis.retained.length !== 6) throw new Error("missing retained");
                if ("sceneX" in globalThis.retained[0]) throw new Error("base leaked sceneX");
                if (globalThis.retained[1].key !== "k" || "sceneX" in globalThis.retained[1]) {
                    throw new Error("key leaked sceneX");
                }
                if (globalThis.retained[3].sceneX !== 42 || !globalThis.retained[5].defaultPrevented) {
                    throw new Error("pointer getter broken after GC");
                }
                "#,
            )
            .expect("retained getters after GC");

        // Drop VM with retained native event instances across all 3 classes to exercise finalizers.
        drop(session);
    }

    #[test]
    fn routed_event_handles_exceptions_gc_and_vm_recreation() {
        fn exercise_vm_cycle() {
            let log: Rc<RefCell<Vec<String>>> = Rc::new(RefCell::new(Vec::new()));
            let log_sink = Rc::clone(&log);
            let code = r#"
                import { View, mount } from "impasto";
                let shouldThrow = true;
                let node;
                mount(() => {
                    node = View({
                        focusable: true,
                        style: { width: 100, height: 100 },
                        onKeyDown: (e) => {
                            const k = e.key;
                            if (shouldThrow) {
                                shouldThrow = false;
                                throw new Error(`boom:${k}`);
                            }
                            e.stopPropagation();
                            console.log(`recovered:${k}:${"sceneX" in e}`);
                        },
                        onPointerDown: (e) => {
                            console.log(`ptr:${e.sceneX},${e.button},${e.pointerType}`);
                        },
                    });
                    return node;
                });
                globalThis.focusBtn = () => node.focus();
            "#;
            let mut session = JsSession::open(
                code,
                "event-lifecycle.js",
                MonoShaper::default(),
                Box::new(move |level, line| log_sink.borrow_mut().push(format!("{level}:{line}"))),
            )
            .expect("open session");
            session.metrics(&Metrics::new(100.0, 100.0, 1.0));
            let _ = session.frame(FrameTime::at(16.0));
            session.test_eval("focusBtn()").expect("focus node");

            // Throwing inside route_event takes the early-return error path and records a fault + error log.
            session.input(InputEvent::Key(KeyPress::new(Key::Char('x'))));
            let faults = session.take_faults();
            assert_eq!(faults.len(), 1);
            assert!(faults[0].message.contains("boom:x"), "faults: {faults:?}");
            log.borrow_mut().clear();

            // Collect garbage after early-return drop of unretained event object, then dispatch again.
            session.test_collect_garbage().expect("gc after throw");
            session.input(InputEvent::Key(KeyPress::new(Key::Char('y'))));
            session.pointer(PointerEvent::new(Phase::Down, 10.0, 20.0, 32.0));
            assert!(session.take_faults().is_empty());
            assert_eq!(
                *log.borrow(),
                vec!["0:recovered:y:false", "0:ptr:10,0,mouse"]
            );
        }

        exercise_vm_cycle();
        exercise_vm_cycle();
        std::thread::spawn(exercise_vm_cycle)
            .join()
            .expect("worker thread VM cycle");
    }
}
