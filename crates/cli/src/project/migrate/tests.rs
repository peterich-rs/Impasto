use std::fs;
use std::path::Path;

use anyhow::{Result, bail};

use super::android::CANONICAL_CARGO_IMPASTO;
use super::*;
use crate::project::sdk::SdkOrigin;
use crate::project::version::{ProjectVersionStamp, detect_project_versions};

fn fake_sdk(dir: &Path) -> ResolvedSdk {
    ResolvedSdk {
        framework: dir.join("framework"),
        tools: None,
        origin: SdkOrigin::Env,
    }
}

fn write_app_shell(root: &Path, targets: &str) -> Result<App> {
    fs::create_dir_all(root.join("src"))?;
    fs::write(root.join("src/main.tsx"), "")?;
    fs::write(
        root.join("app.toml"),
        format!("name = \"mig-test\"\nversion = \"0.1.0\"\ntargets = [{targets}]\n"),
    )?;
    App::load(root)
}

const V0_SETTINGS: &str = r#"import java.util.Properties

pluginManagement {
    repositories {
        google()
        mavenCentral()
        gradlePluginPortal()
    }
}

dependencyResolutionManagement {
    repositoriesMode.set(RepositoriesMode.FAIL_ON_PROJECT_REPOS)
    repositories {
        google()
        mavenCentral()
    }
}

rootProject.name = "Runner"
include(":app", ":impasto-host")

val generated = file(providers.gradleProperty("impastoGeneratedDir").getOrElse("../.impasto/android"))
val properties = Properties()
generated.resolve("plugins.properties").reader().use { properties.load(it) }
val framework = file(properties.getProperty("framework"))
project(":impasto-host").projectDir = framework.resolve("crates/embedder/android/host")
apply(from = generated.resolve("settings-plugins.settings.gradle.kts"))
"#;

const V0_PBX: &str = r#"// !$*UTF8*$!
{
    archiveVersion = 1;
    objectVersion = 60;
    objects = {
        A00000000000000000000004 = {
            isa = PBXNativeTarget;
            buildPhases = (A00000000000000000000009, A0000000000000000000000B, A00000000000000000000014, A0000000000000000000000C);
            name = Runner;
        };
        A0000000000000000000000C = {
            isa = PBXShellScriptBuildPhase;
            alwaysOutOfDate = 1;
            buildActionMask = 2147483647;
            files = ();
            name = "Copy Impasto resources";
            runOnlyForDeploymentPostprocessing = 0;
            shellPath = /bin/sh;
            shellScript = "set -eu\ncp -R \"$IMPASTO_RESOURCES/.\" \"$products/\"\n";
        };
        A00000000000000000000017 = {isa = XCBuildConfiguration; name = Debug; buildSettings = { DEVELOPMENT_TEAM = TEAM12345; CUSTOM_FLAG = YES; }; };
    };
}
"#;

fn v0_app_gradle(namespace: &str, extra_deps: &str, signing: &str, cargo_extra: &str) -> String {
    let cargo = CANONICAL_CARGO_IMPASTO.replace(
        "command.add(\"--release\")",
        &format!("command.add(\"--release\"){cargo_extra}"),
    );
    format!(
        r#"plugins {{
    id("com.android.application")
    id("org.jetbrains.kotlin.android")
}}

dependencies {{
    implementation(project(":impasto-host"))
    config.getProperty("plugin.modules", "").split(',').filter(String::isNotBlank).forEach {{
        implementation(project(it))
    }}
    implementation("androidx.activity:activity:1.10.1")
    implementation("androidx.core:core:1.15.0")
    implementation("androidx.window:window-java:1.2.0")
{extra_deps}
}}

android {{
    namespace = "{namespace}"
    compileSdk = 35
{signing}
}}

{cargo}
"#
    )
}

