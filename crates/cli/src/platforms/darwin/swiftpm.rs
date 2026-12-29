//! Unified SwiftPM package generation for Runner (`SourceMirror`) and XCFramework modes.

use std::collections::BTreeSet;
use std::fmt::Write as _;
use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};

use super::{DarwinPlatform, swift_string, symlink};
use crate::plugins::{NativeProject, write};
use crate::project::file_lock::{self, LockKind};
use crate::workflow::build::copy_tree;

/// How `ImpastoHost` is provided to the generated SwiftPM graph.
#[derive(Clone, Debug)]
pub(crate) enum SwiftHostMode {
    /// Mirror `crates/embedder/{ios,macos}/ImpastoHost` sources under `<packages>/ImpastoHost`.
    SourceMirror { sdk_host_dir: PathBuf },
    /// Wrap a prebuilt `ImpastoHost.xcframework` as a SwiftPM `.binaryTarget`.
    BinaryXcframework { xcframework_path: PathBuf },
}

/// Options controlling `generate_plugins_package`.
#[derive(Clone, Debug)]
pub(crate) struct PluginsPackageOptions {
    pub(crate) host_mode: SwiftHostMode,
    pub(crate) linker_flags: Vec<String>,
    /// Copy plugin sources instead of symlinking (used for relocatable XCFramework bundles).
    pub(crate) copy_plugin_sources: bool,
    /// Write `Package.swift` directly in `out_dir` (XCFramework mode) instead of
    /// `out_dir/ImpastoGeneratedPlugins` (Runner mode).
    pub(crate) package_at_root: bool,
    /// Optional explicit framework root for resolving sibling builtin packages like `ImpastoMediaSession`.
    pub(crate) framework_root: Option<PathBuf>,
}

/// Summary returned after generating the SwiftPM plugins package.
#[derive(Clone, Debug)]
pub(crate) struct GeneratedPluginsSummary {
    pub(crate) package_dir: PathBuf,
    pub(crate) background_modes: BTreeSet<String>,
}

