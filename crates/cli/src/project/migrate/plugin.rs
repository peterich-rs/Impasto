//! Third-party plugin discovery and migration helpers.

use anyhow::Result;

use super::diff::{build_unified_diff, read_optional};
use super::{FilePatch, MigrationPlan, ProjectMigrator};
use crate::plugins::graph::TargetPlatform;
use crate::project::app::App;
use crate::project::sdk::ResolvedSdk;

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
