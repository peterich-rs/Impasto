//! Immutable configuration plans, view pointers, leases, and garbage collection.
#![allow(dead_code, reason = "staged for subsequent toolchain PRs")]

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::Write as _;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use sha2::{Digest as _, Sha256};

use crate::plugins::descriptors::DescriptorSnapshot;
use crate::plugins::graph::{ResolvedGraph, TargetPlatform};
use crate::plugins::select::{SelectionMode, SelectionResult};
use crate::plugins::{BuildIdentity, NativeProject, Platform, generated, path_literal};
use crate::project::app::App;
use crate::project::compat::CompatibilityManifest;
use crate::project::file_lock::{self, FileLock, LockKind};
use crate::project::sdk::ResolvedSdk;
use crate::workflow::request::{
    AndroidPlanView, CONTRACT_SCHEMA_VERSION, DarwinPlanView, IncludedModuleSpec, LocalBinding,
    PlanRefPath, ScriptMode, SettingsModulesManifest,
};

pub const PLAN_SCHEMA_VERSION: u32 = 1;

/// Build configuration mode stored in a `ConfigurationPlan`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum BuildMode {
    Debug,
    Release,
}

impl BuildMode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Debug => "debug",
            Self::Release => "release",
        }
    }

    pub fn from_selection_mode(mode: SelectionMode) -> Self {
        match mode {
            SelectionMode::Debug => Self::Debug,
            SelectionMode::Release => Self::Release,
        }
    }

    pub fn default_script_mode(self) -> ScriptMode {
        match self {
            Self::Debug => ScriptMode::Debug,
            Self::Release => ScriptMode::Release,
        }
    }
}

/// Immutable configuration plan persisted to `.impasto/plans/<plan_id>/plan.json`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConfigurationPlan {
    pub schema_version: u32,
    pub sdk_version: String,
    pub sdk_fingerprint: String,
    pub plan_id: String,
    pub graph_digest: String,
    pub configuration_digest: String,
    pub platform: TargetPlatform,
    pub mode: BuildMode,
    pub flavor: Option<String>,
    pub entry_relative: String,
    #[serde(default)]
    pub defines: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub build_identity: Option<BuildIdentity>,
    pub selection: SelectionResult,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub android_view: Option<AndroidPlanView>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub darwin_view: Option<DarwinPlanView>,
}

/// Reference returned after publishing an immutable `ConfigurationPlan`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlanRef {
    pub plan_id: String,
    pub path: PathBuf,
    pub plan_digest: String,
    pub view_path: PathBuf,
}

impl PlanRef {
    pub fn to_contract(&self) -> PlanRefPath {
        PlanRefPath {
            plan_id: self.plan_id.clone(),
            path: self.path.clone(),
            plan_digest: self.plan_digest.clone(),
        }
    }
}

/// Active shared lease protecting an immutable plan directory from GC and clean.
#[derive(Debug)]
pub struct PlanLease {
    plan_id: String,
    plan_dir: PathBuf,
    _lock: FileLock,
}

impl PlanLease {
    pub fn plan_id(&self) -> &str {
        &self.plan_id
    }

    pub fn plan_dir(&self) -> &Path {
        &self.plan_dir
    }

    pub fn load_plan(&self) -> Result<ConfigurationPlan> {
        let path = self.plan_dir.join("plan.json");
        let bytes = fs::read(&path).with_context(|| format!("Read {}", path.display()))?;
        serde_json::from_slice(&bytes).with_context(|| format!("Parse {}", path.display()))
    }

    pub fn load_graph(&self) -> Result<ResolvedGraph> {
        let path = self.plan_dir.join("graph.json");
        let bytes = fs::read(&path).with_context(|| format!("Read {}", path.display()))?;
        serde_json::from_slice(&bytes).with_context(|| format!("Parse {}", path.display()))
    }

    pub fn load_descriptors(&self) -> Result<DescriptorSnapshot> {
        let path = self.plan_dir.join("descriptors.json");
        let bytes = fs::read(&path).with_context(|| format!("Read {}", path.display()))?;
        serde_json::from_slice(&bytes).with_context(|| format!("Parse {}", path.display()))
    }
}

/// Result of garbage-collecting unreferenced plan or assembly directories.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CollectionReport {
    pub removed: Vec<String>,
    pub skipped_active: Vec<String>,
}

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

