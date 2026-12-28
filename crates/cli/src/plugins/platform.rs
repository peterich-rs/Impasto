//! Merges platform projects and validates native permission mappings.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use anyhow::{Context, Result, bail};

use super::{
    AndroidPermissionAttributes, Descriptor, NativeProject, PermissionMethod, Platform,
    PlatformProject, SwiftFeature, under, valid_package_name,
};
use crate::project::app::{App, PluginOptions};

impl Platform {
    pub(super) fn resolve_permission_attributes(&mut self) -> Result<()> {
        use std::collections::btree_map::Entry;

        let mut attributes = BTreeMap::new();
        for (permission, rule) in self.permission_attribute_rules.values().flatten() {
            if !self.android_permissions.contains(permission) {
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
        self.android_permission_attributes = attributes;
        Ok(())
    }

    pub(super) fn permissions_for(
        &self,
        linked: &javascript::bundler::Bundle,
        dependencies: &BTreeSet<String>,
        retained: &BTreeSet<String>,
    ) -> BTreeSet<String> {
        self.permission_rules
            .iter()
            .filter(|(owner, _)| retained.contains(*owner))
            .flat_map(|(owner, rules)| {
                rules.iter().filter_map(move |(permission, methods)| {
                    let required = dependencies.contains(owner)
                        || methods.is_empty()
                        || methods.iter().any(|method| {
                            linked
                                .native_use
                                .get(&method.specifier)
                                .is_some_and(|names| {
                                    names.as_ref().is_none_or(|names| {
                                        names.contains("default")
                                            || names.contains(&method.export)
                                            || method
                                                .object_export
                                                .as_ref()
                                                .is_some_and(|name| names.contains(name))
                                    })
                                })
                        });
                    required.then(|| permission.clone())
                })
            })
            .collect()
    }

    pub(super) fn resolve_permission_methods(&mut self, modules: &[Descriptor]) -> Result<()> {
        for (owner, rules) in &mut self.permission_rules {
            for (permission, methods) in rules {
                for method in methods {
                    let module = modules
                        .iter()
                        .find(|module| {
                            module.owner == *owner
                                && module.specifier == method.specifier
                                && module.exports.contains(&method.export)
                        })
                        .with_context(|| {
                            format!(
                                "{owner}: {permission} refers to undeclared native export {}#{}",
                                method.specifier, method.export
                            )
                        })?;
                    method.object_export = module
                        .exports
                        .contains(&module.name)
                        .then(|| module.name.clone());
                }
            }
        }
        Ok(())
    }

    pub(super) fn add_project(
        &mut self,
        mut project: PlatformProject,
        root: &Path,
        target: &str,
        cargo_name: &str,
        options: Option<&PluginOptions>,
        features: Option<BTreeSet<String>>,
    ) -> Result<()> {
        let mut background_modes = BTreeSet::new();
        let mut swift_features = BTreeMap::new();
        for feature in features.iter().flatten() {
            let config = &project.features[feature];
            if !config.background_modes.is_empty()
                && (target != "ios" || config.background_modes.iter().any(|mode| !identifier(mode)))
            {
                bail!("Invalid iOS background mode {feature}");
            }
            background_modes.extend(config.background_modes.iter().cloned());
            project
                .usage_description_keys
                .extend(config.usage_description_keys.clone());
            project
                .required_entitlements
                .extend(config.required_entitlements.clone());
            if !matches!(target, "android" | "ohos") {
                let product = config
                    .product
                    .as_ref()
                    .context("Swift feature is missing its product")?;
                let module = config.module.as_ref().unwrap_or(product);
                let registrar = config
                    .registrar
                    .as_ref()
                    .context("Swift feature is missing its registrar")?;
                if !valid_package_name(product) || !identifier(module) || !identifier(registrar) {
                    bail!("Invalid Swift feature {feature}");
                }
                swift_features.insert(
                    (product.to_owned(), module.to_owned(), registrar.to_owned()),
                    SwiftFeature {
                        product: product.to_owned(),
                        module: module.to_owned(),
                        registrar: registrar.to_owned(),
                    },
                );
            }
        }
        for (permission, rule) in project.permission_rules {
            if target != "android" || !valid_permission(&permission) {
                bail!("Invalid Android permission {permission}");
            }
            if rule.max_sdk == Some(0)
                || rule
                    .max_sdk_by_feature
                    .values()
                    .any(|maximum| *maximum == 0)
                || rule
                    .uses_permission_flags
                    .iter()
                    .any(|flag| flag != "neverForLocation")
            {
                bail!("Invalid attributes for Android permission {permission}");
            }
            if rule
                .feature
                .iter()
                .chain(&rule.features)
                .chain(rule.max_sdk_by_feature.keys())
                .any(|name| !project.features.contains_key(name))
            {
                bail!("Android permission {permission} refers to an unknown feature");
            }
            let selected = rule
                .feature
                .iter()
                .chain(&rule.features)
                .filter(|name| {
                    features
                        .as_ref()
                        .is_none_or(|features| features.contains(*name))
                })
                .collect::<Vec<_>>();
            if selected.is_empty() && (rule.feature.is_some() || !rule.features.is_empty()) {
                continue;
            }
            project.permissions.entry(permission.clone()).or_default();
            let attributes = AndroidPermissionAttributes {
                max_sdk: rule.max_sdk.or_else(|| {
                    selected
                        .into_iter()
                        .map(|name| rule.max_sdk_by_feature.get(name).copied())
                        .collect::<Option<Vec<_>>>()?
                        .into_iter()
                        .max()
                }),
                uses_permission_flags: if options
                    .is_some_and(|options| options.android_bluetooth_never_for_location)
                {
                    rule.uses_permission_flags
                } else {
                    BTreeSet::new()
                },
            };
            if attributes != AndroidPermissionAttributes::default() {
                self.permission_attribute_rules
                    .entry(cargo_name.into())
                    .or_default()
                    .insert(permission, attributes);
            }
        }
        for (permission, methods) in project.permissions {
            if target != "android" || !valid_permission(&permission) {
                bail!("Invalid Android permission {permission}");
            }
            let methods = methods
                .into_iter()
                .map(|method| {
                    let (specifier, export) = method.rsplit_once('#').with_context(|| {
                        format!("Methods for {permission} must use module#export format")
                    })?;
                    Ok(PermissionMethod {
                        specifier: specifier.into(),
                        export: export.into(),
                        object_export: None,
                    })
                })
                .collect::<Result<Vec<_>>>()?;
            self.android_permissions.insert(permission.clone());
            self.permission_rules
                .entry(cargo_name.into())
                .or_default()
                .insert(permission, methods);
        }
        self.usage_description_keys
            .extend(project.usage_description_keys);
        self.required_entitlements
            .extend(project.required_entitlements);
        let Some(path) = project.path else {
            if project.package.is_some()
                || project.module.is_some()
                || project.plugin_class.is_some()
                || project.prepare.is_some()
            {
                bail!("Platform plugin registration requires a path");
            }
            return Ok(());
        };
        let path = under(root, &path)?;
        let package = project
            .package
            .context("Platform plugins must declare a package")?;
        let plugin_class = project.plugin_class;
        if project
            .prepare
            .as_deref()
            .is_some_and(|method| target != "ios" || !identifier(method))
        {
            bail!("Invalid iOS launch method");
        }
        let module = project.module.unwrap_or_else(|| package.clone());
        if plugin_class
            .as_deref()
            .is_some_and(|name| !identifier(name))
            || (!matches!(target, "android" | "ohos") && plugin_class.is_none())
            || (target == "android" && !package.split('.').all(identifier))
            || (!matches!(target, "android" | "ohos")
                && (!identifier(&module) || !valid_package_name(&package)))
        {
            bail!("Invalid platform plugin package, module, or registrar name");
        }
        let required = match target {
            "android" => "build.gradle.kts",
            "ohos" => "oh-package.json5",
            _ => "Package.swift",
        };
        if !path.join(required).is_file() {
            bail!("Missing {}", path.join(required).display());
        }
        if self.projects.iter().any(|item| item.package == package) {
            bail!("Duplicate platform plugin package {package}");
        }
        let gradle_module = cargo_name.replace('-', "_");
        if target == "android"
            && self
                .projects
                .iter()
                .any(|project| project.gradle_module == gradle_module)
        {
            bail!("Duplicate Gradle module {gradle_module}");
        }
        self.projects.push(NativeProject {
            path,
            package,
            gradle_module,
            module,
            plugin_class,
            prepare: project.prepare,
            background_modes,
            features,
            swift_features: swift_features.into_values().collect(),
        });
        Ok(())
    }
}

impl PlatformProject {
    pub(super) fn select_features(
        &self,
        target: &str,
        app: &App,
        options: Option<&PluginOptions>,
    ) -> Result<Option<BTreeSet<String>>> {
        if self.features.is_empty() {
            return Ok(None);
        }
        if let Some(features) = options.and_then(|options| options.enabled.as_ref()) {
            return Ok(Some(
                features
                    .iter()
                    .filter(|name| self.features.contains_key(*name))
                    .cloned()
                    .collect(),
            ));
        }
        let mut selected = BTreeSet::new();
        for (name, feature) in &self.features {
            let (usage, entitlements) = match target {
                "ios" => (&app.ios.usage_descriptions, &app.ios.entitlements),
                "macos" => (&app.macos.usage_descriptions, &app.macos.entitlements),
                "android" => {
                    if feature.default
                        || (!feature.infer_permissions.is_empty()
                            && feature
                                .infer_permissions
                                .iter()
                                .all(|name| app.android.permissions.contains(name)))
                    {
                        selected.insert(name.clone());
                    }
                    continue;
                }
                "ohos" => {
                    if feature.default
                        || (!feature.infer_permissions.is_empty()
                            && feature
                                .infer_permissions
                                .iter()
                                .all(|name| app.ohos.permissions.contains(name)))
                    {
                        selected.insert(name.clone());
                    }
                    continue;
                }
                _ => bail!("Unknown platform {target}"),
            };
            if feature.default
                || (!feature.usage_description_keys.is_empty()
                    && feature
                        .usage_description_keys
                        .iter()
                        .all(|key| usage.contains_key(key))
                    && feature
                        .required_entitlements
                        .iter()
                        .all(|key| entitlements.get(key) == Some(&true)))
            {
                selected.insert(name.clone());
            }
        }
        Ok(Some(selected))
    }
}

fn identifier(value: &str) -> bool {
    value.starts_with(|ch: char| ch.is_ascii_alphabetic() || ch == '_')
        && value
            .bytes()
            .all(|ch| ch.is_ascii_alphanumeric() || ch == b'_')
}

fn valid_permission(value: &str) -> bool {
    value.contains('.')
        && value.split('.').all(|part| {
            !part.is_empty()
                && part
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_')
        })
}
