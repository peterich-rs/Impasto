//! Cross-language request, invocation, plan view, output, and receipt contracts.
#![allow(dead_code, reason = "staged for subsequent toolchain PRs")]

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::plugins::graph::TargetPlatform;

pub const CONTRACT_SCHEMA_VERSION: u32 = 1;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ScriptMode {
    Development,
    Debug,
    Release,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum LockfilePolicy {
    Update,
    Frozen,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum NetworkPolicy {
    Online,
    Offline,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ResolutionPolicy {
    pub lockfile: LockfilePolicy,
    pub network: NetworkPolicy,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum AndroidArtifactKind {
    Apk,
    Appbundle,
    Aar,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum IosArtifactKind {
    App,
    Archive,
    Ipa,
    Xcframework,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum MacosArtifactKind {
    App,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "platform", content = "kind", rename_all = "camelCase")]
pub enum ArtifactSpec {
    Bundle,
    Android(AndroidArtifactKind),
    Ios(IosArtifactKind),
    Macos(MacosArtifactKind),
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BuildRequest {
    pub app_root: PathBuf,
    pub target: Option<TargetPlatform>,
    pub artifact: ArtifactSpec,
    pub script_mode: ScriptMode,
    pub flavor: Option<String>,
    pub entry: Option<PathBuf>,
    #[serde(default)]
    pub defines: BTreeMap<String, String>,
    pub resolution: ResolutionPolicy,
    #[serde(default)]
    pub abis: Vec<String>,
    #[serde(default)]
    pub simulator: bool,
    #[serde(default)]
    pub trace: bool,
    #[serde(default)]
    pub verbose: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PlanRefPath {
    pub plan_id: String,
    pub path: PathBuf,
    pub plan_digest: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OutputLayout {
    pub assets_dir: PathBuf,
    pub jni_libs_dir: Option<PathBuf>,
    pub link_dir: Option<PathBuf>,
    pub contract_path: PathBuf,
    pub depfile_path: Option<PathBuf>,
    pub symbols_dir: Option<PathBuf>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AndroidInvocation {
    pub variant: String,
    pub build_type: String,
    pub abis: Vec<String>,
    pub min_sdk: u32,
    pub compile_sdk: u32,
    pub ndk_dir: Option<PathBuf>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct IosInvocation {
    pub configuration: String,
    pub sdk_name: String,
    pub archs: Vec<String>,
    pub min_ios: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MacosInvocation {
    pub configuration: String,
    pub archs: Vec<String>,
    pub min_macos: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "platform", rename_all = "camelCase")]
pub enum NativeTarget {
    Android(AndroidInvocation),
    Ios(IosInvocation),
    Macos(MacosInvocation),
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NativeInvocation {
    pub plan: PlanRefPath,
    pub script_mode: ScriptMode,
    pub target: NativeTarget,
    pub output: OutputLayout,
    #[serde(default)]
    pub trace: bool,
    #[serde(default)]
    pub verbose: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct IncludedModuleSpec {
    pub package_id: String,
    pub name: String,
    pub path: PathBuf,
    pub gradle_module: Option<String>,
    pub package: Option<String>,
    pub plugin_class: Option<String>,
    pub generated: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SettingsModulesManifest {
    pub schema_version: u32,
    pub plan_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sdk_fingerprint: Option<String>,
    pub modules: Vec<IncludedModuleSpec>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AndroidPlanView {
    pub schema_version: u32,
    pub plan_id: String,
    pub config_digest: String,
    pub sdk_fingerprint: String,
    pub flavor: Option<String>,
    pub script_mode: ScriptMode,
    pub modules: Vec<IncludedModuleSpec>,
    pub permissions: BTreeSet<String>,
    pub permissions_module: Option<IncludedModuleSpec>,
    pub branding_module: Option<IncludedModuleSpec>,
    pub registration_order: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DarwinPlanView {
    pub schema_version: u32,
    pub plan_id: String,
    pub config_digest: String,
    pub sdk_fingerprint: String,
    pub target: TargetPlatform,
    pub flavor: Option<String>,
    pub script_mode: ScriptMode,
    pub swift_package_dir: PathBuf,
    pub modules: Vec<IncludedModuleSpec>,
    pub usage_description_keys: BTreeSet<String>,
    pub required_entitlements: BTreeSet<String>,
    pub background_modes: BTreeSet<String>,
    pub registration_order: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LocalBinding {
    pub schema_version: u32,
    pub sdk_root: PathBuf,
    pub cli_path: PathBuf,
    pub app_root: PathBuf,
    pub plan_path: PathBuf,
    pub target: TargetPlatform,
    pub bound_at_digest: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProducedFile {
    pub path: PathBuf,
    pub role: String,
    pub sha256: String,
    pub size_bytes: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FrameworkOutputs {
    pub schema_version: u32,
    pub plan_id: String,
    pub script_mode: ScriptMode,
    pub target: TargetPlatform,
    pub packaged_script: PathBuf,
    pub installed_contract: PathBuf,
    pub assets_dir: PathBuf,
    pub native_libs: Vec<ProducedFile>,
    pub linker_flags: Vec<String>,
    pub depfile: Option<PathBuf>,
    pub files: Vec<ProducedFile>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ArtifactReceipt {
    pub schema_version: u32,
    pub plan_id: String,
    pub target: TargetPlatform,
    pub artifact: ArtifactSpec,
    pub script_mode: ScriptMode,
    pub application_id: String,
    pub flavor: Option<String>,
    pub archs: Vec<String>,
    pub signed: bool,
    pub packaged_script: PathBuf,
    pub installed_contract: PathBuf,
    pub symbols_path: Option<PathBuf>,
    pub outputs: Vec<ProducedFile>,
}

#[cfg(test)]
mod tests {
    use anyhow::Result;
    use serde::Serialize;
    use serde::de::DeserializeOwned;

    use super::*;

    fn assert_golden_round_trip<T>(raw: &str) -> Result<T>
    where
        T: DeserializeOwned + Serialize,
    {
        let expected: serde_json::Value = serde_json::from_str(raw)?;
        assert_eq!(
            expected["schemaVersion"],
            serde_json::json!(CONTRACT_SCHEMA_VERSION)
        );
        let parsed: T = serde_json::from_str(raw)?;
        let reserialized = serde_json::to_value(&parsed)?;
        assert_eq!(reserialized, expected);
        Ok(parsed)
    }

    #[test]
    fn golden_contract_fixtures_round_trip_with_exact_camel_case_keys() -> Result<()> {
        let android: AndroidPlanView = assert_golden_round_trip(include_str!(
            "../../tests/fixtures/toolchain/android-plan-v1.json"
        ))?;
        assert_eq!(android.script_mode, ScriptMode::Release);

        let darwin: DarwinPlanView = assert_golden_round_trip(include_str!(
            "../../tests/fixtures/toolchain/darwin-plan-v1.json"
        ))?;
        assert_eq!(darwin.target, TargetPlatform::Ios);

        let binding: LocalBinding = assert_golden_round_trip(include_str!(
            "../../tests/fixtures/toolchain/local-binding-v1.json"
        ))?;
        assert_eq!(binding.target, TargetPlatform::Android);

        let outputs: FrameworkOutputs = assert_golden_round_trip(include_str!(
            "../../tests/fixtures/toolchain/framework-outputs-v1.json"
        ))?;
        assert_eq!(outputs.script_mode, ScriptMode::Release);

        let receipt: ArtifactReceipt = assert_golden_round_trip(include_str!(
            "../../tests/fixtures/toolchain/artifact-receipt-v1.json"
        ))?;
        assert_eq!(
            receipt.artifact,
            ArtifactSpec::Android(AndroidArtifactKind::Apk)
        );
        assert_eq!(receipt.script_mode, ScriptMode::Release);
        Ok(())
    }
}