/// Publish an immutable `ConfigurationPlan` under `.impasto/plans/<plan_id>/`,
/// atomically update its view pointer and local binding, and release `publication.lock`
/// before returning.
pub fn publish_plan(
    app: &App,
    sdk: &ResolvedSdk,
    graph: &ResolvedGraph,
    descriptors: &DescriptorSnapshot,
    plan: &ConfigurationPlan,
) -> Result<PlanRef> {
    let impasto_dir = app.shared_generated_dir();
    let pub_lock_path = publication_lock_path(&impasto_dir);
    let pub_lock = file_lock::lock(&pub_lock_path, LockKind::Exclusive, "plan publication")?;

    let plans_root = impasto_dir.join("plans");
    fs::create_dir_all(&plans_root)?;
    let final_dir = plans_root.join(&plan.plan_id);

    if !final_dir.join("plan.json").is_file() {
        let staging_dir = plans_root.join(format!(".staging-{}", random_hex_id()?));
        fs::create_dir_all(&staging_dir)?;
        let stage_result =
            stage_plan_contents(app, sdk, graph, descriptors, plan, &staging_dir, &final_dir);
        if let Err(error) = stage_result {
            let _ = fs::remove_dir_all(&staging_dir);
            return Err(error);
        }

        if final_dir.exists() {
            let _ = fs::remove_dir_all(&staging_dir);
        } else {
            fs::rename(&staging_dir, &final_dir).with_context(|| {
                format!(
                    "Atomically publish plan {} to {}",
                    plan.plan_id,
                    final_dir.display()
                )
            })?;
        }
    }

    let view_path = view_pointer_path(
        &impasto_dir,
        plan.platform,
        plan.flavor.as_deref(),
        plan.mode,
    );
    let plan_ref = PlanRef {
        plan_id: plan.plan_id.clone(),
        path: final_dir.clone(),
        plan_digest: plan.configuration_digest.clone(),
        view_path: view_path.clone(),
    };
    write_json_atomic(&view_path, &plan_ref.to_contract())?;

    if plan.platform == TargetPlatform::Android
        && let Some(android_view) = &plan.android_view
    {
        let merged_modules =
            collect_android_settings_modules(&impasto_dir, &plan.sdk_fingerprint, android_view)?;
        let settings_manifest = SettingsModulesManifest {
            schema_version: CONTRACT_SCHEMA_VERSION,
            plan_id: plan.plan_id.clone(),
            sdk_fingerprint: Some(plan.sdk_fingerprint.clone()),
            modules: merged_modules,
        };
        let settings_path = impasto_dir.join("views/android/settings-modules.json");
        write_json_atomic(&settings_path, &settings_manifest)?;
        crate::project::sync::write_android_local_properties(app, &sdk.framework)?;
    }

    let cli_path = std::env::current_exe().unwrap_or_else(|_| PathBuf::from("impasto"));
    let binding = LocalBinding {
        schema_version: CONTRACT_SCHEMA_VERSION,
        sdk_root: sdk.framework.clone(),
        cli_path,
        app_root: app.root.clone(),
        plan_path: final_dir,
        target: plan.platform,
        bound_at_digest: plan.configuration_digest.clone(),
    };
    write_json_atomic(&impasto_dir.join("local-binding.json"), &binding)?;

    drop(pub_lock);
    Ok(plan_ref)
}

/// Open a published immutable plan by view pointer file or plan directory,
/// returning a `PlanLease` that holds a shared lock on `locks/plans/<plan_id>.lock`.
///
/// Lock order: `publication.lock(Shared)` -> `locks/plans/<id>.lock(Shared)`,
/// then `publication.lock(Shared)` is released immediately before returning.
pub fn open_plan(view_or_plan_path: &Path) -> Result<PlanLease> {
    let impasto_dir = locate_impasto_dir(view_or_plan_path)?;
    let pub_lock = file_lock::lock(
        &publication_lock_path(&impasto_dir),
        LockKind::Shared,
        "open plan",
    )?;

    let (plan_id, plan_dir) = resolve_plan_target(&impasto_dir, view_or_plan_path)?;
    let plan_lock = file_lock::lock(
        &plan_lock_path(&impasto_dir, &plan_id),
        LockKind::Shared,
        &format!("plan {plan_id}"),
    )?;
    if !plan_dir.join("plan.json").is_file() {
        bail!(
            "Configuration plan {plan_id} is missing at {}",
            plan_dir.join("plan.json").display()
        );
    }

    drop(pub_lock);
    Ok(PlanLease {
        plan_id,
        plan_dir,
        _lock: plan_lock,
    })
}

