//! Canonical path normalization and process-wide path-keyed coordination.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::io;
use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, LockResult, Mutex, MutexGuard, PoisonError, Weak};

/// Error returned when reserving one or more canonical paths fails.
#[derive(Debug)]
pub enum PathReserveError {
    /// Failed to resolve or canonicalize one of the requested paths.
    Io(io::Error),
    /// One of the requested canonical paths is already reserved or aliased within the group.
    Occupied(PathBuf),
    /// The underlying registry lock was poisoned.
    Poisoned,
}

impl fmt::Display for PathReserveError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(error) => write!(f, "failed to canonicalize path: {error}"),
            Self::Occupied(path) => {
                write!(f, "canonical path already reserved: {}", path.display())
            }
            Self::Poisoned => write!(f, "canonical path registry lock poisoned"),
        }
    }
}

impl std::error::Error for PathReserveError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io(error) => Some(error),
            Self::Occupied(_) | Self::Poisoned => None,
        }
    }
}

/// Lexically collapses `.` and pops `..` on an absolute path (clamped at root).
pub fn normalize_lexical_path(absolute: &Path) -> PathBuf {
    let mut normalized = PathBuf::new();
    let mut normal_depth = 0usize;
    for component in absolute.components() {
        match component {
            Component::Prefix(prefix) => {
                normalized.push(prefix.as_os_str());
                normal_depth = 0;
            }
            Component::RootDir => {
                normalized.push(component.as_os_str());
                normal_depth = 0;
            }
            Component::CurDir => {}
            Component::ParentDir => {
                if normal_depth > 0 && normalized.pop() {
                    normal_depth -= 1;
                }
            }
            Component::Normal(part) => {
                normalized.push(part);
                normal_depth += 1;
            }
        }
    }
    normalized
}

