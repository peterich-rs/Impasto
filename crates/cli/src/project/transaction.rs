//! Backup-and-rollback transaction for multi-file project edits.

use std::fs;
use std::io::{ErrorKind, Write as _};
use std::path::{Path, PathBuf};

use anyhow::{Context as _, Result};

use super::file_lock::{self, FileLock, LockKind};

struct FileSnapshot {
    path: PathBuf,
    previous: Option<Vec<u8>>,
}

/// Coordinates exclusive multi-file edits under `.impasto/locks/package-edit.lock`
/// with automatic rollback on drop unless explicitly committed.
pub struct ProjectEditTransaction {
    files: Vec<FileSnapshot>,
    created_dirs: Vec<PathBuf>,
    committed: bool,
    _lock: FileLock,
}

impl ProjectEditTransaction {
    /// Start a new locked project edit transaction rooted at `root`.
    pub fn new(root: &Path) -> Result<Self> {
        let lock_file = root.join(".impasto/locks/package-edit.lock");
        let lock = file_lock::lock(&lock_file, LockKind::Exclusive, "project edit transaction")?;
        let mut transaction = Self {
            files: Vec::new(),
            created_dirs: Vec::new(),
            committed: false,
            _lock: lock,
        };
        transaction.track_file(&root.join("impasto.lock"))?;
        Ok(transaction)
    }

    /// Snapshot the current contents (or absence) of `path` for rollback on failure.
    pub fn track_file(&mut self, path: &Path) -> Result<()> {
        let previous = match fs::read(path) {
            Ok(bytes) => Some(bytes),
            Err(error) if error.kind() == ErrorKind::NotFound => None,
            Err(error) => return Err(error.into()),
        };
        self.files.push(FileSnapshot {
            path: path.to_owned(),
            previous,
        });
        Ok(())
    }

    /// Register a newly created directory to remove on rollback.
    #[allow(
        dead_code,
        reason = "retained for transactional directory rollback in package commands"
    )]
    pub fn track_created_dir(&mut self, path: &Path) {
        self.created_dirs.push(path.to_owned());
    }

    /// Finalize the transaction so snapshots are no longer rolled back on drop.
    pub fn commit(mut self) {
        self.committed = true;
    }
}

impl Drop for ProjectEditTransaction {
    fn drop(&mut self) {
        if self.committed {
            return;
        }
        for snapshot in self.files.iter().rev() {
            if let Err(error) = restore(snapshot) {
                eprintln!("Could not restore {}: {error:#}", snapshot.path.display());
            }
        }
        for path in self.created_dirs.iter().rev() {
            if let Err(error) = fs::remove_dir_all(path)
                && error.kind() != ErrorKind::NotFound
            {
                eprintln!("Could not clean {}: {error}", path.display());
            }
        }
    }
}

fn restore(snapshot: &FileSnapshot) -> Result<()> {
    let path = &snapshot.path;
    if let Some(bytes) = &snapshot.previous {
        if fs::read(path).is_ok_and(|current| &current == bytes) {
            return Ok(());
        }
        let mut temp =
            tempfile::NamedTempFile::new_in(path.parent().context("Missing snapshot directory")?)?;
        temp.write_all(bytes)?;
        temp.persist(path)?;
    } else if let Err(error) = fs::remove_file(path)
        && error.kind() != ErrorKind::NotFound
    {
        return Err(error.into());
    }
    Ok(())
}
