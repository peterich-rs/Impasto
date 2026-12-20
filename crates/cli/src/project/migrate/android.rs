//! Android Gradle settings and app module migration steps.

use std::fmt::Write as _;

use anyhow::Result;

use super::diff::{build_unified_diff, read_optional};
use super::parse::{
    extract_custom_android_block, extract_custom_dependencies, extract_custom_repositories,
    extract_extra_includes, extract_flavor_dimensions, extract_namespace,
    extract_root_project_name, find_brace_block, indent_block, normalize_kotlin_block,
};
use super::{ConflictNote, FilePatch, MigrationPlan, ProjectMigrator};
use crate::plugins::graph::TargetPlatform;
use crate::project::app::App;
use crate::project::sdk::ResolvedSdk;

/// Migrates v0 `android/settings.gradle.kts` (`settings-plugins.settings.gradle.kts`)
/// to v1 `includeBuild(...)` + `id("dev.impasto.plugin-loader")`.
pub struct AndroidSettingsPluginMigrator;

impl ProjectMigrator for AndroidSettingsPluginMigrator {
    fn id(&self) -> &'static str {
        "android-settings-plugin"
    }

    fn platform(&self) -> Option<TargetPlatform> {
        Some(TargetPlatform::Android)
    }

    fn plan(&self, app: &App, _sdk: &ResolvedSdk) -> Result<MigrationPlan> {
        let path = app.root.join("android/settings.gradle.kts");
        let Some(before) = read_optional(&path)? else {
            return Ok(MigrationPlan::AlreadyUpToDate);
        };
        if before.contains("id(\"dev.impasto.plugin-loader\")")
            && before.contains("crates/cli/gradle")
        {
            return Ok(MigrationPlan::AlreadyUpToDate);
        }
        if !before.contains("settings-plugins.settings.gradle.kts") {
            return Ok(MigrationPlan::AlreadyUpToDate);
        }

        let pm_repos = extract_custom_repositories(
            &before,
            "pluginManagement",
            &["google()", "mavenCentral()", "gradlePluginPortal()"],
        );
        let dep_repos = extract_custom_repositories(
            &before,
            "dependencyResolutionManagement",
            &["google()", "mavenCentral()"],
        );
        let root_name =
            extract_root_project_name(&before).unwrap_or_else(|| "\"Runner\"".to_owned());
        let extra_includes = extract_extra_includes(&before);

        let mut after = String::from(
            r#"pluginManagement {
    val localProperties = java.util.Properties()
    val localFile = settingsDir.resolve("local.properties")
    if (localFile.isFile) {
        localFile.reader(Charsets.UTF_8).use { localProperties.load(it) }
    }
    val sdkRoot = providers.gradleProperty("impastoSdk").orNull?.takeIf(String::isNotBlank)
        ?: localProperties.getProperty("impasto.sdk")?.takeIf(String::isNotBlank)
        ?: System.getenv("IMPASTO_SDK")?.takeIf(String::isNotBlank)
        ?: error("Missing Impasto SDK location. Run `impasto sync --platform android` first.")
    includeBuild(settingsDir.resolve(sdkRoot).resolve("crates/cli/gradle").path)
    repositories {
        google()
        mavenCentral()
        gradlePluginPortal()
"#,
        );
        for repo in pm_repos {
            let _ = writeln!(after, "        {repo}");
        }
        after.push_str(
            r#"    }
}

plugins {
    id("dev.impasto.plugin-loader")
}

dependencyResolutionManagement {
    repositoriesMode.set(RepositoriesMode.FAIL_ON_PROJECT_REPOS)
    repositories {
        google()
        mavenCentral()
"#,
        );
        for repo in dep_repos {
            let _ = writeln!(after, "        {repo}");
        }
        after.push_str("    }\n}\n\n");
        let _ = writeln!(after, "rootProject.name = {root_name}");
        after.push_str("include(\":app\")\n");
        for line in extra_includes {
            let _ = writeln!(after, "{line}");
        }

        if after == before {
            return Ok(MigrationPlan::AlreadyUpToDate);
        }

        let unified_diff = build_unified_diff(&app.root, &path, &before, &after);
        Ok(MigrationPlan::Patchable {
            patches: vec![FilePatch {
                path,
                before: Some(before),
                after,
                unified_diff,
            }],
        })
    }
}

/// Migrates v0 `android/app/build.gradle.kts` (`CargoImpasto`) to v1
/// `id("dev.impasto.android")` + `impasto { source.set(layout.projectDirectory.dir("../..")) }`.
pub struct AndroidAppPluginMigrator;

impl ProjectMigrator for AndroidAppPluginMigrator {
    fn id(&self) -> &'static str {
        "android-app-plugin"
    }

    fn platform(&self) -> Option<TargetPlatform> {
        Some(TargetPlatform::Android)
    }

    fn plan(&self, app: &App, _sdk: &ResolvedSdk) -> Result<MigrationPlan> {
        let path = app.root.join("android/app/build.gradle.kts");
        let Some(before) = read_optional(&path)? else {
            return Ok(MigrationPlan::AlreadyUpToDate);
        };
        if before.contains("id(\"dev.impasto.android\")") {
            return Ok(MigrationPlan::AlreadyUpToDate);
        }
        if !before.contains("CargoImpasto") && !before.contains("impastoCargo") {
            return Ok(MigrationPlan::AlreadyUpToDate);
        }

        let mut conflicts = Vec::new();
        if let Some((line_no, block)) = find_brace_block(&before, "abstract class CargoImpasto")
            && normalize_kotlin_block(&block) != normalize_kotlin_block(CANONICAL_CARGO_IMPASTO)
        {
            conflicts.push(ConflictNote {
                path: path.clone(),
                location: format!("abstract class CargoImpasto (line {line_no})"),
                reason: "Framework-owned CargoImpasto task block was modified; review manually before migrating.".to_owned(),
            });
        }

        let namespace =
            extract_namespace(&before).unwrap_or_else(|| "dev.impasto.runner".to_owned());
        let custom_deps = extract_custom_dependencies(&before);
        let custom_signing = extract_custom_android_block(&before, "signingConfigs");
        let flavor_dims = extract_flavor_dimensions(&before);
        let custom_flavors = extract_custom_android_block(&before, "productFlavors");

        let mut after = String::from(
            r#"plugins {
    id("com.android.application")
    id("org.jetbrains.kotlin.android")
    id("dev.impasto.android")
}

impasto {
    source.set(layout.projectDirectory.dir("../.."))
}

android {
"#,
        );
        let _ = writeln!(after, "    namespace = \"{namespace}\"");
        if let Some(block) = custom_signing {
            let _ = writeln!(after, "\n{}", indent_block(&block, 4));
        }
        if let Some(line) = flavor_dims {
            let _ = writeln!(after, "\n    {line}");
        }
        if let Some(block) = custom_flavors {
            let _ = writeln!(after, "\n{}", indent_block(&block, 4));
        }
        after.push_str("}\n");

        if !custom_deps.is_empty() {
            after.push_str("\ndependencies {\n");
            for dep in custom_deps {
                let _ = writeln!(after, "    {dep}");
            }
            after.push_str("}\n");
        }

        let unified_diff = build_unified_diff(&app.root, &path, &before, &after);
        let patch = FilePatch {
            path,
            before: Some(before),
            after,
            unified_diff,
        };
        if conflicts.is_empty() {
            Ok(MigrationPlan::Patchable {
                patches: vec![patch],
            })
        } else {
            Ok(MigrationPlan::Conflict {
                patches: vec![patch],
                conflicts,
            })
        }
    }
}

