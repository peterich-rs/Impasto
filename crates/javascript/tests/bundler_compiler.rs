#![allow(clippy::expect_used, reason = "test fixture and runtime assertions")]

use std::path::Path;

use impasto_javascript::bundler::compile_module;

#[test]
fn rejects_lowercase_and_namespaced_props() {
    for (source, expected) in [
        ("export default <view/>", "lowercase tag <view>"),
        (
            r#"import { View } from "impasto"; export default <View on:click={f} />"#,
            "namespaced",
        ),
    ] {
        let error = compile_module(Path::new("view.tsx"), source).expect_err("invalid JSX");
        assert!(error.contains(expected), "{error}");
    }
}

#[test]
fn lowers_hosts_and_control_flow_without_primitive_imports() {
    let output = compile_module(
        Path::new("view.tsx"),
        r#"
        import { View as V, Input, List, signal } from "impasto";
        const active = signal(true);
        export const render = () => <V class="p-4" style={{ opacity: active() ? 1 : 0 }} testID="root">
          <If when={active()}><Input /></If>
          <Each of={[1,2]}>{n => <V>{n()}</V>}</Each>
          <List items={[]} renderItem={() => <V/>} />
        </V>;
    "#,
    )
    .expect("compile");
    for helper in ["element", "prop", "bindProp", "cond", "each", "list"] {
        assert!(
            output.code.contains(&format!("_${helper}")),
            "{}",
            output.code
        );
    }
    assert!(output.code.contains("\"impasto:rt\""));
    assert!(output.code.contains(r#"import { signal } from "impasto";"#));
    assert!(output.code.contains("__impasto_h"));
    assert!(!output.map.to_json_string().is_empty());
}

#[test]
fn keeps_host_props_in_order_when_fusing_and_batching() {
    let output = compile_module(
        Path::new("view.tsx"),
        r#"
        import { View } from "impasto";
        export const render = () => <View
            role="button" focusable={false}
            class={first()} style={second()} class="p-4"
            ref={assign} testID={third()} testID={fourth()}
        />;
        export const spread = () => <View role="button" {...props()} class="p-4" />;
        export const children = () => <View children="ignored"><View /></View>;
        "#,
    )
    .expect("compile ordered props");
    let mut remaining = output.code.as_str();
    for statement in [
        r#"_$element("view", "role", "button", "focusable", false)"#,
        r#"_$bindProp(__impasto_hv0, "class", () => first(), "style", () => second())"#,
        r#"_$prop(__impasto_hv0, "class", "p-4")"#,
        "_$ref(assign, __impasto_hv0",
        r#"_$bindProp(__impasto_hv0, "testID", () => third(), "testID", () => fourth())"#,
        r#"_$element("view")"#,
        "_$spread(",
    ] {
        (_, remaining) = remaining
            .split_once(statement)
            .unwrap_or_else(|| panic!("missing or out-of-order {statement}: {}", output.code));
    }
    assert!(!output.code.contains("ignored"), "{}", output.code);
}

#[test]
fn tracks_dynamic_host_spreads_and_keeps_static_objects() {
    let output = compile_module(
        Path::new("view.tsx"),
        r#"
        import { View } from "impasto";
        export const dynamic = () => <View {...options()} />;
        export const dynamicObject = () => <View {...{ opacity: options().opacity }} />;
        export const staticObject = () => <View {...{ opacity: 1, onClick }} />;
    "#,
    )
    .expect("compile JSX spreads");
    for expected in [
        "_$spread(__impasto_hv0, () => options(), false)",
        "_$spread(__impasto_hv1, () => ({",
        "_$spread(__impasto_hv2, {",
    ] {
        assert!(
            output.code.contains(expected),
            "missing {expected}: {}",
            output.code
        );
    }
}

#[test]
fn unwraps_parenthesized_if_function_child_and_treats_in_operator_as_dynamic() {
    let output = compile_module(
        Path::new("view.tsx"),
        r#"
        import { View, Text } from "impasto";
        export const render = (user: any, store: any) => (
          <View active={"ready" in store}>
            <If when={user}>{((u) => <Text value={u().name} />)}</If>
          </View>
        );
        "#,
    )
    .expect("compile parenthesized If child and in operator");
    assert!(
        output
            .code
            .contains(r#"_$bindProp(__impasto_hv0, "active", () => "ready" in store)"#),
        "expected `in` expression to be wrapped reactively: {}",
        output.code
    );
    assert!(
        output.code.contains("((u) =>") || output.code.contains("((__impasto_h"),
        "expected parenthesized function child in <If>: {}",
        output.code
    );
    assert!(
        output
            .code
            .contains("(() => {\n\t\t\tconst __impasto_hx = __impasto_hw();")
            || output.code.contains("__impasto_hl"),
        "expected <If> function-child lowering with accessor: {}",
        output.code
    );
}

#[test]
fn validates_default_classes_only_on_host_primitives() {
    let output = compile_module(
        Path::new("view.tsx"),
        r#"import { View, View as V, Scroll } from "impasto";
const Card = () => <View />;
const Text = Card;
export const render = () => <>
<V class="bg-primary text-foreground rounded-(--radius) font-mono" />
<View class={"bad-a" || "p-2"} />
<Card class="custom" />
<Text class="custom-text" />
<Scroll contentContainerClass="removed-class" />
<View classList={({ bad: ok } as const)} />
<View class="bad-x bad bad" />
</>;
"#,
    )
    .expect("compile classes");
    assert_eq!(
        output.warnings,
        [
            "view.tsx:6:15: unknown Tailwind class `bad-a`",
            "view.tsx:10:21: unknown Tailwind class `bad`",
            "view.tsx:11:14: unknown Tailwind class `bad-x`",
            "view.tsx:11:20: unknown Tailwind class `bad`",
            "view.tsx:11:24: unknown Tailwind class `bad`",
        ]
    );
}

#[test]
fn warns_about_owner_dependent_calls_after_await() {
    let output = compile_module(
        Path::new("view.ts"),
        r#"
        import { cleanup, computed, effect, resource } from "impasto";
        export const run = async () => {
            cleanup(() => {});
            await ready();
            effect(() => {});
            computed(() => 1);
            resource(async () => 1);
        };
    "#,
    )
    .expect("compile async callback");
    assert_eq!(output.warnings.len(), 3, "{:?}", output.warnings);
    for warning in output.warnings {
        assert!(
            warning.contains("the reactive owner is unavailable after await")
                && warning.contains("before awaiting"),
            "{warning}"
        );
    }
}

#[cfg(any(feature = "bundler", feature = "bundler-wasm"))]
#[test]
fn validates_static_sksl_template_literals() {
    let path = Path::new("shader.ts");
    let import = r#"import { registerShaderProgram as register } from "impasto/canvas";"#;
    let sksl = r"half4 main(float2 coord) {\nreturn half4(1.0); }";
    compile_module(path, &format!("{import} register('valid', `{sksl}`);"))
        .expect("cooked SkSL template compiles");

    for source in [
        format!("{import} register('invalid', `half4 no_effect() {{ return half4(1.0); }}`);"),
        format!(
            "{import} const shader = `half4 no_effect() {{ return half4(1.0); }}`; register('invalid', shader);"
        ),
    ] {
        let error = compile_module(path, &source).expect_err("missing shader entry");
        assert!(error.contains("missing main"), "{error}");
    }

    compile_module(
        path,
        &format!("{import} function run(source: string) {{ register('dynamic', `${{source}}`); }}"),
    )
    .expect("interpolated shaders are checked at runtime");
}

#[test]
fn verifies_named_imports_and_keeps_type_only_uses_out_of_output() {
    let invalid = r#"import { singal } from "impasto"; singal(1);"#;
    let error = compile_module(Path::new("view.ts"), invalid).expect_err("typo");
    assert!(
        error.contains("has no export `singal`") && error.contains("did you mean `signal`"),
        "{error}"
    );
    let code = compile_module(
        Path::new("view.ts"),
        r#"
        import { ImageAsset, Text } from "impasto";
        export const a: ImageAsset | null = null;
    "#,
    )
    .expect("elide unused imports")
    .code;
    assert!(!code.contains("impasto"), "{code}");
}

#[test]
fn preserves_side_effects_of_unused_jsx_imports_while_dropping_framework_primitives() {
    let jsx = compile_module(
        Path::new("view.jsx"),
        r#"
        import { View } from "impasto";
        import { install } from "./polyfill.js";
        export const render = () => <View />;
    "#,
    )
    .expect("compile jsx");
    assert!(
        jsx.code.contains(r#"import "./polyfill.js";"#),
        "{}",
        jsx.code
    );
    assert!(!jsx.code.contains(r#"from "impasto""#), "{}", jsx.code);
    let tsx = compile_module(
        Path::new("view.tsx"),
        r#"
        import { View } from "impasto";
        import { TypeOnly } from "./types";
        export type Local = TypeOnly;
        export const render = () => <View />;
    "#,
    )
    .expect("compile tsx");
    assert!(!tsx.code.contains("./types"), "{}", tsx.code);
}

#[test]
fn rejects_replaced_packages_in_type_imports_and_reexports() {
    for name in [
        "solid-js",
        "solid-js/web",
        "@solidjs/router",
        "@impasto/solid-ui",
        "@impasto/solid-router/subpath",
        "@impasto/reactive",
        "@impasto/app",
        "@impasto/i18n",
        "@impasto/form",
        "@impasto/solid-renderer",
    ] {
        let source = format!("import type {{ Old }} from {name:?}; export type T = Old;");
        let error = compile_module(Path::new("view.ts"), &source).expect_err("removed dependency");
        assert!(
            error.contains(name) && error.contains("Import from") && error.contains(r#""impasto""#),
            "{error}"
        );
    }
}

#[test]
fn host_spreads_merge_overlapping_attributes_in_jsx_source_order() {
    let output = compile_module(
        Path::new("view.tsx"),
        r#"
        import { Canvas, View } from "impasto";
        export const trailing = (save: () => void, options: () => Record<string, unknown>) => (
            <View {...options()} onClick={save} />
        );
        export const leading = (fallback: () => void, options: () => Record<string, unknown>) => (
            <View onClick={fallback} {...options()} />
        );
        export const canvas = (paint: () => void, options: () => Record<string, unknown>) => (
            <Canvas {...{ draw: () => paint() }} {...options()} />
        );
    "#,
    )
    .expect("compile source-ordered spreads");
    assert!(
        output
            .code
            .contains("_$spread(__impasto_hv0, () => [options(), __impasto_hv1], false, true)")
            && output
                .code
                .contains("_$spread(__impasto_hv2, () => [__impasto_hv3, options()], false, true)")
            && output.code.contains("const __impasto_hv5 =")
            && output
                .code
                .contains("_$spread(__impasto_hv4, () => [__impasto_hv5, options()], false, true)"),
        "{}",
        output.code
    );
}

#[test]
fn ignores_classes_on_locally_shadowed_primitive_names() {
    let shadowed = compile_module(
        Path::new("shadow.tsx"),
        r#"
        import { View as V } from "impasto";
        function Demo(V: (props: { class?: string }) => unknown) {
            return <V class="custom-panel" />;
        }
        export const ok = (x: any) => <V class="p-2">{Demo(x)}</V>;
    "#,
    )
    .expect("compile shadowed alias");
    assert!(
        shadowed.warnings.is_empty(),
        "unexpected warnings: {:?}",
        shadowed.warnings
    );

    let unshadowed = compile_module(
        Path::new("unshadowed.tsx"),
        r#"
        import { View as V } from "impasto";
        export const bad = () => <V class="custom-panel" />;
    "#,
    )
    .expect("compile unshadowed alias");
    assert_eq!(
        unshadowed.warnings,
        ["unshadowed.tsx:3:44: unknown Tailwind class `custom-panel`"]
    );
}

#[cfg(feature = "bundler")]
mod linker {
    use impasto_javascript::bundler::{
        BundleOptions, ModuleCache, PluginManifest, WatchLinker, bundle, bundle_with_cache,
    };
    use std::{
        fs,
        path::{Path, PathBuf},
        sync::{
            Arc,
            atomic::{AtomicUsize, Ordering},
        },
    };

    struct App(PathBuf);
    impl App {
        fn new() -> Self {
            static NEXT: AtomicUsize = AtomicUsize::new(0);
            let root = std::env::temp_dir().join(format!(
                "impasto-bundler-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            fs::create_dir_all(root.join("src")).expect("create fixture");
            Self(root)
        }

        fn write(&self, name: &str, content: &str) -> PathBuf {
            let path = self.0.join(name);
            fs::create_dir_all(path.parent().expect("fixture parent")).expect("create parent");
            fs::write(&path, content).expect("write fixture");
            path
        }

        fn options(&self) -> BundleOptions {
            BundleOptions {
                root: self.0.clone(),
                framework: Path::new(env!("CARGO_MANIFEST_DIR")).join("../.."),
                entry: self.0.join("src/main.tsx"),
                ..BundleOptions::default()
            }
        }
    }

    impl Drop for App {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn externals_and_native_plugin_imports_survive_linking_and_prune_unused_exports() {
        let app = App::new();
        app.write(
            "src/main.tsx",
            r#"
            import { mount, Text } from "impasto";
            import { show } from "@impasto/fixture";
            import { label } from "@app/label";
            import { setting } from "settings";
            mount(() => <Text>{show() + label + setting}</Text>);
        "#,
        );
        app.write("src/label.ts", "export const label = '!';");
        let wrapper = app.write(
            "plugin/index.ts",
            r#"export { show, hidden } from "@impasto/fixture/native";"#,
        );
        let mut opts = app.options();
        opts.externals.insert("settings".into());
        opts.plugins = Some(PluginManifest::new(
            "macos".into(),
            [("@impasto/fixture".into(), wrapper)].into(),
            Default::default(),
            [(
                "@impasto/fixture/native".into(),
                vec!["show".into(), "hidden".into()],
            )],
        ));
        let bundle = bundle(opts).expect("link");
        assert_eq!(
            bundle.native_use["@impasto/fixture/native"],
            Some(["show".to_owned()].into())
        );
        assert!(
            bundle.code.contains("impasto:rt") && bundle.code.contains("settings"),
            "{}",
            bundle.code
        );
        assert!(!bundle.code.contains("hidden"));
    }

    #[test]
    fn links_vector_assets_and_lazy_modules() {
        let app = App::new();
        app.write("assets/icon.svg", r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24"><path d="M0 0 L24 0 L24 24 Z" fill="red"/></svg>"#);
        app.write("src/lazy.ts", "export const value = 1;");
        app.write(
            "src/main.tsx",
            r#"
            import icon from "../assets/icon.svg";
            export { icon };
            export const lazy = () => import("./lazy");
        "#,
        );
        let mut opts = app.options();
        opts.split = true;
        let output = bundle(opts).expect("link SVG and lazy module");
        assert!(
            output.code.contains("impasto:rt") && output.code.contains("vector"),
            "{}",
            output.code
        );
        assert!(!output.chunks.is_empty());
    }

    #[cfg(any(feature = "bundler", feature = "bundler-wasm"))]
    #[test]
    fn links_sksl_uniform_packing_and_font_registration() {
        let app = App::new();
        app.write(
            "assets/effect.sksl",
            r#"
            uniform float2 iResolution;
            uniform float intensity;
            half4 main(float2 coord) {
                float2 uv = coord / max(iResolution, float2(1.0));
                return half4(uv.x, uv.y, intensity, 1.0);
            }
        "#,
        );
        let font = app.0.join("assets/font.ttf");
        fs::copy(
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../engine/assets/fonts/Sans.ttf"),
            font,
        )
        .expect("copy fixture font");
        app.write(
            "src/main.tsx",
            r#"
            import effect, { packUniforms } from "../assets/effect.sksl";
            import font from "../assets/font.ttf";
            import { registerShaderProgram } from "impasto/canvas";
            export { font };
            export const shader = registerShaderProgram("gradient", effect);
            export const uniforms = packUniforms({ intensity: 0.5 });
        "#,
        );
        let output = bundle(app.options()).expect("link shader and font");
        assert!(
            output.code.contains("setFloat32") && output.code.contains("registerShaderProgram"),
            "{}",
            output.code
        );
        assert!(output.code.contains("asset:font.ttf") && output.code.contains("impasto:rt"));
    }

    #[test]
    fn hot_linker_lowers_module_urls_and_only_wraps_sync_components() {
        let app = App::new();
        app.write(
            "src/main.tsx",
            r#"
            import { View } from "impasto";
            export { resourceUrl } from "./resource.js";
            export const moduleUrl = import.meta.url;
            export function SyncView() { return <View />; }
            export const AsyncArrow = async () => <View />;
            export const AsyncFunction = (async function () { return <View />; });
        "#,
        );
        app.write(
            "src/resource.js",
            "export const resourceUrl = import.meta.url;",
        );
        let output = bundle(BundleOptions {
            hot: true,
            ..app.options()
        })
        .expect("link hot factories");
        let (_, state) = output
            .code
            .split_once("// impasto:hot-state\n")
            .expect("hot state");
        let (state, _) = state
            .split_once("\n// impasto:hot-state-end")
            .expect("end of hot state");
        let state: serde_json::Value = serde_json::from_str(state).expect("parse hot state");
        let factories = state["factories"].as_object().expect("hot factories");
        let entry = state["entry"].as_str().expect("entry factory");
        let main = factories[entry]["body"].as_str().expect("entry body");
        assert!(
            main.contains("metaUrl") && main.contains("\"src/main.tsx\""),
            "{main}"
        );
        assert!(main.contains("__impasto_hot.component"), "{main}");
        assert_eq!(
            factories[entry]["components"]
                .as_object()
                .expect("entry components")
                .keys()
                .map(String::as_str)
                .collect::<Vec<_>>(),
            ["SyncView"]
        );
        assert!(
            main.contains("async () =>") && main.contains("async function"),
            "{main}"
        );
        assert!(
            factories.values().any(|factory| {
                factory["body"].as_str().is_some_and(|body| {
                    body.contains("metaUrl") && body.contains("\"src/resource.js\"")
                })
            }),
            "{factories:?}"
        );
        assert!(
            factories.values().all(|factory| {
                factory["body"]
                    .as_str()
                    .is_some_and(|body| !body.contains("import.meta"))
            }),
            "{factories:?}"
        );
    }

    #[test]
    fn hot_linker_reuses_the_graph_after_a_view_change() {
        let app = App::new();
        let source = |label: &str| {
            format!(
                r#"
            import {{ Text, mount }} from "impasto";
            function Label() {{ return <Text>{label}</Text>; }}
            mount(() => <Label/>);
        "#
            )
        };
        let main = app.write("src/main.tsx", &source("before"));
        let options = || BundleOptions {
            hot: true,
            ..app.options()
        };
        let mut linker = WatchLinker::default();
        let first = linker.bundle(options()).expect("first link");
        app.write("src/main.tsx", &source("after"));
        linker.set_changes(Some(vec![main]));
        let next = linker.bundle(options()).expect("relink");
        assert!(first.code.contains("compileHotFactory") && first.code.contains("impasto:rt"));
        assert!(!first.code.eq(&next.code));
    }

    #[test]
    fn classes_handle_multibyte_whitespace_before_interpolation() {
        let output = super::compile_module(
            Path::new("demo.tsx"),
            &format!(
                r#"
                import {{ View }} from "impasto";
                export function Demo({{ gap }}: {{ gap: string }}) {{
                    return <View class={{`flex unknown-before{nb}${{gap}}`}} />;
                }}
                "#,
                nb = '\u{00A0}'
            ),
        )
        .expect("compiled");
        assert!(
            output
                .warnings
                .iter()
                .any(|warning| warning.contains("unknown-before")),
            "{:?}",
            output.warnings
        );
    }

    #[test]
    fn watch_linker_stays_incremental_across_syntax_error_and_fix() {
        let app = App::new();
        let main = app.write(
            "src/main.tsx",
            r#"
            import { Text, mount } from "impasto";
            import { label } from "./label";
            mount(() => <Text>{label}</Text>);
            "#,
        );
        let label = app.write("src/label.ts", "export const label = 'ok-1';");
        let options = || BundleOptions {
            hot: true,
            ..app.options()
        };
        let mut linker = WatchLinker::default();
        let first = linker.bundle(options()).expect("initial link");
        assert_eq!(linker.rebuild_count(), 1);
        assert!(first.code.contains("ok-1"));

        // Introduce a syntax error in `src/label.ts`.
        app.write("src/label.ts", "export const label = ;");
        linker.set_changes(Some(vec![label]));
        let err = linker.bundle(options());
        assert!(err.is_err(), "broken syntax must fail linking");
        assert_eq!(
            linker.rebuild_count(),
            1,
            "WatchLinker must NOT rebuild on syntax error"
        );

        // Fix the syntax error and edit `main.tsx` as well; recovery stays incremental!
        app.write("src/label.ts", "export const label = 'ok-2';");
        app.write(
            "src/main.tsx",
            r#"
            import { Text, mount } from "impasto";
            import { label } from "./label";
            mount(() => <Text>{label + "!"}</Text>);
            "#,
        );
        linker.set_changes(Some(vec![main]));
        let recovered = linker
            .bundle(options())
            .expect("incremental recovery after syntax fix");
        assert_eq!(
            linker.rebuild_count(),
            1,
            "WatchLinker must stay incremental across syntax error -> fix"
        );
        assert!(recovered.code.contains("ok-2"), "{}", recovered.code);
    }

    #[test]
    fn hot_module_cache_reuses_compiled_modules_and_metadata() {
        let app = App::new();
        app.write(
            "src/main.tsx",
            r#"
            import { Text, mount } from "impasto";
            import { Badge } from "./badge";
            mount(() => <Text><Badge /></Text>);
            "#,
        );
        app.write(
            "src/badge.tsx",
            r#"
            import { View } from "impasto";
            export function Badge() { return <View class="flex p-2" />; }
            "#,
        );
        let cache = ModuleCache::default();
        let opts = || BundleOptions {
            hot: true,
            ..app.options()
        };
        let first = bundle_with_cache(opts(), Some(&cache)).expect("first hot bundle");
        assert_eq!(cache.hits(), 0);
        let second = bundle_with_cache(opts(), Some(&cache)).expect("second hot bundle");
        assert!(
            cache.hits() >= 2,
            "expected hot ModuleCache hits >= 2, got {}",
            cache.hits()
        );
        assert_eq!(first.code, second.code);
    }

    #[test]
    fn bundle_options_custom_tailwind_theme_accepts_custom_classes() {
        let app = App::new();
        app.write(
            "src/main.tsx",
            r#"
            import { View, mount } from "impasto";
            mount(() => <View class="bg-fern tablet:rounded-card" />);
            "#,
        );
        // Without a custom theme, `bg-fern` and `tablet:rounded-card` produce warnings.
        let default_bundle = bundle(app.options()).expect("default bundle");
        assert!(
            default_bundle
                .warnings
                .iter()
                .any(|w| w.contains("bg-fern")),
            "expected unknown class warning without custom theme: {:?}",
            default_bundle.warnings
        );

        // With `BundleOptions.tailwind_theme`, custom theme classes produce zero warnings!
        let custom_theme = Arc::new(
            impasto::style::tailwind::Theme::from_css(
                "@theme { --color-fern: oklch(0.6 0.12 145); --radius-card: 0.75rem; --breakpoint-tablet: 40rem; }",
            )
            .expect("parse custom theme"),
        );
        let custom_bundle = bundle(BundleOptions {
            tailwind_theme: Some(custom_theme),
            ..app.options()
        })
        .expect("custom theme bundle");
        assert!(
            custom_bundle.warnings.is_empty(),
            "unexpected warnings with custom theme: {:?}",
            custom_bundle.warnings
        );

        // Automatic discovery from `theme.css` in app root also works when `tailwind_theme` is None.
        app.write(
            "theme.css",
            "@theme { --color-fern: oklch(0.6 0.12 145); --radius-card: 0.75rem; --breakpoint-tablet: 40rem; }",
        );
        let discovered = bundle(app.options()).expect("auto-discovered theme.css bundle");
        assert!(
            discovered.warnings.is_empty(),
            "unexpected warnings with theme.css: {:?}",
            discovered.warnings
        );
    }

    #[test]
    fn standalone_sdk_without_packages_dir_bundles_empty_and_manifest_apps() {
        let app = App::new();
        let sdk = App::new();
        app.write(
            "src/main.tsx",
            r#"
            import { mount, Text } from "impasto";
            mount(() => <Text>empty</Text>);
            "#,
        );
        // No `packages/` directory exists under `sdk.0`.
        assert!(!sdk.0.join("packages").exists());

        let empty_none = bundle(BundleOptions {
            root: app.0.clone(),
            framework: sdk.0.clone(),
            entry: app.0.join("src/main.tsx"),
            ..BundleOptions::default()
        })
        .expect("empty app without packages dir or manifest");
        assert!(empty_none.code.contains("impasto"), "{}", empty_none.code);

        let empty_manifest = bundle(BundleOptions {
            root: app.0.clone(),
            framework: sdk.0.clone(),
            entry: app.0.join("src/main.tsx"),
            plugins: Some(PluginManifest::new(
                "macos".into(),
                Default::default(),
                Default::default(),
                Vec::<(String, Vec<String>)>::new(),
            )),
            ..BundleOptions::default()
        })
        .expect("empty app with explicit empty manifest and no packages dir");
        assert!(
            empty_manifest.code.contains("impasto"),
            "{}",
            empty_manifest.code
        );

        let wrapper = app.write("ext-plugin/index.ts", "export const extValue = 42;");
        app.write(
            "src/main.tsx",
            r#"
            import { mount, Text } from "impasto";
            import { extValue } from "@impasto/ext";
            mount(() => <Text>{extValue}</Text>);
            "#,
        );
        let with_entry = bundle(BundleOptions {
            root: app.0.clone(),
            framework: sdk.0.clone(),
            entry: app.0.join("src/main.tsx"),
            plugins: Some(PluginManifest::new(
                "macos".into(),
                [("@impasto/ext".into(), wrapper)].into(),
                Default::default(),
                Vec::<(String, Vec<String>)>::new(),
            )),
            ..BundleOptions::default()
        })
        .expect("manifest entry app without packages dir");
        assert!(with_entry.code.contains("42"), "{}", with_entry.code);
    }

    #[test]
    fn rejects_implicit_packages_fallback_and_requires_explicit_manifest() {
        let app = App::new();
        let sdk_with_packages = App::new();
        sdk_with_packages.write(
            "packages/demo/package.json",
            r#"{"name":"@impasto/demo","exports":{".":"./index.ts","./native":"./native.ts"}}"#,
        );
        sdk_with_packages.write("packages/demo/plugin.toml", "name = \"demo\"\n");
        let demo_entry =
            sdk_with_packages.write("packages/demo/index.ts", "export const fromManifest = 99;");
        app.write(
            "src/main.tsx",
            r#"
            import { fromManifest } from "@impasto/demo";
            export const out = fromManifest;
            "#,
        );

        // (a) `framework/packages/demo/package.json` exists, `plugins: None` -> must fail.
        let err_with_dir = bundle(BundleOptions {
            root: app.0.clone(),
            framework: sdk_with_packages.0.clone(),
            entry: app.0.join("src/main.tsx"),
            plugins: None,
            ..BundleOptions::default()
        })
        .expect_err("plugins=None must not fall back to existing framework/packages/");
        let msg_with_dir = err_with_dir.to_string();
        assert!(
            msg_with_dir.contains("[dependencies]")
                && msg_with_dir.contains("PluginManifest")
                && msg_with_dir.contains("@impasto/demo"),
            "unexpected error (packages dir present): {msg_with_dir}"
        );

        // Empty manifest must also reject `@impasto/demo` even when `framework/packages/` exists.
        let err_empty_manifest = bundle(BundleOptions {
            root: app.0.clone(),
            framework: sdk_with_packages.0.clone(),
            entry: app.0.join("src/main.tsx"),
            plugins: Some(PluginManifest::new(
                "macos".into(),
                Default::default(),
                Default::default(),
                Vec::<(String, Vec<String>)>::new(),
            )),
            ..BundleOptions::default()
        })
        .expect_err("empty manifest must not fall back to framework/packages/");
        let msg_empty_manifest = err_empty_manifest.to_string();
        assert!(
            msg_empty_manifest.contains("[dependencies]")
                && msg_empty_manifest.contains("@impasto/demo"),
            "unexpected error (empty manifest): {msg_empty_manifest}"
        );

        // (b) `framework/packages/` does not exist, `plugins: None` -> must fail.
        let sdk_without_packages = App::new();
        assert!(!sdk_without_packages.0.join("packages").exists());
        let err_without_dir = bundle(BundleOptions {
            root: app.0.clone(),
            framework: sdk_without_packages.0.clone(),
            entry: app.0.join("src/main.tsx"),
            plugins: None,
            ..BundleOptions::default()
        })
        .expect_err("plugins=None without framework/packages/ must fail");
        let msg_without_dir = err_without_dir.to_string();
        assert!(
            msg_without_dir.contains("[dependencies]")
                && msg_without_dir.contains("PluginManifest")
                && msg_without_dir.contains("@impasto/demo"),
            "unexpected error (packages dir absent): {msg_without_dir}"
        );

        // (c) Explicit `PluginManifest` resolves and bundles successfully.
        let bundled = bundle(BundleOptions {
            root: app.0.clone(),
            framework: sdk_without_packages.0.clone(),
            entry: app.0.join("src/main.tsx"),
            plugins: Some(PluginManifest::new(
                "macos".into(),
                [("@impasto/demo".into(), demo_entry)].into(),
                Default::default(),
                Vec::<(String, Vec<String>)>::new(),
            )),
            ..BundleOptions::default()
        })
        .expect("explicit PluginManifest must resolve and bundle");
        assert!(bundled.code.contains("99"), "{}", bundled.code);
    }
}

#[test]
fn split_modules_reject_moved_and_deleted_aliases_and_reexports() {
    let path = Path::new("split.tsx");
    for (symbol, target_module) in [
        ("animate", "impasto/motion"),
        ("motionValue", "impasto/motion"),
        ("bindMotion", "impasto/motion"),
        ("Path2D", "impasto/canvas"),
        ("createOffscreenCanvas", "impasto/canvas"),
        ("invalidateCanvas", "impasto/canvas"),
        ("registerShaderProgram", "impasto/canvas"),
        ("debug", "impasto/debug"),
    ] {
        let import_err = compile_module(
            path,
            &format!(r#"import {{ {symbol} }} from "impasto"; void {symbol};"#),
        )
        .expect_err("moved export must fail from impasto");
        assert!(
            import_err.contains("has no export") && import_err.contains(target_module),
            "{symbol}: {import_err}"
        );

        let reexport_err =
            compile_module(path, &format!(r#"export {{ {symbol} }} from "impasto";"#))
                .expect_err("moved re-export must fail from impasto");
        assert!(
            reexport_err.contains("has no export") && reexport_err.contains(target_module),
            "{symbol}: {reexport_err}"
        );
    }

    for (module, alias) in [
        ("impasto", "stopAnimation"),
        ("impasto/motion", "stopAnimation"),
        ("impasto", "subtract"),
        ("impasto/motion", "subtract"),
        ("impasto/motion", "multiply"),
        ("impasto/motion", "divide"),
        ("impasto/motion", "modulo"),
    ] {
        let err = compile_module(
            path,
            &format!(r#"import {{ {alias} }} from "{module}"; void {alias};"#),
        )
        .expect_err("deleted alias must fail");
        assert!(err.contains("has no export"), "{module}.{alias}: {err}");
    }
}

#[test]
fn explicit_if_and_each_imports_compile_and_subpath_unused_imports_elide() {
    let source = r#"
        import { If, Each, If as Show, Each as For, View, Text, signal } from "impasto";
        import { motionValue, sub, mul, div, mod } from "impasto/motion";
        import { Path2D } from "impasto/canvas";
        import { debug } from "impasto/debug";
        export const App = () => {
            const ok = signal(true);
            const items = signal([1, 2]);
            return (
                <View>
                    <If when={ok()}>
                        <Each of={items()}>{(item) => <Text>{item()}</Text>}</Each>
                    </If>
                    <Show when={ok()}>
                        <For of={items()}>{(item) => <Text>{item()}</Text>}</For>
                    </Show>
                </View>
            );
        };
        export type Unused = typeof motionValue | typeof sub | typeof mul | typeof div | typeof mod | typeof Path2D | typeof debug;
    "#;
    let compiled = compile_module(Path::new("flow.tsx"), source).expect("compile explicit flow");
    assert!(compiled.code.contains("_$cond"), "{}", compiled.code);
    assert!(compiled.code.contains("_$each"), "{}", compiled.code);
    assert!(
        !compiled.code.contains("impasto/motion")
            && !compiled.code.contains("impasto/canvas")
            && !compiled.code.contains("impasto/debug"),
        "unused subpath imports must elide: {}",
        compiled.code
    );
    assert!(
        compiled
            .code
            .contains(r#"import { signal } from "impasto";"#),
        "only signal should remain imported from impasto: {}",
        compiled.code
    );

    let reexport = compile_module(
        Path::new("reexport.ts"),
        r#"export { If, Each } from "impasto"; export { sub, mul, div, mod } from "impasto/motion";"#,
    )
    .expect("valid re-exports from split modules");
    assert!(reexport.code.contains("If") && reexport.code.contains("Each"));
}
