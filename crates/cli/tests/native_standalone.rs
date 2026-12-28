#[allow(clippy::expect_used, reason = "test fixtures and process assertions")]
mod tests {
    use std::{
        collections::BTreeSet,
        fs,
        path::{Path, PathBuf},
        process::{Command, Output},
        sync::atomic::{AtomicU64, Ordering},
        time::{SystemTime, UNIX_EPOCH},
    };

    static SANDBOX_SEQ: AtomicU64 = AtomicU64::new(0);

    fn repo_root() -> PathBuf {
        PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../..")
            .canonicalize()
            .expect("repository root")
    }

    fn unique_temp_dir(label: &str) -> PathBuf {
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("clock")
            .as_nanos();
        let seq = SANDBOX_SEQ.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "impasto-standalone-{label}-{}-{stamp}-{seq}",
            std::process::id()
        ));
        fs::create_dir_all(&dir).expect("create sandbox directory");
        dir
    }

    fn copy_dir(src: &Path, dst: &Path) {
        fs::create_dir_all(dst).expect("create destination directory");
        for entry in fs::read_dir(src).expect("read source directory") {
            let entry = entry.expect("directory entry");
            let from = entry.path();
            let to = dst.join(entry.file_name());
            let file_type = entry.file_type().expect("file type");
            if file_type.is_dir() {
                copy_dir(&from, &to);
            } else {
                fs::copy(&from, &to).expect("copy fixture file");
            }
        }
    }

    fn assert_success(output: &Output, label: &str) {
        assert!(
            output.status.success(),
            "{label} failed ({:?}):\nstdout:\n{}\nstderr:\n{}",
            output.status.code(),
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr),
        );
    }

    struct ExternalProject {
        sandbox: PathBuf,
        root: PathBuf,
    }

    impl ExternalProject {
        fn from_example(example_name: &str) -> Self {
            let sandbox = unique_temp_dir(example_name);
            let root = sandbox.join(example_name);
            let source = repo_root().join("examples").join(example_name);
            fs::create_dir_all(&root).expect("create external example root");
            for file in ["app.toml", "impasto.lock", "package.json"] {
                let candidate = source.join(file);
                if candidate.is_file() {
                    fs::copy(&candidate, root.join(file)).expect("copy example manifest");
                }
            }
            for dir in ["src", "assets"] {
                let candidate = source.join(dir);
                if candidate.is_dir() {
                    copy_dir(&candidate, &root.join(dir));
                }
            }
            Self { sandbox, root }
        }

        fn from_create(name: &str) -> Self {
            let sandbox = unique_temp_dir(name);
            let output = Command::new(env!("CARGO_BIN_EXE_impasto"))
                .args(["create", name])
                .current_dir(&sandbox)
                .output()
                .expect("run impasto create");
            assert_success(&output, "impasto create");
            let root = sandbox.join(name);
            Self { sandbox, root }
        }

        fn run_cli(&self, args: &[&str]) -> Output {
            Command::new(env!("CARGO_BIN_EXE_impasto"))
                .args(args)
                .current_dir(&self.root)
                .output()
                .expect("run impasto")
        }

        fn run_gradle(&self, args: &[&str]) -> Output {
            let android = self.root.join("android");
            let gradle = std::env::var_os("GRADLE_HOME")
                .map(|home| PathBuf::from(home).join("bin/gradle"))
                .filter(|path| path.is_file())
                .unwrap_or_else(|| android.join("gradlew"));
            Command::new(gradle)
                .args(args)
                .current_dir(&android)
                .output()
                .expect("run gradle")
        }

        fn run_xcodebuild(&self, platform: &str, args: &[&str]) -> Output {
            let project_dir = self.root.join(platform);
            let derived = self.sandbox.join(format!("derived-data-{platform}"));
            Command::new("xcodebuild")
                .args(args)
                .arg("-derivedDataPath")
                .arg(&derived)
                .current_dir(&project_dir)
                .output()
                .expect("run xcodebuild")
        }

        fn derived_data(&self, platform: &str) -> PathBuf {
            self.sandbox.join(format!("derived-data-{platform}"))
        }

        fn append_tsx_marker(&self, relative_path: &str, marker: &str) {
            let path = self.root.join(relative_path);
            let mut contents = fs::read_to_string(&path).expect("read TSX file");
            contents.push_str(&format!("\nconsole.log({marker:?});\n"));
            fs::write(&path, contents).expect("write TSX file with marker");
        }

        fn remove_dependency(&self, package_name: &str) {
            let manifest_path = self.root.join("app.toml");
            let mut document = fs::read_to_string(&manifest_path)
                .expect("read app.toml")
                .parse::<toml_edit::DocumentMut>()
                .expect("parse app.toml");
            if let Some(deps) = document
                .get_mut("dependencies")
                .and_then(|v| v.as_table_mut())
            {
                deps.remove(package_name);
            }
            if let Some(plugins) = document.get_mut("plugins").and_then(|v| v.as_table_mut()) {
                plugins.remove(package_name);
            }
            fs::write(&manifest_path, document.to_string()).expect("update app.toml");

            let pkg_json_path = self.root.join("package.json");
            if pkg_json_path.is_file() {
                let mut pkg: serde_json::Value =
                    serde_json::from_slice(&fs::read(&pkg_json_path).expect("read package.json"))
                        .expect("parse package.json");
                for section in ["dependencies", "devDependencies", "optionalDependencies"] {
                    if let Some(deps) = pkg.get_mut(section).and_then(|v| v.as_object_mut()) {
                        deps.remove(package_name);
                    }
                }
                fs::write(
                    &pkg_json_path,
                    serde_json::to_string_pretty(&pkg).expect("serialize package.json") + "\n",
                )
                .expect("update package.json");
            }
        }
    }

    impl Drop for ExternalProject {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.sandbox);
        }
    }

    struct ApkReport {
        apk_path: PathBuf,
        assets: BTreeSet<String>,
        app_js: Option<String>,
        has_app_bin: bool,
        manifest_modules: BTreeSet<String>,
        manifest_permissions: BTreeSet<String>,
        alignment_ok: bool,
        alignment_output: String,
    }

    impl ApkReport {
        fn has_script(&self) -> bool {
            self.app_js.is_some() || self.has_app_bin
        }

        fn dex_contains(&self, needle: &str) -> bool {
            let output = Command::new("python3")
                .arg("-c")
                .arg(
                    r#"
import sys, zipfile
needle = sys.argv[2].encode("utf-8")
with zipfile.ZipFile(sys.argv[1]) as apk:
    dex = b"".join(apk.read(name) for name in apk.namelist() if name.endswith(".dex"))
sys.exit(0 if needle in dex else 1)
"#,
                )
                .arg(&self.apk_path)
                .arg(needle)
                .output()
                .expect("inspect APK dex");
            output.status.success()
        }
    }

    fn inspect_apk(apk_path: &Path) -> ApkReport {
        let probe = Command::new("python3")
            .arg("-c")
            .arg(
                r#"
import json, sys, zipfile
with zipfile.ZipFile(sys.argv[1]) as apk:
    names = apk.namelist()
    assets = sorted(name for name in names if name.startswith("assets/"))
    abis = sorted({
        name.split("/")[1]
        for name in names
        if name.startswith("lib/") and name.endswith(".so") and len(name.split("/")) >= 3
    })
    app_js = apk.read("assets/app.js").decode("utf-8", errors="replace") if "assets/app.js" in names else None
    has_app_bin = "assets/app.bin" in names
    modules = []
    permissions = []
    if "assets/plugins-manifest.json" in names:
        manifest = json.loads(apk.read("assets/plugins-manifest.json"))
        modules = sorted(item["specifier"] for item in manifest.get("modules", []))
        permissions = sorted(manifest.get("androidPermissions", []))
print(json.dumps({
    "assets": assets,
    "abis": abis,
    "app_js": app_js,
    "has_app_bin": has_app_bin,
    "modules": modules,
    "permissions": permissions,
}))
"#,
            )
            .arg(apk_path)
            .output()
            .expect("inspect APK archive");
        assert_success(&probe, "inspect APK archive");
        let payload: serde_json::Value =
            serde_json::from_slice(&probe.stdout).expect("parse APK report JSON");
        let string_set = |key: &str| {
            payload[key]
                .as_array()
                .expect("array field")
                .iter()
                .map(|value| value.as_str().expect("string item").to_owned())
                .collect::<BTreeSet<_>>()
        };
        let abis = string_set("abis");
        let mut check = Command::new("python3");
        check
            .arg(repo_root().join("tools/check-android-package.py"))
            .arg(apk_path);
        for abi in &abis {
            check.arg("--abi").arg(abi);
        }
        let alignment = check.output().expect("run check-android-package.py");
        let alignment_output = format!(
            "{}{}",
            String::from_utf8_lossy(&alignment.stdout),
            String::from_utf8_lossy(&alignment.stderr)
        );
        ApkReport {
            apk_path: apk_path.to_path_buf(),
            assets: string_set("assets"),
            app_js: payload["app_js"].as_str().map(str::to_owned),
            has_app_bin: payload["has_app_bin"].as_bool().unwrap_or(false),
            manifest_modules: string_set("modules"),
            manifest_permissions: string_set("permissions"),
            alignment_ok: alignment.status.success(),
            alignment_output,
        }
    }

    struct DarwinAppReport {
        has_app_js: bool,
        has_app_bin: bool,
        app_js: Option<String>,
        manifest_modules: BTreeSet<String>,
        info_plist_keys: BTreeSet<String>,
    }

    impl DarwinAppReport {
        fn has_script(&self) -> bool {
            self.has_app_js || self.has_app_bin
        }
    }

    fn inspect_darwin_app(app_path: &Path) -> DarwinAppReport {
        let is_macos = app_path.join("Contents/Resources").is_dir();
        let (resources, info_plist) = if is_macos {
            (
                app_path.join("Contents/Resources"),
                app_path.join("Contents/Info.plist"),
            )
        } else {
            (app_path.to_path_buf(), app_path.join("Info.plist"))
        };
        let app_js_path = resources.join("app.js");
        let app_js = app_js_path
            .is_file()
            .then(|| fs::read_to_string(&app_js_path).expect("read app.js"));
        let has_app_bin = resources.join("app.bin").is_file();
        let manifest_path = resources.join("plugins-manifest.json");
        let manifest_modules = if manifest_path.is_file() {
            let manifest: serde_json::Value =
                serde_json::from_slice(&fs::read(&manifest_path).expect("read plugin manifest"))
                    .expect("parse plugin manifest");
            manifest["modules"]
                .as_array()
                .map(|items| {
                    items
                        .iter()
                        .filter_map(|item| item["specifier"].as_str().map(str::to_owned))
                        .collect()
                })
                .unwrap_or_default()
        } else {
            BTreeSet::new()
        };
        let info_plist_keys = if info_plist.is_file() {
            let probe = Command::new("python3")
                .arg("-c")
                .arg(
                    r#"
import json, plistlib, sys
with open(sys.argv[1], "rb") as fp:
    data = plistlib.load(fp)
print(json.dumps(sorted(data.keys())))
"#,
                )
                .arg(&info_plist)
                .output()
                .expect("read Info.plist");
            assert_success(&probe, "read Info.plist");
            let keys: Vec<String> = serde_json::from_slice(&probe.stdout).expect("plist keys JSON");
            keys.into_iter().collect()
        } else {
            BTreeSet::new()
        };
        DarwinAppReport {
            has_app_js: app_js.is_some(),
            has_app_bin,
            app_js,
            manifest_modules,
            info_plist_keys,
        }
    }

    fn pbxproj_phase_order(pbxproj: &str) -> Vec<(String, String)> {
        let phase_list_start = pbxproj
            .find("buildPhases = (")
            .expect("buildPhases list in pbxproj")
            + "buildPhases = (".len();
        let phase_list_end = pbxproj[phase_list_start..]
            .find(");")
            .expect("end of buildPhases list")
            + phase_list_start;
        let ids: Vec<&str> = pbxproj[phase_list_start..phase_list_end]
            .split(',')
            .map(str::trim)
            .filter(|id| !id.is_empty())
            .collect();
        ids.into_iter()
            .map(|id| {
                let marker = format!("{id} = {{");
                let start = pbxproj.find(&marker).expect("phase object");
                let end = pbxproj[start..].find("};").expect("phase object end") + start;
                let block = &pbxproj[start..end];
                let isa = block
                    .split("isa = ")
                    .nth(1)
                    .and_then(|rest| rest.split(';').next())
                    .expect("phase isa")
                    .trim()
                    .to_owned();
                let name = block
                    .split("name = \"")
                    .nth(1)
                    .and_then(|rest| rest.split('"').next())
                    .unwrap_or("")
                    .to_owned();
                (isa, name)
            })
            .collect()
    }

    #[test]
    fn created_app_template_has_no_embedder_test_apk_fallback() {
        let project = ExternalProject::from_create("standalone-app");

        let root_gradle = fs::read_to_string(project.root.join("android/build.gradle.kts"))
            .expect("android/build.gradle.kts");
        assert!(root_gradle.contains("com.android.application") && root_gradle.contains("8.7.3"));
        assert!(root_gradle.contains("impastoGradleBuildDir"));

        let settings_gradle = fs::read_to_string(project.root.join("android/settings.gradle.kts"))
            .expect("android/settings.gradle.kts");
        assert!(
            settings_gradle.contains("dev.impasto.plugin-loader")
                && settings_gradle.contains("crates/cli/gradle"),
            "created settings.gradle.kts must wire SDK plugin-loader:\n{settings_gradle}"
        );

        let app_gradle = fs::read_to_string(project.root.join("android/app/build.gradle.kts"))
            .expect("android/app/build.gradle.kts");
        for forbidden in [
            "impasto_biometrics",
            "StageApkAssets",
            "stageApkAssets",
            "src/standalone/AndroidManifest.xml",
            "-Xfriend-paths",
            "androidTestImplementation",
            "generatedApp",
            "CargoImpasto",
            "VerifyImpastoAssets",
        ] {
            assert!(
                !app_gradle.contains(forbidden),
                "created app/build.gradle.kts must not contain {forbidden:?}"
            );
        }
        assert!(
            app_gradle.contains("id(\"dev.impasto.android\")"),
            "created app/build.gradle.kts must apply dev.impasto.android:\n{app_gradle}"
        );
        assert!(
            app_gradle.contains("namespace = \"dev.impasto.standalone_app\""),
            "created app/build.gradle.kts should use app-specific namespace:\n{app_gradle}"
        );
        assert!(
            app_gradle.lines().count() <= 35,
            "created app/build.gradle.kts should remain lean (<= 35 lines):\n{app_gradle}"
        );

        for platform in ["ios", "macos"] {
            let pbx_path = project
                .root
                .join(platform)
                .join("Runner.xcodeproj/project.pbxproj");
            let pbx = fs::read_to_string(&pbx_path).expect("project.pbxproj");
            assert!(
                pbx.contains("Assets.xcassets"),
                "{platform} project.pbxproj should wire Runner/Assets.xcassets"
            );
            assert!(
                project
                    .root
                    .join(platform)
                    .join("Config/AppInfo.xcconfig")
                    .is_file(),
                "{platform} template should include Config/AppInfo.xcconfig"
            );
            let phases = pbxproj_phase_order(&pbx);
            let assemble_idx = phases
                .iter()
                .position(|(isa, name)| {
                    isa == "PBXShellScriptBuildPhase" && name == "Impasto Assemble"
                })
                .expect("Impasto Assemble phase");
            let sources_idx = phases
                .iter()
                .position(|(isa, _)| isa == "PBXSourcesBuildPhase")
                .expect("PBXSourcesBuildPhase");
            let frameworks_idx = phases
                .iter()
                .position(|(isa, _)| isa == "PBXFrameworksBuildPhase")
                .expect("PBXFrameworksBuildPhase");
            let resources_idx = phases
                .iter()
                .position(|(isa, _)| isa == "PBXResourcesBuildPhase")
                .expect("PBXResourcesBuildPhase");
            let embed_idx = phases
                .iter()
                .position(|(isa, name)| {
                    isa == "PBXShellScriptBuildPhase" && name == "Impasto Embed Resources"
                })
                .expect("Impasto Embed Resources phase");
            assert!(
                assemble_idx < sources_idx
                    && sources_idx < frameworks_idx
                    && frameworks_idx < resources_idx
                    && resources_idx < embed_idx,
                "{platform} build phase order invalid: {phases:?}"
            );
            assert!(
                pbx.contains(&format!("xcode-backend assemble {platform}")),
                "{platform} Impasto Assemble phase should invoke xcode-backend assemble"
            );
            assert!(
                pbx.contains(&format!("xcode-backend embed {platform}")),
                "{platform} Impasto Embed Resources phase should invoke xcode-backend embed"
            );
            #[cfg(target_os = "macos")]
            {
                let lint = Command::new("plutil")
                    .args(["-lint"])
                    .arg(&pbx_path)
                    .output()
                    .expect("plutil -lint");
                assert_success(&lint, &format!("plutil -lint {platform}/project.pbxproj"));
            }
        }
    }

    #[test]
    fn created_plugin_uses_standalone_android_template() {
        let sandbox = unique_temp_dir("standalone-plugin");
        let output = Command::new(env!("CARGO_BIN_EXE_impasto"))
            .args([
                "create",
                "my-standalone-plugin",
                "--plugin",
                "--platforms",
                "android",
            ])
            .current_dir(&sandbox)
            .output()
            .expect("create android plugin");
        assert_success(&output, "create android plugin");

        let plugin = sandbox.join("my-standalone-plugin");
        let settings = fs::read_to_string(plugin.join("android/settings.gradle.kts"))
            .expect("plugin settings.gradle.kts");
        assert!(
            settings.contains("rootProject.name = \"impasto-plugin\""),
            "{settings}"
        );
        assert!(
            !settings.contains("impasto-camera") && !settings.contains("camera"),
            "{settings}"
        );

        let build = fs::read_to_string(plugin.join("android/build.gradle.kts"))
            .expect("plugin build.gradle.kts");
        assert!(
            build.contains("namespace = \"dev.impasto.plugins.my_standalone_plugin\""),
            "{build}"
        );
        assert!(!build.contains("@PACKAGE@"), "{build}");
        assert!(!build.contains("camera"), "{build}");
        for required in [
            "compileSdk = 35",
            "minSdk = 26",
            "jvmToolchain(17)",
            "compileOnly(project(\":impasto-host\"))",
        ] {
            assert!(
                build.contains(required),
                "missing {required:?} in:\n{build}"
            );
        }

        let example_gradle =
            fs::read_to_string(plugin.join("example/android/app/build.gradle.kts"))
                .expect("example app/build.gradle.kts");
        assert!(!example_gradle.contains("impasto_biometrics"));
        assert!(!example_gradle.contains("StageApkAssets"));

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(plugin.join("example/android/gradlew"))
                .expect("gradlew metadata")
                .permissions()
                .mode();
            assert!(
                mode & 0o111 != 0,
                "gradlew must be executable (mode={mode:o})"
            );
        }
        assert!(
            plugin
                .join("example/android/app/src/main/res/values/colors.xml")
                .is_file()
        );

        let _ = fs::remove_dir_all(&sandbox);
    }

    #[test]
    fn created_plugin_supports_ohos_template() {
        let sandbox = unique_temp_dir("ohos-plugin");
        let output = Command::new(env!("CARGO_BIN_EXE_impasto"))
            .args([
                "create",
                "my-ohos-plugin",
                "--plugin",
                "--platforms",
                "ohos",
            ])
            .current_dir(&sandbox)
            .output()
            .expect("create ohos plugin");
        assert_success(&output, "create ohos plugin");

        let plugin = sandbox.join("my-ohos-plugin");
        let manifest = fs::read_to_string(plugin.join("plugin.toml")).expect("plugin.toml");
        assert!(manifest.contains("[ohos]"), "{manifest}");
        assert!(
            manifest.contains("package = \"@plugins/my-ohos-plugin-ohos\""),
            "{manifest}"
        );
        assert!(!plugin.join("ohos/Package.swift").exists());

        let oh_pkg =
            fs::read_to_string(plugin.join("ohos/oh-package.json5")).expect("oh-package.json5");
        assert!(
            oh_pkg.contains("\"@plugins/my-ohos-plugin-ohos\""),
            "{oh_pkg}"
        );
        assert!(
            !oh_pkg.contains("../../../../embedder/ohos/host"),
            "{oh_pkg}"
        );

        let ets =
            fs::read_to_string(plugin.join("ohos/src/main/ets/Plugin.ets")).expect("Plugin.ets");
        assert!(
            ets.contains("readonly prefix: string = '@plugins/my-ohos-plugin'"),
            "{ets}"
        );
        let module_json = fs::read_to_string(plugin.join("ohos/src/main/module.json5"))
            .expect("ohos module.json5");
        assert!(
            module_json.contains("\"name\": \"impasto_my_ohos_plugin_ohos\"")
                && module_json.contains("\"type\": \"har\""),
            "{module_json}"
        );
        assert!(plugin.join("ohos/build-profile.json5").is_file());
        assert!(plugin.join("ohos/hvigorfile.ts").is_file());

        let example_app = fs::read_to_string(plugin.join("example/ohos/AppScope/app.json5"))
            .expect("example ohos app.json5");
        assert!(
            example_app.contains("dev.impasto.my_ohos_plugin_example"),
            "{example_app}"
        );
        assert!(
            plugin
                .join("example/ohos/entry/src/main/resources/base/media/icon.png")
                .is_file()
        );

        let _ = fs::remove_dir_all(&sandbox);
    }

    #[test]
    #[ignore = "requires Android SDK/NDK, Gradle, and installed Android Rust targets"]
    fn android_direct_gradle_clean_project_produces_runnable_apk() {
        let project = ExternalProject::from_example("native-camera");
        assert_success(
            &project.run_cli(&["sync", "--platform", "android"]),
            "sync android",
        );
        assert_success(
            &project.run_gradle(&["--offline", "-PimpastoAbis=arm64-v8a", ":app:assembleDebug"]),
            "direct Gradle assembleDebug",
        );
        let apk = project
            .root
            .join("build/android/gradle/app/outputs/apk/debug/app-debug.apk");
        let report = inspect_apk(&apk);
        assert!(report.alignment_ok, "{}", report.alignment_output);
        assert!(
            report.has_script(),
            "APK has no script bundle; assets={:?}",
            report.assets
        );
        assert!(report.manifest_modules.contains("@impasto/camera/native"));
        assert!(
            report
                .manifest_permissions
                .contains("android.permission.CAMERA")
        );
        assert!(report.dex_contains("dev/impasto/plugins/camera/"));
    }

    #[test]
    #[ignore = "requires Android SDK/NDK, Gradle, and installed Android Rust targets"]
    fn android_direct_gradle_incremental_tsx_updates_apk() {
        let project = ExternalProject::from_example("native-camera");
        assert_success(
            &project.run_cli(&["build", "apk", "--debug"]),
            "initial CLI build apk",
        );
        let marker = "IMPASTO_INCREMENTAL_MARKER_ANDROID_9F3A";
        project.append_tsx_marker("src/main.tsx", marker);
        assert_success(
            &project.run_gradle(&["--offline", "-PimpastoAbis=arm64-v8a", ":app:assembleDebug"]),
            "incremental Gradle assembleDebug",
        );
        let apk = project
            .root
            .join("build/android/gradle/app/outputs/apk/debug/app-debug.apk");
        let report = inspect_apk(&apk);
        assert!(report.alignment_ok, "{}", report.alignment_output);
        let script = report.app_js.expect("assets/app.js in APK");
        assert!(
            script.contains(marker),
            "incremental Gradle build did not pick up updated TSX marker {marker}"
        );
    }

    #[test]
    #[ignore = "requires Android SDK/NDK, Gradle, and installed Android Rust targets"]
    fn android_plugin_removal_updates_dex_permissions_and_registrant() {
        let project = ExternalProject::from_example("native-camera");
        assert_success(
            &project.run_cli(&["build", "apk", "--debug"]),
            "initial CLI build with camera",
        );
        let apk = project.root.join("build/android/apk/debug/app-debug.apk");
        let with_camera = inspect_apk(&apk);
        assert!(with_camera.alignment_ok, "{}", with_camera.alignment_output);
        assert!(with_camera.dex_contains("dev/impasto/plugins/camera/"));
        assert!(
            with_camera
                .manifest_permissions
                .contains("android.permission.CAMERA")
        );

        project.remove_dependency("@impasto/camera");
        project.remove_dependency("@impasto/permissions");
        fs::write(
            project.root.join("src/main.tsx"),
            "import { mount, Text } from \"impasto\";\nmount(() => <Text>No camera</Text>);\n",
        )
        .expect("rewrite main.tsx without camera");

        assert_success(
            &project.run_cli(&["build", "apk", "--debug"]),
            "rebuild CLI without camera",
        );
        let without_camera = inspect_apk(&apk);
        assert!(
            without_camera.alignment_ok,
            "{}",
            without_camera.alignment_output
        );
        assert!(!without_camera.dex_contains("dev/impasto/plugins/camera/"));
        assert!(
            !without_camera
                .manifest_permissions
                .contains("android.permission.CAMERA")
        );
        let view: serde_json::Value = serde_json::from_slice(
            &fs::read(
                project
                    .root
                    .join(".impasto/views/android/default/debug.json"),
            )
            .expect("debug view pointer"),
        )
        .expect("parse debug view pointer");
        let plan_id = view["planId"].as_str().expect("planId in view pointer");
        let registrant = fs::read_to_string(
            project
                .root
                .join(".impasto/plans")
                .join(plan_id)
                .join("android/kotlin/GeneratedPluginRegistrant.kt"),
        )
        .expect("GeneratedPluginRegistrant.kt");
        assert!(
            !registrant.contains("camera"),
            "registrant still references camera:\n{registrant}"
        );
    }

    #[test]
    #[ignore = "requires macOS, Xcode, and installed Apple Rust targets"]
    fn ios_direct_xcodebuild_simulator_clean_and_incremental() {
        let project = ExternalProject::from_example("native-camera");
        assert_success(&project.run_cli(&["sync", "--platform", "ios"]), "sync ios");
        let args = [
            "-project",
            "Runner.xcodeproj",
            "-scheme",
            "Runner",
            "-configuration",
            "Debug",
            "-destination",
            "generic/platform=iOS Simulator",
            "CODE_SIGNING_ALLOWED=NO",
            "ARCHS=arm64",
            "build",
        ];
        assert_success(
            &project.run_xcodebuild("ios", &args),
            "clean direct ios xcodebuild",
        );
        let app = project
            .derived_data("ios")
            .join("Build/Products/Debug-iphonesimulator/Impasto.app");
        let clean = inspect_darwin_app(&app);
        assert!(clean.has_script(), "iOS .app missing app.js/app.bin");
        assert!(clean.manifest_modules.contains("@impasto/camera/native"));
        assert!(clean.info_plist_keys.contains("NSCameraUsageDescription"));

        let marker = "IMPASTO_INCREMENTAL_MARKER_IOS_7C1E";
        project.append_tsx_marker("src/main.tsx", marker);
        assert_success(
            &project.run_xcodebuild("ios", &args),
            "incremental direct ios xcodebuild",
        );
        let updated = inspect_darwin_app(&app);
        assert!(
            updated.app_js.is_some_and(|js| js.contains(marker)),
            "incremental iOS xcodebuild did not include marker {marker}"
        );
    }

    #[test]
    #[ignore = "requires macOS, Xcode, and installed Apple Rust targets"]
    fn macos_direct_xcodebuild_clean_and_incremental() {
        let project = ExternalProject::from_example("native-camera");
        assert_success(
            &project.run_cli(&["sync", "--platform", "macos"]),
            "sync macos",
        );
        let args = [
            "-project",
            "Runner.xcodeproj",
            "-scheme",
            "Runner",
            "-configuration",
            "Debug",
            "CODE_SIGNING_ALLOWED=NO",
            "build",
        ];
        assert_success(
            &project.run_xcodebuild("macos", &args),
            "clean direct macos xcodebuild",
        );
        let app = project
            .derived_data("macos")
            .join("Build/Products/Debug/native-camera.app");
        let clean = inspect_darwin_app(&app);
        assert!(clean.has_script(), "macOS .app missing app.js/app.bin");
        assert!(clean.manifest_modules.contains("@impasto/camera/native"));
        assert!(clean.info_plist_keys.contains("NSCameraUsageDescription"));

        let marker = "IMPASTO_INCREMENTAL_MARKER_MACOS_2D8B";
        project.append_tsx_marker("src/main.tsx", marker);
        assert_success(
            &project.run_xcodebuild("macos", &args),
            "incremental direct macos xcodebuild",
        );
        let updated = inspect_darwin_app(&app);
        assert!(
            updated.app_js.is_some_and(|js| js.contains(marker)),
            "incremental macOS xcodebuild did not include marker {marker}"
        );
    }
}
