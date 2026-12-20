//! Canonical-path plan leases, publication locks, and unreferenced plan GC.

use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};

use super::io::collect_referenced_plan_ids;
use super::{CollectionReport, PlanLease};
use crate::project::app::App;
use crate::project::file_lock::{self, LockKind};
use crate::workflow::request::PlanRefPath;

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
