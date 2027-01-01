//! Single source of truth for CLI, SDK, and native toolchain compatibility.
#![allow(dead_code, reason = "staged for subsequent toolchain PRs")]

use std::fs;
use std::path::Path;

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};

use super::sdk::ResolvedSdk;

pub const COMPAT_SCHEMA_VERSION: u32 = 1;
const EMBEDDED_COMPAT_JSON: &str = include_str!("../../compat.json");

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CompatibilityManifest {
    pub schema_version: u32,
    pub cli_version: String,
    pub plan_schema_version: u32,
    pub template_version: u32,
    pub rust_msrv: String,
    pub java: JavaCompat,
    pub gradle: VersionRange,
    pub agp: AgpCompat,
    pub kotlin: VersionRange,
    pub android: AndroidCompat,
    pub apple: AppleCompat,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct JavaCompat {
    pub min: u32,
    pub recommended: u32,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VersionRange {
    pub min: String,
    pub recommended: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgpCompat {
    pub min: String,
    pub max_exclusive: String,
    pub recommended: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AndroidCompat {
    pub compile_sdk: u32,
    pub target_sdk: u32,
    pub min_sdk: u32,
    pub ndk: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AppleCompat {
    pub xcode_min: String,
    pub ios_min: String,
    pub macos_min: String,
    pub swift_tools: String,
}

impl CompatibilityManifest {
    /// Load the compatibility manifest embedded in this CLI binary.
    pub fn embedded() -> Result<Self> {
        parse_and_validate(EMBEDDED_COMPAT_JSON, "embedded compat.json")
    }

    /// Load the compatibility manifest from an SDK checkout/archive when present,
    /// otherwise falling back to the embedded CLI manifest.
    pub fn load_for_sdk(sdk: &ResolvedSdk) -> Result<Self> {
        let mut candidates = vec![sdk.framework.join("crates/cli/compat.json")];
        if let Some(tools) = &sdk.tools {
            candidates.push(tools.join("compat.json"));
        }
        for path in candidates {
            if path.is_file() {
                return load_from_path(&path);
            }
        }
        Self::embedded()
    }
}

fn load_from_path(path: &Path) -> Result<CompatibilityManifest> {
    let text = fs::read_to_string(path).with_context(|| format!("Read {}", path.display()))?;
    parse_and_validate(&text, &path.display().to_string())
}

fn parse_and_validate(raw: &str, source: &str) -> Result<CompatibilityManifest> {
    let manifest: CompatibilityManifest =
        serde_json::from_str(raw).with_context(|| format!("Parse {source}"))?;
    if manifest.schema_version != COMPAT_SCHEMA_VERSION {
        bail!(
            "Unsupported compatibility manifest schemaVersion {} in {source} (expected {COMPAT_SCHEMA_VERSION})",
            manifest.schema_version
        );
    }
    Ok(manifest)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::project::sdk::SdkOrigin;

    #[test]
    fn embedded_compat_manifest_matches_expected_contract() -> Result<()> {
        let manifest = CompatibilityManifest::embedded()?;
        assert_eq!(manifest.schema_version, COMPAT_SCHEMA_VERSION);
        assert_eq!(manifest.cli_version, env!("CARGO_PKG_VERSION"));
        assert_eq!(manifest.plan_schema_version, 1);
        assert_eq!(manifest.template_version, 1);
        assert_eq!(manifest.rust_msrv, env!("CARGO_PKG_RUST_VERSION"));
        assert_eq!(manifest.rust_msrv, "1.97");
        assert_eq!(manifest.java.min, 17);
        assert_eq!(manifest.gradle.min, "8.11.1");
        assert_eq!(manifest.agp.min, "8.7.0");
        assert_eq!(manifest.agp.max_exclusive, "10.0.0");
        assert_eq!(manifest.agp.recommended, "8.7.3");
        assert_eq!(manifest.kotlin.min, "2.1.0");
        assert_eq!(manifest.kotlin.recommended, "2.1.21");
        assert_eq!(manifest.android.compile_sdk, 35);
        assert_eq!(manifest.android.target_sdk, 35);
        assert_eq!(manifest.android.min_sdk, 26);
        assert_eq!(manifest.android.ndk, "28.2.13676358");
        assert_eq!(manifest.apple.xcode_min, "15.0");
        assert_eq!(manifest.apple.ios_min, "15.0");
        assert_eq!(manifest.apple.macos_min, "13.0");
        assert_eq!(manifest.apple.swift_tools, "5.9");

        let reserialized = serde_json::to_value(&manifest)?;
        let expected: serde_json::Value = serde_json::from_str(EMBEDDED_COMPAT_JSON)?;
        assert_eq!(reserialized, expected);
        Ok(())
    }

    #[test]
    fn load_for_sdk_prefers_sdk_file_and_falls_back_to_embedded() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let sdk = ResolvedSdk {
            framework: dir.path().join("framework"),
            tools: None,
            origin: SdkOrigin::Env,
        };
        assert_eq!(
            CompatibilityManifest::load_for_sdk(&sdk)?,
            CompatibilityManifest::embedded()?
        );

        let compat_path = sdk.framework.join("crates/cli/compat.json");
        fs::create_dir_all(compat_path.parent().context("parent")?)?;
        let mut custom = CompatibilityManifest::embedded()?;
        custom.android.ndk = "29.0.0".to_owned();
        fs::write(&compat_path, serde_json::to_string_pretty(&custom)?)?;
        assert_eq!(CompatibilityManifest::load_for_sdk(&sdk)?, custom);

        custom.schema_version = 99;
        fs::write(&compat_path, serde_json::to_string_pretty(&custom)?)?;
        assert!(CompatibilityManifest::load_for_sdk(&sdk).is_err());
        Ok(())
    }
}
