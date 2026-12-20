//! Transactional project migrator for upgrading native templates across versions.
#![allow(dead_code, reason = "public migrator types exposed for CLI and tests")]

use std::collections::BTreeSet;
use std::fmt::Write as _;
use std::fs;
use std::io::Write as _;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};

use super::app::App;
use super::sdk::ResolvedSdk;
use super::transaction::ProjectEditTransaction;
use crate::plugins::graph::TargetPlatform;

/// Single file replacement proposed by a migrator.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FilePatch {
    pub path: PathBuf,
    pub before: Option<String>,
    pub after: String,
    pub unified_diff: String,
}

/// Human-readable conflict emitted when a framework-owned block was customized.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConflictNote {
    pub path: PathBuf,
    pub location: String,
    pub reason: String,
}

/// Outcome of planning a single [`ProjectMigrator`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MigrationPlan {
    AlreadyUpToDate,
    Patchable {
        patches: Vec<FilePatch>,
    },
    Conflict {
        patches: Vec<FilePatch>,
        conflicts: Vec<ConflictNote>,
    },
}

/// Declarative migrator for one native project template surface.
pub trait ProjectMigrator {
    fn id(&self) -> &'static str;
    fn platform(&self) -> Option<TargetPlatform>;
    fn plan(&self, app: &App, sdk: &ResolvedSdk) -> Result<MigrationPlan>;
}

/// Planned or applied outcome for a single migrator.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MigrationItem {
    pub id: &'static str,
    pub platform: Option<TargetPlatform>,
    pub plan: MigrationPlan,
}

/// Aggregated report returned by [`MigrationRunner::run`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MigrationReport {
    pub items: Vec<MigrationItem>,
    pub applied: bool,
    pub has_pending: bool,
    pub has_conflicts: bool,
}

/// Orchestrates all built-in migrators with dry-run, check, and transactional apply modes.
pub struct MigrationRunner;

impl MigrationRunner {
    pub fn run(
        app: &App,
        sdk: &ResolvedSdk,
        platform: Option<TargetPlatform>,
        dry_run: bool,
        check: bool,
    ) -> Result<MigrationReport> {
        let migrators: Vec<Box<dyn ProjectMigrator>> = vec![
            Box::new(AndroidSettingsPluginMigrator),
            Box::new(AndroidAppPluginMigrator),
            Box::new(DarwinXcodeBackendMigrator::new(TargetPlatform::Ios)),
            Box::new(DarwinXcodeBackendMigrator::new(TargetPlatform::Macos)),
            Box::new(PluginProjectMigrator),
        ];

        let mut items = Vec::new();
        let mut all_patches = Vec::new();
        let mut all_conflicts = Vec::new();
        for migrator in migrators {
            if let Some(filter) = platform
                && let Some(migrator_platform) = migrator.platform()
                && migrator_platform != filter
            {
                continue;
            }
            let plan = migrator.plan(app, sdk)?;
            match &plan {
                MigrationPlan::AlreadyUpToDate => {}
                MigrationPlan::Patchable { patches } => {
                    all_patches.extend(patches.iter().cloned());
                }
                MigrationPlan::Conflict { patches, conflicts } => {
                    all_patches.extend(patches.iter().cloned());
                    all_conflicts.extend(conflicts.iter().cloned());
                }
            }
            items.push(MigrationItem {
                id: migrator.id(),
                platform: migrator.platform(),
                plan,
            });
        }

        let has_pending = !all_patches.is_empty() || !all_conflicts.is_empty();
        let has_conflicts = !all_conflicts.is_empty();

        if dry_run || check {
            print_report(&items);
            if check && has_pending {
                bail!(
                    "Project templates require migration ({} patch(es), {} conflict(s)). Run `impasto migrate`.",
                    all_patches.len(),
                    all_conflicts.len()
                );
            }
            return Ok(MigrationReport {
                items,
                applied: false,
                has_pending,
                has_conflicts,
            });
        }

        if has_conflicts {
            print_report(&items);
            bail!(
                "Migration aborted due to {} conflict(s); resolve manually and re-run `impasto migrate`.",
                all_conflicts.len()
            );
        }

        if all_patches.is_empty() {
            return Ok(MigrationReport {
                items,
                applied: false,
                has_pending: false,
                has_conflicts: false,
            });
        }

        apply_patches(&app.root, &all_patches, write_file_atomic)?;
        Ok(MigrationReport {
            items,
            applied: true,
            has_pending: true,
            has_conflicts: false,
        })
    }
}

