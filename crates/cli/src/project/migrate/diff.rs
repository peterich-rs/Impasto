//! File patch diffing, preview reporting, and transactional apply helpers.

use std::fmt::Write as _;
use std::fs;
use std::io::Write as _;
use std::path::Path;

use anyhow::{Context, Result};

use super::{FilePatch, MigrationItem, MigrationPlan};
use crate::project::transaction::ProjectEditTransaction;

/// Apply all patches inside a [`ProjectEditTransaction`], rolling back every
/// tracked file if `writer` returns an error for any patch.
pub(crate) fn apply_patches(
    root: &Path,
    patches: &[FilePatch],
    writer: impl Fn(&Path, &str) -> Result<()>,
) -> Result<()> {
    let mut tx = ProjectEditTransaction::new(root)?;
    for patch in patches {
        tx.track_file(&patch.path)?;
    }
    for patch in patches {
        writer(&patch.path, &patch.after)
            .with_context(|| format!("Apply migration patch to {}", patch.path.display()))?;
    }
    tx.commit();
    Ok(())
}

pub(super) fn write_file_atomic(path: &Path, content: &str) -> Result<()> {
    let parent = path
        .parent()
        .context("Migration target has no parent directory")?;
    fs::create_dir_all(parent)?;
    let mut temp = tempfile::NamedTempFile::new_in(parent)?;
    temp.write_all(content.as_bytes())?;
    temp.persist(path)?;
    Ok(())
}

pub(super) fn print_report(items: &[MigrationItem]) {
    for item in items {
        match &item.plan {
            MigrationPlan::AlreadyUpToDate => {}
            MigrationPlan::Patchable { patches } => {
                println!("PENDING  {}", item.id);
                for patch in patches {
                    print!("{}", patch.unified_diff);
                }
            }
            MigrationPlan::Conflict { patches, conflicts } => {
                println!("CONFLICT {}", item.id);
                for conflict in conflicts {
                    println!(
                        "  {} ({}): {}",
                        conflict.path.display(),
                        conflict.location,
                        conflict.reason
                    );
                }
                for patch in patches {
                    print!("{}", patch.unified_diff);
                }
            }
        }
    }
}

pub(super) fn build_unified_diff(root: &Path, path: &Path, before: &str, after: &str) -> String {
    let rel = path
        .strip_prefix(root)
        .unwrap_or(path)
        .display()
        .to_string();
    let old_lines: Vec<&str> = before.lines().collect();
    let new_lines: Vec<&str> = after.lines().collect();

    let mut prefix = 0;
    while prefix < old_lines.len()
        && prefix < new_lines.len()
        && old_lines[prefix] == new_lines[prefix]
    {
        prefix += 1;
    }
    let mut suffix = 0;
    while suffix < old_lines.len().saturating_sub(prefix)
        && suffix < new_lines.len().saturating_sub(prefix)
        && old_lines[old_lines.len() - 1 - suffix] == new_lines[new_lines.len() - 1 - suffix]
    {
        suffix += 1;
    }

    let ctx = 2usize;
    let old_start = prefix.saturating_sub(ctx);
    let new_start = prefix.saturating_sub(ctx);
    let old_end = (old_lines.len() - suffix + ctx).min(old_lines.len());
    let new_end = (new_lines.len() - suffix + ctx).min(new_lines.len());

    let mut out = String::new();
    let _ = writeln!(out, "--- a/{rel}");
    let _ = writeln!(out, "+++ b/{rel}");
    let _ = writeln!(
        out,
        "@@ -{},{} +{},{} @@",
        old_start + 1,
        old_end - old_start,
        new_start + 1,
        new_end - new_start
    );
    for line in &old_lines[old_start..prefix] {
        let _ = writeln!(out, " {line}");
    }
    for line in &old_lines[prefix..old_lines.len() - suffix] {
        let _ = writeln!(out, "-{line}");
    }
    for line in &new_lines[prefix..new_lines.len() - suffix] {
        let _ = writeln!(out, "+{line}");
    }
    for line in &old_lines[old_lines.len() - suffix..old_end] {
        let _ = writeln!(out, " {line}");
    }
    out
}

pub(super) fn read_optional(path: &Path) -> Result<Option<String>> {
    match fs::read_to_string(path) {
        Ok(content) => Ok(Some(content)),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error).with_context(|| format!("Read {}", path.display())),
    }
}
