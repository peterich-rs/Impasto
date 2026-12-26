//! Immutable assembly plans, leases, and garbage collection.
#![allow(dead_code, reason = "staged for subsequent toolchain PRs")]

use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};

use crate::plugins::generated;
use crate::plugins::graph::TargetPlatform;
use crate::plugins::select::{SelectionResult, format_native_exports_env};
use crate::project::app::App;
use crate::project::file_lock::{self, FileLock, LockKind};
use crate::workflow::plan::{
    CollectionReport, collect_referenced_plan_ids, locate_impasto_dir, publication_lock_path,
    random_hex_id, sha256_hex, write_bytes_atomic, write_json_atomic,
};
use crate::workflow::request::ScriptMode;

pub const ASSEMBLY_SCHEMA_VERSION: u32 = 1;

/// Immutable assembly metadata persisted to `.impasto/assemblies/<asm_id>/assembly.json`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AssemblyPlan {
    pub schema_version: u32,
    pub assembly_id: String,
    pub plan_id: String,
    pub configuration_digest: String,
    pub assembly_digest: String,
    pub script_digest: String,
    pub script_mode: ScriptMode,
    pub platform: TargetPlatform,
    pub flavor: Option<String>,
    pub selection: SelectionResult,
    pub exports_json_path: PathBuf,
    pub native_exports_env: String,
    pub installed_contract_path: PathBuf,
    pub script_path: PathBuf,
    #[serde(default)]
    pub inputs: Vec<PathBuf>,
}

/// Bundle payload materialized inside an immutable assembly directory.
pub struct AssemblyPayload {
    pub script_filename: String,
    pub script_bytes: Vec<u8>,
    pub symbols_bytes: Option<Vec<u8>>,
    pub source_map_bytes: Option<Vec<u8>>,
    pub extra_chunks: Vec<(String, Vec<u8>)>,
    pub installed_contract_bytes: Vec<u8>,
    pub inputs: Vec<PathBuf>,
}

/// Reference returned after publishing an immutable `AssemblyPlan`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AssemblyRef {
    pub assembly_id: String,
    pub path: PathBuf,
    pub assembly_digest: String,
    pub exports_json_path: PathBuf,
    pub native_exports_env: String,
    pub installed_contract_path: PathBuf,
    pub script_path: PathBuf,
    pub cache_hit: bool,
}

/// Active shared lease protecting an immutable assembly directory from GC and clean.
#[derive(Debug)]
pub struct AssemblyLease {
    assembly_id: String,
    assembly_dir: PathBuf,
    _lock: FileLock,
}

impl AssemblyLease {
    pub fn assembly_id(&self) -> &str {
        &self.assembly_id
    }

    pub fn assembly_dir(&self) -> &Path {
        &self.assembly_dir
    }

    pub fn load_assembly(&self) -> Result<AssemblyPlan> {
        let path = self.assembly_dir.join("assembly.json");
        let bytes = fs::read(&path).with_context(|| format!("Read {}", path.display()))?;
        serde_json::from_slice(&bytes).with_context(|| format!("Parse {}", path.display()))
    }
}

/// Compute the deterministic assembly digest from configuration, script, and selection.
pub fn compute_assembly_digest(
    plan_id: &str,
    configuration_digest: &str,
    script_mode: ScriptMode,
    script_digest: &str,
    exports_json: &str,
    native_exports_env: &str,
) -> String {
    let payload = serde_json::json!({
        "schemaVersion": ASSEMBLY_SCHEMA_VERSION,
        "planId": plan_id,
        "configurationDigest": configuration_digest,
        "scriptMode": script_mode,
        "scriptDigest": script_digest,
        "exportsJson": exports_json,
        "nativeExportsEnv": native_exports_env,
    });
    sha256_hex(&serde_json::to_vec(&payload).unwrap_or_default())
}