/// Apply all patches inside a [`ProjectEditTransaction`], rolling back every
/// tracked file if `writer` returns an error for any patch.
pub(crate) fn apply_patches(
    root: &Path,
    patches: &[FilePatch],
    writer: impl Fn(&Path, &str) -> Result<()>,
) -> Result<()> {
    let mut tx = ProjectEditTransaction::new(root)?;
    for patch in patches {
        tx.track_file(&patch.path)?;
    }
    for patch in patches {
        writer(&patch.path, &patch.after)
            .with_context(|| format!("Apply migration patch to {}", patch.path.display()))?;
    }
    tx.commit();
    Ok(())
}

fn write_file_atomic(path: &Path, content: &str) -> Result<()> {
    let parent = path
        .parent()
        .context("Migration target has no parent directory")?;
    fs::create_dir_all(parent)?;
    let mut temp = tempfile::NamedTempFile::new_in(parent)?;
    temp.write_all(content.as_bytes())?;
    temp.persist(path)?;
    Ok(())
}

fn print_report(items: &[MigrationItem]) {
    for item in items {
        match &item.plan {
            MigrationPlan::AlreadyUpToDate => {}
            MigrationPlan::Patchable { patches } => {
                println!("PENDING  {}", item.id);
                for patch in patches {
                    print!("{}", patch.unified_diff);
                }
            }
            MigrationPlan::Conflict { patches, conflicts } => {
                println!("CONFLICT {}", item.id);
                for conflict in conflicts {
                    println!(
                        "  {} ({}): {}",
                        conflict.path.display(),
                        conflict.location,
                        conflict.reason
                    );
                }
                for patch in patches {
                    print!("{}", patch.unified_diff);
                }
            }
        }
    }
}

/// CLI entrypoint for `impasto migrate`.
pub(crate) fn run(platform: Option<&str>, dry_run: bool, check: bool) -> Result<()> {
    let filter = platform.map(TargetPlatform::parse).transpose()?;
    let root = std::env::current_dir()?;
    let app = if !root.join("app.toml").is_file() && root.join("plugin.toml").is_file() {
        App::for_plugin(root)?
    } else {
        App::current()?
    };
    let sdk = super::sdk::resolve_or_install()?;
    let report = MigrationRunner::run(&app, &sdk, filter, dry_run, check)?;
    if !dry_run && !check {
        if report.applied {
            println!("Migrations applied successfully.");
        } else {
            println!("Project is already up to date.");
        }
    }
    Ok(())
}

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

/// Migrates v0 Darwin `Runner.xcodeproj/project.pbxproj` (`Copy Impasto resources`)
/// to v1 `Impasto Assemble` + `Impasto Embed Resources` shell script phases.
pub struct DarwinXcodeBackendMigrator {
    target: TargetPlatform,
}

impl DarwinXcodeBackendMigrator {
    pub const fn new(target: TargetPlatform) -> Self {
        Self { target }
    }
}