/// Generate `ImpastoGeneratedPlugins` and local wrapper packages under `out_dir/packages/`.
///
/// External and relative-path plugins have their `Package.swift` rewritten in a local wrapper
/// directory under `out_dir/packages/<plugin>/` so `.package(name: "ImpastoHost", path: "../ImpastoHost")`
/// always resolves without relying on `IMPASTO_ROOT` or brittle symlinks.
pub(crate) fn generate_plugins_package(
    platform: DarwinPlatform,
    projects: &[NativeProject],
    out_dir: &Path,
    opts: &PluginsPackageOptions,
) -> Result<GeneratedPluginsSummary> {
    fs::create_dir_all(out_dir)?;
    let _lock = file_lock::lock(
        &out_dir.join(".swiftpm.lock"),
        LockKind::Exclusive,
        "SwiftPM generated plugins",
    )?;

    let packages_dir = out_dir.join("packages");
    fs::create_dir_all(&packages_dir)?;

    let package_dir = if opts.package_at_root {
        out_dir.to_path_buf()
    } else {
        out_dir.join("ImpastoGeneratedPlugins")
    };
    let sources_dir = package_dir.join("Sources/ImpastoGeneratedPlugins");
    fs::create_dir_all(&sources_dir)?;

    let host_pkg_dir = packages_dir.join("ImpastoHost");
    materialize_host_package(platform, &opts.host_mode, &host_pkg_dir)?;

    let host_dep_path = if opts.package_at_root {
        "packages/ImpastoHost".to_owned()
    } else {
        "../packages/ImpastoHost".to_owned()
    };
    let mut packages = format!(
        "        .package(path: {}),\n",
        swift_string(&host_dep_path)
    );
    let mut products = String::from(
        "                .product(name: \"ImpastoHost\", package: \"ImpastoHost\"),\n",
    );
    let mut imports = String::from("@_exported import ImpastoHost\n");
    let mut calls = String::new();
    let mut startup = String::new();
    let mut background_modes = BTreeSet::new();
    let mut active_entries = BTreeSet::from(["ImpastoHost".to_owned()]);

    let framework_root = opts
        .framework_root
        .clone()
        .or_else(|| match &opts.host_mode {
            SwiftHostMode::SourceMirror { sdk_host_dir } => sdk_host_dir
                .parent()
                .and_then(Path::parent)
                .and_then(Path::parent)
                .map(Path::to_path_buf),
            SwiftHostMode::BinaryXcframework { .. } => None,
        });

    for plugin in projects {
        background_modes.extend(plugin.background_modes.iter().cloned());
        let pkg_dir = packages_dir.join(&plugin.package);
        active_entries.insert(plugin.package.clone());

        let extra_deps = materialize_plugin_package(
            platform,
            plugin,
            &pkg_dir,
            &packages_dir,
            framework_root.as_deref(),
            opts.copy_plugin_sources,
        )?;
        active_entries.extend(extra_deps);

        let dep_rel = if opts.package_at_root {
            format!("packages/{}", plugin.package)
        } else {
            format!("../packages/{}", plugin.package)
        };
        let identity = swift_string(&plugin.package);
        let product = swift_string(&plugin.package);
        writeln!(
            packages,
            "        .package(path: {}),",
            swift_string(&dep_rel)
        )?;
        writeln!(
            products,
            "                .product(name: {product}, package: {identity}),"
        )?;
        writeln!(imports, "import {}", plugin.module)?;

        let class = plugin
            .plugin_class
            .as_deref()
            .context("Missing Swift plugin registrar class")?;
        if let Some(prepare) = &plugin.prepare {
            writeln!(startup, "        {}.{class}.{prepare}()", plugin.module)?;
        }
        if let Some(features) = &plugin.features {
            let mut feature_products = BTreeSet::new();
            let mut feature_modules = BTreeSet::new();
            let mut registrars = Vec::new();
            for feature in &plugin.swift_features {
                if feature_products.insert(&feature.product) {
                    let product = swift_string(&feature.product);
                    writeln!(
                        products,
                        "                .product(name: {product}, package: {identity}),"
                    )?;
                }
                if feature_modules.insert(&feature.module) {
                    writeln!(imports, "import {}", feature.module)?;
                }
                registrars.push(format!("{}.{}.self", feature.module, feature.registrar));
            }
            let names = features
                .iter()
                .map(|name| swift_string(name))
                .collect::<Vec<_>>()
                .join(", ");
            let registrars = registrars.join(", ");
            writeln!(
                calls,
                "        {}.{class}.register(with: runtime, enabled: [{names}], registrars: [{registrars}])",
                plugin.module
            )?;
        } else {
            writeln!(
                calls,
                "        {}.{class}.register(with: runtime)",
                plugin.module
            )?;
        }
    }

    // Remove stale wrapper directories and symlinks under lock.
    for entry in fs::read_dir(&packages_dir)? {
        let entry = entry?;
        let name = entry.file_name();
        let name_str = name.to_string_lossy();
        if active_entries.contains(name_str.as_ref()) {
            continue;
        }
        let path = entry.path();
        let file_type = entry.file_type()?;
        if file_type.is_symlink() || !file_type.is_dir() {
            fs::remove_file(&path)?;
        } else {
            fs::remove_dir_all(&path)?;
        }
    }

    let linker_settings = format_linker_settings(&opts.linker_flags);
    let linker_clause = if linker_settings.is_empty() {
        String::new()
    } else {
        format!(",\n            linkerSettings: [{linker_settings}]")
    };
    let swift_platform = platform.swift_platform_decl();
    write(
        &package_dir.join("Package.swift"),
        &format!(
            r#"// swift-tools-version: 5.9
import PackageDescription

let package = Package(
    name: "ImpastoGeneratedPlugins",
    platforms: [{swift_platform}],
    products: [.library(name: "ImpastoGeneratedPlugins", targets: ["ImpastoGeneratedPlugins"])],
    dependencies: [
{packages}    ],
    targets: [
        .target(
            name: "ImpastoGeneratedPlugins",
            dependencies: [
{products}            ]{linker_clause}
        ),
    ]
)
"#
        ),
    )?;

    let is_binary_xcframework = matches!(opts.host_mode, SwiftHostMode::BinaryXcframework { .. });
    let (install_decl, prepare_method) = match (platform, is_binary_xcframework) {
        (DarwinPlatform::Ios, false) => (
            "\n@_silgen_name(\"impasto_install_app_plugins\")\nprivate func installRustPlugins() -> Bool\n",
            format!(
                "    public static func prepare() -> Bool {{\n{startup}        return installRustPlugins()\n    }}\n\n"
            ),
        ),
        (DarwinPlatform::Ios, true) => (
            "",
            format!(
                "    public static func prepare() -> Bool {{\n{startup}        return ImpastoRustPlugins.install()\n    }}\n\n"
            ),
        ),
        (DarwinPlatform::Macos, _) => (
            "\n@_silgen_name(\"impasto_macos_install_app_plugins\")\nprivate func installRustPlugins() -> Bool\n",
            format!(
                "    public static func prepare() -> Bool {{\n{startup}        return installRustPlugins()\n    }}\n\n"
            ),
        ),
    };

    write(
        &sources_dir.join("GeneratedPluginRegistrant.swift"),
        &format!(
            "{imports}{install_decl}\n@MainActor\npublic enum GeneratedPluginRegistrant {{\n{prepare_method}    public static func register(with runtime: ImpastoRuntime) {{\n{calls}    }}\n}}\n"
        ),
    )?;

    Ok(GeneratedPluginsSummary {
        package_dir,
        background_modes,
    })
}