#[test]
fn migrates_v0_android_and_darwin_cleanly_and_is_idempotent() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let root = dir.path().join("app");
    let app = write_app_shell(&root, "\"android\", \"ios\", \"macos\"")?;
    let sdk = fake_sdk(dir.path());

    fs::create_dir_all(root.join("android/app"))?;
    fs::write(root.join("android/settings.gradle.kts"), V0_SETTINGS)?;
    fs::write(
        root.join("android/app/build.gradle.kts"),
        v0_app_gradle("dev.impasto.runner", "", "", ""),
    )?;
    fs::create_dir_all(root.join("ios/Runner.xcodeproj"))?;
    fs::write(root.join("ios/Runner.xcodeproj/project.pbxproj"), V0_PBX)?;
    fs::create_dir_all(root.join("macos/Runner.xcodeproj"))?;
    fs::write(root.join("macos/Runner.xcodeproj/project.pbxproj"), V0_PBX)?;

    assert_eq!(
        detect_project_versions(&app)?,
        ProjectVersionStamp {
            android: Some(0),
            ios: Some(0),
            macos: Some(0),
        }
    );

    // --check fails when migrations are pending.
    assert!(MigrationRunner::run(&app, &sdk, None, false, true).is_err());

    // --dry-run reports pending without modifying disk.
    let dry = MigrationRunner::run(&app, &sdk, None, true, false)?;
    assert!(dry.has_pending);
    assert!(!dry.applied);
    assert_eq!(
        fs::read_to_string(root.join("android/settings.gradle.kts"))?,
        V0_SETTINGS
    );

    // Apply migrations.
    let report = MigrationRunner::run(&app, &sdk, None, false, false)?;
    assert!(report.applied);
    assert!(report.has_pending);
    assert!(!report.has_conflicts);

    assert_eq!(
        detect_project_versions(&app)?,
        ProjectVersionStamp {
            android: Some(1),
            ios: Some(1),
            macos: Some(1),
        }
    );

    let settings = fs::read_to_string(root.join("android/settings.gradle.kts"))?;
    assert!(settings.contains(
        "includeBuild(settingsDir.resolve(sdkRoot).resolve(\"crates/cli/gradle\").path)"
    ));
    assert!(settings.contains("id(\"dev.impasto.plugin-loader\")"));

    let app_gradle = fs::read_to_string(root.join("android/app/build.gradle.kts"))?;
    assert!(app_gradle.contains("id(\"dev.impasto.android\")"));
    assert!(app_gradle.contains("source.set(layout.projectDirectory.dir(\"../..\"))"));

    let ios_pbx = fs::read_to_string(root.join("ios/Runner.xcodeproj/project.pbxproj"))?;
    assert!(ios_pbx.contains("name = \"Impasto Assemble\""));
    assert!(ios_pbx.contains("name = \"Impasto Embed Resources\""));
    assert!(ios_pbx.contains("xcode-backend assemble ios"));
    assert!(ios_pbx.contains("xcode-backend embed ios"));
    assert!(ios_pbx.contains("DEVELOPMENT_TEAM = TEAM12345;"));
    assert!(ios_pbx.contains("CUSTOM_FLAG = YES;"));
    assert!(!ios_pbx.contains("Copy Impasto resources"));

    // Second run is AlreadyUpToDate with zero diff.
    let second = MigrationRunner::run(&app, &sdk, None, false, false)?;
    assert!(!second.has_pending);
    assert!(!second.applied);
    for item in second.items {
        assert_eq!(item.plan, MigrationPlan::AlreadyUpToDate);
    }
    Ok(())
}

#[test]
fn preserves_android_customizations_and_reports_framework_block_conflict() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let root = dir.path().join("app");
    let app = write_app_shell(&root, "\"android\"")?;
    let sdk = fake_sdk(dir.path());

    fs::create_dir_all(root.join("android/app"))?;
    let custom_settings = V0_SETTINGS
        .replace(
            "gradlePluginPortal()",
            "gradlePluginPortal()\n        maven(\"https://plugins.example.com/m2\")",
        )
        .replace(
            "include(\":app\", \":impasto-host\")",
            "include(\":app\", \":impasto-host\")\ninclude(\":custom-lib\")",
        );
    fs::write(root.join("android/settings.gradle.kts"), custom_settings)?;

    let clean_custom_app = v0_app_gradle(
        "com.example.myapp",
        "    implementation(\"com.squareup.okhttp3:okhttp:4.12.0\")",
        "    signingConfigs {\n        create(\"release\") {\n            storeFile = file(\"my.keystore\")\n        }\n    }",
        "",
    );
    fs::write(root.join("android/app/build.gradle.kts"), clean_custom_app)?;

    let settings_plan = AndroidSettingsPluginMigrator.plan(&app, &sdk)?;
    let MigrationPlan::Patchable { patches } = settings_plan else {
        bail!("expected patchable settings plan");
    };
    assert!(
        patches[0]
            .after
            .contains("maven(\"https://plugins.example.com/m2\")")
    );
    assert!(patches[0].after.contains("include(\":custom-lib\")"));

    let app_plan = AndroidAppPluginMigrator.plan(&app, &sdk)?;
    let MigrationPlan::Patchable { patches } = app_plan else {
        bail!("expected patchable app plan");
    };
    let after = &patches[0].after;
    assert!(after.contains("namespace = \"com.example.myapp\""));
    assert!(after.contains("com.squareup.okhttp3:okhttp:4.12.0"));
    assert!(after.contains("signingConfigs"));
    assert!(after.contains("my.keystore"));

    // Now modify the framework-owned CargoImpasto block -> must report Conflict without clobbering.
    let modified_cargo = v0_app_gradle(
        "com.example.myapp",
        "",
        "",
        "\n            command.add(\"--custom-flag\")",
    );
    fs::write(root.join("android/app/build.gradle.kts"), &modified_cargo)?;

    let err = MigrationRunner::run(&app, &sdk, Some(TargetPlatform::Android), false, false)
        .expect_err("modified CargoImpasto must conflict");
    assert!(err.to_string().contains("conflict"));
    assert_eq!(
        fs::read_to_string(root.join("android/app/build.gradle.kts"))?,
        modified_cargo,
        "conflicting file must not be clobbered"
    );
    let conflict_plan = AndroidAppPluginMigrator.plan(&app, &sdk)?;
    match conflict_plan {
        MigrationPlan::Conflict { conflicts, .. } => {
            assert!(!conflicts.is_empty());
            assert!(conflicts[0].location.contains("CargoImpasto"));
        }
        other => bail!("expected Conflict plan, got {other:?}"),
    }
    Ok(())
}

