use engine::scene::Command;
use engine::session;
use engine::text::test_support::mono_text;
use session::{
    EventType, ImmediateExec, IoEvent, Method, Module, ModuleConfig, ModuleRegistry, PluginResult,
    PluginValue,
};
use session::{Metrics, Session};

use super::{Error, open};

const LINKING_EVENTS: &[EventType] = &[EventType {
    name: "url",
    payload: "{ url: string }",
}];

type PluginCompletions = std::sync::Arc<std::sync::Mutex<Vec<(u64, PluginResult)>>>;

fn no_log() -> super::ConsoleLog {
    Box::new(|level, line| {
        if std::env::var("IMPASTO_TEST_LOG").is_ok() {
            eprintln!("[js {level}] {line}");
        }
    })
}

fn test_host() -> (ModuleConfig, PluginCompletions) {
    test_host_with_launch_url(None)
}

fn test_host_with_launch_url(url: Option<String>) -> (ModuleConfig, PluginCompletions) {
    use std::sync::{Arc, Mutex};
    let clipboard = Arc::new(Mutex::new(String::new()));
    let app_state = session::shared("active".to_owned());
    let launch_url = session::shared(url);
    let pending = Arc::new(Mutex::new(Vec::new()));
    let settle = {
        let pending = Arc::clone(&pending);
        Arc::new(move |token: u64| {
            let pending = Arc::clone(&pending);
            session::Settle::new(move |result| {
                pending
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner())
                    .push((token, result));
            })
        }) as Arc<dyn Fn(u64) -> session::Settle + Send + Sync>
    };
    let config = ModuleConfig {
        asset_reader: None,
        platform_view_capabilities: None,
        registry: Arc::new(ModuleRegistry::new(vec![
            Module {
                name: "Clipboard",
                exports: session::ModuleExports {
                    object: true,
                    ..Default::default()
                },
                specifier: "@impasto/clipboard/native",
                methods: vec![
                    Method::sync("getString", {
                        let clipboard = Arc::clone(&clipboard);
                        move |_| {
                            Ok(PluginValue::Str(
                                clipboard
                                    .lock()
                                    .unwrap_or_else(|poisoned| poisoned.into_inner())
                                    .clone(),
                            ))
                        }
                    }),
                    Method::sync("setString", {
                        let clipboard = Arc::clone(&clipboard);
                        move |args| {
                            let text = match args.first() {
                                Some(PluginValue::Str(text)) => text.clone(),
                                _ => String::new(),
                            };
                            *clipboard
                                .lock()
                                .unwrap_or_else(|poisoned| poisoned.into_inner()) = text;
                            Ok(PluginValue::Null)
                        }
                    }),
                ],
            },
            Module {
                name: "AppState",
                exports: session::ModuleExports {
                    events: &[EventType {
                        name: "change",
                        payload: "string",
                    }],
                    ..Default::default()
                },
                specifier: "@impasto/app-state",
                methods: vec![Method::sync("getCurrentState", {
                    let app_state = Arc::clone(&app_state);
                    move |_| Ok(PluginValue::Str(session::shared_read(&app_state)))
                })],
            },
            Module {
                name: "Echo",
                exports: Default::default(),
                specifier: "@impasto/echo",
                methods: vec![
                    Method::sync("fail", |_| Err("boom from host".into())),
                    Method::promise("later", |args, settle, exec| {
                        let value = match args.first() {
                            Some(PluginValue::Str(text)) => text.clone(),
                            _ => String::new(),
                        };
                        exec.now(settle, PluginResult::Done(PluginValue::Str(value)));
                    }),
                ],
            },
            Module {
                name: "Linking",
                exports: session::ModuleExports {
                    object: true,
                    events: LINKING_EVENTS,
                    ..Default::default()
                },
                specifier: "@impasto/linking/native",
                methods: vec![Method::sync("getInitialURL", {
                    let launch_url = Arc::clone(&launch_url);
                    move |_| {
                        Ok(match session::shared_read(&launch_url) {
                            Some(url) => PluginValue::Str(url),
                            None => PluginValue::Null,
                        })
                    }
                })],
            },
        ])),
        exec: Arc::new(ImmediateExec),
        settle,
        post_delivery: None,
        transport_clock: None,
        script_execution: Default::default(),
    };
    (config, pending)
}

fn drain_plugin(session: &mut dyn Session, pending: &std::sync::Mutex<Vec<(u64, PluginResult)>>) {
    let events: Vec<_> = pending
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .drain(..)
        .collect();
    for (token, result) in events {
        session.io_event(IoEvent::Plugin { token, result });
    }
}

fn metrics() -> Metrics {
    Metrics::new(320.0, 180.0, 1.0)
}

fn visit_commands<'a>(
    frame: &'a session::FrameOutput,
    visit: &mut dyn FnMut(&'a Command, f32, f32),
) {
    let Some(tree) = frame.layers.as_deref() else {
        return;
    };
    fn walk<'a>(
        tree: &'a engine::scene::LayerTree,
        id: engine::scene::LayerId,
        tx: f32,
        ty: f32,
        visit: &mut dyn FnMut(&'a Command, f32, f32),
    ) {
        let Some(layer) = tree.layers.get(id.0 as usize) else {
            return;
        };
        let (mut next_x, mut next_y) = (tx, ty);
        match layer.kind {
            engine::scene::LayerKind::Offset { x, y } => {
                next_x += x;
                next_y += y;
            }
            engine::scene::LayerKind::Transform {
                translate_x,
                translate_y,
                ..
            } => {
                next_x += translate_x;
                next_y += translate_y;
            }
            engine::scene::LayerKind::Picture { picture } => {
                if let Some(picture) = tree.picture(picture) {
                    let origin_x = next_x + picture.origin.0;
                    let origin_y = next_y + picture.origin.1;
                    for command in picture.commands().iter() {
                        visit(command, origin_x, origin_y);
                    }
                }
            }
            _ => {}
        }
        let mut child = layer.first_child;
        while let Some(id) = child {
            walk(tree, id, next_x, next_y, visit);
            child = tree.layers.get(id.0 as usize).and_then(|layer| layer.next);
        }
    }
    let mut id = Some(tree.root);
    while let Some(current) = id {
        walk(tree, current, 0.0, 0.0, visit);
        id = tree
            .layers
            .get(current.0 as usize)
            .and_then(|layer| layer.next);
    }
}

fn texts(frame: &session::FrameOutput) -> Vec<String> {
    let mut found = Vec::new();
    visit_commands(frame, &mut |command, _, _| {
        if let Command::Text {
            shaped: Some(shaped),
            ..
        } = command
        {
            found.push(mono_text(shaped));
        }
    });
    found
}

fn pump_first(session: &mut dyn Session) -> session::FrameOutput {
    let mut frame = session.frame(session::FrameTime::at(0.0));
    for step in 0..16 {
        if frame.layers.is_some() {
            break;
        }
        frame = session.frame(session::FrameTime::at(f64::from(step) * 16.0));
    }
    frame
}

#[test]
fn drop_releases_unfired_timer() {
    let session = open(
            "const captured = { text: 'held' }; setTimeout(() => console.log(captured.text), 60000); setInterval(() => {}, 60000); requestAnimationFrame(() => {});",
            "drop-timer.js", engine::text::MonoShaper::default(), no_log(),
        ).expect("open timers");
    drop(session);
}

