//! Validation of generated plugin Cargo dependency graphs.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{Context, Result, bail};
use serde::Deserialize;

use super::Resolved;

#[derive(Deserialize)]
struct CargoGraph {
    packages: Vec<CargoPackage>,
    resolve: CargoResolve,
}

#[derive(Deserialize)]
struct CargoPackage {
    id: String,
    name: String,
    manifest_path: PathBuf,
    source: Option<String>,
}

#[derive(Deserialize)]
struct CargoResolve {
    nodes: Vec<CargoNode>,
}

#[derive(Deserialize)]
struct CargoNode {
    id: String,
    dependencies: Vec<String>,
}

pub(super) fn local_dependencies(
    workspace: &Path,
    validation: &Path,
    framework: &Path,
    input: &Resolved,
    target: &str,
) -> Result<Vec<PathBuf>> {
    let targets: &[&str] = match target {
        "macos" => &["aarch64-apple-darwin", "x86_64-apple-darwin"],
        "ios" => &[
            "aarch64-apple-ios",
            "aarch64-apple-ios-sim",
            "x86_64-apple-ios",
        ],
        "android" => &["aarch64-linux-android", "x86_64-linux-android"],
        "ohos" => &["aarch64-unknown-linux-ohos"],
        _ => bail!("Unknown Cargo target {target}"),
    };
    let mut roots = BTreeSet::new();
    for triple in targets {
        let plugin_graph = cargo_graph(validation, triple)?;
        validate_cargo_graph(&plugin_graph, framework, input, triple)?;
        // Resolve the generated build's full lockfile and watch roots as well.
        let graph = cargo_graph(workspace, triple)?;
        roots.extend(
            graph
                .packages
                .into_iter()
                .filter(|package| package.source.is_none())
                .filter_map(|package| package.manifest_path.parent().map(Path::to_owned))
                .filter(|path| !path.starts_with(workspace)),
        );
    }
    Ok(roots.into_iter().collect())
}

