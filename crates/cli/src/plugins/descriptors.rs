//! Serializable build descriptors and immutable descriptor snapshots.
#![allow(dead_code, reason = "staged for subsequent toolchain PRs")]

use std::collections::BTreeMap;
use std::path::PathBuf;

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};

use super::graph::{PackageId, ResolvedGraph, TargetPlatform};
use super::{Descriptor, PermissionMethod};

pub const DESCRIPTOR_SNAPSHOT_SCHEMA_VERSION: u32 = 1;

/// Full internal build descriptor for a native JS module.
///
/// Unlike legacy `Descriptor`, `selectable_exports` is explicitly serialized
/// so snapshot round-trips preserve selection semantics.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BuildDescriptor {
    #[serde(default = "super::default_plugin_abi_version")]
    pub abi_version: u32,
    pub name: String,
    pub specifier: String,
    pub package_id: PackageId,
    pub crate_name: String,
    pub typescript: String,
    pub exports: Vec<String>,
    #[serde(default)]
    pub export_abi: BTreeMap<String, String>,
    pub selectable_exports: bool,
}

impl BuildDescriptor {
    /// Convert a legacy exporter `Descriptor` into a `BuildDescriptor`.
    pub fn from_descriptor(desc: &Descriptor, package_id: PackageId) -> Self {
        Self {
            abi_version: desc.abi_version,
            name: desc.name.clone(),
            specifier: desc.specifier.clone(),
            package_id,
            crate_name: desc.owner.clone(),
            typescript: desc.typescript.clone(),
            exports: desc.exports.clone(),
            export_abi: desc.export_abi.clone(),
            selectable_exports: desc.selectable_exports,
        }
    }

    /// Convert this `BuildDescriptor` back into a legacy `Descriptor`.
    pub fn to_descriptor(&self) -> Descriptor {
        Descriptor {
            abi_version: self.abi_version,
            name: self.name.clone(),
            specifier: self.specifier.clone(),
            typescript: self.typescript.clone(),
            exports: self.exports.clone(),
            owner: self.crate_name.clone(),
            export_abi: self.export_abi.clone(),
            export_signatures: BTreeMap::new(),
            selectable_exports: self.selectable_exports,
        }
    }
}

/// Immutable snapshot of all described native modules and resolved permission rules.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DescriptorSnapshot {
    pub schema_version: u32,
    pub target: TargetPlatform,
    pub inputs_digest: String,
    pub modules: Vec<BuildDescriptor>,
    pub resolved_permission_rules: BTreeMap<PackageId, BTreeMap<String, Vec<PermissionMethod>>>,
    pub watch_roots: Vec<PathBuf>,
}

/// Build a `DescriptorSnapshot` from a resolved graph and full `BuildDescriptor`s.
///
/// Validates every plugin permission method against `modules` and populates
/// `PermissionMethod::object_export` so selection needs no further lookups.
pub(crate) fn build_descriptor_snapshot(
    graph: &ResolvedGraph,
    modules: Vec<BuildDescriptor>,
    inputs_digest: String,
    watch_roots: Vec<PathBuf>,
) -> Result<DescriptorSnapshot> {
    let mut resolved_permission_rules = BTreeMap::new();
    for (pkg_id, pkg) in &graph.packages {
        if !pkg.enabled_for_target || pkg.permission_rules.is_empty() {
            continue;
        }
        let mut pkg_rules = BTreeMap::new();
        for (permission, methods) in &pkg.permission_rules {
            let mut resolved_methods = Vec::with_capacity(methods.len());
            for method in methods {
                let module = modules
                    .iter()
                    .find(|module| {
                        module.package_id == *pkg_id
                            && module.specifier == method.specifier
                            && module.exports.contains(&method.export)
                    })
                    .with_context(|| {
                        format!(
                            "{pkg_id}: {permission} refers to undeclared native export {}#{}",
                            method.specifier, method.export
                        )
                    })?;
                let mut resolved = method.clone();
                resolved.object_export = module
                    .exports
                    .contains(&module.name)
                    .then(|| module.name.clone());
                resolved_methods.push(resolved);
            }
            pkg_rules.insert(permission.clone(), resolved_methods);
        }
        resolved_permission_rules.insert(pkg_id.clone(), pkg_rules);
    }

    Ok(DescriptorSnapshot {
        schema_version: DESCRIPTOR_SNAPSHOT_SCHEMA_VERSION,
        target: graph.target,
        inputs_digest,
        modules,
        resolved_permission_rules,
        watch_roots,
    })
}

/// Bridge legacy `Descriptor` slices into a `DescriptorSnapshot` using the
/// graph's explicit `crate_name -> PackageId` mapping.
pub(crate) fn build_descriptor_snapshot_from_descriptors(
    graph: &ResolvedGraph,
    descriptors: &[Descriptor],
    inputs_digest: String,
    watch_roots: Vec<PathBuf>,
) -> Result<DescriptorSnapshot> {
    let crate_to_pkg = graph
        .packages
        .iter()
        .filter_map(|(pkg_id, pkg)| {
            pkg.rust_crate
                .as_ref()
                .map(|spec| (spec.name.as_str(), pkg_id.clone()))
        })
        .collect::<BTreeMap<_, _>>();

    let modules = descriptors
        .iter()
        .map(|desc| {
            let pkg_id = crate_to_pkg
                .get(desc.owner.as_str())
                .cloned()
                .with_context(|| {
                    format!(
                        "Descriptor {} references unknown Rust crate {}",
                        desc.specifier, desc.owner
                    )
                })?;
            Ok(BuildDescriptor::from_descriptor(desc, pkg_id))
        })
        .collect::<Result<Vec<_>>>()?;

    build_descriptor_snapshot(graph, modules, inputs_digest, watch_roots)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn build_descriptor_preserves_selectable_exports_across_json() -> Result<()> {
        let descriptor = BuildDescriptor {
            abi_version: impasto::PLUGIN_ABI_VERSION,
            name: "Audio".to_owned(),
            specifier: "@impasto/audio/native".to_owned(),
            package_id: PackageId("@impasto/audio".to_owned()),
            crate_name: "impasto-audio".to_owned(),
            typescript: "export function play(): void;".to_owned(),
            exports: vec!["play".to_owned(), "record".to_owned()],
            export_abi: BTreeMap::from([
                ("play".to_owned(), "abi-play".to_owned()),
                ("record".to_owned(), "abi-record".to_owned()),
            ]),
            selectable_exports: true,
        };
        let value = serde_json::to_value(&descriptor)?;
        assert_eq!(
            value["abiVersion"],
            serde_json::json!(impasto::PLUGIN_ABI_VERSION)
        );
        assert_eq!(value["selectableExports"], serde_json::json!(true));
        assert_eq!(value["packageId"], serde_json::json!("@impasto/audio"));
        assert_eq!(value["crateName"], serde_json::json!("impasto-audio"));

        let decoded: BuildDescriptor = serde_json::from_value(value)?;
        assert_eq!(decoded, descriptor);
        assert!(decoded.selectable_exports);

        let legacy = decoded.to_descriptor();
        let restored = BuildDescriptor::from_descriptor(&legacy, descriptor.package_id.clone());
        assert_eq!(restored, descriptor);
        Ok(())
    }
}
