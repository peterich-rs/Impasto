//! Pure, zero-IO native closure and export selector.
#![allow(dead_code, reason = "staged for subsequent toolchain PRs")]

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;

use anyhow::{Result, bail};
use serde::{Deserialize, Serialize};

use super::AndroidPermissionAttributes;
use super::descriptors::{BuildDescriptor, DescriptorSnapshot};
use super::graph::{
    AndroidProjectSpec, DarwinProjectSpec, PackageId, PlatformProjectRef, ResolvedGraph,
};

/// Mode-tagged selection input making missing release usage unrepresentable.
#[derive(Clone, Copy, Debug)]
pub(crate) enum SelectionInput<'a> {
    Debug,
    Release(&'a NativeUsage),
}

/// Build mode recorded on a `SelectionResult`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum SelectionMode {
    Debug,
    Release,
}

/// Audit reason explaining why a package or Android permission was retained.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub(crate) enum RetentionReason {
    DebugFullClosure,
    DirectNativeImport { specifier: String },
    OpaqueImport { specifier: String },
    TransitiveDependency { from: PackageId },
    UndescribedRustCrate,
    AppLocalRust,
    AppExplicitPermission,
    PluginPermissionRule { owner: PackageId, method: String },
}

/// Serialized subset of `javascript::bundler::Bundle` native import usage.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct NativeUsage {
    pub native_use: BTreeMap<String, Option<BTreeSet<String>>>,
    pub entry_native_use: BTreeMap<String, Option<BTreeSet<String>>>,
    pub chunk_native_use: BTreeMap<String, BTreeMap<String, Option<BTreeSet<String>>>>,
}

impl NativeUsage {
    /// Extract native usage metadata from a linked `javascript::bundler::Bundle`.
    pub(crate) fn from_bundle(bundle: &javascript::bundler::Bundle) -> Self {
        Self {
            native_use: bundle.native_use.clone(),
            entry_native_use: bundle.entry_native_use.clone(),
            chunk_native_use: bundle
                .chunks
                .iter()
                .map(|(name, chunk)| (name.clone(), chunk.native_use.clone()))
                .collect(),
        }
    }
}

/// Narrowed export allowlist for a module with `selectable_exports = true`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ExportFilterEntry {
    pub specifier: String,
    pub retained_exports: BTreeSet<String>,
}

/// Complete, deterministic result of selecting native inputs for one build.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct SelectionResult {
    pub mode: SelectionMode,
    pub retained_packages: Vec<(PackageId, Vec<RetentionReason>)>,
    pub retained_crates: Vec<String>,
    pub retained_android_projects: Vec<AndroidProjectSpec>,
    pub retained_darwin_projects: Vec<DarwinProjectSpec>,
    pub retained_modules: Vec<BuildDescriptor>,
    pub selectable_export_filters: Vec<ExportFilterEntry>,
    pub android_permissions: BTreeMap<String, Vec<RetentionReason>>,
    pub android_permission_attributes: BTreeMap<String, AndroidPermissionAttributes>,
    pub usage_description_keys: BTreeSet<String>,
    pub required_entitlements: BTreeSet<String>,
}

