#[allow(clippy::expect_used, reason = "test fixtures and process assertions")]
mod tests {
    use std::{
        fs,
        path::PathBuf,
        process::{Command, Output},
        sync::{
            Arc,
            atomic::{AtomicBool, AtomicU64, Ordering},
            mpsc,
        },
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
        fs::create_dir(sandbox.0.join("src")).expect("src");
        fs::write(
            sandbox.0.join("src/main.tsx"),
            "export { installDevtools } from '@impasto/devtools';",
        )
        .expect("entry");
        fs::write(
            sandbox.0.join("app.toml"),
            "name = 'devtools-fixture'\nversion = '1.0.0'\ntargets = ['macos']\n[dependencies]\n'@impasto/devtools' = 'builtin'\n",
        )
        .expect("manifest");
        success(sandbox.cli(&["pack", "src/main.tsx", "out.js"]));
        let bundle = fs::read_to_string(sandbox.0.join("out.js")).expect("bundle");
        assert!(bundle.contains("@impasto/clipboard/native"), "{bundle}");
        let lock = fs::read_to_string(sandbox.0.join("impasto.lock")).expect("lockfile");
        let lock = lock.parse::<toml::Table>().expect("lockfile syntax");
        assert_eq!(
            lock["graph"]["@impasto/devtools"]
                .as_array()
                .expect("dependencies")[0]
                .as_str(),
            Some("@impasto/clipboard")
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
    struct ReadyExec;

    impl impasto::abi::MethodExec for ReadyExec {
        fn spawn(&self, task: impasto::abi::HostFuture) {
            pollster::block_on(task);
        }
        fn worker(&self, settle: impasto::abi::Settle, work: impasto::abi::Work) {
            settle.send(work());
        }
        fn main_thread(&self, settle: impasto::abi::Settle, work: impasto::abi::Work) {
            settle.send(work());
        }
        fn now(&self, settle: impasto::abi::Settle, result: impasto::abi::PluginResult) {
            settle.send(result);
        }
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
        manifest.push_str(
            r#"
"@impasto/audio" = "builtin"
"@impasto/video" = "builtin"
"@impasto/webview" = "builtin"
"#,
        );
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
    fn android_host_scripts_load_in_the_native_runtime() {
        let sandbox = Sandbox::new();
        fs::write(
            sandbox.0.join("app.toml"),
            "name = 'host-script-fixture'\nversion = '1.0.0'\ntargets = ['android']\n",
        )
        .expect("manifest");
        fs::create_dir(sandbox.0.join("src")).expect("src");
        fs::write(sandbox.0.join("src/main.tsx"), "export {};").expect("entry");
        let framework = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
        let fixtures = framework.join("crates/embedder/android/apk/app/src/debug/assets/host-test");
        for fixture in [
            "autofill.js",
            "back-fallback.js",
            "canvas-path.js",
            "composited-webview.js",
            "composited-webview-matrix.js",
            "editor.js",
            "ime-resize.js",
            "platform-views.js",
            "restoration.js",
            "window-state.js",
        ]
        .map(|name| fixtures.join(name))
        .into_iter()
        .chain([framework.join("crates/testing/fixtures/frame-replay.js")])
        {
            let result = sandbox.cli(&["test", fixture.to_str().expect("fixture path")]);
            assert!(
                result.status.success(),
                "{}: {}\n{}",
                fixture.display(),
                String::from_utf8_lossy(&result.stdout),
                String::from_utf8_lossy(&result.stderr),
            );
            print!("{}", String::from_utf8_lossy(&result.stdout));
        }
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

    #[cfg(feature = "bundled-plugins")]
    #[test]
    fn native_capabilities_typecheck_and_link_from_the_public_packages() {
        let mut sandbox = Sandbox::new();
        success(sandbox.cli(&["create", "capabilities"]));
        sandbox.0.push("capabilities");
        fs::write(
            sandbox.0.join("src/main.tsx"),
            r#"
import { AppState } from "@impasto/app-state";
import { Clipboard, hasHtml, read, write } from "@impasto/clipboard";
import { getStatus } from "@impasto/connectivity";
import { FileSystem } from "@impasto/file-system";
import { isSupported } from "@impasto/haptics";
import { Linking } from "@impasto/linking";
import { Permission } from "@impasto/permissions";
import { shareText } from "@impasto/share";
import { asyncStorage, isSecureHostAvailable, keychain, storage } from "@impasto/storage";
import { mount, View } from "impasto";
import { getDeviceInfo } from "@impasto/system-info";

mount(() => <View />);
Clipboard.setString("copied");
const copied: string = Clipboard.getString();
storage.setString("sync-token", "ok");
storage.setBytes("sync-bytes", new Uint8Array([1, 2, 3]));
if (
  copied !== "copied" ||
  AppState.currentState !== "active" ||
  storage.getString("sync-token") !== "ok" ||
  storage.getBytes("sync-bytes")?.length !== 3 ||
  isSecureHostAvailable()
) {
  throw new Error("sync capability exports");
}
for (const plugin of [Clipboard, FileSystem]) {
  if ("addEventListener" in plugin || "removeEventListener" in plugin) {
    throw new Error("listener exposed on a module without events");
  }
}
let receivedURL: string | undefined;
let receivedState: string | undefined;
let receivedFocus: "true" | "false" | undefined;
let removedCalls = 0;
const removedListener = () => { removedCalls += 1; };
Linking.addEventListener("url", removedListener);
Linking.removeEventListener("url", removedListener);
Linking.addEventListener("url", ({ url }) => { receivedURL = url; });
AppState.addEventListener("change", (state) => { receivedState = state; });
AppState.addEventListener("focus", (focus) => { receivedFocus = focus; });
const initialURL: string | null = Linking.getInitialURL();
if (initialURL !== null) throw new Error("initial URL");

async function check() {
  const [[key, value]] = await asyncStorage.multiGet(["missing"]);
  if (key !== "missing" || value !== null) throw new Error("storage tuple");
  let keychainError = "";
  try { await keychain.get("missing"); } catch (error) { keychainError = String(error); }
  if (!keychainError.includes("[storage:host-unavailable]")) throw new Error("keychain needs a host");
  if (receivedURL !== "demo://open" || receivedState !== "inactive" ||
      receivedFocus !== "false" || removedCalls !== 0) {
    throw new Error("declared module events");
  }
  if ((await Permission.camera.status) !== "denied") throw new Error("permission status");
  if ((await getStatus()).isConnected || await isSupported() || !(await getDeviceInfo()).architecture) {
    throw new Error("unhosted capability defaults");
  }
  await write({ text: "rich", html: "<strong>rich</strong>" });
  if (!(await hasHtml()) || (await read()).html !== "<strong>rich</strong>" || Clipboard.getString() !== "rich") {
    throw new Error("clipboard formats");
  }
  let shareError = "";
  try { await shareText("fixture"); } catch (error) { shareError = String(error); }
  if (!shareError.includes("[share:host-unavailable]")) throw new Error("share needs a window");
  await FileSystem.writeText("fixture.txt", "cache", { scope: "cache", atomic: true });
  if (await FileSystem.exists("fixture.txt") || await FileSystem.readText("fixture.txt", "cache") !== "cache") {
    throw new Error("file system scope boundaries");
  }
  for (const size of [16, 8192]) {
    const bytes: Uint8Array = await FileSystem.read(`${size}.bin`);
    if (!(bytes instanceof Uint8Array) || bytes.length !== size || bytes[0] !== 65) {
      throw new Error(`file bytes ${size}`);
    }
  }
  console.log("capabilities passed");
}
void check().catch(error => console.error(error));
"#,
        )
        .expect("capabilities app");
        let manifest = sandbox.0.join("app.toml");
        let mut document = fs::read_to_string(&manifest)
            .expect("app manifest")
            .parse::<toml_edit::DocumentMut>()
            .expect("app TOML");
        for name in [
            "app-state",
            "clipboard",
            "connectivity",
            "file-system",
            "haptics",
            "linking",
            "permissions",
            "share",
            "storage",
            "system-info",
        ] {
            document["dependencies"][format!("@impasto/{name}")] = toml_edit::value("builtin");
        }
        fs::write(manifest, document.to_string()).expect("dependencies");
        success(sandbox.cli(&["analyze", "--platform", "macos"]));
        let paths = impasto::AppPaths::isolated(&sandbox.0).expect("sandbox directories");
        let documents = paths.document_dir().expect("documents");
        fs::write(documents.join("16.bin"), [65; 16]).expect("small file");
        fs::write(documents.join("8192.bin"), [65; 8192]).expect("large file");
        for debug in [true, false] {
            let mut args = vec!["build", "bundle", "--platform", "macos"];
            if debug {
                args.push("--debug");
            }
            success(sandbox.cli(&args));
            let (tx, rx) = mpsc::channel();
            let mut registrar = impasto::PluginRegistrar::default();
            impasto_bundled_plugins::register(&mut registrar);
            let publish = tx.clone();
            let context = impasto::PluginContext::new(
                impasto::Runtime::default(),
                paths.clone(),
                move |event| publish.send(engine::session::IoEvent::Host(event)).is_ok(),
            );
            context.insert_extension(impasto::DiagnosticsSource::new(|_, _| {
                Ok(impasto::abi::PluginValue::Null)
            }));
            let modules = registrar.build(&context).expect("capability registry");
            let config = engine::session::ModuleConfig {
                registry: Arc::new(engine::session::ModuleRegistry::new(modules)),
                post_delivery: None,
                exec: Arc::new(ReadyExec),
                settle: Arc::new(move |token| {
                    let tx = tx.clone();
                    engine::session::Settle::new(move |result| {
                        let _ = tx.send(engine::session::IoEvent::Plugin { token, result });
                    })
                }),
                ..engine::session::ModuleConfig::disconnected()
            };
            let completed = Arc::new(AtomicBool::new(false));
            let log: runtime_js::ConsoleLog = Box::new({
                let completed = Arc::clone(&completed);
                move |level, line| {
                    if line == "capabilities passed" {
                        completed.store(true, Ordering::Relaxed);
                    }
                    if level >= 3 {
                        eprintln!("{line}");
                    }
                }
            });
            let shaper = engine::text::MonoShaper::default();
            let mut session = if debug {
                let source = fs::read(sandbox.0.join("build/macos/bundle/debug/app.js"))
                    .expect("ESM bundle");
                runtime_js::open_program(&source, "app.js", shaper, log, config)
            } else {
                let source = fs::read(sandbox.0.join("build/macos/bundle/release/app.bin"))
                    .expect("bytecode bundle");
                // SAFETY: this test loads only the artifact built above by the pinned CLI.
                #[expect(unsafe_code, reason = "loads this test's own compiled artifact")]
                let trusted = unsafe { javascript::runtime::TrustedBytecode::from_bytes(&source) };
                runtime_js::open_trusted_bytecode(trusted, "app.bin", shaper, log, config)
            }
            .expect("link capability imports");
            session.metrics(&engine::session::Metrics::new(360.0, 640.0, 1.0));
            context.dispatch_open_url("demo://open");
            context.dispatch_lifecycle(impasto::Lifecycle::Inactive);
            context.dispatch_window_focus(true);
            context.dispatch_window_focus(false);
            for step in 0..32 {
                for event in rx.try_iter() {
                    session.io_event(event);
                }
                session.frame(engine::session::FrameTime::at(f64::from(step) * 16.0));
                if completed.load(Ordering::Relaxed) {
                    break;
                }
            }
            let faults = session.take_faults();
            assert!(faults.is_empty(), "{faults:?}");
            assert!(
                completed.load(Ordering::Relaxed),
                "capability calls did not finish"
            );
        }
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
    fn add_bundled_package_updates_source_and_cargo_manifests() {
        let mut sandbox = Sandbox::new();
        success(sandbox.cli(&["create", "withhttp"]));
        sandbox.0.push("withhttp");
        success(sandbox.cli(&["add", "@impasto/http", "--rust"]));
        let manifest = fs::read_to_string(sandbox.0.join("app.toml")).expect("app manifest");
        assert!(manifest.contains("@impasto/http"));
        let manifest =
            fs::read_to_string(sandbox.0.join("rust/Cargo.toml")).expect("Cargo manifest");
        assert!(manifest.contains("impasto-http") && manifest.contains("registry = \"impasto\""));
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
