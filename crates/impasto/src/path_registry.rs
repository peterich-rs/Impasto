//! Canonical path normalization and process-wide path-keyed coordination.

use std::collections::BTreeMap;
use std::io;
use std::path::{Component, Path, PathBuf};
use std::sync::{LockResult, Mutex, MutexGuard};

/// Canonicalizes the deepest existing ancestor of `path` and joins the normalized
/// non-existent suffix onto it.
///
/// On Apple platforms (default case-insensitive APFS), non-existent normal suffix
/// components are folded to lowercase so case-variant aliases targeting the same
/// future file collide on one registry key.
pub fn canonicalize_target(path: &Path) -> io::Result<PathBuf> {
    for ancestor in path.ancestors() {
        match ancestor.canonicalize() {
            Ok(parent) => {
                let suffix = path.strip_prefix(ancestor).map_err(|_| {
                    io::Error::new(io::ErrorKind::InvalidInput, "path prefix mismatch")
                })?;
                if suffix.as_os_str().is_empty() {
                    return Ok(parent);
                }
                let mut resolved = parent;
                for component in suffix.components() {
                    match component {
                        Component::CurDir => {}
                        Component::ParentDir => {
                            resolved.pop();
                        }
                        Component::Normal(part) => {
                            #[cfg(any(target_os = "macos", target_os = "ios"))]
                            if let Some(text) = part.to_str() {
                                resolved.push(text.to_lowercase());
                                continue;
                            }
                            resolved.push(part);
                        }
                        Component::RootDir | Component::Prefix(_) => resolved.push(component),
                    }
                }
                return Ok(resolved);
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error),
        }
    }
    Err(io::Error::new(
        io::ErrorKind::NotFound,
        "no existing ancestor directory found for path",
    ))
}

/// Process-wide registry coordinating shared resources by canonical filesystem path.
pub struct CanonicalPathRegistry<T> {
    entries: Mutex<BTreeMap<PathBuf, T>>,
}

impl<T> Default for CanonicalPathRegistry<T> {
    fn default() -> Self {
        Self::new()
    }
}

impl<T> CanonicalPathRegistry<T> {
    /// Creates an empty registry.
    pub const fn new() -> Self {
        Self {
            entries: Mutex::new(BTreeMap::new()),
        }
    }

    /// Locks the underlying canonical-path map.
    pub fn lock(&self) -> LockResult<MutexGuard<'_, BTreeMap<PathBuf, T>>> {
        self.entries.lock()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    struct TempDir(PathBuf);

    impl TempDir {
        fn new() -> Self {
            static COUNTER: AtomicU64 = AtomicU64::new(0);
            let id = COUNTER.fetch_add(1, Ordering::Relaxed);
            let path = std::env::temp_dir()
                .join(format!("impasto-path-registry-{}-{id}", std::process::id()));
            let _ = std::fs::remove_dir_all(&path);
            std::fs::create_dir_all(&path).expect("create tempdir");
            Self(path)
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn canonicalize_target_resolves_deepest_ancestor_and_normalizes_suffix() {
        let dir = TempDir::new();
        let real = dir.0.join("real");
        std::fs::create_dir_all(&real).expect("mkdir");
        #[cfg(unix)]
        let alias = {
            let link = dir.0.join("link");
            std::os::unix::fs::symlink(&real, &link).expect("symlink");
            link
        };
        #[cfg(not(unix))]
        let alias = real.clone();

        let a = canonicalize_target(&real.join("sub/../data.sqlite")).expect("canonical a");
        let b = canonicalize_target(&alias.join("data.sqlite")).expect("canonical b");
        assert_eq!(a, b);

        #[cfg(any(target_os = "macos", target_os = "ios"))]
        {
            let upper = canonicalize_target(&alias.join("Mixed/Data.SQLITE")).expect("upper");
            let lower = canonicalize_target(&real.join("mixed/data.sqlite")).expect("lower");
            assert_eq!(upper, lower);
        }
    }
}
