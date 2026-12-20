//! Staging generated platform views, descriptors, and Cargo workspace for a plan.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::Path;

use anyhow::{Context, Result};

use super::ConfigurationPlan;
use super::build::selection_to_platform_inputs;
use super::io::write_json_atomic;
use crate::plugins::descriptors::DescriptorSnapshot;
use crate::plugins::graph::ResolvedGraph;
use crate::plugins::{generated, path_literal};
use crate::project::app::App;
use crate::project::sdk::ResolvedSdk;

pub(super) fn stage_plan_contents(
    app: &App,
    sdk: &ResolvedSdk,
    graph: &ResolvedGraph,
    descriptors: &DescriptorSnapshot,
    plan: &ConfigurationPlan,
    staging_dir: &Path,
    final_dir: &Path,
) -> Result<()> {
    write_json_atomic(&staging_dir.join("plan.json"), plan)?;
    write_json_atomic(&staging_dir.join("graph.json"), graph)?;
    write_json_atomic(&staging_dir.join("descriptors.json"), descriptors)?;

    let legacy_modules = plan
        .selection
        .retained_modules
        .iter()
        .map(|module| module.to_descriptor())
        .collect::<Vec<_>>();
    generated::write_exports_json(&staging_dir.join("config-exports.json"), &legacy_modules)?;

    if let Some(android_view) = &plan.android_view {
        write_json_atomic(&staging_dir.join("android-view.json"), android_view)?;
        let inputs = selection_to_platform_inputs(app, graph, &plan.selection);
        let prefix = &plan.configuration_digest[..8];
        let perm_name = crate::project::sync::android_permissions_module_name(prefix);
        let perm_ns = crate::project::sync::android_permissions_namespace(prefix);
        crate::project::sync::write_android_into_with_permissions(
            app,
            &sdk.framework,
            &inputs,
            &staging_dir.join("android"),
            &perm_name,
            &perm_ns,
            false,
        )?;
    }

    if let Some(darwin_view) = &plan.darwin_view {
        write_json_atomic(&staging_dir.join("darwin-view.json"), darwin_view)?;
        let inputs = selection_to_platform_inputs(app, graph, &plan.selection);
        crate::project::sync::write_darwin_into(
            app,
            plan.platform.as_str(),
            &sdk.framework,
            &inputs,
            &staging_dir.join("darwin").join(plan.platform.as_str()),
        )?;
    }

    stage_cargo_workspace(sdk, graph, plan, staging_dir, final_dir)
}

fn stage_cargo_workspace(
    sdk: &ResolvedSdk,
    graph: &ResolvedGraph,
    plan: &ConfigurationPlan,
    staging_dir: &Path,
    final_dir: &Path,
) -> Result<()> {
    use std::fmt::Write as _;

    let target = plan.platform.as_str();
    let workspace = staging_dir.join("cargo");
    let final_workspace = final_dir.join("cargo");
    let registry_dir_name = format!("registry-{target}");
    let entry_dir_name = format!("entry-{target}");
    let registry = workspace.join(&registry_dir_name);
    let relative_registry = Path::new("..").join(&registry_dir_name);
    let entry = workspace.join(&entry_dir_name);
    fs::create_dir_all(registry.join("src"))?;
    fs::create_dir_all(entry.join("src"))?;

    let retained_set = plan
        .selection
        .retained_crates
        .iter()
        .map(String::as_str)
        .collect::<BTreeSet<_>>();
    let mut crates = Vec::new();
    let mut rust_features = BTreeMap::<String, BTreeSet<String>>::new();
    for pkg_id in &graph.registration_order {
        let Some(pkg) = graph.packages.get(pkg_id) else {
            continue;
        };
        let Some(spec) = &pkg.rust_crate else {
            continue;
        };
        if !retained_set.contains(spec.name.as_str()) {
            continue;
        }
        crates.push((spec.path.clone(), spec.name.clone()));
        if !spec.features.is_empty() {
            rust_features.insert(spec.name.clone(), spec.features.clone());
        }
    }

    let registry_name = format!("impasto-registry-{target}");
    let package_name = format!("impasto-app-{target}");
    let sdk_version = impasto::VERSION;
    let mut package_toml = format!(
        "[package]\nname = \"{registry_name}\"\nversion = \"0.0.0\"\nedition = \"2024\"\n\n[dependencies]\nimpasto = {{ version = {sdk_version:?}, registry = \"impasto\" }}\n"
    );
    let mut sources =
        BTreeMap::from([("impasto".to_owned(), sdk.framework.join("crates/impasto"))]);
    for (index, (path, name)) in crates.iter().enumerate() {
        sources.insert(name.clone(), path.clone());
        let alias = format!("plugin_{index}");
        let features = rust_features
            .get(name)
            .map_or_else(String::new, |features| {
                let values = features.iter().cloned().map(toml::Value::String).collect();
                format!(", features = {}", toml::Value::Array(values))
            });
        writeln!(
            package_toml,
            "{alias} = {{ package = {name:?}, path = {}{features} }}",
            path_literal(path)?
        )?;
    }

    crate::plugins::write(&registry.join("Cargo.toml"), &package_toml)?;
    generated::write_runtime_registry(&registry, &crates, None)?;
    let legacy_modules = plan
        .selection
        .retained_modules
        .iter()
        .map(|module| module.to_descriptor())
        .collect::<Vec<_>>();
    generated::write_runtime_exports(&registry, &legacy_modules)?;
    generated::write_entry(
        &entry,
        &relative_registry,
        &sdk.framework,
        target,
        &registry_name,
        &package_name,
    )?;

    let (patches, _) =
        crate::plugins::local_registry::configure_workspace(&workspace, &sources, &sdk.framework)?;
    let framework_lock = sdk.framework.join("Cargo.lock");
    if framework_lock.is_file() {
        fs::copy(&framework_lock, workspace.join("Cargo.lock"))?;
    }
    let framework_manifest = sdk.framework.join("Cargo.toml");
    let profiles = fs::read_to_string(&framework_manifest)
        .ok()
        .and_then(|text| toml::from_str::<toml::Value>(&text).ok())
        .and_then(|manifest| {
            manifest
                .get("profile")
                .and_then(|profile| toml::to_string(&BTreeMap::from([("profile", profile)])).ok())
        })
        .unwrap_or_default();
    crate::plugins::write(
        &workspace.join("Cargo.toml"),
        &format!(
            "[workspace]\nresolver = \"3\"\nmembers = [{registry_dir_name:?}, {entry_dir_name:?}]\n{profiles}\n{patches}"
        ),
    )?;
    resolve_plan_cargo_lock(&workspace)?;
    // Repoint the local registry index URL to the published plan directory after
    // resolving Cargo.lock inside the temporary staging directory.
    crate::plugins::local_registry::write_registry_config(
        &workspace,
        &final_workspace.join("index"),
    )?;
    Ok(())
}

fn resolve_plan_cargo_lock(workspace: &Path) -> Result<()> {
    let mut command = std::process::Command::new("cargo");
    command
        .current_dir(workspace)
        .args(["metadata", "--format-version", "1"]);
    crate::project::toolchain::apply_offline_flag(&mut command);
    let output = command
        .output()
        .context("Run cargo metadata to resolve plan Cargo.lock")?;
    if !output.status.success() {
        anyhow::bail!(
            "Failed to resolve plan Cargo.lock: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    }
    Ok(())
}