/// Publish an immutable assembly under `.impasto/assemblies/<asm_id>/`.
///
/// Each assembly writes its own `exports.json`, `native-exports.txt`,
/// `plugins-manifest.json`, and `bundle/...` without ever mutating the
/// parent `ConfigurationPlan` directory.
///
/// Lock order note: acquires `publication.lock(Exclusive)` only for the brief
/// check/rename and never blocks on `locks/plans/<id>.lock`, so callers holding
/// a shared `PlanLease` cannot deadlock with `collect_unused_plans` (which uses
/// non-blocking `try_lock`).
#[allow(
    clippy::too_many_arguments,
    reason = "explicit inputs keep assembly publication self-contained"
)]
pub fn publish_assembly(
    app: &App,
    plan_id: &str,
    configuration_digest: &str,
    platform: TargetPlatform,
    flavor: Option<&str>,
    script_mode: ScriptMode,
    selection: SelectionResult,
    payload: AssemblyPayload,
) -> Result<AssemblyRef> {
    let legacy_modules = selection
        .retained_modules
        .iter()
        .map(|module| module.to_descriptor())
        .collect::<Vec<_>>();
    let exports_json = generated::format_exports_json(&legacy_modules)?;
    let native_exports_env = format_native_exports_env(&selection.selectable_export_filters);
    let script_digest = sha256_hex(&payload.script_bytes);
    let assembly_digest = compute_assembly_digest(
        plan_id,
        configuration_digest,
        script_mode,
        &script_digest,
        &exports_json,
        &native_exports_env,
    );
    let assembly_id = format!(
        "{}-{}-{}",
        platform.as_str(),
        script_mode_slug(script_mode),
        &assembly_digest[..16]
    );

    let impasto_dir = app.shared_generated_dir();
    let pub_lock = file_lock::lock(
        &publication_lock_path(&impasto_dir),
        LockKind::Exclusive,
        "assembly publication",
    )?;

    let assemblies_root = impasto_dir.join("assemblies");
    fs::create_dir_all(&assemblies_root)?;
    let final_dir = assemblies_root.join(&assembly_id);
    let exports_json_path = final_dir.join("exports.json");
    let installed_contract_path = final_dir.join("plugins-manifest.json");
    let script_path = final_dir.join("bundle").join(&payload.script_filename);

    let mut cache_hit = true;
    if !final_dir.join("assembly.json").is_file() {
        let staging_dir = assemblies_root.join(format!(".staging-{}", random_hex_id()?));
        fs::create_dir_all(staging_dir.join("bundle"))?;
        let assembly = AssemblyPlan {
            schema_version: ASSEMBLY_SCHEMA_VERSION,
            assembly_id: assembly_id.clone(),
            plan_id: plan_id.to_owned(),
            configuration_digest: configuration_digest.to_owned(),
            assembly_digest: assembly_digest.clone(),
            script_digest,
            script_mode,
            platform,
            flavor: flavor.map(str::to_owned),
            selection,
            exports_json_path: exports_json_path.clone(),
            native_exports_env: native_exports_env.clone(),
            installed_contract_path: installed_contract_path.clone(),
            script_path: script_path.clone(),
            inputs: payload.inputs,
        };
        let stage_result = (|| -> Result<()> {
            write_json_atomic(&staging_dir.join("assembly.json"), &assembly)?;
            write_bytes_atomic(&staging_dir.join("exports.json"), exports_json.as_bytes())?;
            write_bytes_atomic(
                &staging_dir.join("native-exports.txt"),
                native_exports_env.as_bytes(),
            )?;
            write_bytes_atomic(
                &staging_dir.join("plugins-manifest.json"),
                &payload.installed_contract_bytes,
            )?;
            write_bytes_atomic(
                &staging_dir.join("bundle").join(&payload.script_filename),
                &payload.script_bytes,
            )?;
            if let Some(symbols) = &payload.symbols_bytes {
                write_bytes_atomic(&staging_dir.join("bundle/app.sym"), symbols)?;
            }
            if let Some(source_map) = &payload.source_map_bytes {
                write_bytes_atomic(&staging_dir.join("bundle/app.js.map"), source_map)?;
            }
            for (name, bytes) in &payload.extra_chunks {
                write_bytes_atomic(&staging_dir.join("bundle").join(name), bytes)?;
            }
            Ok(())
        })();
        if let Err(error) = stage_result {
            let _ = fs::remove_dir_all(&staging_dir);
            return Err(error);
        }
        if final_dir.exists() {
            let _ = fs::remove_dir_all(&staging_dir);
        } else {
            fs::rename(&staging_dir, &final_dir).with_context(|| {
                format!(
                    "Atomically publish assembly {assembly_id} to {}",
                    final_dir.display()
                )
            })?;
            cache_hit = false;
        }
    }

    drop(pub_lock);
    Ok(AssemblyRef {
        assembly_id,
        path: final_dir,
        assembly_digest,
        exports_json_path,
        native_exports_env,
        installed_contract_path,
        script_path,
        cache_hit,
    })
}

