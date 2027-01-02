//! Resolved plugin and native dependency graph keyed by stable `PackageId`.
#![allow(dead_code, reason = "staged for subsequent toolchain PRs")]

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::fs;
use std::path::PathBuf;

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use sha2::{Digest as _, Sha256};

use super::resolution::{
    crate_name, dependency_features, ordered_plugins, resolve_source_entries, valid_package_name,
    validate_platform, validate_specifier, version,
};
use super::{
    AndroidPermissionAttributes, JavaScriptPackage, PermissionMethod, Platform, Plugin,
    SwiftFeature, cargo_package, under,
};
use crate::project::app::App;

pub const RESOLVED_GRAPH_SCHEMA_VERSION: u32 = 1;

/// Stable package identifier (npm/Impasto package name, or `app:<crate>` for app-local Rust).
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct PackageId(pub String);

impl PackageId {
    pub fn as_str(&self) -> &str {
        &self.0
    }

    pub fn app_local(crate_name: &str) -> Self {
        Self(format!("app:{crate_name}"))
    }
}

impl fmt::Display for PackageId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl AsRef<str> for PackageId {
    fn as_ref(&self) -> &str {
        &self.0
    }
}

/// Supported native compilation targets.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TargetPlatform {
    Android,
    Ios,
    Macos,
    Ohos,
}

impl TargetPlatform {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Android => "android",
            Self::Ios => "ios",
            Self::Macos => "macos",
            Self::Ohos => "ohos",
        }
    }

    pub fn parse(value: &str) -> Result<Self> {
        match value {
            "android" => Ok(Self::Android),
            "ios" => Ok(Self::Ios),
            "macos" => Ok(Self::Macos),
            "ohos" => Ok(Self::Ohos),
            _ => bail!("Unknown target platform {value:?}; expected android, ios, macos, or ohos"),
        }
    }
}

impl fmt::Display for TargetPlatform {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Rust crate participating in the native build graph.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RustCrateSpec {
    pub path: PathBuf,
    pub name: String,
    #[serde(default)]
    pub features: BTreeSet<String>,
}

/// Android Gradle library project associated with a plugin package.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AndroidProjectSpec {
    pub path: PathBuf,
    pub package: String,
    pub gradle_module: String,
    pub module: String,
    #[serde(default)]
    pub plugin_class: Option<String>,
}

/// Apple (iOS/macOS) SwiftPM project associated with a plugin package.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DarwinProjectSpec {
    pub path: PathBuf,
    pub package: String,
    pub module: String,
    pub plugin_class: String,
    #[serde(default)]
    pub prepare: Option<String>,
    #[serde(default)]
    pub background_modes: BTreeSet<String>,
    #[serde(default)]
    pub swift_features: Vec<SwiftFeature>,
}

/// HarmonyOS NEXT ArkTS HAR project associated with a plugin package.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OhosProjectSpec {
    pub path: PathBuf,
    pub package: String,
    pub module: String,
    #[serde(default)]
    pub plugin_class: Option<String>,
}

/// Platform-native library project keyed directly by `PackageId`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "platform", rename_all = "lowercase")]
pub enum PlatformProjectRef {
    Android(AndroidProjectSpec),
    Darwin(DarwinProjectSpec),
    Ohos(OhosProjectSpec),
}

/// Single resolved package entry in the graph (plugin or app-local Rust crate).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ResolvedPackage {
    pub id: PackageId,
    pub root: PathBuf,
    pub enabled_for_target: bool,
    #[serde(default)]
    pub is_app_local: bool,
    #[serde(default)]
    pub rust_crate: Option<RustCrateSpec>,
    #[serde(default)]
    pub platform_project: Option<PlatformProjectRef>,
    #[serde(default)]
    pub features: BTreeSet<String>,
    #[serde(default)]
    pub usage_description_keys: BTreeSet<String>,
    #[serde(default)]
    pub required_entitlements: BTreeSet<String>,
    #[serde(default)]
    pub permission_rules: BTreeMap<String, Vec<PermissionMethod>>,
    #[serde(default)]
    pub permission_attribute_rules: BTreeMap<String, AndroidPermissionAttributes>,
    #[serde(default)]
    pub js_entries: BTreeMap<String, PathBuf>,
    #[serde(default)]
    pub disabled_entries: BTreeSet<String>,
}