impl ProjectMigrator for DarwinXcodeBackendMigrator {
    fn id(&self) -> &'static str {
        match self.target {
            TargetPlatform::Ios => "darwin-xcode-backend-ios",
            TargetPlatform::Macos => "darwin-xcode-backend-macos",
            TargetPlatform::Android => "darwin-xcode-backend",
        }
    }

    fn platform(&self) -> Option<TargetPlatform> {
        Some(self.target)
    }

    fn plan(&self, app: &App, _sdk: &ResolvedSdk) -> Result<MigrationPlan> {
        let platform_name = self.target.as_str();
        let path = app
            .root
            .join(platform_name)
            .join("Runner.xcodeproj/project.pbxproj");
        let Some(before) = read_optional(&path)? else {
            return Ok(MigrationPlan::AlreadyUpToDate);
        };
        if before.contains("name = \"Impasto Assemble\"")
            && before.contains("name = \"Impasto Embed Resources\"")
        {
            return Ok(MigrationPlan::AlreadyUpToDate);
        }
        if !before.contains("name = \"Copy Impasto resources\"") {
            return Ok(MigrationPlan::AlreadyUpToDate);
        }

        let Some((embed_id, start, end)) = find_pbx_shell_phase(&before, "Copy Impasto resources")
        else {
            return Ok(MigrationPlan::Conflict {
                patches: Vec::new(),
                conflicts: vec![ConflictNote {
                    path,
                    location: "PBXShellScriptBuildPhase \"Copy Impasto resources\"".to_owned(),
                    reason: "Could not locate matching brace bounds for the legacy build phase."
                        .to_owned(),
                }],
            });
        };

        let assemble_id = allocate_pbx_id(&before);
        let assemble_script = format!(
            "set -eu\\nif [ -n \\\"${{IMPASTO_TOOLCHAIN_PATH:-}}\\\" ]; then\\n  export PATH=\\\"$IMPASTO_TOOLCHAIN_PATH:$PATH\\\"\\nfi\\nIMPASTO_BIN=\\\"${{IMPASTO_CLI:-$(command -v impasto || true)}}\\\"\\nif [ -z \\\"$IMPASTO_BIN\\\" ] || [ ! -x \\\"$IMPASTO_BIN\\\" ]; then\\n  echo \\\"error: Impasto CLI not found. Run impasto sync before building in Xcode.\\\" >&2\\n  exit 1\\nfi\\n\\\"$IMPASTO_BIN\\\" xcode-backend assemble {platform_name}\\n"
        );
        let embed_script = format!(
            "set -eu\\nif [ -n \\\"${{IMPASTO_TOOLCHAIN_PATH:-}}\\\" ]; then\\n  export PATH=\\\"$IMPASTO_TOOLCHAIN_PATH:$PATH\\\"\\nfi\\nIMPASTO_BIN=\\\"${{IMPASTO_CLI:-$(command -v impasto || true)}}\\\"\\nif [ -z \\\"$IMPASTO_BIN\\\" ] || [ ! -x \\\"$IMPASTO_BIN\\\" ]; then\\n  echo \\\"error: Impasto CLI not found. Run impasto sync before building in Xcode.\\\" >&2\\n  exit 1\\nfi\\n\\\"$IMPASTO_BIN\\\" xcode-backend embed {platform_name}\\n"
        );

        let replacement = format!(
            "        {assemble_id} = {{\n            isa = PBXShellScriptBuildPhase;\n            alwaysOutOfDate = 1;\n            buildActionMask = 2147483647;\n            files = ();\n            name = \"Impasto Assemble\";\n            runOnlyForDeploymentPostprocessing = 0;\n            shellPath = /bin/sh;\n            shellScript = \"{assemble_script}\";\n        }};\n        {embed_id} = {{\n            isa = PBXShellScriptBuildPhase;\n            alwaysOutOfDate = 1;\n            buildActionMask = 2147483647;\n            files = ();\n            name = \"Impasto Embed Resources\";\n            runOnlyForDeploymentPostprocessing = 0;\n            shellPath = /bin/sh;\n            shellScript = \"{embed_script}\";\n        }};"
        );

        let mut after = String::with_capacity(before.len() + replacement.len());
        after.push_str(&before[..start]);
        after.push_str(&replacement);
        after.push_str(&before[end..]);

        // Prepend the assemble phase to the target buildPhases list containing embed_id.
        if let Some(updated) = insert_build_phase_before(&after, &embed_id, &assemble_id) {
            after = updated;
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

/// Migrates third-party plugin `Package.swift` (sibling `../ImpastoHost` fallback)
/// and `android/build.gradle.kts`.
pub struct PluginProjectMigrator;

impl ProjectMigrator for PluginProjectMigrator {
    fn id(&self) -> &'static str {
        "plugin-project"
    }

    fn platform(&self) -> Option<TargetPlatform> {
        None
    }

    fn plan(&self, app: &App, _sdk: &ResolvedSdk) -> Result<MigrationPlan> {
        if !app.root.join("plugin.toml").is_file() {
            return Ok(MigrationPlan::AlreadyUpToDate);
        }

        let mut patches = Vec::new();
        for target in ["ios", "macos"] {
            let swift_path = app.root.join(target).join("Package.swift");
            if let Some(before) = read_optional(&swift_path)?
                && let Some(after) = migrate_plugin_package_swift(&before, target)
                && after != before
            {
                let unified_diff = build_unified_diff(&app.root, &swift_path, &before, &after);
                patches.push(FilePatch {
                    path: swift_path,
                    before: Some(before),
                    after,
                    unified_diff,
                });
            }
        }

        let gradle_path = app.root.join("android/build.gradle.kts");
        if let Some(before) = read_optional(&gradle_path)?
            && let Some(after) = migrate_plugin_android_gradle(&before)
            && after != before
        {
            let unified_diff = build_unified_diff(&app.root, &gradle_path, &before, &after);
            patches.push(FilePatch {
                path: gradle_path,
                before: Some(before),
                after,
                unified_diff,
            });
        }

        if patches.is_empty() {
            Ok(MigrationPlan::AlreadyUpToDate)
        } else {
            Ok(MigrationPlan::Patchable { patches })
        }
    }
}

fn migrate_plugin_package_swift(before: &str, target: &str) -> Option<String> {
    if before.contains("\"../ImpastoHost\"") && before.contains("IMPASTO_ROOT") {
        return None;
    }
    if !before.contains("ImpastoHost") {
        return None;
    }

    let mut after = before.to_owned();
    if !after.contains("import Foundation") {
        if let Some(pos) = after.find("import PackageDescription") {
            after.insert_str(pos, "import Foundation\n");
        } else {
            after.insert_str(0, "import Foundation\n");
        }
    }

    let host_decl = format!(
        "let host = ProcessInfo.processInfo.environment[\"IMPASTO_ROOT\"].map {{\n    \"\\($0)/crates/embedder/{target}/ImpastoHost\"\n}} ?? \"../ImpastoHost\"\n\n"
    );
    if !after.contains("let host = ") {
        let insert_at = after.find("let package = Package(").unwrap_or(after.len());
        after.insert_str(insert_at, &host_decl);
    }

    if let Some(start) = after.find(".package(name: \"ImpastoHost\", path:")
        && let Some(rel_end) = after[start..].find(')')
    {
        let end = start + rel_end + 1;
        after.replace_range(start..end, ".package(name: \"ImpastoHost\", path: host)");
    }

    Some(after)
}

fn migrate_plugin_android_gradle(before: &str) -> Option<String> {
    if !before.contains("com.android.library") {
        return None;
    }
    let mut after = before.to_owned();
    for legacy in [
        "implementation(project(\":impasto-host\"))",
        "api(project(\":impasto-host\"))",
    ] {
        if after.contains(legacy) {
            after = after.replace(legacy, "compileOnly(project(\":impasto-host\"))");
        }
    }
    if !after.contains("jvmToolchain(17)")
        && let Some(pos) = after.find("android {")
    {
        after.insert_str(pos, "kotlin { jvmToolchain(17) }\n\n");
    }
    (after != before).then_some(after)
}

fn extract_custom_repositories(text: &str, outer: &str, defaults: &[&str]) -> Vec<String> {
    let Some((_, outer_block)) = find_brace_block(text, outer) else {
        return Vec::new();
    };
    let Some((_, repos_block)) = find_brace_block(&outer_block, "repositories") else {
        return Vec::new();
    };
    let Some(inner) = brace_inner(&repos_block) else {
        return Vec::new();
    };
    let mut extras = Vec::new();
    for line in inner.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || defaults.contains(&trimmed) {
            continue;
        }
        extras.push(trimmed.to_owned());
    }
    extras
}