/// Remove unreferenced plan directories under `.impasto/plans/` whose exclusive
/// lease lock can be acquired immediately without blocking.
pub fn collect_unused_plans(app: &App) -> Result<CollectionReport> {
    let impasto_dir = app.shared_generated_dir();
    let plans_root = impasto_dir.join("plans");
    if !plans_root.is_dir() {
        return Ok(CollectionReport::default());
    }

    let pub_lock = file_lock::lock(
        &publication_lock_path(&impasto_dir),
        LockKind::Exclusive,
        "collect unused plans",
    )?;

    let referenced = collect_referenced_plan_ids(&impasto_dir.join("views"))?;
    let mut report = CollectionReport::default();

    for entry in fs::read_dir(&plans_root)? {
        let entry = entry?;
        let path = entry.path();
        if !entry.file_type()?.is_dir() {
            continue;
        }
        let name = entry.file_name();
        let Some(plan_id) = name.to_str() else {
            continue;
        };
        if plan_id.starts_with('.') || referenced.contains(plan_id) {
            continue;
        }
        let lock_file = plan_lock_path(&impasto_dir, plan_id);
        match file_lock::try_lock(&lock_file, LockKind::Exclusive)? {
            Some(_guard) => {
                fs::remove_dir_all(&path)
                    .with_context(|| format!("Remove unused plan {}", path.display()))?;
                report.removed.push(plan_id.to_owned());
            }
            None => {
                report.skipped_active.push(plan_id.to_owned());
            }
        }
    }

    report.removed.sort();
    report.skipped_active.sort();
    drop(pub_lock);
    Ok(report)
}

pub(crate) fn plans_dir(app: &App) -> PathBuf {
    app.shared_generated_dir().join("plans")
}

pub(crate) fn view_pointer_path(
    impasto_dir: &Path,
    platform: TargetPlatform,
    flavor: Option<&str>,
    mode: BuildMode,
) -> PathBuf {
    let flavor_dir = flavor.unwrap_or("default");
    impasto_dir
        .join("views")
        .join(platform.as_str())
        .join(flavor_dir)
        .join(format!("{}.json", mode.as_str()))
}

pub(crate) fn publication_lock_path(impasto_dir: &Path) -> PathBuf {
    impasto_dir.join("locks/publication.lock")
}

fn plan_lock_path(impasto_dir: &Path, plan_id: &str) -> PathBuf {
    impasto_dir
        .join("locks/plans")
        .join(format!("{plan_id}.lock"))
}

pub(crate) fn locate_impasto_dir(path: &Path) -> Result<PathBuf> {
    let canonical = file_lock::canonical_resource_path(path)?;
    for ancestor in canonical.ancestors() {
        if ancestor.file_name().and_then(|name| name.to_str()) == Some(".impasto") {
            return Ok(ancestor.to_path_buf());
        }
    }
    bail!(
        "Path {} is not inside an Impasto .impasto/ directory",
        path.display()
    )
}

fn resolve_plan_target(impasto_dir: &Path, view_or_plan_path: &Path) -> Result<(String, PathBuf)> {
    if view_or_plan_path.is_file() {
        let file_name = view_or_plan_path
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or_default();
        if file_name == "plan.json" {
            let plan_dir = view_or_plan_path
                .parent()
                .context("plan.json has no parent directory")?
                .to_path_buf();
            let plan_id = plan_dir
                .file_name()
                .and_then(|name| name.to_str())
                .context("Plan directory has non-UTF-8 name")?
                .to_owned();
            return Ok((plan_id, plan_dir));
        }
        let bytes = fs::read(view_or_plan_path)
            .with_context(|| format!("Read plan view {}", view_or_plan_path.display()))?;
        let pointer: PlanRefPath = serde_json::from_slice(&bytes)
            .with_context(|| format!("Parse plan view {}", view_or_plan_path.display()))?;
        let plan_dir = impasto_dir.join("plans").join(&pointer.plan_id);
        return Ok((pointer.plan_id, plan_dir));
    }

    let plan_id = view_or_plan_path
        .file_name()
        .and_then(|name| name.to_str())
        .context("Plan directory has non-UTF-8 name")?
        .to_owned();
    let plan_dir = impasto_dir.join("plans").join(&plan_id);
    Ok((plan_id, plan_dir))
}