pub(super) const CANONICAL_CARGO_IMPASTO: &str = r#"abstract class CargoImpasto : DefaultTask() {
    @get:Inject
    abstract val execOps: ExecOperations

    @get:Input
    abstract val release: Property<Boolean>

    @get:Input
    abstract val minSdk: Property<Int>

    @get:Input
    abstract val ndkVersion: Property<String>

    @get:Input
    abstract val targets: MapProperty<String, String>

    @get:Internal
    abstract val sdkDir: DirectoryProperty

    @get:Internal
    abstract val ndkOverride: DirectoryProperty

    @get:Input
    abstract val manifestPath: Property<String>

    @get:Input
    abstract val packageName: Property<String>

    @get:Internal
    abstract val cargoOutput: DirectoryProperty

    @get:OutputDirectory
    abstract val jniLibs: DirectoryProperty

    @TaskAction
    fun build() {
        val ndk = resolveNdk()
        val bin = llvmBin(ndk)
        val root = File(manifestPath.get()).parentFile
        val libraries = jniLibs.get().asFile
        if (!libraries.deleteRecursively()) {
            throw GradleException("could not clear ${libraries.path}")
        }
        for ((abi, target) in targets.get()) {
            buildAbi(root, ndk, bin, target, libraries.resolve(abi))
        }
    }

    private fun buildAbi(root: File, ndk: File, bin: File, target: String, output: File) {
        val api = minSdk.get()
        val linker = File(bin, "$target$api-clang")
        val cxx = File(bin, "$target$api-clang++")
        val ar = File(bin, "llvm-ar")
        val sysroot = bin.parentFile.resolve("sysroot").invariantSeparatorsPath
        if (!linker.isFile) {
            throw GradleException("missing Android linker ${linker.path}")
        }
        if (!cxx.isFile) {
            throw GradleException("missing Android C++ compiler ${cxx.path}")
        }
        if (!ar.isFile) {
            throw GradleException("missing Android archiver ${ar.path}")
        }
        val command = mutableListOf(
            "cargo",
            "build",
            "--locked",
            "--manifest-path",
            manifestPath.get(),
            "--target",
            target,
            "--target-dir",
            cargoOutput.get().asFile.path,
            "-p",
            packageName.get(),
        )
        if (release.get()) {
            command.add("--release")
        }
        val targetKey = target.replace('-', '_')
        execOps.exec {
            commandLine(command)
            workingDir(root)
            environment("ANDROID_NDK_HOME", ndk.path)
            environment("CC_$targetKey", linker.path)
            environment("CXX_$targetKey", cxx.path)
            environment("AR_$targetKey", ar.path)
            environment("CARGO_NDK_PLATFORM", api.toString())
            environment("CARGO_NDK_SYSROOT_PATH", sysroot)
            // Bindgen uses libclang directly. Keep host headers out of Android bindings.
            environment("BINDGEN_EXTRA_CLANG_ARGS_$targetKey", "--sysroot=\"$sysroot\"")
            if (release.get()) {
                environment("CARGO_PROFILE_RELEASE_DEBUG", "line-tables-only")
            }
            environment(
                "PATH",
                bin.path + File.pathSeparator + System.getenv("PATH").orEmpty(),
            )
            environment("CARGO_TARGET_${target.uppercase().replace('-', '_')}_LINKER", linker.path)
        }.assertNormalExitValue()

        val profile = if (release.get()) "release" else "debug"
        val built = cargoOutput.get().asFile.resolve("$target/$profile/libimpasto.so")
        if (!built.isFile) {
            throw GradleException("cargo did not write ${built.path}")
        }
        output.mkdirs()
        built.copyTo(output.resolve("libimpasto.so"), overwrite = true)
    }

    private fun resolveNdk(): File {
        val override = ndkOverride.orNull?.asFile
        if (override != null && override.isDirectory) {
            return override
        }
        val installed = sdkDir.get().asFile.resolve("ndk/${ndkVersion.get()}")
        if (installed.isDirectory) {
            return installed
        }
        throw GradleException("Android NDK ${ndkVersion.get()} is missing: ${installed.path}")
    }

    private fun llvmBin(ndk: File): File {
        val prebuilt = File(ndk, "toolchains/llvm/prebuilt")
        val os = System.getProperty("os.name").lowercase()
        val arch = System.getProperty("os.arch").lowercase()
        val host = when {
            os.contains("mac") && (arch == "aarch64" || arch == "arm64") -> "darwin-arm64"
            os.contains("mac") -> "darwin-x86_64"
            os.contains("linux") && (arch == "aarch64" || arch == "arm64") -> "linux-aarch64"
            else -> "linux-x86_64"
        }
        val preferred = File(prebuilt, "$host/bin")
        if (preferred.isDirectory) {
            return preferred
        }
        val fallback = prebuilt.listFiles()?.firstNotNullOfOrNull { hostDir ->
            File(hostDir, "bin").takeIf { it.isDirectory }
        }
        return fallback ?: throw GradleException("no LLVM prebuilt under ${prebuilt.path}")
    }
}"#;