/// Open an immutable assembly directory, returning an `AssemblyLease` holding a
/// shared lock on `locks/assemblies/<asm_id>.lock`.
pub fn open_assembly(assembly_path: &Path) -> Result<AssemblyLease> {
    let impasto_dir = locate_impasto_dir(assembly_path)?;
    let pub_lock = file_lock::lock(
        &publication_lock_path(&impasto_dir),
        LockKind::Shared,
        "open assembly",
    )?;
    let assembly_dir = if assembly_path.is_file() {
        assembly_path
            .parent()
            .context("assembly.json has no parent directory")?
            .to_path_buf()
    } else {
        assembly_path.to_path_buf()
    };
    let assembly_id = assembly_dir
        .file_name()
        .and_then(|name| name.to_str())
        .context("Assembly directory has non-UTF-8 name")?
        .to_owned();
    let lock = file_lock::lock(
        &assembly_lock_path(&impasto_dir, &assembly_id),
        LockKind::Shared,
        &format!("assembly {assembly_id}"),
    )?;
    if !assembly_dir.join("assembly.json").is_file() {
        bail!(
            "Assembly {assembly_id} is missing at {}",
            assembly_dir.join("assembly.json").display()
        );
    }
    drop(pub_lock);
    Ok(AssemblyLease {
        assembly_id,
        assembly_dir,
        _lock: lock,
    })
}

/// Remove assembly directories whose `plan_id` is no longer referenced by any
/// active view pointer and whose exclusive lock can be acquired without blocking.
pub fn collect_unused_assemblies(app: &App) -> Result<CollectionReport> {
    let impasto_dir = app.shared_generated_dir();
    let assemblies_root = impasto_dir.join("assemblies");
    if !assemblies_root.is_dir() {
        return Ok(CollectionReport::default());
    }

    let pub_lock = file_lock::lock(
        &publication_lock_path(&impasto_dir),
        LockKind::Exclusive,
        "collect unused assemblies",
    )?;

    let referenced_plans = collect_referenced_plan_ids(&impasto_dir.join("views"))?;
    let mut report = CollectionReport::default();
    for entry in fs::read_dir(&assemblies_root)? {
        let entry = entry?;
        let path = entry.path();
        if !entry.file_type()?.is_dir() {
            continue;
        }
        let name = entry.file_name();
        let Some(assembly_id) = name.to_str() else {
            continue;
        };
        if assembly_id.starts_with('.') {
            continue;
        }
        let is_referenced = fs::read(path.join("assembly.json"))
            .ok()
            .and_then(|bytes| serde_json::from_slice::<AssemblyPlan>(&bytes).ok())
            .is_some_and(|plan| referenced_plans.contains(&plan.plan_id));
        if is_referenced {
            continue;
        }
        let lock_file = assembly_lock_path(&impasto_dir, assembly_id);
        match file_lock::try_lock(&lock_file, LockKind::Exclusive)? {
            Some(_guard) => {
                fs::remove_dir_all(&path)
                    .with_context(|| format!("Remove unused assembly {}", path.display()))?;
                report.removed.push(assembly_id.to_owned());
            }
            None => {
                report.skipped_active.push(assembly_id.to_owned());
            }
        }
    }

    report.removed.sort();
    report.skipped_active.sort();
    drop(pub_lock);
    Ok(report)
}

