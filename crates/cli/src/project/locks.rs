#![allow(dead_code, reason = "staged for subsequent toolchain PRs")]

//! Domain-specific concurrency guards built on canonical file locks.

use std::path::Path;

use anyhow::Result;

use super::file_lock::{self, FileLock, LockKind};

/// Exclusive lock coordinating Cargo builds and artifact copies for a target directory.
#[derive(Debug)]
pub struct CargoArtifactGuard {
    lock: FileLock,
}

impl CargoArtifactGuard {
    /// Acquire an exclusive guard keyed by the canonical physical `target_dir`.
    pub fn acquire(target_dir: &Path) -> Result<Self> {
        let canonical = file_lock::canonical_resource_path(target_dir)?;
        let lock_file = canonical.join(".impasto-artifact.lock");
        let lock = file_lock::lock(&lock_file, LockKind::Exclusive, "Cargo target artifacts")?;
        Ok(Self { lock })
    }

    #[cfg(test)]
    pub(crate) fn lock_path(&self) -> &Path {
        self.lock.path()
    }
}

/// Exclusive lock serializing SDK installations under a cache root directory.
#[derive(Debug)]
pub struct SdkInstallGuard {
    _lock: FileLock,
}

impl SdkInstallGuard {
    /// Acquire an exclusive guard keyed by the canonical SDK `cache_root`.
    pub fn acquire(cache_root: &Path) -> Result<Self> {
        let canonical = file_lock::canonical_resource_path(cache_root)?;
        let lock_file = canonical.join(".install.lock");
        let _lock = file_lock::lock(&lock_file, LockKind::Exclusive, "SDK installation")?;
        Ok(Self { _lock })
    }
}

/// Exclusive lock serializing Git cache updates for a package cache directory.
#[derive(Debug)]
pub struct GitCacheGuard {
    _lock: FileLock,
}

impl GitCacheGuard {
    /// Acquire an exclusive guard keyed by the canonical Git `cache_dir`.
    pub fn acquire(cache_dir: &Path) -> Result<Self> {
        let canonical = file_lock::canonical_resource_path(cache_dir)?;
        let lock_file = canonical.join(".git-cache.lock");
        let _lock = file_lock::lock(&lock_file, LockKind::Exclusive, "Git package cache")?;
        Ok(Self { _lock })
    }
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;

    #[cfg(unix)]
    #[test]
    fn cargo_artifact_guard_canonicalizes_symlink_aliases() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let real = dir.path().join("real-target");
        fs::create_dir_all(&real)?;
        let alias = dir.path().join("alias-target");
        std::os::unix::fs::symlink(&real, &alias)?;

        let guard = CargoArtifactGuard::acquire(&real)?;
        let expected_lock = guard.lock_path().to_path_buf();

        // A symlink alias to a non-existent subdirectory also resolves identically.
        let nested_real = real.join("sub");
        let nested_alias = alias.join("sub");
        let real_canonical = file_lock::canonical_resource_path(&nested_real)?;
        let alias_canonical = file_lock::canonical_resource_path(&nested_alias)?;
        assert_eq!(real_canonical, alias_canonical);

        // Non-blocking lock against the alias observes the exclusive lock held via real path.
        let alias_lock = file_lock::canonical_resource_path(&alias)?.join(".impasto-artifact.lock");
        assert_eq!(alias_lock, expected_lock);
        assert!(file_lock::try_lock(&alias_lock, LockKind::Exclusive)?.is_none());

        drop(guard);
        assert!(file_lock::try_lock(&alias_lock, LockKind::Exclusive)?.is_some());
        Ok(())
    }
}