fn materialize_host_package(
    platform: DarwinPlatform,
    mode: &SwiftHostMode,
    host_pkg_dir: &Path,
) -> Result<()> {
    fs::create_dir_all(host_pkg_dir)?;
    match mode {
        SwiftHostMode::SourceMirror { sdk_host_dir } => {
            let source_host = sdk_host_dir.canonicalize().with_context(|| {
                format!("Resolve ImpastoHost SDK dir {}", sdk_host_dir.display())
            })?;
            let include_src = source_host.join("include");
            let host_src = source_host.join("host");
            if !include_src.is_dir() || !host_src.is_dir() {
                // Allow caller to pass either crates/embedder/<plat> or crates/embedder/<plat>/ImpastoHost.
                let fallback_root = source_host.parent().unwrap_or(&source_host);
                let inc = fallback_root.join("include");
                let hst = fallback_root.join("host");
                if inc.is_dir() && hst.is_dir() {
                    symlink(&inc, &host_pkg_dir.join("include"))?;
                    symlink(&hst, &host_pkg_dir.join("host"))?;
                } else {
                    bail!(
                        "ImpastoHost SDK directory {} is missing include/ or host/",
                        source_host.display()
                    );
                }
            } else {
                symlink(&include_src, &host_pkg_dir.join("include"))?;
                symlink(&host_src, &host_pkg_dir.join("host"))?;
            }
            let manifest_src = source_host.join("ImpastoHost/Package.swift");
            let manifest = if manifest_src.is_file() {
                fs::read_to_string(&manifest_src)?
            } else if source_host.join("Package.swift").is_file() {
                fs::read_to_string(source_host.join("Package.swift"))?
            } else {
                default_host_manifest(platform)
            };
            write(&host_pkg_dir.join("Package.swift"), &manifest)?;
            // Clean stale xcframework entry if mode switched.
            let stale_xcfw = host_pkg_dir.join("ImpastoHost.xcframework");
            if fs::symlink_metadata(&stale_xcfw).is_ok() {
                remove_path(&stale_xcfw)?;
            }
        }
        SwiftHostMode::BinaryXcframework { xcframework_path } => {
            // Clean stale source mirror entries if mode switched.
            for stale in ["include", "host"] {
                let path = host_pkg_dir.join(stale);
                if fs::symlink_metadata(&path).is_ok() {
                    remove_path(&path)?;
                }
            }
            let dst = host_pkg_dir.join("ImpastoHost.xcframework");
            if fs::symlink_metadata(&dst).is_ok() {
                remove_path(&dst)?;
            }
            #[cfg(unix)]
            {
                let target = xcframework_path
                    .canonicalize()
                    .unwrap_or_else(|_| xcframework_path.clone());
                symlink(&target, &dst)?;
            }
            #[cfg(not(unix))]
            copy_tree(xcframework_path, &dst, &[])?;
            let swift_platform = platform.swift_platform_decl();
            write(
                &host_pkg_dir.join("Package.swift"),
                &format!(
                    r#"// swift-tools-version: 5.9
import PackageDescription

let package = Package(
    name: "ImpastoHost",
    platforms: [{swift_platform}],
    products: [.library(name: "ImpastoHost", targets: ["ImpastoHost"])],
    targets: [.binaryTarget(name: "ImpastoHost", path: "ImpastoHost.xcframework")]
)
"#
                ),
            )?;
        }
    }
    Ok(())
}

