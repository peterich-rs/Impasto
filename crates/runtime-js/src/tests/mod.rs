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

#[cfg(feature = "gallery-tests")]
#[path = "../../../../examples/gallery/tools/engine_tests.rs"]
mod gallery_tests;

mod dom_and_canvas;
mod list_and_scheduling;
mod motion_and_lifecycle;
mod phase4a_runtime_lifecycle;
mod regressions;
mod runtime_modules;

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

    // Verify every protocol `PropId` and `bindings::GESTURES` key is declared in JSX Props types.
    let types_dts = &files["impasto/types.d.ts"];
    let (prop_names, gesture_names) = super::player::declared_prop_and_gesture_names();
    for &name in prop_names.iter().chain(gesture_names.iter()) {
        let optional = format!("{name}?:");
        let required = format!("{name}:");
        assert!(
            types_dts.contains(&optional) || types_dts.contains(&required),
            "native JSX prop/gesture `{name}` is missing from impasto/types.d.ts"
        );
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
