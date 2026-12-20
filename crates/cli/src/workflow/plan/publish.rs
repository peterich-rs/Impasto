//! Atomic publication of staged configuration plans and view pointers.

use std::fs;
use std::path::PathBuf;

use anyhow::{Context, Result};

use super::io::{
    collect_android_settings_modules, random_hex_id, view_pointer_path, write_json_atomic,
};
use super::lease::publication_lock_path;
use super::stage::stage_plan_contents;
use super::{ConfigurationPlan, PlanRef};
use crate::plugins::descriptors::DescriptorSnapshot;
use crate::plugins::graph::{ResolvedGraph, TargetPlatform};
use crate::project::app::App;
use crate::project::file_lock::{self, LockKind};
use crate::project::sdk::ResolvedSdk;
use crate::workflow::request::{CONTRACT_SCHEMA_VERSION, LocalBinding, SettingsModulesManifest};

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