fn default_host_manifest(platform: DarwinPlatform) -> String {
    match platform {
        DarwinPlatform::Ios => r#"// swift-tools-version: 5.9
import PackageDescription

let package = Package(
    name: "ImpastoHost",
    platforms: [.iOS(.v15)],
    products: [.library(name: "ImpastoHost", targets: ["ImpastoHost"])],
    targets: [
        .target(name: "CImpastoIOS", path: "include", publicHeadersPath: "."),
        .target(
            name: "ImpastoHost",
            dependencies: ["CImpastoIOS"],
            path: "host",
            exclude: ["LaunchScreen.storyboard"],
            swiftSettings: [.define("IMPASTO_IOS_DEVELOPMENT", .when(configuration: .debug))]
        ),
    ]
)
"#
        .to_owned(),
        DarwinPlatform::Macos => r#"// swift-tools-version: 5.9
import PackageDescription

let package = Package(
    name: "ImpastoHost",
    platforms: [.macOS(.v13)],
    products: [.library(name: "ImpastoHost", targets: ["ImpastoHost"])],
    targets: [
        .target(name: "CImpastoMacOS", path: "include", publicHeadersPath: "."),
        .target(name: "ImpastoHost", dependencies: ["CImpastoMacOS"], path: "host"),
    ]
)
"#
        .to_owned(),
    }
}

/// Materialize a synced wrapper package under `pkg_dir` referencing the plugin's original
/// `Sources` (and `Resources` / `Tests` if present) while resolving `ImpastoHost` to `../ImpastoHost`.
///
/// Returns any extra sibling package names materialized as transitive dependencies (e.g. `ImpastoMediaSession`).
fn materialize_plugin_package(
    platform: DarwinPlatform,
    plugin: &NativeProject,
    pkg_dir: &Path,
    packages_dir: &Path,
    framework_root: Option<&Path>,
    copy_sources: bool,
) -> Result<Vec<String>> {
    let source_root = plugin
        .path
        .canonicalize()
        .with_context(|| format!("Resolve Swift plugin path {}", plugin.path.display()))?;
    let manifest_path = source_root.join("Package.swift");
    let manifest_raw = fs::read_to_string(&manifest_path)
        .with_context(|| format!("Read Swift plugin manifest {}", manifest_path.display()))?;

    let needs_wrapper = manifest_uses_impasto_host_path(&manifest_raw);
    if !needs_wrapper {
        if copy_sources {
            if pkg_dir.exists() {
                remove_path(pkg_dir)?;
            }
            copy_tree(&source_root, pkg_dir, &[".build", ".swiftpm", ".git"])?;
        } else {
            symlink(&source_root, pkg_dir)?;
        }
        return Ok(Vec::new());
    }

    // Ensure `pkg_dir` is a real directory, not a stale symlink from an older sync.
    if fs::symlink_metadata(pkg_dir).is_ok_and(|meta| meta.file_type().is_symlink()) {
        fs::remove_file(pkg_dir)?;
    }
    fs::create_dir_all(pkg_dir)?;

    mirror_package_children(&source_root, pkg_dir, copy_sources)?;

    let mut extra_packages = Vec::new();
    let uses_media_session =
        manifest_raw.contains("ImpastoMediaSession") && plugin.package != "ImpastoMediaSession";
    if uses_media_session && let Some(framework) = framework_root {
        let media_src = framework
            .join("packages/media-session/apple")
            .join(platform.as_str())
            .join("ImpastoMediaSession");
        if media_src.is_dir() {
            let media_dir = packages_dir.join("ImpastoMediaSession");
            if fs::symlink_metadata(&media_dir).is_ok_and(|meta| meta.file_type().is_symlink()) {
                fs::remove_file(&media_dir)?;
            }
            fs::create_dir_all(&media_dir)?;
            mirror_package_children(&media_src.canonicalize()?, &media_dir, copy_sources)?;
            let media_manifest = fs::read_to_string(media_src.join("Package.swift"))?;
            let wrapped_media = rewrite_manifest_for_wrapper(platform, &media_manifest, false);
            write(&media_dir.join("Package.swift"), &wrapped_media)?;
            extra_packages.push("ImpastoMediaSession".to_owned());
        }
    }

    let wrapper_manifest = if is_complex_manifest(&manifest_raw, &plugin.module) {
        rewrite_manifest_for_wrapper(platform, &manifest_raw, uses_media_session)
    } else {
        generate_simple_wrapper_manifest(platform, plugin, &source_root)
    };
    write(&pkg_dir.join("Package.swift"), &wrapper_manifest)?;
    Ok(extra_packages)
}