fn extract_root_project_name(text: &str) -> Option<String> {
    for line in text.lines() {
        if let Some(rest) = line.trim().strip_prefix("rootProject.name")
            && let Some(value) = rest.trim().strip_prefix('=')
        {
            let value = value.trim();
            if !value.is_empty() {
                return Some(value.to_owned());
            }
        }
    }
    None
}

fn extract_extra_includes(text: &str) -> Vec<String> {
    let mut extras = Vec::new();
    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with("include(") {
            if trimmed == "include(\":app\")" || trimmed == "include(\":app\", \":impasto-host\")" {
                continue;
            }
            if trimmed.contains(":impasto-host") {
                let cleaned = trimmed
                    .replace(", \":impasto-host\"", "")
                    .replace("\":impasto-host\", ", "")
                    .replace("\":impasto-host\"", "");
                if cleaned != "include(\":app\")" && cleaned != "include()" {
                    extras.push(cleaned);
                }
                continue;
            }
            extras.push(trimmed.to_owned());
        } else if trimmed.starts_with("project(") && !trimmed.contains("\":impasto-host\"") {
            extras.push(trimmed.to_owned());
        }
    }
    extras
}

fn extract_namespace(text: &str) -> Option<String> {
    let (_, android_block) = find_brace_block(text, "android")?;
    for line in android_block.lines() {
        if let Some(rest) = line.trim().strip_prefix("namespace")
            && let Some(val) = rest.trim().strip_prefix('=')
        {
            let unquoted = val.trim().trim_matches('"');
            if !unquoted.is_empty() {
                return Some(unquoted.to_owned());
            }
        }
    }
    None
}

