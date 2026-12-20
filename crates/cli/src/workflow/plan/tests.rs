use std::collections::BTreeMap;
use std::fs;

use anyhow::Result;

use super::*;
use crate::plugins::descriptors::build_descriptor_snapshot;
use crate::plugins::graph::{TargetPlatform, resolve_graph};
use crate::plugins::select::{SelectionInput, select};
use crate::project::app::App;
use crate::project::clean;
use crate::project::sdk::{ResolvedSdk, SdkOrigin};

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