fn assembly_lock_path(impasto_dir: &Path, assembly_id: &str) -> PathBuf {
    impasto_dir
        .join("locks/assemblies")
        .join(format!("{assembly_id}.lock"))
}

fn script_mode_slug(mode: ScriptMode) -> &'static str {
    match mode {
        ScriptMode::Development => "dev",
        ScriptMode::Debug => "debug",
        ScriptMode::Release => "release",
    }
}

#[cfg(test)]
mod tests {
    use std::collections::{BTreeMap, BTreeSet};

    use super::*;
    use crate::plugins::descriptors::BuildDescriptor;
    use crate::plugins::graph::PackageId;
    use crate::plugins::select::{ExportFilterEntry, RetentionReason, SelectionMode};
    use crate::project::sdk::{ResolvedSdk, SdkOrigin};
    use crate::workflow::plan::{
        BuildMode, build_configuration_plan, publish_plan, sdk_fingerprint,
    };

    #[test]
    fn concurrent_assemblies_share_plan_with_isolated_selectable_exports() -> Result<()> {
        let dir = tempfile::tempdir()?;
        fs::create_dir_all(dir.path().join("src"))?;
        fs::write(
            dir.path().join("src/main.tsx"),
            "export default () => null;\n",
        )?;
        fs::write(
            dir.path().join("app.toml"),
            r#"
name = "asm-fixture"
version = "1.0.0"
targets = ["android"]
"#,
        )?;
        let app = App::load(dir.path())?;
        let framework = crate::project::toolchain::framework()?;
        let sdk = ResolvedSdk {
            framework,
            tools: None,
            origin: SdkOrigin::Checkout,
        };
        let graph = crate::plugins::graph::resolve_graph(
            &app,
            &sdk_fingerprint(&sdk),
            TargetPlatform::Android,
        )?;
        let base_module = BuildDescriptor {
            abi_version: impasto::PLUGIN_ABI_VERSION,
            name: "Audio".to_owned(),
            specifier: "@impasto/audio/native".to_owned(),
            package_id: PackageId("@impasto/audio".to_owned()),
            crate_name: "impasto-audio".to_owned(),
            typescript: "export function foo(): void; export function bar(): void;".to_owned(),
            exports: vec!["foo".to_owned(), "bar".to_owned()],
            export_abi: BTreeMap::from([
                ("foo".to_owned(), "abi-foo".to_owned()),
                ("bar".to_owned(), "abi-bar".to_owned()),
            ]),
            selectable_exports: true,
        };
        let descriptors = crate::plugins::descriptors::build_descriptor_snapshot(
            &graph,
            Vec::new(),
            "inputs-v1".to_owned(),
            Vec::new(),
        )?;
        let plan_selection = crate::plugins::select::select(
            &graph,
            &descriptors,
            &[],
            crate::plugins::select::SelectionInput::Debug,
        )?;
        let plan = build_configuration_plan(
            &app,
            &sdk,
            &graph,
            &descriptors,
            plan_selection,
            None,
            BuildMode::Release,
            &BTreeMap::new(),
        )?;
        let plan_ref = publish_plan(&app, &sdk, &graph, &descriptors, &plan)?;
        let plan_exports_before = fs::read(plan_ref.path.join("config-exports.json"))?;

        let make_selection = |base: &BuildDescriptor, export_name: &str| {
            let mut module = base.clone();
            module.exports = vec![export_name.to_owned()];
            module.export_abi =
                BTreeMap::from([(export_name.to_owned(), format!("abi-{export_name}"))]);
            module.typescript.clear();
            SelectionResult {
                mode: SelectionMode::Release,
                retained_packages: vec![(
                    PackageId("@impasto/audio".to_owned()),
                    vec![RetentionReason::DirectNativeImport {
                        specifier: "@impasto/audio/native".to_owned(),
                    }],
                )],
                retained_crates: vec!["impasto-audio".to_owned()],
                retained_android_projects: Vec::new(),
                retained_darwin_projects: Vec::new(),
                retained_modules: vec![module],
                selectable_export_filters: vec![ExportFilterEntry {
                    specifier: "@impasto/audio/native".to_owned(),
                    retained_exports: BTreeSet::from([export_name.to_owned()]),
                }],
                android_permissions: BTreeMap::new(),
                android_permission_attributes: BTreeMap::new(),
                usage_description_keys: BTreeSet::new(),
                required_entitlements: BTreeSet::new(),
            }
        };

        let sel_foo = make_selection(&base_module, "foo");
        let sel_bar = make_selection(&base_module, "bar");

        let app_root = app.root;
        let plan_id = plan_ref.plan_id.clone();
        let cfg_digest = plan.configuration_digest;
        let t1 = std::thread::spawn({
            let app_root = app_root.clone();
            let plan_id = plan_id.clone();
            let cfg_digest = cfg_digest.clone();
            move || -> Result<AssemblyRef> {
                let app = App::load(&app_root)?;
                publish_assembly(
                    &app,
                    &plan_id,
                    &cfg_digest,
                    TargetPlatform::Android,
                    None,
                    ScriptMode::Release,
                    sel_foo,
                    AssemblyPayload {
                        script_filename: "app.bin".to_owned(),
                        script_bytes: b"foo-bytes".to_vec(),
                        symbols_bytes: None,
                        source_map_bytes: None,
                        extra_chunks: Vec::new(),
                        installed_contract_bytes: b"{}".to_vec(),
                        inputs: Vec::new(),
                    },
                )
            }
        });
        let t2 = std::thread::spawn(move || -> Result<AssemblyRef> {
            let app = App::load(&app_root)?;
            publish_assembly(
                &app,
                &plan_id,
                &cfg_digest,
                TargetPlatform::Android,
                None,
                ScriptMode::Release,
                sel_bar,
                AssemblyPayload {
                    script_filename: "app.bin".to_owned(),
                    script_bytes: b"bar-bytes".to_vec(),
                    symbols_bytes: None,
                    source_map_bytes: None,
                    extra_chunks: Vec::new(),
                    installed_contract_bytes: b"{}".to_vec(),
                    inputs: Vec::new(),
                },
            )
        });

        let asm_foo = t1
            .join()
            .unwrap_or_else(|_| panic!("foo thread panicked"))?;
        let asm_bar = t2
            .join()
            .unwrap_or_else(|_| panic!("bar thread panicked"))?;

        assert_ne!(asm_foo.assembly_id, asm_bar.assembly_id);
        assert_ne!(asm_foo.exports_json_path, asm_bar.exports_json_path);
        assert_eq!(asm_foo.native_exports_env, "@impasto/audio/native\tfoo\n");
        assert_eq!(asm_bar.native_exports_env, "@impasto/audio/native\tbar\n");

        let foo_exports = fs::read_to_string(&asm_foo.exports_json_path)?;
        let bar_exports = fs::read_to_string(&asm_bar.exports_json_path)?;
        assert!(foo_exports.contains("\"foo\"") && !foo_exports.contains("\"bar\""));
        assert!(bar_exports.contains("\"bar\"") && !bar_exports.contains("\"foo\""));

        // Immutable configuration plan exports remain untouched.
        assert_eq!(
            fs::read(plan_ref.path.join("config-exports.json"))?,
            plan_exports_before
        );
        Ok(())
    }
}