fn collect_android_settings_modules(
    impasto_dir: &Path,
    sdk_fingerprint: &str,
    current_view: &AndroidPlanView,
) -> Result<Vec<IncludedModuleSpec>> {
    let mut by_gradle_module = BTreeMap::<String, IncludedModuleSpec>::new();
    let mut insert = |module: &IncludedModuleSpec| {
        if let Some(name) = module.gradle_module.as_deref()
            && module.path.is_dir()
        {
            by_gradle_module
                .entry(name.to_owned())
                .or_insert_with(|| module.clone());
        }
    };
    for module in &current_view.modules {
        insert(module);
    }
    let android_views_dir = impasto_dir.join("views/android");
    if android_views_dir.is_dir() {
        let mut stack = vec![android_views_dir];
        while let Some(dir) = stack.pop() {
            for entry in fs::read_dir(&dir)? {
                let entry = entry?;
                let path = entry.path();
                if entry.file_type()?.is_dir() {
                    stack.push(path);
                    continue;
                }
                if path.file_name().and_then(|n| n.to_str()) == Some("settings-modules.json")
                    || path.extension().and_then(|e| e.to_str()) != Some("json")
                {
                    continue;
                }
                let Ok(bytes) = fs::read(&path) else {
                    continue;
                };
                let Ok(pointer) = serde_json::from_slice::<PlanRefPath>(&bytes) else {
                    continue;
                };
                let view_path = impasto_dir
                    .join("plans")
                    .join(&pointer.plan_id)
                    .join("android-view.json");
                let Ok(view_bytes) = fs::read(&view_path) else {
                    continue;
                };
                let Ok(view) = serde_json::from_slice::<AndroidPlanView>(&view_bytes) else {
                    continue;
                };
                if view.sdk_fingerprint != sdk_fingerprint {
                    continue;
                }
                for module in &view.modules {
                    insert(module);
                }
            }
        }
    }
    Ok(by_gradle_module.into_values().collect())
}

pub(crate) fn collect_referenced_plan_ids(views_dir: &Path) -> Result<BTreeSet<String>> {
    let mut ids = BTreeSet::new();
    if !views_dir.is_dir() {
        return Ok(ids);
    }
    let mut stack = vec![views_dir.to_path_buf()];
    while let Some(dir) = stack.pop() {
        for entry in fs::read_dir(&dir)? {
            let entry = entry?;
            let path = entry.path();
            if entry.file_type()?.is_dir() {
                stack.push(path);
                continue;
            }
            if path.extension().and_then(|ext| ext.to_str()) != Some("json") {
                continue;
            }
            if let Ok(bytes) = fs::read(&path)
                && let Ok(value) = serde_json::from_slice::<serde_json::Value>(&bytes)
                && let Some(plan_id) = value.get("planId").and_then(serde_json::Value::as_str)
            {
                ids.insert(plan_id.to_owned());
            }
        }
    }
    Ok(ids)
}