#[test]
fn open_runs_entry_before_frame_flushes_timers() {
    let logs = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
    let record = std::rc::Rc::clone(&logs);
    let source = r#"
            console.log("sync");
            Promise.resolve().then(function () { console.log("job"); });
            setTimeout(function () { console.log("timer"); }, 0);
            requestAnimationFrame(function () { console.log("raf"); });
            console.log("sync-after");
        "#;
    let mut session = super::open_with_config(
        source,
        "order.js",
        engine::text::MonoShaper::default(),
        Box::new(move |_level, text| record.borrow_mut().push(text.to_owned())),
        ModuleConfig::disconnected(),
    )
    .expect("open");
    assert_eq!(
        logs.borrow().as_slice(),
        ["sync", "sync-after", "job"],
        "entry microtask runs during open; timers and raf wait for a frame"
    );
    session.frame(session::FrameTime::at(0.0));
    assert_eq!(
        logs.borrow().as_slice(),
        ["sync", "sync-after", "job", "timer", "raf"],
    );
    drop(session);
}

#[test]
fn module_commands_and_microtasks_keep_the_previous_frame_clock() {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicI64, Ordering};

    let logs = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
    let record = std::rc::Rc::clone(&logs);
    let (send, completions) = std::sync::mpsc::channel();
    let clock = Arc::new(AtomicI64::new(100));
    let host_clock = Arc::clone(&clock);
    let config = ModuleConfig {
        registry: Arc::new(ModuleRegistry::new(vec![Module {
            name: "Draft",
            specifier: "@impasto/draft",
            exports: session::ModuleExports {
                events: &[EventType {
                    name: "command",
                    payload: "null",
                }],
                ..session::ModuleExports::default()
            },
            methods: vec![Method::promise("save", |_, settle, exec| {
                exec.now(settle, PluginResult::Done(PluginValue::Null));
            })],
        }])),
        transport_clock: Some(Arc::new(move || host_clock.load(Ordering::Relaxed))),
        script_execution: Default::default(),
        post_delivery: Some(Arc::new(move |delivery| {
            send.send(delivery).expect("post save completion");
        })),
        ..ModuleConfig::disconnected()
    };
    let mut session = super::open_with_config(
        r#"
                import {save, addEventListener} from '@impasto/draft';
                console.log("entry:" + performance.now());
                addEventListener("command", () => {
                    console.log("command:" + performance.now());
                    Promise.resolve().then(() => console.log("job:" + performance.now()));
                    setTimeout(() => console.log("timer:" + performance.now()), 0);
                    save().then(() => console.log("saved"), error => console.log(error.message));
                });
            "#,
        "module-clock.js",
        engine::text::MonoShaper::default(),
        Box::new(move |_level, text| record.borrow_mut().push(text.to_owned())),
        config,
    )
    .expect("open");

    session.frame(session::FrameTime::at(100.0));
    clock.store(60_100, Ordering::Relaxed);
    session.io_event(IoEvent::Host(javascript::host::HostEvent {
        module: "Draft".into(),
        event: "command".into(),
        payload: PluginValue::Null,
    }));
    assert_eq!(logs.borrow().as_slice(), ["entry:0", "command:0"]);
    session.frame(session::FrameTime::at(60_100.0));
    session.io_delivery(completions.try_recv().expect("save completed"));
    session.frame(session::FrameTime::at(60_116.0));
    assert_eq!(
        logs.borrow().as_slice(),
        ["entry:0", "command:0", "job:0", "timer:60000", "saved"]
    );
}

#[test]
fn routed_completion_requires_the_live_generation() {
    use std::sync::Arc;

    let logs = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
    let record = std::rc::Rc::clone(&logs);
    let (send, completions) = std::sync::mpsc::channel();
    let config = ModuleConfig {
        registry: Arc::new(ModuleRegistry::new(vec![Module {
            name: "Probe",
            specifier: "@impasto/probe",
            exports: Default::default(),
            methods: vec![Method::promise("ping", |_, settle, _| {
                settle.send(PluginResult::Done(PluginValue::Str("ok".into())));
            })],
        }])),
        post_delivery: Some(Arc::new(move |delivery| {
            send.send(delivery).expect("post delivery");
        })),
        ..ModuleConfig::disconnected()
    };
    let mut session = super::open_program(
        br#"
                import { ping } from "@impasto/probe";
                ping().then(value => console.log("opened:" + value));
            "#,
        "routed-plugin.js",
        engine::text::MonoShaper::default(),
        Box::new(move |_level, text| record.borrow_mut().push(text.to_owned())),
        config,
    )
    .expect("open");
    let valid = completions.try_recv().expect("posted completion");
    let wrong_gen = session::Delivery {
        runtime: session::RuntimeKey {
            instance: valid.runtime.instance,
            generation: valid.runtime.generation + 1,
        },
        event: IoEvent::Plugin {
            token: valid.event.id().expect("token"),
            result: PluginResult::Done(PluginValue::Str("stale".into())),
        },
        credit: None,
    };
    session.io_delivery(wrong_gen);
    session.frame(session::FrameTime::at(0.0));
    assert!(logs.borrow().is_empty());
    session.io_delivery(valid);
    session.frame(session::FrameTime::at(16.0));
    assert_eq!(logs.borrow().as_slice(), ["opened:ok"]);
}

#[test]
fn module_listener_mutations_take_effect_after_the_snapshot() {
    let logs = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
    let record = std::rc::Rc::clone(&logs);
    let (host, _pending) = test_host();
    let mut session = super::JsSession::open_with(
        r#"
                import { addEventListener, removeEventListener } from "@impasto/linking/native";
                const later = ({url}) => console.log("later:" + url);
                const duplicate = ({url}) => console.log("duplicate:" + url);
                const first = (event) => {
                    console.log("first:" + event.url);
                    event.url = "mutated";
                    removeEventListener("url", first);
                    removeEventListener("url", duplicate);
                    addEventListener("url", later);
                    throw new Error("the UI continues through the snapshot");
                };
                addEventListener("url", first);
                addEventListener("url", duplicate);
                addEventListener("url", duplicate);
            "#,
        "module-snapshot.js",
        engine::text::MonoShaper::default(),
        Box::new(move |_level, text| record.borrow_mut().push(text.to_owned())),
        host,
    )
    .expect("open");
    session.io_event(IoEvent::Host(javascript::host::HostEvent {
        module: "Linking".into(),
        event: "url".into(),
        payload: PluginValue::Map(vec![(
            "url".into(),
            PluginValue::Str("impasto://first".into()),
        )]),
    }));
    session.io_event(IoEvent::Host(javascript::host::HostEvent {
        module: "Linking".into(),
        event: "url".into(),
        payload: PluginValue::Map(vec![(
            "url".into(),
            PluginValue::Str("impasto://second".into()),
        )]),
    }));
    assert_eq!(
        logs.borrow().as_slice(),
        [
            "first:impasto://first",
            "duplicate:impasto://first",
            "duplicate:impasto://first",
            "later:impasto://second",
        ]
    );
}