fn cargo_graph(workspace: &Path, triple: &str) -> Result<CargoGraph> {
    let mut command = Command::new("cargo");
    command.current_dir(workspace).args([
        "metadata",
        "--format-version",
        "1",
        "--filter-platform",
        triple,
    ]);
    crate::project::toolchain::apply_offline_flag(&mut command);
    let output = command
        .output()
        .context("Resolve the plugin Cargo dependency graph")?;
    if !output.status.success() {
        bail!(
            "Could not read {triple} plugin dependencies: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    }
    Ok(serde_json::from_slice(&output.stdout)?)
}

const ALLOWED_FRAMEWORK_CRATES: &[(&str, &str)] = &[
    ("impasto", "impasto"),
    ("impasto-macros", "impasto-macros"),
    ("impasto-engine", "engine"),
    ("impasto-embedder", "embedder"),
    ("impasto-javascript", "javascript"),
];
const DIRECT_FORBIDDEN_FRAMEWORK_CRATES: &[&str] = &[
    "impasto-engine",
    "impasto-embedder",
    "impasto-javascript",
    "impasto-cli",
    "impasto-dev-host",
];
const FORBIDDEN_INTERNAL_PREFIXES: &[&str] = &[
    "rquickjs",
    "quickjs-jit",
    "skia",
    "embedder-",
    "impasto-embedder-",
];
const FORBIDDEN_INTERNAL_CRATES: &[&str] = &[
    "impasto-raster",
    "impasto-bundler",
    "impasto-testing",
    "impasto-cli",
    "impasto-dev-host",
    "impasto-javascript",
    "impasto-shader",
    "impasto-dev-protocol",
    "impasto-devtools-protocol",
    "impasto-devtools-symbols",
];

fn check_forbidden_dependency(
    owner: &str,
    dependency: &CargoPackage,
    framework_crates: &Path,
    direct: bool,
) -> Result<()> {
    let name = dependency.name.as_str();
    let manifest = dependency.manifest_path.canonicalize()?;
    if direct && DIRECT_FORBIDDEN_FRAMEWORK_CRATES.contains(&name) {
        bail!(
            "{owner} cannot depend directly on private crate {name} ({})",
            manifest.display()
        );
    }
    if (manifest.starts_with(framework_crates)
        && !ALLOWED_FRAMEWORK_CRATES
            .iter()
            .any(|(allowed, _)| *allowed == name))
        || FORBIDDEN_INTERNAL_CRATES.contains(&name)
        || FORBIDDEN_INTERNAL_PREFIXES
            .iter()
            .any(|prefix| name.starts_with(prefix))
    {
        bail!(
            "{owner} cannot depend on private crate {name} ({})",
            manifest.display()
        );
    }
    Ok(())
}

fn validate_cargo_graph(
    graph: &CargoGraph,
    framework: &Path,
    input: &Resolved,
    triple: &str,
) -> Result<()> {
    let framework_crates = framework.join("crates").canonicalize()?;
    for &(name, dir) in ALLOWED_FRAMEWORK_CRATES {
        let expected = framework_crates
            .join(dir)
            .join("Cargo.toml")
            .canonicalize()?;
        for package in graph.packages.iter().filter(|package| package.name == name) {
            if package.source.is_some() || package.manifest_path.canonicalize()? != expected {
                bail!(
                    "Plugins must link to the toolchain's copy of {name}: {}",
                    package.manifest_path.display()
                );
            }
        }
    }

    let packages = graph
        .packages
        .iter()
        .map(|pkg| (pkg.id.as_str(), pkg))
        .collect::<BTreeMap<_, _>>();
    let edges = graph
        .resolve
        .nodes
        .iter()
        .map(|node| (node.id.as_str(), &node.dependencies))
        .collect::<BTreeMap<_, _>>();
    for (root, owner) in &input.crates {
        let manifest = root.join("Cargo.toml").canonicalize()?;
        let package = graph
            .packages
            .iter()
            .find(|pkg| pkg.manifest_path == manifest)
            .with_context(|| format!("Cargo did not resolve {owner} ({triple})"))?;
        let allowed = &input.allowed[owner];
        let direct_deps: BTreeSet<&str> = edges[package.id.as_str()]
            .iter()
            .map(String::as_str)
            .collect();
        let mut seen = BTreeSet::new();
        let mut pending = edges[package.id.as_str()]
            .iter()
            .map(String::as_str)
            .collect::<Vec<_>>();
        while let Some(id) = pending.pop() {
            if !seen.insert(id) {
                continue;
            }
            let dependency = packages[id];
            check_forbidden_dependency(
                owner,
                dependency,
                &framework_crates,
                direct_deps.contains(id),
            )?;
            if let Some(root) = input.installed.get(&dependency.name) {
                if dependency.source.is_some()
                    || dependency.manifest_path.canonicalize()?
                        != root.join("Cargo.toml").canonicalize()?
                {
                    bail!(
                        "The Rust dependency {} of {owner} must come from the directory resolved for its package: {}",
                        dependency.name,
                        root.display()
                    );
                }
                if !allowed.contains(&dependency.name) {
                    bail!(
                        "The Rust dependency {} of {owner} requires a corresponding entry in package.json dependencies ({triple})",
                        dependency.name
                    );
                }
                if !input.allowed.contains_key(&dependency.name) {
                    bail!(
                        "The Rust dependency {} of {owner} does not enable platform {triple}",
                        dependency.name
                    );
                }
            } else if dependency.source.is_none()
                && package_is_native_plugin(&dependency.manifest_path)
            {
                bail!(
                    "The Rust dependency {} of {owner} has no corresponding package ({triple})",
                    dependency.name
                );
            }
            if let Some(children) = edges.get(id) {
                pending.extend(children.iter().map(String::as_str));
            }
        }
    }
    Ok(())
}

fn package_is_native_plugin(manifest: &Path) -> bool {
    manifest
        .parent()
        .and_then(Path::parent)
        .is_some_and(|root| root.join("plugin.toml").is_file())
}