fn stage_plan_contents(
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

fn selection_to_platform_inputs(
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

pub(crate) fn write_json_atomic<T: Serialize>(path: &Path, value: &T) -> Result<()> {
    let parent = path
        .parent()
        .with_context(|| format!("Missing parent directory for {}", path.display()))?;
    fs::create_dir_all(parent)?;
    let bytes = serde_json::to_vec_pretty(value)?;
    write_bytes_atomic(path, &bytes)
}

pub(crate) fn write_bytes_atomic(path: &Path, bytes: &[u8]) -> Result<()> {
    let parent = path
        .parent()
        .with_context(|| format!("Missing parent directory for {}", path.display()))?;
    fs::create_dir_all(parent)?;
    let mut temp = tempfile::NamedTempFile::new_in(parent)?;
    temp.write_all(bytes)?;
    temp.persist(path)?;
    Ok(())
}

pub(crate) fn random_hex_id() -> Result<String> {
    let mut buf = [0u8; 8];
    getrandom::fill(&mut buf).map_err(|error| anyhow::anyhow!("Generate staging ID: {error}"))?;
    Ok(hex_digest(&buf))
}

pub(crate) fn sha256_hex(bytes: &[u8]) -> String {
    hex_digest(&Sha256::digest(bytes))
}

fn hex_digest(bytes: &[u8]) -> String {
    use std::fmt::Write as _;

    let mut hex = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        let _ = write!(hex, "{byte:02x}");
    }
    hex
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::plugins::descriptors::build_descriptor_snapshot;
    use crate::plugins::graph::resolve_graph;
    use crate::plugins::select::{SelectionInput, select};
    use crate::project::clean;
    use crate::project::sdk::SdkOrigin;

    fn fixture_app(extra_toml: &str) -> Result<(tempfile::TempDir, App, ResolvedSdk)> {
        let dir = tempfile::tempdir()?;
        fs::create_dir_all(dir.path().join("src"))?;
        fs::write(
            dir.path().join("src/main.tsx"),
            "export default () => null;\n",
        )?;
        fs::write(
            dir.path().join("app.toml"),
            format!(
                r#"
name = "plan-fixture"
version = "1.0.0"
targets = ["android"]
{extra_toml}
"#
            ),
        )?;
        let app = App::load(dir.path())?;
        let framework = crate::project::toolchain::framework()?;
        let sdk = ResolvedSdk {
            framework,
            tools: None,
            origin: SdkOrigin::Checkout,
        };
        Ok((dir, app, sdk))
    }

    #[test]
    fn sdk_fingerprint_ignores_discovery_origin() -> Result<()> {
        let framework = crate::project::toolchain::framework()?;
        let checkout = ResolvedSdk {
            framework: framework.clone(),
            tools: None,
            origin: SdkOrigin::Checkout,
        };
        let from_env = ResolvedSdk {
            framework,
            tools: None,
            origin: SdkOrigin::Env,
        };
        assert_eq!(sdk_fingerprint(&checkout), sdk_fingerprint(&from_env));
        Ok(())
    }

    #[test]
    fn active_plan_lease_prevents_gc_and_clean_until_dropped() -> Result<()> {
        let (_dir, app, sdk) = fixture_app("")?;
        let fingerprint = sdk_fingerprint(&sdk);
        let graph = resolve_graph(&app, &fingerprint, TargetPlatform::Android)?;
        let descriptors =
            build_descriptor_snapshot(&graph, Vec::new(), "inputs-v1".to_owned(), Vec::new())?;
        let selection = select(&graph, &descriptors, &[], SelectionInput::Debug)?;

        let plan_v1 = build_configuration_plan(
            &app,
            &sdk,
            &graph,
            &descriptors,
            selection.clone(),
            None,
            BuildMode::Debug,
            &BTreeMap::new(),
        )?;
        let ref_v1 = publish_plan(&app, &sdk, &graph, &descriptors, &plan_v1)?;
        assert!(ref_v1.path.join("plan.json").is_file());
        assert!(ref_v1.view_path.is_file());
        assert!(
            app.shared_generated_dir()
                .join("local-binding.json")
                .is_file()
        );
        assert!(
            app.shared_generated_dir()
                .join("views/android/settings-modules.json")
                .is_file()
        );

        // Hold an active shared lease on plan v1.
        let lease_v1 = open_plan(&ref_v1.view_path)?;
        assert_eq!(lease_v1.plan_id(), ref_v1.plan_id);

        // Publish a second plan (different defines) that replaces the view pointer.
        let defines_v2 = BTreeMap::from([("FLAG".to_owned(), "true".to_owned())]);
        let plan_v2 = build_configuration_plan(
            &app,
            &sdk,
            &graph,
            &descriptors,
            selection,
            None,
            BuildMode::Debug,
            &defines_v2,
        )?;
        assert_ne!(plan_v1.plan_id, plan_v2.plan_id);
        let ref_v2 = publish_plan(&app, &sdk, &graph, &descriptors, &plan_v2)?;
        assert!(ref_v2.path.join("plan.json").is_file());

        // GC runs concurrently from another thread while lease_v1 is held.
        let app_root = app.root.clone();
        let v1_id = ref_v1.plan_id.clone();
        let handle = std::thread::spawn(move || -> Result<CollectionReport> {
            let other_app = App::load(&app_root)?;
            collect_unused_plans(&other_app)
        });
        let report = handle
            .join()
            .unwrap_or_else(|_| panic!("GC thread panicked"))?;
        assert!(report.skipped_active.contains(&v1_id));
        assert!(!report.removed.contains(&v1_id));
        assert!(ref_v1.path.join("plan.json").is_file());

        // clean_in refuses while lease_v1 is active.
        let clean_err = clean::clean_in(&app.root);
        assert!(
            clean_err.is_err_and(|err| err
                .to_string()
                .contains("Cannot clean while another Impasto build")),
            "expected clean_in to refuse while PlanLease is active"
        );
        assert!(ref_v1.path.join("plan.json").is_file());

        // Dropping the lease allows GC to remove plan v1 while keeping referenced plan v2.
        drop(lease_v1);
        let report_after = collect_unused_plans(&app)?;
        assert_eq!(report_after.removed, vec![v1_id]);
        assert!(report_after.skipped_active.is_empty());
        assert!(!ref_v1.path.exists());
        assert!(ref_v2.path.join("plan.json").is_file());

        // clean_in succeeds once zero leases remain.
        clean::clean_in(&app.root)?;
        assert!(!app.shared_generated_dir().exists());
        Ok(())
    }
}