#[test]
fn migrates_plugin_package_swift_and_android_gradle() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let root = dir.path().join("plugin");
    fs::create_dir_all(root.join("ios"))?;
    fs::create_dir_all(root.join("android"))?;
    fs::create_dir_all(root.join("src"))?;
    fs::write(root.join("src/index.ts"), "export {};\n")?;
    fs::write(
        root.join("package.json"),
        serde_json::to_string(&serde_json::json!({
            "name": "@test/demo",
            "exports": { ".": "./src/index.ts" }
        }))?,
    )?;
    fs::write(
        root.join("plugin.toml"),
        "[plugin]\nplatforms = [\"ios\", \"android\"]\n\n[rust]\npath = \"rust\"\n",
    )?;
    fs::write(
        root.join("ios/Package.swift"),
        r#"// swift-tools-version: 5.9
import PackageDescription

let package = Package(
    name: "ImpastoDemo",
    platforms: [.iOS(.v15)],
    dependencies: [.package(name: "ImpastoHost", path: "../../../crates/embedder/ios/ImpastoHost")],
    targets: []
)
"#,
    )?;
    fs::write(
        root.join("android/build.gradle.kts"),
        r#"plugins {
    id("com.android.library")
    id("org.jetbrains.kotlin.android")
}

android {
    namespace = "com.example.demo"
    compileSdk = 35
}

dependencies {
    implementation(project(":impasto-host"))
}
"#,
    )?;

    let app = App::for_plugin(root.clone())?;
    let sdk = fake_sdk(dir.path());
    let report = MigrationRunner::run(&app, &sdk, None, false, false)?;
    assert!(report.applied);

    let swift = fs::read_to_string(root.join("ios/Package.swift"))?;
    assert!(swift.contains("import Foundation"));
    assert!(swift.contains("\"../ImpastoHost\""));
    assert!(swift.contains(".package(name: \"ImpastoHost\", path: host)"));

    let gradle = fs::read_to_string(root.join("android/build.gradle.kts"))?;
    assert!(gradle.contains("compileOnly(project(\":impasto-host\"))"));
    assert!(gradle.contains("kotlin { jvmToolchain(17) }"));

    let second = MigrationRunner::run(&app, &sdk, None, false, false)?;
    assert!(!second.has_pending);
    Ok(())
}

#[test]
fn apply_patches_rolls_back_all_files_on_write_failure() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let root = dir.path();
    let file_a = root.join("a.txt");
    let file_b = root.join("b.txt");
    fs::write(&file_a, "original-a\n")?;
    fs::write(&file_b, "original-b\n")?;

    let patches = vec![
        FilePatch {
            path: file_a.clone(),
            before: Some("original-a\n".to_owned()),
            after: "updated-a\n".to_owned(),
            unified_diff: String::new(),
        },
        FilePatch {
            path: file_b.clone(),
            before: Some("original-b\n".to_owned()),
            after: "updated-b\n".to_owned(),
            unified_diff: String::new(),
        },
    ];

    let err = apply_patches(root, &patches, |path, content| {
        if path == file_b {
            bail!("injected disk error");
        }
        fs::write(path, content)?;
        Ok(())
    });
    assert!(err.is_err());
    assert_eq!(fs::read_to_string(&file_a)?, "original-a\n");
    assert_eq!(fs::read_to_string(&file_b)?, "original-b\n");
    Ok(())
}
