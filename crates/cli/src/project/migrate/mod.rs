//! Transactional project migrator for upgrading native templates across versions.
#![allow(dead_code, reason = "public migrator types exposed for CLI and tests")]

mod android;
mod darwin;
mod diff;
mod parse;
mod plugin;
#[cfg(test)]
mod tests;

use std::path::PathBuf;

use anyhow::{Result, bail};

use super::app::App;
use super::sdk::ResolvedSdk;
use crate::plugins::graph::TargetPlatform;

pub use android::{AndroidAppPluginMigrator, AndroidSettingsPluginMigrator};
pub use darwin::DarwinXcodeBackendMigrator;
pub(crate) use diff::apply_patches;
use diff::{print_report, write_file_atomic};
pub use plugin::PluginProjectMigrator;

/// Single file replacement proposed by a migrator.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FilePatch {
    pub path: PathBuf,
    pub before: Option<String>,
    pub after: String,
    pub unified_diff: String,
}

/// Human-readable conflict emitted when a framework-owned block was customized.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConflictNote {
    pub path: PathBuf,
    pub location: String,
    pub reason: String,
}

/// Outcome of planning a single [`ProjectMigrator`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MigrationPlan {
    AlreadyUpToDate,
    Patchable {
        patches: Vec<FilePatch>,
    },
    Conflict {
        patches: Vec<FilePatch>,
        conflicts: Vec<ConflictNote>,
    },
}

/// Declarative migrator for one native project template surface.
pub trait ProjectMigrator {
    fn id(&self) -> &'static str;
    fn platform(&self) -> Option<TargetPlatform>;
    fn plan(&self, app: &App, sdk: &ResolvedSdk) -> Result<MigrationPlan>;
}

/// Planned or applied outcome for a single migrator.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MigrationItem {
    pub id: &'static str,
    pub platform: Option<TargetPlatform>,
    pub plan: MigrationPlan,
}

/// Aggregated report returned by [`MigrationRunner::run`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MigrationReport {
    pub items: Vec<MigrationItem>,
    pub applied: bool,
    pub has_pending: bool,
    pub has_conflicts: bool,
}

/// Orchestrates all built-in migrators with dry-run, check, and transactional apply modes.
pub struct MigrationRunner;

impl MigrationRunner {
    pub fn run(
        app: &App,
        sdk: &ResolvedSdk,
        platform: Option<TargetPlatform>,
        dry_run: bool,
        check: bool,
    ) -> Result<MigrationReport> {
        let migrators: Vec<Box<dyn ProjectMigrator>> = vec![
            Box::new(AndroidSettingsPluginMigrator),
            Box::new(AndroidAppPluginMigrator),
            Box::new(DarwinXcodeBackendMigrator::new(TargetPlatform::Ios)),
            Box::new(DarwinXcodeBackendMigrator::new(TargetPlatform::Macos)),
            Box::new(PluginProjectMigrator),
        ];

        let mut items = Vec::new();
        let mut all_patches = Vec::new();
        let mut all_conflicts = Vec::new();
        for migrator in migrators {
            if let Some(filter) = platform
                && let Some(migrator_platform) = migrator.platform()
                && migrator_platform != filter
            {
                continue;
            }
            let plan = migrator.plan(app, sdk)?;
            match &plan {
                MigrationPlan::AlreadyUpToDate => {}
                MigrationPlan::Patchable { patches } => {
                    all_patches.extend(patches.iter().cloned());
                }
                MigrationPlan::Conflict { patches, conflicts } => {
                    all_patches.extend(patches.iter().cloned());
                    all_conflicts.extend(conflicts.iter().cloned());
                }
            }
            items.push(MigrationItem {
                id: migrator.id(),
                platform: migrator.platform(),
                plan,
            });
        }

        let has_pending = !all_patches.is_empty() || !all_conflicts.is_empty();
        let has_conflicts = !all_conflicts.is_empty();

        if dry_run || check {
            print_report(&items);
            if check && has_pending {
                bail!(
                    "Project templates require migration ({} patch(es), {} conflict(s)). Run `impasto migrate`.",
                    all_patches.len(),
                    all_conflicts.len()
                );
            }
            return Ok(MigrationReport {
                items,
                applied: false,
                has_pending,
                has_conflicts,
            });
        }

        if has_conflicts {
            print_report(&items);
            bail!(
                "Migration aborted due to {} conflict(s); resolve manually and re-run `impasto migrate`.",
                all_conflicts.len()
            );
        }

        if all_patches.is_empty() {
            return Ok(MigrationReport {
                items,
                applied: false,
                has_pending: false,
                has_conflicts: false,
            });
        }

        apply_patches(&app.root, &all_patches, write_file_atomic)?;
        Ok(MigrationReport {
            items,
            applied: true,
            has_pending: true,
            has_conflicts: false,
        })
    }
}

/// CLI entrypoint for `impasto migrate`.
pub(crate) fn run(
    root: &std::path::Path,
    platform: Option<&str>,
    dry_run: bool,
    check: bool,
) -> Result<()> {
    let filter = platform.map(TargetPlatform::parse).transpose()?;
    let app = if !root.join("app.toml").is_file() && root.join("plugin.toml").is_file() {
        App::for_plugin(root.to_path_buf())?
    } else {
        App::in_dir(root)?
    };
    let sdk = super::sdk::resolve_or_install()?;
    let report = MigrationRunner::run(&app, &sdk, filter, dry_run, check)?;
    if !dry_run && !check {
        if report.applied {
            println!("Migrations applied successfully.");
        } else {
            println!("Project is already up to date.");
        }
    }
    Ok(())
}