#[test]
fn unknown_io_completion_is_ignored_and_drop_discards_pending_promise() {
    let logs = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
    let record = std::rc::Rc::clone(&logs);
    let (host, _pending) = test_host();
    let mut session = super::JsSession::open_with(
        r#"
            import { later } from "@impasto/echo";
            later("pending").then(v => console.log("ok:" + v), err => console.log("fail:" + err));
        "#,
        "pending-promise.js",
        engine::text::MonoShaper::default(),
        Box::new(move |_level, text| record.borrow_mut().push(text.to_owned())),
        host,
    )
    .expect("open");
    assert!(logs.borrow().is_empty());
    session.io_event(IoEvent::Plugin {
        token: 99,
        result: PluginResult::Failed {
            message: "late".into(),
        },
    });
    session.io_event(IoEvent::NativeStream {
        id: 99,
        event: javascript::host::StreamEvent::Failed("late".into()),
    });
    assert!(logs.borrow().is_empty());
    drop(session);
    assert!(logs.borrow().is_empty());
}

#[test]
fn timer_kind_cancel_delay_and_origin_stay_on_the_frame_clock() {
    let logs = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
    let record = std::rc::Rc::clone(&logs);
    let mut session = open(
            r#"
            var raf = requestAnimationFrame(function (value) { console.log("raf:" + value); }, 0, "argument");
            var timeout = setTimeout(function () { console.log("timeout"); }, -5);
            var interval = setInterval(function () { console.log("interval"); }, 0);
            clearTimeout(interval);
            clearInterval(timeout);
            clearTimeout(raf);
            cancelAnimationFrame(timeout);
            setTimeout(function () {
                console.log("nested");
                setTimeout(function () { console.log("inner"); }, 0);
            }, 0);
            console.log("now:" + performance.now());
            "#,
            "timers.js",
            engine::text::MonoShaper::default(),
            Box::new(move |_level, text| record.borrow_mut().push(text.to_owned())),
        )
        .expect("open");
    assert_eq!(logs.borrow().as_slice(), ["now:0"]);
    session.frame(session::FrameTime::at(16.0));
    assert_eq!(
        logs.borrow().as_slice(),
        ["now:0", "timeout", "interval", "nested", "raf:argument"]
    );
    session.frame(session::FrameTime::at(32.0));
    assert_eq!(
        logs.borrow().as_slice(),
        [
            "now:0",
            "timeout",
            "interval",
            "nested",
            "raf:argument",
            "interval",
            "inner"
        ]
    );
}

#[test]
fn host_argument_getter_can_call_another_module_method() {
    let logs = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
    let record = std::rc::Rc::clone(&logs);
    let nested = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let nested_for_ping = std::sync::Arc::clone(&nested);
    let config = ModuleConfig {
        registry: std::sync::Arc::new(ModuleRegistry::new(vec![Module {
            name: "Probe",
            exports: Default::default(),
            specifier: "@impasto/probe",
            methods: vec![
                Method::sync("read", |args| match args.first() {
                    Some(PluginValue::Map(pairs)) => Ok(pairs
                        .iter()
                        .find(|(key, _)| key == "n")
                        .map(|(_, value)| value.clone())
                        .unwrap_or(PluginValue::Null)),
                    _ => Ok(PluginValue::Null),
                }),
                Method::sync("ping", move |_| {
                    nested_for_ping.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                    Ok(PluginValue::Null)
                }),
            ],
        }])),
        ..ModuleConfig::disconnected()
    };
    let _session = super::open_with_config(
        r#"
            import { read, ping } from '@impasto/probe';
            const quiet = {};
            Object.defineProperty(quiet, "n", { enumerable: true, get: function () { return 7; } });
            console.log("quiet:" + read(quiet));
            const nested = {};
            Object.defineProperty(nested, "n", {
                enumerable: true,
                get: function () { ping(); return 1; },
            });
            console.log("nested:" + read(nested));
            "#,
        "getter.js",
        engine::text::MonoShaper::default(),
        Box::new(move |_level, text| record.borrow_mut().push(text.to_owned())),
        config,
    )
    .expect("open");
    assert_eq!(logs.borrow().as_slice(), ["quiet:7", "nested:1"]);
    assert_eq!(nested.load(std::sync::atomic::Ordering::Relaxed), 1);
}

#[test]
fn script_bytecode_round_trip_uses_the_envelope() {
    let bytes = super::compile(
        "globalThis.answer = 42; console.log(answer)",
        "script.js",
        false,
    )
    .expect("compile script");
    let seen = std::rc::Rc::new(std::cell::RefCell::new(String::new()));
    let record = std::rc::Rc::clone(&seen);
    let session = super::open_compiled(
        &bytes,
        "script.bin",
        engine::text::MonoShaper::default(),
        Box::new(move |_, text| record.borrow_mut().push_str(text)),
        ModuleConfig::disconnected(),
    )
    .expect("load script envelope");
    assert_eq!(&*seen.borrow(), "42");
    drop(session);
}

#[test]
fn the_same_host_binding_script_runs_in_headless_and_ui() {
    use javascript::runtime::ModuleOutcome;
    use std::cell::RefCell;
    use std::rc::Rc;
    use std::sync::Arc;

    const SOURCE: &str = r#"
            import {echo, later, addEventListener} from '@impasto/fixture';
            const check = (channel, value) => {
                if (!Array.isArray(value.list) || value.list[0] !== null || value.list[1].ok !== true) {
                    throw new Error(channel + ': lost nested list or map');
                }
                if (Object.getPrototypeOf(value) !== Object.prototype ||
                    !Object.hasOwn(value, '__proto__') || value.__proto__ !== 'ordinary property') {
                    throw new Error(channel + ': mishandled __proto__');
                }
                if (!(value.bytes instanceof Uint8Array) || value.bytes.join(',') !== '11,12') {
                    throw new Error(channel + ': lost view bounds');
                }
                console.log(channel);
            };
            const input = {
                list: [null, {ok: true}],
                ['__proto__']: 'ordinary property',
                bytes: new Uint8Array([10, 11, 12, 13]).subarray(1, 3),
            };
            check('sync', echo(input));
            addEventListener('sample', (value) => check('event', value));
            check('promise', await later(input));
        "#;
    let echo = |args: &[PluginValue]| args.first().cloned().unwrap_or(PluginValue::Null);
    let module = Module {
        name: "Fixture",
        specifier: "@impasto/fixture",
        exports: session::ModuleExports {
            events: &[EventType {
                name: "sample",
                payload: "unknown",
            }],
            ..Default::default()
        },
        methods: vec![
            Method::sync("echo", move |args| Ok(echo(args))),
            Method::promise("later", move |args, settle, exec| {
                exec.now(settle, PluginResult::Done(echo(args)));
            }),
        ],
    };
    let event = || {
        IoEvent::Host(javascript::host::HostEvent {
            module: "Fixture".into(),
            event: "sample".into(),
            payload: PluginValue::Map(vec![
                (
                    "list".into(),
                    PluginValue::List(vec![
                        PluginValue::Null,
                        PluginValue::Map(vec![("ok".into(), PluginValue::Bool(true))]),
                    ]),
                ),
                (
                    "__proto__".into(),
                    PluginValue::Str("ordinary property".into()),
                ),
                ("bytes".into(), PluginValue::Bytes(vec![11, 12])),
            ]),
        })
    };
    let catalog = javascript::runtime::ModuleCatalog::new(
        ModuleRegistry::try_new(vec![module.clone()]).expect("registry"),
    )
    .expect("catalog");
    let headless = Rc::new(RefCell::new(Vec::new()));
    let record = Rc::clone(&headless);
    let mut runtime = javascript::runtime::Runtime::builder()
        .modules(catalog)
        .module("app:fixture", SOURCE)
        .log(move |_, line| record.borrow_mut().push(line.to_owned()))
        .build()
        .expect("headless");
    let ticket = runtime.start_module("app:fixture").expect("start module");
    runtime.enqueue(event()).expect("queue event");
    runtime.drive(100).expect("complete module");
    assert_eq!(
        runtime.take_module_result(ticket).expect("module result"),
        Some(ModuleOutcome::Fulfilled)
    );
    let ui = Rc::new(RefCell::new(Vec::new()));
    let record = Rc::clone(&ui);
    let (send, receive) = std::sync::mpsc::channel();
    let config = ModuleConfig {
        registry: Arc::new(ModuleRegistry::new(vec![module])),
        post_delivery: Some(Arc::new(move |delivery| {
            let _ = send.send(delivery);
        })),
        ..ModuleConfig::disconnected()
    };
    let mut session = super::JsSession::open_with(
        SOURCE,
        "fixture.js",
        engine::text::MonoShaper::default(),
        Box::new(move |_, line| record.borrow_mut().push(line.to_owned())),
        config,
    )
    .expect("UI");
    session.io_delivery(receive.try_recv().expect("module completion"));
    session.io_event(event());
    session.frame(session::FrameTime::at(100.0));
    assert_eq!(headless.borrow().as_slice(), ["sync", "event", "promise"]);
    assert_eq!(ui.borrow().as_slice(), headless.borrow().as_slice());
}

