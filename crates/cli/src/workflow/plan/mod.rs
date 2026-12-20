//! Immutable configuration plans, view pointers, leases, and garbage collection.
#![allow(dead_code, reason = "staged for subsequent toolchain PRs")]

mod build;
mod io;
mod lease;
mod publish;
mod stage;
#[cfg(test)]
mod tests;

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};

use crate::plugins::BuildIdentity;
use crate::plugins::descriptors::DescriptorSnapshot;
use crate::plugins::graph::{ResolvedGraph, TargetPlatform};
use crate::plugins::select::{SelectionMode, SelectionResult};
use crate::project::file_lock::FileLock;
use crate::workflow::request::{AndroidPlanView, DarwinPlanView, PlanRefPath, ScriptMode};

pub use build::{build_configuration_plan, compute_configuration_digest, sdk_fingerprint};
pub(crate) use io::{
    collect_referenced_plan_ids, random_hex_id, sha256_hex, view_pointer_path, write_bytes_atomic,
    write_json_atomic,
};
#[allow(unused_imports, reason = "staged for subsequent toolchain PRs")]
pub use lease::collect_unused_plans;
pub use lease::open_plan;
pub(crate) use lease::{locate_impasto_dir, publication_lock_path};
pub use publish::publish_plan;

pub const PLAN_SCHEMA_VERSION: u32 = 1;

/// Build configuration mode stored in a `ConfigurationPlan`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum BuildMode {
    Debug,
    Release,
}

impl BuildMode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Debug => "debug",
            Self::Release => "release",
        }
    }

    pub fn from_selection_mode(mode: SelectionMode) -> Self {
        match mode {
            SelectionMode::Debug => Self::Debug,
            SelectionMode::Release => Self::Release,
        }
    }

    pub fn default_script_mode(self) -> ScriptMode {
        match self {
            Self::Debug => ScriptMode::Debug,
            Self::Release => ScriptMode::Release,
        }
    }
}

/// Immutable configuration plan persisted to `.impasto/plans/<plan_id>/plan.json`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConfigurationPlan {
    pub schema_version: u32,
    pub sdk_version: String,
    pub sdk_fingerprint: String,
    pub plan_id: String,
    pub graph_digest: String,
    pub configuration_digest: String,
    pub platform: TargetPlatform,
    pub mode: BuildMode,
    pub flavor: Option<String>,
    pub entry_relative: String,
    #[serde(default)]
    pub defines: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub build_identity: Option<BuildIdentity>,
    pub selection: SelectionResult,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub android_view: Option<AndroidPlanView>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub darwin_view: Option<DarwinPlanView>,
}

/// Reference returned after publishing an immutable `ConfigurationPlan`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlanRef {
    pub plan_id: String,
    pub path: PathBuf,
    pub plan_digest: String,
    pub view_path: PathBuf,
}

impl PlanRef {
    pub fn to_contract(&self) -> PlanRefPath {
        PlanRefPath {
            plan_id: self.plan_id.clone(),
            path: self.path.clone(),
            plan_digest: self.plan_digest.clone(),
        }
    }
}

/// Active shared lease protecting an immutable plan directory from GC and clean.
#[derive(Debug)]
pub struct PlanLease {
    plan_id: String,
    plan_dir: PathBuf,
    _lock: FileLock,
}

impl PlanLease {
    pub fn plan_id(&self) -> &str {
        &self.plan_id
    }

    pub fn plan_dir(&self) -> &Path {
        &self.plan_dir
    }

    pub fn load_plan(&self) -> Result<ConfigurationPlan> {
        let path = self.plan_dir.join("plan.json");
        let bytes = fs::read(&path).with_context(|| format!("Read {}", path.display()))?;
        serde_json::from_slice(&bytes).with_context(|| format!("Parse {}", path.display()))
    }

    pub fn load_graph(&self) -> Result<ResolvedGraph> {
        let path = self.plan_dir.join("graph.json");
        let bytes = fs::read(&path).with_context(|| format!("Read {}", path.display()))?;
        serde_json::from_slice(&bytes).with_context(|| format!("Parse {}", path.display()))
    }

    pub fn load_descriptors(&self) -> Result<DescriptorSnapshot> {
        let path = self.plan_dir.join("descriptors.json");
        let bytes = fs::read(&path).with_context(|| format!("Read {}", path.display()))?;
        serde_json::from_slice(&bytes).with_context(|| format!("Parse {}", path.display()))
    }
}

/// Result of garbage-collecting unreferenced plan or assembly directories.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CollectionReport {
    pub removed: Vec<String>,
    pub skipped_active: Vec<String>,
}
