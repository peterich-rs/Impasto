//! Plan directory paths, atomic JSON/byte I/O, hashing, and view manifest scanners.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::Write as _;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use serde::Serialize;
use sha2::{Digest as _, Sha256};

use super::BuildMode;
use crate::plugins::graph::TargetPlatform;
use crate::project::app::App;
use crate::workflow::request::{AndroidPlanView, IncludedModuleSpec, PlanRefPath};

pub(crate) fn plans_dir(app: &App) -> PathBuf {
    app.shared_generated_dir().join("plans")
}

pub(crate) fn view_pointer_path(
    impasto_dir: &Path,
    platform: TargetPlatform,
    flavor: Option<&str>,
    mode: BuildMode,
) -> PathBuf {
    let flavor_dir = flavor.unwrap_or("default");
    impasto_dir
        .join("views")
        .join(platform.as_str())
        .join(flavor_dir)
        .join(format!("{}.json", mode.as_str()))
}

pub(super) fn collect_android_settings_modules(
    impasto_dir: &Path,
    sdk_fingerprint: &str,
    current_view: &AndroidPlanView,
) -> Result<Vec<IncludedModuleSpec>> {
    let mut by_gradle_module = BTreeMap::<String, IncludedModuleSpec>::new();
    let mut insert = |module: &IncludedModuleSpec| {
        if let Some(name) = module.gradle_module.as_deref()
            && module.path.is_dir()
        {
            by_gradle_module
                .entry(name.to_owned())
                .or_insert_with(|| module.clone());
        }
    };
    for module in &current_view.modules {
        insert(module);
    }
    let android_views_dir = impasto_dir.join("views/android");
    if android_views_dir.is_dir() {
        let mut stack = vec![android_views_dir];
        while let Some(dir) = stack.pop() {
            for entry in fs::read_dir(&dir)? {
                let entry = entry?;
                let path = entry.path();
                if entry.file_type()?.is_dir() {
                    stack.push(path);
                    continue;
                }
                if path.file_name().and_then(|n| n.to_str()) == Some("settings-modules.json")
                    || path.extension().and_then(|e| e.to_str()) != Some("json")
                {
                    continue;
                }
                let Ok(bytes) = fs::read(&path) else {
                    continue;
                };
                let Ok(pointer) = serde_json::from_slice::<PlanRefPath>(&bytes) else {
                    continue;
                };
                let view_path = impasto_dir
                    .join("plans")
                    .join(&pointer.plan_id)
                    .join("android-view.json");
                let Ok(view_bytes) = fs::read(&view_path) else {
                    continue;
                };
                let Ok(view) = serde_json::from_slice::<AndroidPlanView>(&view_bytes) else {
                    continue;
                };
                if view.sdk_fingerprint != sdk_fingerprint {
                    continue;
                }
                for module in &view.modules {
                    insert(module);
                }
            }
        }
    }
    Ok(by_gradle_module.into_values().collect())
}

pub(crate) fn collect_referenced_plan_ids(views_dir: &Path) -> Result<BTreeSet<String>> {
    let mut ids = BTreeSet::new();
    if !views_dir.is_dir() {
        return Ok(ids);
    }
    let mut stack = vec![views_dir.to_path_buf()];
    while let Some(dir) = stack.pop() {
        for entry in fs::read_dir(&dir)? {
            let entry = entry?;
            let path = entry.path();
            if entry.file_type()?.is_dir() {
                stack.push(path);
                continue;
            }
            if path.extension().and_then(|ext| ext.to_str()) != Some("json") {
                continue;
            }
            if let Ok(bytes) = fs::read(&path)
                && let Ok(value) = serde_json::from_slice::<serde_json::Value>(&bytes)
                && let Some(plan_id) = value.get("planId").and_then(serde_json::Value::as_str)
            {
                ids.insert(plan_id.to_owned());
            }
        }
    }
    Ok(ids)
}

pub(crate) fn write_json_atomic<T: Serialize>(path: &Path, value: &T) -> Result<()> {
    let parent = path
        .parent()
        .with_context(|| format!("Missing parent directory for {}", path.display()))?;
    fs::create_dir_all(parent)?;
    let bytes = serde_json::to_vec_pretty(value)?;
    write_bytes_atomic(path, &bytes)
}

pub(crate) fn write_bytes_atomic(path: &Path, bytes: &[u8]) -> Result<()> {
    let parent = path
        .parent()
        .with_context(|| format!("Missing parent directory for {}", path.display()))?;
    fs::create_dir_all(parent)?;
    let mut temp = tempfile::NamedTempFile::new_in(parent)?;
    temp.write_all(bytes)?;
    temp.persist(path)?;
    Ok(())
}

pub(crate) fn random_hex_id() -> Result<String> {
    let mut buf = [0u8; 8];
    getrandom::fill(&mut buf).map_err(|error| anyhow::anyhow!("Generate staging ID: {error}"))?;
    Ok(hex_digest(&buf))
}

pub(crate) fn sha256_hex(bytes: &[u8]) -> String {
    hex_digest(&Sha256::digest(bytes))
}

pub(super) fn hex_digest(bytes: &[u8]) -> String {
    use std::fmt::Write as _;

    let mut hex = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        let _ = write!(hex, "{byte:02x}");
    }
    hex
}
