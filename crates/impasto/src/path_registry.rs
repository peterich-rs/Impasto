//! Canonical path normalization and process-wide path-keyed coordination.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::ffi::OsString;
use std::fmt;
use std::io;
use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, LockResult, Mutex, MutexGuard, PoisonError, Weak};

const MAX_SYMLINK_HOPS: usize = 40;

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

enum PathStep {
    Root(PathBuf),
    CurDir,
    ParentDir,
    Normal(OsString),
}

fn decompose_path_steps(path: &Path) -> VecDeque<PathStep> {
    let mut steps = VecDeque::new();
    let mut root_buf = PathBuf::new();
    let mut has_root = false;
    for component in path.components() {
        match component {
            Component::Prefix(prefix) => {
                root_buf.push(prefix.as_os_str());
                has_root = true;
            }
            Component::RootDir => {
                root_buf.push(component.as_os_str());
                has_root = true;
            }
            Component::CurDir => {
                if has_root {
                    steps.push_back(PathStep::Root(std::mem::take(&mut root_buf)));
                    has_root = false;
                }
                steps.push_back(PathStep::CurDir);
            }
            Component::ParentDir => {
                if has_root {
                    steps.push_back(PathStep::Root(std::mem::take(&mut root_buf)));
                    has_root = false;
                }
                steps.push_back(PathStep::ParentDir);
            }
            Component::Normal(part) => {
                if has_root {
                    steps.push_back(PathStep::Root(std::mem::take(&mut root_buf)));
                    has_root = false;
                }
                steps.push_back(PathStep::Normal(part.to_os_string()));
            }
        }
    }
    if has_root {
        steps.push_back(PathStep::Root(root_buf));
    }
    steps
}

#[cfg(any(target_os = "macos", target_os = "ios"))]
fn fold_canonical_apple_path(existing_canon: &Path, unresolved_parts: &[OsString]) -> PathBuf {
    use std::os::unix::fs::MetadataExt as _;

    let same_inode = |a: &Path, b: &Path| -> bool {
        match (std::fs::symlink_metadata(a), std::fs::symlink_metadata(b)) {
            (Ok(m1), Ok(m2)) => m1.dev() == m2.dev() && m1.ino() == m2.ino(),
            _ => false,
        }
    };

    let target_dev = std::fs::symlink_metadata(existing_canon)
        .ok()
        .map(|m| m.dev());
    let mut raw_prefix = PathBuf::new();
    let mut folded = PathBuf::new();
    let mut target_case_insensitive: Option<bool> = None;

    for comp in existing_canon.components() {
        match comp {
            Component::Prefix(prefix) => {
                raw_prefix.push(prefix.as_os_str());
                folded.push(prefix.as_os_str());
            }
            Component::RootDir => {
                raw_prefix.push(comp.as_os_str());
                folded.push(comp.as_os_str());
            }
            Component::CurDir | Component::ParentDir => {}
            Component::Normal(part) => {
                let raw_child = raw_prefix.join(part);
                let parent_on_target_dev = target_dev.is_some_and(|dev| {
                    std::fs::symlink_metadata(&raw_prefix).is_ok_and(|m| m.dev() == dev)
                });
                if let Some(text) = part.to_str() {
                    let lower = text.to_lowercase();
                    if lower != text {
                        let insensitive = same_inode(&raw_child, &raw_prefix.join(&lower));
                        if parent_on_target_dev {
                            target_case_insensitive = Some(insensitive);
                        }
                        if insensitive {
                            folded.push(&lower);
                        } else {
                            folded.push(part);
                        }
                    } else {
                        folded.push(part);
                        if parent_on_target_dev && target_case_insensitive.is_none() {
                            let upper = text.to_uppercase();
                            if upper != text {
                                target_case_insensitive =
                                    Some(same_inode(&raw_child, &raw_prefix.join(&upper)));
                            }
                        }
                    }
                } else {
                    folded.push(part);
                }
                raw_prefix = raw_child;
            }
        }
    }

    let fold_suffix = target_case_insensitive.unwrap_or(true);
    for part in unresolved_parts {
        if fold_suffix && let Some(text) = part.to_str() {
            folded.push(text.to_lowercase());
        } else {
            folded.push(part);
        }
    }
    folded
}

