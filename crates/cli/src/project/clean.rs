use std::path::{Path, PathBuf};
use std::{fs, io::ErrorKind};

use anyhow::{Context, Result, bail};

use crate::project::file_lock::{self, LockKind};

/// Summary of paths deleted by a clean operation.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CleanReport {
    pub removed: Vec<PathBuf>,
}

pub fn clean() -> Result<()> {
    let app = crate::project::app::App::current()?;
    clean_in(&app.root)
}

pub fn clean_in(root: &Path) -> Result<()> {
    clean_in_with_force(root, false).map(|_| ())
}

/// Remove generated artifacts and `.impasto/`, refusing if any plan or assembly
/// lease is currently held unless `force` is true.
pub fn clean_in_with_force(root: &Path, force: bool) -> Result<CleanReport> {
    let impasto_dir = root.join(".impasto");
    let locks_dir = impasto_dir.join("locks");
    let mut held_locks = Vec::new();
    let mut publication_lock = None;

    if locks_dir.is_dir() {
        let pub_path = locks_dir.join("publication.lock");
        let guard = file_lock::lock(&pub_path, LockKind::Exclusive, "clean publication")?;
        if !force {
            for subdir in ["plans", "assemblies"] {
                let dir = locks_dir.join(subdir);
                if !dir.is_dir() {
                    continue;
                }
                for entry in fs::read_dir(&dir)? {
                    let path = entry?.path();
                    if path.extension().and_then(|ext| ext.to_str()) != Some("lock") {
                        continue;
                    }
                    match file_lock::try_lock(&path, LockKind::Exclusive)? {
                        Some(lock) => held_locks.push(lock),
                        None => {
                            bail!(
                                "Cannot clean while another Impasto build is using active plans/assemblies ({})",
                                path.display()
                            );
                        }
                    }
                }
            }
        }
        publication_lock = Some(guard);
    }

    let mut report = CleanReport::default();
    let cargo = root.join(".cargo/config.toml");
    if fs::read_to_string(&cargo)
        .is_ok_and(|contents| contents.starts_with(crate::plugins::local_registry::GENERATED))
    {
        fs::remove_file(&cargo)?;
        report.removed.push(cargo);
    }

    for name in ["build", "dist"] {
        let path = root.join(name);
        if remove_path_if_exists(&path)? {
            report.removed.push(path);
        }
    }

    if impasto_dir.exists() || fs::symlink_metadata(&impasto_dir).is_ok() {
        let meta = fs::symlink_metadata(&impasto_dir)?;
        if meta.file_type().is_symlink() {
            fs::remove_file(&impasto_dir)?;
            report.removed.push(impasto_dir);
        } else if meta.is_dir() {
            // Remove everything except `.impasto/locks/` while holding the locks,
            // then release them before removing `.impasto/` itself (safe on Windows & Unix).
            for entry in fs::read_dir(&impasto_dir)? {
                let entry_path = entry?.path();
                if entry_path == locks_dir {
                    continue;
                }
                remove_path_if_exists(&entry_path)?;
            }
            drop(held_locks);
            drop(publication_lock);
            remove_path_if_exists(&impasto_dir)?;
            report.removed.push(impasto_dir);
        }
    }

    Ok(report)
}

fn remove_path_if_exists(path: &Path) -> Result<bool> {
    match fs::symlink_metadata(path) {
        Ok(meta) if meta.file_type().is_symlink() || meta.is_file() => {
            fs::remove_file(path).with_context(|| format!("Remove {}", path.display()))?;
            Ok(true)
        }
        Ok(meta) if meta.is_dir() => {
            fs::remove_dir_all(path).with_context(|| format!("Remove {}", path.display()))?;
            Ok(true)
        }
        Ok(_) => Ok(false),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error.into()),
    }
}
