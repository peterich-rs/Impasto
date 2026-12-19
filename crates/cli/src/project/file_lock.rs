//! Canonical cross-process file locks for shared physical resources.

use std::env;
use std::fs::{self, File, OpenOptions, TryLockError};
use std::path::{Component, Path, PathBuf};

use anyhow::{Context, Result};

/// Advisory file lock mode.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LockKind {
    #[allow(dead_code, reason = "used by plan and assembly leases in PR 5")]
    Shared,
    Exclusive,
}

/// RAII handle holding an OS advisory lock on a canonicalized lock file.
#[derive(Debug)]
pub struct FileLock {
    _file: File,
    path: PathBuf,
}

impl FileLock {
    /// Canonical path of the locked file.
    #[allow(dead_code, reason = "inspected by callers and lock tests")]
    pub fn path(&self) -> &Path {
        &self.path
    }
}

/// Canonicalize `path` by resolving its nearest existing ancestor and appending
/// the remaining normalized path components.
///
/// Ensures symlinks, relative aliases, and non-existent target subdirectories
/// map to the exact same physical lock path.
pub fn canonical_resource_path(path: &Path) -> Result<PathBuf> {
    let absolute = if path.is_absolute() {
        path.to_path_buf()
    } else {
        env::current_dir()
            .context("Resolve current working directory for canonical lock path")?
            .join(path)
    };

    let mut suffix = Vec::new();
    let mut current = absolute.as_path();
    let base = loop {
        match current.canonicalize() {
            Ok(canonical) => break canonical,
            Err(_) => {
                if let (Some(name), Some(parent)) = (current.file_name(), current.parent()) {
                    suffix.push(Component::Normal(name));
                    current = parent;
                } else {
                    break current.to_path_buf();
                }
            }
        }
    };

    let mut resolved = base;
    for component in suffix.into_iter().rev() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                resolved.pop();
            }
            other => resolved.push(other),
        }
    }
    Ok(resolved)
}

/// Acquire a blocking advisory lock on `lock_file` (creating parent directories if needed).
pub fn lock(lock_file: &Path, kind: LockKind, label: &str) -> Result<FileLock> {
    let canonical = canonical_resource_path(lock_file)?;
    let file = open_lock_file(&canonical)?;
    match kind {
        LockKind::Shared => file.lock_shared().with_context(|| {
            format!("Acquire shared lock for {label} ({})", canonical.display())
        })?,
        LockKind::Exclusive => file.lock().with_context(|| {
            format!(
                "Acquire exclusive lock for {label} ({})",
                canonical.display()
            )
        })?,
    }
    Ok(FileLock {
        _file: file,
        path: canonical,
    })
}

/// Attempt to acquire an advisory lock on `lock_file` without blocking.
///
/// Returns `Ok(None)` when another handle currently holds a conflicting lock.
pub fn try_lock(lock_file: &Path, kind: LockKind) -> Result<Option<FileLock>> {
    let canonical = canonical_resource_path(lock_file)?;
    let file = open_lock_file(&canonical)?;
    let result = match kind {
        LockKind::Shared => file.try_lock_shared(),
        LockKind::Exclusive => file.try_lock(),
    };
    match result {
        Ok(()) => Ok(Some(FileLock {
            _file: file,
            path: canonical,
        })),
        Err(TryLockError::WouldBlock) => Ok(None),
        Err(TryLockError::Error(error)) => {
            Err(error).with_context(|| format!("Try lock {}", canonical.display()))
        }
    }
}

fn open_lock_file(canonical_lock_file: &Path) -> Result<File> {
    if let Some(parent) = canonical_lock_file
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
    {
        fs::create_dir_all(parent)
            .with_context(|| format!("Create lock directory {}", parent.display()))?;
    }
    OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(canonical_lock_file)
        .with_context(|| format!("Open lock file {}", canonical_lock_file.display()))
}
