use impasto::session;
use impasto::ui::scene::Command;
use impasto::ui::text::test_support::mono_text;
#[cfg(feature = "gallery-tests")]
use session::{EventType, ImmediateExec, Method, Module, ModuleRegistry, PluginValue};
use session::{Metrics, ModuleConfig, Session};

#[cfg(feature = "gallery-tests")]
const LINKING_EVENTS: &[EventType] = &[EventType {
    name: "url",
    payload: "{ url: string }",
}];

fn no_log() -> super::ConsoleLog {
    Box::new(|level, line| {
        if std::env::var("IMPASTO_TEST_LOG").is_ok() {
            eprintln!("[js {level}] {line}");
        }
    })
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
        tree: &'a impasto::ui::scene::LayerTree,
        id: impasto::ui::scene::LayerId,
        tx: f32,
        ty: f32,
        visit: &mut dyn FnMut(&'a Command, f32, f32),
    ) {
        let Some(layer) = tree.layers.get(id.0 as usize) else {
            return;
        };
        let (mut next_x, mut next_y) = (tx, ty);
        match layer.kind {
            impasto::ui::scene::LayerKind::Offset { x, y } => {
                next_x += x;
                next_y += y;
            }
            impasto::ui::scene::LayerKind::Transform {
                translate_x,
                translate_y,
                ..
            } => {
                next_x += translate_x;
                next_y += translate_y;
            }
            impasto::ui::scene::LayerKind::Picture { picture } => {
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
#[path = "../../../../../examples/gallery/tools/engine_tests.rs"]
mod gallery_tests;

mod fault_injection;

fn tsx(source: &str) -> String {
    crate::bundler::compile_module(std::path::Path::new("main.tsx"), source)
        .expect("compile JSX")
        .code
}

#[test]
fn declarations_match_native_exports() {
    use std::fmt::Write;
    let files = super::type_definitions();
    for (path, declarations) in &files {
        crate::bundler::compile_module(std::path::Path::new(path), declarations)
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
        let decl_path = match module {
            "impasto" => "impasto/index.d.ts",
            "impasto/motion" => "impasto/motion.d.ts",
            "impasto/canvas" => "impasto/canvas.d.ts",
            "impasto/debug" => "impasto/debug.d.ts",
            "impasto:rt" => "impasto/globals.d.ts",
            _ => panic!("unexpected module in compile_declarations: {module}"),
        };
        let declarations = &files[decl_path];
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
        assert_eq!(declared, names, "declaration mismatch for {module}");
        if module == "impasto:rt" {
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
    assert_eq!(
        files.len(),
        7,
        "expected 7 declaration files: {:?}",
        files.keys().collect::<Vec<_>>()
    );
    assert!(
        !types_dts.contains("Partial<P>[]"),
        "split must use exact tuple generics"
    );
    assert!(!types_dts.contains("onImageLoad?:") && !types_dts.contains("onImageError?:"));
    assert!(!types_dts.contains("onHover?:") && !types_dts.contains("onLeave?:"));
    assert!(!types_dts.contains("scrollController?:") && !types_dts.contains("horizontal?:"));
    assert!(
        !types_dts.contains("brightness:")
            && !types_dts.contains("scale: number;")
            && !types_dts.contains("padding: Insets;")
    );
    assert!(!types_dts.contains("w: number; h: number;"));
    assert!(types_dts.contains("onKeyUp?: (event: KeyEvent) => void;"));
    assert!(types_dts.contains("onKeyDown?: (event: KeyEvent) => void;"));
    assert!(
        types_dts.contains("focusScope?: boolean;") && types_dts.contains("tabOrder?: number;")
    );
    for type_name in [
        "export type SemanticsRole =",
        "export interface ViewState",
        "export type KeyboardType =",
        "export type ImeAction =",
        "export type AutofillHint =",
        "export type OverlayPlacement =",
    ] {
        assert!(types_dts.contains(type_name), "missing {type_name}");
    }
    let code = tsx(&script);
    let bytecode = super::compile(&code, "main.js", true).expect("compile catalog");
    let result = super::open_compiled(
        &bytecode,
        "main.js",
        impasto::ui::text::MonoShaper::default(),
        no_log(),
        ModuleConfig::disconnected(),
    );
    assert!(result.is_ok(), "{:?}", result.err());
}