#[test]
fn runaway_module_eval_reports_its_entry_and_shuts_down() {
    let result = open(
        "export {}; while (true) {}",
        "eval-budget.js",
        engine::text::MonoShaper::default(),
        no_log(),
    );
    assert!(
        matches!(result, Err(Error::Script(ref message)) if message.contains("interrupted") && message.contains("(eval)"))
    );
}

#[test]
fn recursive_jobs_hit_the_round_limit_and_shut_down() {
    let result = open(
        "function again() { Promise.resolve().then(again); } again();",
        "job-limit.js",
        engine::text::MonoShaper::default(),
        no_log(),
    );
    assert!(
        matches!(result, Err(Error::Script(ref message)) if message.contains("quickjs job round limit") && message.contains("(jobs)"))
    );
}

#[test]
fn syntax_error_script_is_reported() {
    match open(
        "{",
        "test.js",
        engine::text::MonoShaper::default(),
        no_log(),
    ) {
        Err(Error::Script(_)) => {}
        Err(error) => panic!("{error}"),
        Ok(_) => panic!("expected a script error"),
    }
}

#[test]
fn console_log_reaches_the_host() {
    {
        let seen = std::rc::Rc::new(std::cell::RefCell::new(None));
        let record = std::rc::Rc::clone(&seen);
        let opened = super::JsSession::open(
            "console.log('boot')",
            "test.js",
            engine::text::MonoShaper::default(),
            Box::new(move |level, text| {
                *record.borrow_mut() = Some((level, text.to_owned()));
            }),
        );
        let Ok(_session) = opened else {
            panic!("console script");
        };
        let borrowed = seen.borrow();
        let recorded = borrowed
            .as_ref()
            .map(|(level, text)| (*level, text.as_str()));
        assert_eq!(recorded, Some((0, "boot")));
    }
}

#[test]
fn console_debug_logs_at_level_four() {
    {
        let seen = std::rc::Rc::new(std::cell::RefCell::new(None));
        let record = std::rc::Rc::clone(&seen);
        let opened = super::JsSession::open(
            "console.debug('fine')",
            "test.js",
            engine::text::MonoShaper::default(),
            Box::new(move |level, text| {
                *record.borrow_mut() = Some((level, text.to_owned()));
            }),
        );
        let Ok(_session) = opened else {
            panic!("console debug script");
        };
        let borrowed = seen.borrow();
        let recorded = borrowed
            .as_ref()
            .map(|(level, text)| (*level, text.as_str()));
        assert_eq!(recorded, Some((4, "fine")));
    }
}

#[test]
fn an_unhandled_rejection_is_logged_with_its_stack() {
    {
        let seen = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
        let record = std::rc::Rc::clone(&seen);
        let source = r#"
                Promise.reject(new Error("boom")).then(() => {});
            "#;
        let mut session = match super::JsSession::open(
            source,
            "test.js",
            engine::text::MonoShaper::default(),
            Box::new(move |level, text| {
                record.borrow_mut().push((level, text.to_owned()));
            }),
        ) {
            Ok(session) => session,
            Err(error) => panic!("{error}"),
        };
        session.metrics(&metrics());
        let _ = session.frame(session::FrameTime::at(0.0));
        let logged = seen.borrow();
        let line = logged
            .iter()
            .find(|(level, _)| *level == 3)
            .map(|(_, text)| text.clone())
            .unwrap_or_default();
        assert!(
            line.contains("unhandled rejection") && line.contains("boom"),
            "rejection log was {logged:?}"
        );
        let faults = session.take_faults();
        assert!(
            faults
                .iter()
                .any(|fault| { fault.source == "rejection" && fault.message.contains("boom") }),
            "faults were {faults:?}"
        );
    }
}

#[test]
fn a_late_catch_is_not_reported() {
    {
        let seen = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
        let record = std::rc::Rc::clone(&seen);
        let source = r#"
                Promise.reject(new Error("handled")).catch(() => {});
            "#;
        let mut session = match super::JsSession::open(
            source,
            "test.js",
            engine::text::MonoShaper::default(),
            Box::new(move |level, text| {
                record.borrow_mut().push((level, text.to_owned()));
            }),
        ) {
            Ok(session) => session,
            Err(error) => panic!("{error}"),
        };
        session.metrics(&metrics());
        let _ = session.frame(session::FrameTime::at(0.0));
        let logged = seen.borrow();
        assert!(
            !logged
                .iter()
                .any(|(level, text)| *level == 3 && text.contains("handled")),
            "late catch still reported: {logged:?}"
        );
    }
}

#[test]
fn module_loader_rejects_symlinks_outside_the_app() {
    let temp = std::env::temp_dir().join(format!("quickjs-symlink-{}", std::process::id()));
    let dir = temp.join("app");
    std::fs::create_dir_all(&dir).expect("app dir");
    let outside = temp.join("outside.js");
    std::fs::write(&outside, "export const label = 'outside';").expect("outside module");
    std::os::unix::fs::symlink(outside, dir.join("link.js")).expect("link to outside module");
    let result = super::JsSession::open(
        "import { label } from './link.js';",
        &dir.join("app.js").to_string_lossy(),
        engine::text::MonoShaper::default(),
        no_log(),
    );
    std::fs::remove_dir_all(&temp).expect("remove test directory");
    assert!(
        matches!(result, Err(Error::Script(message)) if message.contains("outside the app directory"))
    );
}

