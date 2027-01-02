#[allow(clippy::expect_used, reason = "test fixtures and process assertions")]
mod tests {
    use std::{
        fs,
        path::PathBuf,
        process::{Command, Output},
        sync::atomic::{AtomicU64, Ordering},
        time::{SystemTime, UNIX_EPOCH},
    };
    static SANDBOX_SEQ: AtomicU64 = AtomicU64::new(0);
    struct Sandbox(PathBuf);
    impl Sandbox {
        fn new() -> Self {
            let stamp = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .expect("clock")
                .as_nanos();
            let seq = SANDBOX_SEQ.fetch_add(1, Ordering::Relaxed);
            let dir = std::env::temp_dir()
                .join(format!("impasto-cli-{}-{stamp}-{seq}", std::process::id()));
            fs::create_dir(&dir).expect("sandbox");
            Self(dir)
        }
        fn cli(&self, args: &[&str]) -> Output {
            Command::new(env!("CARGO_BIN_EXE_impasto"))
                .args(args)
                .current_dir(&self.0)
                .output()
                .expect("impasto")
        }
    }
    impl Drop for Sandbox {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }
    fn success(output: Output) {
        assert!(
            output.status.success(),
            "{}\n{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
    }

    #[test]
    fn pack_accepts_an_output_in_the_working_directory() {
        let sandbox = Sandbox::new();
        fs::write(
            sandbox.0.join("main.ts"),
            "export const result = 'pack-fixture';",
        )
        .expect("entry");
        success(sandbox.cli(&["pack", "main.ts", "out.js"]));
        let output = fs::read_to_string(sandbox.0.join("out.js")).expect("packed output");
        assert!(
            output.contains("pack-fixture") && output.contains("result"),
            "{output}"
        );
    }

    #[test]
    fn removed_app_tables_provide_migration_errors() {
        let sandbox = Sandbox::new();
        fs::create_dir(sandbox.0.join("src")).expect("src");
        fs::write(sandbox.0.join("src/main.tsx"), "export {};").expect("entry");
        for (table, migration) in [("theme", "setTheme"), ("i18n", "Load translations")] {
            fs::write(
                sandbox.0.join("app.toml"),
                format!("name = 'legacy'\nversion = '1.0.0'\ntargets = ['macos']\n[{table}]\n"),
            )
            .expect("manifest");
            let output = sandbox.cli(&["pack", "src/main.tsx", "out.js"]);
            assert!(!output.status.success(), "[{table}] was accepted");
            let error = String::from_utf8_lossy(&output.stderr);
            assert!(
                error.contains(&format!("[{table}] was removed")) && error.contains(migration),
                "{error}"
            );
            assert!(!sandbox.0.join("out.js").exists());
        }
    }

    #[test]
    fn standalone_devtools_resolves_clipboard() {
        let sandbox = Sandbox::new();
        let clipboard_dir = sandbox.0.join("fixtures/clipboard");
        let devtools_dir = sandbox.0.join("fixtures/devtools");
        fs::create_dir_all(clipboard_dir.join("src")).expect("clipboard src");
        fs::create_dir_all(devtools_dir.join("src")).expect("devtools src");
        fs::create_dir_all(devtools_dir.join("rust/src")).expect("devtools rust src");
        fs::write(
            clipboard_dir.join("package.json"),
            r#"{"name":"@fixture/clipboard","version":"0.1.0","exports":{".":"./src/index.ts"}}"#,
        )
        .expect("clipboard package.json");
        fs::write(
            clipboard_dir.join("src/index.ts"),
            "export const clip = 1;\n",
        )
        .expect("clipboard index");
        fs::write(
            devtools_dir.join("package.json"),
            r#"{"name":"@fixture/devtools","version":"0.1.0","exports":{".":"./src/index.ts"}}"#,
        )
        .expect("devtools package.json");
        fs::write(
            devtools_dir.join("rust/Cargo.toml"),
            format!(
                "[package]\nname = \"fixture-devtools\"\nversion = \"0.1.0\"\nedition = \"2024\"\n[dependencies]\nimpasto = {{ version = {:?}, registry = \"impasto\" }}\n",
                impasto::VERSION
            ),
        )
        .expect("devtools Cargo.toml");
        fs::write(
            devtools_dir.join("rust/src/lib.rs"),
            "pub fn register(_registrar: &mut impasto::PluginRegistrar) {}\n",
        )
        .expect("devtools lib.rs");
        fs::write(
            devtools_dir.join("plugin.toml"),
            format!(
                "[plugin]\nplatforms = [\"macos\"]\n[rust]\npath = \"rust\"\n[dependencies]\n\"@fixture/clipboard\" = {{ path = {:?} }}\n",
                clipboard_dir.display()
            ),
        )
        .expect("devtools plugin.toml");
        fs::write(
            devtools_dir.join("src/index.ts"),
            "export { clip } from '@fixture/clipboard';\n",
        )
        .expect("devtools index");

        fs::create_dir(sandbox.0.join("src")).expect("src");
        fs::write(
            sandbox.0.join("src/main.tsx"),
            "export { clip } from '@fixture/devtools';\n",
        )
        .expect("entry");
        fs::write(
            sandbox.0.join("app.toml"),
            format!(
                "name = 'devtools-fixture'\nversion = '1.0.0'\ntargets = ['macos']\n[dependencies]\n'@fixture/devtools' = {{ path = {:?} }}\n",
                devtools_dir.display()
            ),
        )
        .expect("manifest");
        let sync = sandbox.cli(&["sync", "--platform", "macos"]);
        success(sync);
        let manifest: serde_json::Value = serde_json::from_slice(
            &fs::read(sandbox.0.join(".impasto/plugins-manifest.macos.json")).expect("manifest"),
        )
        .expect("parse manifest");
        assert!(manifest["entries"]["@fixture/devtools"].is_string());
        assert!(manifest["entries"]["@fixture/clipboard"].is_string());
        let lock = fs::read_to_string(sandbox.0.join("impasto.lock")).expect("lockfile");
        let lock = lock.parse::<toml::Table>().expect("lockfile syntax");
        assert_eq!(
            lock["graph"]["@fixture/devtools"]
                .as_array()
                .expect("dependencies")[0]
                .as_str(),
            Some("@fixture/clipboard")
        );
    }

    #[test]
    fn concurrent_flavor_sync_uses_separate_native_inputs() {
        let sandbox = Sandbox::new();
        fs::create_dir(sandbox.0.join("src")).expect("src");
        fs::write(sandbox.0.join("src/main.tsx"), "export {};").expect("entry");
        fs::write(
            sandbox.0.join("app.toml"),
            r###"
name = "flavor-sync-fixture"
version = "1.0.0"
targets = ["android", "macos"]
[flavors.dev]
application_id = "com.example.flavor.dev"
bundle_id = "com.example.flavor.dev"
display_name = "Development"
[flavors.dev.branding]
launch_background = "#12AB34"
[flavors.dev.defines]
"process.env.FLAVOR" = "'dev'"
[flavors.prod]
application_id = "com.example.flavor.prod"
bundle_id = "com.example.flavor.prod"
display_name = "Production"
[flavors.prod.branding]
launch_background = "#ABCDEF"
[flavors.prod.defines]
"process.env.FLAVOR" = "42"
"###,
        )
        .expect("manifest");
        let results = std::thread::scope(|scope| {
            let dev = scope.spawn(|| sandbox.cli(&["sync", "--flavor", "dev"]));
            let prod = scope.spawn(|| sandbox.cli(&["sync", "--flavor", "prod"]));
            [dev.join().expect("dev"), prod.join().expect("prod")]
        });
        for output in results {
            success(output);
        }
        for (flavor, name, color, ty) in [
            ("dev", "Development", "#12ab34", "string"),
            ("prod", "Production", "#abcdef", "number"),
        ] {
            let generated = sandbox.0.join(".impasto/flavors").join(flavor);
            let props = fs::read_to_string(generated.join("android/plugins.properties"))
                .expect("Gradle props");
            assert!(props.contains(&format!("applicationId=com.example.flavor.{flavor}")));
            assert!(props.contains(&format!("appName={name}")));
            let colors = fs::read_to_string(
                generated.join("android/branding/values/impasto_brand_launch_color.xml"),
            )
            .expect("branding");
            assert!(colors.contains(color));
            let config = fs::read_to_string(generated.join("darwin/macos/Generated.xcconfig"))
                .expect("Xcode config");
            assert!(config.contains(&format!(
                "PRODUCT_BUNDLE_IDENTIFIER = com.example.flavor.{flavor}"
            )));
            let defines =
                fs::read_to_string(generated.join("types/defines.d.ts")).expect("define types");
            assert!(defines.contains(&format!("FLAVOR: {ty}")));
            for target in ["android", "macos"] {
                assert!(
                    generated
                        .join(format!("plugins-manifest.{target}.json"))
                        .is_file()
                );
            }
        }
        assert!(
            !sandbox
                .0
                .join(".impasto/android/plugins.properties")
                .exists()
        );
    }

    #[test]
    fn flavor_defines_and_contract_are_isolated() {
        let sandbox = Sandbox::new();
        fs::create_dir(sandbox.0.join("src")).expect("src");
        fs::create_dir(sandbox.0.join("assets")).expect("assets");
        fs::write(
            sandbox.0.join("src/main.tsx"),
            "console.log(BASE_VALUE, FLAVOR_VALUE, COMMAND_VALUE);",
        )
        .expect("entry");
        fs::write(
            sandbox.0.join("app.toml"),
            r#"
name = "flavor-fixture"
version = "1.0.0"
targets = ["macos"]
[defines]
BASE_VALUE = "'base'"
FLAVOR_VALUE = "'plain'"
COMMAND_VALUE = "'manifest'"
[flavors.dev]
bundle_id = "com.example.flavor.dev"
display_name = "Development"
[flavors.dev.defines]
FLAVOR_VALUE = "'developer'"
COMMAND_VALUE = "'flavor'"
[flavors.prod.defines]
FLAVOR_VALUE = "'production'"
"#,
        )
        .expect("manifest");
        let [dev, prod] = std::thread::scope(|scope| {
            let dev = scope.spawn(|| {
                sandbox.cli(&[
                    "build",
                    "bundle",
                    "--debug",
                    "--flavor",
                    "dev",
                    "--define",
                    "COMMAND_VALUE='cli'",
                ])
            });
            let prod =
                scope.spawn(|| sandbox.cli(&["build", "bundle", "--debug", "--flavor", "prod"]));
            [dev.join().expect("dev"), prod.join().expect("prod")]
        });
        success(dev);
        success(prod);
        let load = |flavor: &str| {
            fs::read_to_string(sandbox.0.join(format!("build/flavors/{flavor}/app.js")))
                .expect("bundle")
        };
        let dev = load("dev");
        let prod = load("prod");
        for marker in ["base", "developer", "cli"] {
            assert!(dev.contains(marker), "{dev}");
        }
        assert!(
            prod.contains("production") && prod.contains("manifest"),
            "{prod}"
        );
        success(sandbox.cli(&[
            "pack",
            "src/main.tsx",
            "packed.js",
            "--flavor",
            "dev",
            "--define",
            "COMMAND_VALUE='cli'",
        ]));
        let packed = fs::read_to_string(sandbox.0.join("packed.js")).expect("packed");
        assert!(
            packed.contains("developer") && packed.contains("cli"),
            "{packed}"
        );
        let wrong_flavor = sandbox.cli(&[
            "build",
            "bundle",
            "--flavor",
            "prod",
            "--installed-manifest",
            "build/flavors/dev/plugins-manifest.json",
        ]);
        assert!(!wrong_flavor.status.success());
        assert!(String::from_utf8_lossy(&wrong_flavor.stderr).contains("flavor"));
        assert!(
            !sandbox
                .cli(&["build", "bundle", "--flavor", "unknown"])
                .status
                .success()
        );
        assert!(
            !sandbox
                .cli(&[
                    "build",
                    "bundle",
                    "--define",
                    "BASE_VALUE=1",
                    "--define",
                    "BASE_VALUE=2",
                ])
                .status
                .success()
        );
    }

    #[test]
    fn strict_template_rejects_undeclared_builtin_imports() {
        let sandbox = Sandbox::new();
        fs::create_dir(sandbox.0.join("src")).expect("src");
        fs::write(
            sandbox.0.join("app.toml"),
            "name = 'strict-fixture'\nversion = '1.0.0'\ntargets = ['macos']\n",
        )
        .expect("manifest");
        fs::write(
            sandbox.0.join("src/main.tsx"),
            "import { createAudioPlayer } from '@impasto/audio'; console.log(createAudioPlayer);",
        )
        .expect("entry");
        let result = sandbox.cli(&["pack", "src/main.tsx", "out.js"]);
        assert!(!result.status.success());
        assert!(String::from_utf8_lossy(&result.stderr).contains("[dependencies]"));
    }

    #[test]
    fn pack_js_resolves_declared_package_dependency() {
        let sandbox = Sandbox::new();
        let pkg = sandbox.0.join("fixtures/ui-kit");
        fs::create_dir_all(pkg.join("src")).expect("package src");
        fs::write(
            pkg.join("package.json"),
            r#"{"name":"@impasto/ui-kit","version":"0.1.0","type":"module","exports":{".":"./src/index.ts"}}"#,
        )
        .expect("package.json");
        fs::write(
            pkg.join("src/index.ts"),
            "export const badge = 'declared-js-pkg-ok';\n",
        )
        .expect("package entry");
        fs::create_dir(sandbox.0.join("src")).expect("src");
        fs::write(
            sandbox.0.join("app.toml"),
            "name = 'pack-dep-fixture'\nversion = '1.0.0'\ntargets = ['macos']\n[dependencies]\n\"@impasto/ui-kit\" = { path = \"fixtures/ui-kit\" }\n",
        )
        .expect("app.toml");
        fs::write(
            sandbox.0.join("src/main.tsx"),
            "import { badge } from '@impasto/ui-kit';\nexport const out = badge;\n",
        )
        .expect("entry");
        success(sandbox.cli(&["pack", "src/main.tsx", "out.js"]));
        let packed = fs::read_to_string(sandbox.0.join("out.js")).expect("packed output");
        assert!(packed.contains("declared-js-pkg-ok"), "{packed}");
    }

    #[test]
    fn standalone_pack_resolves_an_explicit_project_and_validates_defines() {
        let sandbox = Sandbox::new();
        let project = sandbox.0.join("external");
        fs::create_dir(&project).expect("project directory");
        fs::write(project.join("main.js"), "console.log(REPLAY_VERSION);").expect("entry");
        success(sandbox.cli(&[
            "--project",
            "external",
            "pack",
            "main.js",
            "build/replay.js",
            "--define",
            "REPLAY_VERSION='seeded-replay'",
        ]));
        let bundle = fs::read_to_string(project.join("build/replay.js")).expect("bundle");
        assert!(bundle.contains("seeded-replay"));
        assert!(!bundle.contains("REPLAY_VERSION"));
        let failed = sandbox.cli(&[
            "--project",
            "external",
            "pack",
            "main.js",
            "build/invalid.js",
            "--define",
            "REPLAY_VERSION=1",
            "--define",
            "REPLAY_VERSION=2",
        ]);
        assert!(!failed.status.success());
        assert!(String::from_utf8_lossy(&failed.stderr).contains("REPLAY_VERSION"));
        assert!(!project.join("build/invalid.js").exists());
    }

    #[test]
    fn external_app_builds_checks_and_runs_without_a_window() {
        let mut sandbox = Sandbox::new();
        success(sandbox.cli(&["create", "sample"]));
        sandbox.0.push("sample");
        assert_eq!(
            image::image_dimensions(sandbox.0.join("assets/logo.png")).expect("starter icon"),
            (1024, 1024)
        );
        // Standard native project assets live directly in the editable platform directories.
        let android_res = sandbox.0.join("android/app/src/main/res");
        assert_eq!(
            image::image_dimensions(android_res.join("mipmap-mdpi/ic_launcher.png"))
                .expect("mdpi launcher"),
            (48, 48)
        );
        assert_eq!(
            image::image_dimensions(android_res.join("mipmap-xxxhdpi/ic_launcher.png"))
                .expect("xxxhdpi launcher"),
            (192, 192)
        );
        assert!(
            android_res
                .join("mipmap-anydpi-v26/ic_launcher.xml")
                .is_file()
        );
        assert!(android_res.join("drawable/launch_background.xml").is_file());
        assert!(android_res.join("values/styles.xml").is_file());
        assert!(android_res.join("values-night/styles.xml").is_file());
        assert!(android_res.join("values-v31/styles.xml").is_file());
        assert!(
            sandbox
                .0
                .join("android/app/src/debug/AndroidManifest.xml")
                .is_file()
        );
        assert!(
            sandbox
                .0
                .join("android/app/src/main/kotlin/dev/impasto/sample/MainActivity.kt")
                .is_file()
        );
        assert!(
            !sandbox.0.join(".impasto/android/branding").exists(),
            "new apps own icons natively and should not generate hidden branding glue by default"
        );
        assert_eq!(
            image::image_dimensions(
                sandbox.0.join(
                    "ios/Runner/Assets.xcassets/AppIcon.appiconset/Icon-App-1024x1024@1x.png"
                )
            )
            .expect("iOS 1024 icon"),
            (1024, 1024)
        );
        assert!(
            sandbox
                .0
                .join("ios/Runner/Base.lproj/LaunchScreen.storyboard")
                .is_file()
        );
        assert_eq!(
            image::image_dimensions(
                sandbox
                    .0
                    .join("macos/Runner/Assets.xcassets/AppIcon.appiconset/app_icon_512.png")
            )
            .expect("macOS 512 icon"),
            (512, 512)
        );
        assert!(
            sandbox
                .0
                .join("macos/Runner/DebugProfile.entitlements")
                .is_file()
        );
        assert!(
            sandbox
                .0
                .join("macos/Runner/Release.entitlements")
                .is_file()
        );
        let mut names = fs::read_dir(&sandbox.0)
            .expect("app")
            .map(|entry| {
                entry
                    .expect("entry")
                    .file_name()
                    .to_string_lossy()
                    .into_owned()
            })
            .collect::<Vec<_>>();
        names.sort();
        assert_eq!(
            names,
            [
                ".gitignore",
                ".impasto",
                "android",
                "app.toml",
                "assets",
                "ios",
                "macos",
                "src",
                "tests",
                "tsconfig.json"
            ]
        );
        success(sandbox.cli(&["analyze"]));
        fs::write(sandbox.0.join("src/probe.test.ts"),"import {signal,flush} from 'impasto'; const value=signal(1); flush(()=>value.set(2)); if(value()!==2)throw new Error('signal');").expect("test source");
        success(sandbox.cli(&["build", "bundle", "--debug"]));
        assert!(sandbox.0.join("build/app.js").is_file());
        let native = sandbox.cli(&["test"]);
        let linked = !String::from_utf8_lossy(&native.stderr).contains("not linked");
        if linked {
            success(native);
            success(sandbox.cli(&["build", "bundle"]));
            assert!(sandbox.0.join("build/app.bin").is_file());
            assert!(!sandbox.0.join("build/app.js").exists());
            success(sandbox.cli(&["test", "build/app.bin"]));
            fs::write(
                sandbox.0.join("src/probe.test.ts"),
                "throw new Error('intentional failure');",
            )
            .expect("failure test");
            let failed = sandbox.cli(&["test"]);
            assert!(!failed.status.success());
            assert!(String::from_utf8_lossy(&failed.stderr).contains("intentional failure"));
        }
        let ios = sandbox.cli(&["build", "ios"]);
        assert!(!ios.status.success());
        let reason = if cfg!(target_os = "macos") {
            "ios.development_team"
        } else {
            "requires macOS and Xcode"
        };
        assert!(String::from_utf8_lossy(&ios.stderr).contains(reason));
        success(sandbox.cli(&["clean"]));
        assert!(!sandbox.0.join("build").exists());
        assert!(sandbox.0.join("src/main.tsx").is_file());
        assert!(sandbox.0.join("app.toml").is_file());
    }
    /// Exercises the release linker and inspects the APK that Gradle actually packaged.
    #[test]
    #[ignore = "requires Android SDK/NDK, Gradle, and installed Android Rust targets"]
    fn audio_only_apk_prunes_video_and_webview() {
        let mut sandbox = Sandbox::new();
        success(sandbox.cli(&["create", "audio-only"]));
        sandbox.0.push("audio-only");
        let app = sandbox.0.join("app.toml");
        let mut manifest = fs::read_to_string(&app).expect("app manifest");
        let packages = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../packages");
        manifest.push_str(&format!(
            r#"
"@impasto/audio" = {{ path = {:?} }}
"@impasto/video" = {{ path = {:?} }}
"@impasto/webview" = {{ path = {:?} }}
"#,
            packages.join("audio").display(),
            packages.join("video").display(),
            packages.join("webview").display(),
        ));
        fs::write(app, manifest).expect("declare available plugins");
        fs::write(
            sandbox.0.join("src/main.tsx"),
            r#"import { createAudioPlayer } from "@impasto/audio";
void createAudioPlayer().then(player => player.close());"#,
        )
        .expect("audio-only entry");
        let build = sandbox.cli(&["build", "apk"]);
        let stdout = String::from_utf8_lossy(&build.stdout);
        let apk = PathBuf::from(stdout.lines().last().unwrap_or_default());
        success(build);
        let inspect = Command::new("python3")
            .arg("-c")
            .arg(
                r#"
import json, sys, zipfile
with zipfile.ZipFile(sys.argv[1]) as apk:
    manifest = json.loads(apk.read("assets/plugins-manifest.json"))
    modules = {item["specifier"] for item in manifest["modules"]}
    assert "@impasto/audio/native" in modules, modules
    assert not modules.intersection({"@impasto/video/native", "@impasto/webview/native"}), modules
    assert set(manifest["androidPermissions"]) == {"android.permission.INTERNET"}, manifest
    dex = b"".join(apk.read(name) for name in apk.namelist() if name.endswith(".dex"))
    assert b"dev/impasto/plugins/audio/" in dex
    assert b"dev/impasto/plugins/video/" not in dex and b"dev/impasto/plugins/webview/" not in dex
"#,
            )
            .arg(apk)
            .output()
            .expect("inspect release APK");
        success(inspect);
    }

    #[test]
    fn native_ui_test_runs_real_pointer_hit_testing_and_layout() {
        let mut sandbox = Sandbox::new();
        success(sandbox.cli(&["create", "counter"]));
        sandbox.0.push("counter");
        fs::write(
            sandbox.0.join("src/counter.test.tsx"),
            r#"
import { test, expect, screen, fire, trace } from "impasto:test";
import { signal, Text, View } from "impasto";

function Counter() {
    const count = signal(0);
    return <View style={{ padding: 12 }}>
        <View role="button" accessibilityLabel="increment" onClick={() => count.update(value => value + 1)}>
            <Text>Increment</Text>
        </View>
        <Text>{`Count ${count()}`}</Text>
    </View>;
}

test("click re-renders text", async () => {
    await screen.mount(() => <Counter />);
    const button = await screen.byLabel("increment");
    expect(screen.rect(button)?.width).toBeGreaterThan(5);
    const stats = await trace(() => fire.click(button));
    expect(stats.pointers).toBe(2);
    expect(await screen.byText("Count 1")).toBeVisible();
});
"#,
        )
        .expect("write test source");
        success(sandbox.cli(&["test", "--trace"]));
    }

    #[test]
    fn invalid_names_and_manifests_fail_before_writing_artifacts() {
        let sandbox = Sandbox::new();
        assert!(!sandbox.cli(&["create", "../escape"]).status.success());
        assert!(!sandbox.cli(&["create", "bad\"name"]).status.success());
        success(sandbox.cli(&["create", "valid"]));
        fs::write(
            sandbox.0.join("valid/app.toml"),
            "name = 'valid'\nversion = '0.1.0'\ntargets = ['windows']\n",
        )
        .expect("manifest");
        let result = Command::new(env!("CARGO_BIN_EXE_impasto"))
            .args(["build", "bundle"])
            .current_dir(sandbox.0.join("valid"))
            .output()
            .expect("invalid build");
        assert!(!result.status.success());
        assert!(!sandbox.0.join("valid/build").exists());
    }
    #[test]
    fn sync_preserves_platform_sources_and_keeps_unsupported_plugins_disabled() {
        let mut sandbox = Sandbox::new();
        success(sandbox.cli(&["create", "managed", "--with-rust"]));
        sandbox.0.push("managed");
        assert!(sandbox.0.join("rust/Cargo.toml").is_file());
        let activity = sandbox
            .0
            .join("android/app/src/main/kotlin/dev/impasto/managed/MainActivity.kt");
        let customized = fs::read_to_string(&activity).expect("Android entry")
            + "\n// Application customization\n";
        fs::write(&activity, &customized).expect("custom activity");
        let mobile = sandbox.0.join("mobile-fixture");
        fs::create_dir_all(mobile.join("rust/src")).expect("mobile plugin");
        fs::write(
            mobile.join("plugin.toml"),
            "[plugin]\nplatforms = [\"android\"]\n[rust]\npath = \"rust\"\n",
        )
        .expect("plugin manifest");
        fs::write(
            mobile.join("package.json"),
            r#"{"name":"@fixture/mobile","version":"0.1.0","exports":{".":"./index.ts"}}"#,
        )
        .expect("package manifest");
        fs::write(mobile.join("index.ts"), "export {};").expect("JS entry");
        fs::write(
            mobile.join("rust/Cargo.toml"),
            "[package]\nname = \"fixture-mobile\"\nversion = \"0.1.0\"\nedition = \"2024\"\n",
        )
        .expect("Rust manifest");
        fs::write(mobile.join("rust/src/lib.rs"), "").expect("Rust entry");
        let manifest = sandbox.0.join("app.toml");
        let mut app = fs::read_to_string(&manifest).expect("app manifest");
        app.push_str("\n\"@fixture/mobile\" = { path = \"./mobile-fixture\" }\n");
        fs::write(manifest, app).expect("declare mobile fixture");

        success(sandbox.cli(&["sync", "--platform", "macos"]));
        let generated = sandbox.0.join(".impasto/plugins-manifest.macos.json");
        let first = fs::read(&generated).expect("macOS manifest");
        success(sandbox.cli(&["sync", "--platform", "macos"]));
        assert_eq!(fs::read(&generated).expect("synced manifest"), first);
        assert_eq!(
            fs::read_to_string(activity).expect("custom entry"),
            customized
        );
        let contents: serde_json::Value = serde_json::from_slice(&first).expect("plugin manifest");
        assert_eq!(
            contents["disabledEntries"],
            serde_json::json!(["@fixture/mobile"])
        );
        assert!(
            contents["modules"]
                .as_array()
                .expect("native modules")
                .iter()
                .any(|module| module["specifier"] == "@app/managed/native")
        );
        let entry = fs::read_to_string(sandbox.0.join(".impasto/cargo/entry-macos/Cargo.toml"))
            .expect("generated macOS crate");
        assert!(entry.contains("default-features = false"));

        let stale = sandbox.0.join(".impasto/cargo/registry-ios/Cargo.toml");
        let registry = fs::read_to_string(&stale).expect("iOS registry");
        fs::write(
            &stale,
            registry + "\nremoved = { path = \"/impasto-test-removed-plugin\" }\n",
        )
        .expect("stale dependency");
        success(sandbox.cli(&["sync", "--platform", "macos"]));
        let workspace = fs::read_to_string(sandbox.0.join(".impasto/cargo/Cargo.toml"))
            .expect("generated workspace");
        assert!(!workspace.contains("registry-ios"));
    }

    #[test]
    fn add_rejects_builtin_and_accepts_explicit_path_dependency() {
        let mut sandbox = Sandbox::new();
        success(sandbox.cli(&["create", "withpath"]));
        let pkg_dir = sandbox.0.join("local-pkg");
        fs::create_dir_all(pkg_dir.join("src")).expect("pkg src");
        fs::write(
            pkg_dir.join("package.json"),
            r#"{"name":"@impasto/glisse","version":"0.1.0","exports":{".":"./src/index.ts"}}"#,
        )
        .expect("pkg package.json");
        fs::write(pkg_dir.join("src/index.ts"), "export const glass = true;\n").expect("pkg index");
        sandbox.0.push("withpath");
        let builtin = sandbox.cli(&["add", "@impasto/http", "--rust"]);
        assert!(!builtin.status.success());
        let stderr = String::from_utf8_lossy(&builtin.stderr);
        assert!(stderr.contains("no longer bundled"), "{stderr}");
        success(sandbox.cli(&["add", "@impasto/glisse", "--path", "../local-pkg"]));
        let manifest = fs::read_to_string(sandbox.0.join("app.toml")).expect("app manifest");
        assert!(manifest.contains("@impasto/glisse"));
        let plugins_manifest: serde_json::Value = serde_json::from_slice(
            &fs::read(sandbox.0.join(".impasto/plugins-manifest.macos.json"))
                .expect("plugins manifest"),
        )
        .expect("parse manifest");
        assert!(
            plugins_manifest["entries"]["@impasto/glisse"].is_string(),
            "explicit @impasto/glisse path dep must be written into PluginManifest.entries: {plugins_manifest}"
        );
    }

    #[test]
    fn multi_target_sync_retains_all_targets_in_cargo_workspace() {
        let mut sandbox = Sandbox::new();
        success(sandbox.cli(&["create", "multi"]));
        sandbox.0.push("multi");
        success(sandbox.cli(&["sync", "--platform", "macos"]));
        success(sandbox.cli(&["sync", "--platform", "ios"]));
        success(sandbox.cli(&["sync", "--platform", "android"]));
        let workspace = fs::read_to_string(sandbox.0.join(".impasto/cargo/Cargo.toml"))
            .expect("generated workspace");
        assert!(workspace.contains("registry-macos"), "{workspace}");
        assert!(workspace.contains("entry-macos"), "{workspace}");
        assert!(workspace.contains("registry-ios"), "{workspace}");
        assert!(workspace.contains("entry-ios"), "{workspace}");
        assert!(workspace.contains("registry-android"), "{workspace}");
        assert!(workspace.contains("entry-android"), "{workspace}");
    }

    #[test]
    fn local_registry_resolves_rust_plugins_offline_and_initializes_dependencies_first() {
        let mut sandbox = Sandbox::new();
        success(sandbox.cli(&["create", "closure"]));
        sandbox.0.push("closure");
        let plugins = sandbox.0.join("plugins");
        let base = plugins.join("base");
        let consumer = plugins.join("consumer");
        for (root, name, extra, package_deps) in [
            (&base, "z-base", "", serde_json::json!({})),
            (
                &consumer,
                "a-consumer",
                "fixture-z-base = { version = \"0.1.0\", registry = \"impasto\" }",
                serde_json::json!({"@fixture/z-base": "file:../base"}),
            ),
        ] {
            fs::create_dir_all(root.join("rust/src")).expect("plugin sources");
            fs::create_dir_all(root.join("src")).expect("plugin JS");
            fs::write(root.join("src/index.ts"), "export {};").expect("JS entry");
            fs::write(
                root.join("plugin.toml"),
                "[plugin]\nplatforms = [\"macos\"]\n[rust]\npath = \"rust\"\n",
            )
            .expect("plugin manifest");
            fs::write(
                root.join("package.json"),
                serde_json::json!({
                    "name": format!("@fixture/{name}"),
                    "version": "0.1.0",
                    "exports": { ".": "./src/index.ts" },
                    "dependencies": package_deps,
                })
                .to_string(),
            )
            .expect("npm manifest");
            fs::write(root.join("rust/Cargo.toml"), format!(
                "[package]\nname = \"fixture-{name}\"\nversion = \"0.1.0\"\nedition = \"2024\"\n[dependencies]\nimpasto = {{ version = \"0.1.0\", registry = \"impasto\" }}\n{extra}\n"
            )).expect("Cargo manifest");
        }
        fs::write(
            base.join("rust/src/lib.rs"),
            r#"
pub struct Value(pub u32);
#[impasto::module(specifier = "@fixture/z-base/native", init = init)]
struct Provider;
impl Provider {
    fn init(ctx: &impasto::PluginContext) -> Result<Self, impasto::PluginInitError> {
        ctx.insert_extension(Value(42));
        Ok(Self)
    }
}
#[impasto::export]
impl Provider {
    pub fn ready() -> bool { true }
}
pub fn register(registrar: &mut impasto::PluginRegistrar) {
    registrar.add(Provider::plugin());
}
"#,
        )
        .expect("provider source");
        fs::write(
            consumer.join("rust/src/lib.rs"),
            r#"
#[impasto::module(specifier = "@fixture/a-consumer/native", init = init)]
struct Consumer(u32);
impl Consumer {
    fn init(ctx: &impasto::PluginContext) -> Result<Self, impasto::PluginInitError> {
        let value = ctx.extension::<fixture_z_base::Value>()
            .ok_or_else(|| impasto::PluginInitError::new("base plugin must initialize first"))?;
        Ok(Self(value.0))
    }
}
#[impasto::export]
impl Consumer {
    pub fn answer(&self) -> u32 { self.0 }
}
pub fn register(registrar: &mut impasto::PluginRegistrar) {
    registrar.add(Consumer::plugin());
}
"#,
        )
        .expect("consumer source");
        let app_manifest = sandbox.0.join("app.toml");
        let mut app = fs::read_to_string(&app_manifest).expect("app manifest");
        app.push_str(
            r#"

"@fixture/a-consumer" = { path = "./plugins/consumer" }
"@fixture/z-base" = { path = "./plugins/base" }
"#,
        );
        fs::write(app_manifest, app).expect("app dependencies");
        let sync = || {
            Command::new(env!("CARGO_BIN_EXE_impasto"))
                .args(["sync", "--platform", "macos"])
                .current_dir(&sandbox.0)
                .env("CARGO_NET_OFFLINE", "true")
                .output()
                .expect("offline impasto sync")
        };
        success(sync());
        let workspace = sandbox.0.join(".impasto/cargo");
        let tests = workspace.join("registry-macos/tests");
        fs::create_dir(&tests).expect("registry tests");
        fs::write(
            tests.join("registry_order.rs"),
            r#"
#[test]
fn builds_dependency_first() {
    let mut registrar = impasto::PluginRegistrar::default();
    impasto_registry_macos::register(&mut registrar);
    let modules = registrar.build(&impasto::PluginContext::default()).expect("build modules");
    let registry = impasto::abi::ModuleRegistry::new(modules);
    assert_eq!(registry.call("Consumer", "answer", &[]), Ok(impasto::abi::PluginValue::F64(42.0)));
}
"#,
        )
        .expect("registry test");
        success(
            Command::new("cargo")
                .current_dir(&workspace)
                .args([
                    "test",
                    "--offline",
                    "-p",
                    "impasto-registry-macos",
                    "--test",
                    "registry_order",
                ])
                .output()
                .expect("run local registry"),
        );
        let package_path = consumer.join("package.json");
        let mut package: serde_json::Value =
            serde_json::from_slice(&fs::read(&package_path).expect("plugin manifest"))
                .expect("JSON");
        package["dependencies"] = serde_json::json!({});
        fs::write(package_path, package.to_string()).expect("remove npm dependency");
        let result = sync();
        assert!(!result.status.success());
        let stderr = String::from_utf8_lossy(&result.stderr);
        assert!(
            stderr.contains("fixture-a-consumer")
                && stderr.contains("fixture-z-base")
                && stderr.contains("package.json"),
            "{stderr}"
        );
    }

    #[test]
    fn ios_manifest_and_options_are_validated_before_staging() {
        let mut sandbox = Sandbox::new();
        success(sandbox.cli(&["create", "iosprobe"]));
        sandbox.0.push("iosprobe");
        let manifest = sandbox.0.join("app.toml");
        let base = fs::read_to_string(&manifest).expect("default manifest");
        assert!(base.contains("\"ios\""));

        let non_ios = sandbox.cli(&["build", "bundle", "--ios-simulator"]);
        assert!(!non_ios.status.success());
        assert!(String::from_utf8_lossy(&non_ios.stderr).contains("--ios-simulator"));
        for (config, field) in [
            ("bundle_id = 'dev impasto.app'", "bundle_id"),
            ("development_team = 'wrong'", "development_team"),
            ("build_number = 0", "build_number"),
            ("url_schemes = ['bad scheme']", "url_schemes"),
            (
                "associated_domains = ['applinks:https://bad.test']",
                "associated_domains",
            ),
            ("device_families = [1, 1]", "device_families"),
            (
                "signing_certificate = 'Apple Development'",
                "signing_certificate",
            ),
            (
                "usage_descriptions = { NSCameraUsageDescription = '' }",
                "usage_descriptions",
            ),
            ("privacy_manifest = 'manifest.xml'", "privacy_manifest"),
        ] {
            fs::write(&manifest, format!("{base}\n[ios]\n{config}\n")).expect("iOS manifest");
            let failed = sandbox.cli(&["build", "ios", "--ios-simulator"]);
            assert!(!failed.status.success());
            assert!(String::from_utf8_lossy(&failed.stderr).contains(&format!("ios.{field}")));
        }
        fs::write(&manifest, &base).expect("restore valid manifest");
        for (args, message) in [
            (&["build", "ios-archive", "--debug"][..], "release"),
            (
                &["build", "ios", "--export-options", "settings.plist"][..],
                "build ipa",
            ),
            (&["build", "ipa"][..], "--export-options"),
            (&["run", "-d", "ios", "--watch", "--release"][..], "--watch"),
        ] {
            let failed = sandbox.cli(args);
            assert!(!failed.status.success());
            assert!(String::from_utf8_lossy(&failed.stderr).contains(message));
        }
        assert!(!sandbox.0.join("build").exists());
    }

    #[test]
    fn create_plugin_scaffolds_runnable_example_app() {
        let sandbox = Sandbox::new();
        success(sandbox.cli(&[
            "create",
            "demo-plugin",
            "--plugin",
            "--platforms",
            "ios,macos",
        ]));

        let plugin = sandbox.0.join("demo-plugin");
        let example = plugin.join("example");
        let manifest = fs::read_to_string(example.join("app.toml")).expect("example manifest");
        assert!(
            manifest.contains("name = \"demo-plugin-example\""),
            "{manifest}"
        );
        assert!(
            manifest.contains("targets = [\"ios\", \"macos\"]"),
            "{manifest}"
        );
        assert!(
            manifest.contains("\"@plugins/demo-plugin\" = { path = \"..\" }"),
            "{manifest}"
        );
        assert!(
            example
                .join("ios/Runner.xcodeproj/project.pbxproj")
                .is_file()
        );
        assert!(
            example
                .join("macos/Runner.xcodeproj/project.pbxproj")
                .is_file()
        );
        assert!(!example.join("android").exists());

        for target in ["ios", "macos"] {
            let swift_pkg = fs::read_to_string(
                example
                    .join(".impasto/darwin")
                    .join(target)
                    .join("ImpastoGeneratedPlugins/Package.swift"),
            )
            .expect("generated SwiftPM umbrella");
            assert!(swift_pkg.contains("ImpastoDemoPlugin"), "{swift_pkg}");

            let plugin_manifest = fs::read_to_string(
                example.join(format!(".impasto/plugins-manifest.{target}.json")),
            )
            .expect("example plugin manifest");
            assert!(
                plugin_manifest.contains("@plugins/demo-plugin"),
                "{plugin_manifest}"
            );
        }

        let run_in = |dir: &PathBuf, args: &[&str]| {
            Command::new(env!("CARGO_BIN_EXE_impasto"))
                .args(args)
                .current_dir(dir)
                .output()
                .expect("impasto")
        };

        success(run_in(&plugin, &["test"]));
        success(run_in(&example, &["test"]));
        success(run_in(
            &plugin,
            &["analyze", "--all-targets", "--deny-warnings"],
        ));
        success(run_in(
            &example,
            &["analyze", "--all-targets", "--deny-warnings"],
        ));
    }

    #[test]
    fn create_supports_custom_org_platforms_and_branding_sync() {
        let mut sandbox = Sandbox::new();
        success(sandbox.cli(&[
            "create",
            "acme-app",
            "--org",
            "com.acme",
            "--platforms",
            "android,ios,macos",
        ]));
        sandbox.0.push("acme-app");

        let manifest = fs::read_to_string(sandbox.0.join("app.toml")).expect("app.toml");
        assert!(manifest.contains("application_id = \"com.acme.acme_app\""));
        assert!(manifest.contains("bundle_id = \"com.acme.acme-app\""));
        assert!(!manifest.contains("[branding]"));

        let activity = fs::read_to_string(
            sandbox
                .0
                .join("android/app/src/main/kotlin/com/acme/acme_app/MainActivity.kt"),
        )
        .expect("MainActivity.kt");
        assert!(activity.contains("package com.acme.acme_app"));
        assert!(activity.contains("import dev.impasto.runner.GeneratedPluginRegistrant"));

        let gradle =
            fs::read_to_string(sandbox.0.join("android/app/build.gradle.kts")).expect("app gradle");
        assert!(gradle.contains("namespace = \"com.acme.acme_app\""));
        assert!(gradle.contains("applicationId = \"com.acme.acme_app\""));

        // Regenerate native branding assets with custom colors using `impasto branding sync`.
        success(sandbox.cli(&[
            "branding",
            "sync",
            "--icon",
            "assets/logo.png",
            "--icon-background",
            "#112233",
            "--launch-background",
            "#f3f1ec",
            "--launch-background-dark",
            "#171a20",
        ]));

        let icon_bg = fs::read_to_string(
            sandbox
                .0
                .join("android/app/src/main/res/values/ic_launcher_background.xml"),
        )
        .expect("icon bg xml");
        assert!(icon_bg.contains("#112233"), "{icon_bg}");
        let light_bg =
            fs::read_to_string(sandbox.0.join("android/app/src/main/res/values/colors.xml"))
                .expect("light colors xml");
        assert!(light_bg.contains("#f3f1ec"), "{light_bg}");
        let dark_bg = fs::read_to_string(
            sandbox
                .0
                .join("android/app/src/main/res/values-night/colors.xml"),
        )
        .expect("dark colors xml");
        assert!(dark_bg.contains("#171a20"), "{dark_bg}");

        let ios_launch_color = fs::read_to_string(
            sandbox
                .0
                .join("ios/Runner/Assets.xcassets/LaunchBackground.colorset/Contents.json"),
        )
        .expect("iOS LaunchBackground Contents.json");
        assert!(ios_launch_color.contains("\"appearance\": \"luminosity\""));
        assert!(
            sandbox
                .0
                .join("macos/Runner/Assets.xcassets/AppIcon.appiconset/app_icon_1024.png")
                .is_file()
        );

        #[cfg(target_os = "macos")]
        for plist in [
            "ios/Runner/Info.plist",
            "ios/Runner/PrivacyInfo.xcprivacy",
            "macos/Runner/Info.plist",
            "macos/Runner/DebugProfile.entitlements",
            "macos/Runner/Release.entitlements",
        ] {
            let lint = Command::new("plutil")
                .args(["-lint"])
                .arg(sandbox.0.join(plist))
                .output()
                .expect("plutil -lint");
            success(lint);
        }
    }

    #[test]
    fn build_bundle_reports_stage_progress_and_verbose_output_on_stderr() {
        let sandbox = Sandbox::new();
        fs::create_dir(sandbox.0.join("src")).expect("src");
        fs::create_dir(sandbox.0.join("assets")).expect("assets");
        fs::write(
            sandbox.0.join("src/main.tsx"),
            "export const value = 'progress-fixture';",
        )
        .expect("entry");
        fs::write(
            sandbox.0.join("app.toml"),
            "name = 'progress-fixture'\nversion = '1.0.0'\ntargets = ['macos']\n",
        )
        .expect("manifest");

        let normal = sandbox.cli(&["build", "bundle", "--debug"]);
        assert!(
            normal.status.success(),
            "{}",
            String::from_utf8_lossy(&normal.stderr)
        );
        assert!(
            normal.stdout.is_empty(),
            "stdout must stay clean: {}",
            String::from_utf8_lossy(&normal.stdout)
        );
        let normal_err = String::from_utf8_lossy(&normal.stderr);
        assert!(
            normal_err.contains("impasto: Preparing macos plugins...")
                && normal_err.contains("impasto: Bundling application (debug)..."),
            "{normal_err}"
        );
        assert!(!normal_err.contains("impasto: + "), "{normal_err}");

        let verbose = sandbox.cli(&["build", "bundle", "--debug", "-v"]);
        assert!(
            verbose.status.success(),
            "{}",
            String::from_utf8_lossy(&verbose.stderr)
        );
        let verbose_err = String::from_utf8_lossy(&verbose.stderr);
        assert!(
            verbose_err.contains("impasto: Oxc + Rolldown")
                && verbose_err.contains("impasto: + cargo run"),
            "{verbose_err}"
        );
    }
}
