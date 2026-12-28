//! Pure configuration digest and `ConfigurationPlan` construction.

use std::collections::{BTreeMap, BTreeSet};

use anyhow::Result;
use serde::Serialize;
use sha2::{Digest as _, Sha256};

use super::io::{hex_digest, plans_dir, sha256_hex};
use super::{BuildMode, ConfigurationPlan, PLAN_SCHEMA_VERSION};
use crate::plugins::descriptors::DescriptorSnapshot;
use crate::plugins::graph::{ResolvedGraph, TargetPlatform};
use crate::plugins::select::{SelectionMode, SelectionResult};
use crate::plugins::{BuildIdentity, NativeProject, Platform};
use crate::project::app::App;
use crate::project::compat::CompatibilityManifest;
use crate::project::sdk::ResolvedSdk;
use crate::workflow::request::{
    AndroidPlanView, CONTRACT_SCHEMA_VERSION, DarwinPlanView, IncludedModuleSpec,
};

/// Compute a deterministic fingerprint for the resolved Framework SDK.
pub fn sdk_fingerprint(sdk: &ResolvedSdk) -> String {
    let compat_raw = CompatibilityManifest::load_for_sdk(sdk)
        .ok()
        .and_then(|manifest| serde_json::to_vec(&manifest).ok())
        .unwrap_or_default();
    let framework = sdk
        .framework
        .canonicalize()
        .unwrap_or_else(|_| sdk.framework.clone());
    let mut hasher = Sha256::new();
    hasher.update(crate::project::sdk::CLI_VERSION.as_bytes());
    hasher.update(b"\0");
    hasher.update(framework.to_string_lossy().as_bytes());
    hasher.update(b"\0");
    hasher.update(&compat_raw);
    hex_digest(&hasher.finalize())
}

/// Compute the deterministic SHA-256 configuration digest covering everything that
/// affects the compiled native graph, generated glue, permissions, or manifests.
#[allow(
    clippy::too_many_arguments,
    reason = "explicit inputs keep digest computation pure and auditable"
)]
pub fn compute_configuration_digest(
    sdk_fingerprint: &str,
    graph_digest: &str,
    platform: TargetPlatform,
    mode: BuildMode,
    flavor: Option<&str>,
    entry_relative: &str,
    defines: &BTreeMap<String, String>,
    build_identity: Option<&BuildIdentity>,
    selection: &SelectionResult,
) -> String {
    #[derive(Serialize)]
    #[serde(rename_all = "camelCase")]
    struct CanonicalConfig<'a> {
        schema_version: u32,
        sdk_fingerprint: &'a str,
        graph_digest: &'a str,
        platform: TargetPlatform,
        mode: BuildMode,
        flavor: Option<&'a str>,
        entry_relative: &'a str,
        defines: &'a BTreeMap<String, String>,
        build_identity: Option<&'a BuildIdentity>,
        retained_packages: Vec<&'a str>,
        retained_crates: &'a [String],
        retained_android_gradle_modules: Vec<&'a str>,
        retained_darwin_packages: Vec<&'a str>,
        android_permissions: Vec<&'a str>,
        android_permission_attributes:
            &'a BTreeMap<String, crate::plugins::AndroidPermissionAttributes>,
        usage_description_keys: &'a BTreeSet<String>,
        required_entitlements: &'a BTreeSet<String>,
    }

    let canonical = CanonicalConfig {
        schema_version: PLAN_SCHEMA_VERSION,
        sdk_fingerprint,
        graph_digest,
        platform,
        mode,
        flavor,
        entry_relative,
        defines,
        build_identity,
        retained_packages: selection
            .retained_packages
            .iter()
            .map(|(id, _)| id.as_str())
            .collect(),
        retained_crates: &selection.retained_crates,
        retained_android_gradle_modules: selection
            .retained_android_projects
            .iter()
            .map(|spec| spec.gradle_module.as_str())
            .collect(),
        retained_darwin_packages: selection
            .retained_darwin_projects
            .iter()
            .map(|spec| spec.package.as_str())
            .collect(),
        android_permissions: selection
            .android_permissions
            .keys()
            .map(String::as_str)
            .collect(),
        android_permission_attributes: &selection.android_permission_attributes,
        usage_description_keys: &selection.usage_description_keys,
        required_entitlements: &selection.required_entitlements,
    };
    let bytes = serde_json::to_vec(&canonical).unwrap_or_default();
    sha256_hex(&bytes)
}