/// Complete resolved dependency graph for one `(app, target, sdk)` combination.
///
/// Package dependencies, native crate dependencies, platform project bindings,
/// and registration order are stored as separate edges keyed by `PackageId`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ResolvedGraph {
    pub schema_version: u32,
    pub graph_digest: String,
    pub target: TargetPlatform,
    pub sdk_fingerprint: String,
    pub packages: BTreeMap<PackageId, ResolvedPackage>,
    pub package_dependencies: BTreeMap<PackageId, BTreeSet<PackageId>>,
    /// Allowed Rust crate dependencies keyed by crate name.
    ///
    /// Preserves `resolution.rs` semantics where the app-local Rust crate is
    /// permitted to depend on all installed plugin crates.
    pub native_dependencies: BTreeMap<String, BTreeSet<String>>,
    /// Platform-native library projects keyed by `PackageId` (no crate-name reverse guessing).
    pub platform_projects: BTreeMap<PackageId, PlatformProjectRef>,
    /// Topological runtime registration order (dependencies before dependents).
    pub registration_order: Vec<PackageId>,
    pub js_entries: BTreeMap<String, PathBuf>,
    pub disabled_entries: BTreeSet<String>,
    pub watch_roots: Vec<PathBuf>,
}

impl ResolvedGraph {
    /// Compute and return the deterministic SHA-256 hex digest of this graph's contents.
    pub fn compute_digest(&self) -> Result<String> {
        #[derive(Serialize)]
        #[serde(rename_all = "camelCase")]
        struct CanonicalGraph<'a> {
            schema_version: u32,
            target: TargetPlatform,
            sdk_fingerprint: &'a str,
            packages: &'a BTreeMap<PackageId, ResolvedPackage>,
            package_dependencies: &'a BTreeMap<PackageId, BTreeSet<PackageId>>,
            native_dependencies: &'a BTreeMap<String, BTreeSet<String>>,
            platform_projects: &'a BTreeMap<PackageId, PlatformProjectRef>,
            registration_order: &'a [PackageId],
            js_entries: &'a BTreeMap<String, PathBuf>,
            disabled_entries: &'a BTreeSet<String>,
            watch_roots: &'a [PathBuf],
        }

        let canonical = CanonicalGraph {
            schema_version: self.schema_version,
            target: self.target,
            sdk_fingerprint: &self.sdk_fingerprint,
            packages: &self.packages,
            package_dependencies: &self.package_dependencies,
            native_dependencies: &self.native_dependencies,
            platform_projects: &self.platform_projects,
            registration_order: &self.registration_order,
            js_entries: &self.js_entries,
            disabled_entries: &self.disabled_entries,
            watch_roots: &self.watch_roots,
        };
        let bytes = serde_json::to_vec(&canonical).context("Serialize canonical resolved graph")?;
        Ok(sha256_hex(&bytes))
    }

    /// Recompute and update `self.graph_digest` in place.
    pub fn refresh_digest(&mut self) -> Result<()> {
        self.graph_digest = self.compute_digest()?;
        Ok(())
    }
}