fn manifest_uses_impasto_host_path(manifest: &str) -> bool {
    manifest.contains("IMPASTO_ROOT")
        || manifest.contains("crates/embedder/")
        || manifest.contains("ImpastoHost")
}

fn is_complex_manifest(manifest: &str, module: &str) -> bool {
    // Preserve custom/multi-target/feature/test/cross-package manifests verbatim with targeted rewrites.
    let target_count = manifest.matches(".target(").count();
    let package_dep_count = manifest.matches(".package(").count();
    target_count > 1
        || package_dep_count > 1
        || manifest.contains(".testTarget(")
        || manifest.contains("featureEnabled")
        || manifest.contains("strategies")
        || manifest.contains("ImpastoMediaSession")
        || manifest.contains("swiftSettings:")
        || manifest.contains("cSettings:")
        || manifest.contains("linkerSettings:")
        || manifest.contains("publicHeadersPath:")
        || !manifest.contains(module)
}

fn generate_simple_wrapper_manifest(
    platform: DarwinPlatform,
    plugin: &NativeProject,
    source_root: &Path,
) -> String {
    let swift_platform = platform.swift_platform_decl();
    let has_resources = source_root
        .join("Sources")
        .join(&plugin.module)
        .join("Resources")
        .is_dir();
    let resources_clause = if has_resources {
        ", resources: [.process(\"Resources\")]"
    } else {
        ""
    };
    let name = &plugin.package;
    let module = &plugin.module;
    format!(
        r#"// swift-tools-version: 5.9
// Generated by Impasto wrapper to resolve ImpastoHost locally.
import PackageDescription

let package = Package(
    name: {name_lit},
    platforms: [{swift_platform}],
    products: [.library(name: {name_lit}, targets: [{module_lit}])],
    dependencies: [.package(name: "ImpastoHost", path: "../ImpastoHost")],
    targets: [
        .target(
            name: {module_lit},
            dependencies: [.product(name: "ImpastoHost", package: "ImpastoHost")]{resources_clause}
        )
    ]
)
"#,
        name_lit = swift_string(name),
        module_lit = swift_string(module),
    )
}