#[test]
fn get_initial_url_is_visible_during_eval() {
    {
        let lines = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let log_lines = std::sync::Arc::clone(&lines);
        let log = Box::new(move |_level: u8, text: &str| {
            log_lines
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .push(text.to_owned());
        });
        let source = r#"
                import { getInitialURL } from "@impasto/linking/native";
                console.log("initial:" + String(getInitialURL()));
            "#;
        let (host, _pending) =
            test_host_with_launch_url(Some("https://app.example/item".to_owned()));
        match super::JsSession::open_with(
            source,
            "launch.js",
            engine::text::MonoShaper::default(),
            log,
            host,
        ) {
            Ok(_) => {}
            Err(error) => panic!("{error}"),
        }
        let text = lines
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .join("\n");
        assert!(text.contains("initial:https://app.example/item"), "{text}");
    }
}

#[test]
fn sync_module_error_reaches_js() {
    {
        let lines = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let log_lines = std::sync::Arc::clone(&lines);
        let log = Box::new(move |_level: u8, text: &str| {
            log_lines
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .push(text.to_owned());
        });
        let source = r#"
                import { fail } from "@impasto/echo";
                try {
                    fail();
                    console.log("ok");
                } catch (error) {
                    console.log("err:" + error.message);
                }
            "#;
        let (host, _pending) = test_host();
        match super::JsSession::open_with(
            source,
            "error.js",
            engine::text::MonoShaper::default(),
            log,
            host,
        ) {
            Ok(_) => {}
            Err(error) => panic!("{error}"),
        }
        let text = lines
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .join("\n");
        assert!(text.contains("err:boom from host"), "{text}");
    }
}

#[test]
fn promise_module_settles_through_io_event() {
    {
        let lines = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let log_lines = std::sync::Arc::clone(&lines);
        let log = Box::new(move |_level: u8, text: &str| {
            log_lines
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .push(text.to_owned());
        });
        let source = r#"
                import { later } from "@impasto/echo";
                later("ok").then((value) => console.log("later:" + value));
            "#;
        let (host, pending) = test_host();
        let mut session = match super::JsSession::open_with(
            source,
            "promise.js",
            engine::text::MonoShaper::default(),
            log,
            host,
        ) {
            Ok(session) => session,
            Err(error) => panic!("{error}"),
        };
        drain_plugin(&mut session, pending.as_ref());
        assert!(session.jobs_pending());
        assert!(session.wants_frame());
        session.metrics(&metrics());
        let _ = session.frame(session::FrameTime::at(0.0));
        let text = lines
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .join("\n");
        assert!(text.contains("later:ok"), "{text}");
    }
}

#[test]
fn unregistered_host_specifier_is_not_linked() {
    {
        let (host, _pending) = test_host();
        match super::JsSession::open_with(
            r#"import { getString } from "@impasto/missing";"#,
            "missing.js",
            engine::text::MonoShaper::default(),
            no_log(),
            host,
        ) {
            Err(Error::Script(message)) => {
                assert!(message.contains("is not linked"), "{message}");
            }
            Ok(_) => panic!("expected unregistered host specifier to fail"),
            Err(error) => panic!("{error}"),
        }
    }
}

#[test]
fn bare_scope_must_be_bundled() {
    {
        let (host, _pending) = test_host();
        match super::JsSession::open_with(
            r#"import { Clipboard } from "@impasto/clipboard/extra/deep";"#,
            "bare.js",
            engine::text::MonoShaper::default(),
            no_log(),
            host,
        ) {
            Err(Error::Script(message)) => {
                assert!(
                    message.contains("bare @impasto/* must be bundled"),
                    "{message}"
                );
            }
            Ok(_) => panic!("expected bare @impasto specifier to fail"),
            Err(error) => panic!("{error}"),
        }
    }
}

#[test]
fn nested_host_path_must_be_bundled() {
    {
        let (host, _pending) = test_host();
        match super::JsSession::open_with(
            r#"import { getString } from "@impasto/clipboard/extra/host";"#,
            "nested.js",
            engine::text::MonoShaper::default(),
            no_log(),
            host,
        ) {
            Err(Error::Script(message)) => {
                assert!(
                    message.contains("bare @impasto/* must be bundled"),
                    "{message}"
                );
            }
            Ok(_) => panic!("expected nested @impasto host path to fail"),
            Err(error) => panic!("{error}"),
        }
    }
}

#[test]
fn bytecode_links_registered_application_exports() {
    let source = r#"
        import { amount } from '@app/order/native';
        import { mount, Text } from "impasto";
        mount(() => Text({ children: amount() }));
    "#;
    let methods = &[("@app/order/native", &["amount"][..])];
    let bytecode = super::compile_with_native_exports(
        source,
        "app.js",
        true,
        ModuleRegistry::default(),
        methods,
    )
    .expect("compile against owned extension declarations");
    let module = Module {
        name: "Order",
        specifier: "@app/order/native",
        methods: vec![Method::sync("amount", |_| {
            Ok(PluginValue::Str("2599".into()))
        })],
        exports: Default::default(),
    };
    let config = ModuleConfig {
        registry: std::sync::Arc::new(
            ModuleRegistry::with_extensions(Vec::new(), vec![module]).expect("register order"),
        ),
        ..ModuleConfig::disconnected()
    }
    .restrict(&[]);
    let mut session = super::open_compiled(
        &bytecode,
        "app.bin",
        engine::text::MonoShaper::default(),
        no_log(),
        config,
    )
    .expect("load against the registered extension");
    session.metrics(&metrics());
    let frame = session.frame(session::FrameTime::at(0.0));
    assert!(texts(&frame).iter().any(|text| text == "2599"));
    assert!(session.take_faults().is_empty());
}

#[cfg(feature = "gallery-tests")]
#[path = "../../../examples/gallery/tools/engine_tests.rs"]
mod gallery_tests;

fn tsx(source: &str) -> String {
    bundler::compile_module(std::path::Path::new("main.tsx"), source)
        .expect("compile JSX")
        .code
}

