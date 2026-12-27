use super::*;

#[test]
fn drop_releases_unfired_timer() {
    let session = open(
            "const captured = { text: 'held' }; setTimeout(() => console.log(captured.text), 60000); setInterval(() => {}, 60000); requestAnimationFrame(() => {});",
            "drop-timer.js", impasto::ui::text::MonoShaper::default(), no_log(),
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
    let mut session = impasto_javascript::session::open_with_config(
        source,
        "order.js",
        impasto::ui::text::MonoShaper::default(),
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
    let mut session = impasto_javascript::session::open_with_config(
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
        impasto::ui::text::MonoShaper::default(),
        Box::new(move |_level, text| record.borrow_mut().push(text.to_owned())),
        config,
    )
    .expect("open");

    session.frame(session::FrameTime::at(100.0));
    clock.store(60_100, Ordering::Relaxed);
    session.io_event(IoEvent::Host(impasto::abi::HostEvent {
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
    let mut session = impasto_javascript::session::open_program(
        br#"
                import { ping } from "@impasto/probe";
                ping().then(value => console.log("opened:" + value));
            "#,
        "routed-plugin.js",
        impasto::ui::text::MonoShaper::default(),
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
    let mut session = impasto_javascript::session::JsSession::open_with(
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
        impasto::ui::text::MonoShaper::default(),
        Box::new(move |_level, text| record.borrow_mut().push(text.to_owned())),
        host,
    )
    .expect("open");
    session.io_event(IoEvent::Host(impasto::abi::HostEvent {
        module: "Linking".into(),
        event: "url".into(),
        payload: PluginValue::Map(vec![(
            "url".into(),
            PluginValue::Str("impasto://first".into()),
        )]),
    }));
    session.io_event(IoEvent::Host(impasto::abi::HostEvent {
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
    let mut session = impasto_javascript::session::JsSession::open_with(
        r#"
            import { later } from "@impasto/echo";
            later("pending").then(v => console.log("ok:" + v), err => console.log("fail:" + err));
        "#,
        "pending-promise.js",
        impasto::ui::text::MonoShaper::default(),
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
        event: impasto::abi::StreamEvent::Failed("late".into()),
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
            var raf = requestAnimationFrame(function (time) { console.log("raf:" + time); });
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
        impasto::ui::text::MonoShaper::default(),
        Box::new(move |_level, text| record.borrow_mut().push(text.to_owned())),
    )
    .expect("open");
    assert_eq!(logs.borrow().as_slice(), ["now:0"]);
    session.frame(session::FrameTime::at(16.0));
    assert_eq!(
        logs.borrow().as_slice(),
        ["now:0", "timeout", "interval", "nested", "raf:0"]
    );
    session.frame(session::FrameTime::at(32.0));
    assert_eq!(
        logs.borrow().as_slice(),
        [
            "now:0", "timeout", "interval", "nested", "raf:0", "interval", "inner"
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
    let _session = impasto_javascript::session::open_with_config(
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
        impasto::ui::text::MonoShaper::default(),
        Box::new(move |_level, text| record.borrow_mut().push(text.to_owned())),
        config,
    )
    .expect("open");
    assert_eq!(logs.borrow().as_slice(), ["quiet:7", "nested:1"]);
    assert_eq!(nested.load(std::sync::atomic::Ordering::Relaxed), 1);
}

#[test]
fn script_bytecode_round_trip_uses_the_envelope() {
    let bytes = impasto_javascript::session::compile(
        "globalThis.answer = 42; console.log(answer)",
        "script.js",
        false,
    )
    .expect("compile script");
    let seen = std::rc::Rc::new(std::cell::RefCell::new(String::new()));
    let record = std::rc::Rc::clone(&seen);
    let session = impasto_javascript::session::open_compiled(
        &bytes,
        "script.bin",
        impasto::ui::text::MonoShaper::default(),
        Box::new(move |_, text| record.borrow_mut().push_str(text)),
        ModuleConfig::disconnected(),
    )
    .expect("load script envelope");
    assert_eq!(&*seen.borrow(), "42");
    drop(session);
}

#[test]
fn the_same_host_binding_script_runs_in_headless_and_ui() {
    use impasto_javascript::runtime::ModuleOutcome;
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
        IoEvent::Host(impasto::abi::HostEvent {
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
    let catalog = impasto_javascript::runtime::ModuleCatalog::new(
        ModuleRegistry::try_new(vec![module.clone()]).expect("registry"),
    )
    .expect("catalog");
    let headless = Rc::new(RefCell::new(Vec::new()));
    let record = Rc::clone(&headless);
    let mut runtime = impasto_javascript::runtime::Runtime::builder()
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
    let mut session = impasto_javascript::session::JsSession::open_with(
        SOURCE,
        "fixture.js",
        impasto::ui::text::MonoShaper::default(),
        Box::new(move |_, line| record.borrow_mut().push(line.to_owned())),
        config,
    )
    .expect("UI");
    session.io_delivery(receive.try_recv().expect("module completion"));
    session.frame(session::FrameTime::at(100.0));
    session.io_event(event());
    session.frame(session::FrameTime::at(100.0));
    assert_eq!(headless.borrow().as_slice(), ["sync", "promise", "event"]);
    assert_eq!(ui.borrow().as_slice(), headless.borrow().as_slice());
}

#[test]
fn runaway_module_eval_reports_its_entry_and_shuts_down() {
    let result = open(
        "export {}; while (true) {}",
        "eval-budget.js",
        impasto::ui::text::MonoShaper::default(),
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
        impasto::ui::text::MonoShaper::default(),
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
        impasto::ui::text::MonoShaper::default(),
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
        let opened = impasto_javascript::session::JsSession::open(
            "console.log('boot')",
            "test.js",
            impasto::ui::text::MonoShaper::default(),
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
        let opened = impasto_javascript::session::JsSession::open(
            "console.debug('fine')",
            "test.js",
            impasto::ui::text::MonoShaper::default(),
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
        let mut session = match impasto_javascript::session::JsSession::open(
            source,
            "test.js",
            impasto::ui::text::MonoShaper::default(),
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
        let mut session = match impasto_javascript::session::JsSession::open(
            source,
            "test.js",
            impasto::ui::text::MonoShaper::default(),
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
    let result = impasto_javascript::session::JsSession::open(
        "import { label } from './link.js';",
        &dir.join("app.js").to_string_lossy(),
        impasto::ui::text::MonoShaper::default(),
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
        match impasto_javascript::session::JsSession::open_with(
            source,
            "launch.js",
            impasto::ui::text::MonoShaper::default(),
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
        match impasto_javascript::session::JsSession::open_with(
            source,
            "error.js",
            impasto::ui::text::MonoShaper::default(),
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
        let mut session = match impasto_javascript::session::JsSession::open_with(
            source,
            "promise.js",
            impasto::ui::text::MonoShaper::default(),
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
        match impasto_javascript::session::JsSession::open_with(
            r#"import { getString } from "@impasto/missing";"#,
            "missing.js",
            impasto::ui::text::MonoShaper::default(),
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
        match impasto_javascript::session::JsSession::open_with(
            r#"import { Clipboard } from "@impasto/clipboard/extra/deep";"#,
            "bare.js",
            impasto::ui::text::MonoShaper::default(),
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
        match impasto_javascript::session::JsSession::open_with(
            r#"import { getString } from "@impasto/clipboard/extra/host";"#,
            "nested.js",
            impasto::ui::text::MonoShaper::default(),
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
    let bytecode = impasto_javascript::session::compile_with_native_exports(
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
    let mut session = impasto_javascript::session::open_compiled(
        &bytecode,
        "app.bin",
        impasto::ui::text::MonoShaper::default(),
        no_log(),
        config,
    )
    .expect("load against the registered extension");
    session.metrics(&metrics());
    let frame = session.frame(session::FrameTime::at(0.0));
    assert!(texts(&frame).iter().any(|text| text == "2599"));
    assert!(session.take_faults().is_empty());
}

#[test]
fn open_script_session_handles_missing_empty_and_non_empty_module_lists() {
    let builtin = Module {
        name: "demo",
        specifier: "@impasto/demo/native",
        methods: vec![Method::sync("ping", |_| {
            Ok(PluginValue::Str("built".into()))
        })],
        exports: Default::default(),
    };
    let extension = Module {
        name: "Order",
        specifier: "@app/order/native",
        methods: vec![Method::sync("amount", |_| {
            Ok(PluginValue::Str("ext".into()))
        })],
        exports: Default::default(),
    };
    let make_config = || ModuleConfig {
        registry: std::sync::Arc::new(
            ModuleRegistry::with_extensions(vec![builtin.clone()], vec![extension.clone()])
                .expect("registry"),
        ),
        ..ModuleConfig::disconnected()
    };

    // 1. `modules: None` allows both built-in and extension modules.
    let both_src = r#"
        import { ping } from "@impasto/demo/native";
        import { amount } from "@app/order/native";
        import { mount, Text } from "impasto";
        mount(() => Text({ children: `${ping()}:${amount()}` }));
    "#;
    let mut session = impasto_javascript::session::open_script_session(
        impasto_javascript::session::ScriptProgram::Source(both_src.as_bytes()),
        "both.js",
        impasto::ui::text::MonoShaper::default(),
        no_log(),
        make_config(),
        impasto_javascript::session::ScriptEntryOptions {
            modules: None,
            trace: true,
        },
    )
    .expect("missing module list keeps built-ins and extensions");
    session.metrics(&metrics());
    let frame = session.frame(session::FrameTime::at(0.0));
    assert!(texts(&frame).iter().any(|text| text == "built:ext"));

    // 2. `modules: Some(&[])` blocks built-ins while preserving extension modules (both source & bytecode).
    let ext_only_src = r#"
        import { amount } from "@app/order/native";
        import { mount, Text } from "impasto";
        mount(() => Text({ children: amount() }));
    "#;
    let compiled = impasto_javascript::session::compile_with_native_exports(
        ext_only_src,
        "ext.js",
        true,
        ModuleRegistry::default(),
        &[("@app/order/native", &["amount"][..])],
    )
    .expect("compile extension-only bytecode");
    for (label, program) in [
        (
            "source",
            impasto_javascript::session::ScriptProgram::Source(ext_only_src.as_bytes()),
        ),
        (
            "bytecode",
            impasto_javascript::session::ScriptProgram::Bytecode(
                impasto_javascript::runtime::TrustedBytecode::from_compiled(&compiled),
            ),
        ),
    ] {
        let mut session = impasto_javascript::session::open_script_session(
            program,
            label,
            impasto::ui::text::MonoShaper::default(),
            no_log(),
            make_config(),
            impasto_javascript::session::ScriptEntryOptions {
                modules: Some(&[]),
                trace: false,
            },
        )
        .expect("empty allowlist preserves linked extensions");
        session.metrics(&metrics());
        let frame = session.frame(session::FrameTime::at(0.0));
        assert!(texts(&frame).iter().any(|text| text == "ext"));
    }

    let blocked = impasto_javascript::session::open_script_session(
        impasto_javascript::session::ScriptProgram::Source(both_src.as_bytes()),
        "blocked.js",
        impasto::ui::text::MonoShaper::default(),
        no_log(),
        make_config(),
        impasto_javascript::session::ScriptEntryOptions {
            modules: Some(&[]),
            trace: false,
        },
    );
    assert!(
        matches!(blocked, Err(Error::Script(_))),
        "empty allowlist must reject restricted built-ins"
    );

    // 3. Non-empty allowlist permits listed built-ins and extensions.
    let allow = vec!["demo".to_owned()];
    let mut allowed = impasto_javascript::session::open_script_session(
        impasto_javascript::session::ScriptProgram::Source(both_src.as_bytes()),
        "allowed.js",
        impasto::ui::text::MonoShaper::default(),
        no_log(),
        make_config(),
        impasto_javascript::session::ScriptEntryOptions {
            modules: Some(&allow),
            trace: false,
        },
    )
    .expect("non-empty allowlist enables listed built-in");
    allowed.metrics(&metrics());
    let frame = allowed.frame(session::FrameTime::at(0.0));
    assert!(texts(&frame).iter().any(|text| text == "built:ext"));
}