/// Resolves relative paths against `current_dir()`, follows existing symlinks left-to-right
/// BEFORE collapsing `..` (so `/a/link/../cache` resolves against `link`'s target rather than `/a`),
/// lexically normalizes only unresolved non-existent suffixes, and produces case-stable keys
/// before and after file creation on case-insensitive Apple filesystems.
pub fn canonicalize_target(path: &Path) -> io::Result<PathBuf> {
    let absolute = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir()?.join(path)
    };

    let mut pending = decompose_path_steps(&absolute);
    let mut resolved = PathBuf::new();
    let mut unresolved_parts: Vec<OsString> = Vec::new();
    let mut has_root = false;
    let mut symlink_hops = 0usize;

    while let Some(step) = pending.pop_front() {
        match step {
            PathStep::Root(root) => {
                resolved = root.canonicalize()?;
                unresolved_parts.clear();
                has_root = true;
            }
            PathStep::CurDir => {}
            PathStep::ParentDir => {
                if !has_root {
                    return Err(io::Error::new(
                        io::ErrorKind::NotFound,
                        "no existing ancestor directory found for path",
                    ));
                }
                if unresolved_parts.pop().is_none() {
                    let _ = resolved.pop();
                }
            }
            PathStep::Normal(part) => {
                if !has_root {
                    return Err(io::Error::new(
                        io::ErrorKind::NotFound,
                        "no existing ancestor directory found for path",
                    ));
                }
                if !unresolved_parts.is_empty() {
                    unresolved_parts.push(part);
                    continue;
                }
                let candidate = resolved.join(&part);
                match candidate.canonicalize() {
                    Ok(canon) => {
                        resolved = canon;
                    }
                    Err(error) if error.kind() == io::ErrorKind::NotFound => {
                        match std::fs::symlink_metadata(&candidate) {
                            Ok(meta) if meta.file_type().is_symlink() => {
                                symlink_hops += 1;
                                if symlink_hops > MAX_SYMLINK_HOPS {
                                    return Err(io::Error::other(
                                        "too many levels of symbolic links",
                                    ));
                                }
                                let link_target = std::fs::read_link(&candidate)?;
                                for sub_step in decompose_path_steps(&link_target).into_iter().rev()
                                {
                                    pending.push_front(sub_step);
                                }
                            }
                            Ok(_) => {
                                unresolved_parts.push(part);
                            }
                            Err(sym_err) if sym_err.kind() == io::ErrorKind::NotFound => {
                                unresolved_parts.push(part);
                            }
                            Err(sym_err) => return Err(sym_err),
                        }
                    }
                    Err(error) => return Err(error),
                }
            }
        }
    }

    if !has_root {
        return Err(io::Error::new(
            io::ErrorKind::NotFound,
            "no existing ancestor directory found for path",
        ));
    }

    #[cfg(any(target_os = "macos", target_os = "ios"))]
    {
        Ok(fold_canonical_apple_path(&resolved, &unresolved_parts))
    }
    #[cfg(not(any(target_os = "macos", target_os = "ios")))]
    {
        for part in unresolved_parts {
            resolved.push(part);
        }
        Ok(resolved)
    }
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

    #[cfg(unix)]
    #[test]
    fn symlink_followed_by_parent_dir_resolves_symlink_target_before_collapsing() {
        let dir = TempDir::new();
        let dir_a = dir.0.join("a");
        let dir_b_sub = dir.0.join("b/sub");
        std::fs::create_dir_all(&dir_a).expect("mkdir a");
        std::fs::create_dir_all(&dir_b_sub).expect("mkdir b/sub");
        let link = dir_a.join("link");
        std::os::unix::fs::symlink(&dir_b_sub, &link).expect("symlink a/link -> b/sub");

        // Before `b/cache` exists on disk: `/a/link/../cache` addresses `/b/cache`, NOT `/a/cache`.
        let via_link_missing =
            canonicalize_target(&link.join("../cache")).expect("via link before creation");
        let via_b_missing =
            canonicalize_target(&dir.0.join("b/cache")).expect("via b before creation");
        let via_a_wrong = canonicalize_target(&dir_a.join("cache")).expect("via a");
        assert_eq!(via_link_missing, via_b_missing);
        assert_ne!(via_link_missing, via_a_wrong);

        // After `b/cache` is created on disk, keys remain identical.
        std::fs::create_dir_all(dir.0.join("b/cache")).expect("mkdir b/cache");
        let via_link_existing =
            canonicalize_target(&link.join("../cache")).expect("via link after creation");
        let via_b_existing =
            canonicalize_target(&dir.0.join("b/cache")).expect("via b after creation");
        assert_eq!(via_link_existing, via_b_existing);
        assert_eq!(via_link_missing, via_link_existing);
    }

    #[test]
    fn canonical_key_is_identical_before_and_after_creating_mixed_case_files() {
        let dir = TempDir::new();
        let nested_dir = dir.0.join("MixedSub");
        let partial_file = nested_dir.join("Resume.bin.part");

        let before_dir = canonicalize_target(&partial_file).expect("before dir exists");
        std::fs::create_dir_all(&nested_dir).expect("create MixedSub");
        let before_file = canonicalize_target(&partial_file).expect("before file exists");
        std::fs::write(&partial_file, b"partial").expect("create Resume.bin.part");
        let after_file = canonicalize_target(&partial_file).expect("after file exists");

        assert_eq!(before_dir, before_file);
        assert_eq!(before_file, after_file);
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