#[test]
fn declarations_match_native_exports() {
    use std::fmt::Write;
    let files = super::type_definitions();
    for (path, declarations) in &files {
        bundler::compile_module(std::path::Path::new(path), declarations)
            .unwrap_or_else(|error| panic!("{path}: {error}"));
    }
    let mut script = String::new();
    for (index, (module, names)) in super::player::compile_declarations()
        .into_iter()
        .enumerate()
    {
        let mut names = names.to_vec();
        names.sort_unstable();
        let declarations = if index == 0 {
            &files["impasto/index.d.ts"]
        } else {
            &files["impasto/globals.d.ts"]
        };
        let mut declared: Vec<_> = declarations
            .lines()
            .filter_map(|line| {
                line.trim()
                    .strip_prefix("export declare const ")
                    .or_else(|| line.trim().strip_prefix("export const "))
            })
            .filter_map(|line| {
                line.split_once(':').map(|(name, signature)| {
                    assert_ne!(signature.trim(), "never;");
                    name
                })
            })
            .collect();
        declared.sort_unstable();
        assert_eq!(declared, names);
        if index == 1 {
            assert!(
                declarations.contains(
                    "export const element: (tag: string, ...props: unknown[]) => T.Node;"
                )
            );
            assert!(declarations.contains(
                "export const append: (parent: T.Node, child: T.Node, ...children: T.Node[]) => T.Node;"
            ));
            assert!(declarations.contains(
                "export const bindProp: (node: T.Node, key: string, read: () => unknown, ...bindings: (string | (() => unknown))[]) => void;"
            ));
        }
        writeln!(script, "import * as m{index} from {module:?}; if(Object.keys(m{index}).sort().join(',') !== {:?}) throw Error({module:?});", names.join(",")).expect("write test");
    }
    let code = tsx(&script);
    let bytecode = super::compile(&code, "main.js", true).expect("compile catalog");
    let result = super::open_compiled(
        &bytecode,
        "main.js",
        engine::text::MonoShaper::default(),
        no_log(),
        ModuleConfig::disconnected(),
    );
    assert!(result.is_ok(), "{:?}", result.err());
}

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
    let mut app = super::JsSession::open(
        &source,
        "main.js",
        engine::text::MonoShaper::default(),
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
    let mut app = super::JsSession::open(
        r#"
        import { View, mount } from "impasto";
        import { insert } from "impasto:rt";
        const view = View();
        mount(() => view);
        globalThis.addStatic = () => insert(view, ["static", [42]], undefined);
        "#,
        "static-children.js",
        engine::text::MonoShaper::default(),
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
    let mut app = super::JsSession::open(
        &source,
        "child-slots.js",
        engine::text::MonoShaper::default(),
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
    let mut app = super::JsSession::open(
        &source,
        "nested-child.js",
        engine::text::MonoShaper::default(),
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
        import { debug, mount, Text, View } from "impasto";
        globalThis.unmount = mount(() => <View>
            <Text ref={node => { globalThis.savedChild = node; }}>child</Text>
        </View>);
        if (debug.sceneRect(0) !== null) throw Error("missing debug rect");
    "#);
    let mut app = super::JsSession::open(
        &source,
        "scene-rect.js",
        engine::text::MonoShaper::default(),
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
    let mut app = super::JsSession::open(
        &source,
        "focus-budget.js",
        engine::text::MonoShaper::default(),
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
    let mut bounded_app = super::JsSession::open(
        &bounded_source,
        "focus-listener-budget.js",
        engine::text::MonoShaper::default(),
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
    let mut app = super::JsSession::open(
        r#"
        setTimeout(() => { try { new ArrayBuffer(256 * 1024 * 1024); } catch {} }, 0);
        setInterval(() => console.log("unexpected timer"), 1000);
        requestAnimationFrame(() => console.log("unexpected frame"));
        "#,
        "oom.js",
        engine::text::MonoShaper::default(),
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
    let mut app = super::JsSession::open(
        &source,
        "main.js",
        engine::text::MonoShaper::default(),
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
    let bytecode = super::compile_archive(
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
    let mut app = super::open_compiled(
        &bytecode,
        "app.js",
        engine::text::MonoShaper::default(),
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
        import { Canvas, View, Path2D, mount, signal } from "impasto";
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
        engine::text::MonoShaper::default(),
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
        bundler::bundle(bundler::BundleOptions {
            root: root.0.clone(),
            entry: root.0.join("src/main.tsx"),
            framework: std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../.."),
            hot: true,
            ..bundler::BundleOptions::default()
        })
        .expect("hot link")
    };
    std::fs::write(&file, component("old")).expect("write component");
    let before = link();
    let mut app = super::JsSession::open(
        &before.code,
        "main.js",
        engine::text::MonoShaper::default(),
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
    let delta = bundler::delta(&before.code, &after.code);
    let bundler::DeltaOutcome::Patch { code, .. } = delta else {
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
    let mut app = super::JsSession::open(
        &source,
        "list.js",
        engine::text::MonoShaper::default(),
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
    let mut app = super::JsSession::open(
        &source,
        "input.js",
        engine::text::MonoShaper::default(),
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
        .find(|node| node.role == engine::semantics::SemanticsRole::TextField)
        .expect("Input is exposed as a text field");
    assert_eq!(field.value.as_deref(), Some("hello!"));
    assert_eq!(field.selection, Some((0, 5)));
    app.semantics_action(engine::semantics::SemanticsAction::SetText {
        id: field.id,
        text: "中😀e".to_owned(),
    });
    app.frame(session::FrameTime::at(48.0));
    app.semantics_action(engine::semantics::SemanticsAction::SetSelection {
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
        engine::semantics::SemanticsOp::Upsert(node)
            if node.id == field.id && node.selection == Some((1, 3))
                && node.value.as_deref() == Some("中😀e")
    )));
}

#[test]
fn rich_paragraph_overlay_native_slot_and_external_image_share_a_frame() {
    let source = tsx(r#"
        import { View, Text, Overlay, PlatformView, Image, debug, signal, mount } from "impasto";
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
    let mut app = super::JsSession::open(
        &source,
        "graphics.js",
        engine::text::MonoShaper::default(),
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
        engine::text::MonoShaper::default(),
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
        engine::text::MonoShaper::default(),
        no_log(),
    );
    assert!(matches!(result, Err(Error::Script(message)) if message.contains("interrupted")));
}

#[test]
fn collection_retires_a_detached_node_with_a_self_referencing_handler() {
    let source = tsx(r#"
        import { View, Text, flush, signal, mount, debug } from "impasto";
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
    let mut app = super::JsSession::open(
        &source,
        "node-gc.js",
        engine::text::MonoShaper::default(),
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
        engine::text::MonoShaper::default(),
        no_log(),
    );
    assert!(app.is_ok(), "{:?}", app.err());
}

#[test]
fn canvas_reads_signals_during_post_layout_paint() {
    let source = tsx(r#"
        import { Canvas, Path2D, mount, signal } from "impasto";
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
    let mut app = super::JsSession::open(
        &source,
        "paint.js",
        engine::text::MonoShaper::default(),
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
        import { Canvas, Path2D, colorScheme, mount, setColorScheme, setTheme, token } from "impasto";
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
    let mut app = super::JsSession::open(
        &source,
        "canvas-theme.js",
        engine::text::MonoShaper::default(),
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
fn one_selection_scope_copies_text_from_multiple_nodes() {
    let source = tsx(r#"
        import { View, Text, signal, mount } from "impasto";
        const selection = signal(null);
        mount(() => <View selectionArea ref={selection}><Text selectable>first</Text><Text selectable>second</Text></View>);
        globalThis.copy = () => { selection().selectAll(); selection().copySelection(); };
        globalThis.clear = () => { selection().clearSelection(); selection().copySelection(); };
    "#);
    let mut app = super::JsSession::open(
        &source,
        "selection.js",
        engine::text::MonoShaper::default(),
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
    let mut app = super::JsSession::open(
        &source,
        "each-compact.js",
        engine::text::MonoShaper::default(),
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
    let mut app = super::JsSession::open(
        &source,
        "list-reactive.js",
        engine::text::MonoShaper::default(),
        no_log(),
    )
    .expect("mount List");
    app.metrics(&metrics());
    let mut time = 0.0;
    fn pump(app: &mut super::JsSession, time: &mut f64, steps: usize) -> session::FrameOutput {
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
    let mut app = super::JsSession::open(
        &source,
        "input-shared.js",
        engine::text::MonoShaper::default(),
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
    let mut app = super::JsSession::open_with(
        &source,
        "shutdown-cleanup.js",
        engine::text::MonoShaper::default(),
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
    let mut app = super::JsSession::open(
        &source,
        "top-layer.js",
        engine::text::MonoShaper::default(),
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
    let mut app = super::JsSession::open(
        &source,
        "nested-text-class.js",
        engine::text::MonoShaper::default(),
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
            if (!r || r.w !== 400 || r.h !== 800) {
                throw Error("unexpected rect: " + JSON.stringify(r));
            }
        };
    "##);
    let mut app = super::JsSession::open(
        &source,
        "mount-root-fill.js",
        engine::text::MonoShaper::default(),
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
    let mut app = super::JsSession::open(
        &source,
        "canvas-spread.js",
        engine::text::MonoShaper::default(),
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
    let mut app = super::JsSession::open(
        &source,
        "idle-gc-dirty.js",
        engine::text::MonoShaper::default(),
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

#[path = "tests_regressions.rs"]
mod regressions;

#[test]
fn scene_writes_are_visible_at_sync_reads_and_after_turn_exit() {
    let source = tsx(r#"
        import { View, Text, mount } from "impasto";
        import { append, prop } from "impasto:rt";
        let root;
        mount(() => <View ref={node => { root = node; }}>
            <Text>mounted</Text><View style={{ width: 15, height: 20 }}/>
        </View>);
        globalThis.writes = () => {
            const child = View({ style: { width: 20, height: 10 } });
            append(root, child);
            prop(child, "style", { width: 51, height: 13 });
            if (child.rect().width !== 51) throw Error("geometry read missed the buffered style");
            prop(child, "style", { width: 71, height: 19 });
            if (child.rect().width !== 71) throw Error("second geometry read missed the buffered style");
            prop(child, "testID", "committed at exit");
        };
        globalThis.fail = () => {
            prop(root, "style", { width: 47 });
            throw Error("recoverable");
        };
        globalThis.afterError = () => {
            if (root.rect().width !== 47) throw Error("accepted write was lost with the exception");
        };
        "#);
    let mut app = super::JsSession::open(
        &source,
        "batch.js",
        engine::text::MonoShaper::default(),
        no_log(),
    )
    .expect("mount plain scene");
    app.metrics(&metrics());
    app.test_eval("writes()").expect("read buffered geometry");
    let inspector = app.inspector_snapshot().expect("published scene");
    assert!(inspector.contains(r#""testID":"committed at exit""#));
    assert!(app.test_eval("fail()").unwrap_err().contains("recoverable"));
    app.test_eval("afterError()").expect("read accepted prefix");
    app.test_verify_topology();
}

#[test]
fn list_synchronous_geometry_reads_relayout_only_the_mutated_cell() {
    let source = tsx(r#"
        import { List, Text, View, mount } from "impasto";
        import { prop } from "impasto:rt";
        let first;
        let second;
        mount(() => <List
            style={{ width: 140, height: 90 }}
            items={[0, 1]}
            estimatedItemHeight={20}
            renderItem={item => <View ref={node => {
                if (item() === 0) first = node;
                else second = node;
            }} style={{ height: 20 }}><Text>{item()}</Text></View>}
        />);
        globalThis.resize = () => {
            const before = second.sceneRect().y;
            prop(first, "style", { height: 47 });
            if (first.rect().height !== 47 || first.sceneRect().height !== 47)
                throw Error("cell rect was stale");
            if (second.sceneRect().y !== before + 27)
                throw Error("second cell did not move with the changed height");
        };
    "#);
    let mut app = super::JsSession::open(
        &source,
        "list-geometry.js",
        engine::text::MonoShaper::default(),
        no_log(),
    )
    .expect("mount list");
    app.metrics(&metrics());
    pump_first(&mut app);
    app.test_eval("resize()")
        .expect("synchronous cell geometry");
    assert!(app.take_faults().is_empty());
}

#[test]
fn list_item_memos_preserve_identity_across_prepend_insert_and_reorder() {
    let source = tsx(r#"
        import { List, Text, effect, mount, signal } from "impasto";
        const a = { id: "a" }, b = { id: "b" }, c = { id: "c" };
        const items = signal([a, b, c]);
        const cells = new Map();
        mount(() => <List style={{ width: 150, height: 140 }}
            items={items()} key={value => value.id} estimatedItemHeight={20}
            renderItem={(item, index) => {
                const current = { item, index, runs: 0 };
                effect(() => { current.runs++; cells.set(item(), current); });
                return <Text style={{ height: 20 }}>{item().id}</Text>;
            }}
        />);
        globalThis.change = step => {
            if (step === 0) {
                globalThis.original = [a, b, c].map(value => [cells.get(value), cells.get(value).runs]);
                items.set([{ id: "first" }, a, b, c]);
            } else if (step === 1) {
                items.set([items()[0], a, { id: "middle" }, b, c]);
            } else {
                items.set([c, a, items()[0], b, items()[2]]);
            }
        };
        globalThis.verify = (x, y, z) => {
            [a, b, c].forEach((value, i) => {
                const [cell, runs] = original[i];
                if (cells.get(value) !== cell || cell.runs !== runs || cell.item() !== value ||
                    cell.index() !== [x, y, z][i])
                    throw Error("slot or item identity changed for " + value.id);
            });
        };
    "#);
    let mut app = super::JsSession::open(
        &source,
        "list-identity.js",
        engine::text::MonoShaper::default(),
        no_log(),
    )
    .expect("mount list");
    app.metrics(&metrics());
    pump_first(&mut app);
    for (step, expected) in ["1, 2, 3", "1, 3, 4", "1, 3, 0"].into_iter().enumerate() {
        app.test_eval(&format!("change({step})"))
            .expect("update items");
        app.frame(session::FrameTime::at(
            f64::from(engine::cast::u32_from_usize(step + 2)) * 16.0,
        ));
        app.test_eval(&format!("verify({expected})"))
            .expect("preserve cell and item identity");
    }
    assert!(app.take_faults().is_empty());
}

#[test]
fn list_prefetch_publishes_the_recycled_window_in_one_turn() {
    let source = tsx(r#"
        import { List, Text, createScrollController, mount } from "impasto";
        const controller = createScrollController();
        mount(() => <List style={{ height: 80, width: 160 }}
            items={Array.from({length: 1000}, (_, i) => i)}
            estimatedItemHeight={20} overscan={2} controller={controller}
            renderItem={item => <Text style={{ height: 20 }}>Row {item()}</Text>}
        />);
        globalThis.animate = () => controller.scrollTo(0, 1000, true);
    "#);
    let mut app = super::JsSession::open(
        &source,
        "list-prefetch.js",
        engine::text::MonoShaper::default(),
        no_log(),
    )
    .expect("mount list");
    app.metrics(&metrics());
    pump_first(&mut app);
    app.test_eval("animate()").expect("animate scroll");
    let started = app.frame(session::FrameTime::at(16.0));
    let started = started.layers.expect("initial scroll window");
    let track = started
        .tracks
        .iter()
        .find(|track| track.scroll_window.is_some())
        .expect("list scroll track");
    let old_window = track.scroll_window.expect("covered range");
    let mut crossed = None;
    for ms in 17..250 {
        if track.needs_list_prefetch(f64::from(ms), 16.0) {
            crossed = Some(f64::from(ms) + 16.0);
            break;
        }
    }
    let output =
        app.prefetch_compositor_window(session::FrameTime::at(crossed.expect("prefetch edge")));
    let layers = output.layers.expect("new scene in the first prefetch turn");
    let next = layers
        .tracks
        .iter()
        .find(|candidate| candidate.id == track.id)
        .expect("same compositor track");
    assert_ne!(next.scroll_window, Some(old_window));
    assert_eq!(app.compositor_eligibility(&layers.tracks), Ok(()));
}

#[test]
fn list_end_reached_without_overscan_fires_once_after_refreshing_clears() {
    let source = tsx(r#"
        import { List, Text, createScrollController, mount, signal } from "impasto";
        const controller = createScrollController();
        const refreshing = signal(true);
        let reached = 0;
        mount(() => <List style={{ height: 80, width: 160 }}
            items={Array.from({length: 60}, (_, i) => i)}
            estimatedItemHeight={20} overscan={0} controller={controller}
            refreshing={refreshing()} onEndReached={() => reached++}
            renderItem={item => <Text style={{ height: 20 }}>Row {item()}</Text>}
        />);
        globalThis.bottom = () => controller.scrollTo(0, 1e5);
        globalThis.ready = () => refreshing.set(false);
        globalThis.verify = expected => {
            if (reached !== expected) throw Error("endReached calls: " + reached);
        };
    "#);
    let mut app = super::JsSession::open(
        &source,
        "list-end.js",
        engine::text::MonoShaper::default(),
        no_log(),
    )
    .expect("mount list");
    app.metrics(&metrics());
    pump_first(&mut app);
    app.test_eval("verify(0); bottom()")
        .expect("scroll to the end");
    app.frame(session::FrameTime::at(16.0));
    app.test_eval("verify(0); ready()")
        .expect("blocked during refresh");
    app.frame(session::FrameTime::at(32.0));
    app.frame(session::FrameTime::at(48.0));
    app.test_eval("verify(1)").expect("one settled end event");
    assert!(app.take_faults().is_empty());
}

#[test]
fn auto_batched_signal_writes_flush_in_reactive_phase_not_dispatch_jobs() {
    let source = tsx(r#"
        import { Text, effect, mount, signal } from "impasto";
        const a = signal(0);
        const b = signal(0);
        const log = [];
        mount(() => {
            effect(() => {
                log.push(`effect:${a()},${b()}`);
            });
            return <Text>{`${a()},${b()}`}</Text>;
        });
        globalThis.scheduleMicrotaskWrites = () => {
            Promise.resolve().then(() => {
                log.push("microtask:start");
                a.set(1);
                a.set(2);
                b.set(3);
                log.push("microtask:end");
            });
        };
        globalThis.verifyOrder = expected => {
            if (log.join("|") !== expected) {
                throw Error("unexpected order: " + log.join("|"));
            }
        };
    "#);
    let mut app = super::JsSession::open(
        &source,
        "reactive-phase.js",
        engine::text::MonoShaper::default(),
        no_log(),
    )
    .expect("mount");
    app.metrics(&metrics());
    assert_eq!(texts(&pump_first(&mut app)), ["0,0"]);

    app.test_eval("scheduleMicrotaskWrites()")
        .expect("enqueue microtask writes");
    let frame = app.frame(session::FrameTime::at(16.0));
    let phases = frame.phases.as_ref().expect("frame phases");
    assert!(phases.trace.updates >= 1, "expected reactive flush count");
    assert_eq!(texts(&frame), ["2,3"]);
    app.test_eval("verifyOrder('effect:0,0|microtask:start|microtask:end|effect:2,3')")
        .expect("effects flush once in reactive phase after dispatch jobs");
}

#[test]
fn pending_reactive_writes_request_frame_and_block_compositor_only() {
    let source = tsx(r#"
        import { Text, effect, mount, signal } from "impasto";
        const count = signal(0);
        const seen = [];
        mount(() => {
            effect(() => seen.push(count()));
            return <Text>{String(count())}</Text>;
        });
        globalThis.bump = () => count.set(count() + 1);
        globalThis.verify = expected => {
            if (seen.join(",") !== expected) {
                throw Error("unexpected effect runs: " + seen.join(","));
            }
        };
    "#);
    let mut app = super::JsSession::open(
        &source,
        "pending-reactive.js",
        engine::text::MonoShaper::default(),
        no_log(),
    )
    .expect("mount");
    app.metrics(&metrics());
    assert_eq!(texts(&pump_first(&mut app)), ["0"]);
    for step in 1..8 {
        if !app.wants_frame() {
            break;
        }
        app.frame(session::FrameTime::at(f64::from(step) * 16.0));
    }
    assert!(!app.wants_frame());
    assert_eq!(app.compositor_eligibility(&[]), Ok(()));

    app.test_eval("bump(); verify('0');")
        .expect("write signal without flushing effects");
    assert_eq!(
        app.compositor_eligibility(&[]),
        Err(engine::scene::CompositorBlockReason::PendingUiWork)
    );
    assert!(app.wants_frame());

    let frame = app.frame(session::FrameTime::at(128.0));
    let phases = frame.phases.as_ref().expect("frame phases");
    assert_eq!(phases.trace.updates, 1);
    assert_eq!(texts(&frame), ["1"]);
    app.test_eval("verify('0,1')")
        .expect("effect ran on host frame");
}

#[test]
fn explicit_flush_runs_synchronously_and_returns_callback_value() {
    let source = tsx(r#"
        import { Text, computed, effect, flush, mount, signal } from "impasto";
        const s = signal(1);
        const doubled = computed(() => s() * 2);
        const runs = [];
        mount(() => {
            effect(() => runs.push(s()));
            return <Text>{String(s())}</Text>;
        });
        globalThis.check = () => {
            s.set(4);
            if (s() !== 4 || doubled() !== 8) {
                throw Error(`stale lazy read: s=${s()} doubled=${doubled()}`);
            }
            if (runs.join(",") !== "1") {
                throw Error(`effect ran before flush: ${runs.join(",")}`);
            }
            const empty = flush();
            if (empty !== undefined || runs.join(",") !== "1,4") {
                throw Error(`flush() mismatch: ${String(empty)} ${runs.join(",")}`);
            }
            const returned = flush(() => {
                s.set(9);
                return "ok";
            });
            if (returned !== "ok" || runs.join(",") !== "1,4,9") {
                throw Error(`flush(fn) mismatch: ${String(returned)} ${runs.join(",")}`);
            }
        };
    "#);
    let app = super::JsSession::open(
        &source,
        "explicit-flush.js",
        engine::text::MonoShaper::default(),
        no_log(),
    )
    .expect("mount");
    app.test_eval("check()")
        .expect("explicit flush runs synchronously");
}