fn extract_custom_dependencies(text: &str) -> Vec<String> {
    let Some((_, block)) = find_brace_block(text, "dependencies") else {
        return Vec::new();
    };
    let Some(inner) = brace_inner(&block) else {
        return Vec::new();
    };
    let mut skip_depth: usize = 0;
    let mut custom = Vec::new();
    for line in inner.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        if skip_depth > 0 {
            skip_depth = skip_depth
                .saturating_add(trimmed.matches('{').count())
                .saturating_sub(trimmed.matches('}').count());
            continue;
        }
        if trimmed.starts_with("config.getProperty(\"plugin.modules\"") {
            skip_depth = trimmed
                .matches('{')
                .count()
                .saturating_sub(trimmed.matches('}').count());
            continue;
        }
        let is_framework = trimmed.contains("project(\":impasto-host\")")
            || trimmed.contains("implementation(project(it))")
            || trimmed.contains("androidx.activity:activity:")
            || trimmed.contains("androidx.core:core:")
            || trimmed.contains("androidx.window:window-java:");
        if !is_framework {
            custom.push(trimmed.to_owned());
        }
    }
    custom
}

fn extract_custom_android_block(text: &str, name: &str) -> Option<String> {
    let (_, android_block) = find_brace_block(text, "android")?;
    let (_, block) = find_brace_block(&android_block, name)?;
    if name == "signingConfigs"
        && block.contains("impastoRelease")
        && !block.contains("create(\"release\"")
    {
        return None;
    }
    Some(block)
}

fn extract_flavor_dimensions(text: &str) -> Option<String> {
    let (_, android_block) = find_brace_block(text, "android")?;
    android_block
        .lines()
        .map(str::trim)
        .find(|line| line.starts_with("flavorDimensions"))
        .map(str::to_owned)
}