/// Select the minimal native closure, modules, export filters, and permissions
/// for a resolved graph and descriptor snapshot without performing any I/O.
pub(crate) fn select(
    graph: &ResolvedGraph,
    descriptors: &DescriptorSnapshot,
    app_permissions: &[String],
    input: SelectionInput<'_>,
) -> Result<SelectionResult> {
    let mut package_reasons = BTreeMap::<PackageId, BTreeSet<RetentionReason>>::new();
    let mut transitive_deps = BTreeSet::<PackageId>::new();

    let mode = match input {
        SelectionInput::Debug => {
            for pkg_id in &graph.registration_order {
                package_reasons
                    .entry(pkg_id.clone())
                    .or_default()
                    .insert(RetentionReason::DebugFullClosure);
            }
            SelectionMode::Debug
        }
        SelectionInput::Release(usage) => {
            let described = descriptors
                .modules
                .iter()
                .map(|module| &module.package_id)
                .collect::<BTreeSet<_>>();

            for module in &descriptors.modules {
                if let Some(used) = usage.native_use.get(&module.specifier) {
                    let reason = if used.is_none() {
                        RetentionReason::OpaqueImport {
                            specifier: module.specifier.clone(),
                        }
                    } else {
                        RetentionReason::DirectNativeImport {
                            specifier: module.specifier.clone(),
                        }
                    };
                    package_reasons
                        .entry(module.package_id.clone())
                        .or_default()
                        .insert(reason);
                }
            }

            for pkg_id in &graph.registration_order {
                let Some(pkg) = graph.packages.get(pkg_id) else {
                    continue;
                };
                if pkg.is_app_local {
                    package_reasons
                        .entry(pkg_id.clone())
                        .or_default()
                        .insert(RetentionReason::AppLocalRust);
                } else if pkg.rust_crate.is_some() && !described.contains(pkg_id) {
                    package_reasons
                        .entry(pkg_id.clone())
                        .or_default()
                        .insert(RetentionReason::UndescribedRustCrate);
                }
            }

            let crate_to_pkg = graph
                .packages
                .iter()
                .filter_map(|(pkg_id, pkg)| {
                    pkg.rust_crate
                        .as_ref()
                        .map(|spec| (spec.name.as_str(), pkg_id))
                })
                .collect::<BTreeMap<_, _>>();

            let mut pending = package_reasons.keys().cloned().collect::<Vec<_>>();
            while let Some(owner) = pending.pop() {
                let pkg_deps = graph
                    .package_dependencies
                    .get(&owner)
                    .into_iter()
                    .flatten()
                    .filter(|dep| {
                        graph
                            .packages
                            .get(*dep)
                            .is_some_and(|pkg| pkg.enabled_for_target)
                    })
                    .cloned();
                let crate_deps = graph
                    .packages
                    .get(&owner)
                    .and_then(|pkg| pkg.rust_crate.as_ref())
                    .and_then(|spec| graph.native_dependencies.get(&spec.name))
                    .into_iter()
                    .flatten()
                    .filter_map(|name| crate_to_pkg.get(name.as_str()).map(|id| (*id).clone()));

                for dep in pkg_deps.chain(crate_deps) {
                    transitive_deps.insert(dep.clone());
                    let is_new = !package_reasons.contains_key(&dep);
                    package_reasons.entry(dep.clone()).or_default().insert(
                        RetentionReason::TransitiveDependency {
                            from: owner.clone(),
                        },
                    );
                    if is_new {
                        pending.push(dep);
                    }
                }
            }
            SelectionMode::Release
        }
    };

    let retained_set = package_reasons.keys().cloned().collect::<BTreeSet<_>>();
    let mut retained_packages = Vec::new();
    let mut retained_crates = Vec::new();
    let mut retained_android_projects = Vec::new();
    let mut retained_darwin_projects = Vec::new();
    let mut usage_description_keys = BTreeSet::new();
    let mut required_entitlements = BTreeSet::new();

    for pkg_id in &graph.registration_order {
        let Some(reasons) = package_reasons.get(pkg_id) else {
            continue;
        };
        retained_packages.push((pkg_id.clone(), reasons.iter().cloned().collect()));
        if let Some(pkg) = graph.packages.get(pkg_id) {
            if let Some(spec) = &pkg.rust_crate {
                retained_crates.push(spec.name.clone());
            }
            usage_description_keys.extend(pkg.usage_description_keys.iter().cloned());
            required_entitlements.extend(pkg.required_entitlements.iter().cloned());
        }
        if let Some(project) = graph.platform_projects.get(pkg_id) {
            match project {
                PlatformProjectRef::Android(spec) => retained_android_projects.push(spec.clone()),
                PlatformProjectRef::Darwin(spec) => retained_darwin_projects.push(spec.clone()),
                PlatformProjectRef::Ohos(_) => {}
            }
        }
    }

    let mut android_permissions = BTreeMap::<String, BTreeSet<RetentionReason>>::new();
    for permission in app_permissions {
        android_permissions
            .entry(permission.clone())
            .or_default()
            .insert(RetentionReason::AppExplicitPermission);
    }

    for (owner, rules) in &descriptors.resolved_permission_rules {
        if !retained_set.contains(owner) {
            continue;
        }
        for (permission, methods) in rules {
            match input {
                SelectionInput::Debug => {
                    if methods.is_empty() {
                        android_permissions
                            .entry(permission.clone())
                            .or_default()
                            .insert(RetentionReason::PluginPermissionRule {
                                owner: owner.clone(),
                                method: "*".to_owned(),
                            });
                    } else {
                        for method in methods {
                            android_permissions
                                .entry(permission.clone())
                                .or_default()
                                .insert(RetentionReason::PluginPermissionRule {
                                    owner: owner.clone(),
                                    method: format!("{}#{}", method.specifier, method.export),
                                });
                        }
                    }
                }
                SelectionInput::Release(usage) => {
                    if transitive_deps.contains(owner) {
                        android_permissions
                            .entry(permission.clone())
                            .or_default()
                            .insert(RetentionReason::PluginPermissionRule {
                                owner: owner.clone(),
                                method: "transitive".to_owned(),
                            });
                        continue;
                    }
                    if methods.is_empty() {
                        android_permissions
                            .entry(permission.clone())
                            .or_default()
                            .insert(RetentionReason::PluginPermissionRule {
                                owner: owner.clone(),
                                method: "*".to_owned(),
                            });
                        continue;
                    }
                    for method in methods {
                        let Some(used) = usage.native_use.get(&method.specifier) else {
                            continue;
                        };
                        match used {
                            None => {
                                android_permissions
                                    .entry(permission.clone())
                                    .or_default()
                                    .insert(RetentionReason::PluginPermissionRule {
                                        owner: owner.clone(),
                                        method: format!("{}#*", method.specifier),
                                    });
                            }
                            Some(names) => {
                                let matches = names.contains("default")
                                    || names.contains(&method.export)
                                    || method
                                        .object_export
                                        .as_ref()
                                        .is_some_and(|obj| names.contains(obj));
                                if matches {
                                    android_permissions
                                        .entry(permission.clone())
                                        .or_default()
                                        .insert(RetentionReason::PluginPermissionRule {
                                            owner: owner.clone(),
                                            method: format!(
                                                "{}#{}",
                                                method.specifier, method.export
                                            ),
                                        });
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    let android_permission_attributes =
        resolve_permission_attributes(graph, &retained_set, &android_permissions)?;

    let mut retained_modules = Vec::new();
    let mut selectable_export_filters = Vec::new();
    for module in &descriptors.modules {
        if !retained_set.contains(&module.package_id) {
            continue;
        }
        let mut selected = module.clone();
        if let SelectionInput::Release(usage) = input
            && selected.selectable_exports
            && let Some(Some(names)) = usage.native_use.get(&selected.specifier)
            && !names.is_empty()
            && names.len() < selected.exports.len()
        {
            selectable_export_filters.push(ExportFilterEntry {
                specifier: selected.specifier.clone(),
                retained_exports: names.clone(),
            });
            selected.exports.retain(|name| names.contains(name));
            selected.export_abi.retain(|name, _| names.contains(name));
            selected.typescript.clear();
        }
        retained_modules.push(selected);
    }

    Ok(SelectionResult {
        mode,
        retained_packages,
        retained_crates,
        retained_android_projects,
        retained_darwin_projects,
        retained_modules,
        selectable_export_filters,
        android_permissions: android_permissions
            .into_iter()
            .map(|(perm, reasons)| (perm, reasons.into_iter().collect()))
            .collect(),
        android_permission_attributes,
        usage_description_keys,
        required_entitlements,
    })
}

fn resolve_permission_attributes(
    graph: &ResolvedGraph,
    retained: &BTreeSet<PackageId>,
    permissions: &BTreeMap<String, BTreeSet<RetentionReason>>,
) -> Result<BTreeMap<String, AndroidPermissionAttributes>> {
    use std::collections::btree_map::Entry;

    let mut attributes = BTreeMap::new();
    for pkg_id in retained {
        let Some(pkg) = graph.packages.get(pkg_id) else {
            continue;
        };
        for (permission, rule) in &pkg.permission_attribute_rules {
            if !permissions.contains_key(permission) {
                continue;
            }
            match attributes.entry(permission.clone()) {
                Entry::Vacant(entry) => {
                    entry.insert(rule.clone());
                }
                Entry::Occupied(entry) if entry.get() != rule => {
                    bail!("Conflicting declarations for Android permission {permission}");
                }
                Entry::Occupied(_) => {}
            }
        }
    }
    Ok(attributes)
}

/// Format narrowed export filters into the `IMPASTO_NATIVE_EXPORTS` env format.
pub(crate) fn format_native_exports_env(filters: &[ExportFilterEntry]) -> String {
    let mut out = String::new();
    for entry in filters {
        for name in &entry.retained_exports {
            let _ = writeln!(out, "{}\t{name}", entry.specifier);
        }
    }
    out
}

/// Format a human-readable explanation of why packages and permissions were retained.
pub(crate) fn explain_selection(selection: &SelectionResult) -> String {
    let mut out = String::new();
    let mode = match selection.mode {
        SelectionMode::Debug => "debug",
        SelectionMode::Release => "release",
    };
    let _ = writeln!(out, "mode: {mode}");
    let _ = writeln!(
        out,
        "retained packages ({}):",
        selection.retained_packages.len()
    );
    for (pkg_id, reasons) in &selection.retained_packages {
        let labels = reasons
            .iter()
            .map(format_reason)
            .collect::<Vec<_>>()
            .join(", ");
        let _ = writeln!(out, "  - {pkg_id}: {labels}");
    }
    if !selection.selectable_export_filters.is_empty() {
        let _ = writeln!(out, "export filters:");
        for filter in &selection.selectable_export_filters {
            let names = filter
                .retained_exports
                .iter()
                .map(String::as_str)
                .collect::<Vec<_>>()
                .join(", ");
            let _ = writeln!(out, "  - {}: [{names}]", filter.specifier);
        }
    }
    if !selection.android_permissions.is_empty() {
        let _ = writeln!(out, "android permissions:");
        for (perm, reasons) in &selection.android_permissions {
            let labels = reasons
                .iter()
                .map(format_reason)
                .collect::<Vec<_>>()
                .join(", ");
            let _ = writeln!(out, "  - {perm}: {labels}");
        }
    }
    out
}

fn format_reason(reason: &RetentionReason) -> String {
    match reason {
        RetentionReason::DebugFullClosure => "debug full closure".to_owned(),
        RetentionReason::DirectNativeImport { specifier } => format!("import {specifier}"),
        RetentionReason::OpaqueImport { specifier } => format!("opaque import {specifier}"),
        RetentionReason::TransitiveDependency { from } => format!("dependency of {from}"),
        RetentionReason::UndescribedRustCrate => "undescribed Rust crate".to_owned(),
        RetentionReason::AppLocalRust => "app-local Rust crate".to_owned(),
        RetentionReason::AppExplicitPermission => "app.toml android.permissions".to_owned(),
        RetentionReason::PluginPermissionRule { owner, method } => {
            format!("permission rule {owner} ({method})")
        }
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::*;
    use crate::plugins::PermissionMethod;
    use crate::plugins::descriptors::build_descriptor_snapshot;
    use crate::plugins::graph::{ResolvedPackage, RustCrateSpec, TargetPlatform};

    fn android_project(name: &str) -> PlatformProjectRef {
        let gradle = name.replace('-', "_");
        PlatformProjectRef::Android(AndroidProjectSpec {
            path: PathBuf::from(format!("/fake/{name}/android")),
            package: format!("dev.impasto.{gradle}"),
            gradle_module: gradle,
            module: name.to_owned(),
            plugin_class: Some("Plugin".to_owned()),
        })
    }

    fn plugin_package(
        id: &str,
        crate_name: &str,
        has_android: bool,
        permission_rules: BTreeMap<String, Vec<PermissionMethod>>,
        permission_attribute_rules: BTreeMap<String, AndroidPermissionAttributes>,
    ) -> ResolvedPackage {
        ResolvedPackage {
            id: PackageId(id.to_owned()),
            root: PathBuf::from(format!("/fake/{crate_name}")),
            enabled_for_target: true,
            is_app_local: false,
            rust_crate: Some(RustCrateSpec {
                path: PathBuf::from(format!("/fake/{crate_name}/rust")),
                name: crate_name.to_owned(),
                features: BTreeSet::new(),
            }),
            platform_project: has_android.then(|| android_project(crate_name)),
            features: BTreeSet::new(),
            usage_description_keys: BTreeSet::new(),
            required_entitlements: BTreeSet::new(),
            permission_rules,
            permission_attribute_rules,
            js_entries: BTreeMap::new(),
            disabled_entries: BTreeSet::new(),
        }
    }

    fn descriptor(
        pkg: &str,
        crate_name: &str,
        name: &str,
        specifier: &str,
        exports: &[&str],
        selectable_exports: bool,
    ) -> BuildDescriptor {
        BuildDescriptor {
            abi_version: impasto::PLUGIN_ABI_VERSION,
            name: name.to_owned(),
            specifier: specifier.to_owned(),
            package_id: PackageId(pkg.to_owned()),
            crate_name: crate_name.to_owned(),
            typescript: format!("export declare const {name}: object;"),
            exports: exports.iter().map(|s| (*s).to_owned()).collect(),
            export_abi: exports
                .iter()
                .map(|s| ((*s).to_owned(), format!("abi-{s}")))
                .collect(),
            selectable_exports,
        }
    }

    fn make_graph(
        pkgs: Vec<ResolvedPackage>,
        package_dependencies: BTreeMap<PackageId, BTreeSet<PackageId>>,
        native_dependencies: BTreeMap<String, BTreeSet<String>>,
    ) -> Result<ResolvedGraph> {
        let mut packages = BTreeMap::new();
        let mut platform_projects = BTreeMap::new();
        let mut registration_order = Vec::new();
        for pkg in pkgs {
            registration_order.push(pkg.id.clone());
            if let Some(proj) = &pkg.platform_project {
                platform_projects.insert(pkg.id.clone(), proj.clone());
            }
            packages.insert(pkg.id.clone(), pkg);
        }
        let mut graph = ResolvedGraph {
            schema_version: 1,
            graph_digest: String::new(),
            target: TargetPlatform::Android,
            sdk_fingerprint: "sdk-v1".to_owned(),
            packages,
            package_dependencies,
            native_dependencies,
            platform_projects,
            registration_order,
            js_entries: BTreeMap::new(),
            disabled_entries: BTreeSet::new(),
            watch_roots: Vec::new(),
        };
        graph.refresh_digest()?;
        Ok(graph)
    }

    fn media_fixture() -> Result<(ResolvedGraph, DescriptorSnapshot)> {
        let graph = make_graph(
            vec![
                plugin_package(
                    "@impasto/audio",
                    "impasto-audio",
                    true,
                    BTreeMap::new(),
                    BTreeMap::new(),
                ),
                plugin_package(
                    "@impasto/video",
                    "impasto-video",
                    true,
                    BTreeMap::new(),
                    BTreeMap::new(),
                ),
                plugin_package(
                    "@impasto/webview",
                    "impasto-webview",
                    true,
                    BTreeMap::new(),
                    BTreeMap::new(),
                ),
            ],
            BTreeMap::new(),
            BTreeMap::new(),
        )?;
        let snapshot = build_descriptor_snapshot(
            &graph,
            vec![
                descriptor(
                    "@impasto/audio",
                    "impasto-audio",
                    "Audio",
                    "@impasto/audio/native",
                    &["play", "pause", "record"],
                    true,
                ),
                descriptor(
                    "@impasto/video",
                    "impasto-video",
                    "Video",
                    "@impasto/video/native",
                    &["openVideo"],
                    false,
                ),
                descriptor(
                    "@impasto/webview",
                    "impasto-webview",
                    "WebView",
                    "@impasto/webview/native",
                    &["loadUrl"],
                    false,
                ),
            ],
            "inputs-v1".to_owned(),
            Vec::new(),
        )?;
        Ok((graph, snapshot))
    }

    #[test]
    fn debug_keeps_full_declared_closure() -> Result<()> {
        let (graph, snapshot) = media_fixture()?;
        let selection = select(&graph, &snapshot, &[], SelectionInput::Debug)?;
        assert_eq!(selection.mode, SelectionMode::Debug);
        assert_eq!(
            selection.retained_crates,
            vec!["impasto-audio", "impasto-video", "impasto-webview"]
        );
        assert_eq!(selection.retained_android_projects.len(), 3);
        assert!(selection.selectable_export_filters.is_empty());
        assert!(
            selection
                .retained_packages
                .iter()
                .all(|(_, reasons)| reasons == &[RetentionReason::DebugFullClosure])
        );
        Ok(())
    }

    #[test]
    fn release_empty_usage_prunes_unused_plugins_keeps_local_undescribed_and_explicit_perms()
    -> Result<()> {
        let mut local = ResolvedPackage {
            id: PackageId::app_local("my-app-rust"),
            root: PathBuf::from("/fake/app/rust"),
            enabled_for_target: true,
            is_app_local: true,
            rust_crate: Some(RustCrateSpec {
                path: PathBuf::from("/fake/app/rust"),
                name: "my-app-rust".to_owned(),
                features: BTreeSet::new(),
            }),
            platform_project: None,
            features: BTreeSet::new(),
            usage_description_keys: BTreeSet::new(),
            required_entitlements: BTreeSet::new(),
            permission_rules: BTreeMap::new(),
            permission_attribute_rules: BTreeMap::new(),
            js_entries: BTreeMap::new(),
            disabled_entries: BTreeSet::new(),
        };
        local.is_app_local = true;

        let graph = make_graph(
            vec![
                plugin_package(
                    "@impasto/video",
                    "impasto-video",
                    true,
                    BTreeMap::new(),
                    BTreeMap::new(),
                ),
                plugin_package(
                    "@impasto/undescribed",
                    "impasto-undescribed",
                    true,
                    BTreeMap::new(),
                    BTreeMap::new(),
                ),
                local,
            ],
            BTreeMap::new(),
            BTreeMap::new(),
        )?;
        let snapshot = build_descriptor_snapshot(
            &graph,
            vec![descriptor(
                "@impasto/video",
                "impasto-video",
                "Video",
                "@impasto/video/native",
                &["openVideo"],
                false,
            )],
            "inputs-v1".to_owned(),
            Vec::new(),
        )?;
        let selection = select(
            &graph,
            &snapshot,
            &["android.permission.INTERNET".to_owned()],
            SelectionInput::Release(&NativeUsage::default()),
        )?;
        assert_eq!(
            selection.retained_crates,
            vec!["impasto-undescribed", "my-app-rust"]
        );
        assert_eq!(selection.retained_android_projects.len(), 1);
        assert_eq!(
            selection.retained_android_projects[0].gradle_module,
            "impasto_undescribed"
        );
        assert_eq!(
            selection.android_permissions["android.permission.INTERNET"],
            vec![RetentionReason::AppExplicitPermission]
        );
        Ok(())
    }

    #[test]
    fn audio_only_prunes_video_webview_and_narrows_selectable_exports() -> Result<()> {
        let (graph, snapshot) = media_fixture()?;
        let usage = NativeUsage {
            native_use: BTreeMap::from([(
                "@impasto/audio/native".to_owned(),
                Some(BTreeSet::from(["play".to_owned()])),
            )]),
            entry_native_use: BTreeMap::new(),
            chunk_native_use: BTreeMap::new(),
        };
        let selection = select(&graph, &snapshot, &[], SelectionInput::Release(&usage))?;
        assert_eq!(selection.retained_crates, vec!["impasto-audio"]);
        assert_eq!(selection.retained_android_projects.len(), 1);
        assert_eq!(
            selection.retained_android_projects[0].gradle_module,
            "impasto_audio"
        );
        assert_eq!(selection.retained_modules.len(), 1);
        assert_eq!(selection.retained_modules[0].exports, vec!["play"]);
        assert_eq!(
            selection.retained_modules[0].export_abi,
            BTreeMap::from([("play".to_owned(), "abi-play".to_owned())])
        );
        assert!(selection.retained_modules[0].typescript.is_empty());
        assert_eq!(
            format_native_exports_env(&selection.selectable_export_filters),
            "@impasto/audio/native\tplay\n"
        );
        let explanation = explain_selection(&selection);
        assert!(explanation.contains("@impasto/audio"));
        assert!(explanation.contains("mode: release"));
        Ok(())
    }

    #[test]
    fn camera_permissions_follow_method_opaque_and_transitive_rules() -> Result<()> {
        let camera_id = PackageId("@impasto/camera".to_owned());
        let wrapper_id = PackageId("@demo/scanner".to_owned());
        let perm = "android.permission.CAMERA".to_owned();
        let camera_pkg = plugin_package(
            "@impasto/camera",
            "impasto-camera",
            true,
            BTreeMap::from([(
                perm.clone(),
                vec![PermissionMethod {
                    specifier: "@impasto/camera/native".to_owned(),
                    export: "openCamera".to_owned(),
                    object_export: None,
                }],
            )]),
            BTreeMap::new(),
        );
        let wrapper_pkg = plugin_package(
            "@demo/scanner",
            "demo-scanner",
            true,
            BTreeMap::new(),
            BTreeMap::new(),
        );
        let graph = make_graph(
            vec![camera_pkg, wrapper_pkg],
            BTreeMap::from([(wrapper_id, BTreeSet::from([camera_id]))]),
            BTreeMap::new(),
        )?;
        let snapshot = build_descriptor_snapshot(
            &graph,
            vec![
                descriptor(
                    "@impasto/camera",
                    "impasto-camera",
                    "Camera",
                    "@impasto/camera/native",
                    &["openCamera", "isAvailable", "Camera"],
                    false,
                ),
                descriptor(
                    "@demo/scanner",
                    "demo-scanner",
                    "Scanner",
                    "@demo/scanner/native",
                    &["scan"],
                    false,
                ),
            ],
            "inputs-camera".to_owned(),
            Vec::new(),
        )?;

        let usage_for = |spec: &str, exports: Option<&[&str]>| NativeUsage {
            native_use: BTreeMap::from([(
                spec.to_owned(),
                exports.map(|items| items.iter().map(|s| (*s).to_owned()).collect()),
            )]),
            entry_native_use: BTreeMap::new(),
            chunk_native_use: BTreeMap::new(),
        };

        // Calling non-camera method does not retain CAMERA permission.
        let ping_sel = select(
            &graph,
            &snapshot,
            &[],
            SelectionInput::Release(&usage_for("@impasto/camera/native", Some(&["isAvailable"]))),
        )?;
        assert!(!ping_sel.android_permissions.contains_key(&perm));

        // Calling openCamera retains CAMERA permission.
        let open_sel = select(
            &graph,
            &snapshot,
            &[],
            SelectionInput::Release(&usage_for("@impasto/camera/native", Some(&["openCamera"]))),
        )?;
        assert!(open_sel.android_permissions.contains_key(&perm));

        // Importing the object export ("Camera") also retains CAMERA permission.
        let obj_sel = select(
            &graph,
            &snapshot,
            &[],
            SelectionInput::Release(&usage_for("@impasto/camera/native", Some(&["Camera"]))),
        )?;
        assert!(obj_sel.android_permissions.contains_key(&perm));

        // Opaque import conservatively retains CAMERA permission.
        let opaque_sel = select(
            &graph,
            &snapshot,
            &[],
            SelectionInput::Release(&usage_for("@impasto/camera/native", None)),
        )?;
        assert!(opaque_sel.android_permissions.contains_key(&perm));

        // Transitive dependency on camera conservatively retains CAMERA permission.
        let trans_sel = select(
            &graph,
            &snapshot,
            &[],
            SelectionInput::Release(&usage_for("@demo/scanner/native", Some(&["scan"]))),
        )?;
        assert_eq!(
            trans_sel.retained_crates,
            vec!["impasto-camera", "demo-scanner"]
        );
        assert!(trans_sel.android_permissions.contains_key(&perm));
        Ok(())
    }

    #[test]
    fn conflicting_permission_attributes_fail() -> Result<()> {
        let perm = "android.permission.BLUETOOTH_SCAN".to_owned();
        let pkg_a = plugin_package(
            "@demo/a",
            "demo-a",
            true,
            BTreeMap::from([(perm.clone(), Vec::new())]),
            BTreeMap::from([(
                perm.clone(),
                AndroidPermissionAttributes {
                    max_sdk: Some(30),
                    uses_permission_flags: BTreeSet::new(),
                },
            )]),
        );
        let pkg_b = plugin_package(
            "@demo/b",
            "demo-b",
            true,
            BTreeMap::from([(perm.clone(), Vec::new())]),
            BTreeMap::from([(
                perm.clone(),
                AndroidPermissionAttributes {
                    max_sdk: Some(31),
                    uses_permission_flags: BTreeSet::new(),
                },
            )]),
        );
        let graph = make_graph(vec![pkg_a, pkg_b], BTreeMap::new(), BTreeMap::new())?;
        let snapshot = build_descriptor_snapshot(&graph, Vec::new(), "inputs".into(), Vec::new())?;
        let err = select(&graph, &snapshot, &[], SelectionInput::Debug);
        assert!(err.is_err_and(|e| e.to_string().contains(&perm)));
        Ok(())
    }

    #[test]
    fn descriptor_snapshot_json_round_trip_preserves_selection_exactly() -> Result<()> {
        let perm = "android.permission.CAMERA".to_owned();
        let graph = make_graph(
            vec![
                plugin_package(
                    "@impasto/audio",
                    "impasto-audio",
                    true,
                    BTreeMap::new(),
                    BTreeMap::new(),
                ),
                plugin_package(
                    "@impasto/camera",
                    "impasto-camera",
                    true,
                    BTreeMap::from([(
                        perm.clone(),
                        vec![PermissionMethod {
                            specifier: "@impasto/camera/native".to_owned(),
                            export: "openCamera".to_owned(),
                            object_export: None,
                        }],
                    )]),
                    BTreeMap::from([(
                        perm,
                        AndroidPermissionAttributes {
                            max_sdk: Some(34),
                            uses_permission_flags: BTreeSet::new(),
                        },
                    )]),
                ),
            ],
            BTreeMap::new(),
            BTreeMap::new(),
        )?;
        let snapshot = build_descriptor_snapshot(
            &graph,
            vec![
                descriptor(
                    "@impasto/audio",
                    "impasto-audio",
                    "Audio",
                    "@impasto/audio/native",
                    &["play", "record"],
                    true,
                ),
                descriptor(
                    "@impasto/camera",
                    "impasto-camera",
                    "Camera",
                    "@impasto/camera/native",
                    &["openCamera", "Camera"],
                    false,
                ),
            ],
            "inputs-rt".to_owned(),
            vec![PathBuf::from("/fake/watch")],
        )?;
        let usage = NativeUsage {
            native_use: BTreeMap::from([
                (
                    "@impasto/audio/native".to_owned(),
                    Some(BTreeSet::from(["play".to_owned()])),
                ),
                (
                    "@impasto/camera/native".to_owned(),
                    Some(BTreeSet::from(["Camera".to_owned()])),
                ),
            ]),
            entry_native_use: BTreeMap::new(),
            chunk_native_use: BTreeMap::new(),
        };

        let bytes = serde_json::to_vec(&snapshot)?;
        let decoded: DescriptorSnapshot = serde_json::from_slice(&bytes)?;

        let direct = select(&graph, &snapshot, &[], SelectionInput::Release(&usage))?;
        let round_tripped = select(&graph, &decoded, &[], SelectionInput::Release(&usage))?;
        assert_eq!(direct, round_tripped);
        assert_eq!(
            format_native_exports_env(&direct.selectable_export_filters),
            format_native_exports_env(&round_tripped.selectable_export_filters)
        );
        assert_eq!(
            direct.retained_modules[0].export_abi,
            round_tripped.retained_modules[0].export_abi
        );
        assert!(
            direct
                .android_permissions
                .contains_key("android.permission.CAMERA")
        );
        assert_eq!(
            direct.android_permission_attributes,
            round_tripped.android_permission_attributes
        );
        Ok(())
    }
}