fn rewrite_manifest_for_wrapper(
    platform: DarwinPlatform,
    manifest: &str,
    rewrite_media_session: bool,
) -> String {
    let is_macos = matches!(platform, DarwinPlatform::Macos);
    let plat_str = platform.as_str();
    let mut out = String::with_capacity(manifest.len() + 128);
    let mut skip_framework_continuation = false;
    let mut skip_host_continuation = false;

    for line in manifest.lines() {
        let trimmed = line.trim();
        if skip_framework_continuation {
            if trimmed.contains(".path") || trimmed.is_empty() {
                skip_framework_continuation = false;
            }
            continue;
        }
        if skip_host_continuation {
            if trimmed.contains('}') || trimmed.contains("??") {
                skip_host_continuation = false;
            }
            continue;
        }
        if trimmed.starts_with("let isMacOS =") {
            writeln!(out, "let isMacOS = {is_macos}").ok();
            continue;
        }
        if trimmed.starts_with("let platform =") {
            writeln!(out, "let platform = {plat_str:?}").ok();
            continue;
        }
        if trimmed.starts_with("let host =") {
            writeln!(out, "let host = \"../ImpastoHost\"").ok();
            if (trimmed.contains("??") && !trimmed.contains('\"')) || trimmed.ends_with('{') {
                skip_host_continuation = true;
            }
            continue;
        }
        if rewrite_media_session
            && trimmed.starts_with("let core =")
            && trimmed.contains("ImpastoMediaSession")
        {
            writeln!(out, "let core = \"../ImpastoMediaSession\"").ok();
            continue;
        }
        if trimmed.starts_with("let framework =") {
            writeln!(out, "let framework = \"\"").ok();
            if trimmed.ends_with("??") || trimmed.ends_with("deletingLastPathComponent()") {
                skip_framework_continuation = true;
            }
            continue;
        }
        // Handle inline `.package(name: "ImpastoHost", path: "...")` literals.
        if trimmed.contains(".package(name: \"ImpastoHost\"") && trimmed.contains("path: \"") {
            let replaced = replace_path_literal(line, "../ImpastoHost");
            writeln!(out, "{replaced}").ok();
            continue;
        }
        writeln!(out, "{line}").ok();
    }
    out
}

fn replace_path_literal(line: &str, new_path: &str) -> String {
    let Some(idx) = line.find("path: \"") else {
        return line.to_owned();
    };
    let start = idx + "path: \"".len();
    let Some(end_rel) = line[start..].find('"') else {
        return line.to_owned();
    };
    let end = start + end_rel;
    format!("{}{}{}", &line[..start], new_path, &line[end..])
}

fn mirror_package_children(source_root: &Path, dst_dir: &Path, copy_sources: bool) -> Result<()> {
    let mut keep = BTreeSet::from(["Package.swift".to_owned()]);
    for entry in fs::read_dir(source_root)? {
        let entry = entry?;
        let name = entry.file_name();
        let name_str = name.to_string_lossy();
        if matches!(
            name_str.as_ref(),
            "Package.swift" | ".build" | ".swiftpm" | ".git" | ".DS_Store"
        ) {
            continue;
        }
        keep.insert(name_str.into_owned());
        let src = entry.path();
        let dst = dst_dir.join(&name);
        if copy_sources {
            if dst.exists() || fs::symlink_metadata(&dst).is_ok() {
                remove_path(&dst)?;
            }
            if src.is_dir() {
                copy_tree(&src, &dst, &[".build", ".swiftpm", ".git", ".DS_Store"])?;
            } else {
                fs::copy(&src, &dst)?;
            }
        } else {
            let resolved = src.canonicalize().unwrap_or(src);
            symlink(&resolved, &dst)?;
        }
    }
    for entry in fs::read_dir(dst_dir)? {
        let entry = entry?;
        let name = entry.file_name();
        if !keep.contains(name.to_string_lossy().as_ref()) {
            remove_path(&entry.path())?;
        }
    }
    Ok(())
}

fn remove_path(path: &Path) -> Result<()> {
    let meta = fs::symlink_metadata(path)?;
    if meta.file_type().is_dir() && !meta.file_type().is_symlink() {
        fs::remove_dir_all(path)?;
    } else {
        fs::remove_file(path)?;
    }
    Ok(())
}