/// Build an in-memory immutable `ConfigurationPlan` without mutating `.impasto/`.
#[allow(
    clippy::too_many_arguments,
    reason = "explicit inputs keep plan construction pure and testable"
)]
pub fn build_configuration_plan(
    app: &App,
    sdk: &ResolvedSdk,
    graph: &ResolvedGraph,
    descriptors: &DescriptorSnapshot,
    selection: SelectionResult,
    flavor: Option<&str>,
    mode: BuildMode,
    defines: &BTreeMap<String, String>,
) -> Result<ConfigurationPlan> {
    let platform = graph.target;
    anyhow::ensure!(
        descriptors.target == platform,
        "Descriptor snapshot target ({}) does not match graph target ({platform})",
        descriptors.target
    );
    let fingerprint = sdk_fingerprint(sdk);
    let entry_path = app.entry_for(Some(platform.as_str()));
    let entry_relative = entry_path
        .strip_prefix(&app.root)
        .unwrap_or(&entry_path)
        .to_string_lossy()
        .replace('\\', "/");
    let merged_defines = app.defines(defines);
    let build_identity = BuildIdentity::for_app(app, platform.as_str());
    let configuration_digest = compute_configuration_digest(
        &fingerprint,
        &graph.graph_digest,
        platform,
        mode,
        flavor,
        &entry_relative,
        &merged_defines,
        build_identity.as_ref(),
        &selection,
    );
    let plan_id = format!(
        "{}-{}-{}",
        platform.as_str(),
        mode.as_str(),
        &configuration_digest[..16]
    );
    let plan_dir = plans_dir(app).join(&plan_id);
    let script_mode = mode.default_script_mode();
    let registration_order = selection
        .retained_packages
        .iter()
        .map(|(id, _)| id.0.clone())
        .collect::<Vec<_>>();

    let (android_view, darwin_view) = match platform {
        TargetPlatform::Android => {
            let mut modules = selection
                .retained_android_projects
                .iter()
                .map(|spec| IncludedModuleSpec {
                    package_id: package_id_for_gradle_module(graph, &spec.gradle_module),
                    name: spec.module.clone(),
                    path: spec.path.clone(),
                    gradle_module: Some(spec.gradle_module.clone()),
                    package: Some(spec.package.clone()),
                    plugin_class: spec.plugin_class.clone(),
                    generated: false,
                })
                .collect::<Vec<_>>();
            let platform_inputs = selection_to_platform_inputs(app, graph, &selection);
            let permissions_module = crate::project::sync::android_has_generated_manifest(
                app,
                &platform_inputs,
            )
            .then(|| {
                let prefix = &configuration_digest[..8];
                let module_name = crate::project::sync::android_permissions_module_name(prefix);
                let namespace = crate::project::sync::android_permissions_namespace(prefix);
                let spec = IncludedModuleSpec {
                    package_id: format!("impasto:generated-permissions-{prefix}"),
                    name: module_name.clone(),
                    path: plan_dir.join("android/permissions"),
                    gradle_module: Some(module_name),
                    package: Some(namespace),
                    plugin_class: None,
                    generated: true,
                };
                modules.push(spec.clone());
                spec
            });
            let view = AndroidPlanView {
                schema_version: CONTRACT_SCHEMA_VERSION,
                plan_id: plan_id.clone(),
                config_digest: configuration_digest.clone(),
                sdk_fingerprint: fingerprint.clone(),
                flavor: flavor.map(str::to_owned),
                script_mode,
                modules,
                permissions: selection.android_permissions.keys().cloned().collect(),
                permissions_module,
                branding_module: None,
                registration_order,
            };
            (Some(view), None)
        }
        TargetPlatform::Ios | TargetPlatform::Macos => {
            let mut background_modes = BTreeSet::new();
            let modules = selection
                .retained_darwin_projects
                .iter()
                .map(|spec| {
                    background_modes.extend(spec.background_modes.iter().cloned());
                    IncludedModuleSpec {
                        package_id: package_id_for_darwin_package(graph, &spec.package),
                        name: spec.module.clone(),
                        path: spec.path.clone(),
                        gradle_module: None,
                        package: Some(spec.package.clone()),
                        plugin_class: Some(spec.plugin_class.clone()),
                        generated: false,
                    }
                })
                .collect::<Vec<_>>();
            let view = DarwinPlanView {
                schema_version: CONTRACT_SCHEMA_VERSION,
                plan_id: plan_id.clone(),
                config_digest: configuration_digest.clone(),
                sdk_fingerprint: fingerprint.clone(),
                target: platform,
                flavor: flavor.map(str::to_owned),
                script_mode,
                swift_package_dir: plan_dir
                    .join("darwin")
                    .join(platform.as_str())
                    .join("ImpastoGeneratedPlugins"),
                modules,
                usage_description_keys: selection.usage_description_keys.clone(),
                required_entitlements: selection.required_entitlements.clone(),
                background_modes,
                registration_order,
            };
            (None, Some(view))
        }
        TargetPlatform::Ohos => (None, None),
    };

    Ok(ConfigurationPlan {
        schema_version: PLAN_SCHEMA_VERSION,
        sdk_version: crate::project::sdk::CLI_VERSION.to_owned(),
        sdk_fingerprint: fingerprint,
        plan_id,
        graph_digest: graph.graph_digest.clone(),
        configuration_digest,
        platform,
        mode,
        flavor: flavor.map(str::to_owned),
        entry_relative,
        defines: merged_defines,
        build_identity,
        selection,
        android_view,
        darwin_view,
    })
}