/// Resolve an application's full declared dependency graph for `target`.
///
/// Reuses `resolution.rs` discovery, feature propagation, and `platform.rs`
/// validation while storing all relationships explicitly by `PackageId`.
pub(crate) fn resolve_graph(
    app: &App,
    sdk_fingerprint: &str,
    target: TargetPlatform,
) -> Result<ResolvedGraph> {
    let target_str = target.as_str();
    let mut js_entries = BTreeMap::new();
    resolve_source_entries(app, &mut js_entries)?;

    let ordered = ordered_plugins(&app.plugins)?;
    let required = dependency_features(app, target_str, &ordered)?;

    let mut packages = BTreeMap::new();
    let mut package_dependencies = BTreeMap::new();
    let mut native_dependencies = BTreeMap::new();
    let mut platform_projects = BTreeMap::new();
    let mut registration_order = Vec::new();
    let mut disabled_entries = BTreeSet::new();
    let mut installed_crates = BTreeSet::new();
    let mut seen_platform_packages = BTreeSet::new();
    let mut seen_gradle_modules = BTreeSet::new();
    let mut aggregate_platform = Platform::default();
    let mut watch_roots = BTreeSet::new();

    for alias in ordered {
        let dependency = &app.plugins[alias];
        let root = app
            .root
            .join(&dependency.path)
            .canonicalize()
            .with_context(|| format!("The path to plugin {alias} does not exist"))?;
        watch_roots.insert(root.clone());

        let package_json: JavaScriptPackage =
            serde_json::from_slice(&fs::read(root.join("package.json"))?)?;
        let specifier = package_json
            .name
            .context("Plugin package.json is missing name")?;
        if !valid_package_name(&specifier) || !impasto::abi::valid_specifier(&specifier) {
            bail!("Invalid plugin package name {specifier:?}");
        }
        let pkg_id = PackageId(specifier.clone());

        let plugin: Plugin = toml::from_str(&fs::read_to_string(root.join("plugin.toml"))?)
            .with_context(|| format!("Parse plugin.toml for {alias}"))?;
        let options = app.plugin_options.get(alias);
        if let Some(features) = options.and_then(|opts| opts.enabled.as_ref()) {
            for feature in features {
                if !plugin.rust.optional_features.contains_key(feature)
                    && ![&plugin.ios, &plugin.macos, &plugin.android]
                        .iter()
                        .any(|project| project.features.contains_key(feature))
                {
                    bail!("Plugin {alias} has no feature {feature}");
                }
            }
        }
        if plugin.plugin.platforms.is_empty()
            || plugin
                .plugin
                .platforms
                .iter()
                .any(|item| !matches!(item.as_str(), "macos" | "ios" | "android" | "ohos"))
        {
            bail!("Plugin {alias} has invalid targets");
        }

        let enabled = plugin
            .plugin
            .platforms
            .iter()
            .any(|item| item == target_str);
        let (cargo_root, cargo_name) = cargo_package(&under(&root, &plugin.rust.path)?)?;
        let expected_crate = crate_name(&specifier);
        if cargo_name != expected_crate {
            bail!(
                "Plugin {specifier} must use Rust crate name {expected_crate}. Found {cargo_name}"
            );
        }
        if !installed_crates.insert(cargo_name.clone()) {
            bail!("Multiple packages map to Rust crate {cargo_name}");
        }

        let mut pkg_js_entries = BTreeMap::new();
        let mut pkg_disabled_entries = BTreeSet::new();
        for (key, entry) in package_json.exports {
            if key == "./native" {
                continue;
            }
            let name = if key == "." {
                specifier.clone()
            } else if let Some(subpath) = key.strip_prefix("./") {
                format!("{specifier}/{subpath}")
            } else {
                bail!("Invalid exports key for plugin {specifier}: {key}");
            };
            validate_specifier(&name)?;
            if enabled {
                let entry_path = under(&root, entry.as_ref())?;
                if js_entries
                    .insert(name.clone(), entry_path.clone())
                    .is_some()
                {
                    bail!("Duplicate plugin entry {name}");
                }
                pkg_js_entries.insert(name, entry_path);
            } else {
                disabled_entries.insert(name.clone());
                pkg_disabled_entries.insert(name);
            }
        }

        let dep_pkg_ids = dependency
            .dependencies
            .iter()
            .cloned()
            .map(PackageId)
            .collect::<BTreeSet<_>>();
        package_dependencies.insert(pkg_id.clone(), dep_pkg_ids);

        if !enabled {
            packages.insert(
                pkg_id.clone(),
                ResolvedPackage {
                    id: pkg_id,
                    root,
                    enabled_for_target: false,
                    is_app_local: false,
                    rust_crate: None,
                    platform_project: None,
                    features: BTreeSet::new(),
                    usage_description_keys: BTreeSet::new(),
                    required_entitlements: BTreeSet::new(),
                    permission_rules: BTreeMap::new(),
                    permission_attribute_rules: BTreeMap::new(),
                    js_entries: pkg_js_entries,
                    disabled_entries: pkg_disabled_entries,
                },
            );
            continue;
        }

        if let Some(minimum) = &plugin.plugin.min_impasto_version
            && version(minimum)? > version(impasto::VERSION)?
        {
            bail!("Plugin {alias} requires Impasto {minimum} or later");
        }

        let mut rust_features = plugin.rust.features;
        if let Some(enabled_features) = options.and_then(|opts| opts.enabled.as_ref()) {
            for feature in enabled_features {
                if let Some(cargo) = plugin.rust.optional_features.get(feature) {
                    rust_features.extend(cargo.iter().cloned());
                }
            }
        }

        let platform_cfg = match target {
            TargetPlatform::Macos => plugin.macos,
            TargetPlatform::Ios => plugin.ios,
            TargetPlatform::Android => plugin.android,
            TargetPlatform::Ohos => plugin.ohos,
        };
        let mut selected = platform_cfg.select_features(target_str, app, options)?;
        if let Some(extra) = required.get(alias) {
            for feature in extra {
                if !platform_cfg.features.contains_key(feature) {
                    bail!("Dependency {cargo_name} has no {target_str} feature {feature}");
                }
            }
            selected
                .get_or_insert_with(BTreeSet::new)
                .extend(extra.iter().cloned());
        }

        let mut plugin_platform = Platform::default();
        plugin_platform
            .add_project(
                platform_cfg,
                &root,
                target_str,
                &cargo_name,
                options,
                selected.clone(),
            )
            .with_context(|| format!("Merge {target_str} settings for plugin {alias}"))?;

        let permission_rules = plugin_platform
            .permission_rules
            .remove(&cargo_name)
            .unwrap_or_default();
        let permission_attribute_rules = plugin_platform
            .permission_attribute_rules
            .remove(&cargo_name)
            .unwrap_or_default();
        aggregate_platform
            .usage_description_keys
            .extend(plugin_platform.usage_description_keys.iter().cloned());
        aggregate_platform
            .required_entitlements
            .extend(plugin_platform.required_entitlements.iter().cloned());
        aggregate_platform
            .android_permissions
            .extend(plugin_platform.android_permissions.iter().cloned());
        if !permission_attribute_rules.is_empty() {
            aggregate_platform
                .permission_attribute_rules
                .insert(pkg_id.0.clone(), permission_attribute_rules.clone());
        }

        let platform_project = match plugin_platform.projects.into_iter().next() {
            Some(project) => {
                if !seen_platform_packages.insert(project.package.clone()) {
                    bail!("Duplicate platform plugin package {}", project.package);
                }
                let project_ref = match target {
                    TargetPlatform::Android => {
                        if !seen_gradle_modules.insert(project.gradle_module.clone()) {
                            bail!("Duplicate Gradle module {}", project.gradle_module);
                        }
                        PlatformProjectRef::Android(AndroidProjectSpec {
                            path: project.path,
                            package: project.package,
                            gradle_module: project.gradle_module,
                            module: project.module,
                            plugin_class: project.plugin_class,
                        })
                    }
                    TargetPlatform::Ios | TargetPlatform::Macos => {
                        let plugin_class = project.plugin_class.with_context(|| {
                            format!("Apple plugin {alias} is missing plugin_class")
                        })?;
                        PlatformProjectRef::Darwin(DarwinProjectSpec {
                            path: project.path,
                            package: project.package,
                            module: project.module,
                            plugin_class,
                            prepare: project.prepare,
                            background_modes: project.background_modes,
                            swift_features: project.swift_features,
                        })
                    }
                    TargetPlatform::Ohos => PlatformProjectRef::Ohos(OhosProjectSpec {
                        path: project.path,
                        package: project.package,
                        module: project.module,
                        plugin_class: project.plugin_class,
                    }),
                };
                platform_projects.insert(pkg_id.clone(), project_ref.clone());
                Some(project_ref)
            }
            None => None,
        };

        native_dependencies.insert(
            cargo_name.clone(),
            dependency
                .dependencies
                .iter()
                .map(|name| crate_name(name))
                .collect(),
        );
        registration_order.push(pkg_id.clone());
        packages.insert(
            pkg_id.clone(),
            ResolvedPackage {
                id: pkg_id,
                root,
                enabled_for_target: true,
                is_app_local: false,
                rust_crate: Some(RustCrateSpec {
                    path: cargo_root,
                    name: cargo_name,
                    features: rust_features,
                }),
                platform_project,
                features: selected.unwrap_or_default(),
                usage_description_keys: plugin_platform.usage_description_keys,
                required_entitlements: plugin_platform.required_entitlements,
                permission_rules,
                permission_attribute_rules,
                js_entries: pkg_js_entries,
                disabled_entries: pkg_disabled_entries,
            },
        );
    }

    aggregate_platform.resolve_permission_attributes()?;

    if let Some(native) = &app.native {
        let (path, name) = cargo_package(&under(&app.root, &native.path)?)?;
        if installed_crates.contains(&name) || name == "impasto" {
            bail!("App Rust crate name {name} conflicts with an installed plugin");
        }
        watch_roots.insert(path.clone());
        // Preserve resolution.rs:208-216 semantics: app-local Rust crate is
        // allowed to depend on all installed plugin crates.
        native_dependencies.insert(name.clone(), installed_crates);
        let app_pkg_id = PackageId::app_local(&name);
        package_dependencies.insert(app_pkg_id.clone(), BTreeSet::new());
        registration_order.push(app_pkg_id.clone());
        packages.insert(
            app_pkg_id.clone(),
            ResolvedPackage {
                id: app_pkg_id,
                root: path.clone(),
                enabled_for_target: true,
                is_app_local: true,
                rust_crate: Some(RustCrateSpec {
                    path,
                    name,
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
            },
        );
    }

    validate_platform(app, target_str, &aggregate_platform)?;

    let mut graph = ResolvedGraph {
        schema_version: RESOLVED_GRAPH_SCHEMA_VERSION,
        graph_digest: String::new(),
        target,
        sdk_fingerprint: sdk_fingerprint.to_owned(),
        packages,
        package_dependencies,
        native_dependencies,
        platform_projects,
        registration_order,
        js_entries,
        disabled_entries,
        watch_roots: watch_roots.into_iter().collect(),
    };
    graph.refresh_digest()?;
    Ok(graph)
}

fn sha256_hex(bytes: &[u8]) -> String {
    use std::fmt::Write as _;

    let mut hex = String::with_capacity(64);
    for byte in Sha256::digest(bytes) {
        let _ = write!(hex, "{byte:02x}");
    }
    hex
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn target_platform_round_trips() -> Result<()> {
        for (raw, expected) in [
            ("android", TargetPlatform::Android),
            ("ios", TargetPlatform::Ios),
            ("macos", TargetPlatform::Macos),
        ] {
            let parsed = TargetPlatform::parse(raw)?;
            assert_eq!(parsed, expected);
            assert_eq!(parsed.as_str(), raw);
            let json = serde_json::to_string(&parsed)?;
            assert_eq!(json, format!("\"{raw}\""));
            assert_eq!(serde_json::from_str::<TargetPlatform>(&json)?, parsed);
        }
        assert!(TargetPlatform::parse("windows").is_err());
        Ok(())
    }

    #[test]
    fn resolve_graph_keys_platform_projects_and_permissions_by_package_id() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let packages = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../packages");
        let camera_path = packages.join("camera");
        let permissions_path = packages.join("permissions");
        fs::create_dir(dir.path().join("src"))?;
        fs::write(dir.path().join("src/main.tsx"), "")?;
        fs::write(
            dir.path().join("app.toml"),
            format!(
                r#"
name = "graph-fixture"
version = "1.0.0"
targets = ["android", "ios"]

[dependencies]
"@impasto/camera" = {{ path = {:?} }}
"@impasto/permissions" = {{ path = {:?} }}

[plugins."@impasto/permissions"]
enabled = ["camera"]
"#,
                camera_path.display(),
                permissions_path.display(),
            ),
        )?;
        let app = App::load(dir.path())?;
        let graph = resolve_graph(&app, "sdk-test", TargetPlatform::Android)?;
        let camera_id = PackageId("@impasto/camera".to_owned());
        let perms_id = PackageId("@impasto/permissions".to_owned());

        assert_eq!(graph.schema_version, RESOLVED_GRAPH_SCHEMA_VERSION);
        assert_eq!(graph.graph_digest.len(), 64);
        assert_eq!(graph.graph_digest, graph.compute_digest()?);
        assert!(graph.platform_projects.contains_key(&camera_id));
        assert!(graph.platform_projects.contains_key(&perms_id));
        assert!(graph.registration_order.contains(&camera_id));
        assert!(graph.registration_order.contains(&perms_id));
        assert!(
            graph.packages[&camera_id]
                .permission_rules
                .contains_key("android.permission.CAMERA")
        );
        assert!(
            graph.packages[&perms_id]
                .permission_rules
                .contains_key("android.permission.CAMERA")
        );
        Ok(())
    }
}