fn format_linker_settings(flags: &[String]) -> String {
    let mut settings = BTreeSet::new();
    let mut idx = 0;
    while idx < flags.len() {
        let arg = &flags[idx];
        if arg == "-framework"
            && let Some(name) = flags.get(idx + 1)
        {
            settings.insert(format!(".linkedFramework({})", swift_string(name)));
            idx += 2;
            continue;
        }
        if arg == "-l"
            && let Some(name) = flags.get(idx + 1)
        {
            settings.insert(format!(".linkedLibrary({})", swift_string(name)));
            idx += 2;
            continue;
        }
        if let Some(name) = arg.strip_prefix("-l") {
            settings.insert(format!(".linkedLibrary({})", swift_string(name)));
        }
        idx += 1;
    }
    settings.into_iter().collect::<Vec<_>>().join(", ")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::plugins::SwiftFeature;

    #[test]
    fn external_plugin_wrapper_resolves_impasto_host_without_env_root() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let root = dir.path();

        // Fake SDK host dir
        let sdk_host = root.join("sdk/crates/embedder/ios");
        fs::create_dir_all(sdk_host.join("include"))?;
        fs::create_dir_all(sdk_host.join("host"))?;
        fs::create_dir_all(sdk_host.join("ImpastoHost"))?;
        fs::write(sdk_host.join("include/impasto_ios.h"), "// header\n")?;
        fs::write(
            sdk_host.join("host/Host.swift"),
            "public final class ImpastoHost {}\n",
        )?;
        fs::write(
            sdk_host.join("ImpastoHost/Package.swift"),
            "// swift-tools-version: 5.9\nimport PackageDescription\nlet package = Package(name: \"ImpastoHost\")\n",
        )?;

        // Fake external third-party plugin using IMPASTO_ROOT + relative fallback + Resources
        let plugin_dir = root.join("third-party/my-plugin/ios");
        fs::create_dir_all(plugin_dir.join("Sources/ImpastoMyPlugin/Resources"))?;
        fs::write(
            plugin_dir.join("Sources/ImpastoMyPlugin/Plugin.swift"),
            "import ImpastoHost\n",
        )?;
        fs::write(
            plugin_dir.join("Package.swift"),
            r#"// swift-tools-version: 5.9
import Foundation
import PackageDescription

let framework = ProcessInfo.processInfo.environment["IMPASTO_ROOT"] ??
    root.deletingLastPathComponent().deletingLastPathComponent().deletingLastPathComponent()
        .deletingLastPathComponent().path
let host = ProcessInfo.processInfo.environment["IMPASTO_ROOT"].map {
    "\($0)/crates/embedder/ios/ImpastoHost"
} ?? "../../crates/embedder/ios/ImpastoHost"

let package = Package(
    name: "ImpastoMyPlugin",
    platforms: [.iOS(.v15)],
    products: [.library(name: "ImpastoMyPlugin", targets: ["ImpastoMyPlugin"])],
    dependencies: [.package(name: "ImpastoHost", path: host)],
    targets: [
        .target(name: "ImpastoMyPlugin", dependencies: [.product(name: "ImpastoHost", package: "ImpastoHost")], resources: [.process("Resources")])
    ]
)
"#,
        )?;

        let out_dir = root.join("app/.impasto/darwin/ios");
        fs::create_dir_all(out_dir.join("packages/StalePlugin"))?;
        fs::write(
            out_dir.join("packages/StalePlugin/Package.swift"),
            "// stale",
        )?;

        let plugin = NativeProject {
            path: plugin_dir,
            package: "ImpastoMyPlugin".to_owned(),
            gradle_module: String::new(),
            module: "ImpastoMyPlugin".to_owned(),
            plugin_class: Some("Plugin".to_owned()),
            prepare: None,
            background_modes: BTreeSet::new(),
            features: None,
            swift_features: Vec::new(),
        };

        let summary = generate_plugins_package(
            DarwinPlatform::Ios,
            &[plugin],
            &out_dir,
            &PluginsPackageOptions {
                host_mode: SwiftHostMode::SourceMirror {
                    sdk_host_dir: sdk_host.join("ImpastoHost"),
                },
                linker_flags: Vec::new(),
                copy_plugin_sources: false,
                package_at_root: false,
                framework_root: None,
            },
        )?;

        assert!(out_dir.join("packages/ImpastoHost/Package.swift").is_file());
        assert!(out_dir.join("packages/ImpastoHost/include").exists());
        assert!(out_dir.join("packages/ImpastoHost/host").exists());
        assert!(!out_dir.join("packages/StalePlugin").exists());

        let wrapper_manifest =
            fs::read_to_string(out_dir.join("packages/ImpastoMyPlugin/Package.swift"))?;
        assert!(
            wrapper_manifest.contains(".package(name: \"ImpastoHost\", path: \"../ImpastoHost\")")
        );
        assert!(!wrapper_manifest.contains("IMPASTO_ROOT"));
        assert!(!wrapper_manifest.contains("deletingLastPathComponent"));
        assert!(wrapper_manifest.contains("resources: [.process(\"Resources\")]"));
        assert!(out_dir.join("packages/ImpastoMyPlugin/Sources").exists());

        let generated_pkg = fs::read_to_string(summary.package_dir.join("Package.swift"))?;
        assert!(generated_pkg.contains("../packages/ImpastoHost"));
        assert!(generated_pkg.contains("../packages/ImpastoMyPlugin"));
        Ok(())
    }

    #[test]
    fn xcframework_registrant_preserves_prepare_swift_features_and_background_modes() -> Result<()>
    {
        let dir = tempfile::tempdir()?;
        let root = dir.path();

        let xcfw = root.join("ImpastoHost.xcframework");
        fs::create_dir_all(&xcfw)?;

        let plugin_dir = root.join("plugins/geo/ios");
        fs::create_dir_all(plugin_dir.join("Sources/ImpastoGeo"))?;
        fs::write(
            plugin_dir.join("Package.swift"),
            "// ImpastoHost\nlet host = \"../ImpastoHost\"\n",
        )?;

        let plugin = NativeProject {
            path: plugin_dir,
            package: "ImpastoGeo".to_owned(),
            gradle_module: String::new(),
            module: "ImpastoGeo".to_owned(),
            plugin_class: Some("GeoPlugin".to_owned()),
            prepare: Some("bootstrap".to_owned()),
            background_modes: BTreeSet::from(["location".to_owned()]),
            features: Some(BTreeSet::from(["background".to_owned()])),
            swift_features: vec![SwiftFeature {
                product: "ImpastoGeoBackground".to_owned(),
                module: "ImpastoGeoBackground".to_owned(),
                registrar: "BackgroundRegistrar".to_owned(),
            }],
        };

        let out_dir = root.join("out");
        let summary = generate_plugins_package(
            DarwinPlatform::Ios,
            &[plugin],
            &out_dir,
            &PluginsPackageOptions {
                host_mode: SwiftHostMode::BinaryXcframework {
                    xcframework_path: xcfw,
                },
                linker_flags: vec![
                    "-framework".to_owned(),
                    "Metal".to_owned(),
                    "-lc++".to_owned(),
                ],
                copy_plugin_sources: true,
                package_at_root: true,
                framework_root: None,
            },
        )?;

        assert_eq!(
            summary.background_modes,
            BTreeSet::from(["location".to_owned()])
        );
        let host_pkg = fs::read_to_string(out_dir.join("packages/ImpastoHost/Package.swift"))?;
        assert!(
            host_pkg.contains(
                ".binaryTarget(name: \"ImpastoHost\", path: \"ImpastoHost.xcframework\")"
            )
        );

        let root_pkg = fs::read_to_string(out_dir.join("Package.swift"))?;
        assert!(
            root_pkg.contains(".product(name: \"ImpastoGeoBackground\", package: \"ImpastoGeo\")")
        );
        assert!(root_pkg.contains(".linkedFramework(\"Metal\")"));
        assert!(root_pkg.contains(".linkedLibrary(\"c++\")"));

        let registrant = fs::read_to_string(
            out_dir.join("Sources/ImpastoGeneratedPlugins/GeneratedPluginRegistrant.swift"),
        )?;
        assert!(registrant.contains("ImpastoGeo.GeoPlugin.bootstrap()"));
        assert!(registrant.contains("ImpastoRustPlugins.install()"));
        assert!(registrant.contains("import ImpastoGeoBackground"));
        assert!(registrant.contains(
            "ImpastoGeo.GeoPlugin.register(with: runtime, enabled: [\"background\"], registrars: [ImpastoGeoBackground.BackgroundRegistrar.self])"
        ));
        Ok(())
    }
}
