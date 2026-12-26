//! Canonical cross-process file locks for shared physical resources.

use std::fs::{self, File, OpenOptions, TryLockError};
use std::path::{Path, PathBuf};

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

impl Drop for FileLock {
    fn drop(&mut self) {
        let _ = self._file.unlock();
    }
}

/// Delegates directly to [`impasto::canonicalize_target`] (with lexical `.`/`..`
/// normalization and strict propagation of all non-`NotFound` I/O errors).
pub fn canonical_resource_path(path: &Path) -> Result<PathBuf> {
    impasto::canonicalize_target(path)
        .with_context(|| format!("Canonicalize lock target {}", path.display()))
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn canonical_resource_path_normalizes_missing_parent_segments() {
        let dir = tempfile::tempdir().expect("tempdir");
        let real = dir.path().join("real");
        fs::create_dir_all(&real).expect("mkdir");
        let a = canonical_resource_path(&real.join("missing/../lock")).expect("missing/..");
        let b = canonical_resource_path(&real.join("lock")).expect("direct");
        assert_eq!(a, b);
    }

    #[cfg(unix)]
    #[test]
    fn canonical_resource_path_propagates_permission_denied() {
        use std::os::unix::fs::PermissionsExt;

        let dir = tempfile::tempdir().expect("tempdir");
        let locked = dir.path().join("locked");
        fs::create_dir_all(&locked).expect("mkdir");
        fs::set_permissions(&locked, fs::Permissions::from_mode(0o000)).expect("chmod 000");

        let probe = locked.join("child").canonicalize();
        let err = canonical_resource_path(&locked.join("child"));

        // Restore permissions so tempdir cleanup succeeds.
        let _ = fs::set_permissions(&locked, fs::Permissions::from_mode(0o700));

        // Skip assertion if running as root (where chmod 000 still allows traversal).
        if let Err(io_err) = probe
            && io_err.kind() == std::io::ErrorKind::PermissionDenied
        {
            let err = err.expect_err("PermissionDenied must propagate");
            let root_io = err.downcast_ref::<std::io::Error>();
            assert!(
                root_io.is_some_and(|e| e.kind() == std::io::ErrorKind::PermissionDenied),
                "expected PermissionDenied, got: {err:?}"
            );
        }
    }
}