/// Resolves relative paths against `current_dir()`, lexically normalizes `.`/`..`,
/// canonicalizes the deepest existing ancestor (propagating non-`NotFound` I/O errors),
/// and case-folds non-existent suffix components on Apple APFS.
pub fn canonicalize_target(path: &Path) -> io::Result<PathBuf> {
    let absolute = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir()?.join(path)
    };
    let normalized = normalize_lexical_path(&absolute);
    for ancestor in normalized.ancestors() {
        if ancestor.as_os_str().is_empty() {
            continue;
        }
        match ancestor.canonicalize() {
            Ok(parent) => {
                let suffix = normalized.strip_prefix(ancestor).map_err(|_| {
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

/// RAII lease holding an atomic group of reserved canonical paths in a [`CanonicalPathRegistry`].
#[must_use = "dropping CanonicalPathLease immediately releases all reserved canonical paths"]
pub struct CanonicalPathLease<'a, T> {
    registry: &'a CanonicalPathRegistry<T>,
    keys: Box<[PathBuf]>,
}

impl<T> CanonicalPathLease<'_, T> {
    /// Returns the canonical path keys owned by this lease.
    pub fn keys(&self) -> &[PathBuf] {
        &self.keys
    }
}

impl<T> Drop for CanonicalPathLease<'_, T> {
    fn drop(&mut self) {
        if let Ok(mut entries) = self.registry.lock() {
            for key in &self.keys {
                entries.remove(key);
            }
        }
    }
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

    /// Canonicalizes all `paths` up front; under ONE lock rejects intra-group alias collisions
    /// (e.g. symlink `a.bin.part -> a.bin`) and any existing registry key; inserts all or none.
    pub fn reserve_many<'a, I, P>(
        &'a self,
        paths: I,
        mut make_value: impl FnMut(&Path) -> T,
    ) -> Result<CanonicalPathLease<'a, T>, PathReserveError>
    where
        I: IntoIterator<Item = P>,
        P: AsRef<Path>,
    {
        let mut keys = Vec::new();
        for path in paths {
            let key = canonicalize_target(path.as_ref()).map_err(PathReserveError::Io)?;
            keys.push(key);
        }

        let mut entries = self
            .entries
            .lock()
            .map_err(|_| PathReserveError::Poisoned)?;
        let mut seen = BTreeSet::new();
        for key in &keys {
            if !seen.insert(key) || entries.contains_key(key) {
                return Err(PathReserveError::Occupied(key.clone()));
            }
        }
        for key in &keys {
            let value = make_value(key);
            entries.insert(key.clone(), value);
        }
        Ok(CanonicalPathLease {
            registry: self,
            keys: keys.into_boxed_slice(),
        })
    }
}

impl<V> CanonicalPathRegistry<Weak<V>> {
    /// Canonicalizes `path`, prunes expired `Weak` entries, and upgrades or initializes `Arc<V>`.
    pub fn get_or_try_init<E>(
        &self,
        path: &Path,
        init: impl FnOnce(&Path) -> Result<Arc<V>, E>,
    ) -> Result<Arc<V>, E>
    where
        E: From<io::Error>,
    {
        let key = canonicalize_target(path)?;
        let mut entries = self.entries.lock().unwrap_or_else(PoisonError::into_inner);
        entries.retain(|_, weak| weak.strong_count() > 0);
        if let Some(existing) = entries.get(&key).and_then(Weak::upgrade) {
            return Ok(existing);
        }
        let value = init(&key)?;
        entries.insert(key, Arc::downgrade(&value));
        Ok(value)
    }
}

impl CanonicalPathRegistry<()> {
    /// Atomically reserves a group of canonical paths with unit values.
    pub fn reserve_group<'a, I, P>(
        &'a self,
        paths: I,
    ) -> Result<CanonicalPathLease<'a, ()>, PathReserveError>
    where
        I: IntoIterator<Item = P>,
        P: AsRef<Path>,
    {
        self.reserve_many(paths, |_| ())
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

    #[test]
    fn reserve_group_rejects_duplicates_and_releases_on_drop() {
        let dir = TempDir::new();
        let reg = CanonicalPathRegistry::new();
        let a = dir.0.join("a.bin");
        let b = dir.0.join("a.bin.part");
        let lease = reg.reserve_group([&a, &b]).expect("reserve group");
        assert_eq!(lease.keys().len(), 2);
        assert!(matches!(
            reg.reserve_group([&b]),
            Err(PathReserveError::Occupied(_))
        ));
        // Intra-group duplicate must be rejected atomically without inserting anything.
        let c = dir.0.join("c.bin");
        assert!(matches!(
            reg.reserve_group([&c, &c]),
            Err(PathReserveError::Occupied(_))
        ));
        assert!(reg.reserve_group([&c]).is_ok());
        drop(lease);
        assert!(reg.reserve_group([&a, &b]).is_ok());
    }

    #[test]
    fn get_or_try_init_shares_aliases_prunes_dead_entries_and_propagates_errors() {
        let dir = TempDir::new();
        let real = dir.0.join("cache");
        std::fs::create_dir_all(&real).expect("mkdir");
        #[cfg(unix)]
        let alias = {
            let link = dir.0.join("cache-link");
            std::os::unix::fs::symlink(&real, &link).expect("symlink");
            link
        };
        #[cfg(not(unix))]
        let alias = real.clone();

        let reg: CanonicalPathRegistry<Weak<usize>> = CanonicalPathRegistry::new();

        // Failing init must not insert an entry.
        let err = reg.get_or_try_init::<io::Error>(&real.join("leaf"), |_| {
            Err(io::Error::other("init failed"))
        });
        assert!(err.is_err());

        let first = reg
            .get_or_try_init::<io::Error>(&real.join("sub/../leaf"), |_| Ok(Arc::new(42)))
            .expect("init first");
        let second = reg
            .get_or_try_init::<io::Error>(&alias.join("leaf"), |_| Ok(Arc::new(99)))
            .expect("reuse via alias");
        assert!(Arc::ptr_eq(&first, &second));
        assert_eq!(*second, 42);

        drop(first);
        drop(second);

        let third = reg
            .get_or_try_init::<io::Error>(&alias.join("leaf"), |_| Ok(Arc::new(7)))
            .expect("reinit after drop");
        assert_eq!(*third, 7);
    }
}