pub(super) fn selection_to_platform_inputs(
    app: &App,
    graph: &ResolvedGraph,
    selection: &SelectionResult,
) -> Platform {
    let features_by_pkg = graph
        .packages
        .iter()
        .map(|(id, pkg)| (id.as_str(), &pkg.features))
        .collect::<BTreeMap<_, _>>();
    let mut projects = Vec::new();
    for spec in &selection.retained_android_projects {
        let pkg_id = package_id_for_gradle_module(graph, &spec.gradle_module);
        let features = features_by_pkg
            .get(pkg_id.as_str())
            .filter(|set| !set.is_empty())
            .map(|set| (*set).clone());
        projects.push(NativeProject {
            path: spec.path.clone(),
            package: spec.package.clone(),
            gradle_module: spec.gradle_module.clone(),
            module: spec.module.clone(),
            plugin_class: spec.plugin_class.clone(),
            prepare: None,
            background_modes: BTreeSet::new(),
            features,
            swift_features: Vec::new(),
        });
    }
    for spec in &selection.retained_darwin_projects {
        let pkg_id = package_id_for_darwin_package(graph, &spec.package);
        let features = features_by_pkg
            .get(pkg_id.as_str())
            .filter(|set| !set.is_empty())
            .map(|set| (*set).clone());
        projects.push(NativeProject {
            path: spec.path.clone(),
            package: spec.package.clone(),
            gradle_module: String::new(),
            module: spec.module.clone(),
            plugin_class: Some(spec.plugin_class.clone()),
            prepare: spec.prepare.clone(),
            background_modes: spec.background_modes.clone(),
            features,
            swift_features: spec.swift_features.clone(),
        });
    }
    let mut android_permissions: BTreeSet<String> =
        selection.android_permissions.keys().cloned().collect();
    if matches!(selection.mode, SelectionMode::Debug) {
        android_permissions.extend(app.android.permissions.iter().cloned());
    }
    let mut platform = Platform::default();
    platform.projects = projects;
    platform.usage_description_keys = selection.usage_description_keys.clone();
    platform.required_entitlements = selection.required_entitlements.clone();
    platform.android_permissions = android_permissions;
    platform.android_permission_attributes = selection.android_permission_attributes.clone();
    platform
}

fn package_id_for_gradle_module(graph: &ResolvedGraph, gradle_module: &str) -> String {
    graph
        .platform_projects
        .iter()
        .find_map(|(pkg_id, project)| match project {
            crate::plugins::graph::PlatformProjectRef::Android(spec)
                if spec.gradle_module == gradle_module =>
            {
                Some(pkg_id.0.clone())
            }
            _ => None,
        })
        .unwrap_or_else(|| gradle_module.to_owned())
}

fn package_id_for_darwin_package(graph: &ResolvedGraph, package_name: &str) -> String {
    graph
        .platform_projects
        .iter()
        .find_map(|(pkg_id, project)| match project {
            crate::plugins::graph::PlatformProjectRef::Darwin(spec)
                if spec.package == package_name =>
            {
                Some(pkg_id.0.clone())
            }
            _ => None,
        })
        .unwrap_or_else(|| package_name.to_owned())
}