fn indent_block(block: &str, spaces: usize) -> String {
    let prefix = " ".repeat(spaces);
    block
        .lines()
        .map(|line| {
            let trimmed = line.trim_end();
            if trimmed.is_empty() {
                String::new()
            } else {
                format!("{prefix}{trimmed}")
            }
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn find_brace_block(text: &str, header: &str) -> Option<(usize, String)> {
    let mut search_from = 0;
    while let Some(rel_pos) = text[search_from..].find(header) {
        let pos = search_from + rel_pos;
        let line_start = text[..pos].rfind('\n').map_or(0, |idx| idx + 1);
        let prefix = text[line_start..pos].trim();
        let after_header = &text[pos + header.len()..];
        let trimmed_after = after_header.trim_start();
        if !prefix.is_empty() && prefix != "override" && prefix != "private" {
            search_from = pos + header.len();
            continue;
        }
        // Make sure `header` is followed (possibly after `: BaseType()` etc.) by `{` on this statement.
        let mut brace_offset = None;
        for (idx, ch) in trimmed_after.char_indices() {
            if ch == '{' {
                brace_offset =
                    Some(pos + header.len() + (after_header.len() - trimmed_after.len()) + idx);
                break;
            }
            if ch == ';' {
                break;
            }
            if ch == '\n' && !trimmed_after[..idx].contains(':') {
                break;
            }
        }
        let Some(open_idx) = brace_offset else {
            search_from = pos + header.len();
            continue;
        };
        let close_idx = matching_brace(text, open_idx)?;
        let line_no = text[..line_start].bytes().filter(|&b| b == b'\n').count() + 1;
        return Some((line_no, text[line_start..=close_idx].to_owned()));
    }
    None
}

fn brace_inner(block: &str) -> Option<&str> {
    let open = block.find('{')?;
    let close = block.rfind('}')?;
    (close > open).then_some(&block[open + 1..close])
}

fn matching_brace(text: &str, open_idx: usize) -> Option<usize> {
    let mut depth = 0usize;
    let mut in_string = false;
    let mut escaped = false;
    for (rel, ch) in text[open_idx..].char_indices() {
        if in_string {
            if escaped {
                escaped = false;
            } else if ch == '\\' {
                escaped = true;
            } else if ch == '"' {
                in_string = false;
            }
            continue;
        }
        match ch {
            '"' => in_string = true,
            '{' => depth += 1,
            '}' => {
                depth = depth.checked_sub(1)?;
                if depth == 0 {
                    return Some(open_idx + rel);
                }
            }
            _ => {}
        }
    }
    None
}

fn normalize_kotlin_block(text: &str) -> String {
    text.lines()
        .map(str::trim)
        .filter(|line| !line.is_empty() && !line.starts_with("//"))
        .collect::<Vec<_>>()
        .join("\n")
}

fn find_pbx_shell_phase(pbx: &str, phase_name: &str) -> Option<(String, usize, usize)> {
    let needle = format!("name = \"{phase_name}\"");
    let name_pos = pbx.find(&needle)?;
    let open_brace = pbx[..name_pos].rfind('{')?;
    let close_brace = matching_brace(pbx, open_brace)?;
    let end = if pbx[close_brace + 1..].starts_with(';') {
        close_brace + 2
    } else {
        close_brace + 1
    };
    let line_start = pbx[..open_brace].rfind('\n').map_or(0, |idx| idx + 1);
    let id = pbx[line_start..open_brace]
        .trim()
        .trim_end_matches('=')
        .trim()
        .to_owned();
    Some((id, line_start, end))
}

fn allocate_pbx_id(pbx: &str) -> String {
    let mut used = BTreeSet::new();
    for token in pbx.split(|ch: char| !ch.is_ascii_hexdigit()) {
        if token.len() == 24 {
            used.insert(token.to_ascii_uppercase());
        }
    }
    for value in 0x19u32..0xFFFFu32 {
        let candidate = format!("A{value:023X}");
        if !used.contains(&candidate) {
            return candidate;
        }
    }
    "A00000000000000000000019".to_owned()
}

fn insert_build_phase_before(pbx: &str, embed_id: &str, assemble_id: &str) -> Option<String> {
    let mut search = 0;
    while let Some(rel) = pbx[search..].find("buildPhases = (") {
        let start = search + rel + "buildPhases = (".len();
        let rel_end = pbx[start..].find(");")?;
        let list = &pbx[start..start + rel_end];
        if list.contains(embed_id) && !list.contains(assemble_id) {
            let mut updated = String::with_capacity(pbx.len() + assemble_id.len() + 2);
            updated.push_str(&pbx[..start]);
            updated.push_str(assemble_id);
            updated.push_str(", ");
            updated.push_str(&pbx[start..]);
            return Some(updated);
        }
        search = start + rel_end;
    }
    None
}

fn build_unified_diff(root: &Path, path: &Path, before: &str, after: &str) -> String {
    let rel = path
        .strip_prefix(root)
        .unwrap_or(path)
        .display()
        .to_string();
    let old_lines: Vec<&str> = before.lines().collect();
    let new_lines: Vec<&str> = after.lines().collect();

    let mut prefix = 0;
    while prefix < old_lines.len()
        && prefix < new_lines.len()
        && old_lines[prefix] == new_lines[prefix]
    {
        prefix += 1;
    }
    let mut suffix = 0;
    while suffix < old_lines.len().saturating_sub(prefix)
        && suffix < new_lines.len().saturating_sub(prefix)
        && old_lines[old_lines.len() - 1 - suffix] == new_lines[new_lines.len() - 1 - suffix]
    {
        suffix += 1;
    }

    let ctx = 2usize;
    let old_start = prefix.saturating_sub(ctx);
    let new_start = prefix.saturating_sub(ctx);
    let old_end = (old_lines.len() - suffix + ctx).min(old_lines.len());
    let new_end = (new_lines.len() - suffix + ctx).min(new_lines.len());

    let mut out = String::new();
    let _ = writeln!(out, "--- a/{rel}");
    let _ = writeln!(out, "+++ b/{rel}");
    let _ = writeln!(
        out,
        "@@ -{},{} +{},{} @@",
        old_start + 1,
        old_end - old_start,
        new_start + 1,
        new_end - new_start
    );
    for line in &old_lines[old_start..prefix] {
        let _ = writeln!(out, " {line}");
    }
    for line in &old_lines[prefix..old_lines.len() - suffix] {
        let _ = writeln!(out, "-{line}");
    }
    for line in &new_lines[prefix..new_lines.len() - suffix] {
        let _ = writeln!(out, "+{line}");
    }
    for line in &old_lines[old_lines.len() - suffix..old_end] {
        let _ = writeln!(out, " {line}");
    }
    out
}

fn read_optional(path: &Path) -> Result<Option<String>> {
    match fs::read_to_string(path) {
        Ok(content) => Ok(Some(content)),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error).with_context(|| format!("Read {}", path.display())),
    }
}

const CANONICAL_CARGO_IMPASTO: &str = r#"abstract class CargoImpasto : DefaultTask() {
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

#[cfg(test)]
mod tests {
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

    fn v0_app_gradle(
        namespace: &str,
        extra_deps: &str,
        signing: &str,
        cargo_extra: &str,
    ) -> String {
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
}
